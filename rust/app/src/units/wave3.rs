use axum::{
    Json, Router,
    body::Body,
    extract::{Path, Query, State},
    http::{StatusCode, header},
    response::{
        IntoResponse, Response,
        sse::{Event as SseFrame, KeepAlive, Sse},
    },
    routing::{get, post},
};
use futures_util::stream::Stream;
use mangadl_browser::{CdpBrowserBackend, open_interactive_verification};
use mangadl_core::errors::{AppError, ErrorCode};
use mangadl_core::{make_chapter_slug, resolve_safe_under, slugify_vi, validate_target_url};
use mangadl_downloader::{CreateJobsInput, SeriesMetadataInput};
use mangadl_extractors::{ExtractorContext, resolve_url_with_hint};
use mangadl_media::exporter::export_merged_zip;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde::Deserialize;
use serde_json::{Value, json};
use std::convert::Infallible;
use std::path::{Path as StdPath, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::BroadcastStream;
use tokio_util::io::ReaderStream;

use crate::units::wave1::{Wave1State, active_download_dir, app_error_response, json_detail};

const VALID_EXPORT_FORMATS: &[&str] = &["folder", "cbz", "zip", "pdf"];

#[derive(Debug, Deserialize)]
pub struct ResolveRequest {
    pub url: String,
    pub kind_hint: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CreateJobsRequest {
    pub series: Option<Value>,
    pub series_url: Option<String>,
    pub series_title: Option<String>,
    #[serde(default)]
    pub chapters: Vec<Value>,
    pub export_formats: Option<Vec<String>>,
    pub formats: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
pub struct ListJobsQuery {
    pub status: Option<String>,
    #[serde(default = "default_list_limit")]
    pub limit: i64,
    #[serde(default)]
    pub offset: i64,
}

fn default_list_limit() -> i64 {
    100
}

#[derive(Debug, Deserialize)]
pub struct ReorderJobsRequest {
    #[serde(default)]
    pub job_ids: Vec<i64>,
}

#[derive(Debug, Deserialize)]
pub struct JobDetailQuery {
    #[serde(default = "default_detail_limit")]
    pub limit: i64,
    #[serde(default)]
    pub offset: i64,
}

fn default_detail_limit() -> i64 {
    200
}

#[derive(Debug, Deserialize)]
pub struct ExportJobRequest {
    #[serde(default = "default_cbz_vec")]
    pub formats: Vec<String>,
    #[serde(default)]
    pub force: bool,
}

fn default_cbz_vec() -> Vec<String> {
    vec!["cbz".into()]
}

#[derive(Debug, Deserialize)]
pub struct DeleteJobQuery {
    #[serde(default)]
    pub delete_files: bool,
}

#[derive(Debug, Deserialize)]
pub struct DownloadJobQuery {
    #[serde(default = "default_cbz")]
    pub format: String,
}

fn default_cbz() -> String {
    "cbz".into()
}

#[derive(Debug, Deserialize)]
pub struct MergeBatchRequest {
    pub formats: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
pub struct OpenFolderRequest {
    #[serde(default)]
    pub path: String,
}

#[derive(Debug, Deserialize)]
pub struct PickFolderRequest {
    #[serde(default)]
    pub path: String,
}

#[derive(Debug, Deserialize)]
pub struct VerifyBrowserRequest {
    pub url: String,
    #[serde(default = "default_verify_timeout")]
    pub timeout_sec: u64,
    #[serde(default)]
    pub bounds: Option<crate::webview_host::VerifyBounds>,
}

fn default_verify_timeout() -> u64 {
    180
}

pub fn router() -> Router<Wave1State> {
    Router::new()
        .route("/api/resolve", post(resolve_url))
        .route("/api/jobs", get(list_jobs).post(create_jobs))
        .route("/api/jobs/reorder", post(reorder_jobs))
        .route("/api/jobs/pause-all", post(pause_all_jobs))
        .route("/api/jobs/{job_id}", get(get_job_detail).delete(delete_job))
        .route("/api/jobs/{job_id}/pause", post(pause_job))
        .route("/api/jobs/{job_id}/resume", post(resume_job))
        .route("/api/jobs/{job_id}/cancel", post(cancel_job))
        .route("/api/jobs/{job_id}/retry", post(retry_job))
        .route("/api/jobs/{job_id}/retry-failed", post(retry_failed_images))
        .route("/api/jobs/{job_id}/export", post(export_job))
        .route("/api/jobs/{job_id}/download", get(download_job_export))
        .route("/api/batches/{batch_id}/export-merged", post(export_merged_batch))
        .route("/api/thumbs/{job_id}/{idx}", get(get_thumbnail))
        .route("/api/open-folder", post(open_folder))
        .route("/api/pick-folder", post(pick_folder))
        .route("/api/logs", get(get_app_logs).delete(clear_app_logs))
        .route("/api/cookies/verify-browser", post(verify_browser_cookies))
        .route(
            "/api/cookies/verify-browser/bounds",
            post(resize_verify_browser_cookies),
        )
        .route(
            "/api/cookies/verify-browser/finish",
            post(finish_verify_browser_cookies),
        )
        .route(
            "/api/cookies/verify-browser/cancel",
            post(cancel_verify_browser_cookies),
        )
        .route("/api/events", get(stream_events))
}

async fn allow_private(state: &Wave1State) -> bool {
    state
        .db
        .get_all_settings()
        .await
        .ok()
        .and_then(|s| s.get("allow_private_hosts").and_then(|v| v.as_bool()))
        .unwrap_or(false)
}

async fn resolve_url(
    State(state): State<Wave1State>,
    Json(req): Json<ResolveRequest>,
) -> Response {
    let allow_priv = allow_private(&state).await;
    let clean_url = match validate_target_url(&req.url, allow_priv) {
        Ok(u) => u,
        Err(e) => return app_error_response(e),
    };

    let hint = req
        .kind_hint
        .as_deref()
        .map(str::trim)
        .map(str::to_ascii_lowercase)
        .filter(|s| !s.is_empty());
    if let Some(ref h) = hint
        && !matches!(h.as_str(), "auto" | "series" | "chapter")
    {
        return app_error_response(
            AppError::new(ErrorCode::InvalidUrl)
                .with_detail(format!("kind_hint không hợp lệ: '{h}'"))
                .with_http_status(400),
        );
    }

    let backend = state
        .browser_backend
        .clone()
        .unwrap_or_else(|| Arc::new(CdpBrowserBackend::new(state.browser_pool.clone(), allow_priv)));
    let ctx = ExtractorContext::new(state.cookies.clone(), allow_priv).with_browser(backend);
    let metadata = match resolve_url_with_hint(&clean_url, &ctx, hint.as_deref()).await {
        Ok(m) => m,
        Err(e) => return app_error_response(e),
    };

    let downloaded = state
        .db
        .get_downloaded_chapter_urls()
        .await
        .unwrap_or_default();

    let chapters_payload: Vec<Value> = metadata
        .chapters
        .iter()
        .map(|ch| {
            json!({
                "id": ch.id,
                "url": ch.url,
                "title": ch.title,
                "chapter_number": ch.chapter_number,
                "slug": make_chapter_slug(Some(&ch.chapter_number), Some(&ch.title), 120),
                "upload_date": ch.upload_date,
                "downloaded": downloaded.contains(&ch.url),
            })
        })
        .collect();

    let site_val = if metadata.site.is_empty() {
        metadata.source.clone()
    } else {
        metadata.site.clone()
    };

    (
        StatusCode::OK,
        Json(json!({
            "id": metadata.id,
            "url": metadata.url,
            "kind": metadata.kind,
            "site": site_val,
            "title": metadata.title,
            "author": metadata.author,
            "cover_url": metadata.cover_url,
            "description": metadata.description,
            "status": metadata.status,
            "reading_mode": metadata.reading_mode,
            "confidence": metadata.confidence,
            "image_count": metadata.image_count,
            "chapters": chapters_payload,
        })),
    )
        .into_response()
}

async fn create_jobs(
    State(state): State<Wave1State>,
    Json(req): Json<CreateJobsRequest>,
) -> Response {
    let allow_priv = allow_private(&state).await;

    let series_obj = req.series.as_ref().and_then(|v| v.as_object());
    let series_url = req
        .series_url
        .as_deref()
        .or_else(|| series_obj.and_then(|m| m.get("url").and_then(|v| v.as_str())))
        .unwrap_or("")
        .trim()
        .to_string();
    let series_title = req
        .series_title
        .as_deref()
        .or_else(|| series_obj.and_then(|m| m.get("title").and_then(|v| v.as_str())))
        .unwrap_or("Untitled")
        .trim()
        .to_string();

    if !series_url.is_empty()
        && let Err(e) = validate_target_url(&series_url, allow_priv)
    {
        return app_error_response(e);
    }

    if req.chapters.is_empty() {
        return app_error_response(
            AppError::new(ErrorCode::InvalidUrl)
                .with_message("Chưa chọn chapter nào để tải.")
                .with_http_status(400),
        );
    }

    for ch in &req.chapters {
        let Some(ch_url) = ch.get("url").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty()) else {
            return app_error_response(
                AppError::new(ErrorCode::InvalidUrl)
                    .with_message("Thiếu URL chapter.")
                    .with_http_status(400),
            );
        };
        if let Err(e) = validate_target_url(ch_url, allow_priv) {
            return app_error_response(e);
        }
    }

    let formats = req.export_formats.or(req.formats);
    if let Some(ref fmts) = formats {
        for fmt in fmts {
            let clean = fmt.trim().to_ascii_lowercase();
            if !VALID_EXPORT_FORMATS.contains(&clean.as_str()) {
                return json_detail(
                    StatusCode::BAD_REQUEST,
                    format!("Invalid format '{fmt}'. Allowed: cbz, folder, pdf, zip"),
                );
            }
        }
    }

    let series_meta = SeriesMetadataInput {
        cover_url: series_obj
            .and_then(|m| m.get("cover_url").and_then(|v| v.as_str()))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        author: series_obj
            .and_then(|m| m.get("author").and_then(|v| v.as_str()))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        description: series_obj
            .and_then(|m| m.get("description").and_then(|v| v.as_str()))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        cover_updated: series_obj
            .and_then(|m| m.get("cover_updated").and_then(|v| v.as_bool()))
            .unwrap_or(false),
    };
    if let Some(ref cu) = series_meta.cover_url
        && (cu.starts_with("http://") || cu.starts_with("https://"))
        && let Err(e) = validate_target_url(cu, allow_priv)
    {
        return app_error_response(e);
    }

    match state
        .downloader
        .create_batch_jobs_with_metadata(
            CreateJobsInput {
                series_title,
                series_url,
                chapters: req.chapters,
                export_formats: formats,
            },
            series_meta,
        )
        .await
    {
        Ok(val) => (StatusCode::OK, Json(val)).into_response(),
        Err(e) => app_error_response(e),
    }
}

async fn list_jobs(
    State(state): State<Wave1State>,
    Query(q): Query<ListJobsQuery>,
) -> Response {
    let limit = q.limit.clamp(1, 500);
    let offset = q.offset.max(0);
    match state
        .downloader
        .list_jobs_enriched(q.status.as_deref(), limit, offset)
        .await
    {
        Ok(items) => (StatusCode::OK, Json(items)).into_response(),
        Err(e) => app_error_response(e),
    }
}

async fn reorder_jobs(
    State(state): State<Wave1State>,
    Json(req): Json<ReorderJobsRequest>,
) -> Response {
    match state.db.reorder_jobs(req.job_ids.clone()).await {
        Ok(()) => (
            StatusCode::OK,
            Json(json!({ "ok": true, "job_ids": req.job_ids })),
        )
            .into_response(),
        Err(e) => json_detail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

async fn pause_all_jobs(State(state): State<Wave1State>) -> Response {
    let count = state.downloader.pause_all().await;
    (StatusCode::OK, Json(json!({ "ok": true, "paused": count }))).into_response()
}

async fn get_job_detail(
    State(state): State<Wave1State>,
    Path(job_id): Path<i64>,
    Query(q): Query<JobDetailQuery>,
) -> Response {
    let limit = q.limit.clamp(1, 2000);
    let offset = q.offset.max(0);
    match state.downloader.get_job_detail(job_id, limit, offset).await {
        Ok(Some(detail)) => (StatusCode::OK, Json(detail)).into_response(),
        Ok(None) => json_detail(StatusCode::NOT_FOUND, "Job not found"),
        Err(e) => app_error_response(e),
    }
}

async fn pause_job(State(state): State<Wave1State>, Path(job_id): Path<i64>) -> Response {
    match state.downloader.pause_job(job_id).await {
        Some(res) => (StatusCode::OK, Json(res)).into_response(),
        None => json_detail(StatusCode::NOT_FOUND, "Job not found"),
    }
}

async fn resume_job(State(state): State<Wave1State>, Path(job_id): Path<i64>) -> Response {
    match state.downloader.resume_job(job_id).await {
        Some(res) => (StatusCode::OK, Json(res)).into_response(),
        None => json_detail(StatusCode::NOT_FOUND, "Job not found"),
    }
}

async fn cancel_job(State(state): State<Wave1State>, Path(job_id): Path<i64>) -> Response {
    match state.downloader.cancel_job(job_id).await {
        Some(res) => (StatusCode::OK, Json(res)).into_response(),
        None => json_detail(StatusCode::NOT_FOUND, "Job not found"),
    }
}

async fn retry_job(State(state): State<Wave1State>, Path(job_id): Path<i64>) -> Response {
    match state.downloader.retry_job(job_id).await {
        Some(res) => (StatusCode::OK, Json(res)).into_response(),
        None => json_detail(StatusCode::NOT_FOUND, "Job not found"),
    }
}

async fn retry_failed_images(
    State(state): State<Wave1State>,
    Path(job_id): Path<i64>,
) -> Response {
    match state.downloader.retry_failed_images(job_id).await {
        Some(res) => (StatusCode::OK, Json(res)).into_response(),
        None => json_detail(StatusCode::NOT_FOUND, "Job not found"),
    }
}

async fn export_job(
    State(state): State<Wave1State>,
    Path(job_id): Path<i64>,
    Json(req): Json<ExportJobRequest>,
) -> Response {
    for fmt in &req.formats {
        let clean = fmt.trim().to_ascii_lowercase();
        if !VALID_EXPORT_FORMATS.contains(&clean.as_str()) {
            return json_detail(
                StatusCode::BAD_REQUEST,
                format!("Invalid format '{fmt}'. Allowed: cbz, folder, pdf, zip"),
            );
        }
    }
    match state.downloader.export_job(job_id, req.formats, req.force).await {
        Ok(res) => (StatusCode::OK, Json(res)).into_response(),
        Err(e) => app_error_response(e),
    }
}

async fn delete_job(
    State(state): State<Wave1State>,
    Path(job_id): Path<i64>,
    Query(q): Query<DeleteJobQuery>,
) -> Response {
    if state.downloader.delete_job(job_id, q.delete_files).await {
        (StatusCode::OK, Json(json!({ "ok": true, "job_id": job_id }))).into_response()
    } else {
        json_detail(StatusCode::NOT_FOUND, "Job not found")
    }
}

async fn download_job_export(
    State(state): State<Wave1State>,
    Path(job_id): Path<i64>,
    Query(q): Query<DownloadJobQuery>,
) -> Response {
    let fmt = q.format.trim().to_ascii_lowercase();
    if !matches!(fmt.as_str(), "cbz" | "zip" | "pdf") {
        return json_detail(StatusCode::BAD_REQUEST, "Format must be cbz, zip, or pdf");
    }

    let Some(job) = state.db.get_job(job_id).await.ok().flatten() else {
        return json_detail(StatusCode::NOT_FOUND, "Job not found");
    };

    let mut target_file: Option<PathBuf> = None;
    if let Ok(exports) = state.db.get_job_exports(job_id).await {
        for exp in exports.into_iter().rev() {
            if exp
                .format
                .as_deref()
                .is_some_and(|f| f.eq_ignore_ascii_case(&fmt))
                && let Some(p_str) = exp.path
            {
                let p = PathBuf::from(p_str);
                if p.is_file() {
                    target_file = Some(p);
                    break;
                }
            }
        }
    }

    if target_file.is_none()
        && let (Some(out_dir), Some(ch_slug)) = (job.output_dir.as_deref(), job.chapter_slug.as_deref())
    {
        let cand = PathBuf::from(out_dir)
            .join("_exports")
            .join(format!("{ch_slug}.{fmt}"));
        if cand.is_file() {
            target_file = Some(cand);
        }
    }

    let Some(file_path) = target_file.filter(|p| p.is_file()) else {
        return json_detail(
            StatusCode::NOT_FOUND,
            format!("Exported {fmt} file not found for job {job_id}"),
        );
    };

    let Ok(file) = tokio::fs::File::open(&file_path).await else {
        return json_detail(StatusCode::NOT_FOUND, "File not found");
    };
    let size = file_path.metadata().map(|m| m.len()).unwrap_or(0);
    let media_type = match fmt.as_str() {
        "cbz" => "application/vnd.comicbook+zip",
        "zip" => "application/zip",
        "pdf" => "application/pdf",
        _ => "application/octet-stream",
    };
    let name = file_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("export.bin");
    let encoded_name = utf8_percent_encode(name, NON_ALPHANUMERIC).to_string();
    let stream = ReaderStream::new(file);

    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, media_type)
        .header(header::CONTENT_LENGTH, size.to_string())
        .header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename*=UTF-8''{encoded_name}"),
        )
        .body(Body::from_stream(stream))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

async fn export_merged_batch(
    State(state): State<Wave1State>,
    Path(batch_id): Path<i64>,
    req: Option<Json<MergeBatchRequest>>,
) -> Response {
    let wanted_formats: Vec<String> = req
        .and_then(|Json(r)| r.formats)
        .unwrap_or_else(|| vec!["cbz".into()])
        .into_iter()
        .map(|f| f.trim().to_ascii_lowercase())
        .filter(|f| !f.is_empty())
        .collect();

    let all_jobs = state.db.list_jobs(None, 1000, 0).await.unwrap_or_default();
    let batch_jobs: Vec<_> = all_jobs
        .into_iter()
        .filter(|j| j.batch_id == Some(batch_id))
        .collect();
    if batch_jobs.is_empty() {
        return json_detail(StatusCode::NOT_FOUND, "Batch not found");
    }

    let mut export_files = Vec::new();
    let mut series_dir: Option<PathBuf> = None;
    let series_slug = batch_jobs[0]
        .series_slug
        .clone()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("batch-{batch_id}"));

    for j in &batch_jobs {
        if series_dir.is_none()
            && let Some(out) = j.output_dir.as_deref().filter(|s| !s.is_empty())
        {
            series_dir = Some(PathBuf::from(out));
        }
        if let Ok(exps) = state.db.get_job_exports(j.id).await {
            for exp in exps {
                let efmt = exp.format.as_deref().unwrap_or("").to_ascii_lowercase();
                if let Some(ep) = exp.path
                    && (wanted_formats.is_empty() || wanted_formats.contains(&efmt))
                {
                    let p = PathBuf::from(ep);
                    if p.is_file() {
                        export_files.push(p);
                    }
                }
            }
        }
    }

    if export_files.is_empty() {
        return app_error_response(
            AppError::new(ErrorCode::ExportFailed)
                .with_message("Không tìm thấy tệp CBZ/PDF/ZIP nào trong batch để gộp.")
                .with_hint("Đảm bảo các chapter trong batch đã tải và xuất thành công.")
                .with_http_status(422),
        );
    }

    let dl_root = active_download_dir(&state).await;
    let slug_clean = slugify_vi(&series_slug, 100);
    let base_out = series_dir.unwrap_or_else(|| dl_root.join(&slug_clean));
    let merged_path = base_out
        .join("_exports")
        .join(format!("{slug_clean}-batch-{batch_id}-merged.zip"));

    let files_c = export_files.clone();
    let mp_c = merged_path.clone();
    if let Err(e) = tokio::task::spawn_blocking(move || export_merged_zip(&files_c, &mp_c))
        .await
        .map_err(|e| AppError::new(ErrorCode::ExportFailed).with_detail(e.to_string()))
        .and_then(|r| r)
    {
        return app_error_response(e);
    }

    let bytes = merged_path.metadata().map(|m| m.len()).unwrap_or(0);
    let mp_str = merged_path.to_string_lossy().into_owned();
    state.downloader.event_bus.emit(
        "export.done",
        json!({
            "batch_id": batch_id,
            "format": "zip",
            "path": mp_str,
            "bytes": bytes,
        }),
    );

    let dl_url = merged_path
        .strip_prefix(&dl_root)
        .ok()
        .map(|rel| format!("/api/downloads/{}", rel.to_string_lossy().replace('\\', "/")));

    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "batch_id": batch_id,
            "path": mp_str,
            "bytes": bytes,
            "file_count": export_files.len(),
            "download_url": dl_url,
        })),
    )
        .into_response()
}

