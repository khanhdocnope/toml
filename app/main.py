import asyncio
import ipaddress
import json
import os
import socket
import sys
from contextlib import asynccontextmanager
from pathlib import Path
from typing import Any, Dict, List, Optional
from urllib.parse import quote, urlparse

from fastapi import FastAPI, File, HTTPException, Query, Request, Response, UploadFile
from fastapi.middleware.cors import CORSMiddleware
from fastapi.responses import FileResponse, JSONResponse, StreamingResponse
from fastapi.staticfiles import StaticFiles
from pydantic import BaseModel, Field

import app.config as config
import app.db as db
from app.errors import AppError
from app.extractors import (
    cancel_interactive_verification,
    get_extractor,
    is_playwright_installed,
    open_interactive_verification,
    playwright_pool,
)
from app.extractors.base import MangaMetadata
from app.services import cookies as cookie_service
from app.services.downloader import downloader_service
from app.services.exporter import export_merged_zip, make_chapter_slug, slugify_vi
from app.services.library import LibraryService, library_service, save_cover_from_source

_VALID_EXPORT_FORMATS = {"folder", "cbz", "zip", "pdf"}
_CHUNK_SIZE = 65536


@asynccontextmanager
async def lifespan(app: FastAPI):
    await db.init_db()
    await downloader_service.start()
    try:
        yield
    finally:
        await downloader_service.stop()
        await db.close_db()


app = FastAPI(
    title="Webtoon & Manga Downloader API",
    version=config.APP_VERSION,
    description="Backend service for resolving, downloading, exporting, and reading Webtoon and Manga offline.",
    lifespan=lifespan,
)

app.add_middleware(
    CORSMiddleware,
    allow_origins=["*"],
    allow_credentials=True,
    allow_methods=["*"],
    allow_headers=["*"],
)


@app.exception_handler(AppError)
async def app_error_handler(_request: Request, exc: AppError):
    return JSONResponse(status_code=exc.http_status, content=exc.to_payload())


# ---------------------------------------------------------------------------
# Security Helpers (SSRF & Path Traversal)
# ---------------------------------------------------------------------------


def _is_blocked_ip(ip_obj: ipaddress._BaseAddress) -> bool:
    return (
        ip_obj.is_private
        or ip_obj.is_loopback
        or ip_obj.is_link_local
        or ip_obj.is_multicast
        or ip_obj.is_reserved
        or ip_obj.is_unspecified
    )


def validate_target_url(url: str, allow_private_hosts: bool = False) -> str:
    """Validate URL scheme/host and block SSRF targets unless allow_private_hosts is True."""
    raw = (url or "").strip()
    parsed = urlparse(raw)
    if parsed.scheme not in ("http", "https") or not parsed.netloc or not parsed.hostname:
        raise AppError("INVALID_URL", detail=f"URL không hợp lệ: {url!r}")

    if allow_private_hosts:
        return raw

    host = parsed.hostname.strip().lower().rstrip(".")
    if host in ("localhost", "ip6-localhost", "ip6-loopback") or host.endswith(
        (".localhost", ".local", ".internal")
    ):
        raise AppError("PRIVATE_HOST_BLOCKED", detail=f"Host bị chặn: {host}")

    try:
        ip_obj = ipaddress.ip_address(host)
        if _is_blocked_ip(ip_obj):
            raise AppError("PRIVATE_HOST_BLOCKED", detail=f"IP bị chặn: {host}")
        return raw
    except ValueError:
        pass

    # Check resolved DNS addresses if resolution succeeds
    try:
        infos = socket.getaddrinfo(host, None, type=socket.SOCK_STREAM)
        for info in infos:
            addr_str = info[4][0].split("%", 1)[0]
            try:
                resolved_ip = ipaddress.ip_address(addr_str)
                if _is_blocked_ip(resolved_ip):
                    raise AppError("PRIVATE_HOST_BLOCKED", detail=f"DNS trỏ về IP nội bộ: {addr_str}")
            except ValueError:
                continue
    except socket.gaierror:
        # Allow domain names when offline or in mocked test environments
        pass

    return raw


