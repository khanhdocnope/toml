use axum::{
    Json, Router,
    body::Body,
    extract::{DefaultBodyLimit, Multipart, Path, Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
};
use mangadl_browser::{CdpPool, is_chromium_installed};
use mangadl_cookies::CookieStore;
use mangadl_core::config::default_settings;
use mangadl_core::errors::AppError;
use mangadl_core::{APP_VERSION, AppPaths, resolve_safe_under, validate_target_url};
use mangadl_db::Database;
use mangadl_downloader::DownloaderService;
use mangadl_extractors::BrowserBackend;
use mangadl_library::{LibraryError, LibraryService, save_cover_from_source};
use rust_embed::RustEmbed;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::path::{Path as StdPath, PathBuf};
use std::sync::Arc;
use tokio_util::io::ReaderStream;

use crate::webview_host::WebViewBridge;

#[derive(RustEmbed)]
#[folder = "../../app/static"]
struct StaticAssets;

#[derive(Clone)]
pub struct Wave1State {
    pub paths: AppPaths,
    pub db: Database,
    pub cookies: CookieStore,
    pub browser_pool: CdpPool,
    pub downloader: DownloaderService,
    pub webview_bridge: Option<Arc<WebViewBridge>>,
    pub browser_backend: Option<Arc<dyn BrowserBackend>>,
}

#[derive(Debug, Deserialize)]
pub struct SaveCookiesRequest {
    pub domain: String,
    /// Cookies (JSON / Netscape). Có thể bỏ trống nếu chỉ lưu localStorage.
    #[serde(default)]
    pub content: Value,
    /// localStorage (JSON `{key: value}` hoặc mảng `[{name, value}]`), dạng chuỗi hoặc object.
    #[serde(default)]
    pub local_storage: Option<Value>,
}

#[derive(Debug, Deserialize)]
pub struct DeleteMangaQuery {
    #[serde(default = "default_true")]
    pub delete_history: bool,
}

#[derive(Debug, Deserialize)]
pub struct LibraryMetadataUpdateRequest {
    pub title: Option<String>,
    pub cover_url: Option<String>,
}

fn default_true() -> bool {
    true
}

pub fn json_detail(status: StatusCode, detail: impl Into<String>) -> Response {
    (status, Json(json!({ "detail": detail.into() }))).into_response()
}

pub fn app_error_response(err: AppError) -> Response {
    let status = StatusCode::from_u16(err.http_status).unwrap_or(StatusCode::BAD_REQUEST);
    (status, Json(err.to_json())).into_response()
}

/// Detect whether Chromium / Chrome / Edge or Playwright Chromium exists on disk.
pub fn detect_chromium_installed() -> bool {
    let candidates = [
        r"C:\Program Files\Google\Chrome\Application\chrome.exe",
        r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
        r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
        r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
    ];
    if candidates.iter().any(|p| StdPath::new(p).is_file()) {
        return true;
    }

    if let Some(local_app) = std::env::var_os("LOCALAPPDATA") {
        let local = PathBuf::from(local_app);
        if local.join(r"Google\Chrome\Application\chrome.exe").is_file()
            || local.join(r"Chromium\Application\chrome.exe").is_file()
        {
            return true;
        }
        let pw_root = local.join("ms-playwright");
        if pw_root.is_dir()
            && let Ok(entries) = std::fs::read_dir(pw_root)
        {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                if (name.starts_with("chromium") || name.starts_with("chromium_headless_shell"))
                    && entry.path().is_dir()
                {
                    return true;
                }
            }
        }
    }

    if let Some(env_pw) = std::env::var_os("PLAYWRIGHT_BROWSERS_PATH")
        && env_pw != "0"
    {
        let p = PathBuf::from(env_pw);
        if p.is_dir() {
            return true;
        }
    }

    false
}

pub async fn active_download_dir(state: &Wave1State) -> PathBuf {
    if let Ok(settings) = state.db.get_all_settings().await
        && let Some(Value::String(custom)) = settings.get("download_dir")
        && !custom.trim().is_empty()
    {
        return PathBuf::from(custom);
    }
    state.paths.download_dir.clone()
}

