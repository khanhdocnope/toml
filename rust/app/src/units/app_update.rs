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
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::wave1::{Wave1State, json_detail};

const DEFAULT_GITHUB_REPO: &str = "khanhdocnope/toml";
const UPDATE_DIR_NAME: &str = "app_update";
const STAGED_EXE_NAME: &str = "mangadl.new.exe";
const STAGED_TMP_NAME: &str = "mangadl.new.exe.tmp";
const PENDING_META_FILE: &str = "pending.json";
const MAX_APP_BINARY_BYTES: usize = 200 * 1024 * 1024;

static RELAUNCH_ON_EXIT: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PendingAppUpdate {
    version: String,
    tag_name: String,
    #[serde(default)]
    release_url: Option<String>,
    #[serde(default)]
    release_notes: Option<String>,
    #[serde(default)]
    asset_name: String,
    #[serde(default)]
    sha256: Option<String>,
    downloaded_at: u64,
    downloaded_bytes: u64,
    staged_path: String,
    target_exe: String,
}

#[derive(Debug, Clone, Default)]
struct AppUpdateRuntimeState {
    status: String,
    checking: bool,
    downloading: bool,
    last_checked_at: Option<u64>,
    latest_version: Option<String>,
    release_tag: Option<String>,
    release_url: Option<String>,
    release_notes: Option<String>,
    total_bytes: Option<u64>,
    downloaded_bytes: u64,
    last_error: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

#[derive(Debug, Deserialize)]
struct GithubRelease {
    tag_name: String,
    #[serde(default)]
    html_url: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    assets: Vec<GithubAsset>,
}

#[derive(Debug, Deserialize, Default)]
pub struct CheckUpdateRequest {
    pub repo: Option<String>,
}

fn runtime_state() -> &'static Mutex<AppUpdateRuntimeState> {
    static STATE: OnceLock<Mutex<AppUpdateRuntimeState>> = OnceLock::new();
    STATE.get_or_init(|| {
        Mutex::new(AppUpdateRuntimeState {
            status: "idle".to_string(),
            ..Default::default()
        })
    })
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn update_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(UPDATE_DIR_NAME)
}

fn pending_meta_path(data_dir: &Path) -> PathBuf {
    update_dir(data_dir).join(PENDING_META_FILE)
}

fn staged_exe_path(data_dir: &Path) -> PathBuf {
    update_dir(data_dir).join(STAGED_EXE_NAME)
}

fn staged_tmp_path(data_dir: &Path) -> PathBuf {
    update_dir(data_dir).join(STAGED_TMP_NAME)
}

