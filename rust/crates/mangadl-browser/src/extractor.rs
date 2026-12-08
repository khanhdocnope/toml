use crate::pool::CdpPool;
use async_trait::async_trait;
use chromiumoxide::cdp::browser_protocol::input::{
    DispatchKeyEventParams, DispatchKeyEventType,
};
use chromiumoxide::cdp::browser_protocol::network::{
    EnableParams as NetworkEnableParams, EventLoadingFinished, EventResponseReceived,
};
use futures_util::StreamExt;
use mangadl_cookies::CookieStore;
use mangadl_core::DEFAULT_USER_AGENT;
use mangadl_core::errors::{AppError, ErrorCode};
use mangadl_extractors::candidates::{
    derive_gallery_image_urls, detect_reading_mode, extract_gallery_thumbnail_extensions,
    extract_image_candidates, extract_paged_gallery_candidates, filter_repeated_warning_images,
    is_banner_aspect_ratio, is_negative_url,
};
use mangadl_extractors::classifier::{PageKind, classify_html};
use mangadl_extractors::http::{build_http_client, header_map_from_pairs};
use mangadl_extractors::{
    BlockOrGate, BrowserBackend, BrowserChapterResult, build_cookie_header_for_url,
    clean_site_name, detect_block_or_gate, firewall_block_error, get_domain_user_agent,
    is_cloudflare_challenge,
};
use regex::Regex;
use reqwest::header::{COOKIE, HeaderValue};
use scraper::{Html, Selector};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::LazyLock;
use std::time::Duration;
use tokio::sync::{Mutex, Semaphore};
use url::Url;

const MIN_INTERCEPTED_IMAGE_BYTES: usize = 50 * 1024;
static NUMERIC_STEM_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(\d+)$").expect("numeric stem"));

fn extract_numeric_name(raw_url: &str) -> Option<usize> {
    let parsed = Url::parse(raw_url).ok()?;
    let base = parsed.path().rsplit('/').next().unwrap_or("");
    let stem = base.rsplit_once('.').map(|(s, _)| s).unwrap_or(base);
    NUMERIC_STEM_RE
        .captures(stem)
        .and_then(|c| c[1].parse::<usize>().ok())
}

pub fn order_intercepted_urls(urls: &[String]) -> Vec<String> {
    let mut deduped = Vec::new();
    let mut seen = HashSet::new();
    for u in urls {
        if seen.insert(u.clone()) {
            deduped.push(u.clone());
        }
    }
    if deduped.len() < 2 {
        return deduped;
    }
    let nums: Vec<Option<usize>> = deduped.iter().map(|u| extract_numeric_name(u)).collect();
    let numeric_count = nums.iter().filter(|n| n.is_some()).count();
    if numeric_count * 10 >= deduped.len() * 7 {
        let mut indexed: Vec<(usize, String)> = deduped.into_iter().enumerate().collect();
        indexed.sort_by_key(|(idx, u)| (extract_numeric_name(u).unwrap_or(1_000_000_000), *idx));
        return indexed.into_iter().map(|(_, u)| u).collect();
    }
    deduped
}

fn cloudflare_error(domain: &str) -> AppError {
    AppError::new(ErrorCode::CloudflareChallenge)
        .with_message(format!("Trang {domain} yêu cầu xác minh Cloudflare."))
        .with_hint("Mở Cài đặt -> Cookies, thêm hoặc cập nhật cookies cho domain này rồi thử lại.")
        .with_http_status(403)
}

async fn scroll_lazy_load(page: &chromiumoxide::Page, max_steps: usize, step_delay_ms: u64) {
    let mut unchanged = 0usize;
    let mut prev_height: i64 = -1;

    for _ in 0..max_steps {
        let Ok(metrics) = page
            .evaluate(
                r#"() => {
                    const h = Math.max(
                        document.body ? document.body.scrollHeight : 0,
                        document.documentElement ? document.documentElement.scrollHeight : 0
                    );
                    const vh = window.innerHeight || 900;
                    const y = window.scrollY || window.pageYOffset || 0;
                    window.scrollBy(0, vh);
                    return { h, vh, y };
                }"#,
            )
            .await
        else {
            break;
        };

        let m_val = metrics.into_value::<serde_json::Value>().unwrap_or_default();
        let vh = m_val["vh"].as_i64().unwrap_or(900);
        let y = m_val["y"].as_i64().unwrap_or(0);

        tokio::time::sleep(Duration::from_millis(step_delay_ms)).await;

        let new_height = page
            .evaluate(
                r#"() => Math.max(
                    document.body ? document.body.scrollHeight : 0,
                    document.documentElement ? document.documentElement.scrollHeight : 0
                )"#,
            )
            .await
            .ok()
            .and_then(|v| v.into_value::<i64>().ok())
            .unwrap_or(prev_height);

        let at_bottom = (y + vh) >= (new_height - 5);
        if new_height == prev_height && at_bottom {
            unchanged += 1;
            if unchanged >= 3 {
                break;
            }
        } else {
            unchanged = 0;
        }
        prev_height = new_height;
    }

    let _ = page.evaluate("window.scrollTo(0, 0)").await;
}

