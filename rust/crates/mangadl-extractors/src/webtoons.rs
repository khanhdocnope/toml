use crate::ExtractorContext;
use crate::http::{build_http_client, header_map_from_pairs, map_status_error};
use mangadl_core::DEFAULT_USER_AGENT;
use mangadl_core::errors::{AppError, ErrorCode};
use mangadl_core::models::{ChapterInfo, ChapterPages, MangaMetadata};
use regex::Regex;
use scraper::{Html, Selector};
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use url::Url;

static TITLE_NO_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"title_no=(\d+)").expect("title_no regex"));
static EPISODE_NO_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"episode_no=(\d+)").expect("episode_no regex"));
static DIGITS_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d+").expect("digits regex"));

#[derive(Debug, Default, Clone)]
pub struct WebtoonsExtractor;

impl WebtoonsExtractor {
    pub fn new() -> Self {
        Self
    }

    pub fn can_handle(url: &str) -> bool {
        url.to_ascii_lowercase().contains("webtoons.com")
    }

    pub fn extract_title_no(url: &str) -> String {
        if let Ok(parsed) = Url::parse(url) {
            for (k, v) in parsed.query_pairs() {
                if k == "title_no" || k == "titleNo" {
                    return v.into_owned();
                }
            }
        }
        TITLE_NO_RE
            .captures(url)
            .map(|c| c[1].to_string())
            .unwrap_or_default()
    }

    pub fn extract_episode_no(url: &str) -> String {
        if let Ok(parsed) = Url::parse(url) {
            for (k, v) in parsed.query_pairs() {
                if k == "episode_no" || k == "episodeNo" {
                    return v.into_owned();
                }
            }
        }
        EPISODE_NO_RE
            .captures(url)
            .map(|c| c[1].to_string())
            .unwrap_or_default()
    }

    pub fn normalize_series_url(url: &str) -> String {
        let title_no = Self::extract_title_no(url);
        if let Some((before, _)) = url.split_once("/viewer") {
            let trimmed = before.trim_end_matches('/');
            let parts: Vec<&str> = trimmed.split('/').collect();
            let base = if parts.len() > 5 {
                parts[..parts.len() - 1].join("/")
            } else {
                trimmed.to_string()
            };
            return format!("{base}/list?title_no={title_no}");
        }
        url.to_string()
    }