pub fn parse_semver_tuple(s: &str) -> (u64, u64, u64) {
    let trimmed = s.trim().trim_start_matches(['v', 'V']);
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

fn normalize_version_str(s: &str) -> String {
    s.trim().trim_start_matches(['v', 'V']).to_string()
}

pub fn is_newer_version(remote: &str, current: &str) -> bool {
    parse_semver_tuple(remote) > parse_semver_tuple(current)
}

fn normalize_repo(raw: &str) -> Option<String> {
    let trimmed = raw
        .trim()
        .trim_start_matches("https://github.com/")
        .trim_start_matches("http://github.com/")
        .trim_end_matches('/')
        .trim_end_matches(".git");
    let mut parts = trimmed.split('/');
    let owner = parts.next()?.trim();
    let name = parts.next()?.trim();
    if owner.is_empty() || name.is_empty() || parts.next().is_some() {
        return None;
    }
    let valid_part = |s: &str| {
        s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    if !valid_part(owner) || !valid_part(name) {
        return None;
    }
    Some(format!("{owner}/{name}"))
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn read_pending_meta(data_dir: &Path) -> Option<PendingAppUpdate> {
    let raw = std::fs::read_to_string(pending_meta_path(data_dir)).ok()?;
    let pending: PendingAppUpdate = serde_json::from_str(&raw).ok()?;
    if !Path::new(&pending.staged_path).is_file() {
        return None;
    }
    if !is_newer_version(&pending.version, APP_VERSION) {
        return None;
    }
    Some(pending)
}

fn clear_pending_files(data_dir: &Path) {
    let _ = std::fs::remove_file(pending_meta_path(data_dir));
    let _ = std::fs::remove_file(staged_exe_path(data_dir));
    let _ = std::fs::remove_file(staged_tmp_path(data_dir));
}

fn is_valid_pe_exe(bytes: &[u8]) -> bool {
    bytes.len() > 1024 && bytes.starts_with(b"MZ")
}

fn is_valid_pe_file(path: &Path) -> bool {
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    use std::io::Read;
    let mut header = [0u8; 2];
    if f.read_exact(&mut header).is_err() {
        return false;
    }
    &header == b"MZ"
}

fn build_status_json(
    auto_update: bool,
    repo: &str,
    pending: Option<&PendingAppUpdate>,
    rt: &AppUpdateRuntimeState,
) -> Value {
    let ready_to_restart = pending.is_some();
    let effective_status = if rt.checking {
        "checking"
    } else if rt.downloading {
        "downloading"
    } else if ready_to_restart {
        "ready_to_install"
    } else if !rt.status.is_empty() {
        rt.status.as_str()
    } else {
        "idle"
    };

    let latest_version = pending
        .map(|p| p.version.clone())
        .or_else(|| rt.latest_version.clone());
    let release_tag = pending
        .map(|p| p.tag_name.clone())
        .or_else(|| rt.release_tag.clone());
    let release_url = pending
        .and_then(|p| p.release_url.clone())
        .or_else(|| rt.release_url.clone());
    let release_notes = pending
        .and_then(|p| p.release_notes.clone())
        .or_else(|| rt.release_notes.clone());
    let downloaded_bytes = pending
        .map(|p| p.downloaded_bytes)
        .unwrap_or(rt.downloaded_bytes);
    let update_available = ready_to_restart
        || latest_version
            .as_deref()
            .is_some_and(|v| is_newer_version(v, APP_VERSION));

    json!({
        "current_version": APP_VERSION,
        "auto_update": auto_update,
        "repo": repo,
        "status": effective_status,
        "checking": rt.checking,
        "downloading": rt.downloading,
        "update_available": update_available,
        "ready_to_restart": ready_to_restart,
        "latest_version": latest_version,
        "release_tag": release_tag,
        "release_url": release_url,
        "release_notes": release_notes,
        "downloaded_bytes": downloaded_bytes,
        "total_bytes": rt.total_bytes,
        "last_checked_at": rt.last_checked_at,
        "last_error": rt.last_error,
        "supported": cfg!(target_os = "windows"),
    })
}

fn emit_status_event(state: &Wave1State, auto_update: bool, repo: &str) {
    let pending = read_pending_meta(&state.paths.data_dir);
    let rt = runtime_state()
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default();
    let payload = build_status_json(auto_update, repo, pending.as_ref(), &rt);
    state.downloader.event_bus.emit("app_update.status", payload);
}

pub fn router() -> Router<Wave1State> {
    Router::new()
        .route("/api/app-update/status", get(get_status))
        .route("/api/app-update/check", post(post_check))
        .route("/api/app-update/restart", post(post_restart))
        .route("/api/app-update/pending", axum::routing::delete(delete_pending))
}

async fn resolve_update_settings(state: &Wave1State) -> (bool, String, bool) {
    let settings = state.db.get_all_settings().await.unwrap_or_default();
    let auto_update = settings
        .get("app_auto_update")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let repo = settings
        .get("app_update_repo")
        .and_then(|v| v.as_str())
        .and_then(normalize_repo)
        .unwrap_or_else(|| DEFAULT_GITHUB_REPO.to_string());
    let allow_priv = settings
        .get("allow_private_hosts")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    (auto_update, repo, allow_priv)
}

async fn get_status(State(state): State<Wave1State>) -> Json<Value> {
    let (auto_update, repo, _) = resolve_update_settings(&state).await;
    let pending = read_pending_meta(&state.paths.data_dir);
    let rt = runtime_state()
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default();
    Json(build_status_json(auto_update, &repo, pending.as_ref(), &rt))
}

struct CheckingGuard;

impl Drop for CheckingGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = runtime_state().lock() {
            guard.checking = false;
            guard.downloading = false;
        }
    }
}

async fn post_check(
    State(state): State<Wave1State>,
    payload: Option<Json<CheckUpdateRequest>>,
) -> Response {
    let (auto_update, default_repo, allow_priv) = resolve_update_settings(&state).await;
    let repo = payload
        .and_then(|Json(p)| p.repo)
        .and_then(|r| normalize_repo(&r))
        .unwrap_or(default_repo);

    match run_check_and_download(&state, &repo, auto_update, allow_priv).await {
        Ok(res) => (StatusCode::OK, Json(res)).into_response(),
        Err(CheckError::Busy) => (
            StatusCode::CONFLICT,
            Json(json!({ "status": "busy", "detail": "Đang kiểm tra hoặc tải bản cập nhật, vui lòng đợi." })),
        )
            .into_response(),
        Err(CheckError::Failed(msg)) => json_detail(StatusCode::BAD_GATEWAY, msg),
    }
}

enum CheckError {
    Busy,
    Failed(String),
}

async fn run_check_and_download(
    state: &Wave1State,
    repo: &str,
    auto_update: bool,
    allow_private: bool,
) -> Result<Value, CheckError> {
    {
        let mut guard = runtime_state()
            .lock()
            .map_err(|_| CheckError::Failed("Lỗi khóa trạng thái cập nhật.".to_string()))?;
        if guard.checking || guard.downloading {
            return Err(CheckError::Busy);
        }
        guard.checking = true;
        guard.downloading = false;
        guard.status = "checking".to_string();
        guard.last_error = None;
    }
    let _guard = CheckingGuard;
    emit_status_event(state, auto_update, repo);

    let api_url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .user_agent(format!("MangaDL/{APP_VERSION}"))
        .build()
        .map_err(|e| CheckError::Failed(format!("Không khởi tạo được HTTP client: {e}")))?;

    let resp = client
        .get(&api_url)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| {
            let msg = format!("Không kết nối được GitHub Releases: {e}");
            if let Ok(mut g) = runtime_state().lock() {
                g.status = "error".to_string();
                g.last_checked_at = Some(now_unix());
                g.last_error = Some(msg.clone());
            }
            emit_status_event(state, auto_update, repo);
            CheckError::Failed(msg)
        })?;

    if !resp.status().is_success() {
        let msg = if resp.status() == reqwest::StatusCode::NOT_FOUND {
            "Chưa có bản phát hành (Release) chính thức nào trên GitHub.".to_string()
        } else {
            format!("GitHub API trả mã lỗi HTTP {}", resp.status())
        };
        if let Ok(mut g) = runtime_state().lock() {
            g.status = "error".to_string();
            g.last_checked_at = Some(now_unix());
            g.last_error = Some(msg.clone());
        }
        emit_status_event(state, auto_update, repo);
        return Err(CheckError::Failed(msg));
    }

    let release: GithubRelease = resp.json().await.map_err(|e| {
        let msg = format!("Dữ liệu GitHub Release không hợp lệ: {e}");
        if let Ok(mut g) = runtime_state().lock() {
            g.status = "error".to_string();
            g.last_checked_at = Some(now_unix());
            g.last_error = Some(msg.clone());
        }
        emit_status_event(state, auto_update, repo);
        CheckError::Failed(msg)
    })?;

    let remote_ver = normalize_version_str(&release.tag_name);
    let checked_at = now_unix();

    if release.draft || release.prerelease || remote_ver.is_empty() {
        if let Ok(mut g) = runtime_state().lock() {
            g.checking = false;
            g.status = "up_to_date".to_string();
            g.last_checked_at = Some(checked_at);
            g.last_error = None;
        }
        emit_status_event(state, auto_update, repo);
        return Ok(json!({
            "status": "up_to_date",
            "updated": false,
            "current_version": APP_VERSION,
            "message": "Hiện chưa có bản phát hành ổn định mới.",
        }));
    }

    if !is_newer_version(&remote_ver, APP_VERSION) {
        clear_pending_files(&state.paths.data_dir);
        if let Ok(mut g) = runtime_state().lock() {
            g.checking = false;
            g.status = "up_to_date".to_string();
            g.last_checked_at = Some(checked_at);
            g.latest_version = Some(remote_ver.clone());
            g.release_tag = Some(release.tag_name.clone());
            g.release_url = release.html_url.clone();
            g.release_notes = release.body.clone();
            g.last_error = None;
        }
        emit_status_event(state, auto_update, repo);
        return Ok(json!({
            "status": "up_to_date",
            "updated": false,
            "current_version": APP_VERSION,
            "latest_version": remote_ver,
            "message": format!("Bạn đang dùng phiên bản mới nhất (v{APP_VERSION})."),
        }));
    }

    // Check if we already downloaded & staged this exact version
    if let Some(existing) = read_pending_meta(&state.paths.data_dir)
        && existing.version == remote_ver
        && is_valid_pe_file(Path::new(&existing.staged_path))
    {
        if let Ok(mut g) = runtime_state().lock() {
            g.checking = false;
            g.downloading = false;
            g.status = "ready_to_install".to_string();
            g.last_checked_at = Some(checked_at);
            g.latest_version = Some(remote_ver.clone());
            g.release_tag = Some(existing.tag_name.clone());
            g.release_url = existing.release_url.clone();
            g.release_notes = existing.release_notes.clone();
            g.downloaded_bytes = existing.downloaded_bytes;
            g.total_bytes = Some(existing.downloaded_bytes);
            g.last_error = None;
        }
        emit_status_event(state, auto_update, repo);
        return Ok(json!({
            "status": "ready_to_install",
            "ready_to_restart": true,
            "version": remote_ver,
            "tag_name": existing.tag_name,
            "release_url": existing.release_url,
            "release_notes": existing.release_notes,
            "message": format!("Đã tải sẵn bản v{remote_ver}. Khởi động lại để cập nhật."),
        }));
    }

    #[cfg(not(target_os = "windows"))]
    {
        if let Ok(mut g) = runtime_state().lock() {
            g.checking = false;
            g.status = "update_available".to_string();
            g.last_checked_at = Some(checked_at);
            g.latest_version = Some(remote_ver.clone());
            g.release_tag = Some(release.tag_name.clone());
            g.release_url = release.html_url.clone();
            g.release_notes = release.body.clone();
            g.last_error = None;
        }
        emit_status_event(state, auto_update, repo);
        return Ok(json!({
            "status": "update_available",
            "ready_to_restart": false,
            "version": remote_ver,
            "tag_name": release.tag_name,
            "release_url": release.html_url,
            "message": format!("Có phiên bản mới v{remote_ver} trên GitHub."),
        }));
    }

    #[cfg(target_os = "windows")]
    {
        let asset = release
            .assets
            .iter()
            .find(|a| a.name.eq_ignore_ascii_case("mangadl.exe"))
            .ok_or_else(|| {
                let msg = format!(
                    "Phiên bản v{remote_ver} trên GitHub chưa đính kèm file mangadl.exe."
                );
                if let Ok(mut g) = runtime_state().lock() {
                    g.status = "error".to_string();
                    g.last_checked_at = Some(checked_at);
                    g.latest_version = Some(remote_ver.clone());
                    g.release_tag = Some(release.tag_name.clone());
                    g.release_url = release.html_url.clone();
                    g.last_error = Some(msg.clone());
                }
                emit_status_event(state, auto_update, repo);
                CheckError::Failed(msg)
            })?;

        let download_url = validate_target_url(&asset.browser_download_url, allow_private)
            .map_err(|e| CheckError::Failed(e.message))?;

        if let Ok(mut g) = runtime_state().lock() {
            g.checking = false;
            g.downloading = true;
            g.status = "downloading".to_string();
            g.last_checked_at = Some(checked_at);
            g.latest_version = Some(remote_ver.clone());
            g.release_tag = Some(release.tag_name.clone());
            g.release_url = release.html_url.clone();
            g.release_notes = release.body.clone();
            g.total_bytes = if asset.size > 0 { Some(asset.size) } else { None };
            g.downloaded_bytes = 0;
            g.last_error = None;
        }
        emit_status_event(state, auto_update, repo);

        let dl_client = reqwest::Client::builder()
            .timeout(Duration::from_secs(180))
            .user_agent(format!("MangaDL/{APP_VERSION}"))
            .build()
            .map_err(|e| CheckError::Failed(format!("Không khởi tạo được HTTP client: {e}")))?;

        let bin_resp = dl_client.get(&download_url).send().await.map_err(|e| {
            let msg = format!("Không tải được bản cập nhật v{remote_ver}: {e}");
            if let Ok(mut g) = runtime_state().lock() {
                g.status = "error".to_string();
                g.last_error = Some(msg.clone());
            }
            emit_status_event(state, auto_update, repo);
            CheckError::Failed(msg)
        })?;

        if !bin_resp.status().is_success() {
            let msg = format!("Tải mangadl.exe thất bại (HTTP {})", bin_resp.status());
            if let Ok(mut g) = runtime_state().lock() {
                g.status = "error".to_string();
                g.last_error = Some(msg.clone());
            }
            emit_status_event(state, auto_update, repo);
            return Err(CheckError::Failed(msg));
        }

        let bytes = bin_resp.bytes().await.map_err(|e| {
            let msg = format!("Lỗi đọc dữ liệu bản cập nhật: {e}");
            if let Ok(mut g) = runtime_state().lock() {
                g.status = "error".to_string();
                g.last_error = Some(msg.clone());
            }
            emit_status_event(state, auto_update, repo);
            CheckError::Failed(msg)
        })?;

        if bytes.len() > MAX_APP_BINARY_BYTES {
            return Err(CheckError::Failed(
                "File cập nhật vượt quá giới hạn dung lượng cho phép (200 MB).".to_string(),
            ));
        }
        if asset.size > 0 && bytes.len() as u64 != asset.size {
            return Err(CheckError::Failed(format!(
                "Dung lượng file tải về ({}) không khớp với GitHub ({}).",
                bytes.len(),
                asset.size
            )));
        }
        if !is_valid_pe_exe(&bytes) {
            return Err(CheckError::Failed(
                "File tải về không phải tệp thực thi Windows hợp lệ.".to_string(),
            ));
        }

        let current_exe = std::env::current_exe().map_err(|e| {
            CheckError::Failed(format!("Không xác định được đường dẫn file chạy hiện tại: {e}"))
        })?;
        let data_dir = state.paths.data_dir.clone();
        let bytes_vec = bytes.to_vec();
        let remote_ver_clone = remote_ver.clone();
        let tag_clone = release.tag_name.clone();
        let url_clone = release.html_url.clone();
        let notes_clone = release.body.clone();
        let asset_name_clone = asset.name.clone();

        let pending = tokio::task::spawn_blocking(move || -> Result<PendingAppUpdate, String> {
            let dir = update_dir(&data_dir);
            std::fs::create_dir_all(&dir)
                .map_err(|e| format!("Không tạo được thư mục cập nhật: {e}"))?;
            let tmp = staged_tmp_path(&data_dir);
            let final_staged = staged_exe_path(&data_dir);
            let sha = sha256_hex(&bytes_vec);
            let len = bytes_vec.len() as u64;

            std::fs::write(&tmp, &bytes_vec)
                .map_err(|e| format!("Không ghi được file tạm: {e}"))?;
            if final_staged.exists() {
                let _ = std::fs::remove_file(&final_staged);
            }
            std::fs::rename(&tmp, &final_staged)
                .map_err(|e| format!("Không lưu được file cập nhật: {e}"))?;

            let meta = PendingAppUpdate {
                version: remote_ver_clone,
                tag_name: tag_clone,
                release_url: url_clone,
                release_notes: notes_clone,
                asset_name: asset_name_clone,
                sha256: Some(sha),
                downloaded_at: now_unix(),
                downloaded_bytes: len,
                staged_path: final_staged.to_string_lossy().into_owned(),
                target_exe: current_exe.to_string_lossy().into_owned(),
            };
            let meta_json = serde_json::to_string_pretty(&meta)
                .map_err(|e| format!("Lỗi tuần tự hóa pending.json: {e}"))?;
            std::fs::write(pending_meta_path(&data_dir), meta_json)
                .map_err(|e| format!("Không ghi được pending.json: {e}"))?;
            Ok(meta)
        })
        .await
        .map_err(|e| CheckError::Failed(format!("Lỗi tác vụ lưu bản cập nhật: {e}")))?
        .map_err(CheckError::Failed)?;

        if let Ok(mut g) = runtime_state().lock() {
            g.checking = false;
            g.downloading = false;
            g.status = "ready_to_install".to_string();
            g.last_checked_at = Some(checked_at);
            g.latest_version = Some(pending.version.clone());
            g.release_tag = Some(pending.tag_name.clone());
            g.release_url = pending.release_url.clone();
            g.release_notes = pending.release_notes.clone();
            g.downloaded_bytes = pending.downloaded_bytes;
            g.total_bytes = Some(pending.downloaded_bytes);
            g.last_error = None;
        }
        emit_status_event(state, auto_update, repo);

        let ready_payload = json!({
            "version": pending.version,
            "tag_name": pending.tag_name,
            "release_url": pending.release_url,
            "release_notes": pending.release_notes,
            "downloaded_bytes": pending.downloaded_bytes,
            "ready_to_restart": true,
        });
        state
            .downloader
            .event_bus
            .emit("app_update.ready", ready_payload.clone());

        Ok(json!({
            "status": "ready_to_install",
            "ready_to_restart": true,
            "version": pending.version,
            "tag_name": pending.tag_name,
            "release_url": pending.release_url,
            "release_notes": pending.release_notes,
            "downloaded_bytes": pending.downloaded_bytes,
            "message": format!("Đã tải xong bản v{}. Khởi động lại để tự động cập nhật.", pending.version),
        }))
    }
}