async fn get_thumbnail(
    State(state): State<Wave1State>,
    Path((job_id, idx)): Path<(i64, i64)>,
) -> Response {
    let rel = format!("{job_id}/{idx}.jpg");
    let target = match resolve_safe_under(&state.paths.thumbs_dir, &rel) {
        Ok(p) => p,
        Err(_) => return json_detail(StatusCode::FORBIDDEN, "Access denied"),
    };
    if !target.is_file() {
        return json_detail(StatusCode::NOT_FOUND, "Thumbnail not found");
    }
    let Ok(bytes) = tokio::fs::read(&target).await else {
        return json_detail(StatusCode::NOT_FOUND, "Thumbnail not found");
    };
    (StatusCode::OK, [(header::CONTENT_TYPE, "image/jpeg")], bytes).into_response()
}

async fn open_folder(
    State(state): State<Wave1State>,
    Json(req): Json<OpenFolderRequest>,
) -> Response {
    let dl_root = active_download_dir(&state).await;
    let base_abs = std::fs::canonicalize(&dl_root).unwrap_or(dl_root);
    let raw = req.path.trim();

    let mut target = if raw.is_empty() {
        base_abs.clone()
    } else {
        let p = StdPath::new(raw);
        if p.is_absolute() {
            let res = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
            if res != base_abs && !res.starts_with(&base_abs) {
                return json_detail(StatusCode::FORBIDDEN, "Access denied");
            }
            res
        } else {
            match resolve_safe_under(&base_abs, raw) {
                Ok(t) => t,
                Err(_) => return json_detail(StatusCode::FORBIDDEN, "Access denied"),
            }
        }
    };

    if target.is_file()
        && let Some(parent) = target.parent()
    {
        target = parent.to_path_buf();
    }
    if !target.exists() {
        return json_detail(StatusCode::NOT_FOUND, "Folder not found");
    }

    if std::env::var_os("RUST_ANYTHING_FALLBACK_LOG").is_none()
        && std::env::var_os("MANGADL_NO_OPEN").is_none()
    {
        #[cfg(target_os = "windows")]
        let _ = std::process::Command::new("explorer").arg(&target).spawn();
        #[cfg(target_os = "macos")]
        let _ = std::process::Command::new("open").arg(&target).spawn();
        #[cfg(all(unix, not(target_os = "macos")))]
        let _ = std::process::Command::new("xdg-open").arg(&target).spawn();
    }

    (
        StatusCode::OK,
        Json(json!({ "ok": true, "path": target.to_string_lossy() })),
    )
        .into_response()
}