    fn text_or_attr(doc: &Html, selectors: &[(&str, Option<&str>)]) -> Option<String> {
        for (sel_str, attr) in selectors {
            let Ok(sel) = Selector::parse(sel_str) else {
                continue;
            };
            if let Some(el) = doc.select(&sel).next() {
                let val = match attr {
                    Some(a) => el.value().attr(a).unwrap_or("").trim().to_string(),
                    None => el
                        .text()
                        .collect::<Vec<_>>()
                        .join(" ")
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" "),
                };
                if !val.is_empty() {
                    return Some(val);
                }
            }
        }
        None
    }

    pub fn parse_metadata_html(html: &str, list_url: &str, title_no: &str) -> MangaMetadata {
        let doc = Html::parse_document(html);
        let title = Self::text_or_attr(
            &doc,
            &[
                (".subj_info .subj", None),
                (".detail_header .subj", None),
                ("h1.subj", None),
                ("meta[property='og:title']", Some("content")),
            ],
        )
        .unwrap_or_else(|| format!("Webtoon {title_no}"));

        let author = Self::text_or_attr(
            &doc,
            &[
                (".subj_info .author", None),
                (".detail_header .author", None),
                ("a.author", None),
                ("meta[property='com-linewebtoon:webtoon:author']", Some("content")),
            ],
        )
        .unwrap_or_else(|| "Unknown".to_string());

        let description = Self::text_or_attr(
            &doc,
            &[
                ("p.summary", None),
                (".detail_body .summary", None),
                ("meta[property='og:description']", Some("content")),
            ],
        )
        .unwrap_or_default();

        let cover_url = Self::text_or_attr(
            &doc,
            &[
                (".detail_header .thmb img", Some("src")),
                (".subj_info .thmb img", Some("src")),
                ("meta[property='og:image']", Some("content")),
            ],
        )
        .unwrap_or_default();

        let completed_sel = Selector::parse(".txt_ico_completed, .completed").unwrap();
        let status = if doc.select(&completed_sel).next().is_some() {
            "Completed".to_string()
        } else {
            "Ongoing".to_string()
        };

        MangaMetadata {
            id: if title_no.is_empty() {
                "webtoon".to_string()
            } else {
                title_no.to_string()
            },
            title,
            description,
            cover_url,
            author,
            status,
            source: "webtoons".to_string(),
            chapters: Vec::new(),
            url: list_url.to_string(),
            kind: "series".to_string(),
            reading_mode: "vertical".to_string(),
            confidence: 1.0,
            site: "webtoons.com".to_string(),
            image_count: None,
        }
    }

    fn collect_page_chapters(
        doc: &Html,
        list_url: &str,
        visited: &mut HashSet<String>,
        chapters: &mut Vec<ChapterInfo>,
    ) -> usize {
        let base_parsed = Url::parse(list_url).ok();
        let item_sel = Selector::parse("#_listUl li, ul#_episodeList li, .detail_lst li").unwrap();
        let a_sel = Selector::parse("a").unwrap();
        let tx_sel = Selector::parse(".tx").unwrap();
        let subj_span_sel = Selector::parse(".subj span").unwrap();
        let subj_sel = Selector::parse(".subj").unwrap();
        let date_sel = Selector::parse(".date").unwrap();

        let mut new_found = 0usize;
        for item in doc.select(&item_sel) {
            let Some(link) = item.select(&a_sel).next() else {
                continue;
            };
            let Some(href_raw) = link.value().attr("href") else {
                continue;
            };
            let href = match &base_parsed {
                Some(b) => b.join(href_raw).map(String::from).unwrap_or_else(|_| href_raw.to_string()),
                None => href_raw.to_string(),
            };

            let mut ep_no = item
                .value()
                .attr("data-episode-no")
                .map(str::to_string)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| Self::extract_episode_no(&href));

            if ep_no.is_empty()
                && let Some(tx) = item.select(&tx_sel).next()
            {
                let t = tx.text().collect::<String>();
                if let Some(m) = DIGITS_RE.find(&t) {
                    ep_no = m.as_str().to_string();
                }
            }

            if ep_no.is_empty() || !visited.insert(ep_no.clone()) {
                continue;
            }
            new_found += 1;

            let ep_title = item
                .select(&subj_span_sel)
                .next()
                .or_else(|| item.select(&subj_sel).next())
                .map(|el| {
                    el.text()
                        .collect::<Vec<_>>()
                        .join(" ")
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("Episode {ep_no}"));

            let ep_date = item
                .select(&date_sel)
                .next()
                .map(|el| {
                    el.text()
                        .collect::<Vec<_>>()
                        .join(" ")
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .filter(|s| !s.is_empty());

            chapters.push(ChapterInfo {
                id: ep_no.clone(),
                title: ep_title,
                chapter_number: ep_no,
                url: href,
                upload_date: ep_date,
            });
        }
        new_found
    }

    pub async fn fetch_metadata(
        &self,
        url: &str,
        ctx: &ExtractorContext,
    ) -> Result<MangaMetadata, AppError> {
        let list_url = Self::normalize_series_url(url);
        let title_no = Self::extract_title_no(&list_url);
        let client = build_http_client(ctx.allow_private_hosts)?;
        let headers = header_map_from_pairs([
            ("User-Agent", DEFAULT_USER_AGENT),
            ("Referer", "https://www.webtoons.com/"),
            ("Accept-Language", "en-US,en;q=0.9"),
        ]);

        let resp = client
            .get(&list_url)
            .headers(headers.clone())
            .send()
            .await
            .map_err(|e| AppError::new(ErrorCode::Network).with_detail(e.to_string()))?;
        let status = resp.status().as_u16();
        if status >= 400 {
            return Err(map_status_error(status, &list_url));
        }
        let html = resp
            .text()
            .await
            .map_err(|e| AppError::new(ErrorCode::Network).with_detail(e.to_string()))?;

        let mut meta = Self::parse_metadata_html(&html, &list_url, &title_no);
        let mut current_html = html;
        let mut chapters = Vec::new();
        let mut visited = HashSet::new();

        let paginate_sel = Selector::parse(".paginate a[href]").unwrap();
        let mut current_page = 1usize;
        let max_pages = 50usize;

        while current_page <= max_pages {
            if current_page > 1 {
                let page_url = format!("{list_url}&page={current_page}");
                let Ok(page_resp) = client.get(&page_url).headers(headers.clone()).send().await else {
                    break;
                };
                if page_resp.status().as_u16() != 200 {
                    break;
                }
                let Ok(page_html) = page_resp.text().await else {
                    break;
                };
                current_html = page_html;
            }

            let next_needle = format!("page={}", current_page + 1);
            let (new_found, has_next) = {
                let doc = Html::parse_document(&current_html);
                let found = Self::collect_page_chapters(&doc, &list_url, &mut visited, &mut chapters);
                let next = doc.select(&paginate_sel).any(|a| {
                    a.value()
                        .attr("href")
                        .is_some_and(|h| h.contains(&next_needle))
                });
                (found, next)
            };
            if new_found == 0 || !has_next {
                break;
            }
            current_page += 1;
        }

        chapters.sort_by(|a, b| {
            let fa = a.chapter_number.parse::<f64>().unwrap_or(0.0);
            let fb = b.chapter_number.parse::<f64>().unwrap_or(0.0);
            fa.partial_cmp(&fb).unwrap_or(std::cmp::Ordering::Equal)
        });
        meta.chapters = chapters;
        Ok(meta)
    }

    pub async fn fetch_chapter_pages(
        &self,
        chapter_url_or_id: &str,
        ctx: &ExtractorContext,
    ) -> Result<ChapterPages, AppError> {
        if !chapter_url_or_id.starts_with("http") {
            return Err(AppError::new(ErrorCode::InvalidUrl).with_detail(format!(
                "Cannot resolve chapter pages for non-URL Webtoons identifier: {chapter_url_or_id}"
            )));
        }
        let ep_no = Self::extract_episode_no(chapter_url_or_id);
        let client = build_http_client(ctx.allow_private_hosts)?;
        let headers = header_map_from_pairs([
            ("User-Agent", DEFAULT_USER_AGENT),
            ("Referer", chapter_url_or_id),
            ("Accept-Language", "en-US,en;q=0.9"),
        ]);

        let resp = client
            .get(chapter_url_or_id)
            .headers(headers)
            .send()
            .await
            .map_err(|e| AppError::new(ErrorCode::Network).with_detail(e.to_string()))?;
        let status = resp.status().as_u16();
        if status >= 400 {
            return Err(map_status_error(status, chapter_url_or_id));
        }
        let html = resp
            .text()
            .await
            .map_err(|e| AppError::new(ErrorCode::Network).with_detail(e.to_string()))?;

        let doc = Html::parse_document(&html);
        let title = Self::text_or_attr(
            &doc,
            &[
                (".subj_episode", None),
                ("h1.subj_episode", None),
                (".subj", None),
            ],
        )
        .unwrap_or_else(|| format!("Episode {ep_no}"));

        let img_sel = Selector::parse("#_imageList img, .viewer_img img, .viewer_lst img").unwrap();
        let mut pages = Vec::new();
        for img in doc.select(&img_sel) {
            let src = img
                .value()
                .attr("data-url")
                .or_else(|| img.value().attr("src"));
            let Some(raw) = src else {
                continue;
            };
            if raw.contains("bg_trans") || raw.contains("blank.gif") {
                continue;
            }
            pages.push(raw.to_string());
        }

        let mut out_headers = HashMap::new();
        out_headers.insert(
            "Referer".to_string(),
            "https://www.webtoons.com/".to_string(),
        );
        out_headers.insert("User-Agent".to_string(), DEFAULT_USER_AGENT.to_string());

        Ok(ChapterPages {
            chapter_id: ep_no,
            chapter_title: title,
            pages,
            headers: out_headers,
            reading_mode: "vertical".to_string(),
            mode: "http".to_string(),
            confidence: 1.0,
            derived_gallery: false,
            ..Default::default()
        })
    }
}