pub fn router() -> Router<Wave1State> {
    Router::new()
        .route("/", get(serve_index))
        .route("/static/{*path}", get(serve_static))
        .route("/api/health", get(get_health))
        .route("/api/settings", get(get_settings).put(put_settings))
        .route("/api/cookies", get(get_cookies).post(post_cookies))
        .route("/api/cookies/{domain}", delete(delete_cookies))
        .route("/api/library", get(get_library))
        .route(
            "/api/library/{manga_id}",
            delete(delete_library_manga).patch(patch_library_manga),
        )
        .route(
            "/api/library/{manga_id}/cover",
            post(upload_library_manga_cover).layer(DefaultBodyLimit::max(16 * 1024 * 1024)),
        )
        .route("/api/read/{manga_id}/{*rest}", get(read_chapter_or_page))
        .route("/api/downloads/{*file_path}", get(serve_download_file))
}

const APP_CSP: &str = "default-src 'self'; img-src 'self' data: blob: https: http:; style-src 'self' 'unsafe-inline'; script-src 'self'; font-src 'self' data:; connect-src 'self' http://127.0.0.1:* http://localhost:*";

async fn serve_index(State(state): State<Wave1State>) -> Response {
    let bytes = super::ui_ota::read_override_asset(&state.paths.data_dir, "index.html")
        .or_else(|| StaticAssets::get("index.html").map(|a| a.data.into_owned()));
    match bytes {
        Some(data) => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "text/html; charset=utf-8"),
                (header::ACCEPT_RANGES, "bytes"),
                (header::CACHE_CONTROL, "no-cache"),
                (header::CONTENT_SECURITY_POLICY, APP_CSP),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                (header::REFERRER_POLICY, "no-referrer"),
                (header::X_FRAME_OPTIONS, "SAMEORIGIN"),
            ],
            data,
        )
            .into_response(),
        None => Json(json!({
            "status": "ok",
            "message": "Webtoon Downloader API is active."
        }))
        .into_response(),
    }
}

async fn serve_static(State(state): State<Wave1State>, Path(path): Path<String>) -> Response {
    let clean = path.trim_start_matches('/');
    if clean.is_empty() || clean.contains("..") || clean.contains('\\') {
        return json_detail(StatusCode::FORBIDDEN, "Access denied");
    }
    let asset_bytes = super::ui_ota::read_override_asset(&state.paths.data_dir, clean)
        .or_else(|| StaticAssets::get(clean).map(|a| a.data.into_owned()));
    match asset_bytes {
        Some(data) => {
            let mime = mime_guess::from_path(clean)
                .first_or_octet_stream()
                .essence_str()
                .to_string();
            if mime.starts_with("text/html") {
                (
                    StatusCode::OK,
                    [
                        (header::CONTENT_TYPE, mime.as_str()),
                        (header::ACCEPT_RANGES, "bytes"),
                        (header::CACHE_CONTROL, "no-cache"),
                        (header::CONTENT_SECURITY_POLICY, APP_CSP),
                        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                        (header::REFERRER_POLICY, "no-referrer"),
                        (header::X_FRAME_OPTIONS, "SAMEORIGIN"),
                    ],
                    data,
                )
                    .into_response()
            } else if mime.contains("javascript") || mime.starts_with("text/css") {
                (
                    StatusCode::OK,
                    [
                        (header::CONTENT_TYPE, mime.as_str()),
                        (header::ACCEPT_RANGES, "bytes"),
                        (header::CACHE_CONTROL, "no-cache"),
                    ],
                    data,
                )
                    .into_response()
            } else {
                (
                    StatusCode::OK,
                    [
                        (header::CONTENT_TYPE, mime.as_str()),
                        (header::ACCEPT_RANGES, "bytes"),
                    ],
                    data,
                )
                    .into_response()
            }
        }
        None => json_detail(StatusCode::NOT_FOUND, "Not found"),
    }
}