def _resolve_safe_under(base_dir: Path, target_str: str) -> Path:
    if "\x00" in (target_str or ""):
        raise HTTPException(status_code=403, detail="Access denied")
    base_resolved = base_dir.resolve()
    raw_path = Path(target_str)
    candidate = (raw_path if raw_path.is_absolute() else (base_resolved / raw_path)).resolve()
    try:
        candidate.relative_to(base_resolved)
    except ValueError as exc:
        raise HTTPException(status_code=403, detail="Access denied") from exc
    return candidate


async def _get_active_download_dir() -> Path:
    try:
        settings = await db.get_all_settings()
        custom = settings.get("download_dir")
        if custom:
            return Path(custom)
    except Exception:
        pass
    return Path(config.DOWNLOAD_DIR)


# ---------------------------------------------------------------------------
# Request Schemas
# ---------------------------------------------------------------------------


class InfoRequest(BaseModel):
    url: str


class ResolveRequest(BaseModel):
    url: str
    kind_hint: Optional[str] = None


class DownloadRequest(BaseModel):
    url: str
    chapter_ids: Optional[List[str]] = Field(default_factory=list)
    formats: Optional[List[str]] = Field(default_factory=lambda: ["folder"])


class CreateJobsRequest(BaseModel):
    series: Optional[Dict[str, Any]] = None
    series_url: Optional[str] = None
    series_title: Optional[str] = None
    chapters: List[Dict[str, Any]] = Field(default_factory=list)
    export_formats: Optional[List[str]] = None
    formats: Optional[List[str]] = None


class ReorderJobsRequest(BaseModel):
    job_ids: List[int] = Field(default_factory=list)


class ExportJobRequest(BaseModel):
    formats: List[str] = Field(default_factory=lambda: ["cbz"])
    force: bool = False


class MergeBatchRequest(BaseModel):
    formats: Optional[List[str]] = None


class OpenFolderRequest(BaseModel):
    path: str = ""


class VerifyBrowserRequest(BaseModel):
    url: str
    timeout_sec: int = 180


class SaveCookiesRequest(BaseModel):
    domain: str
    content: Any


# ---------------------------------------------------------------------------
# New Plan.zip API Endpoints
# ---------------------------------------------------------------------------


@app.get("/api/health")
async def get_health():
    return {
        "ok": True,
        "version": config.APP_VERSION,
        "playwright_installed": is_playwright_installed(),
    }


@app.post("/api/resolve")
async def resolve_url(req: ResolveRequest):
    settings = await db.get_all_settings()
    allow_private = bool(settings.get("allow_private_hosts", False))
    clean_url = validate_target_url(req.url, allow_private_hosts=allow_private)

    try:
        extractor = get_extractor(clean_url)
    except ValueError as exc:
        raise AppError("INVALID_URL", detail=str(exc)) from exc

    hint = (req.kind_hint or "").strip().lower()
    if hint and hint not in ("auto", "series", "chapter"):
        raise AppError("INVALID_URL", detail=f"kind_hint không hợp lệ: {req.kind_hint!r}")

    if hint in ("series", "chapter"):
        try:
            metadata: MangaMetadata = await extractor.fetch_metadata(clean_url, kind_hint=hint)
        except TypeError:
            metadata = await extractor.fetch_metadata(clean_url)
    else:
        metadata = await extractor.fetch_metadata(clean_url)
    downloaded_urls = await db.get_downloaded_chapter_urls()

    chapters_payload = [
        {
            "id": ch.id,
            "url": ch.url,
            "title": ch.title,
            "chapter_number": ch.chapter_number,
            "slug": make_chapter_slug(ch.chapter_number, ch.title),
            "upload_date": ch.upload_date,
            "downloaded": ch.url in downloaded_urls,
        }
        for ch in metadata.chapters
    ]

    return {
        "id": metadata.id,
        "url": metadata.url,
        "kind": metadata.kind,
        "site": metadata.site or metadata.source,
        "title": metadata.title,
        "author": metadata.author,
        "cover_url": metadata.cover_url,
        "description": metadata.description,
        "status": metadata.status,
        "reading_mode": metadata.reading_mode,
        "confidence": metadata.confidence,
        "image_count": metadata.image_count,
        "chapters": chapters_payload,
    }


