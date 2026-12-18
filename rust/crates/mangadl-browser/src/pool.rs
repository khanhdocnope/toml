use crate::cookies_cdp::{
    build_delete_cookie_params, canonical_domain, domain_matches_cookie, from_cdp_cookies,
    to_cdp_cookie_params,
};
use crate::discovery::find_chromium_binary;
use chromiumoxide::browser::{Browser, BrowserConfig, HeadlessMode};
use chromiumoxide::cdp::browser_protocol::fetch::{
    ContinueRequestParams, EnableParams as FetchEnableParams, EventRequestPaused,
    FailRequestParams, RequestPattern,
};
use chromiumoxide::cdp::browser_protocol::network::{
    ErrorReason, GetCookiesParams, ResourceType, SetCookiesParams,
};
use chromiumoxide::cdp::browser_protocol::target::CreateBrowserContextParams;
use chromiumoxide::page::Page;
use futures_util::StreamExt;
use mangadl_cookies::{CookieStore, DUMP_LOCAL_STORAGE_JS, parse_local_storage_dump};
use mangadl_core::AppPaths;
use mangadl_core::errors::{AppError, ErrorCode};
use mangadl_extractors::{build_cookie_header_for_url, get_domain_user_agent};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use tempfile::TempDir;
use tokio::sync::{Mutex, Semaphore};
use tokio_util::sync::CancellationToken;
use url::Url;

static ANALYTICS_BLOCK_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(?:google-analytics\.com|googletagmanager\.com|googlesyndication\.com|doubleclick\.net|adservice\.google\.|connect\.facebook\.net|hotjar\.com|clarity\.ms|mixpanel\.com|segment\.io|scorecardresearch\.com|mc\.yandex\.ru|sentry\.io/api)",
    )
    .expect("analytics regex")
});

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerifyOutcome {
    pub ok: bool,
    pub domain: String,
    pub count: usize,
    pub user_agent: String,
}

struct BrowserRuntime {
    browser: Browser,
    handler_task: tokio::task::JoinHandle<()>,
    _temp_profile: Option<TempDir>,
    contexts: HashMap<String, chromiumoxide::cdp::browser_protocol::browser::BrowserContextId>,
}

/// Lazy shared headless Chromium CDP pool mirroring Python `PlaywrightPool`.
#[derive(Clone)]
pub struct CdpPool {
    paths: AppPaths,
    cookies: CookieStore,
    max_pages: Arc<AtomicUsize>,
    page_semaphore: Arc<Mutex<Arc<Semaphore>>>,
    runtime: Arc<Mutex<Option<BrowserRuntime>>>,
    headed_domains: Arc<Mutex<HashSet<String>>>,
    interactive_lock: Arc<Mutex<()>>,
    verify_cancel: Arc<Mutex<Option<CancellationToken>>>,
}

impl CdpPool {
    pub fn new(paths: AppPaths, cookies: CookieStore, max_pages: usize) -> Self {
        let clamped = max_pages.clamp(1, 6);
        Self {
            paths,
            cookies,
            max_pages: Arc::new(AtomicUsize::new(clamped)),
            page_semaphore: Arc::new(Mutex::new(Arc::new(Semaphore::new(clamped)))),
            runtime: Arc::new(Mutex::new(None)),
            headed_domains: Arc::new(Mutex::new(HashSet::new())),
            interactive_lock: Arc::new(Mutex::new(())),
            verify_cancel: Arc::new(Mutex::new(None)),
        }
    }

    pub fn set_max_pages(&self, max_pages: usize) {
        let clamped = max_pages.clamp(1, 6);
        let prev = self.max_pages.swap(clamped, Ordering::SeqCst);
        if prev != clamped
            && let Ok(mut guard) = self.page_semaphore.try_lock()
        {
            *guard = Arc::new(Semaphore::new(clamped));
        }
    }

    pub fn cookies(&self) -> &CookieStore {
        &self.cookies
    }

    pub fn cancel_interactive_verification(&self) -> bool {
        if let Ok(guard) = self.verify_cancel.try_lock()
            && let Some(tok) = guard.as_ref()
        {
            tok.cancel();
            return true;
        }
        false
    }

