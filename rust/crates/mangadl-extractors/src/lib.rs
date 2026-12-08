pub mod candidates;
pub mod classifier;
pub mod generic;
pub mod http;
pub mod mangadex;
pub mod webtoons;

use async_trait::async_trait;
use mangadl_cookies::CookieStore;
use mangadl_core::errors::{AppError, ErrorCode};
use mangadl_core::models::{ChapterPages, MangaMetadata};
use mangadl_core::rate_limit::AdaptiveHostLimiter;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub use generic::GenericExtractor;
pub use mangadex::MangaDexExtractor;
pub use webtoons::WebtoonsExtractor;

/// Browser fallback result matching Python `extract_chapter_via_playwright`.
#[derive(Debug, Clone, Default)]
pub struct BrowserChapterResult {
    pub pages: Vec<String>,
    pub confidence: f64,
    pub reading_mode: String,
    pub title: String,
    pub final_url: String,
    pub mode: String,
    pub derived_gallery: bool,
    pub largest_image_url: String,
}

/// Optional headless Chromium CDP backend injected by Wave 2B (`mangadl-browser`).
#[async_trait]
pub trait BrowserBackend: Send + Sync {
    async fn fetch_series_html(&self, url: &str) -> Result<(String, String), AppError>;
    async fn extract_chapter(&self, url: &str) -> Result<BrowserChapterResult, AppError>;
    /// Mở `url` bằng trình duyệt và trả về URL các ảnh thật (`image/*`) mà trang tải qua mạng,
    /// theo thứ tự xuất hiện. Dùng cho site hiển thị ảnh bằng `blob:` (HTML không chứa URL ảnh).
    /// Mặc định không bắt được gì để các backend/mock hiện có vẫn biên dịch.
    async fn sniff_page_images(&self, _url: &str) -> Result<Vec<String>, AppError> {
        Ok(Vec::new())
    }
    async fn download_image(&self, url: &str, _referer: Option<&str>) -> Result<Vec<u8>, AppError> {
        let _ = url;
        Err(AppError::new(ErrorCode::BrowserMissing)
            .with_detail("Browser image download unavailable"))
    }
}

/// Shared extraction context passed across extractors.
#[derive(Clone)]
pub struct ExtractorContext {
    pub cookies: CookieStore,
    pub allow_private_hosts: bool,
    pub browser: Option<Arc<dyn BrowserBackend>>,
    pub host_limiter: Arc<AdaptiveHostLimiter>,
    pub site_max_connections: usize,
    pub site_delay_min_ms: u64,
    pub site_delay_max_ms: u64,
    pub rolling_gallery: bool,
    pub cancel_flag: Option<Arc<AtomicBool>>,
}

impl ExtractorContext {
    pub fn new(cookies: CookieStore, allow_private_hosts: bool) -> Self {
        Self {
            cookies,
            allow_private_hosts,
            browser: None,
            host_limiter: Arc::new(AdaptiveHostLimiter::new()),
            site_max_connections: 2,
            site_delay_min_ms: 0,
            site_delay_max_ms: 0,
            rolling_gallery: false,
            cancel_flag: None,
        }
    }

    pub fn with_cancel_flag(mut self, flag: Arc<AtomicBool>) -> Self {
        self.cancel_flag = Some(flag);
        self
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel_flag
            .as_ref()
            .is_some_and(|f| f.load(Ordering::Relaxed))
    }

    pub fn with_browser(mut self, browser: Arc<dyn BrowserBackend>) -> Self {
        self.browser = Some(browser);
        self
    }

    pub fn with_host_limiter(mut self, limiter: Arc<AdaptiveHostLimiter>, site_max_connections: usize) -> Self {
        self.host_limiter = limiter;
        self.site_max_connections = site_max_connections.max(1);
        self
    }

    pub fn with_site_jitter(mut self, min_ms: u64, max_ms: u64) -> Self {
        self.site_delay_min_ms = min_ms;
        self.site_delay_max_ms = max_ms.max(min_ms);
        self
    }

    pub fn with_rolling_gallery(mut self, rolling: bool) -> Self {
        self.rolling_gallery = rolling;
        self
    }
}