async fn pick_folder(
    State(state): State<Wave1State>,
    Json(req): Json<PickFolderRequest>,
) -> Response {
    if std::env::var_os("RUST_ANYTHING_FALLBACK_LOG").is_some()
        || std::env::var_os("MANGADL_NO_OPEN").is_some()
    {
        return (
            StatusCode::OK,
            Json(json!({ "ok": true, "cancelled": true, "path": serde_json::Value::Null })),
        )
            .into_response();
    }

    let raw = req.path.trim().to_string();
    let fallback_dir = active_download_dir(&state).await;
    let start_dir = if !raw.is_empty() {
        let p = std::path::PathBuf::from(&raw);
        if p.is_dir() {
            Some(p)
        } else if fallback_dir.is_dir() {
            Some(fallback_dir)
        } else {
            None
        }
    } else if fallback_dir.is_dir() {
        Some(fallback_dir)
    } else {
        None
    };

    let picked = tokio::task::spawn_blocking(move || {
        let mut dialog = rfd::FileDialog::new().set_title("Chọn thư mục lưu truyện");
        if let Some(dir) = start_dir {
            dialog = dialog.set_directory(dir);
        }
        dialog.pick_folder()
    })
    .await;

    match picked {
        Ok(Some(folder)) => (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "cancelled": false,
                "path": folder.to_string_lossy()
            })),
        )
            .into_response(),
        Ok(None) => (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "cancelled": true,
                "path": serde_json::Value::Null
            })),
        )
            .into_response(),
        Err(err) => json_detail(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("Failed to open folder picker: {err}"),
        ),
    }
}