    async fn acquire_semaphore(&self) -> Arc<Semaphore> {
        let _target = self.max_pages.load(Ordering::SeqCst);
        let guard = self.page_semaphore.lock().await;
        guard.clone()
    }

    async fn ensure_runtime(&self) -> Result<(), AppError> {
        let mut guard = self.runtime.lock().await;
        if let Some(rt) = guard.as_ref()
            && !rt.handler_task.is_finished()
        {
            return Ok(());
        }
        if let Some(dead) = guard.take() {
            dead.handler_task.abort();
        }

        let bin = find_chromium_binary().ok_or_else(|| {
            AppError::new(ErrorCode::BrowserMissing)
                .with_message("Không tìm thấy trình duyệt Chrome, Edge hoặc Chromium trên máy.")
                .with_hint("Hãy cài đặt Google Chrome hoặc Microsoft Edge rồi thử lại.")
                .with_http_status(503)
        })?;

        let headless_profile: PathBuf = self.paths.data_dir.join("browser_profile").join("headless");
        let _ = std::fs::create_dir_all(&headless_profile);

        let build_pool_cfg = |user_dir: &std::path::Path| {
            BrowserConfig::builder()
                .chrome_executable(&bin.path)
                .user_data_dir(user_dir)
                .disable_default_args()
                .window_size(1280, 1800)
                .arg("--disable-blink-features=AutomationControlled")
                .arg("--no-first-run")
                .arg("--no-default-browser-check")
                .arg("--no-sandbox")
                .arg("--disable-dev-shm-usage")
                .arg("--lang=en-US")
                .headless_mode(HeadlessMode::New)
                .arg("--disable-gpu")
                .build()
        };

        let mut temp_profile: Option<TempDir> = None;
        let launched = match build_pool_cfg(&headless_profile) {
            Ok(cfg) => Browser::launch(cfg).await.ok(),
            Err(_) => None,
        };

        let (browser, mut handler) = match launched {
            Some(pair) => pair,
            None => {
                let tmp = TempDir::new_in(&self.paths.data_dir)
                    .or_else(|_| TempDir::new())
                    .map_err(|e| {
                        AppError::new(ErrorCode::BrowserMissing)
                            .with_message(format!("Không thể tạo thư mục profile trình duyệt: {e}"))
                            .with_hint("Kiểm tra quyền ghi vào thư mục data của ứng dụng.")
                            .with_http_status(503)
                    })?;
                let cfg = build_pool_cfg(tmp.path()).map_err(|e| {
                    AppError::new(ErrorCode::BrowserMissing)
                        .with_message(format!("Không thể cấu hình Chromium: {e}"))
                        .with_http_status(503)
                })?;
                temp_profile = Some(tmp);
                Browser::launch(cfg).await.map_err(|e| {
                    AppError::new(ErrorCode::BrowserMissing)
                        .with_message(format!("Không thể khởi chạy Chromium: {e}"))
                        .with_hint("Kiểm tra cài đặt Chrome/Edge trên hệ thống.")
                        .with_http_status(503)
                })?
            }
        };

        let runtime_ref = self.runtime.clone();
        let handler_task = tokio::spawn(async move {
            while let Some(_ev) = handler.next().await {}
            let mut rt_guard = runtime_ref.lock().await;
            *rt_guard = None;
        });

        *guard = Some(BrowserRuntime {
            browser,
            handler_task,
            _temp_profile: temp_profile,
            contexts: HashMap::new(),
        });
        Ok(())
    }

    pub async fn mark_domain_needs_headed(&self, url_or_domain: &str) {
        let dom_key = canonical_domain(url_or_domain);
        if !dom_key.is_empty() && dom_key != "default" {
            self.headed_domains.lock().await.insert(dom_key);
        }
    }

