use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
pub struct VerifyBounds {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub dpr: Option<f64>,
}

#[cfg(target_os = "windows")]
mod imp {
    use super::VerifyBounds;
    use async_trait::async_trait;
    use base64::Engine;
    use mangadl_browser::VerifyOutcome;
    use mangadl_browser::pool::has_cloudflare_marker;
    use mangadl_cookies::{
        CookieEntry, CookieStore, DUMP_LOCAL_STORAGE_JS, LocalStorageMap, parse_local_storage_dump,
    };
    use mangadl_core::DEFAULT_USER_AGENT;
    use mangadl_core::errors::{AppError, ErrorCode};
    use mangadl_extractors::candidates::{
        derive_gallery_image_urls, derive_numeric_pattern, derive_numeric_pattern_from_sniffed,
        extract_embedded_image_list, extract_gallery_thumbnail_extensions,
        extract_paged_gallery_candidates, filter_repeated_warning_images,
    };
    use mangadl_extractors::classifier::{
        PageKind, browser_result_from_classification, classify_html,
    };
    use mangadl_extractors::{
        BlockOrGate, BrowserBackend, BrowserChapterResult, ExtractorContext, GenericExtractor,
        clean_site_name, detect_block_or_gate, firewall_block_error,
    };
    use scraper::Html;
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;
    use tao::dpi::{PhysicalPosition, PhysicalSize};
    use tao::event::{Event, WindowEvent};
    use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
    use tao::window::{Icon, Window, WindowBuilder};
    use tokio::sync::{Mutex as AsyncMutex, Semaphore, oneshot};
    use tokio::time::Instant;
    use tokio_util::sync::CancellationToken;
    use url::Url;
    use wry::cookie::{Cookie as WryCookie, SameSite};
    use wry::dpi::{Position, Size};
    use wry::{Rect, WebContext, WebView, WebViewBuilder};

    fn canonical_domain(host: &str) -> String {
        let mut h = host.trim().to_ascii_lowercase();
        if let Some(stripped) = h.strip_prefix("www.") {
            h = stripped.to_string();
        }
        h
    }

    fn domain_matches_cookie(cookie_dom: &str, target_dom: &str) -> bool {
        let cd = cookie_dom.trim().trim_start_matches('.').to_ascii_lowercase();
        let td = target_dom.trim().trim_start_matches('.').to_ascii_lowercase();
        if cd.is_empty() || td.is_empty() {
            return false;
        }
        cd == td || td.ends_with(&format!(".{cd}")) || cd.ends_with(&format!(".{td}"))
    }

    fn from_wry_cookies(list: Vec<WryCookie<'static>>, target_domain: &str) -> Vec<CookieEntry> {
        let mut out = Vec::new();
        for c in list {
            let dom = c.domain().unwrap_or(target_domain).to_string();
            if !domain_matches_cookie(&dom, target_domain) {
                continue;
            }
            let name = c.name().to_string();
            if name.is_empty() {
                continue;
            }
            let expires = c
                .expires_datetime()
                .map(|dt| dt.unix_timestamp() as f64)
                .filter(|&ts| ts > 0.0);
            let same_site = c.same_site().map(|s| match s {
                SameSite::Lax => "Lax".to_string(),
                SameSite::Strict => "Strict".to_string(),
                SameSite::None => "None".to_string(),
            });
            out.push(CookieEntry {
                name,
                value: c.value().to_string(),
                domain: dom,
                path: c.path().unwrap_or("/").to_string(),
                http_only: c.http_only().unwrap_or(false),
                secure: c.secure().unwrap_or(false),
                expires,
                same_site,
            });
        }
        out
    }

    fn seed_webview_cookies(
        wv: &WebView,
        url: &str,
        domain: &str,
        cookies: &CookieStore,
        clear_cf: bool,
    ) {
        if clear_cf && let Ok(existing) = wv.cookies_for_url(url) {
            for c in existing {
                if (c.name() == "cf_clearance" || c.name() == "__cf_bm")
                    && domain_matches_cookie(c.domain().unwrap_or(""), domain)
                {
                    let _ = wv.delete_cookie(&c);
                }
            }
        }
        for entry in cookies.load_cookies(domain) {
            if clear_cf && (entry.name == "cf_clearance" || entry.name == "__cf_bm") {
                continue;
            }
            let mut b = WryCookie::build((entry.name, entry.value))
                .domain(entry.domain)
                .path(entry.path)
                .http_only(entry.http_only)
                .secure(entry.secure);
            if let Some(ss) = entry.same_site.as_deref() {
                match ss.to_ascii_lowercase().as_str() {
                    "lax" => b = b.same_site(SameSite::Lax),
                    "strict" => b = b.same_site(SameSite::Strict),
                    "none" => b = b.same_site(SameSite::None),
                    _ => {}
                }
            }
            let _ = wv.set_cookie(&b.build());
        }
    }

    fn compute_rect(window: &Window, bounds: Option<&VerifyBounds>) -> Rect {
        if let Some(b) = bounds {
            let dpr = b
                .dpr
                .filter(|d| d.is_finite() && *d > 0.0)
                .unwrap_or_else(|| window.scale_factor());
            let x = (b.x.max(0.0) * dpr).round() as i32;
            let y = (b.y.max(0.0) * dpr).round() as i32;
            let w = (b.width.max(240.0) * dpr).round() as u32;
            let h = (b.height.max(180.0) * dpr).round() as u32;
            return Rect {
                position: Position::Physical(PhysicalPosition::new(x, y)),
                size: Size::Physical(PhysicalSize::new(w, h)),
            };
        }
        let inner = window.inner_size();
        let pad_x = (inner.width / 10).max(40);
        let top_y = 110u32.min(inner.height / 4);
        let bottom_pad = 48u32;
        let w = inner.width.saturating_sub(pad_x * 2).max(320);
        let h = inner.height.saturating_sub(top_y + bottom_pad).max(240);
        Rect {
            position: Position::Physical(PhysicalPosition::new(pad_x as i32, top_y as i32)),
            size: Size::Physical(PhysicalSize::new(w, h)),
        }
    }