async fn collect_rendered_image_info(
    page: &chromiumoxide::Page,
    urls: &[String],
    base_url: &str,
) -> (Vec<(u32, u32)>, HashSet<String>, String) {
    let base_host = Url::parse(base_url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_ascii_lowercase))
        .map(|h| h.strip_prefix("www.").unwrap_or(&h).to_string())
        .unwrap_or_default();

    let urls_json = serde_json::to_string(urls).unwrap_or_else(|_| "[]".to_string());
    let base_host_json = serde_json::to_string(&base_host).unwrap_or_else(|_| "\"\"".to_string());
    let script = format!(
        r#"(() => {{
            const set = new Set({urls_json});
            const baseHost = {base_host_json};
            const dims = [];
            const blocked = [];
            const imgExtRe = /\.(?:jpe?g|png|webp|avif|gif)(?:\?|$)/i;
            const negRe = /(?:^|[^a-z0-9])(banner|ads?|advert|catfish|sponsor|popup|floating|quang[-_]?cao)(?:[^a-z0-9]|$)/i;
            for (const img of document.querySelectorAll('img')) {{
                const src = img.currentSrc || img.src || img.getAttribute('data-src') || '';
                if (!src) continue;
                const w = img.naturalWidth || img.clientWidth || 0;
                const h = img.naturalHeight || img.clientHeight || 0;
                let isAd = false;
                const anchor = img.closest('a[href]');
                if (anchor) {{
                    const href = (anchor.getAttribute('href') || '').trim();
                    if (href && !href.startsWith('#') && !href.startsWith('javascript:')) {{
                        try {{
                            const u = new URL(href, location.href);
                            const hHost = u.hostname.toLowerCase().replace(/^www\./, '');
                            if (baseHost && hHost && hHost !== baseHost && !imgExtRe.test(u.pathname)) {{
                                isAd = true;
                            }}
                        }} catch (e) {{}}
                    }}
                }}
                let ancText = '';
                let cur = img.parentElement;
                for (let i = 0; i < 4 && cur; i++) {{
                    ancText += ' ' + (cur.className || '') + ' ' + (cur.id || '');
                    cur = cur.parentElement;
                }}
                if (negRe.test(ancText)) isAd = true;
                if (isAd) blocked.push(src);
                if (set.has(src) || w >= 120) {{
                    if (w > 0 && h > 0) {{
                        dims.push([src, w, h, set.has(src) || w >= 250]);
                    }}
                }}
            }}
            return {{ dims, blocked }};
        }})()"#
    );

    let Ok(eval_res) = page.evaluate(script).await else {
        return (Vec::new(), HashSet::new(), String::new());
    };
    let Ok(val) = eval_res.into_value::<serde_json::Value>() else {
        return (Vec::new(), HashSet::new(), String::new());
    };

    let mut blocked_urls: HashSet<String> = val["blocked"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();

    let mut valid_dims = Vec::new();
    let mut largest_image_url = String::new();
    let mut largest_area: u64 = 0;

    if let Some(dims_arr) = val["dims"].as_array() {
        for item in dims_arr {
            let Some(row) = item.as_array() else {
                continue;
            };
            if row.len() < 4 {
                continue;
            }
            let Some(src) = row[0].as_str() else {
                continue;
            };
            let w = row[1].as_u64().unwrap_or(0) as u32;
            let h = row[2].as_u64().unwrap_or(0) as u32;
            let include_for_mode = row[3].as_bool().unwrap_or(false);

            if is_banner_aspect_ratio(Some(w), Some(h)) {
                blocked_urls.insert(src.to_string());
                continue;
            }
            if include_for_mode {
                valid_dims.push((w, h));
            }
            if !blocked_urls.contains(src) && w >= 120 && h >= 150 {
                let area = (w as u64) * (h as u64);
                if area > largest_area {
                    largest_area = area;
                    largest_image_url = src.to_string();
                }
            }
        }
    }

    (valid_dims, blocked_urls, largest_image_url)
}

