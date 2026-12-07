use axum::{
    Json, Router,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use mangadl_core::APP_VERSION;
use mangadl_core::security::validate_target_url;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::io::{Cursor, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::wave1::{Wave1State, json_detail};

const DEFAULT_UI_MANIFEST_URL: &str = "https://github.com/khanhdocnope/toml/releases/download/ui-latest/ui-manifest.json";
const MAX_UI_BUNDLE_BYTES: usize = 25 * 1024 * 1024;
const MAX_UI_EXTRACTED_BYTES: u64 = 80 * 1024 * 1024;
const UI_DIR_NAME: &str = "ui";
const UI_STAGING_NAME: &str = "ui_staging";
const UI_OLD_NAME: &str = "ui_old";
const UI_VERSION_FILE: &str = "ui-version.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiManifest {
    pub version: String,
    #[serde(default)]
    pub min_app_version: Option<String>,
    pub bundle_url: String,
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct InstalledUiMeta {
    version: String,
    #[serde(default)]
    sha256: Option<String>,
    installed_at: u64,
    #[serde(default)]
    manifest_url: Option<String>,
}

#[derive(Debug, Clone, Default)]
struct OtaRuntimeState {
    syncing: bool,
    last_checked_at: Option<u64>,
    latest_version: Option<String>,
    last_error: Option<String>,
    pending_reload: bool,
}

#[derive(Debug, Deserialize, Default)]
pub struct SyncRequest {
    pub manifest_url: Option<String>,
}

fn runtime_state() -> &'static Mutex<OtaRuntimeState> {
    static STATE: OnceLock<Mutex<OtaRuntimeState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(OtaRuntimeState::default()))
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn ui_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(UI_DIR_NAME)
}

fn ui_meta_path(data_dir: &Path) -> PathBuf {
    data_dir.join(UI_VERSION_FILE)
}

fn read_installed_meta(data_dir: &Path) -> Option<InstalledUiMeta> {
    let raw = std::fs::read_to_string(ui_meta_path(data_dir)).ok()?;
    serde_json::from_str(&raw).ok()
}

/// Returns the active override directory if MANGADL_STATIC_DIR or <data_dir>/ui is valid.
pub fn active_override_dir(data_dir: &Path) -> Option<(&'static str, PathBuf)> {
    if let Some(env_dir) = std::env::var_os("MANGADL_STATIC_DIR") {
        let p = PathBuf::from(env_dir);
        if p.join("index.html").is_file() {
            return Some(("dev_dir", p));
        }
    }
    let ota = ui_dir(data_dir);
    if ota.join("index.html").is_file() {
        return Some(("ota", ota));
    }
    None
}

/// Safely reads an overridden static asset from disk (preventing path traversal).
pub fn read_override_asset(data_dir: &Path, clean_rel_path: &str) -> Option<Vec<u8>> {
    let (_, base) = active_override_dir(data_dir)?;
    let rel = Path::new(clean_rel_path);
    if rel.is_absolute() {
        return None;
    }
    for comp in rel.components() {
        match comp {
            Component::Normal(_) => {}
            _ => return None,
        }
    }
    let full = base.join(rel);
    if !full.is_file() {
        return None;
    }
    std::fs::read(full).ok()
}

fn parse_semver_tuple(s: &str) -> (u64, u64, u64) {
    let trimmed = s.trim().trim_start_matches('v');
    let mut parts = trimmed.split('.');
    let major = parts
        .next()
        .and_then(|p| p.split('-').next())
        .and_then(|p| p.parse::<u64>().ok())
        .unwrap_or(0);
    let minor = parts
        .next()
        .and_then(|p| p.split('-').next())
        .and_then(|p| p.parse::<u64>().ok())
        .unwrap_or(0);
    let patch = parts
        .next()
        .and_then(|p| p.split('-').next())
        .and_then(|p| p.parse::<u64>().ok())
        .unwrap_or(0);
    (major, minor, patch)
}