    fn decode_script_json(raw: &str) -> serde_json::Value {
        if let Ok(Value::String(inner)) = serde_json::from_str::<serde_json::Value>(raw)
            && let Ok(v) = serde_json::from_str::<serde_json::Value>(&inner)
        {
            return v;
        }
        serde_json::from_str::<serde_json::Value>(raw).unwrap_or(serde_json::Value::Null)
    }

    use serde_json::Value;

    struct VerifyProbeData {
        cookies: Vec<WryCookie<'static>>,
        js_rx: oneshot::Receiver<String>,
    }

    struct ActiveVerifyControl {
        session_id: u64,
        cancel_tok: CancellationToken,
        finish_flag: Arc<AtomicBool>,
    }

    enum AppEvent {
        OpenVerify {
            session_id: u64,
            url: String,
            domain: String,
            bounds: Option<VerifyBounds>,
            cookies: CookieStore,
            ready_tx: oneshot::Sender<Result<(), AppError>>,
        },
        ResizeVerify {
            bounds: VerifyBounds,
        },
        ProbeVerify {
            session_id: u64,
            target_url: String,
            reply_tx: oneshot::Sender<Option<VerifyProbeData>>,
        },
        CollectVerifyCookies {
            session_id: u64,
            target_url: String,
            reply_tx: oneshot::Sender<Vec<WryCookie<'static>>>,
        },
        CloseVerify {
            session_id: u64,
        },
        OpenHidden {
            task_id: u64,
            url: String,
            domain: String,
            cookies: CookieStore,
            ready_tx: oneshot::Sender<Result<(), AppError>>,
        },
        EvalHidden {
            task_id: u64,
            script: String,
            reply_tx: oneshot::Sender<Option<oneshot::Receiver<String>>>,
        },
        CloseHidden {
            task_id: u64,
        },
        QuitApp,
    }

    #[derive(Clone)]
    pub struct WebViewBridge {
        proxy: EventLoopProxy<AppEvent>,
        next_id: Arc<AtomicU64>,
        verify_lock: Arc<AsyncMutex<()>>,
        active_verify: Arc<Mutex<Option<ActiveVerifyControl>>>,
        hidden_sem: Arc<Semaphore>,
    }

    impl WebViewBridge {
        fn new(proxy: EventLoopProxy<AppEvent>) -> Self {
            Self {
                proxy,
                next_id: Arc::new(AtomicU64::new(1)),
                verify_lock: Arc::new(AsyncMutex::new(())),
                active_verify: Arc::new(Mutex::new(None)),
                hidden_sem: Arc::new(Semaphore::new(2)),
            }
        }

        pub fn request_quit(&self) {
            let _ = self.proxy.send_event(AppEvent::QuitApp);
        }

        pub fn resize_verify(&self, bounds: VerifyBounds) -> bool {
            let active = self.active_verify.lock().unwrap().is_some();
            if !active {
                return false;
            }
            let _ = self.proxy.send_event(AppEvent::ResizeVerify { bounds });
            true
        }

        pub fn cancel_verification(&self) -> bool {
            if let Some(ctrl) = self.active_verify.lock().unwrap().as_ref() {
                ctrl.cancel_tok.cancel();
                let _ = self.proxy.send_event(AppEvent::CloseVerify {
                    session_id: ctrl.session_id,
                });
                return true;
            }
            false
        }

        pub fn finish_verification(&self) -> bool {
            if let Some(ctrl) = self.active_verify.lock().unwrap().as_ref() {
                ctrl.finish_flag.store(true, Ordering::SeqCst);
                return true;
            }
            false
        }

        pub async fn verify_cloudflare(
            &self,
            url: &str,
            bounds: Option<VerifyBounds>,
            cookies: &CookieStore,
            timeout_sec: u64,
        ) -> Result<VerifyOutcome, AppError> {
            let _guard = self.verify_lock.lock().await;
            let host = Url::parse(url)
                .ok()
                .and_then(|u| u.host_str().map(str::to_string))
                .unwrap_or_default();
            let domain = canonical_domain(&host);
            let session_id = self.next_id.fetch_add(1, Ordering::SeqCst);
            let cancel_tok = CancellationToken::new();
            let finish_flag = Arc::new(AtomicBool::new(false));

            {
                let mut slot = self.active_verify.lock().unwrap();
                *slot = Some(ActiveVerifyControl {
                    session_id,
                    cancel_tok: cancel_tok.clone(),
                    finish_flag: finish_flag.clone(),
                });
            }

            struct ClearOnDrop<'a> {
                slot: &'a Mutex<Option<ActiveVerifyControl>>,
                proxy: &'a EventLoopProxy<AppEvent>,
                session_id: u64,
            }
            impl Drop for ClearOnDrop<'_> {
                fn drop(&mut self) {
                    let mut g = self.slot.lock().unwrap();
                    if g.as_ref().is_some_and(|c| c.session_id == self.session_id) {
                        *g = None;
                    }
                    let _ = self.proxy.send_event(AppEvent::CloseVerify {
                        session_id: self.session_id,
                    });
                }
            }
            let _cleanup = ClearOnDrop {
                slot: &self.active_verify,
                proxy: &self.proxy,
                session_id,
            };