async fn verify_browser_cookies(
    State(state): State<Wave1State>,
    Json(req): Json<VerifyBrowserRequest>,
) -> Response {
    let allow_priv = allow_private(&state).await;
    let clean_url = match validate_target_url(&req.url, allow_priv) {
        Ok(u) => u,
        Err(e) => return app_error_response(e),
    };
    let timeout_sec = req.timeout_sec.clamp(15, 600);
    if let Some(ref bridge) = state.webview_bridge {
        return match bridge
            .verify_cloudflare(&clean_url, req.bounds, &state.cookies, timeout_sec)
            .await
        {
            Ok(res) => {
                state.browser_pool.invalidate_context(&res.domain).await;
                (StatusCode::OK, Json(res)).into_response()
            }
            Err(e) => app_error_response(e),
        };
    }
    match open_interactive_verification(
        &clean_url,
        &state.paths,
        &state.cookies,
        &state.browser_pool,
        timeout_sec,
    )
    .await
    {
        Ok(res) => (StatusCode::OK, Json(res)).into_response(),
        Err(e) => app_error_response(e),
    }
}

async fn resize_verify_browser_cookies(
    State(state): State<Wave1State>,
    Json(bounds): Json<crate::webview_host::VerifyBounds>,
) -> Response {
    let resized = state
        .webview_bridge
        .as_ref()
        .is_some_and(|b| b.resize_verify(bounds));
    (StatusCode::OK, Json(json!({ "ok": true, "resized": resized }))).into_response()
}