    /// Khôi phục localStorage đã lưu cho domain: script chạy trước JS của trang ở mọi lần điều hướng.
    async fn install_saved_local_storage(&self, page: &Page, dom_key: &str, url_or_domain: &str) {
        let script = self
            .cookies
            .local_storage_script(dom_key)
            .or_else(|| self.cookies.local_storage_script(url_or_domain));
        if let Some(script) = script {
            let _ = page.evaluate_on_new_document(script).await;
        }
    }

    pub async fn persist_page_cookies(&self, page: &Page, url_or_domain: &str) {
        let dom_key = canonical_domain(url_or_domain);
        if dom_key.is_empty() || dom_key == "default" {
            return;
        }
        if let Ok(resp) = page.execute(GetCookiesParams::default()).await {
            let filtered: Vec<_> = resp
                .result
                .cookies
                .into_iter()
                .filter(|c| domain_matches_cookie(&c.domain, &dom_key))
                .collect();
            if !filtered.is_empty() {
                let entries = from_cdp_cookies(filtered);
                let _ = self.cookies.save_cookies_entries(&dom_key, &entries);
            }
        }
        if let Ok(ua_res) = page.evaluate("() => navigator.userAgent").await
            && let Ok(ua) = ua_res.into_value::<String>()
            && !ua.trim().is_empty()
        {
            let _ = self.cookies.save_domain_user_agent(&dom_key, &ua);
        }
        // Trang có thể tự làm mới token trong localStorage: lưu lại để lần sau không mất đăng nhập.
        // Chỉ nhận khi trang hiện tại thuộc đúng domain (parse_local_storage_dump kiểm host).
        if let Ok(res) = page.evaluate_expression(DUMP_LOCAL_STORAGE_JS).await
            && let Ok(raw) = res.into_value::<String>()
        {
            let items = parse_local_storage_dump(&raw, &dom_key);
            if !items.is_empty() {
                let _ = self.cookies.merge_local_storage(&dom_key, &items);
            }
        }
    }

    pub async fn acquire_headed_page(&self, url_or_domain: &str) -> Result<DomainPageGuard, AppError> {
        let sem = self.acquire_semaphore().await;
        let permit = sem.acquire_owned().await.map_err(|e| {
            AppError::new(ErrorCode::BrowserMissing)
                .with_message(format!("Không thể cấp phát trang trình duyệt: {e}"))
                .with_http_status(503)
        })?;
        let interactive_guard = self.interactive_lock.clone().lock_owned().await;

        let bin = find_chromium_binary().ok_or_else(|| {
            AppError::new(ErrorCode::BrowserMissing)
                .with_message("Không tìm thấy trình duyệt Chrome, Edge hoặc Chromium trên máy.")
                .with_hint("Hãy cài đặt Google Chrome hoặc Microsoft Edge rồi thử lại.")
                .with_http_status(503)
        })?;

        let profile_dir: PathBuf = self.paths.data_dir.join("browser_profile").join("interactive");
        let _ = std::fs::create_dir_all(&profile_dir);

        let build_cfg = |user_dir: &std::path::Path| {
            BrowserConfig::builder()
                .chrome_executable(&bin.path)
                .user_data_dir(user_dir)
                .disable_default_args()
                .with_head()
                .window_size(1280, 1800)
                .arg("--window-position=-32000,-32000")
                .arg("--disable-blink-features=AutomationControlled")
                .arg("--no-first-run")
                .arg("--no-default-browser-check")
                .arg("--no-sandbox")
                .arg("--lang=en-US")
                .build()
        };

        let mut temp_profile: Option<TempDir> = None;
        let launched = match build_cfg(&profile_dir) {
            Ok(cfg) => Browser::launch(cfg).await.ok(),
            Err(_) => None,
        };
        let (browser, mut handler) = match launched {
            Some(pair) => pair,
            None => {
                let tmp = TempDir::new_in(&self.paths.data_dir)
                    .or_else(|_| TempDir::new())
                    .map_err(|e| {
                        AppError::new(ErrorCode::BrowserMissing)
                            .with_message(format!("Không thể tạo thư mục profile trình duyệt: {e}"))
                            .with_http_status(503)
                    })?;
                let cfg = build_cfg(tmp.path()).map_err(|e| {
                    AppError::new(ErrorCode::BrowserMissing)
                        .with_message(format!("Không thể cấu hình Chromium: {e}"))
                        .with_http_status(503)
                })?;
                temp_profile = Some(tmp);
                Browser::launch(cfg).await.map_err(|e| {
                    AppError::new(ErrorCode::BrowserMissing)
                        .with_message(format!("Không thể khởi chạy Chromium: {e}"))
                        .with_http_status(503)
                })?
            }
        };

        let handler_task = tokio::spawn(async move {
            while let Some(_ev) = handler.next().await {}
        });

        let page = browser.new_page("about:blank").await.map_err(|e| {
            AppError::new(ErrorCode::BrowserMissing)
                .with_message(format!("Không thể mở tab trình duyệt mới: {e}"))
                .with_http_status(503)
        })?;

        let dom_key = canonical_domain(url_or_domain);
        if let Some(domain_ua) = get_domain_user_agent(&self.cookies, &dom_key)
            .or_else(|| get_domain_user_agent(&self.cookies, url_or_domain))
        {
            let clean_ua = domain_ua.replace("HeadlessChrome/", "Chrome/");
            if !clean_ua.trim().is_empty() {
                let _ = page.set_user_agent(clean_ua).await;
            }
        }
        let mut raw_cookies = self.cookies.load_cookies(&dom_key);
        if raw_cookies.is_empty() {
            raw_cookies = self.cookies.load_cookies(url_or_domain);
        }
        if !raw_cookies.is_empty() {
            let cdp_cookies = to_cdp_cookie_params(&raw_cookies, &dom_key);
            if !cdp_cookies.is_empty() {
                let _ = page.execute(SetCookiesParams::new(cdp_cookies)).await;
            }
        }
        self.install_saved_local_storage(&page, &dom_key, url_or_domain).await;

        let fetch_task = install_resource_filter(&page).await;
        Ok(DomainPageGuard {
            page,
            fetch_task,
            owned_browser: Some((browser, handler_task, temp_profile)),
            _interactive_guard: Some(interactive_guard),
            _permit: permit,
        })
    }

