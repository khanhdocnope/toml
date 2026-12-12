use crate::candidates::{
    CandidatesResult, ImagePattern, PagedGalleryInfo, collect_observed_cdn_hosts,
    derive_gallery_image_urls, derive_numeric_pattern, derive_numeric_pattern_from_sniffed,
    detect_paged_gallery,
    extract_embedded_image_list, extract_gallery_thumbnail_extensions,
    extract_paged_gallery_candidates, filter_repeated_warning_images_slots,
    pick_gallery_page_image,
    rewrite_url_host,
};
use crate::classifier::{PageClassification, PageKind, classify_page};
use crate::http::{build_http_client, header_map_from_pairs, map_status_error};
use crate::{
    BlockOrGate, ExtractorContext, build_cookie_header_for_url, clean_site_name,
    detect_block_or_gate, firewall_block_error, get_domain_user_agent, is_cloudflare_challenge,
    is_crowdsec_or_ip_ban,
};
use futures_util::future::join_all;
use mangadl_core::DEFAULT_USER_AGENT;
use mangadl_core::errors::{AppError, ErrorCode};
use mangadl_core::models::{ChapterInfo, ChapterPages, MangaMetadata};
use mangadl_core::rate_limit::{AdaptiveHostLimiter, host_port_key, parse_retry_after};
use rand::Rng;
use regex::Regex;
use reqwest::header::{COOKIE, HeaderValue, REFERER};
use scraper::{ElementRef, Html, Selector};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::LazyLock;
use std::time::Duration;
use tokio::sync::Mutex;
use url::Url;

pub(crate) static CHAPTER_REGEX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[^a-z0-9])(?:ch(?:ap(?:ter)?)?|chuong|chương|tập|tap|ep(?:isode)?|c\.)[\s\-_.:/]*(\d+(?:[.\-]\d+)?)")
        .expect("chapter regex")
});

static CJK_CHAPTER_REGEX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?:第|제)\s*(\d+(?:[.\-]\d+)?)\s*(?:話|话|章|回|集|巻|卷|화|장|회)|(\d+(?:[.\-]\d+)?)\s*(?:話|话|章|回|화|장|회)(?:$|\s|[^\w])",
    )
    .expect("cjk chapter regex")
});

static CHAPTER_FALLBACK_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|[\s#/_\-])(\d+(?:[.\-]\d+)?)(?:[/]|$)").expect("chapter fallback regex")
});

static CLEAN_TITLE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(\s*[-|–:]\s*(?:Read Online|Đọc truyện|Manga|Manhwa|Webtoon|Online|Full|Latest|Chapter).*)$")
        .expect("clean title regex")
});

static CLEAN_TITLE_PREFIX_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:truyện\s+tranh|truyện)\s*[:\-–]?\s+")
        .expect("clean title prefix regex")
});

static TRAIL_BADGE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\s+(?:NEW|HOT|UP)$").expect("trail badge regex"));

static MANGA_ID_CLEAN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[^a-zA-Z0-9_\-]+").expect("manga id clean regex"));

static WHITESPACE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").expect("ws regex"));

const CHAPTER_CONTAINER_SELECTORS: &[&str] = &[
    ".chapter-list",
    "#chapter-list",
    ".list-chapter",
    "#list-chapter",
    ".row-content-chapter",
    ".listing-chapters_wrap",
    ".wp-manga-chapter",
    ".list-item",
    ".episodes-list",
    "#episodes",
    ".chapter-wrap",
    ".sub-chap",
    ".list-chapters",
    ".chapter-box",
    ".box-list-chapter",
    "#list-chapters",
    ".chapter-block",
    ".list_chapter",
    "#tab-chapper",
    ".all-chapters",
    ".chapters",
    "ul.main",
];