            let (ready_tx, ready_rx) = oneshot::channel();
            self.proxy
                .send_event(AppEvent::OpenVerify {
                    session_id,
                    url: url.to_string(),
                    domain: domain.clone(),
                    bounds,
                    cookies: cookies.clone(),
                    ready_tx,
                })
                .map_err(|_| {
                    AppError::new(ErrorCode::BrowserMissing)
                        .with_message("Cửa sổ ứng dụng đã đóng.")
                        .with_http_status(503)
                })?;

            ready_rx
                .await
                .map_err(|_| {
                    AppError::new(ErrorCode::BrowserMissing)
                        .with_message("Không thể khởi tạo WebView2 xác minh.")
                        .with_http_status(503)
                })??;

            let deadline = Instant::now() + Duration::from_secs(timeout_sec.clamp(15, 600));
            let mut last_entries: Vec<CookieEntry> = Vec::new();
            let mut last_local_storage = LocalStorageMap::new();
            let mut verified_ua = DEFAULT_USER_AGENT.to_string();
            let mut saw_clean_page = false;
            let mut manual_finish = false;

            while Instant::now() < deadline {
                if cancel_tok.is_cancelled() {
                    return Err(AppError::new(ErrorCode::VerificationCancelled));
                }

                if finish_flag.load(Ordering::SeqCst) {
                    manual_finish = true;
                    let (ctx, crx) = oneshot::channel();
                    if self
                        .proxy
                        .send_event(AppEvent::CollectVerifyCookies {
                            session_id,
                            target_url: url.to_string(),
                            reply_tx: ctx,
                        })
                        .is_ok()
                        && let Ok(raw_cookies) = crx.await
                    {
                        let entries = from_wry_cookies(raw_cookies, &domain);
                        if !entries.is_empty() {
                            last_entries = entries;
                        }
                    }
                    // Đọc localStorage lần cuối (đăng nhập bằng token lưu ở localStorage).
                    let (ptx, prx) = oneshot::channel();
                    if self
                        .proxy
                        .send_event(AppEvent::ProbeVerify {
                            session_id,
                            target_url: url.to_string(),
                            reply_tx: ptx,
                        })
                        .is_ok()
                        && let Ok(Some(probe)) = prx.await
                        && let Ok(Ok(raw_js)) =
                            tokio::time::timeout(Duration::from_secs(2), probe.js_rx).await
                    {
                        let v = decode_script_json(&raw_js);
                        if let Some(ls_raw) = v["ls"].as_str() {
                            let items = parse_local_storage_dump(ls_raw, &domain);
                            if !items.is_empty() {
                                last_local_storage = items;
                            }
                        }
                    }
                    break;
                }

                let (ptx, prx) = oneshot::channel();
                if self
                    .proxy
                    .send_event(AppEvent::ProbeVerify {
                        session_id,
                        target_url: url.to_string(),
                        reply_tx: ptx,
                    })
                    .is_err()
                {
                    break;
                }

                if let Ok(Some(probe)) = prx.await {
                    let entries = from_wry_cookies(probe.cookies, &domain);
                    if !entries.is_empty() {
                        last_entries = entries;
                    }
                    if let Ok(Ok(raw_js)) =
                        tokio::time::timeout(Duration::from_secs(2), probe.js_rx).await
                    {
                        let v = decode_script_json(&raw_js);
                        let title = v["title"].as_str().unwrap_or("");
                        let cur_url = v["url"].as_str().unwrap_or("");
                        let ua = v["ua"].as_str().unwrap_or("").trim();
                        if let Some(ls_raw) = v["ls"].as_str() {
                            let items = parse_local_storage_dump(ls_raw, &domain);
                            if !items.is_empty() {
                                last_local_storage = items;
                            }
                        }
                        let html_len = v["htmlLen"].as_u64().unwrap_or(0);
                        let text = v["text"].as_str().unwrap_or("");
                        if !ua.is_empty() {
                            verified_ua = ua.to_string();
                        }
                        let is_clean = !cur_url.is_empty()
                            && cur_url != "about:blank"
                            && !has_cloudflare_marker(text, title, cur_url)
                            && html_len > 500;
                        if is_clean {
                            saw_clean_page = true;
                        }
                    }
                } else {
                    // Verify webview closed unexpectedly
                    break;
                }

                tokio::time::sleep(Duration::from_millis(750)).await;
            }

            if cancel_tok.is_cancelled() {
                return Err(AppError::new(ErrorCode::VerificationCancelled));
            }

            let has_cf = last_entries.iter().any(|c| c.name == "cf_clearance");
            let ok = has_cf
                || (manual_finish
                    && (saw_clean_page || !last_entries.is_empty() || !last_local_storage.is_empty()));
            if !ok {
                if manual_finish {
                    return Err(AppError::new(ErrorCode::CloudflareChallenge)
                        .with_message(format!("Chưa nhận được cookie hợp lệ cho {domain}."))
                        .with_hint("Hãy chờ trang tải xong nội dung rồi bấm Hoàn tất.")
                        .with_http_status(400));
                }
                return Err(AppError::new(ErrorCode::CloudflareChallenge)
                    .with_message(format!("Hết thời gian chờ xác minh Cloudflare cho {domain}."))
                    .with_hint("Thử mở lại trình duyệt xác minh hoặc dán cookies thủ công trong Cài đặt.")
                    .with_http_status(408));
            }