    pub async fn acquire_domain_page(&self, url_or_domain: &str) -> Result<DomainPageGuard, AppError> {
        let dom_key = canonical_domain(url_or_domain);
        if self.headed_domains.lock().await.contains(&dom_key) {
            return self.acquire_headed_page(url_or_domain).await;
        }
        let sem = self.acquire_semaphore().await;
        let permit = sem.acquire_owned().await.map_err(|e| {
            AppError::new(ErrorCode::BrowserMissing)
                .with_message(format!("Không thể cấp phát trang trình duyệt: {e}"))
                .with_http_status(503)
        })?;

        self.ensure_runtime().await?;

        let (page, raw_cookies) = {
            let mut attempts = 0u8;
            loop {
                attempts += 1;
                let res: Result<(Page, Vec<mangadl_cookies::CookieEntry>), AppError> = {
                    let mut guard = self.runtime.lock().await;
                    let rt = guard.as_mut().ok_or_else(|| {
                        AppError::new(ErrorCode::BrowserMissing).with_message("Browser chưa sẵn sàng")
                    })?;

                    let ctx_res = if let Some(id) = rt.contexts.get(&dom_key) {
                        Ok(id.clone())
                    } else {
                        match rt
                            .browser
                            .create_browser_context(CreateBrowserContextParams::default())
                            .await
                        {
                            Ok(id) => {
                                rt.contexts.insert(dom_key.clone(), id.clone());
                                Ok(id)
                            }
                            Err(e) => Err(format!("Không thể tạo context trình duyệt: {e}")),
                        }
                    };

                    match ctx_res {
                        Err(msg) => Err(AppError::new(ErrorCode::BrowserMissing)
                            .with_message(msg)
                            .with_hint("Thử khởi động lại ứng dụng hoặc kiểm tra Chrome/Edge.")
                            .with_http_status(503)),
                        Ok(ctx_id) => {
                            let create_params = chromiumoxide::cdp::browser_protocol::target::CreateTargetParams::builder()
                                .url("about:blank")
                                .browser_context_id(ctx_id)
                                .build()
                                .map_err(|e| {
                                    AppError::new(ErrorCode::BrowserMissing)
                                        .with_message(format!("Lỗi tạo tab trình duyệt: {e}"))
                                        .with_http_status(503)
                                })?;
                            match rt.browser.new_page(create_params).await {
                                Ok(page) => {
                                    let mut raw = self.cookies.load_cookies(&dom_key);
                                    if raw.is_empty() {
                                        raw = self.cookies.load_cookies(url_or_domain);
                                    }
                                    Ok((page, raw))
                                }
                                Err(e) => Err(AppError::new(ErrorCode::BrowserMissing)
                                    .with_message(format!("Không thể mở tab trình duyệt mới: {e}"))
                                    .with_hint("Thử khởi động lại ứng dụng hoặc kiểm tra Chrome/Edge.")
                                    .with_http_status(503)),
                            }
                        }
                    }
                };

                match res {
                    Ok(pair) => break pair,
                    Err(_) if attempts == 1 => {
                        {
                            let mut guard = self.runtime.lock().await;
                            if let Some(rt) = guard.take() {
                                rt.handler_task.abort();
                            }
                        }
                        self.ensure_runtime().await?;
                    }
                    Err(err) => return Err(err),
                }
            }
        };

        // Apply saved domain User-Agent (matching Python's context_ua) and inject cookies.
        if let Some(domain_ua) = get_domain_user_agent(&self.cookies, &dom_key)
            .or_else(|| get_domain_user_agent(&self.cookies, url_or_domain))
        {
            let clean_ua = domain_ua.replace("HeadlessChrome/", "Chrome/");
            if !clean_ua.trim().is_empty() {
                let _ = page.set_user_agent(clean_ua).await;
            }
        }
        if !raw_cookies.is_empty() {
            let cdp_cookies = to_cdp_cookie_params(&raw_cookies, &dom_key);
            if !cdp_cookies.is_empty() {
                let _ = page
                    .execute(SetCookiesParams::new(cdp_cookies))
                    .await;
            }
        }
        self.install_saved_local_storage(&page, &dom_key, url_or_domain).await;

        // Block only Font, Media & analytics trackers; NEVER block images
        let fetch_task = install_resource_filter(&page).await;

        Ok(DomainPageGuard {
            page,
            fetch_task,
            owned_browser: None,
            _interactive_guard: None,
            _permit: permit,
        })
    }