fn chapter_sort_key(ch_num: &str) -> (u8, Vec<u64>, String) {
    if ch_num.is_empty() {
        return (1, Vec::new(), String::new());
    }
    let parts: Vec<u64> = ch_num
        .split(['.', '-'])
        .filter(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
        .filter_map(|p| p.parse::<u64>().ok())
        .collect();
    if parts.is_empty() {
        (1, Vec::new(), ch_num.to_string())
    } else {
        (0, parts, ch_num.to_string())
    }
}

fn norm_ws(s: &str) -> String {
    WHITESPACE_RE.replace_all(s.trim(), " ").trim().to_string()
}

fn origin_slash(url: &str) -> String {
    Url::parse(url)
        .ok()
        .and_then(|u| {
            u.host_str().map(|h| match u.port() {
                Some(p) => format!("{}://{h}:{p}/", u.scheme()),
                None => format!("{}://{h}/", u.scheme()),
            })
        })
        .unwrap_or_default()
}

#[derive(Debug, Default, Clone)]
pub struct GenericExtractor;

impl GenericExtractor {
    pub fn new() -> Self {
        Self
    }

    pub fn can_handle(url: &str) -> bool {
        Url::parse(url)
            .ok()
            .is_some_and(|u| (u.scheme() == "http" || u.scheme() == "https") && u.host_str().is_some())
    }

    pub fn clean_title(title: &str) -> String {
        let stripped = CLEAN_TITLE_RE.replace(title, "");
        let mut collapsed = norm_ws(&stripped);
        let stripped_prefix = CLEAN_TITLE_PREFIX_RE
            .replace(&collapsed, "")
            .trim()
            .to_string();
        if !stripped_prefix.is_empty() {
            collapsed = stripped_prefix;
        }
        if collapsed.is_empty() {
            "Untitled Manga".to_string()
        } else {
            collapsed
        }
    }

    pub fn is_empty_js_shell(html: &str, doc: &Html) -> bool {
        if html.trim().len() < 200 {
            return true;
        }
        let spa_markers = [
            "id=\"root\"",
            "id=\"__next\"",
            "id=\"app\"",
            "__NEXT_DATA__",
            "window.__NUXT__",
        ];
        if !spa_markers.iter().any(|m| html.contains(m)) {
            return false;
        }
        let body_sel = Selector::parse("body").unwrap();
        let text_len = doc
            .select(&body_sel)
            .next()
            .map(|b| norm_ws(&b.text().collect::<Vec<_>>().join(" ")).len())
            .unwrap_or(0);
        text_len < 120
    }

    fn build_request_headers(&self, url: &str, ctx: &ExtractorContext) -> reqwest::header::HeaderMap {
        let ua = get_domain_user_agent(&ctx.cookies, url).unwrap_or_else(|| DEFAULT_USER_AGENT.to_string());
        let referer = origin_slash(url);
        let mut headers = header_map_from_pairs([
            ("User-Agent", ua.as_str()),
            (
                "Accept",
                "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,*/*;q=0.8",
            ),
            ("Accept-Language", "en-US,en;q=0.9,vi;q=0.8"),
            ("Cache-Control", "no-cache"),
            ("Pragma", "no-cache"),
            ("Referer", referer.as_str()),
        ]);
        if let Some(cookie_hdr) = build_cookie_header_for_url(&ctx.cookies, url)
            && let Ok(val) = HeaderValue::from_str(&cookie_hdr)
        {
            headers.insert(COOKIE, val);
        }
        headers
    }

    async fn http_get(
        &self,
        url: &str,
        ctx: &ExtractorContext,
    ) -> Result<(u16, String, String), AppError> {
        let client = build_http_client(ctx.allow_private_hosts)?;
        let headers = self.build_request_headers(url, ctx);
        let resp = client
            .get(url)
            .headers(headers)
            .send()
            .await
            .map_err(|e| {
                AppError::new(ErrorCode::Network)
                    .with_message(format!("Lỗi kết nối mạng: {e}"))
                    .with_hint("Kiểm tra kết nối internet hoặc URL.")
                    .with_http_status(502)
            })?;
        let status = resp.status().as_u16();
        let final_url = resp.url().to_string();
        if status != 403 && status != 503 && status >= 400 {
            return Err(map_status_error(status, url));
        }
        let body = resp.text().await.unwrap_or_default();
        Ok((status, body, final_url))
    }

    pub fn extract_chapters_with_scope(&self, doc: &Html, final_url: &str) -> (Vec<ChapterInfo>, bool) {
        let Ok(parsed_base) = Url::parse(final_url) else {
            return (Vec::new(), false);
        };
        let base_host = parsed_base.host_str().unwrap_or("").to_ascii_lowercase();
        let base_parts: Vec<&str> = parsed_base
            .path()
            .trim_matches('/')
            .split('/')
            .filter(|s| !s.is_empty())
            .collect();
        let base_prefix = if base_parts.len() >= 2 {
            format!("/{}", base_parts[..2].join("/"))
        } else {
            let p = parsed_base.path().trim_end_matches('/');
            if p.is_empty() { "/".into() } else { p.to_string() }
        };

        let mut search_scope = Vec::new();
        for sel_str in CHAPTER_CONTAINER_SELECTORS {
            if let Ok(sel) = Selector::parse(sel_str) {
                search_scope.extend(doc.select(&sel));
            }
        }
        let in_chapter_container = !search_scope.is_empty();
        let a_sel = Selector::parse("a").unwrap();
        let candidate_links: Vec<ElementRef<'_>> = if in_chapter_container {
            search_scope
                .into_iter()
                .flat_map(|c| c.select(&a_sel))
                .collect()
        } else {
            doc.select(&a_sel).collect()
        };

        let mut chapters: Vec<ChapterInfo> = Vec::new();
        let mut seen_idx: HashMap<String, usize> = HashMap::new();
        let mut seen_from_label: HashMap<String, bool> = HashMap::new();
        let mut seen_order: HashMap<String, usize> = HashMap::new();
        let final_trimmed = final_url.trim_end_matches('/');

        for (idx, a) in candidate_links.into_iter().enumerate() {
            let Some(raw_href) = a.value().attr("href") else {
                continue;
            };
            let href = raw_href.trim();
            if href.is_empty()
                || href.starts_with('#')
                || href.starts_with("javascript:")
                || href.starts_with("mailto:")
            {
                continue;
            }
            let Ok(parsed_href) = parsed_base.join(href) else {
                continue;
            };
            if parsed_href.scheme() != "http" && parsed_href.scheme() != "https" {
                continue;
            }
            let mut full_no_frag = parsed_href.clone();
            full_no_frag.set_fragment(None);
            let norm_url = full_no_frag.to_string();
            if norm_url.trim_end_matches('/') == final_trimmed {
                continue;
            }

            let link_text = norm_ws(&a.text().collect::<Vec<_>>().join(" "));
            let title_attr = a.value().attr("title").unwrap_or("").trim();
            let label_text = format!("{link_text} {title_attr}").trim().to_string();

            let mut matched_num: Option<String> = None;
            let mut from_label = false;

            if let Some(cjk) = CJK_CHAPTER_REGEX.captures(&label_text) {
                matched_num = cjk.get(1).or_else(|| cjk.get(2)).map(|m| m.as_str().to_string());
                from_label = true;
            } else if let Some(lbl) = CHAPTER_REGEX.captures(&label_text) {
                matched_num = Some(lbl[1].to_string());
                from_label = true;
            } else if let Some(path_m) = CHAPTER_REGEX.captures(parsed_href.path()) {
                matched_num = Some(path_m[1].to_string());
            }

            let same_path_family = parsed_href
                .host_str()
                .unwrap_or("")
                .eq_ignore_ascii_case(&base_host)
                && base_prefix.len() > 1
                && parsed_href.path().starts_with(&base_prefix)
                && parsed_href.path().trim_end_matches('/') != parsed_base.path().trim_end_matches('/');

            if matched_num.is_none() && (in_chapter_container || same_path_family) {
                let fb_in = format!("{link_text} {}", parsed_href.path());
                if let Some(fb) = CHAPTER_FALLBACK_RE.captures(&fb_in) {
                    let tail = parsed_href.path().rsplit('/').next().unwrap_or("");
                    if in_chapter_container || tail.bytes().any(|b| b.is_ascii_digit()) {
                        matched_num = Some(fb[1].to_string());
                    }
                }
            }

            let Some(ch_num) = matched_num else {
                continue;
            };

            if seen_idx.contains_key(&norm_url) {
                let prev_from_label = seen_from_label.get(&norm_url).copied().unwrap_or(false);
                if !(!prev_from_label && from_label) {
                    continue;
                }
            }

            let raw_title = if !link_text.is_empty() {
                link_text
            } else if !title_attr.is_empty() {
                title_attr.to_string()
            } else {
                format!("Chapter {ch_num}")
            };
            let cleaned = TRAIL_BADGE_RE.replace(&norm_ws(&raw_title), "").trim().to_string();
            let ch_title = if cleaned.is_empty() {
                format!("Chapter {ch_num}")
            } else {
                cleaned
            };

            seen_from_label.insert(norm_url.clone(), from_label);
            seen_order.insert(norm_url.clone(), idx);

            if let Some(&existing) = seen_idx.get(&norm_url) {
                chapters[existing].title = ch_title;
                chapters[existing].chapter_number = ch_num;
            } else {
                let pos = chapters.len();
                seen_idx.insert(norm_url.clone(), pos);
                chapters.push(ChapterInfo {
                    id: format!("ch-{}", pos + 1),
                    title: ch_title,
                    chapter_number: ch_num,
                    url: norm_url,
                    upload_date: None,
                });
            }
        }

        for (i, ch) in chapters.iter_mut().enumerate() {
            ch.id = format!("ch-{}", i + 1);
        }

        if !chapters.is_empty() {
            let numbered = chapters
                .iter()
                .filter(|c| chapter_sort_key(&c.chapter_number).0 == 0)
                .count();
            if numbered * 2 >= chapters.len() {
                chapters.sort_by(|a, b| {
                    let ka = chapter_sort_key(&a.chapter_number);
                    let kb = chapter_sort_key(&b.chapter_number);
                    ka.cmp(&kb)
                        .then_with(|| seen_order.get(&a.url).cmp(&seen_order.get(&b.url)))
                });
            }
        }

        (chapters, in_chapter_container)
    }

    pub fn extract_chapters_from_doc(&self, doc: &Html, final_url: &str) -> Vec<ChapterInfo> {
        self.extract_chapters_with_scope(doc, final_url).0
    }

    fn inspect_html_classification(
        &self,
        html: &str,
        final_url: &str,
        kind_hint: Option<&str>,
    ) -> (PageClassification, bool) {
        let doc = Html::parse_document(html);
        let (chapters, in_chapter_container) = self.extract_chapters_with_scope(&doc, final_url);
        let path = Url::parse(final_url)
            .map(|u| u.path().to_string())
            .unwrap_or_default();
        let url_looks_like_chapter = CHAPTER_REGEX.is_match(&path);
        let is_empty_shell = Self::is_empty_js_shell(html, &doc);
        let cls = classify_page(
            &doc,
            html,
            final_url,
            chapters,
            in_chapter_container,
            url_looks_like_chapter,
            kind_hint,
        );
        (cls, is_empty_shell)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn parse_metadata_fields(
        &self,
        html: &str,
        final_url: &str,
        pages: &[String],
        confidence: f64,
        reading_mode: &str,
        gallery_info: Option<&PagedGalleryInfo>,
        mut chapters: Vec<ChapterInfo>,
        kind: &str,
        largest_image_url: Option<&str>,
    ) -> MangaMetadata {
        let doc = Html::parse_document(html);
        let domain = clean_site_name(final_url);
        let parsed_final = Url::parse(final_url).ok();

        let attr_sel = |s: &str, attr: &str| -> Option<String> {
            let sel = Selector::parse(s).ok()?;
            doc.select(&sel)
                .next()
                .and_then(|el| el.value().attr(attr))
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        let text_sel = |s: &str| -> Option<String> {
            let sel = Selector::parse(s).ok()?;
            doc.select(&sel)
                .next()
                .map(|el| norm_ws(&el.text().collect::<Vec<_>>().join(" ")))
                .filter(|v| !v.is_empty())
        };

        let raw_title = attr_sel("meta[property='og:title']", "content")
            .or_else(|| attr_sel("meta[name='twitter:title']", "content"))
            .or_else(|| text_sel("h1"))
            .or_else(|| text_sel("title"))
            .unwrap_or_default();
        let title = Self::clean_title(&raw_title);

        let mut description = attr_sel("meta[property='og:description']", "content")
            .or_else(|| attr_sel("meta[name='description']", "content"))
            .unwrap_or_default();
        if description.is_empty() {
            for sel_str in [".summary", ".manga-excerpt", ".description", ".review", "#noidungm", ".detail-content"] {
                if let Some(t) = text_sel(sel_str) {
                    description = t;
                    break;
                }
            }
        }

        let og_cover_url = attr_sel("meta[property='og:image']", "content")
            .or_else(|| attr_sel("meta[name='twitter:image']", "content"))
            .and_then(|raw| {
                parsed_final
                    .as_ref()
                    .and_then(|b| b.join(&raw).ok().map(String::from))
                    .or(Some(raw))
            })
            .unwrap_or_default();

        let mut selector_cover_url = String::new();
        for sel_str in [
            ".book_avatar img",
            ".cover img",
            ".manga-cover img",
            ".detail-info img",
            ".story-info-left img",
            ".summary_image img",
            ".comic-info img",
            ".info-manga img",
            ".poster img",
            ".featured-image img",
            ".thumb img",
        ] {
            if let Ok(sel) = Selector::parse(sel_str)
                && let Some(el) = doc.select(&sel).next()
                && let Some(raw) = el
                    .value()
                    .attr("data-src")
                    .or_else(|| el.value().attr("data-original"))
                    .or_else(|| el.value().attr("src"))
                    .filter(|s| !s.trim().starts_with("data:"))
            {
                selector_cover_url = parsed_final
                    .as_ref()
                    .and_then(|b| b.join(raw.trim()).ok().map(String::from))
                    .unwrap_or_else(|| raw.trim().to_string());
                break;
            }
        }

        let largest_cover_url = largest_image_url.unwrap_or("").trim().to_string();
        let cover_url = if kind == "series" {
            if !largest_cover_url.is_empty() {
                largest_cover_url
            } else if !selector_cover_url.is_empty() {
                selector_cover_url
            } else if !og_cover_url.is_empty() {
                og_cover_url
            } else {
                pages.first().cloned().unwrap_or_default()
            }
        } else if !og_cover_url.is_empty() {
            og_cover_url
        } else if !selector_cover_url.is_empty() {
            selector_cover_url
        } else {
            largest_cover_url
        };

        let mut author = attr_sel("meta[name='author']", "content").unwrap_or_else(|| "Unknown Author".to_string());
        if author == "Unknown Author" {
            let auth_sel = Selector::parse("span, div, p, td, li").unwrap();
            let a_sel = Selector::parse("a").unwrap();
            for el in doc.select(&auth_sel).take(200) {
                let txt = norm_ws(&el.text().collect::<Vec<_>>().join(" ")).to_ascii_lowercase();
                if (txt.contains("author") || txt.contains("tác giả")) && txt.len() < 80 {
                    let next_sib = el
                        .next_sibling()
                        .and_then(ElementRef::wrap)
                        .or_else(|| el.select(&a_sel).next());
                    if let Some(nxt) = next_sib {
                        let candidate = norm_ws(&nxt.text().collect::<Vec<_>>().join(" "));
                        if !candidate.is_empty() {
                            author = candidate;
                            break;
                        }
                    }
                }
            }
        }

        let page_text = norm_ws(&doc.root_element().text().collect::<Vec<_>>().join(" ")).to_ascii_lowercase();
        let status = if page_text.contains("completed") || page_text.contains("hoàn thành") {
            "Completed".to_string()
        } else {
            "Ongoing".to_string()
        };

        let mut image_count = None;
        let out_conf;
        let out_mode;

        if kind == "chapter" {
            let (ch_url, ch_num, ch_title) = if let Some(gi) = gallery_info {
                out_conf = confidence;
                out_mode = "paged".to_string();
                image_count = if gi.total_pages > 0 {
                    Some(gi.total_pages)
                } else {
                    None
                };
                (
                    final_url.to_string(),
                    "1".to_string(),
                    if title.is_empty() { "Gallery".into() } else { title.clone() },
                )
            } else {
                out_conf = confidence;
                out_mode = reading_mode.to_string();
                image_count = if pages.is_empty() { None } else { Some(pages.len()) };
                if let Some(m) = CHAPTER_REGEX.captures(final_url) {
                    (
                        final_url.to_string(),
                        m[1].to_string(),
                        format!("Chapter {}", &m[1]),
                    )
                } else {
                    (
                        final_url.to_string(),
                        "1".to_string(),
                        if title.is_empty() { "Chapter 1".into() } else { title.clone() },
                    )
                }
            };
            chapters = vec![ChapterInfo {
                id: "ch-1".to_string(),
                title: ch_title,
                chapter_number: ch_num,
                url: ch_url,
                upload_date: None,
            }];
        } else if kind == "series" {
            out_conf = if chapters.is_empty() {
                0.4
            } else {
                (0.65 + 0.03 * chapters.len() as f64).min(1.0)
            };
            out_mode = "unknown".to_string();
        } else {
            out_conf = confidence;
            out_mode = reading_mode.to_string();
        }

        let raw_id = format!("{domain}_{title}");
        let manga_id = MANGA_ID_CLEAN_RE
            .replace_all(&raw_id, "_")
            .trim_matches('_')
            .to_ascii_lowercase();

        MangaMetadata {
            id: if manga_id.is_empty() { "generic_manga".into() } else { manga_id },
            title: if title.is_empty() { "Untitled Manga".into() } else { title },
            description: if description.is_empty() {
                "No description provided.".into()
            } else {
                description
            },
            cover_url,
            author: if author.is_empty() { "Unknown Author".into() } else { author },
            status,
            source: format!("Universal ({domain})"),
            chapters,
            url: final_url.to_string(),
            kind: kind.to_string(),
            reading_mode: out_mode,
            confidence: (out_conf * 1000.0).round() / 1000.0,
            site: domain,
            image_count,
        }
    }

    pub async fn fetch_gallery_pages_http(
        &self,
        page_urls: &[String],
        referer: &str,
        gallery_url: Option<&str>,
        initial_ext_map: Option<HashMap<usize, String>>,
        ctx: &ExtractorContext,
    ) -> GalleryFetchResult {
        if page_urls.is_empty() {
            return GalleryFetchResult::default();
        }
        let Ok(client) = build_http_client(ctx.allow_private_hosts) else {
            return GalleryFetchResult::default();
        };
        let headers = self.build_request_headers(referer, ctx);
        let site_host = host_port_key(page_urls.first().map(String::as_str).unwrap_or(referer));
        let site_limit = ctx.site_max_connections.max(1);
        let per_page = Arc::new(Mutex::new(vec![Vec::<String>::new(); page_urls.len()]));
        let blocked = Arc::new(Mutex::new(false));
        let page0: Arc<Mutex<Option<(String, String)>>> = Arc::new(Mutex::new(None));

        let fetch_one = |idx: usize, p_url: String| {
            let client = client.clone();
            let headers = headers.clone();
            let per_page = per_page.clone();
            let blocked = blocked.clone();
            let page0 = page0.clone();
            let limiter = ctx.host_limiter.clone();
            let site_host = site_host.clone();
            let jitter = site_jitter_sleep_dur(ctx);
            async move {
                for retry in 0..3 {
                    if *blocked.lock().await {
                        return;
                    }
                    if retry == 0
                        && let Some(d) = jitter
                    {
                        tokio::time::sleep(d).await;
                    }
                    let _permit = limiter.acquire(&site_host, site_limit).await;
                    let Ok(resp) = client.get(&p_url).headers(headers.clone()).send().await else {
                        return;
                    };
                    let status = resp.status().as_u16();
                    let ra = resp
                        .headers()
                        .get("Retry-After")
                        .and_then(|v| v.to_str().ok())
                        .and_then(|s| parse_retry_after(Some(s)));
                    let final_u = resp.url().to_string();
                    let text = resp.text().await.unwrap_or_default();
                    drop(_permit);

                    if status == 429 {
                        limiter.report_429(&site_host, ra);
                        if retry < 2 {
                            continue;
                        }
                        return;
                    }
                    if status == 403 || status == 503 || is_cloudflare_challenge(&text, status) {
                        *blocked.lock().await = true;
                        return;
                    }
                    if status != 200 {
                        return;
                    }
                    limiter.report_success(&site_host);
                    if idx == 0 {
                        *page0.lock().await = Some((text.clone(), final_u.clone()));
                    }
                    let pages = extract_paged_gallery_candidates(&text, &final_u);
                    if !pages.is_empty() {
                        let mut guard = per_page.lock().await;
                        guard[idx] = pages;
                    }
                    return;
                }
            }
        };

        if page_urls.len() >= 3 {
            let need_overview_exts = initial_ext_map.is_none();
            let mut ext_map = initial_ext_map.unwrap_or_default();

            let ov_future = async {
                if need_overview_exts && let Some(g_url) = gallery_url {
                    for retry in 0..2 {
                        let _permit = ctx.host_limiter.acquire(&site_host, site_limit).await;
                        let Ok(ov_resp) = client.get(g_url).headers(headers.clone()).send().await else {
                            return None;
                        };
                        let status = ov_resp.status().as_u16();
                        let ra = ov_resp
                            .headers()
                            .get("Retry-After")
                            .and_then(|v| v.to_str().ok())
                            .and_then(|s| parse_retry_after(Some(s)));
                        let ov_url = ov_resp.url().to_string();
                        let ov_text = ov_resp.text().await.unwrap_or_default();
                        drop(_permit);

                        if status == 429 {
                            ctx.host_limiter.report_429(&site_host, ra);
                            if retry == 0 {
                                continue;
                            }
                            return None;
                        }
                        if status == 200 && !is_cloudflare_challenge(&ov_text, 200) {
                            ctx.host_limiter.report_success(&site_host);
                            let ov_doc = Html::parse_document(&ov_text);
                            return Some(extract_gallery_thumbnail_extensions(&ov_doc, &ov_url));
                        }
                        return None;
                    }
                }
                None
            };

            let (_, _, ov_exts) = tokio::join!(
                fetch_one(0, page_urls[0].clone()),
                fetch_one(1, page_urls[1].clone()),
                ov_future
            );
            if let Some(map) = ov_exts {
                ext_map = map;
            }
            if *blocked.lock().await {
                return GalleryFetchResult::default();
            }

            let total = page_urls.len();

            // (2) Danh sách ảnh nhúng sẵn trong trang đọc: 1 request cho cả chương.
            let html0 = page0.lock().await.clone();
            if let Some((h0, u0)) = html0
                && let Some(list) = extract_embedded_image_list(&h0, &u0, total)
            {
                let mut idxs = vec![total / 2, total - 1];
                idxs.dedup();
                if probe_urls(&client, &headers, &list, &idxs, &ctx.host_limiter).await == Probe::Ok {
                    let cdn_hosts = collect_observed_cdn_hosts(&list);
                    return GalleryFetchResult {
                        pages: list,
                        derived_gallery: true,
                        cdn_hosts,
                        rolling_page_urls: Vec::new(),
                        resolved_page_samples: Vec::new(),
                        failed: false,
                        page_count: total,
                        missing_indices: Vec::new(),
                    };
                }
            }

            // (1) Suy URL theo mẫu số rồi kiểm tra trang 3 và trang cuối bằng request nhẹ.
            let (pattern, legacy, samples_0_1) = {
                let guard = per_page.lock().await;
                (
                    derive_numeric_pattern(&guard[0], &guard[1], total),
                    derive_gallery_image_urls(&guard[0], &guard[1], total, Some(&ext_map)),
                    vec![guard[0].clone(), guard[1].clone()],
                )
            };
            let mut verdict = Probe::Unknown;
            if let Some(pat) = pattern {
                match resolve_numeric_pattern(&client, &headers, &pat, total, &ext_map, &ctx.host_limiter).await {
                    Ok(urls) => {
                        let mut cdn_hosts = pat.hosts.clone();
                        for h in collect_observed_cdn_hosts(&urls) {
                            if !cdn_hosts.contains(&h) {
                                cdn_hosts.push(h);
                            }
                        }
                        return GalleryFetchResult {
                            pages: urls,
                            derived_gallery: true,
                            cdn_hosts,
                            rolling_page_urls: Vec::new(),
                            resolved_page_samples: Vec::new(),
                            failed: false,
                            page_count: total,
                            missing_indices: Vec::new(),
                        };
                    }
                    Err(v) => verdict = v,
                }
            }
            // Mẫu kiểu cũ (1.jpg/2.jpg): chỉ bỏ khi bị 404 rõ ràng; còn không chắc thì giữ hành vi cũ.
            if let Some(d) = legacy
                && verdict != Probe::NotFound
            {
                let cdn_hosts = collect_observed_cdn_hosts(&d);
                return GalleryFetchResult {
                    pages: d,
                    derived_gallery: true,
                    cdn_hosts,
                    rolling_page_urls: Vec::new(),
                    resolved_page_samples: Vec::new(),
                    failed: false,
                    page_count: total,
                    missing_indices: Vec::new(),
                };
            }

            // (2b) HTML chỉ chứa `blob:` (site tự tải ảnh bằng JS rồi tạo blob): không có URL ảnh để suy mẫu.
            // Chỉ mở trình duyệt khi HTML tĩnh của trang 1..2 không cho ra được HAI ảnh khác nhau (đúng điều kiện
            // mà chế độ cuốn chiếu cần để khởi tạo). Không dùng "mẫu rỗng": trang blob vẫn có thể chứa vài ảnh
            // phụ (banner/thumbnail) làm mẫu không rỗng, khi đó cuốn chiếu bật lên và các trang sau báo NO_IMAGES.
            let static_pair_ok = {
                let p1 = pick_gallery_page_image(1, &samples_0_1[0], &samples_0_1[1..]);
                let p2 = pick_gallery_page_image(2, &samples_0_1[1], &samples_0_1[..1]);
                matches!((&p1, &p2), (Some(a), Some(b)) if a != b)
            };
            if !static_pair_ok
                && let Some(browser) = &ctx.browser
                && !ctx.is_cancelled()
                && let Ok(mut sniffed) = browser.sniff_page_images(&page_urls[0]).await
            {
                let mut pat_opt = derive_numeric_pattern_from_sniffed(&sniffed, total);
                if pat_opt.is_none()
                    && page_urls.len() >= 2
                    && !ctx.is_cancelled()
                    && let Ok(sniffed2) = browser.sniff_page_images(&page_urls[1]).await
                {
                    sniffed.extend(sniffed2);
                    pat_opt = derive_numeric_pattern_from_sniffed(&sniffed, total);
                }
                if let Some(pat) = pat_opt
                    && let Ok(urls) = resolve_numeric_pattern(
                        &client,
                        &headers,
                        &pat,
                        total,
                        &HashMap::new(),
                        &ctx.host_limiter,
                    )
                    .await
                {
                    let mut cdn_hosts = pat.hosts.clone();
                    for h in collect_observed_cdn_hosts(&urls) {
                        if !cdn_hosts.contains(&h) {
                            cdn_hosts.push(h);
                        }
                    }
                    return GalleryFetchResult {
                        pages: urls,
                        derived_gallery: true,
                        cdn_hosts,
                        rolling_page_urls: Vec::new(),
                        resolved_page_samples: Vec::new(),
                        failed: false,
                        page_count: total,
                        missing_indices: Vec::new(),
                    };
                }
            }

            // (3) Chế độ cuốn chiếu: chỉ bật khi trang 1..2 thật sự có ảnh khác nhau; ngược lại cắt sớm tránh spam 404/ảnh trùng.
            if ctx.rolling_gallery {
                if samples_0_1[0].is_empty() && samples_0_1[1].is_empty() {
                    return GalleryFetchResult::default();
                }
                let mut initial_pages = Vec::new();
                if let Some(u1) = pick_gallery_page_image(1, &samples_0_1[0], &samples_0_1[1..]) {
                    initial_pages.push(u1);
                    if let Some(u2) = pick_gallery_page_image(2, &samples_0_1[1], &samples_0_1[..1]) {
                        initial_pages.push(u2);
                    }
                }
                if initial_pages.is_empty() || (initial_pages.len() == 2 && initial_pages[0] == initial_pages[1]) {
                    return GalleryFetchResult::default();
                }
                let cdn_hosts = collect_observed_cdn_hosts(&initial_pages);
                return GalleryFetchResult {
                    pages: initial_pages,
                    derived_gallery: false,
                    cdn_hosts,
                    rolling_page_urls: page_urls.to_vec(),
                    resolved_page_samples: samples_0_1,
                    failed: false,
                    page_count: page_urls.len(),
                    missing_indices: Vec::new(),
                };
            }
            if samples_0_1[0].is_empty() && samples_0_1[1].is_empty() {
                return GalleryFetchResult::default();
            }

            let rest_futs: Vec<_> = page_urls
                .iter()
                .enumerate()
                .skip(2)
                .map(|(i, u)| fetch_one(i, u.clone()))
                .collect();
            join_all(rest_futs).await;
        } else {
            let all_futs: Vec<_> = page_urls
                .iter()
                .enumerate()
                .map(|(i, u)| fetch_one(i, u.clone()))
                .collect();
            join_all(all_futs).await;
        }

        if *blocked.lock().await {
            return GalleryFetchResult::default();
        }

        let guard = per_page.lock().await;
        let total_pages = guard.len();
        let filtered_slots = filter_repeated_warning_images_slots(&guard);
        let missing_indices: Vec<usize> = filtered_slots
            .iter()
            .enumerate()
            .filter_map(|(i, o)| if o.is_none() { Some(i + 1) } else { None })
            .collect();
        let pages: Vec<String> = filtered_slots.into_iter().flatten().collect();
        if pages.is_empty() {
            GalleryFetchResult::default()
        } else {
            let cdn_hosts = collect_observed_cdn_hosts(&pages);
            GalleryFetchResult {
                pages,
                derived_gallery: false,
                cdn_hosts,
                rolling_page_urls: Vec::new(),
                resolved_page_samples: Vec::new(),
                failed: false,
                page_count: total_pages,
                missing_indices,
            }
        }
    }

    /// Resolve a single paged-gallery reader page (`page_idx` is 1-based) in rolling mode.
    /// Uses `ctx.host_limiter` for the site host and optional site jitter.
    pub async fn fetch_gallery_page_image(
        &self,
        page_url: &str,
        page_idx: usize,
        referer: &str,
        baseline_samples: &[Vec<String>],
        ctx: &ExtractorContext,
    ) -> Result<(String, Vec<String>), AppError> {
        let client = build_http_client(ctx.allow_private_hosts)?;
        let mut headers = self.build_request_headers(referer, ctx);
        if let Ok(hv) = HeaderValue::from_str(referer) {
            headers.insert(REFERER, hv);
        }
        let site_host = host_port_key(page_url);
        let site_limit = ctx.site_max_connections.max(1);

        let mut last_err = AppError::new(ErrorCode::Network)
            .with_detail(format!("Không thể tải trang đọc {page_url}"));

        for retry in 0..3 {
            if ctx.is_cancelled() {
                return Err(AppError::new(ErrorCode::Cancelled)
                    .with_detail("Đã ngắt sớm chế độ cuốn chiếu."));
            }
            if let Some(d) = site_jitter_sleep_dur(ctx) {
                tokio::time::sleep(d).await;
            }
            if ctx.is_cancelled() {
                return Err(AppError::new(ErrorCode::Cancelled)
                    .with_detail("Đã ngắt sớm chế độ cuốn chiếu."));
            }
            let _permit = ctx.host_limiter.acquire(&site_host, site_limit).await;
            if ctx.is_cancelled() {
                return Err(AppError::new(ErrorCode::Cancelled)
                    .with_detail("Đã ngắt sớm chế độ cuốn chiếu."));
            }
            let resp = match client.get(page_url).headers(headers.clone()).send().await {
                Ok(r) => r,
                Err(e) => {
                    last_err = AppError::new(ErrorCode::Network).with_detail(e.to_string());
                    continue;
                }
            };
            let status = resp.status().as_u16();
            let ra = resp
                .headers()
                .get("Retry-After")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| parse_retry_after(Some(s)));
            let final_u = resp.url().to_string();
            let text = resp.text().await.unwrap_or_default();
            drop(_permit);

            if status == 429 {
                ctx.host_limiter.report_429(&site_host, ra);
                last_err = map_status_error(429, page_url);
                if retry < 2 {
                    continue;
                }
                return Err(last_err);
            }
            if status == 403 && is_crowdsec_or_ip_ban(&text) {
                return Err(firewall_block_error(&text, status, page_url));
            }
            if status == 403 || status == 503 || is_cloudflare_challenge(&text, status) {
                if let Some(browser) = &ctx.browser
                    && !ctx.is_cancelled()
                {
                    let (b_html, b_url) = browser.fetch_series_html(page_url).await?;
                    if detect_block_or_gate(&b_html, 200).is_some() {
                        return Err(firewall_block_error(&b_html, 403, page_url));
                    }
                    ctx.host_limiter.report_success(&site_host);
                    let cands = extract_paged_gallery_candidates(&b_html, &b_url);
                    if let Some(picked) = pick_gallery_page_image(page_idx, &cands, baseline_samples) {
                        return Ok((picked, cands));
                    }
                    return Err(AppError::new(ErrorCode::NoImages)
                        .with_detail(format!("Không tìm thấy ảnh trên trang {page_url}")));
                }
                return Err(firewall_block_error(&text, status, page_url));
            }
            if status != 200 {
                return Err(map_status_error(status, page_url));
            }
            ctx.host_limiter.report_success(&site_host);

            let cands = extract_paged_gallery_candidates(&text, &final_u);
            if let Some(picked) = pick_gallery_page_image(page_idx, &cands, baseline_samples) {
                return Ok((picked, cands));
            }
            if let Some(browser) = &ctx.browser
                && !ctx.is_cancelled()
            {
                let (b_html, b_url) = browser.fetch_series_html(page_url).await?;
                if detect_block_or_gate(&b_html, 200).is_some() {
                    return Err(firewall_block_error(&b_html, 403, page_url));
                }
                let bcands = extract_paged_gallery_candidates(&b_html, &b_url);
                if let Some(picked) = pick_gallery_page_image(page_idx, &bcands, baseline_samples) {
                    return Ok((picked, bcands));
                }
            }
            return Err(AppError::new(ErrorCode::NoImages)
                .with_detail(format!("Không tìm thấy ảnh trên trang {page_url}")));
        }

        Err(last_err)
    }

    pub async fn fetch_metadata(
        &self,
        url: &str,
        ctx: &ExtractorContext,
    ) -> Result<MangaMetadata, AppError> {
        self.fetch_metadata_with_hint(url, ctx, None).await
    }

    pub async fn fetch_metadata_with_hint(
        &self,
        url: &str,
        ctx: &ExtractorContext,
        kind_hint: Option<&str>,
    ) -> Result<MangaMetadata, AppError> {
        let hint_lc = kind_hint.unwrap_or("").trim().to_ascii_lowercase();
        let hint = match hint_lc.as_str() {
            "series" => "series",
            "chapter" => "chapter",
            _ => "",
        };

        let (status, html, final_url) = self.http_get(url, ctx).await?;
        let block = detect_block_or_gate(&html, status);
        if block == Some(BlockOrGate::CrowdSecBan) {
            return Err(firewall_block_error(&html, status, url));
        }

        let mut cand_res = CandidatesResult {
            pages: Vec::new(),
            confidence: 0.0,
            reading_mode: "unknown".to_string(),
            candidate_count: 0,
        };
        let mut chapters = Vec::new();
        let mut kind = "unknown".to_string();
        let mut cf_blocked = block.is_some();
        let need_browser;

        if block.is_none() {
            let (mut cls, is_empty_shell) =
                self.inspect_html_classification(&html, &final_url, Some(hint));
            if let PageKind::ReaderPaged { gallery } = cls.kind {
                return Ok(self.parse_metadata_fields(
                    &html,
                    &final_url,
                    &[],
                    0.9,
                    "paged",
                    Some(&gallery),
                    Vec::new(),
                    "chapter",
                    None,
                ));
            }
            if matches!(cls.kind, PageKind::Listing) {
                return Ok(self.parse_metadata_fields(
                    &html,
                    &final_url,
                    &[],
                    0.0,
                    "unknown",
                    None,
                    Vec::new(),
                    "listing",
                    None,
                ));
            }

            // Trang truyện chỉ có nút "Read Now": đi theo 1 bước tới trang đọc đầu rồi nhận diện gallery.
            if let Some(start) = cls.start_reading_url.take()
                && let Ok((st, start_html, start_final)) = self.http_get(&start, ctx).await
                && st == 200
            {
                let start_gi = {
                    let start_doc = Html::parse_document(&start_html);
                    detect_paged_gallery(&start_doc, &start_final)
                };
                if let Some(gi) = start_gi {
                    let mut meta = self.parse_metadata_fields(
                        &html,
                        &final_url,
                        &[],
                        0.85,
                        "paged",
                        Some(&gi),
                        Vec::new(),
                        "chapter",
                        None,
                    );
                    if let Some(ch) = meta.chapters.first_mut() {
                        ch.url = start_final;
                    }
                    return Ok(meta);
                }
            }

            cand_res = cls.candidates;
            chapters = cls.chapters;
            kind = cls.kind.as_str().to_string();
            let suspicious_single = cand_res.pages.len() <= 2
                && (cls.declared_total_pages.is_some_and(|t| t >= 3)
                    || (!chapters.is_empty() && kind != "series"));

            if !suspicious_single && (kind == "chapter" || kind == "series") {
                return Ok(self.parse_metadata_fields(
                    &html,
                    &final_url,
                    &cand_res.pages,
                    cand_res.confidence,
                    &cand_res.reading_mode,
                    None,
                    chapters,
                    &kind,
                    None,
                ));
            }
            need_browser = is_empty_shell || kind == "unknown" || suspicious_single;
        } else {
            // Age-gate có thể vượt qua nếu trang có ảnh bình thường? Không — ép mở browser để lấy HTML sau gate/CF.
            cf_blocked = true;
            need_browser = true;
        }

        if need_browser {
            if let Some(browser) = &ctx.browser {
                if hint == "chapter" {
                    match browser.extract_chapter(url).await {
                        Ok(chap_res) => {
                            let pw_url = if chap_res.final_url.is_empty() {
                                url.to_string()
                            } else {
                                chap_res.final_url.clone()
                            };
                            let pw_html = if cf_blocked { "" } else { html.as_str() };
                            let res_kind = if chap_res.pages.is_empty() {
                                "unknown"
                            } else {
                                "chapter"
                            };
                            return Ok(self.parse_metadata_fields(
                                pw_html,
                                &pw_url,
                                &chap_res.pages,
                                chap_res.confidence,
                                &chap_res.reading_mode,
                                None,
                                Vec::new(),
                                res_kind,
                                Some(&chap_res.largest_image_url),
                            ));
                        }
                        Err(exc) => {
                            if cf_blocked {
                                return Err(exc);
                            }
                            return Ok(self.parse_metadata_fields(
                                &html,
                                &final_url,
                                &cand_res.pages,
                                cand_res.confidence,
                                &cand_res.reading_mode,
                                None,
                                chapters,
                                "unknown",
                                None,
                            ));
                        }
                    }
                }

                match browser.fetch_series_html(url).await {
                    Ok((pw_html, pw_url)) => {
                        if detect_block_or_gate(&pw_html, 200).is_some() {
                            let target = if pw_url.is_empty() { url } else { &pw_url };
                            return Err(firewall_block_error(&pw_html, 403, target));
                        }
                        let (pw_cls, _) = self.inspect_html_classification(&pw_html, &pw_url, Some(hint));
                        match pw_cls.kind {
                            PageKind::Listing => {
                                return Ok(self.parse_metadata_fields(
                                    &pw_html,
                                    &pw_url,
                                    &[],
                                    0.0,
                                    "unknown",
                                    None,
                                    Vec::new(),
                                    "listing",
                                    None,
                                ));
                            }
                            PageKind::ReaderPaged { gallery } => {
                                return Ok(self.parse_metadata_fields(
                                    &pw_html,
                                    &pw_url,
                                    &[],
                                    0.9,
                                    "paged",
                                    Some(&gallery),
                                    Vec::new(),
                                    "chapter",
                                    None,
                                ));
                            }
                            other_kind => {
                                let mut pw_cand = pw_cls.candidates;
                                let pw_chapters = pw_cls.chapters;
                                let mut pw_kind = other_kind.as_str().to_string();
                                let mut final_pw_url = pw_url.clone();
                                let mut largest_img = String::new();
                                let need_dom_chap = (pw_kind == "unknown"
                                    || (pw_cand.pages.len() <= 2
                                        && pw_cls.declared_total_pages.is_some_and(|t| t >= 3)))
                                    && hint != "series";
                                if need_dom_chap
                                    && let Ok(chap_res) = browser.extract_chapter(url).await
                                    && chap_res.pages.len() >= 3
                                {
                                    pw_cand.pages = chap_res.pages;
                                    pw_cand.confidence = chap_res.confidence;
                                    pw_cand.reading_mode = chap_res.reading_mode;
                                    pw_kind = "chapter".to_string();
                                    largest_img = chap_res.largest_image_url;
                                    if !chap_res.final_url.is_empty() {
                                        final_pw_url = chap_res.final_url;
                                    }
                                }
                                return Ok(self.parse_metadata_fields(
                                    &pw_html,
                                    &final_pw_url,
                                    &pw_cand.pages,
                                    pw_cand.confidence,
                                    &pw_cand.reading_mode,
                                    None,
                                    pw_chapters,
                                    &pw_kind,
                                    Some(&largest_img),
                                ));
                            }
                        }
                    }
                    Err(exc) => {
                        if cf_blocked {
                            return Err(exc);
                        }
                        if !chapters.is_empty() && hint != "chapter" {
                            return Ok(self.parse_metadata_fields(
                                &html,
                                &final_url,
                                &cand_res.pages,
                                cand_res.confidence,
                                &cand_res.reading_mode,
                                None,
                                chapters,
                                "series",
                                None,
                            ));
                        }
                        if !cand_res.pages.is_empty() && hint != "series" {
                            return Ok(self.parse_metadata_fields(
                                &html,
                                &final_url,
                                &cand_res.pages,
                                cand_res.confidence,
                                &cand_res.reading_mode,
                                None,
                                chapters,
                                "chapter",
                                None,
                            ));
                        }
                    }
                }
            } else if cf_blocked {
                return Err(firewall_block_error(&html, status, url));
            }
        }

        Ok(self.parse_metadata_fields(
            &html,
            &final_url,
            &cand_res.pages,
            cand_res.confidence,
            &cand_res.reading_mode,
            None,
            chapters,
            &kind,
            None,
        ))
    }

    pub async fn fetch_chapter_pages(
        &self,
        chapter_url_or_id: &str,
        ctx: &ExtractorContext,
    ) -> Result<ChapterPages, AppError> {
        let (status, html, mut final_url) = self.http_get(chapter_url_or_id, ctx).await?;
        let block = detect_block_or_gate(&html, status);
        if block == Some(BlockOrGate::CrowdSecBan) {
            return Err(firewall_block_error(&html, status, chapter_url_or_id));
        }
        let cf_blocked = block.is_some();

        let mut cand_res = CandidatesResult {
            pages: Vec::new(),
            confidence: 0.0,
            reading_mode: "unknown".to_string(),
            candidate_count: 0,
        };
        let mut derived_gallery = false;
        let mut cdn_hosts: Vec<String> = Vec::new();
        let mut rolling_page_urls: Vec<String> = Vec::new();
        let mut resolved_page_samples: Vec<Vec<String>> = Vec::new();
        let mut mode = "http".to_string();
        let mut doc_title = None;
        let mut empty_js = false;
        let mut declared_total_pages = None;
        let mut total_expected_pages: Option<usize> = None;
        let mut failed_page_indices: Vec<usize> = Vec::new();

        if !cf_blocked {
            let (cls, exts_opt, empty_shell, title_opt) = {
                let doc = Html::parse_document(&html);
                let title_sel = Selector::parse("title").unwrap();
                let t = doc
                    .select(&title_sel)
                    .next()
                    .map(|t| t.text().collect::<String>())
                    .filter(|s| !s.trim().is_empty());
                let empty = Self::is_empty_js_shell(&html, &doc);
                let (chapters, in_ch) = self.extract_chapters_with_scope(&doc, &final_url);
                let path = Url::parse(&final_url)
                    .map(|u| u.path().to_string())
                    .unwrap_or_default();
                let cls = classify_page(
                    &doc,
                    &html,
                    &final_url,
                    chapters,
                    in_ch,
                    CHAPTER_REGEX.is_match(&path),
                    None,
                );
                let exts = match &cls.kind {
                    PageKind::ReaderPaged { gallery } if gallery.is_overview => {
                        Some(extract_gallery_thumbnail_extensions(&doc, &gallery.gallery_url))
                    }
                    _ => None,
                };
                (cls, exts, empty, t)
            };
            doc_title = title_opt;
            empty_js = empty_shell;
            declared_total_pages = cls.declared_total_pages;

            match cls.kind {
                PageKind::Listing => {
                    return Err(AppError::new(ErrorCode::NoImages)
                        .with_message("Đây là trang danh mục/tag, không phải trang chapter để tải.")
                        .with_hint("Hãy mở một truyện cụ thể trên trang rồi dán link đó vào đây.")
                        .with_http_status(422));
                }
                PageKind::ReaderPaged { gallery } => {
                    let g_res = self
                        .fetch_gallery_pages_http(
                            &gallery.page_urls,
                            &final_url,
                            Some(&gallery.gallery_url),
                            exts_opt,
                            ctx,
                        )
                        .await;
                    if !g_res.failed {
                        cand_res = CandidatesResult {
                            candidate_count: if g_res.rolling_page_urls.is_empty() {
                                g_res.pages.len()
                            } else {
                                g_res.rolling_page_urls.len()
                            },
                            pages: g_res.pages,
                            confidence: 0.9,
                            reading_mode: "paged".to_string(),
                        };
                        derived_gallery = g_res.derived_gallery;
                        cdn_hosts = g_res.cdn_hosts;
                        rolling_page_urls = g_res.rolling_page_urls;
                        resolved_page_samples = g_res.resolved_page_samples;
                        total_expected_pages = if g_res.page_count > 0 {
                            Some(g_res.page_count)
                        } else {
                            None
                        };
                        failed_page_indices = g_res.missing_indices;
                    } else {
                        cand_res.reading_mode = "paged".to_string();
                    }
                }
                _ => {
                    cand_res = cls.candidates;
                    cdn_hosts = collect_observed_cdn_hosts(&cand_res.pages);
                }
            }
        }

        let have_rolling = !rolling_page_urls.is_empty();
        let suspicious_single =
            !have_rolling && cand_res.pages.len() <= 2 && declared_total_pages.is_some_and(|t| t >= 3);
        let missing_declared = declared_total_pages
            .is_some_and(|t| !have_rolling && cand_res.pages.len() < t);
        let need_browser = cf_blocked
            || empty_js
            || suspicious_single
            || missing_declared
            || (!have_rolling && (cand_res.pages.len() < 3 || cand_res.confidence < 0.5));
        let mut pw_title = None;

        if need_browser {
            if let Some(browser) = &ctx.browser {
                match browser.extract_chapter(chapter_url_or_id).await {
                    Ok(pw_res) => {
                        if !pw_res.pages.is_empty()
                            && (cf_blocked
                                || pw_res.pages.len() > cand_res.pages.len()
                                || pw_res.confidence > cand_res.confidence)
                        {
                            let pw_pages_len = pw_res.pages.len();
                            cand_res.pages = pw_res.pages;
                            cand_res.confidence = pw_res.confidence;
                            cand_res.reading_mode = pw_res.reading_mode;
                            derived_gallery = pw_res.derived_gallery;
                            total_expected_pages = Some(pw_pages_len);
                            failed_page_indices.clear();
                            if !pw_res.final_url.is_empty() {
                                final_url = pw_res.final_url;
                            }
                            if !pw_res.title.is_empty() {
                                pw_title = Some(pw_res.title);
                            }
                            mode = "playwright".to_string();
                        }
                    }
                    Err(exc) => {
                        if cf_blocked || cand_res.pages.is_empty() {
                            return Err(exc);
                        }
                    }
                }
            } else if cf_blocked && cand_res.pages.is_empty() {
                return Err(firewall_block_error(&html, status, chapter_url_or_id));
            }
        }

        let ch_title = if let Some(m) = CHAPTER_REGEX.captures(&final_url) {
            format!("Chapter {}", &m[1])
        } else if let Some(t) = doc_title {
            Self::clean_title(&t)
        } else if let Some(t) = pw_title {
            Self::clean_title(&t)
        } else {
            "Chapter".to_string()
        };

        let verified_ua = get_domain_user_agent(&ctx.cookies, &final_url)
            .unwrap_or_else(|| DEFAULT_USER_AGENT.to_string());
        let mut req_headers = HashMap::new();
        req_headers.insert("User-Agent".to_string(), verified_ua);
        req_headers.insert("Referer".to_string(), final_url);
        req_headers.insert(
            "Accept".to_string(),
            "image/jpeg,image/png,image/gif,*/*;q=0.8".to_string(), // không xin webp/avif để CDN trả JPEG gốc
        );

        Ok(ChapterPages {
            chapter_id: chapter_url_or_id.to_string(),
            chapter_title: ch_title,
            pages: cand_res.pages,
            headers: req_headers,
            reading_mode: cand_res.reading_mode,
            mode,
            confidence: cand_res.confidence,
            derived_gallery,
            cdn_hosts,
            gallery_page_urls: rolling_page_urls,
            resolved_page_samples,
            total_expected_pages,
            failed_page_indices,
        })
    }
}

pub struct GalleryFetchResult {
    pub pages: Vec<String>,
    pub derived_gallery: bool,
    pub cdn_hosts: Vec<String>,
    pub rolling_page_urls: Vec<String>,
    pub resolved_page_samples: Vec<Vec<String>>,
    pub failed: bool,
    /// Tổng số trang dự kiến (by page_urls.len() hoặc declared total).
    pub page_count: usize,
    /// Chỉ số trang (1-based) không có ảnh dùng được sau khi lọc.
    pub missing_indices: Vec<usize>,
}

impl Default for GalleryFetchResult {
    fn default() -> Self {
        Self {
            pages: Vec::new(),
            derived_gallery: false,
            cdn_hosts: Vec::new(),
            rolling_page_urls: Vec::new(),
            resolved_page_samples: Vec::new(),
            failed: true,
            page_count: 0,
            missing_indices: Vec::new(),
        }
    }
}

fn site_jitter_sleep_dur(ctx: &ExtractorContext) -> Option<Duration> {
    if ctx.site_delay_max_ms == 0 {
        return None;
    }
    let min = ctx.site_delay_min_ms.min(ctx.site_delay_max_ms);
    let ms = rand::thread_rng().gen_range(min..=ctx.site_delay_max_ms);
    (ms > 0).then(|| Duration::from_millis(ms))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Probe {
    Ok,
    NotFound,
    Unknown,
}

/// Request nhẹ (Range 0-0) để biết URL ảnh có tồn tại không, không tải cả ảnh.
async fn probe_image(
    client: &reqwest::Client,
    headers: &reqwest::header::HeaderMap,
    url: &str,
    limiter: &AdaptiveHostLimiter,
) -> Probe {
    use reqwest::header::{ACCEPT, CONTENT_TYPE, HeaderValue, RANGE};
    let mut h = headers.clone();
    h.insert(RANGE, HeaderValue::from_static("bytes=0-0"));
    h.insert(
        ACCEPT,
        HeaderValue::from_static("image/jpeg,image/png,image/gif,*/*;q=0.8"),
    );
    let host = host_port_key(url);
    for retry in 0..2 {
        let _permit = limiter.acquire(&host, 6).await;
        match client.get(url).headers(h.clone()).send().await {
            Ok(r) => {
                let st = r.status().as_u16();
                let ra = r
                    .headers()
                    .get("Retry-After")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| parse_retry_after(Some(s)));
                let ct = r
                    .headers()
                    .get(CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                drop(_permit);

                if st == 429 {
                    limiter.report_429(&host, ra);
                    if retry == 0 {
                        continue;
                    }
                    return Probe::Unknown;
                }
                if st == 404 || st == 410 {
                    return Probe::NotFound;
                }
                if (st == 200 || st == 206)
                    && (ct.starts_with("image/") || ct.contains("octet-stream"))
                {
                    limiter.report_success(&host);
                    return Probe::Ok;
                }
                return Probe::Unknown;
            }
            Err(_) => return Probe::Unknown,
        }
    }
    Probe::Unknown
}

/// Thử lần lượt các chỉ số trang; dừng ngay khi có một trang hỏng.
async fn probe_urls(
    client: &reqwest::Client,
    headers: &reqwest::header::HeaderMap,
    urls: &[String],
    idxs: &[usize],
    limiter: &AdaptiveHostLimiter,
) -> Probe {
    let mut verdict = Probe::Ok;
    for &i in idxs {
        let Some(u) = urls.get(i) else { continue };
        match probe_image(client, headers, u, limiter).await {
            Probe::Ok => {}
            Probe::NotFound => return Probe::NotFound,
            Probe::Unknown => verdict = Probe::Unknown,
        }
        if verdict == Probe::Unknown {
            return verdict;
        }
    }
    verdict
}

/// Thử probe tại từng chỉ số trang; nếu có nhiều hơn 1 CDN host đã thấy thật và host chính 404/lỗi,
/// tự động thử sang các CDN host còn lại và cập nhật URL làm việc.
async fn probe_urls_with_host_failover(
    client: &reqwest::Client,
    headers: &reqwest::header::HeaderMap,
    urls: &mut [String],
    idxs: &[usize],
    observed_hosts: &[String],
    limiter: &AdaptiveHostLimiter,
) -> Probe {
    let mut verdict = Probe::Ok;
    for &i in idxs {
        let Some(orig_url) = urls.get(i).cloned() else {
            continue;
        };
        let mut res = probe_image(client, headers, &orig_url, limiter).await;
        if res != Probe::Ok && observed_hosts.len() > 1 {
            let orig_host = Url::parse(&orig_url)
                .ok()
                .and_then(|u| {
                    u.host_str().map(|h| match u.port() {
                        Some(p) => format!("{}:{p}", h.to_ascii_lowercase()),
                        None => h.to_ascii_lowercase(),
                    })
                })
                .unwrap_or_default();
            for alt_host in observed_hosts {
                if alt_host.eq_ignore_ascii_case(&orig_host) {
                    continue;
                }
                if let Some(alt_url) = rewrite_url_host(&orig_url, alt_host) {
                    let alt_res = probe_image(client, headers, &alt_url, limiter).await;
                    if alt_res == Probe::Ok {
                        urls[i] = alt_url;
                        res = Probe::Ok;
                        break;
                    }
                    if res == Probe::Unknown && alt_res == Probe::NotFound {
                        res = Probe::NotFound;
                    }
                }
            }
        }
        match res {
            Probe::Ok => {}
            Probe::NotFound => return Probe::NotFound,
            Probe::Unknown => verdict = Probe::Unknown,
        }
        if verdict == Probe::Unknown {
            return verdict;
        }
    }
    verdict
}

/// Dựng URL theo mẫu và xác minh trang 3 + trang cuối. Đuôi file thử theo thang
/// (đuôi mẫu → jpg → webp → png → avif ...) khi gặp 404, hỗ trợ failover giữa các host mẫu.
async fn resolve_numeric_pattern(
    client: &reqwest::Client,
    headers: &reqwest::header::HeaderMap,
    pat: &ImagePattern,
    total: usize,
    ext_map: &HashMap<usize, String>,
    limiter: &AdaptiveHostLimiter,
) -> Result<Vec<String>, Probe> {
    let mut idxs = vec![2usize];
    if total > 3 {
        let mut last = total - 1;
        // Nhiều host: chọn trang cuối khác chẵn/lẻ với trang 3 để kiểm cả hai host.
        if pat.hosts.len() > 1 && last % 2 == 0 {
            last -= 1;
        }
        if last > 2 {
            idxs.push(last);
        }
    }
    let mut ladder: Vec<String> = Vec::new();
    for e in [
        pat.ext_default.as_str(),
        pat.ext_first.as_str(),
        ".jpg",
        ".webp",
        ".png",
        ".avif",
        ".jpeg",
        ".gif",
    ] {
        if !ladder.iter().any(|x| x == e) {
            ladder.push(e.to_string());
        }
    }
    let mut last_verdict = Probe::Unknown;
    for ext in ladder {
        let mut urls = pat.build_urls(total, Some(ext_map), &ext);
        match probe_urls_with_host_failover(client, headers, &mut urls, &idxs, &pat.hosts, limiter).await {
            Probe::Ok => return Ok(urls),
            Probe::NotFound => last_verdict = Probe::NotFound,
            Probe::Unknown => return Err(Probe::Unknown),
        }
    }
    Err(last_verdict)
}