@app.post("/api/jobs")
async def create_jobs(req: CreateJobsRequest):
    settings = await db.get_all_settings()
    allow_private = bool(settings.get("allow_private_hosts", False))

    series_info = dict(req.series or {})
    if req.series_url and not series_info.get("url"):
        series_info["url"] = req.series_url
    if req.series_title and not series_info.get("title"):
        series_info["title"] = req.series_title

    if series_info.get("url"):
        validate_target_url(str(series_info["url"]), allow_private_hosts=allow_private)

    if not req.chapters:
        raise AppError("INVALID_URL", message="Chưa chọn chapter nào để tải.", http_status=400)

    for ch in req.chapters:
        ch_url = ch.get("url")
        if not ch_url:
            raise AppError("INVALID_URL", message="Thiếu URL chapter.", http_status=400)
        validate_target_url(str(ch_url), allow_private_hosts=allow_private)

    formats = req.export_formats if req.export_formats is not None else req.formats
    if formats:
        for fmt in formats:
            if str(fmt).lower().strip() not in _VALID_EXPORT_FORMATS:
                raise HTTPException(
                    status_code=400,
                    detail=f"Invalid format '{fmt}'. Allowed: {sorted(_VALID_EXPORT_FORMATS)}",
                )

    return await downloader_service.create_batch_jobs(
        series_info=series_info,
        chapters=req.chapters,
        export_formats=formats,
    )


@app.get("/api/jobs")
async def list_jobs(
    status: Optional[str] = Query(default=None),
    limit: int = Query(default=100, ge=1, le=500),
    offset: int = Query(default=0, ge=0),
):
    return await downloader_service.list_jobs_enriched(status=status, limit=limit, offset=offset)


@app.post("/api/jobs/reorder")
async def reorder_jobs(req: ReorderJobsRequest):
    await downloader_service.reorder_jobs(req.job_ids)
    return {"ok": True, "job_ids": req.job_ids}


@app.post("/api/jobs/pause-all")
async def pause_all_jobs():
    count = await downloader_service.pause_all()
    return {"ok": True, "paused": count}


@app.get("/api/jobs/{job_id}")
async def get_job_detail(
    job_id: int,
    limit: int = Query(default=200, ge=1, le=2000),
    offset: int = Query(default=0, ge=0),
):
    detail = await downloader_service.get_job_detail(job_id, limit=limit, offset=offset)
    if detail is None:
        raise HTTPException(status_code=404, detail="Job not found")
    return detail


@app.post("/api/jobs/{job_id}/pause")
async def pause_job(job_id: int):
    res = await downloader_service.pause_job(job_id)
    if res is None:
        raise HTTPException(status_code=404, detail="Job not found")
    return res


@app.post("/api/jobs/{job_id}/resume")
async def resume_job(job_id: int):
    res = await downloader_service.resume_job(job_id)
    if res is None:
        raise HTTPException(status_code=404, detail="Job not found")
    return res


@app.post("/api/jobs/{job_id}/cancel")
async def cancel_job(job_id: int):
    res = await downloader_service.cancel_job(job_id)
    if res is None:
        raise HTTPException(status_code=404, detail="Job not found")
    return res


@app.post("/api/jobs/{job_id}/retry")
async def retry_job(job_id: int):
    res = await downloader_service.retry_job(job_id)
    if res is None:
        raise HTTPException(status_code=404, detail="Job not found")
    return res


@app.post("/api/jobs/{job_id}/retry-failed")
async def retry_failed_images(job_id: int):
    res = await downloader_service.retry_failed_images(job_id)
    if res is None:
        raise HTTPException(status_code=404, detail="Job not found")
    return res


@app.post("/api/jobs/{job_id}/export")
async def export_job(job_id: int, req: ExportJobRequest):
    for fmt in req.formats:
        if fmt.lower().strip() not in _VALID_EXPORT_FORMATS:
            raise HTTPException(
                status_code=400,
                detail=f"Invalid format '{fmt}'. Allowed: {sorted(_VALID_EXPORT_FORMATS)}",
            )
    return await downloader_service.export_job(job_id, formats=req.formats, force=req.force)