    pub async fn invalidate_context(&self, domain: &str) {
        let key = canonical_domain(domain);
        let mut guard = self.runtime.lock().await;
        if let Some(rt) = guard.as_mut()
            && let Some(ctx_id) = rt.contexts.remove(&key)
        {
            let _ = rt.browser.dispose_browser_context(ctx_id).await;
        }
    }

    pub async fn close(&self) {
        let mut guard = self.runtime.lock().await;
        if let Some(mut rt) = guard.take() {
            let _ = rt.browser.close().await;
            let _ = rt.browser.wait().await;
            rt.handler_task.abort();
        }
    }

    pub fn build_http_headers_for_domain(&self, target_url: &str, referer: &str) -> (String, Option<String>) {
        let ua = get_domain_user_agent(&self.cookies, target_url)
            .or_else(|| get_domain_user_agent(&self.cookies, referer))
            .unwrap_or_else(|| mangadl_core::DEFAULT_USER_AGENT.to_string());
        let cookie_hdr = build_cookie_header_for_url(&self.cookies, target_url)
            .or_else(|| build_cookie_header_for_url(&self.cookies, referer));
        (ua, cookie_hdr)
    }
}

pub struct DomainPageGuard {
    pub page: Page,
    fetch_task: Option<tokio::task::JoinHandle<()>>,
    owned_browser: Option<(Browser, tokio::task::JoinHandle<()>, Option<TempDir>)>,
    _interactive_guard: Option<tokio::sync::OwnedMutexGuard<()>>,
    _permit: tokio::sync::OwnedSemaphorePermit,
}