fn app_meets_min_version(app_ver: &str, min_ver: &str) -> bool {
    parse_semver_tuple(app_ver) >= parse_semver_tuple(min_ver)
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn extract_zip_safely(zip_bytes: &[u8], staging_dir: &Path) -> Result<usize, String> {
    if staging_dir.exists() {
        let _ = std::fs::remove_dir_all(staging_dir);
    }
    std::fs::create_dir_all(staging_dir).map_err(|e| format!("Không tạo được thư mục tạm: {e}"))?;

    let cursor = Cursor::new(zip_bytes);
    let mut archive =
        zip::ZipArchive::new(cursor).map_err(|e| format!("File ui-bundle.zip không hợp lệ: {e}"))?;

    // Collect valid normalized file paths first so we can detect a single wrapper root (e.g. "static/" or "app/static/")
    let mut raw_paths: Vec<(usize, String)> = Vec::new();
    for i in 0..archive.len() {
        let file = archive
            .by_index(i)
            .map_err(|e| format!("Lỗi đọc mục #{i} trong zip: {e}"))?;
        if file.is_dir() {
            continue;
        }
        let name = file.name().replace('\\', "/");
        let name = name.trim_start_matches('/');
        if name.is_empty()
            || name.starts_with("__MACOSX/")
            || name.ends_with("/.DS_Store")
            || name == ".DS_Store"
        {
            continue;
        }
        raw_paths.push((i, name.to_string()));
    }

    if raw_paths.is_empty() {
        return Err("Gói UI zip không có file nào.".to_string());
    }

    // Detect wrapper prefix if index.html is nested under a common folder (e.g. "static/index.html" or "app/static/index.html")
    let mut strip_prefix = String::new();
    if !raw_paths.iter().any(|(_, p)| p == "index.html") {
        if let Some((_, idx_path)) = raw_paths.iter().find(|(_, p)| p.ends_with("/index.html")) {
            let candidate = &idx_path[..idx_path.len() - "index.html".len()];
            if raw_paths.iter().all(|(_, p)| p.starts_with(candidate)) {
                strip_prefix = candidate.to_string();
            }
        }
    }

    let mut extracted = 0usize;
    let mut total_extracted_bytes = 0u64;
    let mut has_index = false;
    for (idx, raw_name) in raw_paths {
        let rel_str = if !strip_prefix.is_empty() {
            raw_name.strip_prefix(&strip_prefix).unwrap_or(&raw_name)
        } else {
            &raw_name
        };
        if rel_str.is_empty() {
            continue;
        }
        let rel_path = Path::new(rel_str);
        if rel_path.is_absolute()
            || !rel_path
                .components()
                .all(|c| matches!(c, Component::Normal(_)))
        {
            return Err(format!("Đường dẫn không an toàn trong zip: {rel_str}"));
        }
        if rel_str == "index.html" {
            has_index = true;
        }
        let out_path = staging_dir.join(rel_path);
        if let Some(parent) = out_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Không tạo được thư mục đích: {e}"))?;
        }
        let entry = archive
            .by_index(idx)
            .map_err(|e| format!("Lỗi mở file {rel_str}: {e}"))?;
        let remaining = MAX_UI_EXTRACTED_BYTES.saturating_sub(total_extracted_bytes);
        let mut buf = Vec::new();
        entry
            .take(remaining + 1)
            .read_to_end(&mut buf)
            .map_err(|e| format!("Lỗi giải nén {rel_str}: {e}"))?;
        total_extracted_bytes += buf.len() as u64;
        if total_extracted_bytes > MAX_UI_EXTRACTED_BYTES {
            let _ = std::fs::remove_dir_all(staging_dir);
            return Err("Dung lượng giải nén gói UI vượt quá giới hạn an toàn (80 MB).".to_string());
        }
        std::fs::write(&out_path, &buf).map_err(|e| format!("Lỗi ghi {rel_str}: {e}"))?;
        extracted += 1;
    }

    if !has_index {
        let _ = std::fs::remove_dir_all(staging_dir);
        return Err("Gói UI thiếu file index.html ở thư mục gốc.".to_string());
    }

    Ok(extracted)
}