async fn post_restart(State(state): State<Wave1State>) -> Response {
    if read_pending_meta(&state.paths.data_dir).is_none() {
        return json_detail(
            StatusCode::BAD_REQUEST,
            "Chưa có bản cập nhật nào được tải sẵn để cài đặt.",
        );
    }

    RELAUNCH_ON_EXIT.store(true, Ordering::SeqCst);

    let bridge = state.webview_bridge.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(180)).await;
        if let Some(b) = bridge {
            b.request_quit();
        } else {
            // Fallback for non-WebView mode: exit cleanly after giving HTTP response time to flush
            std::process::exit(0);
        }
    });

    (
        StatusCode::OK,
        Json(json!({
            "status": "restarting",
            "message": "Đang khởi động lại để áp dụng bản cập nhật...",
        })),
    )
        .into_response()
}

async fn delete_pending(State(state): State<Wave1State>) -> Response {
    let data_dir = state.paths.data_dir.clone();
    let _ = tokio::task::spawn_blocking(move || clear_pending_files(&data_dir)).await;
    if let Ok(mut g) = runtime_state().lock() {
        g.status = "idle".to_string();
        g.last_error = None;
    }
    let (auto_update, repo, _) = resolve_update_settings(&state).await;
    emit_status_event(&state, auto_update, &repo);
    (
        StatusCode::OK,
        Json(json!({ "status": "cleared" })),
    )
        .into_response()
}