impl DomainPageGuard {
    pub fn is_headless(&self) -> bool {
        self.owned_browser.is_none()
    }
}

impl Drop for DomainPageGuard {
    fn drop(&mut self) {
        if let Some(t) = self.fetch_task.take() {
            t.abort();
        }
        let page = self.page.clone();
        let owned = self.owned_browser.take();
        let interactive_guard = self._interactive_guard.take();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let _ = page.close().await;
                if let Some((mut browser, handler_task, _tmp)) = owned {
                    let _ = browser.close().await;
                    let _ = browser.wait().await;
                    handler_task.abort();
                }
                drop(interactive_guard);
            });
        }
    }
}

async fn install_resource_filter(page: &Page) -> Option<tokio::task::JoinHandle<()>> {
    let patterns = vec![
        RequestPattern::builder()
            .url_pattern("*")
            .resource_type(ResourceType::Font)
            .build(),
        RequestPattern::builder()
            .url_pattern("*")
            .resource_type(ResourceType::Media)
            .build(),
    ];

    if page
        .execute(FetchEnableParams::builder().patterns(patterns).build())
        .await
        .is_err()
    {
        return None;
    }

    let Ok(mut stream) = page.event_listener::<EventRequestPaused>().await else {
        return None;
    };

    let page_clone = page.clone();
    Some(tokio::spawn(async move {
        while let Some(ev) = stream.next().await {
            let req_id = ev.request_id.clone();
            let should_block = matches!(ev.resource_type, ResourceType::Font | ResourceType::Media)
                || ANALYTICS_BLOCK_RE.is_match(&ev.request.url);
            if should_block {
                let _ = page_clone
                    .execute(FailRequestParams::new(req_id, ErrorReason::BlockedByClient))
                    .await;
            } else {
                let _ = page_clone
                    .execute(ContinueRequestParams::new(req_id))
                    .await;
            }
        }
    }))
}

pub fn has_cloudflare_marker(html: &str, title: &str, url: &str) -> bool {
    if html.is_empty() {
        return true;
    }
    let lower = html.to_ascii_lowercase();
    let lower_title = title.to_ascii_lowercase();
    let lower_url = url.to_ascii_lowercase();
    if lower_title.contains("just a moment") || lower_title.contains("attention required!") {
        return true;
    }
    if lower_url.contains("__cf_chl_") {
        return true;
    }
    const MARKERS: &[&str] = &[
        "just a moment",
        "id=\"challenge-running\"",
        "id=\"challenge-form\"",
        "cf_chl_opt",
        "checking your browser before accessing",
        "enable javascript and cookies to continue",
        "attention required! | cloudflare",
    ];
    MARKERS.iter().any(|m| lower.contains(m))
}