/// Chỉ gồm dấu hiệu của trang challenge/block THẬT. Không dùng "challenge-platform" hay "cf-chl":
/// Cloudflare chèn script `/cdn-cgi/challenge-platform/.../jsd/main.js` cả vào trang bình thường
/// đã qua kiểm tra, nên các chuỗi đó gây báo nhầm.
pub const CLOUDFLARE_MARKERS: &[&str] = &[
    "<title>just a moment",
    "<title>attention required",
    "id=\"challenge-running\"",
    "id=\"challenge-form\"",
    "id=\"challenge-error-text\"",
    "cf_chl_opt",
    "checking your browser before accessing",
    "enable javascript and cookies to continue",
    "sorry, you have been blocked",
];

pub fn is_crowdsec_or_ip_ban(html: &str) -> bool {
    if html.is_empty() {
        return false;
    }
    let lower = html.to_ascii_lowercase();
    lower.contains("crowdsec") || lower.contains("you are unable to visit the website")
}

pub fn is_age_gate(html: &str) -> bool {
    if html.is_empty() {
        return false;
    }
    let lower = html.to_ascii_lowercase();
    let age_phrase = lower.contains("are you 18")
        || lower.contains("over 18")
        || lower.contains("18 years")
        || lower.contains("adult content")
        || lower.contains("mature content")
        || lower.contains("confirm your age");
    let gate_action = lower.contains("i am 18")
        || lower.contains("yes, i'm 18")
        || lower.contains("enter site")
        || lower.contains("continue to")
        || lower.contains("age-gate")
        || lower.contains("age_gate")
        || lower.contains("agegate");
    age_phrase && gate_action
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockOrGate {
    CrowdSecBan,
    CloudflareChallenge,
    AgeGate,
}

pub fn detect_block_or_gate(html: &str, status_code: u16) -> Option<BlockOrGate> {
    if is_crowdsec_or_ip_ban(html) {
        return Some(BlockOrGate::CrowdSecBan);
    }
    if is_cloudflare_challenge(html, status_code) || status_code == 403 || status_code == 503 {
        return Some(BlockOrGate::CloudflareChallenge);
    }
    if is_age_gate(html) {
        return Some(BlockOrGate::AgeGate);
    }
    None
}

pub fn firewall_block_error(html: &str, status_code: u16, url: &str) -> AppError {
    let domain = clean_site_name(url);
    match detect_block_or_gate(html, status_code) {
        Some(BlockOrGate::CrowdSecBan) => AppError::new(ErrorCode::Http403)
            .with_message(format!(
                "IP tạm thời bị tường lửa {domain} chặn (CrowdSec / Access Forbidden)."
            ))
            .with_hint("Tạm dừng, đổi IP/mạng hoặc chờ gỡ chặn trước khi thử lại.")
            .with_http_status(403),
        Some(BlockOrGate::AgeGate) => AppError::new(ErrorCode::Http403)
            .with_message(format!("Trang {domain} đang chặn xác nhận tuổi (18+)."))
            .with_hint("Mở trình duyệt xác minh để xác nhận 18+ và lưu cookies cho domain này.")
            .with_http_status(403),
        _ => AppError::new(ErrorCode::CloudflareChallenge)
            .with_message(format!("Trang {domain} yêu cầu xác minh Cloudflare."))
            .with_hint(
                "Mở Cài đặt -> Cookies, thêm hoặc cập nhật cookies cho domain này rồi thử lại.",
            )
            .with_http_status(403),
    }
}

pub fn is_cloudflare_challenge(html: &str, status_code: u16) -> bool {
    if html.is_empty() {
        return false;
    }
    let lower = html.to_ascii_lowercase();
    if CLOUDFLARE_MARKERS.iter().any(|m| lower.contains(m)) {
        return true;
    }
    if is_crowdsec_or_ip_ban(html) {
        return false;
    }
    if (status_code == 403 || status_code == 503)
        && (lower.contains("cloudflare") || lower.contains("cf-ray"))
    {
        return true;
    }
    false
}

pub fn clean_site_name(url: &str) -> String {
    let mut host = url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_ascii_lowercase))
        .unwrap_or_default();
    if let Some(stripped) = host.strip_prefix("www.") {
        host = stripped.to_string();
    }
    host
}