@app.delete("/api/jobs/{job_id}")
async def delete_job(job_id: int, delete_files: bool = Query(default=False)):
    deleted = await downloader_service.delete_job(job_id, delete_files=delete_files)
    if not deleted:
        raise HTTPException(status_code=404, detail="Job not found")
    return {"ok": True, "job_id": job_id}


@app.get("/api/jobs/{job_id}/download")
async def download_job_export(job_id: int, format: str = Query(default="cbz")):
    fmt = format.lower().strip()
    if fmt not in {"cbz", "zip", "pdf"}:
        raise HTTPException(status_code=400, detail="Format must be cbz, zip, or pdf")

    job = await db.get_job(job_id)
    if job is None:
        raise HTTPException(status_code=404, detail="Job not found")

    target_file: Optional[Path] = None
    exports = await db.get_job_exports(job_id)
    for exp in reversed(exports):
        if str(exp.get("format") or "").lower() == fmt and exp.get("path"):
            p = Path(exp["path"])
            if p.is_file():
                target_file = p
                break

    if target_file is None and job.get("output_dir") and job.get("chapter_slug"):
        candidate = Path(job["output_dir"]) / "_exports" / f"{job['chapter_slug']}.{fmt}"
        if candidate.is_file():
            target_file = candidate

    if target_file is None or not target_file.is_file():
        raise HTTPException(status_code=404, detail=f"Exported {fmt} file not found for job {job_id}")

    media_types = {
        "cbz": "application/vnd.comicbook+zip",
        "zip": "application/zip",
        "pdf": "application/pdf",
    }
    file_size = target_file.stat().st_size

    def _file_iterator():
        with open(target_file, "rb") as f:
            while True:
                chunk = f.read(_CHUNK_SIZE)
                if not chunk:
                    break
                yield chunk

    encoded_name = quote(target_file.name)
    headers = {
        "Content-Length": str(file_size),
        "Content-Disposition": f"attachment; filename*=UTF-8''{encoded_name}",
    }
    return StreamingResponse(
        _file_iterator(),
        media_type=media_types.get(fmt, "application/octet-stream"),
        headers=headers,
    )


@app.post("/api/batches/{batch_id}/export-merged")
async def export_merged_batch(batch_id: int, req: Optional[MergeBatchRequest] = None):
    wanted_formats = [
        f.lower().strip() for f in (req.formats if req and req.formats else ["cbz"]) if f
    ]
    all_jobs = await db.list_jobs(limit=1000, offset=0)
    batch_jobs = [j for j in all_jobs if j.get("batch_id") == batch_id]
    if not batch_jobs:
        raise HTTPException(status_code=404, detail="Batch not found")

    export_files: List[Path] = []
    series_dir: Optional[Path] = None
    series_slug = batch_jobs[0].get("series_slug") or f"batch-{batch_id}"

    for j in batch_jobs:
        if series_dir is None and j.get("output_dir"):
            series_dir = Path(j["output_dir"])
        exps = await db.get_job_exports(int(j["id"]))
        for exp in exps:
            efmt = str(exp.get("format") or "").lower()
            epath = exp.get("path")
            if epath and (not wanted_formats or efmt in wanted_formats):
                p = Path(epath)
                if p.is_file():
                    export_files.append(p)

    if not export_files:
        raise AppError(
            "EXPORT_FAILED",
            message="Không tìm thấy tệp CBZ/PDF/ZIP nào trong batch để gộp.",
            hint="Đảm bảo các chapter trong batch đã tải và xuất thành công.",
            http_status=422,
        )

    download_root = await _get_active_download_dir()
    base_out = series_dir or (download_root / slugify_vi(series_slug))
    merged_path = base_out / "_exports" / f"{slugify_vi(series_slug)}-batch-{batch_id}-merged.zip"
    await asyncio.to_thread(export_merged_zip, export_files, merged_path)

    downloader_service.event_bus.emit(
        "export.done",
        {
            "batch_id": batch_id,
            "format": "zip",
            "path": str(merged_path),
            "bytes": merged_path.stat().st_size,
        },
    )

    try:
        rel = merged_path.relative_to(download_root.resolve()).as_posix()
        dl_url = f"/api/downloads/{rel}"
    except ValueError:
        dl_url = None

    return {
        "ok": True,
        "batch_id": batch_id,
        "path": str(merged_path),
        "bytes": merged_path.stat().st_size,
        "file_count": len(export_files),
        "download_url": dl_url,
    }