pub fn spawn_startup_check(state: Wave1State) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(4)).await;
        let (auto_update, repo, allow_priv) = resolve_update_settings(&state).await;
        if !auto_update {
            return;
        }
        let _ = run_check_and_download(&state, &repo, auto_update, allow_priv).await;
    });
}

/// Fallback: if a previous session staged an update but exited unexpectedly before replacing the binary,
/// swap the running executable on Windows before starting the server/window and relaunch immediately.
pub fn apply_pending_on_startup(data_dir: &Path) {
    #[cfg(target_os = "windows")]
    {
        if let Ok(current_exe) = std::env::current_exe() {
            let old_exe = old_exe_path(&current_exe);
            if old_exe.is_file() {
                let _ = std::fs::remove_file(&old_exe);
            }

            let pending_path = pending_meta_path(data_dir);
            if !pending_path.is_file() {
                return;
            }
            let Ok(raw) = std::fs::read_to_string(&pending_path) else {
                return;
            };
            let Ok(pending) = serde_json::from_str::<PendingAppUpdate>(&raw) else {
                clear_pending_files(data_dir);
                return;
            };

            if !is_newer_version(&pending.version, APP_VERSION) {
                clear_pending_files(data_dir);
                return;
            }

            let staged = PathBuf::from(&pending.staged_path);
            if !staged.is_file() || !is_valid_pe_file(&staged) {
                clear_pending_files(data_dir);
                return;
            }

            // Only auto-replace if we are running from the same target executable path
            let target_matches = PathBuf::from(&pending.target_exe) == current_exe;
            if !target_matches {
                return;
            }

            // Windows allows renaming a running .exe file
            if std::fs::rename(&current_exe, &old_exe).is_ok() {
                let copy_ok = std::fs::copy(&staged, &current_exe).is_ok();
                if copy_ok {
                    clear_pending_files(data_dir);
                    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
                    if std::process::Command::new(&current_exe).args(&args).spawn().is_ok() {
                        std::process::exit(0);
                    }
                } else {
                    // Rollback if copy failed
                    let _ = std::fs::rename(&old_exe, &current_exe);
                }
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = data_dir;
    }
}

/// Called right before process exit: spawns a detached hidden PowerShell helper on Windows
/// that waits for this PID to terminate, swaps mangadl.new.exe -> mangadl.exe, and relaunches if requested.
pub fn apply_pending_on_exit(data_dir: &Path) {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;

        let Some(pending) = read_pending_meta(data_dir) else {
            return;
        };
        let Ok(current_exe) = std::env::current_exe() else {
            return;
        };
        let staged = PathBuf::from(&pending.staged_path);
        if !staged.is_file() || !is_valid_pe_file(&staged) {
            return;
        }
        if PathBuf::from(&pending.target_exe) != current_exe {
            return;
        }

        let old_exe = old_exe_path(&current_exe);
        let pending_json = pending_meta_path(data_dir);
        let relaunch = RELAUNCH_ON_EXIT.load(Ordering::SeqCst);
        let pid = std::process::id();

        let ps_script = r#"
$pidToWait = [int]$env:MANGADL_PID
$newExe = $env:MANGADL_NEW_EXE
$targetExe = $env:MANGADL_TARGET_EXE
$oldExe = $env:MANGADL_OLD_EXE
$pendingJson = $env:MANGADL_PENDING_JSON
$relaunch = $env:MANGADL_RELAUNCH -eq '1'

for ($i = 0; $i -lt 60; $i++) {
  if (-not (Get-Process -Id $pidToWait -ErrorAction SilentlyContinue)) { break }
  Start-Sleep -Milliseconds 250
}

for ($i = 0; $i -lt 20; $i++) {
  try {
    if (Test-Path -LiteralPath $targetExe) {
      Move-Item -LiteralPath $targetExe -Destination $oldExe -Force -ErrorAction Stop
    }
    Move-Item -LiteralPath $newExe -Destination $targetExe -Force -ErrorAction Stop
    if (Test-Path -LiteralPath $pendingJson) {
      Remove-Item -LiteralPath $pendingJson -Force -ErrorAction SilentlyContinue
    }
    if (Test-Path -LiteralPath $oldExe) {
      Remove-Item -LiteralPath $oldExe -Force -ErrorAction SilentlyContinue
    }
    if ($relaunch) {
      Start-Process -FilePath $targetExe
    }
    exit 0
  } catch {
    Start-Sleep -Milliseconds 300
  }
}
"#;

        let mut cmd = std::process::Command::new("powershell.exe");
        cmd.args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            ps_script,
        ])
        .env("MANGADL_PID", pid.to_string())
        .env("MANGADL_NEW_EXE", &staged)
        .env("MANGADL_TARGET_EXE", &current_exe)
        .env("MANGADL_OLD_EXE", &old_exe)
        .env("MANGADL_PENDING_JSON", &pending_json)
        .env("MANGADL_RELAUNCH", if relaunch { "1" } else { "0" })
        .creation_flags(CREATE_NO_WINDOW);

        let _ = cmd.spawn();
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = data_dir;
    }
}

