use crate::events::EventBus;
use base64::Engine;
use chrono::Utc;
use futures_util::future::join_all;
use mangadl_browser::{CdpBrowserBackend, CdpPool, download_via_browser};
use mangadl_cookies::CookieStore;
use mangadl_core::config::default_settings;
use mangadl_core::errors::{AppError, ErrorCode};
use mangadl_core::{
    AdaptiveHostLimiter, AppPaths, DEFAULT_USER_AGENT, host_port_key, make_chapter_slug,
    parse_retry_after, slugify_vi,
};
use mangadl_db::{Database, ExportRow, ImagePatch, ImageRow, JobPatch, JobRow, Patch};
use mangadl_extractors::candidates::{collect_observed_cdn_hosts, rewrite_url_host};
use mangadl_extractors::http::{build_http_client, header_map_from_pairs};
use mangadl_extractors::{
    BrowserBackend, ExtractorContext, build_cookie_header_for_url, clean_site_name,
    fetch_chapter_pages, fetch_gallery_page_image,
};
use mangadl_media::exporter::{ComicInfo, export_chapter};
use mangadl_media::validate::{check_disk_space, generate_thumbnail, validate_image_bytes, write_bytes_atomic};
use rand::Rng;
use reqwest::header::{COOKIE, HeaderValue, REFERER};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Mutex, Notify, Semaphore};
use tokio_util::sync::CancellationToken;
use url::Url;

const IMAGE_EXTS: &[&str] = &[".jpg", ".jpeg", ".png", ".webp", ".avif", ".gif", ".bmp"];
const GALLERY_FALLBACK_EXTS: &[&str] = &[".jpg", ".png", ".webp", ".jpeg"];
const GALLERY_PAGE_PREFIX: &str = "gallery-page:";

#[derive(Debug, Clone, Deserialize)]
pub struct CreateJobsInput {
    pub series_title: String,
    pub series_url: String,
    pub chapters: Vec<Value>,
    pub export_formats: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SeriesMetadataInput {
    pub cover_url: Option<String>,
    pub author: Option<String>,
    pub description: Option<String>,
    pub cover_updated: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct EnrichedJob {
    #[serde(flatten)]
    pub job: JobRow,
    pub exports: Vec<ExportRow>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobLogEntry {
    pub job_id: i64,
    pub level: String,
    pub message: String,
    pub time: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct JobImageView {
    #[serde(flatten)]
    pub image: ImageRow,
    pub thumb_url: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct JobDetail {
    #[serde(flatten)]
    pub job: JobRow,
    pub images: Vec<JobImageView>,
    pub exports: Vec<ExportRow>,
    pub logs: Vec<JobLogEntry>,
}

fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Micros, true)
}

fn parse_chapter_number(val: Option<&Value>) -> (Option<f64>, String) {
    let Some(v) = val else {
        return (None, String::new());
    };
    if v.is_null() {
        return (None, String::new());
    }
    if let Some(f) = v.as_f64() {
        return (Some(f), v.to_string());
    }
    let text = v
        .as_str()
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| v.to_string());
    if text.is_empty() {
        return (None, String::new());
    }
    (text.parse::<f64>().ok(), text)
}

fn alternate_ext_urls(img_url: &str) -> Vec<String> {
    let Ok(mut parsed) = Url::parse(img_url) else {
        return Vec::new();
    };
    let path = parsed.path().to_string();
    let Some((stem, ext)) = path.rsplit_once('.') else {
        return Vec::new();
    };
    let dot_ext = format!(".{}", ext.to_ascii_lowercase());
    if !IMAGE_EXTS.contains(&dot_ext.as_str()) {
        return Vec::new();
    }
    let mut out = Vec::new();
    for cand in GALLERY_FALLBACK_EXTS {
        if *cand != dot_ext {
            parsed.set_path(&format!("{stem}{cand}"));
            out.push(parsed.to_string());
        }
    }
    out
}

fn path_size(path: &Path) -> u64 {
    if path.is_file() {
        return path.metadata().map(|m| m.len()).unwrap_or(0);
    }
    if path.is_dir() {
        let mut sum = 0u64;
        if let Ok(rd) = std::fs::read_dir(path) {
            for e in rd.flatten() {
                sum += path_size(&e.path());
            }
        }
        return sum;
    }
    0
}

fn find_existing_page_file(chapter_folder: &Path, idx: i64) -> Option<PathBuf> {
    if !chapter_folder.is_dir() {
        return None;
    }
    let prefix = format!("{idx:04}.");
    for ext in IMAGE_EXTS {
        let p = chapter_folder.join(format!("{idx:04}{ext}"));
        if p.is_file() {
            return Some(p);
        }
    }
    if let Ok(rd) = std::fs::read_dir(chapter_folder) {
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_file()
                && let Some(name) = p.file_name().and_then(|s| s.to_str())
                && name.starts_with(&prefix)
                && !name.ends_with(".part")
            {
                return Some(p);
            }
        }
    }
    None
}

#[derive(Clone)]
pub struct DownloaderService {
    pub paths: AppPaths,
    pub db: Database,
    pub cookies: CookieStore,
    pub browser_pool: CdpPool,
    pub event_bus: EventBus,
    pub base_backoff_sec: f64,
    inner: Arc<ServiceInner>,
}

struct ServiceInner {
    running: Mutex<bool>,
    stop_tok: Mutex<CancellationToken>,
    wake: Notify,
    active_jobs: Mutex<HashMap<i64, CancellationToken>>,
    paused_jobs: Mutex<HashSet<i64>>,
    cancelled_jobs: Mutex<HashSet<i64>>,
    host_limiter: Arc<AdaptiveHostLimiter>,
    custom_backend: Mutex<Option<Arc<dyn BrowserBackend>>>,
    job_logs: Mutex<HashMap<i64, Vec<JobLogEntry>>>,
}

impl DownloaderService {
    pub fn new(
        paths: AppPaths,
        db: Database,
        cookies: CookieStore,
        browser_pool: CdpPool,
    ) -> Self {
        Self {
            paths,
            db,
            cookies,
            browser_pool,
            event_bus: EventBus::default(),
            base_backoff_sec: 1.0,
            inner: Arc::new(ServiceInner {
                running: Mutex::new(false),
                stop_tok: Mutex::new(CancellationToken::new()),
                wake: Notify::new(),
                active_jobs: Mutex::new(HashMap::new()),
                paused_jobs: Mutex::new(HashSet::new()),
                cancelled_jobs: Mutex::new(HashSet::new()),
                host_limiter: Arc::new(AdaptiveHostLimiter::new()),
                custom_backend: Mutex::new(None),
                job_logs: Mutex::new(HashMap::new()),
            }),
        }
    }

    pub async fn set_browser_backend(&self, backend: Arc<dyn BrowserBackend>) {
        *self.inner.custom_backend.lock().await = Some(backend);
    }

    async fn resolve_browser_backend(&self, allow_private: bool) -> Arc<dyn BrowserBackend> {
        if let Some(custom) = self.inner.custom_backend.lock().await.clone() {
            return custom;
        }
        Arc::new(CdpBrowserBackend::new(self.browser_pool.clone(), allow_private))
    }

    pub async fn start(&self) {
        {
            let mut r = self.inner.running.lock().await;
            if *r {
                return;
            }
            *r = true;
            *self.inner.stop_tok.lock().await = CancellationToken::new();
        }
        let settings = self.get_settings().await;
        let max_pw = settings
            .get("playwright_max_pages")
            .and_then(|v| v.as_u64())
            .unwrap_or(2) as usize;
        self.browser_pool.set_max_pages(max_pw);
        let _ = self.db.reset_interrupted_jobs().await;

        let svc = self.clone();
        tokio::spawn(async move {
            svc.dispatcher_loop().await;
        });
    }

    pub async fn stop(&self) {
        {
            *self.inner.running.lock().await = false;
            self.inner.stop_tok.lock().await.cancel();
        }
        let active: Vec<CancellationToken> = {
            let mut guard = self.inner.active_jobs.lock().await;
            guard.drain().map(|(_, t)| t).collect()
        };
        for t in active {
            t.cancel();
        }
        self.inner.wake.notify_waiters();
        self.browser_pool.close().await;
    }

    pub fn wake_dispatcher(&self) {
        self.inner.wake.notify_one();
    }

    async fn get_settings(&self) -> Map<String, Value> {
        self.db
            .get_all_settings()
            .await
            .unwrap_or_else(|_| default_settings(&self.paths.download_dir))
    }