@app.get("/api/thumbs/{job_id}/{idx}")
async def get_thumbnail(job_id: int, idx: int):
    thumb_path = _resolve_safe_under(Path(config.THUMBS_DIR), f"{job_id}/{idx}.jpg")
    if not thumb_path.is_file():
        raise HTTPException(status_code=404, detail="Thumbnail not found")
    return FileResponse(thumb_path, media_type="image/jpeg")


@app.post("/api/open-folder")
async def open_folder(req: OpenFolderRequest):
    download_root = await _get_active_download_dir()
    base_resolved = download_root.resolve()
    raw_target = (req.path or "").strip()

    if not raw_target:
        target = base_resolved
    else:
        candidate = Path(raw_target)
        # Allow opening either configured download_dir or a subfolder inside it
        if candidate.is_absolute():
            resolved = candidate.resolve()
            if resolved != base_resolved:
                try:
                    resolved.relative_to(base_resolved)
                except ValueError as exc:
                    raise HTTPException(status_code=403, detail="Access denied") from exc
            target = resolved
        else:
            target = _resolve_safe_under(base_resolved, raw_target)

    if target.is_file():
        target = target.parent
    if not target.exists():
        raise HTTPException(status_code=404, detail="Folder not found")

    if not os.getenv("PYTEST_CURRENT_TEST"):
        try:
            if sys.platform.startswith("win"):
                os.startfile(str(target))  # type: ignore[attr-defined]
            elif sys.platform == "darwin":
                import subprocess
                subprocess.Popen(["open", str(target)])
            else:
                import subprocess
                subprocess.Popen(["xdg-open", str(target)])
        except Exception:
            pass

    return {"ok": True, "path": str(target)}


@app.get("/api/settings")
async def get_settings():
    return await db.get_all_settings()


@app.put("/api/settings")
async def update_settings(patch: Dict[str, Any]):
    allowed_keys = set(config.DEFAULT_SETTINGS.keys())
    clean_patch: Dict[str, Any] = {}
    for k, v in patch.items():
        if k in allowed_keys:
            clean_patch[k] = v

    if "max_parallel_chapters" in clean_patch:
        clean_patch["max_parallel_chapters"] = max(1, min(6, int(clean_patch["max_parallel_chapters"])))
    if "max_parallel_images" in clean_patch:
        clean_patch["max_parallel_images"] = max(1, min(12, int(clean_patch["max_parallel_images"])))
    if "max_connections_per_domain" in clean_patch:
        clean_patch["max_connections_per_domain"] = max(1, min(16, int(clean_patch["max_connections_per_domain"])))
    if "playwright_max_pages" in clean_patch:
        val = max(1, min(6, int(clean_patch["playwright_max_pages"])))
        clean_patch["playwright_max_pages"] = val
        playwright_pool.set_max_pages(val)
    if "max_retries" in clean_patch:
        clean_patch["max_retries"] = max(0, min(10, int(clean_patch["max_retries"])))

    updated = await db.save_settings(clean_patch)
    downloader_service.event_bus.emit("settings.updated", {"settings": updated})
    return updated


@app.get("/api/cookies")
async def get_cookies():
    return cookie_service.list_cookies()


@app.post("/api/cookies")
async def save_cookies(req: SaveCookiesRequest):
    try:
        res = cookie_service.save_cookies(req.domain, req.content)
        await playwright_pool.invalidate_context(res["domain"])
        return res
    except ValueError as exc:
        raise HTTPException(status_code=400, detail=str(exc)) from exc


@app.post("/api/cookies/verify-browser")
async def verify_browser_cookies(req: VerifyBrowserRequest):
    settings = await db.get_all_settings()
    allow_private = bool(settings.get("allow_private_hosts", False))
    clean_url = validate_target_url(req.url, allow_private_hosts=allow_private)
    timeout_sec = max(15, min(600, int(req.timeout_sec)))
    return await open_interactive_verification(clean_url, timeout_sec=timeout_sec)