async fn finish_verify_browser_cookies(State(state): State<Wave1State>) -> Response {
    let finished = state
        .webview_bridge
        .as_ref()
        .is_some_and(|b| b.finish_verification());
    (StatusCode::OK, Json(json!({ "ok": true, "finished": finished }))).into_response()
}

async fn cancel_verify_browser_cookies(State(state): State<Wave1State>) -> Response {
    let wv_cancelled = state
        .webview_bridge
        .as_ref()
        .is_some_and(|b| b.cancel_verification());
    let cdp_cancelled = state.browser_pool.cancel_interactive_verification();
    (
        StatusCode::OK,
        Json(json!({ "ok": true, "cancelled": wv_cancelled || cdp_cancelled })),
    )
        .into_response()
}

async fn get_app_logs(State(state): State<Wave1State>) -> Response {
    let logs_dir = state.paths.logs_dir.clone();
    let app_log = logs_dir.join("app.log");
    let lines: Vec<String> = tokio::task::spawn_blocking(move || {
        let Ok(raw) = std::fs::read_to_string(&app_log) else {
            return Vec::new();
        };
        let mut all: Vec<String> = raw.lines().map(str::to_string).collect();
        if all.len() > 300 {
            all.drain(..all.len() - 300);
        }
        all
    })
    .await
    .unwrap_or_default();
    let text = lines.join("\n");
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "logs_dir": logs_dir.to_string_lossy(),
            "lines": lines,
            "text": text,
        })),
    )
        .into_response()
}

async fn clear_app_logs(State(state): State<Wave1State>) -> Response {
    let app_log = state.paths.logs_dir.join("app.log");
    let _ = tokio::task::spawn_blocking(move || std::fs::remove_file(&app_log)).await;
    (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
}

async fn stream_events(
    State(state): State<Wave1State>,
) -> Sse<impl Stream<Item = Result<SseFrame, Infallible>>> {
    let rx = state.downloader.event_bus.subscribe();
    let initial = tokio_stream::once(Ok(
        SseFrame::default().event("connected").data(r#"{"ok":true}"#)
    ));
    let updates = BroadcastStream::new(rx).filter_map(|msg| match msg {
        Ok(ev) => {
            let payload = serde_json::to_string(&ev.data).unwrap_or_else(|_| "{}".into());
            Some(Ok(SseFrame::default().event(ev.event).data(payload)))
        }
        Err(_) => None,
    });
    Sse::new(initial.chain(updates))
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(15)).text("ping"))
}