async fn wait_for_spa_hydration(page: &chromiumoxide::Page) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(6);
    let check_js = "() => (document.body?.innerText?.trim()?.length || 0) >= 150 || document.querySelectorAll('a').length >= 15";
    loop {
        let ready = page
            .evaluate(check_js)
            .await
            .ok()
            .and_then(|v| v.into_value::<bool>().ok())
            .unwrap_or(false);
        if ready || tokio::time::Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

async fn wait_for_chapter_spa_hydration(page: &chromiumoxide::Page) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(6);
    let check_js = "() => document.querySelectorAll('img').length >= 1 || document.querySelectorAll('canvas').length >= 1 || (document.body?.innerText?.trim()?.length || 0) >= 200";
    loop {
        let ready = page
            .evaluate(check_js)
            .await
            .ok()
            .and_then(|v| v.into_value::<bool>().ok())
            .unwrap_or(false);
        if ready || tokio::time::Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

async fn extract_canvas_fallback(page: &chromiumoxide::Page) -> Vec<String> {
    let script = r#"() => {
        const out = [];
        for (const canvas of document.querySelectorAll('canvas')) {
            if (canvas.width >= 300 && canvas.height >= 300) {
                try {
                    const url = canvas.toDataURL('image/png');
                    if (url && url.startsWith('data:image/')) out.push(url);
                } catch (e) {}
            }
        }
        return out;
    }"#;
    page.evaluate(script)
        .await
        .ok()
        .and_then(|v| v.into_value::<Vec<String>>().ok())
        .map(|v| {
            v.into_iter()
                .filter(|u| u.starts_with("data:image/"))
                .collect()
        })
        .unwrap_or_default()
}

async fn click_load_more_js(page: &chromiumoxide::Page) -> bool {
    let script = r#"() => {
        const isVisible = (el) => {
            const r = el.getBoundingClientRect();
            const st = window.getComputedStyle(el);
            return r.width > 0 && r.height > 0 && st.visibility !== 'hidden' && st.display !== 'none';
        };
        const textMatches = ['xem thêm', 'load more', 'show more', 'show all'];
        for (const el of document.querySelectorAll('button, a')) {
            if (!isVisible(el)) continue;
            const txt = (el.innerText || el.textContent || '').trim().toLowerCase();
            if (textMatches.some(t => txt.includes(t))) {
                el.scrollIntoView({ block: 'center' });
                el.click();
                return true;
            }
        }
        const cssSelectors = ['.load-more', '.btn-load-more', '#load-more', '.show-more-chapters', '.btn-show-more'];
        for (const sel of cssSelectors) {
            const el = document.querySelector(sel);
            if (el && isVisible(el)) {
                el.scrollIntoView({ block: 'center' });
                el.click();
                return true;
            }
        }
        return false;
    }"#;
    page.evaluate(script)
        .await
        .ok()
        .and_then(|v| v.into_value::<bool>().ok())
        .unwrap_or(false)
}

async fn click_next_page_js(page: &chromiumoxide::Page) -> bool {
    let script = r#"() => {
        const isUsable = (el) => {
            if (!el) return false;
            const r = el.getBoundingClientRect();
            const st = window.getComputedStyle(el);
            if (r.width <= 0 || r.height <= 0 || st.visibility === 'hidden' || st.display === 'none') return false;
            if (el.hasAttribute('disabled')) return false;
            const cls = (el.className || '').toString().toLowerCase();
            if (cls.includes('disabled')) return false;
            return true;
        };
        const cssSelectors = [
            "a[rel='next']", "a.next-page", "button.next-page", ".btn-next",
            "a.next_page", ".nav-next a", "button[aria-label*='Next' i]", "a[aria-label*='Next' i]"
        ];
        for (const sel of cssSelectors) {
            const el = document.querySelector(sel);
            if (isUsable(el)) {
                el.click();
                return true;
            }
        }
        const patterns = [
            { tag: 'button', text: 'next' },
            { tag: 'a', text: 'next page' },
            { tag: 'a', text: 'trang sau' }
        ];
        for (const p of patterns) {
            for (const el of document.querySelectorAll(p.tag)) {
                const txt = (el.innerText || el.textContent || '').trim().toLowerCase();
                if (txt.includes(p.text) && isUsable(el)) {
                    el.click();
                    return true;
                }
            }
        }
        return false;
    }"#;
    page.evaluate(script)
        .await
        .ok()
        .and_then(|v| v.into_value::<bool>().ok())
        .unwrap_or(false)
}