fn swap_staging_to_live(data_dir: &Path) -> Result<(), String> {
    let live = ui_dir(data_dir);
    let staging = data_dir.join(UI_STAGING_NAME);
    let old = data_dir.join(UI_OLD_NAME);

    if old.exists() {
        let _ = std::fs::remove_dir_all(&old);
    }

    let had_live = live.exists();
    if had_live {
        std::fs::rename(&live, &old)
            .map_err(|e| format!("Không thể sao lưu thư mục UI cũ: {e}"))?;
    }

    if let Err(err) = std::fs::rename(&staging, &live) {
        if had_live {
            let _ = std::fs::rename(&old, &live);
        }
        return Err(format!("Không thể kích hoạt thư mục UI mới: {err}"));
    }

    if old.exists() {
        let _ = std::fs::remove_dir_all(&old);
    }
    Ok(())
}

pub fn router() -> Router<Wave1State> {
    Router::new()
        .route("/api/ui-update/status", get(get_status))
        .route("/api/ui-update/sync", post(post_sync))
        .route("/api/ui-update/reset", post(post_reset))
}

async fn get_status(State(state): State<Wave1State>) -> Json<Value> {
    let settings = state.db.get_all_settings().await.unwrap_or_default();
    let manifest_url = settings
        .get("ui_manifest_url")
        .and_then(|v| v.as_str())
        .unwrap_or(DEFAULT_UI_MANIFEST_URL)
        .trim()
        .to_string();
    let auto_sync = settings
        .get("ui_auto_sync")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);

    let active_source = active_override_dir(&state.paths.data_dir)
        .map(|(src, _)| src)
        .unwrap_or("embedded");
    let meta = read_installed_meta(&state.paths.data_dir);

    let rt = runtime_state()
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default();

    Json(json!({
        "active_source": active_source,
        "embedded_app_version": APP_VERSION,
        "installed_version": meta.as_ref().map(|m| m.version.clone()),
        "installed_at": meta.as_ref().map(|m| m.installed_at),
        "manifest_url": manifest_url,
        "auto_sync": auto_sync,
        "syncing": rt.syncing,
        "latest_version": rt.latest_version,
        "last_checked_at": rt.last_checked_at,
        "last_error": rt.last_error,
        "pending_reload": rt.pending_reload,
    }))
}

struct SyncingGuard;

impl Drop for SyncingGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = runtime_state().lock() {
            guard.syncing = false;
        }
    }
}

async fn post_sync(
    State(state): State<Wave1State>,
    payload: Option<Json<SyncRequest>>,
) -> Response {
    let settings = state.db.get_all_settings().await.unwrap_or_default();
    let allow_priv = settings
        .get("allow_private_hosts")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let req_url = payload
        .and_then(|Json(p)| p.manifest_url)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let raw_manifest_url = match req_url {
        Some(u) => u,
        None => {
            let from_db = settings
                .get("ui_manifest_url")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if from_db.is_empty() {
                DEFAULT_UI_MANIFEST_URL.to_string()
            } else {
                from_db
            }
        }
    };

    let manifest_url = match validate_target_url(&raw_manifest_url, allow_priv) {
        Ok(u) => u,
        Err(e) => return json_detail(StatusCode::BAD_REQUEST, e.message),
    };

    {
        let mut guard = match runtime_state().lock() {
            Ok(g) => g,
            Err(_) => {
                return json_detail(StatusCode::INTERNAL_SERVER_ERROR, "Lỗi khóa trạng thái OTA.");
            }
        };
        if guard.syncing {
            return (
                StatusCode::CONFLICT,
                Json(json!({ "status": "syncing", "detail": "Đang đồng bộ giao diện, vui lòng đợi." })),
            )
                .into_response();
        }
        guard.syncing = true;
        guard.last_error = None;
    }
    let _sync_guard = SyncingGuard;

    let result = run_sync(&state.paths.data_dir, &manifest_url, allow_priv).await;
    let checked_at = now_unix();

    match result {
        Ok(outcome) => {
            if let Ok(mut guard) = runtime_state().lock() {
                guard.syncing = false;
                guard.last_checked_at = Some(checked_at);
                guard.latest_version = Some(outcome.version.clone());
                guard.last_error = None;
                if outcome.updated {
                    guard.pending_reload = true;
                }
            }
            (
                StatusCode::OK,
                Json(json!({
                    "status": outcome.status,
                    "updated": outcome.updated,
                    "version": outcome.version,
                    "files": outcome.files,
                    "message": outcome.message,
                })),
            )
                .into_response()
        }
        Err(err) => {
            if let Ok(mut guard) = runtime_state().lock() {
                guard.syncing = false;
                guard.last_checked_at = Some(checked_at);
                guard.last_error = Some(err.clone());
            }
            json_detail(StatusCode::BAD_GATEWAY, err)
        }
    }
}