async fn get_health(State(state): State<Wave1State>) -> Json<Value> {
    let embedded = state.webview_bridge.is_some();
    let installed = if embedded {
        true
    } else {
        tokio::task::spawn_blocking(is_chromium_installed)
            .await
            .unwrap_or_else(|_| detect_chromium_installed())
    };
    Json(json!({
        "ok": true,
        "version": APP_VERSION,
        "playwright_installed": installed,
        "embedded_webview": embedded,
    }))
}

async fn get_settings(State(state): State<Wave1State>) -> Response {
    match state.db.get_all_settings().await {
        Ok(map) => (StatusCode::OK, Json(Value::Object(map))).into_response(),
        Err(e) => json_detail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

fn clamp_i64_setting(val: &Value, min: i64, max: i64) -> Option<i64> {
    let n = val
        .as_i64()
        .or_else(|| val.as_f64().map(|f| f as i64))
        .or_else(|| val.as_str().and_then(|s| s.trim().parse::<i64>().ok()))?;
    Some(n.clamp(min, max))
}

async fn put_settings(
    State(state): State<Wave1State>,
    Json(patch): Json<Map<String, Value>>,
) -> Response {
    let defaults = default_settings(&state.paths.download_dir);
    let mut clean_patch = Map::new();
    for (k, v) in patch {
        if defaults.contains_key(&k) {
            clean_patch.insert(k, v);
        }
    }

    for (key, min, max) in [
        ("max_parallel_chapters", 1, 6),
        ("max_parallel_images", 1, 12),
        ("max_connections_per_domain", 1, 16),
        ("playwright_max_pages", 1, 6),
        ("max_retries", 0, 10),
    ] {
        if let Some(v) = clean_patch.get(key)
            && let Some(clamped) = clamp_i64_setting(v, min, max)
        {
            clean_patch.insert(key.to_string(), json!(clamped));
        }
    }

    if let Some(v) = clean_patch.get("playwright_max_pages").and_then(|v| v.as_u64()) {
        state.browser_pool.set_max_pages(v as usize);
    }

    match state.db.save_settings(clean_patch).await {
        Ok(updated) => {
            state.downloader.event_bus.emit(
                "settings.updated",
                json!({ "settings": updated }),
            );
            (StatusCode::OK, Json(Value::Object(updated))).into_response()
        }
        Err(e) => json_detail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

async fn get_cookies(State(state): State<Wave1State>) -> Response {
    let store = state.cookies.clone();
    match tokio::task::spawn_blocking(move || store.list_cookies()).await {
        Ok(Ok(items)) => (StatusCode::OK, Json(items)).into_response(),
        Ok(Err(e)) => json_detail(StatusCode::BAD_REQUEST, e.to_string()),
        Err(e) => json_detail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

async fn post_cookies(
    State(state): State<Wave1State>,
    Json(req): Json<SaveCookiesRequest>,
) -> Response {
    let store = state.cookies.clone();
    let domain = req.domain;
    let content_str = match req.content {
        Value::Null => String::new(),
        Value::String(s) => s,
        other => other.to_string(),
    };
    let ls_str = match req.local_storage {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s),
        Some(other) => Some(other.to_string()),
    };
    match tokio::task::spawn_blocking(move || {
        store.save_bundle(&domain, &content_str, ls_str.as_deref())
    })
    .await
    {
        Ok(Ok(summary)) => {
            state.browser_pool.invalidate_context(&summary.domain).await;
            (StatusCode::OK, Json(summary)).into_response()
        }
        Ok(Err(e)) => json_detail(StatusCode::BAD_REQUEST, e.to_string()),
        Err(e) => json_detail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

async fn delete_cookies(
    State(state): State<Wave1State>,
    Path(domain): Path<String>,
) -> Response {
    let store = state.cookies.clone();
    let dom = domain.clone();
    match tokio::task::spawn_blocking(move || store.delete_cookies(&dom)).await {
        Ok(Ok(true)) => {
            state.browser_pool.invalidate_context(&domain).await;
            (StatusCode::OK, Json(json!({ "ok": true, "domain": domain }))).into_response()
        }
        Ok(Ok(false)) => json_detail(StatusCode::NOT_FOUND, "Cookies not found"),
        Ok(Err(e)) => json_detail(StatusCode::BAD_REQUEST, e.to_string()),
        Err(e) => json_detail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

async fn get_library(State(state): State<Wave1State>) -> Response {
    let dl_dir = active_download_dir(&state).await;
    match tokio::task::spawn_blocking(move || LibraryService::new(dl_dir).scan_library()).await {
        Ok(items) => (StatusCode::OK, Json(items)).into_response(),
        Err(e) => json_detail(StatusCode::INTERNAL_SERVER_ERROR, format!("Failed to scan library: {e}")),
    }
}

async fn patch_library_manga(
    State(state): State<Wave1State>,
    Path(manga_id): Path<String>,
    Json(req): Json<LibraryMetadataUpdateRequest>,
) -> Response {
    let dl_dir = active_download_dir(&state).await;
    let svc = LibraryService::new(dl_dir);

    let mid_find = manga_id.clone();
    let svc_find = svc.clone();
    let manga_dir = match tokio::task::spawn_blocking(move || svc_find.find_manga_dir(&mid_find)).await {
        Ok(Ok(dir)) => dir,
        Ok(Err(LibraryError::NotFound(msg))) => return json_detail(StatusCode::NOT_FOUND, msg),
        Ok(Err(e)) => return json_detail(StatusCode::INTERNAL_SERVER_ERROR, format!("Failed to update manga metadata: {e}")),
        Err(e) => return json_detail(StatusCode::INTERNAL_SERVER_ERROR, format!("Failed to update manga metadata: {e}")),
    };

    let cover_source = req.cover_url.as_deref().map(str::trim).map(str::to_string);
    if let Some(ref cs) = cover_source
        && (cs.starts_with("http://") || cs.starts_with("https://"))
    {
        let allow_private = state
            .db
            .get_all_settings()
            .await
            .ok()
            .and_then(|s| s.get("allow_private_hosts").and_then(|v| v.as_bool()))
            .unwrap_or(false);
        if let Err(e) = validate_target_url(cs, allow_private) {
            return app_error_response(e);
        }
    }

    let mid_upd = manga_id.clone();
    let title_upd = req.title.clone();
    let cs_upd = cover_source.clone();
    let svc_upd = svc.clone();
    let entry = match tokio::task::spawn_blocking(move || {
        svc_upd.update_manga_metadata(&mid_upd, title_upd.as_deref(), cs_upd.as_deref())
    })
    .await
    {
        Ok(Ok(e)) => e,
        Ok(Err(LibraryError::NotFound(msg))) => return json_detail(StatusCode::NOT_FOUND, msg),
        Ok(Err(e)) => return json_detail(StatusCode::INTERNAL_SERVER_ERROR, format!("Failed to update manga metadata: {e}")),
        Err(e) => return json_detail(StatusCode::INTERNAL_SERVER_ERROR, format!("Failed to update manga metadata: {e}")),
    };

    if let Some(ref cs) = cover_source
        && !cs.is_empty()
    {
        let saved = save_cover_from_source(&manga_dir, cs, &entry.url, true).await;
        if saved.is_none() {
            return json_detail(
                StatusCode::BAD_REQUEST,
                "Không thể tải hoặc giải mã ảnh bìa từ nguồn đã cung cấp.",
            );
        }
        let mdir_scan = manga_dir.clone();
        if let Ok(Some(rescanned)) =
            tokio::task::spawn_blocking(move || svc.scan_manga_dir(&mdir_scan, true)).await
        {
            return (StatusCode::OK, Json(rescanned)).into_response();
        }
    }

    (StatusCode::OK, Json(entry)).into_response()
}

async fn upload_library_manga_cover(
    State(state): State<Wave1State>,
    Path(manga_id): Path<String>,
    mut multipart: Multipart,
) -> Response {
    let dl_dir = active_download_dir(&state).await;

    let mut file_bytes: Option<Vec<u8>> = None;
    let mut filename = String::new();
    let mut content_type = String::new();

    while let Ok(Some(field)) = multipart.next_field().await {
        if field.name() == Some("file") {
            filename = field.file_name().unwrap_or("").to_string();
            content_type = field.content_type().unwrap_or("").to_string();
            match field.bytes().await {
                Ok(b) => {
                    file_bytes = Some(b.to_vec());
                    break;
                }
                Err(e) => {
                    return json_detail(
                        StatusCode::BAD_REQUEST,
                        format!("Failed to read uploaded file: {e}"),
                    );
                }
            }
        }
    }

    let Some(data) = file_bytes else {
        return json_detail(StatusCode::BAD_REQUEST, "Tệp ảnh bìa rỗng.");
    };
    if data.is_empty() {
        return json_detail(StatusCode::BAD_REQUEST, "Tệp ảnh bìa rỗng.");
    }
    if data.len() > 15 * 1024 * 1024 {
        return json_detail(StatusCode::BAD_REQUEST, "Ảnh bìa vượt quá giới hạn 15MB.");
    }

    match tokio::task::spawn_blocking(move || {
        LibraryService::new(dl_dir).save_uploaded_cover(&manga_id, &data, &filename, &content_type)
    })
    .await
    {
        Ok(Ok(entry)) => (StatusCode::OK, Json(entry)).into_response(),
        Ok(Err(LibraryError::NotFound(msg))) => json_detail(StatusCode::NOT_FOUND, msg),
        Ok(Err(LibraryError::InvalidCover(msg))) => json_detail(StatusCode::BAD_REQUEST, msg),
        Ok(Err(e)) => json_detail(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Failed to upload cover: {e}"),
        ),
        Err(e) => json_detail(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Failed to upload cover: {e}"),
        ),
    }
}

async fn delete_library_manga(
    State(state): State<Wave1State>,
    Path(manga_id): Path<String>,
    Query(q): Query<DeleteMangaQuery>,
) -> Response {
    let dl_dir = active_download_dir(&state).await;
    let mid = manga_id.clone();
    let deleted_dir = match tokio::task::spawn_blocking(move || LibraryService::new(dl_dir).delete_manga(&mid)).await {
        Ok(Ok(dir)) => dir,
        Ok(Err(LibraryError::NotFound(msg))) => return json_detail(StatusCode::NOT_FOUND, msg),
        Ok(Err(e)) => return json_detail(StatusCode::INTERNAL_SERVER_ERROR, format!("Failed to delete manga: {e}")),
        Err(e) => return json_detail(StatusCode::INTERNAL_SERVER_ERROR, format!("Failed to delete manga: {e}")),
    };

    let mut removed_jobs = 0usize;
    if q.delete_history
        && let Ok(all_jobs) = state.db.list_jobs(None, 1000, 0).await
    {
        let target_name = deleted_dir
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let mid_lower = manga_id.to_ascii_lowercase();
        for job in all_jobs {
            let slug = job.series_slug.as_deref().unwrap_or("").to_ascii_lowercase();
            let out_name = job
                .output_dir
                .as_deref()
                .and_then(|p| StdPath::new(p).file_name().and_then(|s| s.to_str()))
                .unwrap_or("")
                .to_ascii_lowercase();
            if slug == target_name || out_name == target_name || slug == mid_lower {
                if state.downloader.delete_job(job.id, false).await {
                    removed_jobs += 1;
                }
            }
        }
    }

    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "manga_id": manga_id,
            "removed_jobs": removed_jobs,
        })),
    )
        .into_response()
}

async fn read_chapter_or_page(
    State(state): State<Wave1State>,
    Path((manga_id, rest)): Path<(String, String)>,
) -> Response {
    let dl_dir = active_download_dir(&state).await;
    let rest_trimmed = rest.trim_start_matches('/');

    // Match `/api/read/{manga_id}/{chapter_id}/page/{page_idx}`
    if let Some((chap_part, idx_part)) = rest_trimmed.rsplit_once("/page/")
        && let Ok(page_idx) = idx_part.parse::<isize>()
    {
        let chap = chap_part.to_string();
        let mid = manga_id.clone();
        return match tokio::task::spawn_blocking(move || {
            LibraryService::new(dl_dir).get_archive_page_data(&mid, &chap, page_idx)
        })
        .await
        {
            Ok(Ok((bytes, mime))) => (
                StatusCode::OK,
                [(header::CONTENT_TYPE, mime)],
                bytes,
            )
                .into_response(),
            Ok(Err(LibraryError::NotFound(msg))) => json_detail(StatusCode::NOT_FOUND, msg),
            Ok(Err(LibraryError::BadIndex(msg))) => json_detail(StatusCode::BAD_REQUEST, msg),
            Ok(Err(e)) => json_detail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
            Err(e) => json_detail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        };
    }

    let chap = rest_trimmed.to_string();
    let mid = manga_id;
    match tokio::task::spawn_blocking(move || {
        LibraryService::new(dl_dir).get_chapter_pages(&mid, &chap)
    })
    .await
    {
        Ok(Ok(pages)) => (StatusCode::OK, Json(pages)).into_response(),
        Ok(Err(LibraryError::NotFound(msg))) => json_detail(StatusCode::NOT_FOUND, msg),
        Ok(Err(LibraryError::BadIndex(msg))) => json_detail(StatusCode::BAD_REQUEST, msg),
        Ok(Err(e)) => json_detail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        Err(e) => json_detail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

async fn serve_download_file(
    State(state): State<Wave1State>,
    Path(file_path): Path<String>,
) -> Response {
    let dl_dir = active_download_dir(&state).await;
    let target = match resolve_safe_under(&dl_dir, &file_path) {
        Ok(p) => p,
        Err(e) => return app_error_response(e).into_response_status_detail("Access denied"),
    };

    if !target.is_file() {
        return json_detail(StatusCode::NOT_FOUND, "File not found");
    }

    let file = match tokio::fs::File::open(&target).await {
        Ok(f) => f,
        Err(_) => return json_detail(StatusCode::NOT_FOUND, "File not found"),
    };
    let mime = mime_guess::from_path(&target)
        .first_or_octet_stream()
        .essence_str()
        .to_string();
    let stream = ReaderStream::new(file);
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime)
        .body(Body::from_stream(stream))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

trait DetailCompat {
    fn into_response_status_detail(self, detail: &str) -> Response;
}

impl DetailCompat for Response {
    fn into_response_status_detail(self, detail: &str) -> Response {
        if self.status() == StatusCode::FORBIDDEN {
            return json_detail(StatusCode::FORBIDDEN, detail);
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;
    use image::{DynamicImage, ImageFormat, Rgb, RgbImage};
    use std::io::Cursor;
    use tokio::net::TcpListener;

    fn png_bytes() -> Vec<u8> {
        let mut buf = Vec::new();
        DynamicImage::ImageRgb8(RgbImage::from_pixel(120, 160, Rgb([30, 140, 210])))
            .write_to(&mut Cursor::new(&mut buf), ImageFormat::Png)
            .unwrap();
        buf
    }

    fn jpeg_bytes() -> Vec<u8> {
        let mut buf = Vec::new();
        DynamicImage::ImageRgb8(RgbImage::from_pixel(120, 160, Rgb([210, 80, 30])))
            .write_to(&mut Cursor::new(&mut buf), ImageFormat::Jpeg)
            .unwrap();
        buf
    }

    fn multipart_file_body(
        boundary: &str,
        filename: &str,
        content_type: &str,
        bytes: &[u8],
    ) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\nContent-Type: {content_type}\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(bytes);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        body
    }

    async fn spawn_test_server() -> (String, tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        let data_dir = base.join("data");
        let dl_dir = base.join("downloads");
        let paths = AppPaths {
            base_dir: base.to_path_buf(),
            download_dir: dl_dir.clone(),
            cookies_dir: data_dir.join("cookies"),
            thumbs_dir: data_dir.join("thumbs"),
            logs_dir: data_dir.join("logs"),
            db_path: data_dir.join("test.db"),
            data_dir,
        };
        paths.ensure_dirs().unwrap();
        let db = Database::open(&paths.db_path, &paths.download_dir).unwrap();
        let cookies = CookieStore::new(&paths.cookies_dir);
        let pool = CdpPool::new(paths.clone(), cookies.clone(), 1);
        let downloader = DownloaderService::new(paths.clone(), db.clone(), cookies.clone(), pool.clone());
        let state = Wave1State {
            paths,
            db,
            cookies,
            browser_pool: pool,
            downloader,
            webview_bridge: None,
            browser_backend: None,
        };

        let app = router().with_state(state);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (format!("http://{addr}"), tmp, dl_dir)
    }

    #[tokio::test]
    async fn api_library_cover_fallback() {
        let (base_url, _tmp, dl_dir) = spawn_test_server().await;

        let m1 = dl_dir.join("series-with-cover");
        std::fs::create_dir_all(m1.join("chapter-001")).unwrap();
        std::fs::write(m1.join("cover.jpg"), png_bytes()).unwrap();
        std::fs::write(m1.join("chapter-001").join("001.png"), png_bytes()).unwrap();

        let m2 = dl_dir.join("series-no-cover");
        std::fs::create_dir_all(m2.join("chapter-001")).unwrap();
        std::fs::write(m2.join("chapter-001").join("001.png"), png_bytes()).unwrap();

        let client = reqwest::Client::new();
        let res = client.get(format!("{base_url}/api/library")).send().await.unwrap();
        assert_eq!(res.status().as_u16(), 200);
        let list: Vec<Value> = res.json().await.unwrap();
        let by_id: std::collections::HashMap<String, Value> = list
            .into_iter()
            .map(|v| (v["id"].as_str().unwrap().to_string(), v))
            .collect();

        assert_eq!(
            by_id["series-with-cover"]["cover_url"],
            "/api/downloads/series-with-cover/cover.jpg"
        );
        assert_eq!(
            by_id["series-no-cover"]["cover_url"],
            "/api/downloads/series-no-cover/chapter-001/001.png"
        );
    }

    #[tokio::test]
    async fn api_cookies_save_local_storage_only_and_list_delete() {
        let (base_url, _tmp, _dl_dir) = spawn_test_server().await;
        let client = reqwest::Client::new();

        // Chỉ localStorage (không cookies): dán JSON dạng {...localStorage}.
        let res = client
            .post(format!("{base_url}/api/cookies"))
            .json(&json!({"domain": "https://www.ls.test/x", "local_storage": "{\"token\":\"SECRET_JWT\",\"n\":1}"}))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 200);
        let saved: Value = res.json().await.unwrap();
        assert_eq!(saved["count"], 0);
        assert_eq!(saved["local_storage_count"], 2);

        // Liệt kê: có domain, có số mục, không lộ giá trị.
        let res = client.get(format!("{base_url}/api/cookies")).send().await.unwrap();
        let body = res.text().await.unwrap();
        assert!(!body.contains("SECRET_JWT"));
        let list: Vec<Value> = serde_json::from_str(&body).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0]["domain"], "ls.test");
        assert_eq!(list[0]["local_storage_count"], 2);

        // Cả hai rỗng -> 400.
        let res = client
            .post(format!("{base_url}/api/cookies"))
            .json(&json!({"domain": "empty.test", "content": ""}))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 400);

        // Xoá domain xoá luôn localStorage.
        let res = client.delete(format!("{base_url}/api/cookies/ls.test")).send().await.unwrap();
        assert_eq!(res.status().as_u16(), 200);
        let res = client.get(format!("{base_url}/api/cookies")).send().await.unwrap();
        let list: Vec<Value> = res.json().await.unwrap();
        assert!(list.is_empty());
    }

    #[tokio::test]
    async fn api_library_update_title_and_upload_cover() {
        let (base_url, _tmp, dl_dir) = spawn_test_server().await;
        let manga_dir = dl_dir.join("sample-manga");
        std::fs::create_dir_all(manga_dir.join("chapter-001")).unwrap();
        std::fs::write(
            manga_dir.join("metadata.json"),
            r#"{"id":"sample-manga","title":"Truyện Cũ"}"#,
        )
        .unwrap();
        std::fs::write(manga_dir.join("chapter-001").join("001.png"), png_bytes()).unwrap();

        let client = reqwest::Client::new();

        // 1. Update title + data URI cover via PATCH /api/library/{manga_id}
        let b64_png = base64::engine::general_purpose::STANDARD.encode(png_bytes());
        let r_patch = client
            .patch(format!("{base_url}/api/library/sample-manga"))
            .json(&json!({
                "title": "Tên Mới Đã Sửa",
                "cover_url": format!("data:image/png;base64,{b64_png}"),
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(r_patch.status().as_u16(), 200);
        let patched: Value = r_patch.json().await.unwrap();
        assert_eq!(patched["title"], "Tên Mới Đã Sửa");
        assert_eq!(patched["cover_url"], "/api/downloads/sample-manga/cover.png");
        assert!(manga_dir.join("cover.png").is_file());

        // 2. Upload new jpg cover via POST /api/library/{manga_id}/cover (removes old cover.png)
        let boundary = "----mangadltestboundary";
        let body = multipart_file_body(boundary, "new-cover.jpg", "image/jpeg", &jpeg_bytes());
        let r_up = client
            .post(format!("{base_url}/api/library/sample-manga/cover"))
            .header(
                reqwest::header::CONTENT_TYPE,
                format!("multipart/form-data; boundary={boundary}"),
            )
            .body(body)
            .send()
            .await
            .unwrap();
        assert_eq!(r_up.status().as_u16(), 200);
        let uploaded: Value = r_up.json().await.unwrap();
        assert_eq!(uploaded["cover_url"], "/api/downloads/sample-manga/cover.jpg");
        assert!(manga_dir.join("cover.jpg").is_file());
        assert!(!manga_dir.join("cover.png").exists());

        // 3. Empty upload -> 400
        let empty_body = multipart_file_body(boundary, "empty.jpg", "image/jpeg", &[]);
        let r_empty = client
            .post(format!("{base_url}/api/library/sample-manga/cover"))
            .header(
                reqwest::header::CONTENT_TYPE,
                format!("multipart/form-data; boundary={boundary}"),
            )
            .body(empty_body)
            .send()
            .await
            .unwrap();
        assert_eq!(r_empty.status().as_u16(), 400);

        // 4. >15MB upload -> 400 (not 413)
        let huge = vec![0u8; 15 * 1024 * 1024 + 1];
        let huge_body = multipart_file_body(boundary, "huge.jpg", "image/jpeg", &huge);
        let r_huge = client
            .post(format!("{base_url}/api/library/sample-manga/cover"))
            .header(
                reqwest::header::CONTENT_TYPE,
                format!("multipart/form-data; boundary={boundary}"),
            )
            .body(huge_body)
            .send()
            .await
            .unwrap();
        assert_eq!(r_huge.status().as_u16(), 400);

        // 5. SSRF on http cover_url -> 400 PRIVATE_HOST_BLOCKED
        let r_ssrf = client
            .patch(format!("{base_url}/api/library/sample-manga"))
            .json(&json!({ "cover_url": "http://127.0.0.1/cover.jpg" }))
            .send()
            .await
            .unwrap();
        assert_eq!(r_ssrf.status().as_u16(), 400);
        let ssrf_json: Value = r_ssrf.json().await.unwrap();
        assert_eq!(ssrf_json["error"]["code"], "PRIVATE_HOST_BLOCKED");

        // 6. Missing manga -> 404 {"detail": "..."}
        let r_missing = client
            .patch(format!("{base_url}/api/library/nonexistent-manga"))
            .json(&json!({ "title": "X" }))
            .send()
            .await
            .unwrap();
        assert_eq!(r_missing.status().as_u16(), 404);
        let missing_json: Value = r_missing.json().await.unwrap();
        assert!(missing_json["detail"].as_str().is_some());
    }
}