async fn try_paged_navigation(
    page: &chromiumoxide::Page,
    initial_pages: &[String],
    base_url: &str,
    max_turns: usize,
) -> Vec<String> {
    let mut per_page_lists: Vec<Vec<String>> = if initial_pages.is_empty() {
        Vec::new()
    } else {
        vec![initial_pages.to_vec()]
    };
    let mut seen_last: HashSet<String> = initial_pages.iter().cloned().collect();
    let mut no_new_streak = 0usize;

    for _ in 0..max_turns {
        let clicked = click_next_page_js(page).await;
        if !clicked {
            let down = DispatchKeyEventParams::builder()
                .r#type(DispatchKeyEventType::RawKeyDown)
                .key("ArrowRight")
                .code("ArrowRight")
                .windows_virtual_key_code(39)
                .build()
                .unwrap();
            let up = DispatchKeyEventParams::builder()
                .r#type(DispatchKeyEventType::KeyUp)
                .key("ArrowRight")
                .code("ArrowRight")
                .windows_virtual_key_code(39)
                .build()
                .unwrap();
            if page.execute(down).await.is_err() {
                break;
            }
            let _ = page.execute(up).await;
        }

        tokio::time::sleep(Duration::from_millis(450)).await;
        let Ok(html) = page.content().await else {
            break;
        };
        let cur_url = page.url().await.ok().flatten().unwrap_or_else(|| base_url.to_string());
        let res = extract_image_candidates(&html, &cur_url);
        let new_unique: Vec<String> = res
            .pages
            .iter()
            .filter(|u| !seen_last.contains(*u))
            .cloned()
            .collect();
        if !res.pages.is_empty() {
            per_page_lists.push(res.pages);
        }
        if new_unique.is_empty() {
            no_new_streak += 1;
            if no_new_streak >= 3 {
                break;
            }
        } else {
            seen_last.extend(new_unique);
            no_new_streak = 0;
        }
    }

    filter_repeated_warning_images(&per_page_lists)
}

async fn fetch_gallery_pages_via_session(
    cookies: &CookieStore,
    page_urls: &[String],
    referer: &str,
    gallery_url: Option<&str>,
    initial_ext_map: Option<HashMap<usize, String>>,
    allow_private: bool,
) -> (Vec<String>, bool, bool) {
    let Ok(client) = build_http_client(allow_private) else {
        return (Vec::new(), false, false);
    };
    let ua = get_domain_user_agent(cookies, referer).unwrap_or_else(|| DEFAULT_USER_AGENT.to_string());
    let mut headers = header_map_from_pairs([
        ("User-Agent", ua.as_str()),
        ("Referer", referer),
        (
            "Accept",
            "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
        ),
    ]);
    if let Some(ch) = build_cookie_header_for_url(cookies, referer)
        && let Ok(hv) = HeaderValue::from_str(&ch)
    {
        headers.insert(COOKIE, hv);
    }

    let sem = Arc::new(Semaphore::new(3));
    let per_page = Arc::new(Mutex::new(vec![Vec::<String>::new(); page_urls.len()]));
    let blocked = Arc::new(Mutex::new(false));

    let fetch_one = |idx: usize, p_url: String| {
        let client = client.clone();
        let headers = headers.clone();
        let sem = sem.clone();
        let per_page = per_page.clone();
        let blocked = blocked.clone();
        async move {
            let Ok(_permit) = sem.acquire().await else {
                return;
            };
            if *blocked.lock().await {
                return;
            }
            let Ok(resp) = client.get(&p_url).headers(headers).send().await else {
                return;
            };
            let status = resp.status().as_u16();
            let final_u = resp.url().to_string();
            let text = resp.text().await.unwrap_or_default();
            if status == 403 || status == 503 || is_cloudflare_challenge(&text, status) {
                *blocked.lock().await = true;
                return;
            }
            if status == 200 {
                let pages = extract_paged_gallery_candidates(&text, &final_u);
                if !pages.is_empty() {
                    per_page.lock().await[idx] = pages;
                }
            }
        }
    };

    if page_urls.len() >= 3 {
        let need_overview_exts = initial_ext_map.is_none();
        let mut ext_map = initial_ext_map.unwrap_or_default();
        let ov_fut = async {
            if need_overview_exts
                && let Some(g) = gallery_url
                && let Ok(r) = client.get(g).headers(headers.clone()).send().await
                && r.status().as_u16() == 200
            {
                let ov_u = r.url().to_string();
                let ov_t = r.text().await.unwrap_or_default();
                if !is_cloudflare_challenge(&ov_t, 200) {
                    return Some(extract_gallery_thumbnail_extensions(&Html::parse_document(&ov_t), &ov_u));
                }
            }
            None
        };

        let (_, _, ov_exts) = tokio::join!(
            fetch_one(0, page_urls[0].clone()),
            fetch_one(1, page_urls[1].clone()),
            ov_fut
        );
        if let Some(m) = ov_exts {
            ext_map = m;
        }
        if *blocked.lock().await {
            return (Vec::new(), true, false);
        }

        let derived = {
            let guard = per_page.lock().await;
            derive_gallery_image_urls(&guard[0], &guard[1], page_urls.len(), Some(&ext_map))
        };
        if let Some(d) = derived {
            return (d, false, true);
        }

        let rest: Vec<_> = page_urls
            .iter()
            .enumerate()
            .skip(2)
            .map(|(i, u)| fetch_one(i, u.clone()))
            .collect();
        futures_util::future::join_all(rest).await;
    } else {
        let all: Vec<_> = page_urls
            .iter()
            .enumerate()
            .map(|(i, u)| fetch_one(i, u.clone()))
            .collect();
        futures_util::future::join_all(all).await;
    }

    let is_blocked = *blocked.lock().await;
    let filtered = filter_repeated_warning_images(&per_page.lock().await);
    (filtered, is_blocked, false)
}

