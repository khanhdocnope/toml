use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

pub const APP_VERSION: &str = "0.1.11";
pub const DEFAULT_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/136.0.0.0 Safari/537.36";

#[derive(Debug, Clone)]
pub struct AppPaths {
    pub base_dir: PathBuf,
    pub download_dir: PathBuf,
    pub data_dir: PathBuf,
    pub cookies_dir: PathBuf,
    pub thumbs_dir: PathBuf,
    pub logs_dir: PathBuf,
    pub db_path: PathBuf,
}

impl AppPaths {
    pub fn from_env() -> Self {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf));
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let base_dir = std::env::var_os("MANGADL_BASE_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                // In dev/test runs inside repo, cwd is the repo root; in packaged binary next to exe
                if cwd.join("app").join("static").is_dir() || cwd.join("rust").is_dir() {
                    cwd
                } else {
                    exe_dir.unwrap_or(cwd)
                }
            });

        let download_dir = std::env::var_os("DOWNLOAD_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| base_dir.join("downloads"));
        let data_dir = std::env::var_os("DATA_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| base_dir.join("data"));
        let cookies_dir = data_dir.join("cookies");
        let thumbs_dir = data_dir.join("thumbs");
        let logs_dir = data_dir.join("logs");
        let db_path = std::env::var_os("DB_PATH")
            .map(PathBuf::from)
            .unwrap_or_else(|| data_dir.join("mangadl.db"));

        Self {
            base_dir,
            download_dir,
            data_dir,
            cookies_dir,
            thumbs_dir,
            logs_dir,
            db_path,
        }
    }

    pub fn ensure_dirs(&self) -> std::io::Result<()> {
        for dir in [
            &self.download_dir,
            &self.data_dir,
            &self.cookies_dir,
            &self.thumbs_dir,
            &self.logs_dir,
        ] {
            std::fs::create_dir_all(dir)?;
        }
        Ok(())
    }
}

pub fn default_settings(download_dir: &Path) -> Map<String, Value> {
    let mut map = Map::new();
    map.insert(
        "download_dir".to_string(),
        Value::String(download_dir.to_string_lossy().into_owned()),
    );
    map.insert("max_parallel_chapters".to_string(), json!(2));
    map.insert("max_parallel_images".to_string(), json!(4));
    map.insert("max_connections_per_domain".to_string(), json!(6));
    map.insert("site_max_connections".to_string(), json!(2));
    map.insert("request_delay_min_ms".to_string(), json!(200));
    map.insert("request_delay_max_ms".to_string(), json!(600));
    map.insert("playwright_max_pages".to_string(), json!(2));
    map.insert("max_retries".to_string(), json!(3));
    map.insert("default_formats".to_string(), json!(["cbz"]));
    map.insert("keep_original_images".to_string(), json!(true));
    map.insert("min_image_width".to_string(), json!(300));
    map.insert("min_image_bytes".to_string(), json!(30720));
    map.insert("min_image_area".to_string(), json!(90000));
    map.insert("dedupe_manga".to_string(), json!(true));
    map.insert("allow_private_hosts".to_string(), json!(false));
    map.insert("keep_add_scan_state".to_string(), json!(false));
    map.insert("theme".to_string(), json!("system"));
    map.insert("ui_manifest_url".to_string(), json!("https://github.com/khanhdocnope/toml/releases/download/ui-latest/ui-manifest.json"));
    map.insert("ui_auto_sync".to_string(), json!(true));
    map.insert("app_auto_update".to_string(), json!(true));
    map.insert("app_update_repo".to_string(), json!("khanhdocnope/toml"));
    map
}