@app.post("/api/cookies/verify-browser/cancel")
async def cancel_verify_browser_cookies():
    cancelled = cancel_interactive_verification()
    return {"ok": True, "cancelled": cancelled}


@app.delete("/api/cookies/{domain}")
async def delete_cookies(domain: str):
    try:
        deleted = cookie_service.delete_cookies(domain)
        await playwright_pool.invalidate_context(domain)
    except ValueError as exc:
        raise HTTPException(status_code=400, detail=str(exc)) from exc
    if not deleted:
        raise HTTPException(status_code=404, detail="Cookies not found")
    return {"ok": True, "domain": domain}


@app.get("/api/events")
async def stream_events(request: Request):
    """Global Server-Sent Events stream with 15s heartbeat."""

    async def event_generator():
        q = downloader_service.event_bus.subscribe()
        try:
            yield f"event: connected\ndata: {json.dumps({'ok': True})}\n\n"
            while True:
                if await request.is_disconnected():
                    break
                try:
                    msg = await asyncio.wait_for(q.get(), timeout=15.0)
                    ev_type = msg.get("event", "message")
                    payload = json.dumps(msg.get("data", {}), ensure_ascii=False)
                    yield f"event: {ev_type}\ndata: {payload}\n\n"
                except asyncio.TimeoutError:
                    yield ": ping\n\n"
        finally:
            downloader_service.event_bus.unsubscribe(q)

    return StreamingResponse(
        event_generator(),
        media_type="text/event-stream",
        headers={
            "Cache-Control": "no-cache",
            "Connection": "keep-alive",
            "X-Accel-Buffering": "no",
        },
    )


# ---------------------------------------------------------------------------
# Existing / Legacy API Endpoints (Preserved for Backwards Compatibility)
# ---------------------------------------------------------------------------


@app.post("/api/info")
async def get_info(req: InfoRequest):
    """Extract metadata and chapter list for a given URL."""
    try:
        settings = await db.get_all_settings()
        validate_target_url(req.url, allow_private_hosts=bool(settings.get("allow_private_hosts", False)))
        extractor = get_extractor(req.url)
        metadata: MangaMetadata = await extractor.fetch_metadata(req.url)
    except AppError as e:
        raise HTTPException(status_code=400, detail=e.message) from e
    except ValueError as e:
        raise HTTPException(status_code=400, detail=str(e)) from e
    except Exception as e:
        raise HTTPException(status_code=400, detail=f"Failed to fetch metadata: {str(e)}") from e

    return {
        "id": metadata.id,
        "title": metadata.title,
        "description": metadata.description,
        "cover_url": metadata.cover_url,
        "author": metadata.author,
        "status": metadata.status,
        "source": metadata.source,
        "url": metadata.url,
        "kind": metadata.kind,
        "reading_mode": metadata.reading_mode,
        "confidence": metadata.confidence,
        "site": metadata.site,
        "chapter_count": len(metadata.chapters),
        "chapters": [
            {
                "id": ch.id,
                "title": ch.title,
                "chapter_number": ch.chapter_number,
                "url": ch.url,
                "upload_date": ch.upload_date,
            }
            for ch in metadata.chapters
        ],
    }


@app.post("/api/download")
async def start_download(req: DownloadRequest):
    """Start asynchronous download for the selected chapters and export formats."""
    try:
        settings = await db.get_all_settings()
        validate_target_url(req.url, allow_private_hosts=bool(settings.get("allow_private_hosts", False)))
        get_extractor(req.url)
    except AppError as e:
        raise HTTPException(status_code=400, detail=e.message) from e
    except ValueError as e:
        raise HTTPException(status_code=400, detail=str(e)) from e

    formats = req.formats if req.formats else ["folder"]
    for f in formats:
        if f.lower() not in _VALID_EXPORT_FORMATS:
            raise HTTPException(
                status_code=400,
                detail=f"Invalid format '{f}'. Allowed: {sorted(_VALID_EXPORT_FORMATS)}",
            )

    task = downloader_service.create_task(
        url=req.url,
        chapter_ids=req.chapter_ids or [],
        formats=formats,
    )
    return {"task_id": task.task_id, "status": "queued"}