#[derive(Clone)]
pub struct CdpBrowserBackend {
    pub pool: CdpPool,
    pub allow_private_hosts: bool,
}

impl CdpBrowserBackend {
    pub fn new(pool: CdpPool, allow_private_hosts: bool) -> Self {
        Self {
            pool,
            allow_private_hosts,
        }
    }
}

#[async_trait]
impl BrowserBackend for CdpBrowserBackend {
    async fn fetch_series_html(&self, url: &str) -> Result<(String, String), AppError> {
        let _domain = clean_site_name(url);
        let guard = self.pool.acquire_domain_page(url).await?;

        tokio::time::timeout(Duration::from_secs(35), guard.page.goto(url))
            .await
            .map_err(|_| {
                AppError::new(ErrorCode::Network)
                    .with_message("Quá thời gian tải trang bằng trình duyệt.")
                    .with_http_status(502)
            })?
            .map_err(|e| {
                AppError::new(ErrorCode::Network)
                    .with_message(format!("Không thể tải trang bằng trình duyệt: {e}"))
                    .with_hint("Kiểm tra kết nối mạng hoặc URL.")
                    .with_http_status(502)
            })?;

        tokio::time::sleep(Duration::from_millis(1000)).await;
        let mut html = guard.page.content().await.unwrap_or_default();
        match detect_block_or_gate(&html, 200) {
            Some(BlockOrGate::CrowdSecBan) | Some(BlockOrGate::AgeGate) => {
                return Err(firewall_block_error(&html, 403, url));
            }
            Some(BlockOrGate::CloudflareChallenge) => {
                tokio::time::sleep(Duration::from_millis(2500)).await;
                html = guard.page.content().await.unwrap_or_default();
                if detect_block_or_gate(&html, 200).is_some() {
                    return Err(firewall_block_error(&html, 403, url));
                } else if !guard.is_headless() {
                    self.pool.persist_page_cookies(&guard.page, url).await;
                }
            }
            None if !guard.is_headless() => {
                self.pool.persist_page_cookies(&guard.page, url).await;
            }
            None => {}
        }

        wait_for_spa_hydration(&guard.page).await;

        for _ in 0..10 {
            if !click_load_more_js(&guard.page).await {
                break;
            }
            tokio::time::sleep(Duration::from_millis(600)).await;
        }

        scroll_lazy_load(&guard.page, 15, 250).await;

        let final_html = guard.page.content().await.unwrap_or(html);
        let final_url = guard
            .page
            .url()
            .await
            .ok()
            .flatten()
            .unwrap_or_else(|| url.to_string());
        Ok((final_html, final_url))
    }