pub async fn open_interactive_verification(
    url: &str,
    paths: &AppPaths,
    cookies: &CookieStore,
    pool: &CdpPool,
    timeout_sec: u64,
) -> Result<VerifyOutcome, AppError> {
    let bin = find_chromium_binary().ok_or_else(|| {
        AppError::new(ErrorCode::BrowserMissing)
            .with_message("Không tìm thấy trình duyệt Chrome, Edge hoặc Chromium trên máy.")
            .with_hint("Hãy cài đặt Google Chrome hoặc Microsoft Edge rồi thử lại.")
            .with_http_status(503)
    })?;

    let host = Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or_default();
    let domain = canonical_domain(&host);

    let cancel_tok = CancellationToken::new();
    {
        let mut slot = pool.verify_cancel.lock().await;
        *slot = Some(cancel_tok.clone());
    }

    // Serialize access to the shared interactive profile while user verifies Cloudflare.
    let _interactive_guard = pool.interactive_lock.clone().lock_owned().await;

    let profile_dir: PathBuf = paths.data_dir.join("browser_profile").join("interactive");
    let _ = std::fs::create_dir_all(&profile_dir);

    let build_cfg = |user_dir: &std::path::Path| {
        BrowserConfig::builder()
            .chrome_executable(&bin.path)
            .user_data_dir(user_dir)
            .disable_default_args()
            .with_head()
            .window_size(620, 760)
            .arg("--disable-blink-features=AutomationControlled")
            .arg("--no-first-run")
            .arg("--no-default-browser-check")
            .arg("--no-sandbox")
            .build()
    };

    let mut _fallback_temp: Option<TempDir> = None;
    let launch_res = match build_cfg(&profile_dir) {
        Ok(cfg) => Browser::launch(cfg).await.ok(),
        Err(_) => None,
    };

    let (browser, mut handler) = match launch_res {
        Some(pair) => pair,
        None => {
            let tmp = TempDir::new_in(&paths.data_dir)
                .or_else(|_| TempDir::new())
                .map_err(|e| {
                    AppError::new(ErrorCode::BrowserMissing)
                        .with_message(format!("Không thể mở cửa sổ trình duyệt: {e}"))
                        .with_http_status(503)
                })?;
            let cfg = build_cfg(tmp.path()).map_err(|e| {
                AppError::new(ErrorCode::BrowserMissing)
                    .with_message(format!("Không thể mở cửa sổ trình duyệt: {e}"))
                    .with_http_status(503)
            })?;
            _fallback_temp = Some(tmp);
            Browser::launch(cfg).await.map_err(|e| {
                AppError::new(ErrorCode::BrowserMissing)
                    .with_message(format!("Không thể mở cửa sổ trình duyệt: {e}"))
                    .with_hint("Hãy cài đặt Google Chrome hoặc Microsoft Edge rồi thử lại.")
                    .with_http_status(503)
            })?
        }
    };

    let handler_task = tokio::spawn(async move {
        while let Some(_ev) = handler.next().await {}
    });

    let outcome = run_interactive_loop(
        &browser,
        url,
        &domain,
        cookies,
        &cancel_tok,
        timeout_sec,
    )
    .await;

    {
        let mut slot = pool.verify_cancel.lock().await;
        *slot = None;
    }

    handler_task.abort();

    let res = outcome?;
    pool.invalidate_context(&domain).await;
    Ok(res)
}