#[cfg(target_os = "windows")]
fn old_exe_path(current_exe: &Path) -> PathBuf {
    let file_name = current_exe
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("mangadl");
    current_exe.with_file_name(format!("{file_name}.old.exe"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn semver_comparison_and_repo_normalization() {
        assert!(is_newer_version("v2.0.1", "2.0.0"));
        assert!(is_newer_version("2.1.0", "2.0.9"));
        assert!(!is_newer_version("v2.0.0", "2.0.0"));
        assert!(!is_newer_version("1.9.9", "2.0.0"));

        assert_eq!(
            normalize_repo("https://github.com/khanhdocnope/toml.git"),
            Some("khanhdocnope/toml".to_string())
        );
        assert_eq!(
            normalize_repo("khanhdocnope/toml"),
            Some("khanhdocnope/toml".to_string())
        );
        assert_eq!(normalize_repo("invalid"), None);
    }

    #[test]
    fn pending_meta_validation_checks_file_and_version() {
        let tmp = TempDir::new().unwrap();
        let data_dir = tmp.path();
        std::fs::create_dir_all(update_dir(data_dir)).unwrap();

        let staged = staged_exe_path(data_dir);
        std::fs::write(&staged, b"MZ\x90\x00dummy_exe_payload").unwrap();

        let meta = PendingAppUpdate {
            version: "99.0.0".to_string(),
            tag_name: "v99.0.0".to_string(),
            release_url: None,
            release_notes: None,
            asset_name: "mangadl.exe".to_string(),
            sha256: None,
            downloaded_at: 123,
            downloaded_bytes: 21,
            staged_path: staged.to_string_lossy().into_owned(),
            target_exe: "C:\\MangaDL\\mangadl.exe".to_string(),
        };
        std::fs::write(
            pending_meta_path(data_dir),
            serde_json::to_string(&meta).unwrap(),
        )
        .unwrap();

        let loaded = read_pending_meta(data_dir).unwrap();
        assert_eq!(loaded.version, "99.0.0");

        clear_pending_files(data_dir);
        assert!(read_pending_meta(data_dir).is_none());
    }
}