    async fn sniff_page_images(&self, url: &str) -> Result<Vec<String>, AppError> {
        let guard = self.pool.acquire_domain_page(url).await?;
        let collected = Arc::new(Mutex::new(Vec::<String>::new()));

        let _ = guard.page.execute(NetworkEnableParams::default()).await;
        // Không đặt ngưỡng dung lượng: trang trắng/ít chi tiết có thể chỉ vài KB (vd. hr_0002.jpg ~8 KB)
        // và vẫn phải có mặt để các số trang liền nhau.
        let net_task = match guard.page.event_listener::<EventResponseReceived>().await {
            Ok(mut resp_ev) => {
                let list = collected.clone();
                Some(tokio::spawn(async move {
                    let mut seen = HashSet::<String>::new();
                    while let Some(ev) = resp_ev.next().await {
                        let mime = ev.response.mime_type.to_ascii_lowercase();
                        if !mime.starts_with("image/") || mime.contains("svg") {
                            continue;
                        }
                        let img_url = ev.response.url.clone();
                        if is_negative_url(&img_url) {
                            continue;
                        }
                        if seen.insert(img_url.clone()) {
                            list.lock().await.push(img_url);
                        }
                    }
                }))
            }
            Err(_) => None,
        };

        let nav_err = match tokio::time::timeout(Duration::from_secs(35), guard.page.goto(url)).await {
            Err(_) => Some("Quá thời gian tải trang bằng trình duyệt.".to_string()),
            Ok(Err(e)) => Some(format!("Không thể tải trang bằng trình duyệt: {e}")),
            Ok(Ok(_)) => None,
        };
        if let Some(msg) = nav_err {
            if let Some(t) = net_task {
                t.abort();
            }
            return Err(AppError::new(ErrorCode::Network)
                .with_message(msg)
                .with_hint("Kiểm tra kết nối mạng hoặc URL.")
                .with_http_status(502));
        }

        // Chờ JS của trang tải ảnh (thường sau khi load), rồi chờ thêm để bắt ảnh prefetch trang kế.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
        loop {
            tokio::time::sleep(Duration::from_millis(400)).await;
            if !collected.lock().await.is_empty() || tokio::time::Instant::now() >= deadline {
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(1200)).await;

        let urls = collected.lock().await.clone();
        if urls.is_empty() {
            let html = guard.page.content().await.unwrap_or_default();
            if detect_block_or_gate(&html, 200).is_some() {
                if let Some(t) = net_task {
                    t.abort();
                }
                return Err(firewall_block_error(&html, 403, url));
            }
        }
        if let Some(t) = net_task {
            t.abort();
        }
        Ok(urls)
    }

    async fn extract_chapter(&self, url: &str) -> Result<BrowserChapterResult, AppError> {
        let domain = clean_site_name(url);
        let guard = self.pool.acquire_domain_page(url).await?;

        let intercepted = Arc::new(Mutex::new(Vec::<String>::new()));
        let intercepted_seen = Arc::new(Mutex::new(HashSet::<String>::new()));
        let pending_img_reqs = Arc::new(Mutex::new(HashMap::<String, String>::new()));

        let _ = guard.page.execute(NetworkEnableParams::default()).await;

        let net_task = if let (Ok(mut resp_ev), Ok(mut finish_ev)) = (
            guard.page.event_listener::<EventResponseReceived>().await,
            guard.page.event_listener::<EventLoadingFinished>().await,
        ) {
            let pending = pending_img_reqs.clone();
            let pending2 = pending_img_reqs.clone();
            let list = intercepted.clone();
            let list2 = intercepted.clone();
            let seen = intercepted_seen.clone();
            let seen2 = intercepted_seen.clone();

            let t1 = tokio::spawn(async move {
                while let Some(ev) = resp_ev.next().await {
                    let ctype = ev
                        .response
                        .headers
                        .inner()
                        .as_object()
                        .and_then(|m| {
                            m.iter()
                                .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
                                .and_then(|(_, v)| v.as_str())
                        })
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    let mime = ev.response.mime_type.to_ascii_lowercase();
                    let is_img = ctype.starts_with("image/") || mime.starts_with("image/");
                    if !is_img || ctype.contains("svg") || mime.contains("svg") {
                        continue;
                    }
                    let img_url = ev.response.url.clone();
                    if is_negative_url(&img_url) {
                        continue;
                    }
                    let cl = ev
                        .response
                        .headers
                        .inner()
                        .as_object()
                        .and_then(|m| {
                            m.iter()
                                .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                                .and_then(|(_, v)| v.as_str())
                                .and_then(|s| s.parse::<usize>().ok())
                        })
                        .unwrap_or(0);
                    if cl > MIN_INTERCEPTED_IMAGE_BYTES {
                        let mut s = seen.lock().await;
                        if s.insert(img_url.clone()) {
                            list.lock().await.push(img_url);
                        }
                    } else {
                        pending
                            .lock()
                            .await
                            .insert(ev.request_id.inner().to_string(), img_url);
                    }
                }
            });

            let t2 = tokio::spawn(async move {
                while let Some(ev) = finish_ev.next().await {
                    let rid = ev.request_id.inner().to_string();
                    if let Some(img_url) = pending2.lock().await.remove(&rid)
                        && (ev.encoded_data_length as usize) > MIN_INTERCEPTED_IMAGE_BYTES
                    {
                        let mut s = seen2.lock().await;
                        if s.insert(img_url.clone()) {
                            list2.lock().await.push(img_url);
                        }
                    }
                }
            });
            Some((t1, t2))
        } else {
            None
        };

        tokio::time::timeout(Duration::from_secs(35), guard.page.goto(url))
            .await
            .map_err(|_| {
                AppError::new(ErrorCode::Network)
                    .with_message("Quá thời gian tải trang bằng trình duyệt.")
                    .with_http_status(502)
            })?
            .map_err(|e| {
                AppError::new(ErrorCode::Network)
                    .with_message(format!("Không thể tải trang bằng trình duyệt: {e}"))
                    .with_hint("Kiểm tra kết nối mạng hoặc URL.")
                    .with_http_status(502)
            })?;

        tokio::time::sleep(Duration::from_millis(1200)).await;
        let mut initial_html = guard.page.content().await.unwrap_or_default();
        match detect_block_or_gate(&initial_html, 200) {
            Some(BlockOrGate::CrowdSecBan) | Some(BlockOrGate::AgeGate) => {
                if let Some((t1, t2)) = net_task {
                    t1.abort();
                    t2.abort();
                }
                return Err(firewall_block_error(&initial_html, 403, url));
            }
            Some(BlockOrGate::CloudflareChallenge) => {
                tokio::time::sleep(Duration::from_millis(2500)).await;
                initial_html = guard.page.content().await.unwrap_or_default();
                if detect_block_or_gate(&initial_html, 200).is_some() {
                    if let Some((t1, t2)) = net_task {
                        t1.abort();
                        t2.abort();
                    }
                    return Err(firewall_block_error(&initial_html, 403, url));
                } else if !guard.is_headless() {
                    self.pool.persist_page_cookies(&guard.page, url).await;
                }
            }
            None if !guard.is_headless() => {
                self.pool.persist_page_cookies(&guard.page, url).await;
            }
            None => {}
        }

        let mut final_url = guard
            .page
            .url()
            .await
            .ok()
            .flatten()
            .unwrap_or_else(|| url.to_string());
        let parsed_cls = classify_html(&initial_html, &final_url, None);
        let initial_title = extract_page_title(&Html::parse_document(&initial_html));

        if matches!(parsed_cls.kind, PageKind::Listing) {
            if let Some((t1, t2)) = net_task {
                t1.abort();
                t2.abort();
            }
            return Err(AppError::new(ErrorCode::NoImages)
                .with_message("Đây là trang danh mục/tag, không phải trang chapter để tải.")
                .with_hint("Hãy mở một truyện cụ thể trên trang rồi dán link đó vào đây.")
                .with_http_status(422));
        }

        if let PageKind::ReaderPaged { gallery: gallery_info } = parsed_cls.kind
            && !gallery_info.page_urls.is_empty()
        {
            let initial_ext_map = if gallery_info.is_overview {
                Some(extract_gallery_thumbnail_extensions(
                    &Html::parse_document(&initial_html),
                    &gallery_info.gallery_url,
                ))
            } else {
                None
            };
            let (gallery_pages, sub_blocked, is_derived) = fetch_gallery_pages_via_session(
                self.pool.cookies(),
                &gallery_info.page_urls,
                &final_url,
                Some(&gallery_info.gallery_url),
                initial_ext_map,
                self.allow_private_hosts,
            )
            .await;

            if sub_blocked && gallery_pages.is_empty() {
                if let Some((t1, t2)) = net_task {
                    t1.abort();
                    t2.abort();
                }
                return Err(cloudflare_error(&domain));
            }
            if !gallery_pages.is_empty() {
                if let Some((t1, t2)) = net_task {
                    t1.abort();
                    t2.abort();
                }
                return Ok(BrowserChapterResult {
                    pages: gallery_pages,
                    confidence: 0.9,
                    reading_mode: "paged".to_string(),
                    title: initial_title,
                    final_url,
                    mode: "playwright".to_string(),
                    derived_gallery: is_derived,
                    largest_image_url: String::new(),
                });
            }
            if gallery_info.is_overview {
                if let Some((t1, t2)) = net_task {
                    t1.abort();
                    t2.abort();
                }
                return Err(AppError::new(ErrorCode::NoImages)
                    .with_message(format!(
                        "Không thể lấy ảnh từ các trang con của gallery {final_url}."
                    ))
                    .with_hint("Thử xác minh Cloudflare lại hoặc kiểm tra cookies của trang.")
                    .with_http_status(422));
            }
        }

        wait_for_chapter_spa_hydration(&guard.page).await;
        scroll_lazy_load(&guard.page, 200, 380).await;
        final_url = guard
            .page
            .url()
            .await
            .ok()
            .flatten()
            .unwrap_or(final_url);
        let html_after = guard.page.content().await.unwrap_or(initial_html);
        let dom_res = extract_image_candidates(&html_after, &final_url);

        let mut pages = dom_res.pages;
        let mut confidence = dom_res.confidence;
        let mut reading_mode = dom_res.reading_mode;
        let mut captured = intercepted.lock().await.clone();

        let mut all_check_urls = Vec::new();
        let mut seen_check = HashSet::new();
        for u in pages.iter().chain(captured.iter()) {
            if seen_check.insert(u.clone()) {
                all_check_urls.push(u.clone());
            }
        }

        let (dims, blocked_banner_urls, largest_image_url) =
            collect_rendered_image_info(&guard.page, &all_check_urls, &final_url).await;
        if !blocked_banner_urls.is_empty() {
            pages.retain(|u| !blocked_banner_urls.contains(u));
            captured.retain(|u| !blocked_banner_urls.contains(u));
        }

        let after_title = {
            let after_doc = Html::parse_document(&html_after);
            if !dims.is_empty() {
                reading_mode = detect_reading_mode(Some(&after_doc), &pages, Some(&dims));
            }
            extract_page_title(&after_doc)
        };

        if (pages.len() < 3 || confidence < 0.5) && captured.len() >= 3 {
            pages = order_intercepted_urls(&captured);
            confidence = if pages.len() >= 5 { 0.8 } else { 0.7 };
            if reading_mode == "unknown" {
                reading_mode = "vertical".to_string();
            }
        }

        if pages.len() <= 2 {
            let paged_urls = try_paged_navigation(&guard.page, &pages, &final_url, 300).await;
            if paged_urls.len() > pages.len() {
                pages = paged_urls;
                reading_mode = "paged".to_string();
                confidence = confidence.max(if pages.len() >= 3 { 0.75 } else { 0.5 });
            }
        }

        if pages.is_empty() {
            let canvas_urls = extract_canvas_fallback(&guard.page).await;
            if !canvas_urls.is_empty() {
                pages = canvas_urls;
                confidence = if pages.len() >= 3 { 0.7 } else { 0.4 };
                if reading_mode == "unknown" {
                    reading_mode = if pages.len() >= 3 {
                        "vertical".to_string()
                    } else {
                        "paged".to_string()
                    };
                }
            }
        }

        if let Some((t1, t2)) = net_task {
            t1.abort();
            t2.abort();
        }

        Ok(BrowserChapterResult {
            pages,
            confidence,
            reading_mode,
            title: after_title,
            final_url,
            mode: "playwright".to_string(),
            derived_gallery: false,
            largest_image_url,
        })
    }
}

fn extract_page_title(doc: &Html) -> String {
    for sel_str in ["h1", "title"] {
        if let Ok(sel) = Selector::parse(sel_str)
            && let Some(el) = doc.select(&sel).next()
        {
            let t = el.text().collect::<Vec<_>>().join(" ").trim().to_string();
            if !t.is_empty() {
                return t;
            }
        }
    }
    String::new()
}

pub async fn download_via_browser(
    pool: &CdpPool,
    url: &str,
    referer: Option<&str>,
    allow_private_hosts: bool,
) -> Result<Vec<u8>, AppError> {
    let ref_str = referer.unwrap_or(url);
    let (ua, cookie_hdr) = pool.build_http_headers_for_domain(url, ref_str);
    let client = build_http_client(allow_private_hosts)?;
    let mut headers = header_map_from_pairs([
        ("User-Agent", ua.as_str()),
        (
            "Accept",
            "image/avif,image/webp,image/apng,image/*,*/*;q=0.8",
        ),
        ("Referer", ref_str),
    ]);
    if let Some(ch) = cookie_hdr
        && let Ok(hv) = HeaderValue::from_str(&ch)
    {
        headers.insert(COOKIE, hv);
    }

    let resp = client.get(url).headers(headers).send().await.map_err(|e| {
        AppError::new(ErrorCode::Network)
            .with_message(format!("Lỗi tải ảnh qua trình duyệt: {e}"))
            .with_http_status(502)
    })?;
    let status = resp.status().as_u16();
    if status == 403 {
        return Err(AppError::new(ErrorCode::Http403)
            .with_message(format!("Server từ chối tải ảnh (403): {url}"))
            .with_hint("Thử cập nhật cookies hoặc kiểm tra Referer của trang.")
            .with_http_status(403));
    }
    if status == 404 || status == 410 {
        return Err(AppError::new(ErrorCode::Http404)
            .with_message(format!("Không tìm thấy ảnh ({status}): {url}"))
            .with_hint("Ảnh có thể đã bị xoá trên nguồn.")
            .with_http_status(404));
    }
    if !(200..300).contains(&status) {
        return Err(AppError::new(ErrorCode::Network)
            .with_message(format!("Lỗi tải ảnh qua trình duyệt (HTTP {status})."))
            .with_http_status(502));
    }
    resp.bytes().await.map(|b| b.to_vec()).map_err(|e| {
        AppError::new(ErrorCode::Network)
            .with_detail(e.to_string())
            .with_http_status(502)
    })
}