async fn run_interactive_loop(
    browser: &Browser,
    url: &str,
    domain: &str,
    cookies: &CookieStore,
    cancel_tok: &CancellationToken,
    timeout_sec: u64,
) -> Result<VerifyOutcome, AppError> {
    let page = match browser.pages().await {
        Ok(mut pages) if !pages.is_empty() => pages.remove(0),
        _ => browser.new_page("about:blank").await.map_err(|e| {
            AppError::new(ErrorCode::BrowserMissing)
                .with_message(format!("Không mở được tab xác minh: {e}"))
                .with_http_status(503)
        })?,
    };

    // Delete ONLY cookies matching target domain on persistent profile
    if let Ok(all_resp) = page.execute(GetCookiesParams::default()).await {
        for del in build_delete_cookie_params(&all_resp.result.cookies, domain) {
            let _ = page.execute(del).await;
        }
    }

    // Re-inject non-CF login/session cookies
    let preserved: Vec<_> = cookies
        .load_cookies(domain)
        .into_iter()
        .filter(|c| c.name != "cf_clearance" && c.name != "__cf_bm")
        .collect();
    if !preserved.is_empty() {
        let params = to_cdp_cookie_params(&preserved, domain);
        if !params.is_empty() {
            let _ = page.execute(SetCookiesParams::new(params)).await;
        }
    }

    if let Some(script) = cookies.local_storage_script(domain) {
        let _ = page.evaluate_on_new_document(script).await;
    }

    let _ = tokio::time::timeout(Duration::from_secs(35), page.goto(url)).await;

    let mut verified_ua = page
        .evaluate("() => navigator.userAgent")
        .await
        .ok()
        .and_then(|v| v.into_value::<String>().ok())
        .map(|s| s.trim().to_string())
        .unwrap_or_default();

    let deadline = Instant::now() + Duration::from_secs(timeout_sec.clamp(15, 600));
    let mut last_cookies = Vec::new();
    let mut last_local_storage = mangadl_cookies::LocalStorageMap::new();
    let mut saw_clean_page = false;
    let mut closed_by_user = false;
    let _seen_targets: HashSet<String> = HashSet::new();

    let mut cookie_params = GetCookiesParams::default();
    cookie_params.urls = Some(vec![url.to_string()]);

    while Instant::now() < deadline {
        if cancel_tok.is_cancelled() {
            return Err(AppError::new(ErrorCode::VerificationCancelled));
        }

        if let Ok(resp) = page.execute(cookie_params.clone()).await {
            last_cookies = resp
                .result
                .cookies
                .into_iter()
                .filter(|c| domain_matches_cookie(&c.domain, domain))
                .collect();
        } else {
            closed_by_user = true;
            break;
        }

        let open_pages = browser.pages().await.unwrap_or_default();
        let active_pages: Vec<_> = if open_pages.is_empty() {
            vec![page.clone()]
        } else {
            open_pages
        };

        let mut any_readable = false;
        let mut clean_tab = None;
        for p in &active_pages {
            if let Ok(html) = p.content().await {
                any_readable = true;
                let title = p.get_title().await.ok().flatten().unwrap_or_default();
                let cur_url = p.url().await.ok().flatten().unwrap_or_default();
                if !has_cloudflare_marker(&html, &title, &cur_url) && html.len() > 500 {
                    clean_tab = Some(p.clone());
                    break;
                }
            }
        }

        if !any_readable {
            closed_by_user = true;
            break;
        }

        if let Some(tab) = clean_tab {
            saw_clean_page = true;
            if let Ok(resp2) = tab.execute(cookie_params.clone()).await {
                let filtered: Vec<_> = resp2
                    .result
                    .cookies
                    .into_iter()
                    .filter(|c| domain_matches_cookie(&c.domain, domain))
                    .collect();
                if !filtered.is_empty() {
                    last_cookies = filtered;
                }
            }
            if let Ok(ua_res) = tab.evaluate("() => navigator.userAgent").await
                && let Ok(ua_now) = ua_res.into_value::<String>()
                && !ua_now.trim().is_empty()
            {
                verified_ua = ua_now.trim().to_string();
            }
            // Đăng nhập bằng token trong localStorage: lấy lại để lưu cùng cookies.
            if let Ok(res) = tab.evaluate_expression(DUMP_LOCAL_STORAGE_JS).await
                && let Ok(raw) = res.into_value::<String>()
            {
                let items = parse_local_storage_dump(&raw, domain);
                if !items.is_empty() {
                    last_local_storage = items;
                }
            }
        }

        tokio::time::sleep(Duration::from_millis(800)).await;
    }

    let entries = from_cdp_cookies(last_cookies);
    let has_cf_clearance = entries.iter().any(|c| c.name == "cf_clearance");
    let has_verified_cookies = has_cf_clearance || (saw_clean_page && !entries.is_empty());

    if !has_verified_cookies {
        if closed_by_user {
            return Err(AppError::new(ErrorCode::VerificationCancelled)
                .with_message("Cửa sổ xác minh đã bị đóng trước khi hoàn tất.")
                .with_hint("Mở lại trình duyệt xác minh và chờ trang tải xong nội dung trước khi đóng.")
                .with_http_status(499));
        }
        return Err(AppError::new(ErrorCode::CloudflareChallenge)
            .with_message(format!("Hết thời gian chờ xác minh Cloudflare cho {domain}."))
            .with_hint("Thử mở lại trình duyệt xác minh hoặc dán cookies thủ công trong Cài đặt.")
            .with_http_status(408));
    }

    let summary = cookies.save_cookies_entries(domain, &entries).map_err(|e| {
        AppError::new(ErrorCode::CloudflareChallenge).with_detail(format!("Save cookies failed: {e}"))
    })?;
    if !verified_ua.is_empty() {
        let _ = cookies.save_domain_user_agent(domain, &verified_ua);
    }
    if !last_local_storage.is_empty() {
        let _ = cookies.merge_local_storage(domain, &last_local_storage);
    }

    Ok(VerifyOutcome {
        ok: true,
        domain: summary.domain,
        count: summary.count,
        user_agent: verified_ua,
    })
}