pub fn build_cookie_header_for_url(cookies: &CookieStore, url: &str) -> Option<String> {
    let domain = clean_site_name(url);
    let raw_host = url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_ascii_lowercase))
        .unwrap_or_default();

    let hdr = cookies.get_cookie_header(&domain);
    if hdr.is_some() {
        return hdr;
    }
    if !raw_host.is_empty() && raw_host != domain {
        return cookies.get_cookie_header(&raw_host);
    }
    None
}

pub fn get_domain_user_agent(cookies: &CookieStore, url: &str) -> Option<String> {
    let domain = clean_site_name(url);
    let raw_host = url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_ascii_lowercase))
        .unwrap_or_default();
    cookies
        .load_domain_user_agent(&domain)
        .or_else(|| cookies.load_domain_user_agent(&raw_host))
}

#[allow(dead_code)]
fn _unused_checks(_v: &Value, _h: &HashMap<String, String>) {}

/// Resolve series/chapter metadata via dedicated extractors first, then `GenericExtractor`.
pub async fn resolve_url(url: &str, ctx: &ExtractorContext) -> Result<MangaMetadata, AppError> {
    resolve_url_with_hint(url, ctx, None).await
}

/// Resolve series/chapter metadata with an optional `kind_hint` (`"auto"`, `"series"`, or `"chapter"`).
pub async fn resolve_url_with_hint(
    url: &str,
    ctx: &ExtractorContext,
    kind_hint: Option<&str>,
) -> Result<MangaMetadata, AppError> {
    let hint = kind_hint.map(|h| h.trim().to_ascii_lowercase()).unwrap_or_default();
    if !hint.is_empty() && !matches!(hint.as_str(), "auto" | "series" | "chapter") {
        return Err(AppError::new(ErrorCode::InvalidUrl)
            .with_detail(format!("kind_hint không hợp lệ: {hint:?}")));
    }

    if WebtoonsExtractor::can_handle(url) {
        WebtoonsExtractor::new().fetch_metadata(url, ctx).await
    } else if MangaDexExtractor::can_handle(url) {
        MangaDexExtractor::new().fetch_metadata(url, ctx).await
    } else if GenericExtractor::can_handle(url) {
        GenericExtractor::new()
            .fetch_metadata_with_hint(url, ctx, Some(hint.as_str()))
            .await
    } else {
        Err(AppError::new(ErrorCode::InvalidUrl)
            .with_detail(format!("No supported extractor found for URL: {url}")))
    }
}

/// Resolve chapter image pages via dedicated extractors first, then `GenericExtractor`.
pub async fn fetch_chapter_pages(url: &str, ctx: &ExtractorContext) -> Result<ChapterPages, AppError> {
    if WebtoonsExtractor::can_handle(url) {
        WebtoonsExtractor::new().fetch_chapter_pages(url, ctx).await
    } else if MangaDexExtractor::can_handle(url) {
        MangaDexExtractor::new().fetch_chapter_pages(url, ctx).await
    } else if GenericExtractor::can_handle(url) {
        GenericExtractor::new().fetch_chapter_pages(url, ctx).await
    } else {
        Err(AppError::new(ErrorCode::InvalidUrl)
            .with_detail(format!("No supported extractor found for URL: {url}")))
    }
}

/// Resolve a single paged-gallery reader page (`page_idx` is 1-based) to its primary image URL,
/// respecting `ctx.host_limiter` (site concurrency + 429 cooldown) and site jitter.
pub async fn fetch_gallery_page_image(
    page_url: &str,
    page_idx: usize,
    referer: &str,
    baseline_samples: &[Vec<String>],
    ctx: &ExtractorContext,
) -> Result<(String, Vec<String>), AppError> {
    GenericExtractor::new()
        .fetch_gallery_page_image(page_url, page_idx, referer, baseline_samples, ctx)
        .await
}