struct SyncOutcome {
    status: &'static str,
    updated: bool,
    version: String,
    files: usize,
    message: String,
}

async fn run_sync(data_dir: &Path, manifest_url: &str, allow_private: bool) -> Result<SyncOutcome, String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(25))
        .user_agent(format!("MangaDL/{APP_VERSION}"))
        .build()
        .map_err(|e| format!("Không khởi tạo được HTTP client: {e}"))?;

    let resp = client
        .get(manifest_url)
        .send()
        .await
        .map_err(|e| format!("Không tải được manifest: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Manifest trả mã lỗi HTTP {}", resp.status()));
    }
    let manifest: UiManifest = resp
        .json()
        .await
        .map_err(|e| format!("Nội dung ui-manifest.json không hợp lệ: {e}"))?;

    if manifest.version.trim().is_empty() || manifest.bundle_url.trim().is_empty() {
        return Err("ui-manifest.json thiếu trường version hoặc bundle_url.".to_string());
    }

    if let Some(min_ver) = manifest.min_app_version.as_deref() {
        if !min_ver.trim().is_empty() && !app_meets_min_version(APP_VERSION, min_ver) {
            return Ok(SyncOutcome {
                status: "incompatible_app_version",
                updated: false,
                version: manifest.version,
                files: 0,
                message: format!(
                    "Gói giao diện mới yêu cầu app >= v{min_ver} (hiện tại v{APP_VERSION}), đã bỏ qua để tránh lỗi."
                ),
            });
        }
    }

    let current_meta = read_installed_meta(data_dir);
    let has_live_ui = ui_dir(data_dir).join("index.html").is_file();
    if has_live_ui {
        if let Some(meta) = &current_meta {
            if meta.version == manifest.version {
                return Ok(SyncOutcome {
                    status: "up_to_date",
                    updated: false,
                    version: manifest.version,
                    files: 0,
                    message: "Giao diện đã là bản mới nhất.".to_string(),
                });
            }
        }
    }

    let clean_bundle_url =
        validate_target_url(&manifest.bundle_url, allow_private).map_err(|e| e.message)?;

    let bundle_resp = client
        .get(&clean_bundle_url)
        .send()
        .await
        .map_err(|e| format!("Không tải được ui-bundle.zip: {e}"))?;
    if !bundle_resp.status().is_success() {
        return Err(format!(
            "ui-bundle.zip trả mã lỗi HTTP {}",
            bundle_resp.status()
        ));
    }

    let bytes = bundle_resp
        .bytes()
        .await
        .map_err(|e| format!("Lỗi đọc dữ liệu ui-bundle.zip: {e}"))?;
    if bytes.len() > MAX_UI_BUNDLE_BYTES {
        return Err("Gói UI vượt quá giới hạn 25 MB.".to_string());
    }

    let actual_sha = sha256_hex(&bytes);
    if let Some(expected_sha) = manifest.sha256.as_deref() {
        let exp = expected_sha.trim().to_ascii_lowercase();
        if !exp.is_empty() && exp != actual_sha {
            return Err("Mã kiểm tra SHA-256 của gói UI không khớp, đã hủy cập nhật.".to_string());
        }
    }

    let data_dir_owned = data_dir.to_path_buf();
    let manifest_clone = manifest.clone();
    let manifest_url_owned = manifest_url.to_string();
    let bytes_vec = bytes.to_vec();

    let extracted_count = tokio::task::spawn_blocking(move || -> Result<usize, String> {
        let staging = data_dir_owned.join(UI_STAGING_NAME);
        let count = extract_zip_safely(&bytes_vec, &staging)?;
        swap_staging_to_live(&data_dir_owned)?;
        let meta = InstalledUiMeta {
            version: manifest_clone.version.clone(),
            sha256: Some(actual_sha),
            installed_at: now_unix(),
            manifest_url: Some(manifest_url_owned),
        };
        let meta_json = serde_json::to_string_pretty(&meta)
            .map_err(|e| format!("Lỗi tuần tự hóa ui-version.json: {e}"))?;
        std::fs::write(ui_meta_path(&data_dir_owned), meta_json)
            .map_err(|e| format!("Không ghi được ui-version.json: {e}"))?;
        Ok(count)
    })
    .await
    .map_err(|e| format!("Lỗi tác vụ giải nén: {e}"))??;

    Ok(SyncOutcome {
        status: "updated",
        updated: true,
        version: manifest.version.clone(),
        files: extracted_count,
        message: format!(
            "Đã cập nhật giao diện {} ({extracted_count} file). Tải lại trang để áp dụng.",
            manifest.version
        ),
    })
}