@app.get("/api/tasks")
async def get_all_tasks():
    return downloader_service.get_all_tasks()


@app.post("/api/tasks/{task_id}/cancel")
async def cancel_task(task_id: str):
    success = downloader_service.cancel_task(task_id)
    if not success:
        raise HTTPException(status_code=404, detail="Task not found")
    return {"status": "cancelled", "task_id": task_id}


@app.delete("/api/tasks/{task_id}")
async def delete_task(task_id: str):
    success = downloader_service.remove_task(task_id)
    if not success:
        raise HTTPException(status_code=404, detail="Task not found")
    return {"status": "deleted", "task_id": task_id}


@app.delete("/api/tasks")
async def clear_finished_tasks():
    count = downloader_service.clear_finished_tasks()
    return {"cleared": count}


@app.get("/api/progress/{task_id}")
async def get_progress(task_id: str):
    task = downloader_service.get_task(task_id)
    if not task:
        raise HTTPException(status_code=404, detail="Task not found")

    async def event_generator():
        q = task.subscribe()
        try:
            while True:
                try:
                    data = await asyncio.wait_for(q.get(), timeout=15.0)
                    yield f"data: {json.dumps(data)}\n\n"
                    if data.get("status") in ("completed", "failed", "cancelled"):
                        break
                except asyncio.TimeoutError:
                    yield ": ping\n\n"
        finally:
            task.unsubscribe(q)

    return StreamingResponse(
        event_generator(),
        media_type="text/event-stream",
        headers={
            "Cache-Control": "no-cache",
            "Connection": "keep-alive",
            "X-Accel-Buffering": "no",
        },
    )


@app.get("/api/library")
async def get_library():
    """Scan and retrieve all downloaded manga in the library."""
    try:
        download_root = await _get_active_download_dir()
        svc = LibraryService(download_dir=download_root) if download_root != library_service.download_dir else library_service
        return svc.scan_library()
    except Exception as e:
        raise HTTPException(status_code=500, detail=f"Failed to scan library: {str(e)}") from e


class LibraryMetadataUpdateRequest(BaseModel):
    title: Optional[str] = None
    cover_url: Optional[str] = None


@app.patch("/api/library/{manga_id}")
async def update_library_manga(manga_id: str, req: LibraryMetadataUpdateRequest):
    """Update title and/or cover image for a downloaded manga in the library."""
    try:
        download_root = await _get_active_download_dir()
        svc = LibraryService(download_dir=download_root) if download_root != library_service.download_dir else library_service
        manga_dir = svc._find_manga_dir(manga_id)

        cover_source = (req.cover_url or "").strip() if req.cover_url is not None else None
        if cover_source and cover_source.startswith(("http://", "https://")):
            settings = await db.get_settings()
            allow_private = bool(settings.get("allow_private_hosts", False))
            validate_target_url(cover_source, allow_private_hosts=allow_private)

        entry = svc.update_manga_metadata(
            manga_id,
            title=req.title,
            cover_url=cover_source,
        )
        if cover_source:
            saved = await save_cover_from_source(
                manga_dir,
                cover_source,
                referer=str(entry.get("url") or ""),
                overwrite=True,
            )
            if saved is None:
                raise HTTPException(status_code=400, detail="Không thể tải hoặc giải mã ảnh bìa từ nguồn đã cung cấp.")
            entry = svc._scan_manga_dir(manga_dir, include_empty=True) or entry
        return entry
    except FileNotFoundError as e:
        raise HTTPException(status_code=404, detail=str(e)) from e
    except HTTPException:
        raise
    except Exception as e:
        raise HTTPException(status_code=500, detail=f"Failed to update manga metadata: {str(e)}") from e