    async fn log_job(&self, job_id: i64, level: &str, message: impl Into<String>) {
        let entry = JobLogEntry {
            job_id,
            level: level.to_string(),
            message: message.into(),
            time: now_iso(),
        };
        {
            let mut guard = self.inner.job_logs.lock().await;
            let buf = guard.entry(job_id).or_default();
            buf.push(entry.clone());
            if buf.len() > 200 {
                let excess = buf.len() - 200;
                buf.drain(..excess);
            }
        }
        let logs_dir = self.paths.logs_dir.clone();
        let entry_disk = entry.clone();
        let _ = tokio::task::spawn_blocking(move || {
            use std::io::Write;
            let _ = std::fs::create_dir_all(&logs_dir);
            let job_log_path = logs_dir.join(format!("job-{}.log", entry_disk.job_id));
            if let Ok(json_line) = serde_json::to_string(&entry_disk)
                && let Ok(mut f) = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&job_log_path)
            {
                let _ = writeln!(f, "{json_line}");
            }
            let app_log_path = logs_dir.join("app.log");
            if let Ok(meta) = std::fs::metadata(&app_log_path)
                && meta.len() > 5 * 1024 * 1024
            {
                let _ = std::fs::rename(&app_log_path, logs_dir.join("app.log.1"));
            }
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&app_log_path)
            {
                let _ = writeln!(
                    f,
                    "[{}] [{}] [job#{}] {}",
                    entry_disk.time,
                    entry_disk.level.to_ascii_uppercase(),
                    entry_disk.job_id,
                    entry_disk.message
                );
            }
        })
        .await;
        self.event_bus
            .emit("log", serde_json::to_value(&entry).unwrap_or(Value::Null));
    }

    async fn get_job_logs(&self, job_id: i64) -> Vec<JobLogEntry> {
        let mem = self
            .inner
            .job_logs
            .lock()
            .await
            .get(&job_id)
            .cloned()
            .unwrap_or_default();
        if !mem.is_empty() {
            return mem;
        }
        let job_log_path = self.paths.logs_dir.join(format!("job-{job_id}.log"));
        tokio::task::spawn_blocking(move || {
            let Ok(raw) = std::fs::read_to_string(&job_log_path) else {
                return Vec::new();
            };
            let mut entries: Vec<JobLogEntry> = raw
                .lines()
                .filter_map(|line| serde_json::from_str::<JobLogEntry>(line).ok())
                .collect();
            if entries.len() > 200 {
                let excess = entries.len() - 200;
                entries.drain(..excess);
            }
            entries
        })
        .await
        .unwrap_or_default()
    }

    async fn enrich_job(&self, job: Option<JobRow>) -> Option<EnrichedJob> {
        let j = job?;
        let exports = self.db.get_job_exports(j.id).await.unwrap_or_default();
        Some(EnrichedJob { job: j, exports })
    }

    async fn emit_job(&self, enriched: &EnrichedJob, force: bool) {
        if let Ok(val) = serde_json::to_value(enriched) {
            self.event_bus.emit_job_updated(enriched.job.id, val, force);
        }
    }

    async fn dispatcher_loop(&self) {
        let stop_tok = self.inner.stop_tok.lock().await.clone();
        loop {
            if !*self.inner.running.lock().await || stop_tok.is_cancelled() {
                break;
            }
            let settings = self.get_settings().await;
            let max_chapters = settings
                .get("max_parallel_chapters")
                .and_then(|v| v.as_u64())
                .unwrap_or(2)
                .max(1) as usize;

            let active_count = self.inner.active_jobs.lock().await.len();
            let mut slots = max_chapters.saturating_sub(active_count);
            if slots > 0
                && let Ok(queued) = self.db.list_jobs(Some("queued".to_string()), 50, 0).await
            {
                for job in queued {
                    if slots == 0 {
                        break;
                    }
                    let jid = job.id;
                    if self.inner.paused_jobs.lock().await.contains(&jid)
                        || self.inner.cancelled_jobs.lock().await.contains(&jid)
                    {
                        continue;
                    }
                    let tok = stop_tok.child_token();
                    {
                        let mut active = self.inner.active_jobs.lock().await;
                        if active.contains_key(&jid) {
                            continue;
                        }
                        active.insert(jid, tok.clone());
                    }
                    let svc = self.clone();
                    tokio::spawn(async move {
                        svc.run_job(jid, tok).await;
                        svc.inner.active_jobs.lock().await.remove(&jid);
                        svc.wake_dispatcher();
                    });
                    slots -= 1;
                }
            }

            tokio::select! {
                _ = stop_tok.cancelled() => break,
                _ = self.inner.wake.notified() => {},
                _ = tokio::time::sleep(Duration::from_secs(2)) => {},
            }
        }
    }

    pub async fn create_batch_jobs(&self, input: CreateJobsInput) -> Result<Value, AppError> {
        self.create_batch_jobs_with_metadata(input, SeriesMetadataInput::default())
            .await
    }

    pub async fn create_batch_jobs_with_metadata(
        &self,
        input: CreateJobsInput,
        meta: SeriesMetadataInput,
    ) -> Result<Value, AppError> {
        let settings = self.get_settings().await;
        let formats: Vec<String> = input
            .export_formats
            .or_else(|| {
                settings
                    .get("default_formats")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|x| x.as_str().map(|s| s.trim().to_ascii_lowercase()))
                            .filter(|s| !s.is_empty())
                            .collect()
                    })
            })
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| vec!["cbz".to_string()]);

        let mut series_url = input.series_url.trim().to_string();
        if series_url.is_empty()
            && let Some(first) = input.chapters.first()
            && let Some(u) = first.get("url").and_then(|v| v.as_str())
        {
            series_url = u.trim().to_string();
        }
        let series_title = if input.series_title.trim().is_empty() {
            "Untitled".to_string()
        } else {
            input.series_title.trim().to_string()
        };
        let series_slug = slugify_vi(&series_title, 70);
        let domain = clean_site_name(&series_url);

        let dl_root = settings
            .get("download_dir")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| self.paths.download_dir.clone());
        let series_dir = dl_root.join(&series_slug);

        let series_cover_url = meta
            .cover_url
            .as_deref()
            .unwrap_or("")
            .trim()
            .to_string();
        let series_author = meta
            .author
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Unknown")
            .to_string();
        let series_description = meta
            .description
            .as_deref()
            .unwrap_or("")
            .trim()
            .to_string();

        if !series_cover_url.is_empty() || series_title != "Untitled" {
            if std::fs::create_dir_all(&series_dir).is_ok() {
                let meta_file = series_dir.join("metadata.json");
                let mut meta_payload: Map<String, Value> = if meta_file.is_file() {
                    std::fs::read_to_string(&meta_file)
                        .ok()
                        .and_then(|raw| serde_json::from_str(&raw).ok())
                        .unwrap_or_default()
                } else {
                    Map::new()
                };
                meta_payload
                    .entry("id".to_string())
                    .or_insert_with(|| Value::String(series_slug.clone()));
                let has_existing_title = meta_payload
                    .get("title")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.trim().is_empty() && s.trim() != "Untitled");
                if !has_existing_title {
                    meta_payload.insert("title".to_string(), Value::String(series_title.clone()));
                }
                if series_author != "Unknown" || !meta_payload.contains_key("author") {
                    meta_payload.insert("author".to_string(), Value::String(series_author));
                }
                if !series_description.is_empty() || !meta_payload.contains_key("description") {
                    meta_payload.insert(
                        "description".to_string(),
                        Value::String(series_description),
                    );
                }
                let has_existing_cover = meta_payload
                    .get("cover_url")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.trim().is_empty());
                if !has_existing_cover && !series_cover_url.is_empty() && !series_cover_url.starts_with("data:") {
                    meta_payload.insert(
                        "cover_url".to_string(),
                        Value::String(series_cover_url.clone()),
                    );
                }
                meta_payload
                    .entry("source".to_string())
                    .or_insert_with(|| Value::String(domain.clone()));
                meta_payload
                    .entry("url".to_string())
                    .or_insert_with(|| Value::String(series_url.clone()));
                if let Ok(serialized) = serde_json::to_string_pretty(&Value::Object(meta_payload)) {
                    let _ = std::fs::write(&meta_file, serialized);
                }
                if !series_cover_url.is_empty() {
                    let _ = mangadl_library::save_cover_from_source(
                        &series_dir,
                        &series_cover_url,
                        &series_url,
                        meta.cover_updated,
                    )
                    .await;
                }
            }
        }

        let db_url = if series_url.is_empty() {
            format!("series://{series_slug}")
        } else {
            series_url
        };
        let series_id = self
            .db
            .upsert_series(db_url, domain, series_title.clone(), series_slug.clone())
            .await
            .map_err(|e| AppError::new(ErrorCode::Network).with_detail(e.to_string()))?;
        let batch_id = self
            .db
            .create_batch(Some(series_id), formats)
            .await
            .map_err(|e| AppError::new(ErrorCode::Network).with_detail(e.to_string()))?;

        let mut created_jobs = Vec::new();
        let mut job_ids = Vec::new();

        for ch in &input.chapters {
            let Some(ch_url) = ch.get("url").and_then(|v| v.as_str()).map(str::trim) else {
                continue;
            };
            if ch_url.is_empty() {
                continue;
            }
            let ch_title = ch
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let (ch_num_f, ch_num_s) =
                parse_chapter_number(ch.get("chapter_number").or_else(|| ch.get("number")));
            let ch_slug = ch
                .get("slug")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| {
                    make_chapter_slug(
                        if ch_num_s.is_empty() { None } else { Some(&ch_num_s) },
                        if ch_title.is_empty() { None } else { Some(&ch_title) },
                        120,
                    )
                });
            let reading_mode = ch.get("reading_mode").and_then(|v| v.as_str()).map(str::to_string);
            let title_arg = if ch_title.is_empty() { ch_slug.clone() } else { ch_title.clone() };
            let out_dir_str = series_dir.to_string_lossy().into_owned();

            let jid = self
                .db
                .create_job(
                    Some(batch_id),
                    Some(series_id),
                    ch_url.to_string(),
                    Some(title_arg),
                    ch_num_f,
                    Some(ch_slug),
                    "queued".to_string(),
                    None,
                    reading_mode,
                    Some(out_dir_str),
                    None,
                )
                .await
                .map_err(|e| AppError::new(ErrorCode::Network).with_detail(e.to_string()))?;

            if let Some(enriched) = self.enrich_job(self.db.get_job(jid).await.ok().flatten()).await {
                if let Ok(v) = serde_json::to_value(&enriched) {
                    self.event_bus.emit("job.created", v);
                }
                job_ids.push(jid);
                created_jobs.push(enriched);
            }
        }

        self.wake_dispatcher();

        Ok(json!({
            "batch_id": batch_id,
            "series_id": series_id,
            "job_ids": job_ids,
            "jobs": created_jobs,
        }))
    }

    pub async fn list_jobs_enriched(
        &self,
        status: Option<&str>,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<EnrichedJob>, AppError> {
        let jobs = self
            .db
            .list_jobs(status.map(str::to_string), limit, offset)
            .await
            .map_err(|e| AppError::new(ErrorCode::Network).with_detail(e.to_string()))?;
        let mut out = Vec::with_capacity(jobs.len());
        for j in jobs {
            let exports = self.db.get_job_exports(j.id).await.unwrap_or_default();
            out.push(EnrichedJob { job: j, exports });
        }
        Ok(out)
    }

    pub async fn get_job_detail(
        &self,
        job_id: i64,
        limit: i64,
        offset: i64,
    ) -> Result<Option<JobDetail>, AppError> {
        let Some(job) = self
            .db
            .get_job(job_id)
            .await
            .map_err(|e| AppError::new(ErrorCode::Network).with_detail(e.to_string()))?
        else {
            return Ok(None);
        };
        let images_raw = self
            .db
            .get_job_images(job_id, limit, offset)
            .await
            .unwrap_or_default();
        let images = images_raw
            .into_iter()
            .map(|img| {
                let thumb = if img.status == "done" {
                    Some(format!("/api/thumbs/{job_id}/{}", img.idx))
                } else {
                    None
                };
                JobImageView {
                    image: img,
                    thumb_url: thumb,
                }
            })
            .collect();
        let exports = self.db.get_job_exports(job_id).await.unwrap_or_default();
        let logs = self.get_job_logs(job_id).await;
        Ok(Some(JobDetail {
            job,
            images,
            exports,
            logs,
        }))
    }

    pub async fn pause_job(&self, job_id: i64) -> Option<EnrichedJob> {
        let existing = self.db.get_job(job_id).await.ok().flatten()?;
        let _ = existing;
        self.inner.paused_jobs.lock().await.insert(job_id);
        if let Some(tok) = self.inner.active_jobs.lock().await.get(&job_id) {
            tok.cancel();
        }
        let updated = self
            .db
            .update_job(
                job_id,
                JobPatch {
                    status: Some("paused".into()),
                    ..Default::default()
                },
            )
            .await
            .ok()
            .flatten();
        let enriched = self.enrich_job(updated).await;
        if let Some(ref e) = enriched {
            self.log_job(job_id, "info", "Đã tạm dừng tác vụ.").await;
            self.emit_job(e, true).await;
        }
        enriched
    }

    pub async fn resume_job(&self, job_id: i64) -> Option<EnrichedJob> {
        self.db.get_job(job_id).await.ok().flatten()?;
        self.inner.paused_jobs.lock().await.remove(&job_id);
        self.inner.cancelled_jobs.lock().await.remove(&job_id);
        let updated = self
            .db
            .update_job(
                job_id,
                JobPatch {
                    status: Some("queued".into()),
                    error_code: Patch::Null,
                    error_message: Patch::Null,
                    ..Default::default()
                },
            )
            .await
            .ok()
            .flatten();
        let enriched = self.enrich_job(updated).await;
        if let Some(ref e) = enriched {
            self.log_job(job_id, "info", "Đã đưa tác vụ vào lại hàng đợi.")
                .await;
            self.emit_job(e, true).await;
        }
        self.wake_dispatcher();
        enriched
    }

    pub async fn cancel_job(&self, job_id: i64) -> Option<EnrichedJob> {
        self.db.get_job(job_id).await.ok().flatten()?;
        self.inner.cancelled_jobs.lock().await.insert(job_id);
        self.inner.paused_jobs.lock().await.remove(&job_id);
        if let Some(tok) = self.inner.active_jobs.lock().await.get(&job_id) {
            tok.cancel();
        }
        let updated = self
            .db
            .update_job(
                job_id,
                JobPatch {
                    status: Some("cancelled".into()),
                    finished_at: Patch::Set(now_iso()),
                    ..Default::default()
                },
            )
            .await
            .ok()
            .flatten();
        let enriched = self.enrich_job(updated).await;
        if let Some(ref e) = enriched {
            self.log_job(job_id, "warn", "Đã huỷ tác vụ.").await;
            self.emit_job(e, true).await;
        }
        enriched
    }

    pub async fn pause_all(&self) -> usize {
        let jobs = self
            .db
            .list_jobs(Some("queued,resolving,downloading,exporting".to_string()), 500, 0)
            .await
            .unwrap_or_default();
        let mut count = 0usize;
        for j in jobs {
            if self.pause_job(j.id).await.is_some() {
                count += 1;
            }
        }
        count
    }

    pub async fn retry_job(&self, job_id: i64) -> Option<EnrichedJob> {
        self.db.get_job(job_id).await.ok().flatten()?;
        self.inner.paused_jobs.lock().await.remove(&job_id);
        self.inner.cancelled_jobs.lock().await.remove(&job_id);
        let updated = self
            .db
            .update_job(
                job_id,
                JobPatch {
                    status: Some("queued".into()),
                    error_code: Patch::Null,
                    error_message: Patch::Null,
                    finished_at: Patch::Null,
                    ..Default::default()
                },
            )
            .await
            .ok()
            .flatten();
        let enriched = self.enrich_job(updated).await;
        if let Some(ref e) = enriched {
            self.log_job(job_id, "info", "Đang thử lại toàn bộ chapter.")
                .await;
            self.emit_job(e, true).await;
        }
        self.wake_dispatcher();
        enriched
    }

    pub async fn retry_failed_images(&self, job_id: i64) -> Option<EnrichedJob> {
        self.db.get_job(job_id).await.ok().flatten()?;
        let failed = self.db.get_failed_images(job_id).await.unwrap_or_default();
        for img in &failed {
            let _ = self
                .db
                .update_image(
                    job_id,
                    img.idx,
                    ImagePatch {
                        status: Some("pending".into()),
                        error_code: Patch::Null,
                        error_message: Patch::Null,
                        ..Default::default()
                    },
                )
                .await;
        }
        self.inner.paused_jobs.lock().await.remove(&job_id);
        self.inner.cancelled_jobs.lock().await.remove(&job_id);
        let updated = self
            .db
            .update_job(
                job_id,
                JobPatch {
                    status: Some("queued".into()),
                    failed_images: Some(0),
                    error_code: Patch::Null,
                    error_message: Patch::Null,
                    finished_at: Patch::Null,
                    ..Default::default()
                },
            )
            .await
            .ok()
            .flatten();
        let enriched = self.enrich_job(updated).await;
        if let Some(ref e) = enriched {
            self.log_job(
                job_id,
                "info",
                format!("Đưa {} ảnh lỗi vào hàng đợi tải lại.", failed.len()),
            )
            .await;
            self.emit_job(e, true).await;
        }
        self.wake_dispatcher();
        enriched
    }

    pub async fn export_job(
        &self,
        job_id: i64,
        formats: Vec<String>,
        force: bool,
    ) -> Result<Value, AppError> {
        let Some(job) = self.db.get_job(job_id).await.ok().flatten() else {
            return Err(AppError::new(ErrorCode::Http404)
                .with_message("Không tìm thấy tác vụ.")
                .with_http_status(404));
        };
        if job.status == "partial" && !force {
            return Err(AppError::new(ErrorCode::ExportFailed)
                .with_message("Chapter mới tải một phần ảnh.")
                .with_hint("Xác nhận force=true nếu vẫn muốn xuất các ảnh hiện có.")
                .with_http_status(422));
        }

        let settings = self.get_settings().await;
        let dl_root = settings
            .get("download_dir")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| self.paths.download_dir.clone());
        let series_dir = job
            .output_dir
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| dl_root.join(job.series_slug.as_deref().unwrap_or("untitled")));
        let (_, ch_num_s) = parse_chapter_number(job.chapter_number.as_ref());
        let ch_title = job.chapter_title.clone().unwrap_or_default();
        let ch_slug = job
            .chapter_slug
            .clone()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| make_chapter_slug(Some(&ch_num_s), Some(&ch_title), 120));
        let ch_folder = series_dir.join(&ch_slug);
        if !ch_folder.is_dir()
            || std::fs::read_dir(&ch_folder)
                .map(|mut rd| rd.next().is_none())
                .unwrap_or(true)
        {
            return Err(AppError::new(ErrorCode::ExportFailed)
                .with_message("Không còn ảnh gốc trong thư mục để xuất lại.")
                .with_hint("Hãy thử tải lại chapter nếu bạn đã xoá ảnh gốc.")
                .with_http_status(422));
        }

        let norm_formats: Vec<String> = formats
            .into_iter()
            .map(|f| f.trim().to_ascii_lowercase())
            .filter(|f| !f.is_empty())
            .collect();
        let final_formats = if norm_formats.is_empty() {
            vec!["cbz".to_string()]
        } else {
            norm_formats
        };
        let keep_orig = settings
            .get("keep_original_images")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);

        let ci = ComicInfo {
            series: job.series_title.clone().unwrap_or_else(|| "Untitled".into()),
            title: if ch_title.is_empty() { ch_slug.clone() } else { ch_title },
            number: ch_num_s,
            web: job.chapter_url.clone(),
            manga: "Yes".into(),
        };

        let ch_folder_c = ch_folder.clone();
        let series_dir_c = series_dir.clone();
        let ch_slug_c = ch_slug.clone();
        let formats_c = final_formats.clone();
        let res_map = tokio::task::spawn_blocking(move || {
            export_chapter(
                &ch_folder_c,
                &series_dir_c,
                &ch_slug_c,
                &formats_c,
                Some(&ci),
                keep_orig,
            )
        })
        .await
        .map_err(|e| AppError::new(ErrorCode::ExportFailed).with_detail(e.to_string()))??;

        let mut recorded = Vec::new();
        for (fmt, out_path) in res_map {
            let bytes = path_size(&out_path) as i64;
            let p_str = out_path.to_string_lossy().into_owned();
            let _ = self.db.record_export(job_id, fmt.clone(), p_str.clone(), bytes).await;
            let ev = json!({
                "job_id": job_id,
                "format": fmt,
                "path": p_str,
                "bytes": bytes,
            });
            self.event_bus.emit("export.done", ev.clone());
            recorded.push(ev);
        }

        Ok(json!({ "job_id": job_id, "exports": recorded }))
    }

    pub async fn delete_job(&self, job_id: i64, delete_files: bool) -> bool {
        let Some(job) = self.db.get_job(job_id).await.ok().flatten() else {
            return false;
        };
        self.inner.cancelled_jobs.lock().await.insert(job_id);
        if let Some(tok) = self.inner.active_jobs.lock().await.get(&job_id) {
            tok.cancel();
        }

        if delete_files
            && let (Some(series_dir_str), Some(ch_slug)) = (job.output_dir.as_deref(), job.chapter_slug.as_deref())
        {
            let series_dir = PathBuf::from(series_dir_str);
            let chap_dir = series_dir.join(ch_slug);
            if chap_dir.is_dir() {
                let _ = std::fs::remove_dir_all(&chap_dir);
            }
            let exports_dir = series_dir.join("_exports");
            if exports_dir.is_dir() {
                for ext in ["cbz", "zip", "pdf"] {
                    let _ = std::fs::remove_file(exports_dir.join(format!("{ch_slug}.{ext}")));
                }
                if std::fs::read_dir(&exports_dir)
                    .map(|mut rd| rd.next().is_none())
                    .unwrap_or(false)
                {
                    let _ = std::fs::remove_dir(&exports_dir);
                }
            }
            if series_dir.is_dir() {
                let mut has_remaining = false;
                if let Ok(rd) = std::fs::read_dir(&series_dir) {
                    for entry in rd.flatten() {
                        let p = entry.path();
                        let name = entry.file_name().to_string_lossy().into_owned();
                        if p.is_dir() && !name.starts_with('.') {
                            if name == "_exports" {
                                if std::fs::read_dir(&p).map(|mut r| r.next().is_some()).unwrap_or(true) {
                                    has_remaining = true;
                                    break;
                                }
                            } else {
                                has_remaining = true;
                                break;
                            }
                        } else if p.is_file() {
                            let low = name.to_ascii_lowercase();
                            if low.ends_with(".cbz") || low.ends_with(".zip") || low.ends_with(".pdf") {
                                has_remaining = true;
                                break;
                            }
                        }
                    }
                }
                if !has_remaining {
                    let _ = std::fs::remove_dir_all(&series_dir);
                }
            }
        }

        let thumbs_dir = self.paths.thumbs_dir.join(job_id.to_string());
        if thumbs_dir.exists() {
            let _ = std::fs::remove_dir_all(&thumbs_dir);
        }
        self.inner.job_logs.lock().await.remove(&job_id);
        let _ = std::fs::remove_file(self.paths.logs_dir.join(format!("job-{job_id}.log")));
        self.db.delete_job(job_id).await.unwrap_or(false)
    }

    async fn is_paused_or_cancelled(&self, job_id: i64, tok: &CancellationToken) -> Option<&'static str> {
        if self.inner.paused_jobs.lock().await.contains(&job_id) {
            return Some("paused");
        }
        if self.inner.cancelled_jobs.lock().await.contains(&job_id) || tok.is_cancelled() {
            return Some("cancelled");
        }
        None
    }

    async fn run_job(&self, job_id: i64, tok: CancellationToken) {
        let Some(mut job) = self.db.get_job(job_id).await.ok().flatten() else {
            return;
        };
        if self.is_paused_or_cancelled(job_id, &tok).await.is_some() {
            return;
        }

        let settings = self.get_settings().await;
        let allow_private = settings
            .get("allow_private_hosts")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let series_title = job.series_title.clone().unwrap_or_else(|| "Untitled".into());
        let series_slug = job
            .series_slug
            .clone()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| slugify_vi(&series_title, 100));
        let series_url = job
            .series_url
            .clone()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| job.chapter_url.clone());
        let chapter_url = job.chapter_url.clone();
        let chapter_title = job.chapter_title.clone().unwrap_or_else(|| "Chapter".into());
        let (_, ch_num_str) = parse_chapter_number(job.chapter_number.as_ref());
        let chapter_slug = job
            .chapter_slug
            .clone()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| make_chapter_slug(Some(&ch_num_str), Some(&chapter_title), 120));

        let dl_root = settings
            .get("download_dir")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| self.paths.download_dir.clone());
        let series_dir = job
            .output_dir
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| dl_root.join(&series_slug));
        let chapter_folder = series_dir.join(&chapter_slug);

        let min_w = settings.get("min_image_width").and_then(|v| v.as_u64()).unwrap_or(300) as u32;
        let min_b = settings.get("min_image_bytes").and_then(|v| v.as_u64()).unwrap_or(30720) as usize;
        let min_a = settings.get("min_image_area").and_then(|v| v.as_u64()).unwrap_or(90000);

        let step_res: Result<(), AppError> = async {
            check_disk_space(&series_dir, 50 * 1024 * 1024)?;
            let mut existing_images = self
                .db
                .get_job_images(job_id, 20000, 0)
                .await
                .unwrap_or_default();

            let mut req_headers = HashMap::new();
            req_headers.insert("User-Agent".into(), DEFAULT_USER_AGENT.into());
            req_headers.insert("Referer".into(), chapter_url.clone());
            req_headers.insert(
                "Accept".into(),
                "image/jpeg,image/png,image/gif,*/*;q=0.8".into(), // không xin webp/avif để CDN trả JPEG gốc
            );

            let mut reading_mode = job
                .reading_mode
                .clone()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "unknown".into());
            let mut mode = job
                .mode
                .clone()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "http".into());
            let mut allow_ext_fallback = false;
            let site_max_conn = settings
                .get("site_max_connections")
                .and_then(|v| v.as_u64())
                .unwrap_or(2)
                .max(1) as usize;
            let delay_min = settings
                .get("request_delay_min_ms")
                .and_then(|v| v.as_u64())
                .unwrap_or(200);
            let delay_max = settings
                .get("request_delay_max_ms")
                .and_then(|v| v.as_u64())
                .unwrap_or(600)
                .max(delay_min);

            let initial_cdn_hosts: Vec<String>;
            let mut initial_rolling_samples: Vec<Vec<String>> = Vec::new();
            let mut rolling_page_urls: Vec<String> = Vec::new();

            if existing_images.is_empty() {
                if let Some(updated) = self
                    .db
                    .update_job(
                        job_id,
                        JobPatch {
                            status: Some("resolving".into()),
                            started_at: Patch::Set(job.started_at.clone().unwrap_or_else(now_iso)),
                            error_code: Patch::Null,
                            error_message: Patch::Null,
                            ..Default::default()
                        },
                    )
                    .await
                    .ok()
                    .flatten()
                {
                    job = updated.clone();
                    if let Some(e) = self.enrich_job(Some(updated)).await {
                        self.emit_job(&e, true).await;
                    }
                }
                self.log_job(job_id, "info", format!("Đang phân tích trang ảnh: {chapter_url}"))
                    .await;

                let backend = self.resolve_browser_backend(allow_private).await;
                let ctx = ExtractorContext::new(self.cookies.clone(), allow_private)
                    .with_browser(backend)
                    .with_host_limiter(self.inner.host_limiter.clone(), site_max_conn)
                    .with_site_jitter(delay_min, delay_max)
                    .with_rolling_gallery(true);
                let chapter_pages = fetch_chapter_pages(&chapter_url, &ctx).await?;
                if chapter_pages.pages.is_empty() && chapter_pages.gallery_page_urls.is_empty() {
                    return Err(AppError::new(ErrorCode::NoImages)
                        .with_detail(format!("Không tìm thấy ảnh tại {chapter_url}")));
                }

                if !chapter_pages.reading_mode.is_empty() {
                    reading_mode = chapter_pages.reading_mode.clone();
                }
                if !chapter_pages.mode.is_empty() {
                    mode = chapter_pages.mode.clone();
                }
                allow_ext_fallback = chapter_pages.derived_gallery;
                initial_cdn_hosts = chapter_pages.cdn_hosts.clone();
                initial_rolling_samples = chapter_pages.resolved_page_samples.clone();
                rolling_page_urls = chapter_pages.gallery_page_urls.clone();

                let total_expected = chapter_pages
                    .total_expected_pages
                    .unwrap_or(chapter_pages.pages.len());
                let failed_set: std::collections::HashSet<usize> =
                    chapter_pages.failed_page_indices.iter().copied().collect();

                let db_images = if !rolling_page_urls.is_empty() {
                    self.log_job(
                        job_id,
                        "info",
                        format!(
                            "Phát hiện {} trang đọc (cuốn chiếu): giới hạn site {} luồng, giải quyết từng trang và tải ảnh ngay.",
                            rolling_page_urls.len(),
                            site_max_conn
                        ),
                    )
                    .await;
                    rolling_page_urls
                        .iter()
                        .enumerate()
                        .map(|(i, page_u)| {
                            chapter_pages
                                .pages
                                .get(i)
                                .filter(|s| !s.is_empty())
                                .cloned()
                                .unwrap_or_else(|| format!("{GALLERY_PAGE_PREFIX}{page_u}"))
                        })
                        .enumerate()
                        .map(|(i, url)| ((i + 1) as i64, url, "pending"))
                        .collect::<Vec<_>>()
                } else {
                    if allow_ext_fallback && chapter_pages.pages.len() > 1 {
                        self.log_job(
                            job_id,
                            "info",
                            format!(
                                "Đã suy diễn trực tiếp {} URL ảnh từ trang 1-2 ({} ..) để tải nhanh & giảm 429.",
                                chapter_pages.pages.len(),
                                chapter_pages.pages[0]
                            ),
                        )
                        .await;
                    } else if reading_mode == "paged" && chapter_pages.pages.len() > 1 {
                        self.log_job(
                            job_id,
                            "info",
                            format!(
                                "Đã quét xong {} trang đọc (chế độ paged theo từng URL /1/, /2/, ...).",
                                chapter_pages.pages.len()
                            ),
                        )
                        .await;
                    }
                    let mut db_images: Vec<(i64, String, &str)> = Vec::with_capacity(total_expected);
                    let mut resolved_iter = chapter_pages.pages.iter();
                    for idx in 1..=total_expected {
                        if failed_set.contains(&idx) {
                            db_images.push((idx as i64, format!("{GALLERY_PAGE_PREFIX}{idx}"), "failed"));
                        } else if let Some(url) = resolved_iter.next() {
                            db_images.push((idx as i64, url.clone(), "pending"));
                        } else {
                            // Hết ảnh đã resolve nhưng vẫn chưa hết trang dự kiến → đánh failed
                            db_images.push((idx as i64, format!("{GALLERY_PAGE_PREFIX}{idx}"), "failed"));
                        }
                    }
                    db_images
                };

                for (k, v) in chapter_pages.headers {
                    req_headers.insert(k, v);
                }

                let _ = self.db.replace_job_images_full(job_id, db_images).await;
                let out_str = series_dir.to_string_lossy().into_owned();
                if let Some(updated) = self
                    .db
                    .update_job(
                        job_id,
                        JobPatch {
                            mode: Patch::Set(mode),
                            reading_mode: Patch::Set(reading_mode.clone()),
                            output_dir: Patch::Set(out_str),
                            ..Default::default()
                        },
                    )
                    .await
                    .ok()
                    .flatten()
                {
                    job = updated;
                }
                existing_images = self.db.get_job_images(job_id, 20000, 0).await.unwrap_or_default();
            } else {
                let real_urls: Vec<String> = existing_images
                    .iter()
                    .filter(|r| !r.url.starts_with(GALLERY_PAGE_PREFIX))
                    .map(|r| r.url.clone())
                    .collect();
                initial_cdn_hosts = collect_observed_cdn_hosts(&real_urls);
                self.log_job(
                    job_id,
                    "info",
                    format!("Tiếp tục tải {} ảnh đã lưu.", existing_images.len()),
                )
                .await;
            }

            if let Some(why) = self.is_paused_or_cancelled(job_id, &tok).await {
                if why == "paused" {
                    self.mark_paused(job_id).await;
                } else {
                    self.mark_cancelled(job_id).await;
                }
                return Ok(());
            }

            let _ = std::fs::create_dir_all(&series_dir);
            let _ = std::fs::create_dir_all(&chapter_folder);
            let meta_file = series_dir.join("metadata.json");
            if !meta_file.exists() {
                let source = job
                    .series_domain
                    .clone()
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| clean_site_name(&series_url));
                let meta_payload = json!({
                    "id": series_slug,
                    "title": series_title,
                    "author": "Unknown",
                    "description": "",
                    "source": source,
                    "url": series_url,
                    "reading_mode": reading_mode,
                });
                if let Ok(s) = serde_json::to_string_pretty(&meta_payload) {
                    let _ = tokio::fs::write(&meta_file, s).await;
                }
            }

            if let Some(updated) = self
                .db
                .update_job(
                    job_id,
                    JobPatch {
                        status: Some("downloading".into()),
                        started_at: Patch::Set(job.started_at.clone().unwrap_or_else(now_iso)),
                        ..Default::default()
                    },
                )
                .await
                .ok()
                .flatten()
            {
                job = updated.clone();
                if let Some(e) = self.enrich_job(Some(updated)).await {
                    self.emit_job(&e, true).await;
                }
            }

            let max_parallel_images = settings
                .get("max_parallel_images")
                .and_then(|v| v.as_u64())
                .unwrap_or(4)
                .max(1) as usize;
            let image_sem = Arc::new(Semaphore::new(max_parallel_images));
            let counter_lock = Arc::new(Mutex::new(()));
            let done_count = Arc::new(Mutex::new(0i64));
            let failed_count = Arc::new(Mutex::new(0i64));
            let first_error: Arc<Mutex<Option<(String, String)>>> = Arc::new(Mutex::new(None));
            let dedupe_enabled = settings
                .get("dedupe_manga")
                .and_then(|v| v.as_bool())
                .unwrap_or(true)
                && reading_mode == "paged";
            let seen_hashes = Arc::new(Mutex::new(HashSet::<String>::new()));
            let mut pending_rows = Vec::new();

            for row in existing_images {
                if row.status == "done"
                    && let Some(p_str) = &row.path
                {
                    let p = PathBuf::from(p_str);
                    if p.is_file() && p.metadata().map(|m| m.len() > 0).unwrap_or(false) {
                        *done_count.lock().await += 1;
                        if let Some(h) = &row.sha256 {
                            seen_hashes.lock().await.insert(h.clone());
                        }
                        let thumb_path = self.paths.thumbs_dir.join(job_id.to_string()).join(format!("{}.jpg", row.idx));
                        if !thumb_path.exists() {
                            let _ = tokio::task::spawn_blocking(move || generate_thumbnail(&p, &thumb_path, 240)).await;
                        }
                        continue;
                    }
                }
                if row.status == "skipped" {
                    continue;
                }
                if row.status != "done"
                    && let Some(disk_match) = find_existing_page_file(&chapter_folder, row.idx)
                    && disk_match.metadata().map(|m| m.len() > 0).unwrap_or(false)
                    && let Ok(raw_bytes) = tokio::fs::read(&disk_match).await
                    && let Ok(val) = validate_image_bytes(&raw_bytes, &reading_mode, min_w, min_b, min_a)
                {
                    let thumb_path = self.paths.thumbs_dir.join(job_id.to_string()).join(format!("{}.jpg", row.idx));
                    if !thumb_path.exists() {
                        let dm = disk_match.clone();
                        let _ = tokio::task::spawn_blocking(move || generate_thumbnail(&dm, &thumb_path, 240)).await;
                    }
                    let _ = self
                        .db
                        .update_image(
                            job_id,
                            row.idx,
                            ImagePatch {
                                status: Some("done".into()),
                                path: Patch::Set(disk_match.to_string_lossy().into_owned()),
                                sha256: Patch::Set(val.sha256.clone()),
                                width: Patch::Set(val.width as i64),
                                height: Patch::Set(val.height as i64),
                                bytes: Patch::Set(val.bytes as i64),
                                error_code: Patch::Null,
                                error_message: Patch::Null,
                                ..Default::default()
                            },
                        )
                        .await;
                    seen_hashes.lock().await.insert(val.sha256);
                    *done_count.lock().await += 1;
                    continue;
                }
                pending_rows.push(row);
            }

            let init_done = *done_count.lock().await;
            let _ = self
                .db
                .update_job(
                    job_id,
                    JobPatch {
                        done_images: Some(init_done),
                        failed_images: Some(0),
                        ..Default::default()
                    },
                )
                .await;

            let client = build_http_client(allow_private)?;
            let cdn_hosts = Arc::new(Mutex::new(initial_cdn_hosts));
            let rolling_samples = Arc::new(Mutex::new(initial_rolling_samples));
            let rolling_backend = self.resolve_browser_backend(allow_private).await;
            let rolling_aborted = Arc::new(AtomicBool::new(false));
            let rolling_ctx = ExtractorContext::new(self.cookies.clone(), allow_private)
                .with_browser(rolling_backend)
                .with_host_limiter(self.inner.host_limiter.clone(), site_max_conn)
                .with_site_jitter(delay_min, delay_max)
                .with_cancel_flag(rolling_aborted.clone());
            let is_rolling_job = !rolling_page_urls.is_empty();
            let rolling_page_urls = Arc::new(rolling_page_urls);
            let rolling_streak = Arc::new(AtomicUsize::new(0));
            let rolling_tok = tok.child_token();
            let rolling_abort_reason: Arc<Mutex<Option<(String, String)>>> = Arc::new(Mutex::new(None));

            let futs = pending_rows.into_iter().map(|row| {
                let svc = self.clone();
                let client = client.clone();
                let image_sem = image_sem.clone();
                let counter_lock = counter_lock.clone();
                let done_count = done_count.clone();
                let failed_count = failed_count.clone();
                let first_error = first_error.clone();
                let seen_hashes = seen_hashes.clone();
                let chapter_url = chapter_url.clone();
                let chapter_folder = chapter_folder.clone();
                let req_headers = req_headers.clone();
                let reading_mode = reading_mode.clone();
                let settings = settings.clone();
                let tok = tok.clone();
                let rolling_tok = rolling_tok.clone();
                let cdn_hosts = cdn_hosts.clone();
                let rolling_samples = rolling_samples.clone();
                let rolling_ctx = rolling_ctx.clone();
                let rolling_page_urls = rolling_page_urls.clone();
                let rolling_streak = rolling_streak.clone();
                let rolling_aborted = rolling_aborted.clone();
                let rolling_abort_reason = rolling_abort_reason.clone();

                async move {
                    let mut target_url = row.url.clone();
                    let is_rolling_row = is_rolling_job && target_url.starts_with(GALLERY_PAGE_PREFIX);
                    let permit_opt = if is_rolling_row {
                        tokio::select! {
                            biased;
                            _ = rolling_tok.cancelled() => None,
                            res = image_sem.acquire() => res.ok(),
                        }
                    } else {
                        image_sem.acquire().await.ok()
                    };
                    let Some(_permit) = permit_opt else {
                        if is_rolling_row && rolling_aborted.load(Ordering::Relaxed) {
                            let (acode, amsg) = rolling_abort_reason
                                .lock()
                                .await
                                .clone()
                                .unwrap_or_else(|| (
                                    "HTTP_403".into(),
                                    "Đã ngắt sớm chế độ cuốn chiếu do lỗi/trùng ảnh liên tiếp.".into(),
                                ));
                            let outcome = svc
                                .fail_image(job_id, row.idx, row.attempts, &acode, &amsg)
                                .await;
                            let _guard = counter_lock.lock().await;
                            if let ImageOutcome::Failed(code, msg) = outcome {
                                *failed_count.lock().await += 1;
                                let mut fe = first_error.lock().await;
                                if fe.is_none() {
                                    *fe = Some((code, msg));
                                }
                            }
                        }
                        return;
                    };
                    if svc.is_paused_or_cancelled(job_id, &tok).await.is_some() {
                        return;
                    }

                    if is_rolling_row && rolling_aborted.load(Ordering::Relaxed) {
                        let (acode, amsg) = rolling_abort_reason
                            .lock()
                            .await
                            .clone()
                            .unwrap_or_else(|| (
                                "HTTP_403".into(),
                                "Đã ngắt sớm chế độ cuốn chiếu do lỗi/trùng ảnh liên tiếp.".into(),
                            ));
                        let outcome = svc
                            .fail_image(job_id, row.idx, row.attempts, &acode, &amsg)
                            .await;
                        let _guard = counter_lock.lock().await;
                        if let ImageOutcome::Failed(code, msg) = outcome {
                            *failed_count.lock().await += 1;
                            let mut fe = first_error.lock().await;
                            if fe.is_none() {
                                *fe = Some((code, msg));
                            }
                        }
                        return;
                    }

                    let mut page_referer = rolling_page_urls
                        .get(row.idx.saturating_sub(1) as usize)
                        .cloned();

                    if let Some(page_url) = target_url.strip_prefix(GALLERY_PAGE_PREFIX).map(str::to_string) {
                        page_referer = Some(page_url.clone());
                        let baseline = rolling_samples.lock().await.clone();
                        let page_res = tokio::select! {
                            biased;
                            _ = rolling_tok.cancelled() => Err(AppError::new(ErrorCode::Cancelled)
                                .with_detail("Đã ngắt sớm chế độ cuốn chiếu.")),
                            res = fetch_gallery_page_image(
                                &page_url,
                                row.idx.max(1) as usize,
                                &page_url,
                                &baseline,
                                &rolling_ctx,
                            ) => res,
                        };
                        match page_res {
                            Ok((resolved_img, cands)) => {
                                target_url = resolved_img.clone();
                                if !cands.is_empty() {
                                    let mut rs = rolling_samples.lock().await;
                                    if rs.len() < 8 {
                                        rs.push(cands);
                                    }
                                }
                                let _ = svc
                                    .db
                                    .update_image(
                                        job_id,
                                        row.idx,
                                        ImagePatch {
                                            url: Some(resolved_img.clone()),
                                            ..Default::default()
                                        },
                                    )
                                    .await;
                                let new_hosts = collect_observed_cdn_hosts(&[resolved_img]);
                                if !new_hosts.is_empty() {
                                    let mut cg = cdn_hosts.lock().await;
                                    for h in new_hosts {
                                        if !cg.iter().any(|x| x.eq_ignore_ascii_case(&h)) {
                                            cg.push(h);
                                        }
                                    }
                                }
                            }
                            Err(e) => {
                                let (fail_code, fail_msg) = if e.code == ErrorCode::Cancelled
                                    && rolling_aborted.load(Ordering::Relaxed)
                                {
                                    rolling_abort_reason
                                        .lock()
                                        .await
                                        .clone()
                                        .unwrap_or_else(|| (e.code.as_str().to_string(), e.message.clone()))
                                } else {
                                    if matches!(
                                        e.code,
                                        ErrorCode::Http404
                                            | ErrorCode::Http403
                                            | ErrorCode::CloudflareChallenge
                                            | ErrorCode::NoImages
                                    ) {
                                        let n = rolling_streak.fetch_add(1, Ordering::SeqCst) + 1;
                                        if n >= 3 && !rolling_aborted.swap(true, Ordering::SeqCst) {
                                            *rolling_abort_reason.lock().await =
                                                Some((e.code.as_str().to_string(), e.message.clone()));
                                            rolling_tok.cancel();
                                            svc.log_job(
                                                job_id,
                                                "warn",
                                                format!(
                                                    "Phát hiện {n} trang liên tiếp lỗi [{}] — ngắt sớm chế độ cuốn chiếu.",
                                                    e.code.as_str()
                                                ),
                                            )
                                            .await;
                                        }
                                    }
                                    (e.code.as_str().to_string(), e.message.clone())
                                };
                                let outcome = svc
                                    .fail_image(job_id, row.idx, row.attempts + 1, &fail_code, &fail_msg)
                                    .await;
                                let _guard = counter_lock.lock().await;
                                if let ImageOutcome::Failed(code, msg) = outcome {
                                    *failed_count.lock().await += 1;
                                    let mut fe = first_error.lock().await;
                                    if fe.is_none() {
                                        *fe = Some((code, msg));
                                    }
                                }
                                let d = *done_count.lock().await;
                                let f = *failed_count.lock().await;
                                if let Some(updated) = svc
                                    .db
                                    .update_job(
                                        job_id,
                                        JobPatch {
                                            done_images: Some(d),
                                            failed_images: Some(f),
                                            ..Default::default()
                                        },
                                    )
                                    .await
                                    .ok()
                                    .flatten()
                                    && let Some(e) = svc.enrich_job(Some(updated)).await
                                {
                                    svc.emit_job(&e, false).await;
                                }
                                return;
                            }
                        }
                    }

                    let hosts_snapshot = cdn_hosts.lock().await.clone();
                    let dl_tok = if is_rolling_row { &rolling_tok } else { &tok };
                    let outcome = svc
                        .download_and_save_image(
                            &client,
                            job_id,
                            row.idx,
                            &target_url,
                            &chapter_url,
                            page_referer.as_deref(),
                            &hosts_snapshot,
                            &chapter_folder,
                            &req_headers,
                            &reading_mode,
                            &settings,
                            row.attempts,
                            if dedupe_enabled { Some(&seen_hashes) } else { None },
                            allow_ext_fallback,
                            dl_tok,
                        )
                        .await;

                    if is_rolling_row {
                        match &outcome {
                            ImageOutcome::Done => {
                                rolling_streak.store(0, Ordering::Relaxed);
                            }
                            ImageOutcome::Skipped => {
                                let n = rolling_streak.fetch_add(1, Ordering::SeqCst) + 1;
                                if n >= 3 && !rolling_aborted.swap(true, Ordering::SeqCst) {
                                    *rolling_abort_reason.lock().await = (
                                        "NO_IMAGES".into(),
                                        "Ngắt sớm: liên tiếp nhiều trang tải trùng cùng 1 ảnh (SHA-256).".into(),
                                    )
                                        .into();
                                    rolling_tok.cancel();
                                    svc.log_job(
                                        job_id,
                                        "warn",
                                        format!("Phát hiện {n} trang liên tiếp trùng ảnh SHA-256 — ngắt sớm chế độ cuốn chiếu."),
                                    )
                                    .await;
                                }
                            }
                            ImageOutcome::Failed(code, msg)
                                if matches!(code.as_str(), "HTTP_404" | "HTTP_403") =>
                            {
                                let n = rolling_streak.fetch_add(1, Ordering::SeqCst) + 1;
                                if n >= 3 && !rolling_aborted.swap(true, Ordering::SeqCst) {
                                    *rolling_abort_reason.lock().await = Some((code.clone(), msg.clone()));
                                    rolling_tok.cancel();
                                    svc.log_job(
                                        job_id,
                                        "warn",
                                        format!("Phát hiện {n} trang liên tiếp [{code}] — ngắt sớm chế độ cuốn chiếu."),
                                    )
                                    .await;
                                }
                            }
                            ImageOutcome::Failed(_, _) => {}
                        }
                    }

                    let _guard = counter_lock.lock().await;
                    match outcome {
                        ImageOutcome::Done => *done_count.lock().await += 1,
                        ImageOutcome::Skipped => {}
                        ImageOutcome::Failed(code, msg) => {
                            *failed_count.lock().await += 1;
                            let mut fe = first_error.lock().await;
                            if fe.is_none() {
                                *fe = Some((code, msg));
                            }
                        }
                    }
                    let d = *done_count.lock().await;
                    let f = *failed_count.lock().await;
                    if let Some(updated) = svc
                        .db
                        .update_job(
                            job_id,
                            JobPatch {
                                done_images: Some(d),
                                failed_images: Some(f),
                                ..Default::default()
                            },
                        )
                        .await
                        .ok()
                        .flatten()
                        && let Some(e) = svc.enrich_job(Some(updated)).await
                    {
                        svc.emit_job(&e, false).await;
                    }
                }
            });
            join_all(futs).await;

            if let Some(why) = self.is_paused_or_cancelled(job_id, &tok).await {
                if why == "paused" {
                    self.mark_paused(job_id).await;
                } else {
                    self.mark_cancelled(job_id).await;
                }
                return Ok(());
            }

            let final_rows = self.db.get_job_images(job_id, 20000, 0).await.unwrap_or_default();
            let final_done = final_rows.iter().filter(|r| r.status == "done").count() as i64;
            let final_failed = final_rows.iter().filter(|r| r.status == "failed").count() as i64;

            // Chặn xuất file khi còn ảnh thất bại: không cho export CBZ/ZIP/PDF thiếu trang.
            if final_failed > 0 {
                let (code, msg) = first_error
                    .lock()
                    .await
                    .clone()
                    .unwrap_or_else(|| ("NETWORK".into(), "Có ảnh tải thất bại.".into()));
                if let Some(updated) = self
                    .db
                    .update_job(
                        job_id,
                        JobPatch {
                            status: Some("failed".into()),
                            done_images: Some(final_done),
                            failed_images: Some(final_failed),
                            error_code: Patch::Set(code.clone()),
                            error_message: Patch::Set(format!(
                                "{final_failed} ảnh tải thất bại, đã chặn xuất file."
                            )),
                            finished_at: Patch::Set(now_iso()),
                            ..Default::default()
                        },
                    )
                    .await
                    .ok()
                    .flatten()
                {
                    self.log_job(
                        job_id,
                        "error",
                        format!(
                            "Chặn xuất file: {code} - {msg} ({final_done}/{})",
                            final_rows.len()
                        ),
                    )
                    .await;
                    if let Some(e) = self.enrich_job(Some(updated)).await {
                        self.emit_job(&e, true).await;
                    }
                }
                return Ok(());
            }

            if let Some(updated) = self
                .db
                .update_job(
                    job_id,
                    JobPatch {
                        status: Some("exporting".into()),
                        done_images: Some(final_done),
                        failed_images: Some(final_failed),
                        ..Default::default()
                    },
                )
                .await
                .ok()
                .flatten()
            {
                job = updated.clone();
                if let Some(e) = self.enrich_job(Some(updated)).await {
                    self.emit_job(&e, true).await;
                }
            }

            let export_formats: Vec<String> = if !job.export_formats.is_empty() {
                job.export_formats.clone()
            } else {
                settings
                    .get("default_formats")
                    .and_then(|v| v.as_array())
                    .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
                    .filter(|v: &Vec<String>| !v.is_empty())
                    .unwrap_or_else(|| vec!["cbz".into()])
            };
            let keep_orig = settings
                .get("keep_original_images")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);

            let ci = ComicInfo {
                series: series_title,
                title: chapter_title,
                number: ch_num_str,
                web: chapter_url,
                manga: "Yes".into(),
            };
            let cf = chapter_folder.clone();
            let sd = series_dir.clone();
            let cs = chapter_slug.clone();
            let fmts = export_formats;
            let export_res = tokio::task::spawn_blocking(move || {
                export_chapter(&cf, &sd, &cs, &fmts, Some(&ci), keep_orig)
            })
            .await
            .map_err(|e| AppError::new(ErrorCode::ExportFailed).with_detail(e.to_string()))??;

            for (fmt, out_path) in export_res {
                let bytes = path_size(&out_path) as i64;
                let p_str = out_path.to_string_lossy().into_owned();
                let _ = self.db.record_export(job_id, fmt.clone(), p_str.clone(), bytes).await;
                self.event_bus.emit(
                    "export.done",
                    json!({ "job_id": job_id, "format": fmt, "path": p_str, "bytes": bytes }),
                );
            }

            let final_status = if final_failed > 0 { "partial" } else { "completed" };
            let err_code_patch = if final_failed > 0 {
                first_error
                    .lock()
                    .await
                    .as_ref()
                    .map(|(c, _)| Patch::Set(c.clone()))
                    .unwrap_or(Patch::Null)
            } else {
                Patch::Null
            };
            let err_msg_patch = if final_failed > 0 {
                Patch::Set(format!("{final_failed} ảnh tải thất bại."))
            } else {
                Patch::Null
            };

            if let Some(updated) = self
                .db
                .update_job(
                    job_id,
                    JobPatch {
                        status: Some(final_status.into()),
                        done_images: Some(final_done),
                        failed_images: Some(final_failed),
                        error_code: err_code_patch,
                        error_message: err_msg_patch,
                        finished_at: Patch::Set(now_iso()),
                        ..Default::default()
                    },
                )
                .await
                .ok()
                .flatten()
            {
                self.log_job(
                    job_id,
                    if final_status == "partial" { "warn" } else { "info" },
                    format!("Hoàn tất ({final_status}): {final_done}/{} ảnh.", final_rows.len()),
                )
                .await;
                if let Some(e) = self.enrich_job(Some(updated)).await {
                    self.emit_job(&e, true).await;
                }
            }
            Ok(())
        }
        .await;

        if let Err(err) = step_res {
            let code = err.code.as_str().to_string();
            let msg = err.message.clone();
            if let Some(updated) = self
                .db
                .update_job(
                    job_id,
                    JobPatch {
                        status: Some("failed".into()),
                        error_code: Patch::Set(code.clone()),
                        error_message: Patch::Set(msg.clone()),
                        finished_at: Patch::Set(now_iso()),
                        ..Default::default()
                    },
                )
                .await
                .ok()
                .flatten()
            {
                self.log_job(job_id, "error", format!("[{code}] {msg}")).await;
                if let Some(e) = self.enrich_job(Some(updated)).await {
                    self.emit_job(&e, true).await;
                }
            }
        }
    }

    async fn mark_paused(&self, job_id: i64) {
        if let Some(updated) = self
            .db
            .update_job(
                job_id,
                JobPatch {
                    status: Some("paused".into()),
                    ..Default::default()
                },
            )
            .await
            .ok()
            .flatten()
            && let Some(e) = self.enrich_job(Some(updated)).await
        {
            self.emit_job(&e, true).await;
        }
    }

    async fn mark_cancelled(&self, job_id: i64) {
        if let Some(updated) = self
            .db
            .update_job(
                job_id,
                JobPatch {
                    status: Some("cancelled".into()),
                    finished_at: Patch::Set(now_iso()),
                    ..Default::default()
                },
            )
            .await
            .ok()
            .flatten()
            && let Some(e) = self.enrich_job(Some(updated)).await
        {
            self.emit_job(&e, true).await;
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn download_and_save_image(
        &self,
        client: &reqwest::Client,
        job_id: i64,
        idx: i64,
        raw_img_url: &str,
        chapter_url: &str,
        page_referer: Option<&str>,
        cdn_hosts: &[String],
        chapter_folder: &Path,
        base_headers: &HashMap<String, String>,
        reading_mode: &str,
        settings: &Map<String, Value>,
        prior_attempts: i64,
        seen_hashes: Option<&Mutex<HashSet<String>>>,
        allow_ext_fallback: bool,
        tok: &CancellationToken,
    ) -> ImageOutcome {
        let max_retries = settings.get("max_retries").and_then(|v| v.as_i64()).unwrap_or(3).max(0) as usize;
        let min_w = settings.get("min_image_width").and_then(|v| v.as_u64()).unwrap_or(300) as u32;
        let min_b = settings.get("min_image_bytes").and_then(|v| v.as_u64()).unwrap_or(30720) as usize;
        let min_a = settings.get("min_image_area").and_then(|v| v.as_u64()).unwrap_or(90000);
        let delay_min = settings.get("request_delay_min_ms").and_then(|v| v.as_u64()).unwrap_or(200);
        let delay_max = settings
            .get("request_delay_max_ms")
            .and_then(|v| v.as_u64())
            .unwrap_or(600)
            .max(delay_min);
        let max_conn_domain = settings
            .get("max_connections_per_domain")
            .and_then(|v| v.as_u64())
            .unwrap_or(6)
            .max(1) as usize;
        let allow_private = settings
            .get("allow_private_hosts")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        if raw_img_url.starts_with("data:image/") {
            let b64_part = raw_img_url.split_once(',').map(|(_, b)| b).unwrap_or("");
            match base64::engine::general_purpose::STANDARD.decode(b64_part) {
                Ok(raw) => match validate_image_bytes(&raw, reading_mode, min_w, min_b, min_a) {
                    Ok(val) => {
                        let dest = chapter_folder.join(format!("{idx:04}.{}", val.ext));
                        if write_bytes_atomic(&dest, &raw).is_ok() {
                            let tp = self.paths.thumbs_dir.join(job_id.to_string()).join(format!("{idx}.jpg"));
                            let dc = dest.clone();
                            let _ = tokio::task::spawn_blocking(move || generate_thumbnail(&dc, &tp, 240)).await;
                            let _ = self
                                .db
                                .update_image(
                                    job_id,
                                    idx,
                                    ImagePatch {
                                        status: Some("done".into()),
                                        path: Patch::Set(dest.to_string_lossy().into_owned()),
                                        sha256: Patch::Set(val.sha256),
                                        width: Patch::Set(val.width as i64),
                                        height: Patch::Set(val.height as i64),
                                        bytes: Patch::Set(val.bytes as i64),
                                        attempts: Some(prior_attempts + 1),
                                        error_code: Patch::Null,
                                        error_message: Patch::Null,
                                        ..Default::default()
                                    },
                                )
                                .await;
                            self.event_bus.emit(
                                "image.saved",
                                json!({ "job_id": job_id, "idx": idx, "thumb_url": format!("/api/thumbs/{job_id}/{idx}") }),
                            );
                            return ImageOutcome::Done;
                        }
                        return ImageOutcome::Failed("DISK_FULL".into(), "Failed saving decoded image".into());
                    }
                    Err(e) => {
                        return self.fail_image(job_id, idx, prior_attempts + 1, e.code.as_str(), &e.message).await;
                    }
                },
                Err(e) => {
                    return self.fail_image(job_id, idx, prior_attempts + 1, "INVALID_IMAGE", &e.to_string()).await;
                }
            }
        }

        let mut img_url = raw_img_url.to_string();
        let mut referer = page_referer
            .filter(|s| !s.is_empty())
            .unwrap_or(chapter_url)
            .to_string();
        let mut last_err_code = "NETWORK".to_string();
        let mut last_err_msg = "Không thể tải ảnh.".to_string();
        let mut attempts = prior_attempts;
        let mut failed_hosts: HashSet<String> = HashSet::new();

        for retry_idx in 0..=max_retries {
            if self.is_paused_or_cancelled(job_id, tok).await.is_some() {
                return ImageOutcome::Failed("CANCELLED".into(), "Tác vụ đã tạm dừng hoặc huỷ.".into());
            }
            if delay_max > 0 {
                let jitter_ms = rand::thread_rng().gen_range(delay_min..=delay_max);
                if jitter_ms > 0 {
                    tokio::time::sleep(Duration::from_millis(jitter_ms)).await;
                }
            }

            attempts += 1;
            let cur_host = host_port_key(&img_url);
            let cookie_hdr = build_cookie_header_for_url(&self.cookies, &img_url)
                .or_else(|| build_cookie_header_for_url(&self.cookies, chapter_url));

            let mut hmap = header_map_from_pairs(
                base_headers.iter().map(|(k, v)| (k.as_str(), v.as_str())),
            );
            if let Ok(hv) = HeaderValue::from_str(&referer) {
                hmap.insert(REFERER, hv);
            }
            if let Some(ch) = &cookie_hdr
                && let Ok(hv) = HeaderValue::from_str(ch)
            {
                hmap.insert(COOKIE, hv);
            }

            let dperm = self.inner.host_limiter.acquire(&cur_host, max_conn_domain).await;
            let resp_res = client.get(&img_url).headers(hmap.clone()).send().await;

            match resp_res {
                Ok(mut resp) => {
                    let mut status = resp.status().as_u16();
                    let ra_hdr = resp
                        .headers()
                        .get("Retry-After")
                        .and_then(|v| v.to_str().ok())
                        .and_then(|s| parse_retry_after(Some(s)));

                    if status == 404 || status == 410 {
                        drop(dperm);
                        let mut candidates: Vec<String> = Vec::new();
                        if allow_ext_fallback {
                            candidates.extend(alternate_ext_urls(&img_url));
                        }
                        for alt_host in cdn_hosts {
                            if alt_host.eq_ignore_ascii_case(&cur_host) {
                                continue;
                            }
                            if let Some(rewritten) = rewrite_url_host(&img_url, alt_host) {
                                candidates.push(rewritten.clone());
                                if allow_ext_fallback {
                                    candidates.extend(alternate_ext_urls(&rewritten));
                                }
                            }
                        }

                        for alt in candidates {
                            if self.is_paused_or_cancelled(job_id, tok).await.is_some() {
                                return ImageOutcome::Failed("CANCELLED".into(), "Tác vụ đã tạm dừng hoặc huỷ.".into());
                            }
                            let alt_host = host_port_key(&alt);
                            let alt_perm = self.inner.host_limiter.acquire(&alt_host, max_conn_domain).await;
                            if let Ok(alt_r) = client.get(&alt).headers(hmap.clone()).send().await {
                                let ast = alt_r.status().as_u16();
                                if ast == 200 {
                                    img_url = alt;
                                    resp = alt_r;
                                    // Read body while holding alt_perm, then drop before persisting.
                                    let data_res = resp.bytes().await;
                                    drop(alt_perm);
                                    match data_res {
                                        Ok(b) => {
                                            self.inner.host_limiter.report_success(&alt_host);
                                            return self
                                                .persist_valid_image(
                                                    job_id,
                                                    idx,
                                                    &img_url,
                                                    &b,
                                                    chapter_folder,
                                                    reading_mode,
                                                    min_w,
                                                    min_b,
                                                    min_a,
                                                    attempts,
                                                    seen_hashes,
                                                )
                                                .await;
                                        }
                                        Err(_) => {
                                            status = 502;
                                            break;
                                        }
                                    }
                                } else if ast == 429 {
                                    let alt_ra = alt_r
                                        .headers()
                                        .get("Retry-After")
                                        .and_then(|v| v.to_str().ok())
                                        .and_then(|s| parse_retry_after(Some(s)));
                                    drop(alt_perm);
                                    self.inner.host_limiter.report_429(&alt_host, alt_ra);
                                }
                            }
                        }

                        if status == 404 || status == 410 {
                            last_err_code = "HTTP_404".into();
                            last_err_msg = format!("HTTP {status} tại {img_url}");
                            break;
                        }
                    } else if status == 200 {
                        let data_res = resp.bytes().await;
                        drop(dperm);
                        let data = match data_res {
                            Ok(b) => b.to_vec(),
                            Err(e) => {
                                last_err_code = "NETWORK".into();
                                last_err_msg = e.to_string();
                                if retry_idx < max_retries {
                                    tokio::time::sleep(self.compute_backoff(retry_idx)).await;
                                }
                                continue;
                            }
                        };
                        self.inner.host_limiter.report_success(&cur_host);
                        return self
                            .persist_valid_image(
                                job_id,
                                idx,
                                &img_url,
                                &data,
                                chapter_folder,
                                reading_mode,
                                min_w,
                                min_b,
                                min_a,
                                attempts,
                                seen_hashes,
                            )
                            .await;
                    } else {
                        drop(dperm);
                    }

                    if status == 403 {
                        last_err_code = "HTTP_403".into();
                        last_err_msg = format!("HTTP 403 Forbidden tại {img_url}");
                        if retry_idx == 0 {
                            if referer != chapter_url {
                                referer = chapter_url.to_string();
                            } else if let Ok(u) = Url::parse(chapter_url)
                                && let Some(h) = u.host_str()
                            {
                                referer = match u.port() {
                                    Some(p) => format!("{}://{h}:{p}/", u.scheme()),
                                    None => format!("{}://{h}/", u.scheme()),
                                };
                            }
                        } else {
                            let browser_res = if let Some(custom) = self.inner.custom_backend.lock().await.clone() {
                                custom.download_image(&img_url, Some(chapter_url)).await
                            } else {
                                download_via_browser(&self.browser_pool, &img_url, Some(chapter_url), allow_private).await
                            };
                            match browser_res {
                                Ok(pw_bytes) => {
                                    return self
                                        .persist_valid_image(
                                            job_id,
                                            idx,
                                            &img_url,
                                            &pw_bytes,
                                            chapter_folder,
                                            reading_mode,
                                            min_w,
                                            min_b,
                                            min_a,
                                            attempts,
                                            seen_hashes,
                                        )
                                        .await;
                                }
                                Err(pw_err) => {
                                    last_err_code = pw_err.code.as_str().into();
                                    last_err_msg = pw_err.message;
                                    if matches!(pw_err.code, ErrorCode::Http404 | ErrorCode::BrowserMissing) {
                                        break;
                                    }
                                }
                            }
                        }
                        if retry_idx < max_retries {
                            tokio::time::sleep(self.compute_backoff(retry_idx)).await;
                        }
                        continue;
                    }

                    if status == 429 {
                        last_err_code = "HTTP_429".into();
                        last_err_msg = format!("HTTP 429 Too Many Requests tại {img_url}");
                        self.inner.host_limiter.report_429(&cur_host, ra_hdr);
                        continue;
                    }

                    last_err_code = if status >= 500 { "HTTP_5XX".into() } else { "NETWORK".into() };
                    last_err_msg = format!("HTTP {status} tại {img_url}");
                    failed_hosts.insert(cur_host.clone());
                    if let Some(next_host) = cdn_hosts
                        .iter()
                        .find(|h| !h.eq_ignore_ascii_case(&cur_host) && !failed_hosts.contains(&h.to_ascii_lowercase()))
                        && let Some(switched) = rewrite_url_host(&img_url, next_host)
                    {
                        img_url = switched;
                        continue;
                    }
                    if retry_idx < max_retries {
                        tokio::time::sleep(self.compute_backoff(retry_idx)).await;
                    }
                }
                Err(e) => {
                    drop(dperm);
                    last_err_code = "NETWORK".into();
                    last_err_msg = e.to_string();
                    failed_hosts.insert(cur_host.clone());
                    if let Some(next_host) = cdn_hosts
                        .iter()
                        .find(|h| !h.eq_ignore_ascii_case(&cur_host) && !failed_hosts.contains(&h.to_ascii_lowercase()))
                        && let Some(switched) = rewrite_url_host(&img_url, next_host)
                    {
                        img_url = switched;
                        continue;
                    }
                    if retry_idx < max_retries {
                        tokio::time::sleep(self.compute_backoff(retry_idx)).await;
                    }
                }
            }
        }

        self.fail_image(job_id, idx, attempts, &last_err_code, &last_err_msg)
            .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn persist_valid_image(
        &self,
        job_id: i64,
        idx: i64,
        source_url: &str,
        data: &[u8],
        chapter_folder: &Path,
        reading_mode: &str,
        min_w: u32,
        min_b: usize,
        min_a: u64,
        attempts: i64,
        seen_hashes: Option<&Mutex<HashSet<String>>>,
    ) -> ImageOutcome {
        let val = match validate_image_bytes(data, reading_mode, min_w, min_b, min_a) {
            Ok(v) => v,
            Err(e) => return self.fail_image(job_id, idx, attempts, e.code.as_str(), &e.message).await,
        };

        if let Some(hashes) = seen_hashes {
            let mut guard = hashes.lock().await;
            if !guard.insert(val.sha256.clone()) {
                let _ = self
                    .db
                    .update_image(
                        job_id,
                        idx,
                        ImagePatch {
                            status: Some("skipped".into()),
                            sha256: Patch::Set(val.sha256),
                            width: Patch::Set(val.width as i64),
                            height: Patch::Set(val.height as i64),
                            bytes: Patch::Set(val.bytes as i64),
                            attempts: Some(attempts),
                            error_code: Patch::Null,
                            error_message: Patch::Set("Ảnh trùng SHA-256".into()),
                            ..Default::default()
                        },
                    )
                    .await;
                self.log_job(
                    job_id,
                    "warn",
                    format!("Ảnh #{idx}: Bỏ qua do trùng SHA-256 ({source_url})"),
                )
                .await;
                return ImageOutcome::Skipped;
            }
        }

        let dest = chapter_folder.join(format!("{idx:04}.{}", val.ext));
        if let Err(e) = write_bytes_atomic(&dest, data) {
            let code = if e.kind() == std::io::ErrorKind::StorageFull || e.raw_os_error() == Some(112) {
                "DISK_FULL"
            } else {
                "EXPORT_FAILED"
            };
            return self.fail_image(job_id, idx, attempts, code, &e.to_string()).await;
        }
        let thumb_path = self.paths.thumbs_dir.join(job_id.to_string()).join(format!("{idx}.jpg"));
        let dc = dest.clone();
        let _ = tokio::task::spawn_blocking(move || generate_thumbnail(&dc, &thumb_path, 240)).await;

        let _ = self
            .db
            .update_image(
                job_id,
                idx,
                ImagePatch {
                    status: Some("done".into()),
                    path: Patch::Set(dest.to_string_lossy().into_owned()),
                    sha256: Patch::Set(val.sha256),
                    width: Patch::Set(val.width as i64),
                    height: Patch::Set(val.height as i64),
                    bytes: Patch::Set(val.bytes as i64),
                    attempts: Some(attempts),
                    error_code: Patch::Null,
                    error_message: Patch::Null,
                    ..Default::default()
                },
            )
            .await;

        self.event_bus.emit(
            "image.saved",
            json!({
                "job_id": job_id,
                "idx": idx,
                "thumb_url": format!("/api/thumbs/{job_id}/{idx}"),
            }),
        );
        ImageOutcome::Done
    }

    async fn fail_image(
        &self,
        job_id: i64,
        idx: i64,
        attempts: i64,
        code: &str,
        msg: &str,
    ) -> ImageOutcome {
        let _ = self
            .db
            .update_image(
                job_id,
                idx,
                ImagePatch {
                    status: Some("failed".into()),
                    attempts: Some(attempts),
                    error_code: Patch::Set(code.into()),
                    error_message: Patch::Set(msg.into()),
                    ..Default::default()
                },
            )
            .await;
        if code != "CANCELLED" {
            self.log_job(job_id, "error", format!("Ảnh #{idx}: [{code}] {msg}"))
                .await;
        }
        self.event_bus.emit(
            "image.failed",
            json!({
                "job_id": job_id,
                "idx": idx,
                "error_code": code,
                "error_message": msg,
            }),
        );
        ImageOutcome::Failed(code.into(), msg.into())
    }

    fn compute_backoff(&self, retry_idx: usize) -> Duration {
        let base = self.base_backoff_sec * (1u64 << retry_idx.min(10)) as f64;
        let factor = rand::thread_rng().gen_range(0.75..=1.25);
        Duration::from_secs_f64((base * factor).max(0.05))
    }
}

enum ImageOutcome {
    Done,
    Skipped,
    Failed(String, String),
}