            let (saved_domain, saved_count) = if !last_entries.is_empty() {
                let summary = cookies.save_cookies_entries(&domain, &last_entries).map_err(|e| {
                    AppError::new(ErrorCode::CloudflareChallenge)
                        .with_detail(format!("Save cookies failed: {e}"))
                })?;
                (summary.domain, summary.count)
            } else {
                (domain.clone(), 0)
            };
            if !verified_ua.is_empty() {
                let _ = cookies.save_domain_user_agent(&domain, &verified_ua);
            }
            if !last_local_storage.is_empty() {
                let _ = cookies.merge_local_storage(&domain, &last_local_storage);
            }

            Ok(VerifyOutcome {
                ok: true,
                domain: saved_domain,
                count: saved_count,
                user_agent: verified_ua,
            })
        }

        async fn run_hidden_eval<F, T>(
            &self,
            url: &str,
            cookies: &CookieStore,
            scroll_steps: usize,
            inspect_fn: F,
        ) -> Result<T, AppError>
        where
            F: FnOnce(String, String, String) -> Result<T, AppError>,
        {
            let _permit = self.hidden_sem.acquire().await.map_err(|_| {
                AppError::new(ErrorCode::BrowserMissing)
                    .with_detail("Hidden WebView semaphore closed")
            })?;
            let task_id = self.next_id.fetch_add(1, Ordering::SeqCst);
            let domain = clean_site_name(url);

            struct CloseHiddenGuard<'a> {
                proxy: &'a EventLoopProxy<AppEvent>,
                task_id: u64,
            }
            impl Drop for CloseHiddenGuard<'_> {
                fn drop(&mut self) {
                    let _ = self.proxy.send_event(AppEvent::CloseHidden {
                        task_id: self.task_id,
                    });
                }
            }
            let _guard = CloseHiddenGuard {
                proxy: &self.proxy,
                task_id,
            };

            let (rtx, rrx) = oneshot::channel();
            self.proxy
                .send_event(AppEvent::OpenHidden {
                    task_id,
                    url: url.to_string(),
                    domain: domain.clone(),
                    cookies: cookies.clone(),
                    ready_tx: rtx,
                })
                .map_err(|_| {
                    AppError::new(ErrorCode::BrowserMissing)
                        .with_message("WebView2 event loop đã đóng.")
                })?;
            rrx.await
                .map_err(|_| AppError::new(ErrorCode::BrowserMissing))??;

            // Wait for page load completion
            let mut final_url = url.to_string();
            let mut title = String::new();
            let load_deadline = Instant::now() + Duration::from_secs(20);
            while Instant::now() < load_deadline {
                let (etx, erx) = oneshot::channel();
                let script = "JSON.stringify({ready:document.readyState,url:location.href||'',title:document.title||'',len:(document.documentElement?document.documentElement.innerHTML.length:0)})".to_string();
                if self
                    .proxy
                    .send_event(AppEvent::EvalHidden {
                        task_id,
                        script,
                        reply_tx: etx,
                    })
                    .is_err()
                {
                    break;
                }
                if let Ok(Some(js_rx)) = erx.await
                    && let Ok(Ok(raw)) =
                        tokio::time::timeout(Duration::from_secs(3), js_rx).await
                {
                    let v = decode_script_json(&raw);
                    let ready = v["ready"].as_str().unwrap_or("");
                    let len = v["len"].as_u64().unwrap_or(0);
                    if let Some(u) = v["url"].as_str().filter(|s| !s.is_empty() && *s != "about:blank") {
                        final_url = u.to_string();
                    }
                    if let Some(t) = v["title"].as_str() {
                        title = t.to_string();
                    }
                    if (ready == "complete" || ready == "interactive") && len > 200 {
                        break;
                    }
                }
                tokio::time::sleep(Duration::from_millis(350)).await;
            }

            if scroll_steps > 0 {
                for _ in 0..scroll_steps {
                    let (etx, erx) = oneshot::channel();
                    let _ = self.proxy.send_event(AppEvent::EvalHidden {
                        task_id,
                        script: "window.scrollBy(0, window.innerHeight || 900); 'ok'".to_string(),
                        reply_tx: etx,
                    });
                    if let Ok(Some(js_rx)) = erx.await {
                        let _ = tokio::time::timeout(Duration::from_secs(2), js_rx).await;
                    }
                    tokio::time::sleep(Duration::from_millis(400)).await;
                }
            } else {
                tokio::time::sleep(Duration::from_millis(600)).await;
            }

            let (etx, erx) = oneshot::channel();
            self.proxy
                .send_event(AppEvent::EvalHidden {
                    task_id,
                    script: "JSON.stringify({html:(document.documentElement?document.documentElement.outerHTML:''),url:location.href||'',title:document.title||''})".to_string(),
                    reply_tx: etx,
                })
                .map_err(|_| AppError::new(ErrorCode::BrowserMissing))?;
            let js_rx = erx
                .await
                .ok()
                .flatten()
                .ok_or_else(|| AppError::new(ErrorCode::BrowserMissing))?;
            let raw = tokio::time::timeout(Duration::from_secs(5), js_rx)
                .await
                .map_err(|_| AppError::new(ErrorCode::Network).with_detail("WebView2 script timeout"))?
                .map_err(|_| AppError::new(ErrorCode::BrowserMissing))?;

            let v = decode_script_json(&raw);
            let html = v["html"].as_str().unwrap_or("").to_string();
            if let Some(u) = v["url"].as_str().filter(|s| !s.is_empty()) {
                final_url = u.to_string();
            }
            if let Some(t) = v["title"].as_str() {
                title = t.to_string();
            }

            match detect_block_or_gate(&html, 200) {
                Some(BlockOrGate::CrowdSecBan) | Some(BlockOrGate::AgeGate) => {
                    return Err(firewall_block_error(&html, 403, &final_url));
                }
                Some(BlockOrGate::CloudflareChallenge) => {
                    return Err(AppError::new(ErrorCode::CloudflareChallenge)
                        .with_message(format!("Trang {domain} yêu cầu xác minh Cloudflare."))
                        .with_hint("Bấm 'Mở trình duyệt xác minh Cloudflare' để xác minh ngay trong app.")
                        .with_http_status(403));
                }
                None if has_cloudflare_marker(&html, &title, &final_url) => {
                    return Err(AppError::new(ErrorCode::CloudflareChallenge)
                        .with_message(format!("Trang {domain} yêu cầu xác minh Cloudflare."))
                        .with_hint("Bấm 'Mở trình duyệt xác minh Cloudflare' để xác minh ngay trong app.")
                        .with_http_status(403));
                }
                None => {}
            }

            inspect_fn(html, final_url, title)
        }

        async fn sniff_hidden_images(
            &self,
            url: &str,
            cookies: &CookieStore,
        ) -> Result<Vec<String>, AppError> {
            let _permit = self.hidden_sem.acquire().await.map_err(|_| {
                AppError::new(ErrorCode::BrowserMissing)
                    .with_detail("Hidden WebView semaphore closed")
            })?;
            let task_id = self.next_id.fetch_add(1, Ordering::SeqCst);
            let domain = clean_site_name(url);

            struct CloseHiddenGuard<'a> {
                proxy: &'a EventLoopProxy<AppEvent>,
                task_id: u64,
            }
            impl Drop for CloseHiddenGuard<'_> {
                fn drop(&mut self) {
                    let _ = self.proxy.send_event(AppEvent::CloseHidden {
                        task_id: self.task_id,
                    });
                }
            }
            let _guard = CloseHiddenGuard {
                proxy: &self.proxy,
                task_id,
            };

            let (rtx, rrx) = oneshot::channel();
            self.proxy
                .send_event(AppEvent::OpenHidden {
                    task_id,
                    url: url.to_string(),
                    domain: domain.clone(),
                    cookies: cookies.clone(),
                    ready_tx: rtx,
                })
                .map_err(|_| {
                    AppError::new(ErrorCode::BrowserMissing)
                        .with_message("WebView2 event loop đã đóng.")
                })?;
            rrx.await
                .map_err(|_| AppError::new(ErrorCode::BrowserMissing))??;

            let mut final_url = url.to_string();
            let mut title = String::new();
            let load_deadline = Instant::now() + Duration::from_secs(20);
            while Instant::now() < load_deadline {
                let (etx, erx) = oneshot::channel();
                let script = "JSON.stringify({ready:document.readyState,url:location.href||'',title:document.title||'',len:(document.documentElement?document.documentElement.innerHTML.length:0)})".to_string();
                if self
                    .proxy
                    .send_event(AppEvent::EvalHidden {
                        task_id,
                        script,
                        reply_tx: etx,
                    })
                    .is_err()
                {
                    break;
                }
                if let Ok(Some(js_rx)) = erx.await
                    && let Ok(Ok(raw)) =
                        tokio::time::timeout(Duration::from_secs(3), js_rx).await
                {
                    let v = decode_script_json(&raw);
                    let ready = v["ready"].as_str().unwrap_or("");
                    let len = v["len"].as_u64().unwrap_or(0);
                    if let Some(u) = v["url"].as_str().filter(|s| !s.is_empty() && *s != "about:blank") {
                        final_url = u.to_string();
                    }
                    if let Some(t) = v["title"].as_str() {
                        title = t.to_string();
                    }
                    if (ready == "complete" || ready == "interactive") && len > 200 {
                        break;
                    }
                }
                tokio::time::sleep(Duration::from_millis(350)).await;
            }

            // Chờ JS của trang tải ảnh qua Fetch/XHR (và prefetch trang kế) rồi thu thập URL từ PerformanceResourceTiming.
            let collect_script = r#"(() => {
                const out = [];
                const seen = new Set();
                const push = (u) => {
                    if (typeof u === 'string' && /^https?:/i.test(u) && !seen.has(u)) {
                        seen.add(u);
                        out.push(u);
                    }
                };
                try {
                    for (const e of performance.getEntriesByType('resource')) {
                        push(e && e.name);
                    }
                } catch (_) {}
                try {
                    for (const img of document.images) {
                        push(img.currentSrc || img.src);
                    }
                } catch (_) {}
                return JSON.stringify(out);
            })()"#.to_string();

            let mut latest_urls: Vec<String> = Vec::new();
            let min_wait = Instant::now() + Duration::from_millis(1200);
            let sniff_deadline = Instant::now() + Duration::from_secs(6);
            loop {
                tokio::time::sleep(Duration::from_millis(400)).await;
                let (etx, erx) = oneshot::channel();
                if self
                    .proxy
                    .send_event(AppEvent::EvalHidden {
                        task_id,
                        script: collect_script.clone(),
                        reply_tx: etx,
                    })
                    .is_err()
                {
                    break;
                }
                if let Ok(Some(js_rx)) = erx.await
                    && let Ok(Ok(raw)) =
                        tokio::time::timeout(Duration::from_secs(3), js_rx).await
                {
                    let v = decode_script_json(&raw);
                    if let Some(arr) = v.as_array() {
                        latest_urls = arr
                            .iter()
                            .filter_map(|x| x.as_str().map(str::to_string))
                            .collect();
                    }
                }
                if Instant::now() >= min_wait && derive_numeric_pattern_from_sniffed(&latest_urls, 3).is_some() {
                    break;
                }
                if Instant::now() >= sniff_deadline {
                    break;
                }
            }

            if latest_urls.is_empty() {
                let (etx, erx) = oneshot::channel();
                if self
                    .proxy
                    .send_event(AppEvent::EvalHidden {
                        task_id,
                        script: "document.documentElement?document.documentElement.outerHTML:''".to_string(),
                        reply_tx: etx,
                    })
                    .is_ok()
                    && let Ok(Some(js_rx)) = erx.await
                    && let Ok(Ok(raw)) = tokio::time::timeout(Duration::from_secs(3), js_rx).await
                {
                    let html = decode_script_json(&raw).as_str().unwrap_or("").to_string();
                    if detect_block_or_gate(&html, 200).is_some()
                        || has_cloudflare_marker(&html, &title, &final_url)
                    {
                        return Err(firewall_block_error(&html, 403, &final_url));
                    }
                }
            }

            Ok(latest_urls)
        }
    }

    pub struct WebView2Backend {
        bridge: WebViewBridge,
        cookies: CookieStore,
    }

    impl WebView2Backend {
        pub fn new(bridge: WebViewBridge, cookies: CookieStore) -> Self {
            Self { bridge, cookies }
        }
    }

    #[async_trait]
    impl BrowserBackend for WebView2Backend {
        async fn fetch_series_html(&self, url: &str) -> Result<(String, String), AppError> {
            self.bridge
                .run_hidden_eval(url, &self.cookies, 0, |html, final_url, _| Ok((html, final_url)))
                .await
        }

        async fn sniff_page_images(&self, url: &str) -> Result<Vec<String>, AppError> {
            self.bridge.sniff_hidden_images(url, &self.cookies).await
        }

        async fn extract_chapter(&self, url: &str) -> Result<BrowserChapterResult, AppError> {
            let (html, final_url, title) = self
                .bridge
                .run_hidden_eval(url, &self.cookies, 4, |html, final_url, title| {
                    Ok((html, final_url, title))
                })
                .await?;
            let cls = classify_html(&html, &final_url, None);
            let mut resolved_gallery: Option<(Vec<String>, bool)> = None;

            if let PageKind::ReaderPaged { ref gallery } = cls.kind
                && !gallery.page_urls.is_empty()
            {
                if let Some(emb) = extract_embedded_image_list(&html, &final_url, gallery.total_pages) {
                    resolved_gallery = Some((emb, true));
                } else {
                    let exts = {
                        let doc = Html::parse_document(&html);
                        extract_gallery_thumbnail_extensions(&doc, &gallery.gallery_url)
                    };
                    let http_ctx = ExtractorContext::new(self.cookies.clone(), false);
                    let g_res = GenericExtractor::new()
                        .fetch_gallery_pages_http(
                            &gallery.page_urls,
                            &final_url,
                            Some(&gallery.gallery_url),
                            Some(exts.clone()),
                            &http_ctx,
                        )
                        .await;
                    if !g_res.failed && !g_res.pages.is_empty() {
                        resolved_gallery = Some((g_res.pages, g_res.derived_gallery));
                    } else if gallery.page_urls.len() >= 2 {
                        let (r1, r2) = tokio::join!(
                            self.fetch_series_html(&gallery.page_urls[0]),
                            self.fetch_series_html(&gallery.page_urls[1])
                        );
                        if let (Ok((h1, u1)), Ok((h2, u2))) = (r1, r2) {
                            let c1 = extract_paged_gallery_candidates(&h1, &u1);
                            let c2 = extract_paged_gallery_candidates(&h2, &u2);
                            if let Some(pat) = derive_numeric_pattern(&c1, &c2, gallery.total_pages) {
                                let built = pat.build_urls(gallery.total_pages, Some(&exts), &pat.ext_default);
                                resolved_gallery = Some((built, true));
                            } else if let Some(d) =
                                derive_gallery_image_urls(&c1, &c2, gallery.total_pages, Some(&exts))
                            {
                                resolved_gallery = Some((d, true));
                            } else if let Ok(sniffed) = self.sniff_page_images(&gallery.page_urls[0]).await
                                && let Some(pat) = derive_numeric_pattern_from_sniffed(&sniffed, gallery.total_pages)
                            {
                                let built = pat.build_urls(gallery.total_pages, Some(&exts), &pat.ext_default);
                                resolved_gallery = Some((built, true));
                            } else {
                                let f = filter_repeated_warning_images(&[c1, c2]);
                                if !f.is_empty() {
                                    resolved_gallery = Some((f, false));
                                }
                            }
                        }
                    }
                }
            }

            browser_result_from_classification(cls, &html, &final_url, title, "webview2", resolved_gallery)
        }

        async fn download_image(&self, url: &str, referer: Option<&str>) -> Result<Vec<u8>, AppError> {
            let page_url = referer.unwrap_or(url);
            let target_json = serde_json::to_string(url).unwrap_or_else(|_| "\"\"".to_string());
            let _permit = self.bridge.hidden_sem.acquire().await.map_err(|_| {
                AppError::new(ErrorCode::BrowserMissing)
            })?;
            let task_id = self.bridge.next_id.fetch_add(1, Ordering::SeqCst);
            let domain = clean_site_name(page_url);
            let (rtx, rrx) = oneshot::channel();
            self.bridge
                .proxy
                .send_event(AppEvent::OpenHidden {
                    task_id,
                    url: page_url.to_string(),
                    domain,
                    cookies: self.cookies.clone(),
                    ready_tx: rtx,
                })
                .map_err(|_| AppError::new(ErrorCode::BrowserMissing))?;
            let res = rrx.await.map_err(|_| AppError::new(ErrorCode::BrowserMissing));
            if let Err(e) = res.and_then(|r| r) {
                let _ = self.bridge.proxy.send_event(AppEvent::CloseHidden { task_id });
                return Err(e);
            }

            tokio::time::sleep(Duration::from_millis(600)).await;
            let script = format!(
                r#"(async () => {{
                    try {{
                        const r = await fetch({target_json}, {{ credentials: 'include' }});
                        if (!r.ok) return JSON.stringify({{ status: r.status }});
                        const buf = await r.arrayBuffer();
                        const bytes = new Uint8Array(buf);
                        let bin = '';
                        const chunk = 8192;
                        for (let i = 0; i < bytes.length; i += chunk) {{
                            bin += String.fromCharCode.apply(null, bytes.subarray(i, i + chunk));
                        }}
                        return JSON.stringify({{ status: 200, b64: btoa(bin) }});
                    }} catch (e) {{
                        return JSON.stringify({{ status: 0, err: String(e) }});
                    }}
                }})()"#
            );
            let (etx, erx) = oneshot::channel();
            let _ = self.bridge.proxy.send_event(AppEvent::EvalHidden {
                task_id,
                script,
                reply_tx: etx,
            });
            let out = match erx.await.ok().flatten() {
                Some(rx) => tokio::time::timeout(Duration::from_secs(15), rx).await.ok().and_then(|r| r.ok()),
                None => None,
            };
            let _ = self.bridge.proxy.send_event(AppEvent::CloseHidden { task_id });

            if let Some(raw) = out {
                let v = decode_script_json(&raw);
                if v["status"].as_u64() == Some(200)
                    && let Some(b64) = v["b64"].as_str()
                    && let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64)
                {
                    return Ok(bytes);
                }
            }
            Err(AppError::new(ErrorCode::Http403)
                .with_message(format!("WebView2 không thể tải ảnh: {url}"))
                .with_http_status(403))
        }
    }

    fn load_window_icon() -> Option<Icon> {
        let bytes = include_bytes!("../../../app/static/img/app-icon.png");
        let img = image::load_from_memory(bytes).ok()?.into_rgba8();
        let (w, h) = img.dimensions();
        Icon::from_rgba(img.into_raw(), w, h).ok()
    }

    pub fn run_desktop_window<F>(
        data_dir: PathBuf,
        base_url: String,
        on_ready: F,
        on_close: Box<dyn FnOnce() + Send>,
    ) where
        F: FnOnce(WebViewBridge) + Send + 'static,
    {
        let event_loop = EventLoopBuilder::<AppEvent>::with_user_event().build();
        let proxy = event_loop.create_proxy();
        let bridge = WebViewBridge::new(proxy.clone());

        let mut wb = WindowBuilder::new()
            .with_title("MangaDL — Webtoon & Manga Downloader")
            .with_inner_size(PhysicalSize::new(1280u32, 840u32));
        if let Some(icon) = load_window_icon() {
            wb = wb.with_window_icon(Some(icon));
        }
        let window = wb.build(&event_loop).expect("creating main window");

        let profile_dir = data_dir.join("webview2_profile");
        let _ = std::fs::create_dir_all(&profile_dir);
        let mut web_ctx = WebContext::new(Some(profile_dir));

        let _main_webview = WebViewBuilder::new_with_web_context(&mut web_ctx)
            .with_url(&base_url)
            .with_devtools(cfg!(debug_assertions))
            .build(&window)
            .expect("creating main WebView2");

        on_ready(bridge);

        let mut verify_slot: Option<(u64, WebView)> = None;
        let mut hidden_slots: HashMap<u64, WebView> = HashMap::new();
        let mut on_close_opt = Some(on_close);

        event_loop.run(move |event, _, control_flow| {
            *control_flow = ControlFlow::Wait;
            match event {
                Event::WindowEvent {
                    event: WindowEvent::CloseRequested,
                    ..
                } => {
                    verify_slot = None;
                    hidden_slots.clear();
                    if let Some(cb) = on_close_opt.take() {
                        cb();
                    }
                    *control_flow = ControlFlow::Exit;
                }
                Event::UserEvent(app_ev) => match app_ev {
                    AppEvent::OpenVerify {
                        session_id,
                        url,
                        domain,
                        bounds,
                        cookies,
                        ready_tx,
                    } => {
                        verify_slot = None;
                        let rect = compute_rect(&window, bounds.as_ref());
                        let mut builder = WebViewBuilder::new_with_web_context(&mut web_ctx)
                            .with_url("about:blank")
                            .with_bounds(rect)
                            .with_user_agent(DEFAULT_USER_AGENT)
                            .with_focused(true);
                        // Khôi phục localStorage đã lưu (chạy trước JS của trang).
                        if let Some(js) = cookies.local_storage_script(&domain) {
                            builder = builder.with_initialization_script(js);
                        }
                        match builder.build_as_child(&window)
                        {
                            Ok(wv) => {
                                seed_webview_cookies(&wv, &url, &domain, &cookies, true);
                                let _ = wv.load_url(&url);
                                verify_slot = Some((session_id, wv));
                                let _ = ready_tx.send(Ok(()));
                            }
                            Err(e) => {
                                let _ = ready_tx.send(Err(
                                    AppError::new(ErrorCode::BrowserMissing)
                                        .with_message(format!("Không thể tạo WebView2 xác minh: {e}"))
                                        .with_http_status(503),
                                ));
                            }
                        }
                    }
                    AppEvent::ResizeVerify { bounds } => {
                        if let Some((_, ref wv)) = verify_slot {
                            let rect = compute_rect(&window, Some(&bounds));
                            let _ = wv.set_bounds(rect);
                        }
                    }
                    AppEvent::ProbeVerify {
                        session_id,
                        target_url,
                        reply_tx,
                    } => {
                        if let Some((sid, ref wv)) = verify_slot
                            && sid == session_id
                        {
                            let cookies = wv.cookies_for_url(&target_url).unwrap_or_default();
                            let (js_tx, js_rx) = oneshot::channel();
                            let sender = Mutex::new(Some(js_tx));
                            let probe_script = format!(
                                "JSON.stringify({{title:document.title||'',url:location.href||'',ua:navigator.userAgent||'',htmlLen:(document.documentElement?document.documentElement.innerHTML.length:0),text:(document.body?document.body.innerText.slice(0,2500):''),ls:{DUMP_LOCAL_STORAGE_JS}}})"
                            );
                            let _ = wv.evaluate_script_with_callback(
                                &probe_script,
                                move |res| {
                                    if let Some(tx) = sender.lock().unwrap().take() {
                                        let _ = tx.send(res);
                                    }
                                },
                            );
                            let _ = reply_tx.send(Some(VerifyProbeData { cookies, js_rx }));
                        } else {
                            let _ = reply_tx.send(None);
                        }
                    }
                    AppEvent::CollectVerifyCookies {
                        session_id,
                        target_url,
                        reply_tx,
                    } => {
                        let list = if let Some((sid, ref wv)) = verify_slot
                            && sid == session_id
                        {
                            wv.cookies_for_url(&target_url).unwrap_or_default()
                        } else {
                            Vec::new()
                        };
                        let _ = reply_tx.send(list);
                    }
                    AppEvent::CloseVerify { session_id } => {
                        if verify_slot.as_ref().is_some_and(|(sid, _)| *sid == session_id) {
                            verify_slot = None;
                        }
                    }
                    AppEvent::OpenHidden {
                        task_id,
                        url,
                        domain,
                        cookies,
                        ready_tx,
                    } => {
                        let rect = Rect {
                            position: Position::Physical(PhysicalPosition::new(0, 0)),
                            size: Size::Physical(PhysicalSize::new(1280, 840)),
                        };
                        let mut builder = WebViewBuilder::new_with_web_context(&mut web_ctx)
                            .with_url("about:blank")
                            .with_bounds(rect)
                            .with_visible(false)
                            .with_user_agent(DEFAULT_USER_AGENT);
                        if let Some(js) = cookies.local_storage_script(&domain) {
                            builder = builder.with_initialization_script(js);
                        }
                        match builder.build_as_child(&window)
                        {
                            Ok(wv) => {
                                seed_webview_cookies(&wv, &url, &domain, &cookies, false);
                                let _ = wv.load_url(&url);
                                hidden_slots.insert(task_id, wv);
                                let _ = ready_tx.send(Ok(()));
                            }
                            Err(e) => {
                                let _ = ready_tx.send(Err(
                                    AppError::new(ErrorCode::BrowserMissing)
                                        .with_message(format!("Không thể tạo WebView2 nền: {e}")),
                                ));
                            }
                        }
                    }
                    AppEvent::EvalHidden {
                        task_id,
                        script,
                        reply_tx,
                    } => {
                        if let Some(wv) = hidden_slots.get(&task_id) {
                            let (js_tx, js_rx) = oneshot::channel();
                            let sender = Mutex::new(Some(js_tx));
                            let _ = wv.evaluate_script_with_callback(&script, move |res| {
                                if let Some(tx) = sender.lock().unwrap().take() {
                                    let _ = tx.send(res);
                                }
                            });
                            let _ = reply_tx.send(Some(js_rx));
                        } else {
                            let _ = reply_tx.send(None);
                        }
                    }
                    AppEvent::CloseHidden { task_id } => {
                        hidden_slots.remove(&task_id);
                    }
                    AppEvent::QuitApp => {
                        verify_slot = None;
                        hidden_slots.clear();
                        if let Some(cb) = on_close_opt.take() {
                            cb();
                        }
                        *control_flow = ControlFlow::Exit;
                    }
                },
                _ => {}
            }
        });
    }
}

#[cfg(not(target_os = "windows"))]
mod imp {
    use super::VerifyBounds;
    use mangadl_browser::VerifyOutcome;
    use mangadl_cookies::CookieStore;
    use mangadl_core::errors::{AppError, ErrorCode};

    #[derive(Clone)]
    pub struct WebViewBridge;

    impl WebViewBridge {
        pub fn request_quit(&self) {}

        pub fn resize_verify(&self, _bounds: VerifyBounds) -> bool {
            false
        }
        pub fn cancel_verification(&self) -> bool {
            false
        }
        pub fn finish_verification(&self) -> bool {
            false
        }
        pub async fn verify_cloudflare(
            &self,
            _url: &str,
            _bounds: Option<VerifyBounds>,
            _cookies: &CookieStore,
            _timeout_sec: u64,
        ) -> Result<VerifyOutcome, AppError> {
            Err(AppError::new(ErrorCode::BrowserMissing))
        }
    }
}

pub use imp::WebViewBridge;
#[cfg(target_os = "windows")]
pub use imp::{WebView2Backend, run_desktop_window};