@app.post("/api/library/{manga_id}/cover")
async def upload_library_manga_cover(manga_id: str, file: UploadFile = File(...)):
    """Upload a local image file to replace the manga cover in the library."""
    try:
        download_root = await _get_active_download_dir()
        svc = LibraryService(download_dir=download_root) if download_root != library_service.download_dir else library_service
        data = await file.read()
        if not data:
            raise HTTPException(status_code=400, detail="Tệp ảnh bìa rỗng.")
        if len(data) > 15 * 1024 * 1024:
            raise HTTPException(status_code=400, detail="Ảnh bìa vượt quá giới hạn 15MB.")
        return svc.save_uploaded_cover(
            manga_id,
            data,
            filename=file.filename or "",
            content_type=file.content_type or "",
        )
    except FileNotFoundError as e:
        raise HTTPException(status_code=404, detail=str(e)) from e
    except HTTPException:
        raise
    except Exception as e:
        raise HTTPException(status_code=500, detail=f"Failed to upload cover: {str(e)}") from e


@app.delete("/api/library/{manga_id}")
async def delete_library_manga(manga_id: str, delete_history: bool = Query(default=True)):
    """Delete a manga folder from the library and optionally remove matching history jobs."""
    try:
        download_root = await _get_active_download_dir()
        svc = LibraryService(download_dir=download_root) if download_root != library_service.download_dir else library_service
        deleted_dir = svc.delete_manga(manga_id)
    except FileNotFoundError as e:
        raise HTTPException(status_code=404, detail=str(e)) from e
    except Exception as e:
        raise HTTPException(status_code=500, detail=f"Failed to delete manga: {str(e)}") from e

    removed_jobs = 0
    if delete_history:
        target_name = deleted_dir.name.lower()
        all_jobs = await db.list_jobs(limit=1000, offset=0)
        for job in all_jobs:
            slug = str(job.get("series_slug") or "").lower()
            out_name = Path(job["output_dir"]).name.lower() if job.get("output_dir") else ""
            if slug == target_name or out_name == target_name or slug == manga_id.lower():
                if await downloader_service.delete_job(int(job["id"]), delete_files=False):
                    removed_jobs += 1

    return {"ok": True, "manga_id": manga_id, "removed_jobs": removed_jobs}


@app.get("/api/read/{manga_id}/{chapter_id:path}/page/{page_idx}")
async def read_archive_page(manga_id: str, chapter_id: str, page_idx: int):
    """Serve a single page directly from a CBZ/ZIP archive."""
    try:
        download_root = await _get_active_download_dir()
        svc = LibraryService(download_dir=download_root) if download_root != library_service.download_dir else library_service
        data, mime = svc.get_archive_page_data(manga_id, chapter_id, page_idx)
        return Response(content=data, media_type=mime)
    except FileNotFoundError as e:
        raise HTTPException(status_code=404, detail=str(e)) from e
    except IndexError as e:
        raise HTTPException(status_code=400, detail=str(e)) from e
    except Exception as e:
        raise HTTPException(status_code=500, detail=str(e)) from e


@app.get("/api/read/{manga_id}/{chapter_id:path}")
async def read_chapter(manga_id: str, chapter_id: str):
    """Get list of page URLs for reading a chapter offline."""
    try:
        download_root = await _get_active_download_dir()
        svc = LibraryService(download_dir=download_root) if download_root != library_service.download_dir else library_service
        return svc.get_chapter_pages(manga_id, chapter_id)
    except FileNotFoundError as e:
        raise HTTPException(status_code=404, detail=str(e)) from e
    except Exception as e:
        raise HTTPException(status_code=500, detail=str(e)) from e


@app.get("/api/downloads/{file_path:path}")
async def serve_downloaded_file(file_path: str):
    """Serve downloaded manga files (images, covers, cbz, zip, pdf) with path traversal protection."""
    download_root = await _get_active_download_dir()
    target_path = _resolve_safe_under(download_root, file_path)
    if not target_path.exists() or not target_path.is_file():
        raise HTTPException(status_code=404, detail="File not found")
    return FileResponse(target_path)


static_dir = config.BUNDLE_DIR / "app" / "static"
if static_dir.exists():
    app.mount("/static", StaticFiles(directory=str(static_dir)), name="static")

    @app.get("/")
    async def serve_index():
        index_file = static_dir / "index.html"
        if index_file.exists():
            return FileResponse(str(index_file))
        return {"status": "ok", "message": "Webtoon Downloader API is active."}
else:
    @app.get("/")
    async def serve_index_fallback():
        return {"status": "ok", "message": "Webtoon Downloader API is active."}