async fn post_reset(State(state): State<Wave1State>) -> Response {
    let data_dir = state.paths.data_dir.clone();
    let res = tokio::task::spawn_blocking(move || -> Result<(), String> {
        for name in [UI_DIR_NAME, UI_STAGING_NAME, UI_OLD_NAME] {
            let p = data_dir.join(name);
            if p.exists() {
                std::fs::remove_dir_all(&p)
                    .map_err(|e| format!("Không xóa được thư mục {name}: {e}"))?;
            }
        }
        let meta = ui_meta_path(&data_dir);
        if meta.exists() {
            let _ = std::fs::remove_file(meta);
        }
        Ok(())
    })
    .await;

    match res {
        Ok(Ok(())) => {
            if let Ok(mut guard) = runtime_state().lock() {
                guard.pending_reload = true;
                guard.last_error = None;
            }
            (
                StatusCode::OK,
                Json(json!({
                    "status": "reset",
                    "message": "Đã khôi phục giao diện gốc nhúng sẵn trong ứng dụng.",
                })),
            )
                .into_response()
        }
        Ok(Err(e)) => json_detail(StatusCode::INTERNAL_SERVER_ERROR, e),
        Err(e) => json_detail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::TempDir;

    fn make_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut cur = Cursor::new(Vec::new());
        {
            let mut zw = zip::ZipWriter::new(&mut cur);
            let opts = zip::write::SimpleFileOptions::default();
            for (name, data) in entries {
                zw.start_file(*name, opts).unwrap();
                zw.write_all(data).unwrap();
            }
            zw.finish().unwrap();
        }
        cur.into_inner()
    }

    #[test]
    fn semver_and_override_asset_traversal_checks() {
        assert!(app_meets_min_version("2.0.0", "2.0.0"));
        assert!(app_meets_min_version("2.1.0", "2.0.5"));
        assert!(!app_meets_min_version("2.0.0", "2.1.0"));

        let tmp = TempDir::new().unwrap();
        let bytes = make_zip(&[
            ("app/static/index.html", b"<html>ok</html>"),
            ("app/static/js/app.js", b"console.log(1);"),
        ]);
        let staging = tmp.path().join(UI_STAGING_NAME);
        let n = extract_zip_safely(&bytes, &staging).unwrap();
        assert_eq!(n, 2);
        swap_staging_to_live(tmp.path()).unwrap();

        assert_eq!(
            read_override_asset(tmp.path(), "index.html").as_deref(),
            Some(b"<html>ok</html>".as_slice())
        );
        assert!(read_override_asset(tmp.path(), "../secrets.txt").is_none());
    }
}
