import asyncio
import base64
import json
import logging
import posixpath
import random
import shutil
import uuid
from dataclasses import asdict, dataclass, field
from datetime import datetime, timezone
from email.utils import parsedate_to_datetime
from pathlib import Path
from typing import Any, Callable, Dict, List, Optional, Tuple
from urllib.parse import urlparse, urlunparse

import aiofiles
import httpx

import app.config as config
import app.db as db
from app.errors import AppError
from app.extractors import download_via_playwright, get_extractor, playwright_pool
from app.extractors.base import ChapterInfo, MangaMetadata
from app.services.cookies import get_httpx_cookies
from app.services.library import save_cover_from_source
from app.services.exporter import (
    export_chapter,
    make_chapter_slug,
    sanitize_filename,
    slugify_vi,
)
from app.services.validate import (
    check_disk_space,
    generate_thumbnail,
    validate_image_bytes,
    write_bytes_atomic,
)

# Keep module-level DOWNLOAD_DIR symbol so legacy tests can patch it cleanly
DOWNLOAD_DIR = config.DOWNLOAD_DIR

logger = logging.getLogger(__name__)

_ACTIVE_JOB_STATUSES = {"queued", "resolving", "downloading", "exporting"}
_IMAGE_EXTS = (".jpg", ".jpeg", ".png", ".webp", ".avif", ".gif", ".bmp")
_GALLERY_FALLBACK_EXTS = (".jpg", ".png", ".webp", ".jpeg")


def _alternate_ext_urls(img_url: str) -> List[str]:
    parsed = urlparse(img_url)
    stem, ext = posixpath.splitext(parsed.path)
    ext_l = ext.lower()
    if ext_l not in _IMAGE_EXTS:
        return []
    out: List[str] = []
    for cand_ext in _GALLERY_FALLBACK_EXTS:
        if cand_ext == ext_l:
            continue
        out.append(urlunparse(parsed._replace(path=f"{stem}{cand_ext}")))
    return out


def _now_iso() -> str:
    return datetime.now(timezone.utc).isoformat()


def _parse_retry_after(value: Optional[str]) -> Optional[float]:
    if not value:
        return None
    raw = value.strip()
    if raw.isdigit():
        return float(raw)
    try:
        dt = parsedate_to_datetime(raw)
        if dt.tzinfo is None:
            dt = dt.replace(tzinfo=timezone.utc)
        delta = (dt - datetime.now(timezone.utc)).total_seconds()
        return max(0.0, delta)
    except Exception:
        return None


def _parse_chapter_number(raw: Any) -> Tuple[Optional[float], str]:
    if raw is None or raw == "":
        return None, ""
    text = str(raw).strip()
    try:
        return float(text), text
    except (TypeError, ValueError):
        return None, text


class EventBus:
    """Global SSE event bus supporting typed events and throttled job updates."""

    def __init__(self, job_throttle_sec: float = 0.2) -> None:
        self._subscribers: List[asyncio.Queue] = []
        self._job_throttle_sec = job_throttle_sec
        self._last_job_emit: Dict[int, float] = {}

    def subscribe(self) -> asyncio.Queue:
        q: asyncio.Queue = asyncio.Queue(maxsize=500)
        self._subscribers.append(q)
        return q

    def unsubscribe(self, q: asyncio.Queue) -> None:
        if q in self._subscribers:
            self._subscribers.remove(q)

    def emit(self, event_type: str, data: Dict[str, Any]) -> None:
        payload = {"event": event_type, "data": data}
        dead: List[asyncio.Queue] = []
        for q in list(self._subscribers):
            try:
                if q.full():
                    try:
                        q.get_nowait()
                    except asyncio.QueueEmpty:
                        pass
                q.put_nowait(payload)
            except Exception:
                dead.append(q)
        for q in dead:
            self.unsubscribe(q)

    def emit_job_updated(self, job: Dict[str, Any], force: bool = False) -> None:
        job_id = int(job["id"])
        now = asyncio.get_running_loop().time() if self._has_loop() else 0.0
        last = self._last_job_emit.get(job_id, -1.0)
        if not force and last >= 0.0 and (now - last) < self._job_throttle_sec:
            return
        self._last_job_emit[job_id] = now
        self.emit("job.updated", job)

    @staticmethod
    def _has_loop() -> bool:
        try:
            asyncio.get_running_loop()
            return True
        except RuntimeError:
            return False


# ---------------------------------------------------------------------------
# Legacy task dataclasses (kept for /api/download, /api/tasks, /api/progress)
# ---------------------------------------------------------------------------


@dataclass
class DownloadProgress:
    task_id: str
    status: str  # pending, fetching_info, downloading, exporting, completed, failed, cancelled
    manga_id: str = ""
    manga_title: str = ""
    current_chapter: str = ""
    total_chapters: int = 0
    completed_chapters: int = 0
    current_page: int = 0
    total_pages: int = 0
    percent: float = 0.0
    message: str = ""
    error: Optional[str] = None
    created_files: List[str] = field(default_factory=list)
    created_at: str = ""


class DownloadTask:
    def __init__(self, task_id: str, url: str, chapter_ids: List[str], formats: List[str]):
        self.task_id = task_id
        self.url = url
        self.chapter_ids = chapter_ids
        self.formats = formats
        self.created_at = datetime.now().strftime("%Y-%m-%d %H:%M:%S")
        self.progress = DownloadProgress(
            task_id=task_id,
            status="pending",
            message="Task queued",
            created_at=self.created_at,
        )
        self.subscribers: List[asyncio.Queue] = []
        self._cancelled = False

    def cancel(self) -> None:
        self._cancelled = True
        self.progress.status = "cancelled"
        self.progress.message = "Task cancelled by user"
        self.broadcast()

    def broadcast(self) -> None:
        data = asdict(self.progress)
        dead_queues = []
        for q in self.subscribers:
            try:
                q.put_nowait(data)
            except asyncio.QueueFull:
                pass
            except Exception:
                dead_queues.append(q)
        for dq in dead_queues:
            if dq in self.subscribers:
                self.subscribers.remove(dq)

    def subscribe(self) -> asyncio.Queue:
        q: asyncio.Queue = asyncio.Queue(maxsize=100)
        q.put_nowait(asdict(self.progress))
        self.subscribers.append(q)
        return q

    def unsubscribe(self, q: asyncio.Queue) -> None:
        if q in self.subscribers:
            self.subscribers.remove(q)


class DownloaderService:
    def __init__(
        self,
        http_client_factory: Optional[Callable[..., httpx.AsyncClient]] = None,
        base_backoff_sec: float = 1.0,
    ) -> None:
        # Legacy task store
        self.tasks: Dict[str, DownloadTask] = {}
        self.semaphore = asyncio.Semaphore(config.MAX_CONCURRENT_DOWNLOADS)

        # Persistent queue state
        self.event_bus = EventBus()
        self.http_client_factory = http_client_factory or httpx.AsyncClient
        self.base_backoff_sec = base_backoff_sec

        self._running = False
        self._stop_event: Optional[asyncio.Event] = None
        self._wake_event: Optional[asyncio.Event] = None
        self._dispatcher_task: Optional[asyncio.Task] = None
        self._active_job_tasks: Dict[int, asyncio.Task] = {}
        self._paused_jobs: set[int] = set()
        self._cancelled_jobs: set[int] = set()
        self._domain_semaphores: Dict[Tuple[str, int], asyncio.Semaphore] = {}
        self._job_logs: Dict[int, List[Dict[str, Any]]] = {}

    # ------------------------------------------------------------------
    # Lifecycle & Worker Dispatcher
    # ------------------------------------------------------------------

    async def start(self) -> None:
        if self._running:
            return
        await db.init_db()
        settings = await self._get_settings()
        playwright_pool.set_max_pages(int(settings.get("playwright_max_pages", 2)))
        self._running = True
        self._stop_event = asyncio.Event()
        self._wake_event = asyncio.Event()
        await self.resume()
        self._dispatcher_task = asyncio.create_task(self._dispatcher_loop())

    async def stop(self) -> None:
        self._running = False
        if self._stop_event is not None:
            self._stop_event.set()
        if self._wake_event is not None:
            self._wake_event.set()

        for task in list(self._active_job_tasks.values()):
            task.cancel()
        if self._active_job_tasks:
            await asyncio.gather(*self._active_job_tasks.values(), return_exceptions=True)
        self._active_job_tasks.clear()

        if self._dispatcher_task is not None:
            self._dispatcher_task.cancel()
            try:
                await self._dispatcher_task
            except asyncio.CancelledError:
                pass
            self._dispatcher_task = None

        await playwright_pool.close()

    async def resume(self) -> int:
        count = await db.reset_interrupted_jobs()
        self._wake_dispatcher()
        return count

    def _wake_dispatcher(self) -> None:
        if self._wake_event is not None:
            self._wake_event.set()

    def _ensure_worker_started(self) -> None:
        if self._running and (self._dispatcher_task is None or self._dispatcher_task.done()):
            self._wake_event = self._wake_event or asyncio.Event()
            self._stop_event = self._stop_event or asyncio.Event()
            self._dispatcher_task = asyncio.create_task(self._dispatcher_loop())

    async def _get_settings(self) -> Dict[str, Any]:
        try:
            return await db.get_all_settings()
        except Exception:
            return dict(config.DEFAULT_SETTINGS)

    def _get_domain_semaphore(self, domain: str, limit: int) -> asyncio.Semaphore:
        safe_limit = max(1, int(limit))
        key = (domain or "default", safe_limit)
        sem = self._domain_semaphores.get(key)
        if sem is None:
            sem = asyncio.Semaphore(safe_limit)
            self._domain_semaphores[key] = sem
        return sem

    def _log(self, job_id: int, level: str, message: str) -> None:
        entry = {
            "job_id": job_id,
            "level": level,
            "message": message,
            "time": _now_iso(),
        }
        buf = self._job_logs.setdefault(job_id, [])
        buf.append(entry)
        if len(buf) > 200:
            del buf[:-200]
        self.event_bus.emit("log", entry)

    def get_job_logs(self, job_id: int) -> List[Dict[str, Any]]:
        return list(self._job_logs.get(job_id, []))

    async def _dispatcher_loop(self) -> None:
        while self._running:
            try:
                if self._wake_event is not None:
                    self._wake_event.clear()

                settings = await self._get_settings()
                max_chapters = max(1, int(settings.get("max_parallel_chapters", 2)))

                # Prune finished asyncio tasks
                for jid, t in list(self._active_job_tasks.items()):
                    if t.done():
                        self._active_job_tasks.pop(jid, None)

                slots = max_chapters - len(self._active_job_tasks)
                if slots > 0:
                    queued = await db.list_jobs(status="queued", limit=50, offset=0)
                    for job in queued:
                        if slots <= 0:
                            break
                        jid = int(job["id"])
                        if jid in self._active_job_tasks:
                            continue
                        if jid in self._paused_jobs or jid in self._cancelled_jobs:
                            continue
                        task = asyncio.create_task(self._run_job_wrapper(jid))
                        self._active_job_tasks[jid] = task
                        slots -= 1

                if self._stop_event is not None and self._stop_event.is_set():
                    break

                if self._wake_event is not None:
                    try:
                        await asyncio.wait_for(self._wake_event.wait(), timeout=2.0)
                    except asyncio.TimeoutError:
                        pass
                else:
                    await asyncio.sleep(1.0)
            except asyncio.CancelledError:
                break
            except Exception as exc:
                logger.exception("Dispatcher loop error: %s", exc)
                await asyncio.sleep(1.0)

    async def _run_job_wrapper(self, job_id: int) -> None:
        try:
            await self.run_job(job_id)
        except asyncio.CancelledError:
            pass
        except Exception as exc:
            logger.exception("Unhandled error in job %s: %s", job_id, exc)
        finally:
            self._active_job_tasks.pop(job_id, None)
            self._wake_dispatcher()

    # ------------------------------------------------------------------
    # Persistent Queue API Methods
    # ------------------------------------------------------------------

    async def create_batch_jobs(
        self,
        series_info: Dict[str, Any],
        chapters: List[Dict[str, Any]],
        export_formats: Optional[List[str]] = None,
    ) -> Dict[str, Any]:
        settings = await self._get_settings()
        formats = [f.lower().strip() for f in (export_formats or settings.get("default_formats") or ["cbz"]) if f]
        if not formats:
            formats = ["cbz"]

        series_url = str(series_info.get("url") or "").strip()
        if not series_url and chapters:
            series_url = str(chapters[0].get("url") or "").strip()
        series_title = str(series_info.get("title") or "Untitled").strip() or "Untitled"
        series_slug = slugify_vi(series_title)
        domain = urlparse(series_url).netloc.lower() if series_url else ""

        download_root = Path(settings.get("download_dir") or config.DOWNLOAD_DIR)
        series_dir = download_root / series_slug

        series_cover_url = str(series_info.get("cover_url") or "").strip()
        series_author = str(series_info.get("author") or "Unknown").strip() or "Unknown"
        series_description = str(series_info.get("description") or "").strip()
        if series_cover_url or series_title != "Untitled":
            try:
                series_dir.mkdir(parents=True, exist_ok=True)
                meta_file = series_dir / "metadata.json"
                meta_payload: Dict[str, Any] = {}
                if meta_file.is_file():
                    try:
                        meta_payload = json.loads(meta_file.read_text(encoding="utf-8"))
                    except Exception:
                        meta_payload = {}
                meta_payload.setdefault("id", series_slug)
                meta_payload["title"] = series_title
                if series_author != "Unknown" or "author" not in meta_payload:
                    meta_payload["author"] = series_author
                if series_description or "description" not in meta_payload:
                    meta_payload["description"] = series_description
                if series_cover_url and not series_cover_url.startswith("data:"):
                    meta_payload["cover_url"] = series_cover_url
                meta_payload.setdefault("source", domain)
                meta_payload.setdefault("url", series_url)
                meta_file.write_text(
                    json.dumps(meta_payload, ensure_ascii=False, indent=2),
                    encoding="utf-8",
                )
                if series_cover_url:
                    await save_cover_from_source(
                        series_dir,
                        series_cover_url,
                        referer=series_url,
                        overwrite=bool(series_info.get("cover_updated")),
                    )
            except Exception as exc:
                logger.warning("Failed to save series metadata/cover for %s: %s", series_slug, exc)

        series_id = await db.upsert_series(
            url=series_url or f"series://{series_slug}",
            domain=domain,
            title=series_title,
            slug=series_slug,
        )
        batch_id = await db.create_batch(series_id, formats)

        created_jobs: List[Dict[str, Any]] = []
        job_ids: List[int] = []

        for ch in chapters:
            ch_url = str(ch.get("url") or "").strip()
            if not ch_url:
                continue
            ch_title = str(ch.get("title") or "").strip()
            ch_num_float, ch_num_str = _parse_chapter_number(
                ch.get("chapter_number", ch.get("number"))
            )
            ch_slug = str(ch.get("slug") or "").strip() or make_chapter_slug(
                ch_num_str, ch_title
            )
            job_id = await db.create_job(
                batch_id=batch_id,
                series_id=series_id,
                chapter_url=ch_url,
                chapter_title=ch_title or ch_slug,
                chapter_number=ch_num_float,
                chapter_slug=ch_slug,
                status="queued",
                reading_mode=ch.get("reading_mode"),
                output_dir=str(series_dir),
            )
            job = await self._enrich_job(await db.get_job(job_id))
            if job:
                created_jobs.append(job)
                job_ids.append(job_id)
                self.event_bus.emit("job.created", job)

        if self._running:
            self._ensure_worker_started()
            self._wake_dispatcher()

        return {
            "batch_id": batch_id,
            "series_id": series_id,
            "job_ids": job_ids,
            "jobs": created_jobs,
        }

    async def _enrich_job(self, job: Optional[Dict[str, Any]]) -> Optional[Dict[str, Any]]:
        if job is None:
            return None
        job["exports"] = await db.get_job_exports(int(job["id"]))
        return job

    async def list_jobs_enriched(
        self, status: Optional[str] = None, limit: int = 100, offset: int = 0
    ) -> List[Dict[str, Any]]:
        jobs = await db.list_jobs(status=status, limit=limit, offset=offset)
        for job in jobs:
            job["exports"] = await db.get_job_exports(int(job["id"]))
        return jobs

    async def get_job_detail(
        self, job_id: int, limit: int = 200, offset: int = 0
    ) -> Optional[Dict[str, Any]]:
        job = await db.get_job(job_id)
        if job is None:
            return None
        images = await db.get_job_images(job_id, limit=limit, offset=offset)
        for img in images:
            if img.get("status") == "done":
                img["thumb_url"] = f"/api/thumbs/{job_id}/{img['idx']}"
            else:
                img["thumb_url"] = None
        job["images"] = images
        job["exports"] = await db.get_job_exports(job_id)
        job["logs"] = self.get_job_logs(job_id)
        return job

    async def pause_job(self, job_id: int) -> Optional[Dict[str, Any]]:
        existing = await db.get_job(job_id)
        if existing is None:
            return None
        self._paused_jobs.add(job_id)
        task = self._active_job_tasks.get(job_id)
        if task is not None and not task.done():
            task.cancel()
        updated = await db.update_job(job_id, status="paused")
        enriched = await self._enrich_job(updated)
        if enriched:
            self._log(job_id, "info", "Đã tạm dừng tác vụ.")
            self.event_bus.emit_job_updated(enriched, force=True)
        return enriched

    async def resume_job(self, job_id: int) -> Optional[Dict[str, Any]]:
        existing = await db.get_job(job_id)
        if existing is None:
            return None
        self._paused_jobs.discard(job_id)
        self._cancelled_jobs.discard(job_id)
        updated = await db.update_job(
            job_id, status="queued", error_code=None, error_message=None
        )
        enriched = await self._enrich_job(updated)
        if enriched:
            self._log(job_id, "info", "Đã đưa tác vụ vào lại hàng đợi.")
            self.event_bus.emit_job_updated(enriched, force=True)
        self._wake_dispatcher()
        return enriched

    async def cancel_job(self, job_id: int) -> Optional[Dict[str, Any]]:
        existing = await db.get_job(job_id)
        if existing is None:
            return None
        self._cancelled_jobs.add(job_id)
        self._paused_jobs.discard(job_id)
        task = self._active_job_tasks.get(job_id)
        if task is not None and not task.done():
            task.cancel()
        updated = await db.update_job(
            job_id, status="cancelled", finished_at=_now_iso()
        )
        enriched = await self._enrich_job(updated)
        if enriched:
            self._log(job_id, "warn", "Đã huỷ tác vụ.")
            self.event_bus.emit_job_updated(enriched, force=True)
        return enriched

    async def pause_all(self) -> int:
        jobs = await db.list_jobs(status="queued,resolving,downloading,exporting", limit=500)
        count = 0
        for job in jobs:
            res = await self.pause_job(int(job["id"]))
            if res is not None:
                count += 1
        return count

    async def retry_job(self, job_id: int) -> Optional[Dict[str, Any]]:
        existing = await db.get_job(job_id)
        if existing is None:
            return None
        self._paused_jobs.discard(job_id)
        self._cancelled_jobs.discard(job_id)
        updated = await db.update_job(
            job_id,
            status="queued",
            error_code=None,
            error_message=None,
            finished_at=None,
        )
        enriched = await self._enrich_job(updated)
        if enriched:
            self._log(job_id, "info", "Đang thử lại toàn bộ chapter.")
            self.event_bus.emit_job_updated(enriched, force=True)
        self._wake_dispatcher()
        return enriched

    async def retry_failed_images(self, job_id: int) -> Optional[Dict[str, Any]]:
        existing = await db.get_job(job_id)
        if existing is None:
            return None
        failed = await db.get_failed_images(job_id)
        for img in failed:
            await db.update_image(
                job_id,
                int(img["idx"]),
                status="pending",
                error_code=None,
                error_message=None,
            )
        self._paused_jobs.discard(job_id)
        self._cancelled_jobs.discard(job_id)
        updated = await db.update_job(
            job_id,
            status="queued",
            failed_images=0,
            error_code=None,
            error_message=None,
            finished_at=None,
        )
        enriched = await self._enrich_job(updated)
        if enriched:
            self._log(job_id, "info", f"Đưa {len(failed)} ảnh lỗi vào hàng đợi tải lại.")
            self.event_bus.emit_job_updated(enriched, force=True)
        self._wake_dispatcher()
        return enriched

    async def reorder_jobs(self, job_ids: List[int]) -> None:
        await db.reorder_jobs(job_ids)

    async def export_job(
        self, job_id: int, formats: List[str], force: bool = False
    ) -> Dict[str, Any]:
        job = await db.get_job(job_id)
        if job is None:
            raise AppError("HTTP_404", message="Không tìm thấy tác vụ.", http_status=404)

        if job.get("status") == "partial" and not force:
            raise AppError(
                "EXPORT_FAILED",
                message="Chapter mới tải một phần ảnh.",
                hint="Xác nhận force=true nếu vẫn muốn xuất các ảnh hiện có.",
                http_status=422,
            )

        settings = await self._get_settings()
        series_dir = Path(job.get("output_dir") or (Path(settings.get("download_dir") or config.DOWNLOAD_DIR) / (job.get("series_slug") or "untitled")))
        chapter_slug = job.get("chapter_slug") or make_chapter_slug(
            job.get("chapter_number"), job.get("chapter_title")
        )
        chapter_folder = series_dir / chapter_slug
        if not chapter_folder.exists() or not any(chapter_folder.iterdir()):
            raise AppError(
                "EXPORT_FAILED",
                message="Không còn ảnh gốc trong thư mục để xuất lại.",
                hint="Hãy thử tải lại chapter nếu bạn đã xoá ảnh gốc.",
                http_status=422,
            )

        norm_formats = [f.lower().strip() for f in formats if f and f.strip()]
        if not norm_formats:
            norm_formats = list(settings.get("default_formats") or ["cbz"])

        try:
            export_results = await asyncio.to_thread(
                export_chapter,
                chapter_folder=chapter_folder,
                formats=norm_formats,
                output_dir=series_dir,
                manga_title=job.get("series_title") or "Untitled",
                chapter_title=job.get("chapter_title") or chapter_slug,
                chapter_number=str(job.get("chapter_number") or ""),
                chapter_url=job.get("chapter_url") or "",
                chapter_slug=chapter_slug,
                keep_original_images=bool(settings.get("keep_original_images", True)),
            )
        except Exception as exc:
            raise AppError("EXPORT_FAILED", detail=str(exc)) from exc

        exports_recorded = []
        for fmt, out_path in export_results.items():
            size_bytes = _path_size(out_path)
            await db.record_export(job_id, fmt, str(out_path), size_bytes)
            ev = {"job_id": job_id, "format": fmt, "path": str(out_path), "bytes": size_bytes}
            self.event_bus.emit("export.done", ev)
            exports_recorded.append(ev)

        return {"job_id": job_id, "exports": exports_recorded}

    async def delete_job(self, job_id: int, delete_files: bool = False) -> bool:
        job = await db.get_job(job_id)
        if job is None:
            return False

        self._cancelled_jobs.add(job_id)
        task = self._active_job_tasks.get(job_id)
        if task is not None and not task.done():
            task.cancel()

        if delete_files:
            series_dir_str = job.get("output_dir")
            chapter_slug = job.get("chapter_slug")
            if series_dir_str and chapter_slug:
                series_dir = Path(series_dir_str)
                chap_dir = series_dir / chapter_slug
                if chap_dir.exists() and chap_dir.is_dir():
                    shutil.rmtree(chap_dir, ignore_errors=True)
                exports_dir = series_dir / "_exports"
                if exports_dir.is_dir():
                    for ext in ("cbz", "zip", "pdf"):
                        f = exports_dir / f"{chapter_slug}.{ext}"
                        f.unlink(missing_ok=True)
                    try:
                        if not any(exports_dir.iterdir()):
                            exports_dir.rmdir()
                    except OSError:
                        pass
                # Remove orphaned series_dir (metadata.json/cover) when no chapters/exports remain
                if series_dir.is_dir():
                    has_remaining = False
                    try:
                        for entry in series_dir.iterdir():
                            if entry.is_dir() and not entry.name.startswith("."):
                                if entry.name == "_exports":
                                    if any(entry.iterdir()):
                                        has_remaining = True
                                        break
                                else:
                                    has_remaining = True
                                    break
                            elif entry.is_file() and entry.suffix.lower() in (".cbz", ".zip", ".pdf"):
                                has_remaining = True
                                break
                    except OSError:
                        has_remaining = True
                    if not has_remaining:
                        shutil.rmtree(series_dir, ignore_errors=True)

        thumbs_dir = Path(config.THUMBS_DIR) / str(job_id)
        if thumbs_dir.exists():
            shutil.rmtree(thumbs_dir, ignore_errors=True)

        self._job_logs.pop(job_id, None)
        return await db.delete_job(job_id)

    # ------------------------------------------------------------------
    # Job Execution Pipeline
    # ------------------------------------------------------------------

    async def run_job(self, job_id: int) -> None:
        job = await db.get_job(job_id)
        if job is None:
            return
        if job_id in self._paused_jobs or job_id in self._cancelled_jobs:
            return

        settings = await self._get_settings()
        series_title = job.get("series_title") or "Untitled"
        series_slug = job.get("series_slug") or slugify_vi(series_title)
        series_url = job.get("series_url") or job["chapter_url"]
        chapter_url = job["chapter_url"]
        chapter_title = job.get("chapter_title") or "Chapter"
        _, ch_num_str = _parse_chapter_number(job.get("chapter_number"))
        chapter_slug = job.get("chapter_slug") or make_chapter_slug(ch_num_str, chapter_title)

        download_root = Path(settings.get("download_dir") or config.DOWNLOAD_DIR)
        series_dir = Path(job.get("output_dir") or (download_root / series_slug))
        chapter_folder = series_dir / chapter_slug

        try:
            check_disk_space(series_dir)

            # Check existing images in DB (for resume / retry-failed-images)
            existing_images = await db.get_job_images(job_id, limit=20000)
            req_headers: Dict[str, str] = {
                "User-Agent": config.DEFAULT_USER_AGENT,
                "Referer": chapter_url,
                "Accept": "image/avif,image/webp,image/apng,image/*,*/*;q=0.8",
            }
            reading_mode = job.get("reading_mode") or "unknown"
            mode = job.get("mode") or "http"
            allow_ext_fallback = False

            if not existing_images:
                job = await db.update_job(
                    job_id,
                    status="resolving",
                    started_at=job.get("started_at") or _now_iso(),
                    error_code=None,
                    error_message=None,
                )
                if job:
                    self.event_bus.emit_job_updated(await self._enrich_job(job), force=True)
                self._log(job_id, "info", f"Đang phân tích trang ảnh: {chapter_url}")

                extractor = get_extractor(chapter_url)
                chapter_pages = await extractor.fetch_chapter_pages(chapter_url)
                if not chapter_pages.pages:
                    raise AppError("NO_IMAGES", detail=f"Không tìm thấy ảnh tại {chapter_url}")

                reading_mode = chapter_pages.reading_mode or reading_mode
                mode = chapter_pages.mode or mode
                allow_ext_fallback = bool(getattr(chapter_pages, "derived_gallery", False))
                if allow_ext_fallback and len(chapter_pages.pages) > 1:
                    self._log(
                        job_id,
                        "info",
                        f"Đã suy diễn trực tiếp {len(chapter_pages.pages)} URL ảnh từ trang 1-2 ({chapter_pages.pages[0]} ..) để tải nhanh & giảm 429.",
                    )
                elif reading_mode == "paged" and len(chapter_pages.pages) > 1:
                    self._log(
                        job_id,
                        "info",
                        f"Đã quét xong {len(chapter_pages.pages)} trang đọc (chế độ paged theo từng URL /1/, /2/, ...).",
                    )
                if chapter_pages.headers:
                    req_headers.update(chapter_pages.headers)

                await db.replace_job_images(job_id, chapter_pages.pages)
                job = await db.update_job(
                    job_id,
                    mode=mode,
                    reading_mode=reading_mode,
                    output_dir=str(series_dir),
                )
                existing_images = await db.get_job_images(job_id, limit=20000)
            else:
                self._log(job_id, "info", f"Tiếp tục tải {len(existing_images)} ảnh đã lưu.")

            if job_id in self._paused_jobs:
                await self._mark_paused(job_id)
                return
            if job_id in self._cancelled_jobs:
                await self._mark_cancelled(job_id)
                return

            # Ensure series metadata.json exists for LibraryService
            series_dir.mkdir(parents=True, exist_ok=True)
            chapter_folder.mkdir(parents=True, exist_ok=True)
            meta_file = series_dir / "metadata.json"
            if not meta_file.exists():
                meta_payload = {
                    "id": series_slug,
                    "title": series_title,
                    "author": "Unknown",
                    "description": "",
                    "source": job.get("series_domain") or urlparse(series_url).netloc,
                    "url": series_url,
                    "reading_mode": reading_mode,
                }
                async with aiofiles.open(meta_file, "w", encoding="utf-8") as mf:
                    await mf.write(json.dumps(meta_payload, ensure_ascii=False, indent=2))

            job = await db.update_job(
                job_id,
                status="downloading",
                started_at=job.get("started_at") or _now_iso(),
            )
            if job:
                self.event_bus.emit_job_updated(await self._enrich_job(job), force=True)

            max_parallel_images = max(1, int(settings.get("max_parallel_images", 4)))
            image_sem = asyncio.Semaphore(max_parallel_images)
            counter_lock = asyncio.Lock()

            # Pre-count already-done images
            done_count = 0
            failed_count = 0
            pending_rows: List[Dict[str, Any]] = []
            seen_hashes: set[str] = set()
            dedupe_enabled = bool(settings.get("dedupe_manga", True)) and reading_mode == "paged"

            for row in existing_images:
                idx = int(row["idx"])
                saved_path = Path(row["path"]) if row.get("path") else None
                if row.get("status") == "done" and saved_path and saved_path.is_file() and saved_path.stat().st_size > 0:
                    done_count += 1
                    if row.get("sha256"):
                        seen_hashes.add(str(row["sha256"]))
                    thumb_path = Path(config.THUMBS_DIR) / str(job_id) / f"{idx}.jpg"
                    if not thumb_path.exists():
                        try:
                            await asyncio.to_thread(generate_thumbnail, saved_path, thumb_path, 240)
                        except Exception:
                            pass
                elif row.get("status") == "skipped":
                    continue
                elif row.get("status") != "done":
                    # Also check if file already exists on disk from an interrupted run
                    disk_match = _find_existing_page_file(chapter_folder, idx)
                    if disk_match is not None and disk_match.stat().st_size > 0:
                        try:
                            raw_bytes = await asyncio.to_thread(disk_match.read_bytes)
                            val = validate_image_bytes(
                                raw_bytes,
                                reading_mode=reading_mode,
                                min_width=int(settings.get("min_image_width", 300)),
                                min_bytes=int(settings.get("min_image_bytes", 30720)),
                                min_area=int(settings.get("min_image_area", 90000)),
                            )
                            thumb_path = Path(config.THUMBS_DIR) / str(job_id) / f"{idx}.jpg"
                            if not thumb_path.exists():
                                await asyncio.to_thread(generate_thumbnail, disk_match, thumb_path, 240)
                            await db.update_image(
                                job_id,
                                idx,
                                status="done",
                                path=str(disk_match),
                                sha256=val["sha256"],
                                width=val["width"],
                                height=val["height"],
                                bytes=val["bytes"],
                                error_code=None,
                                error_message=None,
                            )
                            if val.get("sha256"):
                                seen_hashes.add(str(val["sha256"]))
                            done_count += 1
                            continue
                        except Exception:
                            pass
                    pending_rows.append(row)
                else:
                    pending_rows.append(row)

            await db.update_job(job_id, done_images=done_count, failed_images=0)

            first_error: Optional[Tuple[str, str]] = None

            async with self.http_client_factory(
                timeout=httpx.Timeout(connect=10.0, read=30.0, write=10.0, pool=10.0),
                follow_redirects=True,
                max_redirects=5,
            ) as client:
                async def _process_image(row: Dict[str, Any]) -> None:
                    nonlocal done_count, failed_count, first_error
                    idx = int(row["idx"])
                    img_url = str(row["url"])

                    async with image_sem:
                        if job_id in self._paused_jobs or job_id in self._cancelled_jobs:
                            return

                        ok, err_code, err_msg = await self._download_and_save_image(
                            client=client,
                            job_id=job_id,
                            idx=idx,
                            img_url=img_url,
                            chapter_url=chapter_url,
                            chapter_folder=chapter_folder,
                            base_headers=req_headers,
                            reading_mode=reading_mode,
                            settings=settings,
                            prior_attempts=int(row.get("attempts") or 0),
                            seen_hashes=seen_hashes if dedupe_enabled else None,
                            hash_lock=counter_lock,
                            allow_ext_fallback=allow_ext_fallback,
                        )

                        async with counter_lock:
                            if ok == "skipped":
                                pass
                            elif ok:
                                done_count += 1
                            else:
                                failed_count += 1
                                if first_error is None:
                                    first_error = (err_code or "NETWORK", err_msg or "Lỗi tải ảnh")

                            updated = await db.update_job(
                                job_id,
                                done_images=done_count,
                                failed_images=failed_count,
                            )
                            if updated:
                                self.event_bus.emit_job_updated(
                                    await self._enrich_job(updated), force=False
                                )

                if pending_rows:
                    await asyncio.gather(*(_process_image(r) for r in pending_rows))

            if job_id in self._paused_jobs:
                await self._mark_paused(job_id)
                return
            if job_id in self._cancelled_jobs:
                await self._mark_cancelled(job_id)
                return

            # Recompute exact counts from DB
            final_rows = await db.get_job_images(job_id, limit=20000)
            done_count = sum(1 for r in final_rows if r.get("status") == "done")
            failed_count = sum(1 for r in final_rows if r.get("status") == "failed")

            if done_count == 0 and failed_count > 0:
                code, msg = first_error or ("NETWORK", "Tất cả ảnh trong chapter đều tải thất bại.")
                updated = await db.update_job(
                    job_id,
                    status="failed",
                    done_images=0,
                    failed_images=failed_count,
                    error_code=code,
                    error_message=msg,
                    finished_at=_now_iso(),
                )
                if updated:
                    self._log(job_id, "error", f"Chapter thất bại: {code} - {msg}")
                    self.event_bus.emit_job_updated(await self._enrich_job(updated), force=True)
                return

            # Export phase
            job = await db.update_job(
                job_id,
                status="exporting",
                done_images=done_count,
                failed_images=failed_count,
            )
            if job:
                self.event_bus.emit_job_updated(await self._enrich_job(job), force=True)

            export_formats = job.get("export_formats") or settings.get("default_formats") or ["cbz"]
            keep_original = bool(settings.get("keep_original_images", True))

            try:
                export_results = await asyncio.to_thread(
                    export_chapter,
                    chapter_folder=chapter_folder,
                    formats=export_formats,
                    output_dir=series_dir,
                    manga_title=series_title,
                    chapter_title=chapter_title,
                    chapter_number=ch_num_str,
                    chapter_url=chapter_url,
                    chapter_slug=chapter_slug,
                    keep_original_images=keep_original,
                )
            except Exception as exc:
                raise AppError("EXPORT_FAILED", detail=str(exc)) from exc

            for fmt, out_path in export_results.items():
                size_bytes = _path_size(out_path)
                await db.record_export(job_id, fmt, str(out_path), size_bytes)
                self.event_bus.emit(
                    "export.done",
                    {"job_id": job_id, "format": fmt, "path": str(out_path), "bytes": size_bytes},
                )

            final_status = "partial" if failed_count > 0 else "completed"
            err_code = first_error[0] if (failed_count > 0 and first_error) else None
            err_msg = (
                f"{failed_count} ảnh tải thất bại."
                if failed_count > 0
                else None
            )

            updated = await db.update_job(
                job_id,
                status=final_status,
                done_images=done_count,
                failed_images=failed_count,
                error_code=err_code,
                error_message=err_msg,
                finished_at=_now_iso(),
            )
            if updated:
                self._log(
                    job_id,
                    "warn" if final_status == "partial" else "info",
                    f"Hoàn tất ({final_status}): {done_count}/{len(final_rows)} ảnh.",
                )
                self.event_bus.emit_job_updated(await self._enrich_job(updated), force=True)

        except asyncio.CancelledError:
            if job_id in self._paused_jobs:
                await self._mark_paused(job_id)
            elif job_id in self._cancelled_jobs:
                await self._mark_cancelled(job_id)
            else:
                await db.update_job(job_id, status="queued")
            raise
        except AppError as exc:
            updated = await db.update_job(
                job_id,
                status="failed",
                error_code=exc.code,
                error_message=exc.message,
                finished_at=_now_iso(),
            )
            if updated:
                self._log(job_id, "error", f"[{exc.code}] {exc.message}")
                self.event_bus.emit_job_updated(await self._enrich_job(updated), force=True)
        except Exception as exc:
            logger.exception("Job %s failed: %s", job_id, exc)
            updated = await db.update_job(
                job_id,
                status="failed",
                error_code="NETWORK",
                error_message=str(exc),
                finished_at=_now_iso(),
            )
            if updated:
                self._log(job_id, "error", f"Lỗi không mong muốn: {exc}")
                self.event_bus.emit_job_updated(await self._enrich_job(updated), force=True)

    async def _mark_paused(self, job_id: int) -> None:
        updated = await db.update_job(job_id, status="paused")
        if updated:
            self.event_bus.emit_job_updated(await self._enrich_job(updated), force=True)

    async def _mark_cancelled(self, job_id: int) -> None:
        updated = await db.update_job(job_id, status="cancelled", finished_at=_now_iso())
        if updated:
            self.event_bus.emit_job_updated(await self._enrich_job(updated), force=True)

    async def _download_and_save_image(
        self,
        client: httpx.AsyncClient,
        job_id: int,
        idx: int,
        img_url: str,
        chapter_url: str,
        chapter_folder: Path,
        base_headers: Dict[str, str],
        reading_mode: str,
        settings: Dict[str, Any],
        prior_attempts: int = 0,
        seen_hashes: Optional[set] = None,
        hash_lock: Optional[asyncio.Lock] = None,
        allow_ext_fallback: bool = False,
    ) -> Tuple[Any, Optional[str], Optional[str]]:
        max_retries = max(0, int(settings.get("max_retries", 3)))
        min_w = int(settings.get("min_image_width", 300))
        min_b = int(settings.get("min_image_bytes", 30720))
        min_a = int(settings.get("min_image_area", 90000))
        delay_min = max(0, int(settings.get("request_delay_min_ms", 200)))
        delay_max = max(delay_min, int(settings.get("request_delay_max_ms", 600)))
        max_conn_domain = max(1, int(settings.get("max_connections_per_domain", 6)))

        # Handle inline data:image/... URLs (e.g., canvas fallback)
        if img_url.startswith("data:image/"):
            try:
                _, b64_part = img_url.split(",", 1)
                raw = base64.b64decode(b64_part)
                val = validate_image_bytes(
                    raw, reading_mode=reading_mode, min_width=min_w, min_bytes=min_b, min_area=min_a
                )
                dest = chapter_folder / f"{idx:04d}.{val['ext']}"
                await asyncio.to_thread(write_bytes_atomic, dest, raw)
                thumb_path = Path(config.THUMBS_DIR) / str(job_id) / f"{idx}.jpg"
                await asyncio.to_thread(generate_thumbnail, dest, thumb_path, 240)
                await db.update_image(
                    job_id, idx, status="done", path=str(dest), sha256=val["sha256"],
                    width=val["width"], height=val["height"], bytes=val["bytes"],
                    attempts=prior_attempts + 1, error_code=None, error_message=None,
                )
                self.event_bus.emit("image.saved", {
                    "job_id": job_id, "idx": idx, "thumb_url": f"/api/thumbs/{job_id}/{idx}"
                })
                return True, None, None
            except Exception as exc:
                err_code = exc.code if isinstance(exc, AppError) else "INVALID_IMAGE"
                err_msg = str(exc)
                await db.update_image(
                    job_id, idx, status="failed", attempts=prior_attempts + 1,
                    error_code=err_code, error_message=err_msg,
                )
                self.event_bus.emit("image.failed", {
                    "job_id": job_id, "idx": idx, "error_code": err_code, "error_message": err_msg
                })
                return False, err_code, err_msg

        domain = urlparse(img_url).netloc.lower()
        domain_sem = self._get_domain_semaphore(domain, max_conn_domain)
        cookies = get_httpx_cookies(domain) or get_httpx_cookies(urlparse(chapter_url).netloc.lower())

        last_err_code = "NETWORK"
        last_err_msg = "Không thể tải ảnh."
        attempts = prior_attempts

        for retry_idx in range(max_retries + 1):
            if job_id in self._paused_jobs or job_id in self._cancelled_jobs:
                return False, "CANCELLED", "Tác vụ đã tạm dừng hoặc huỷ."

            if delay_max > 0:
                jitter_ms = random.randint(delay_min, delay_max)
                if jitter_ms > 0:
                    await asyncio.sleep(jitter_ms / 1000.0)

            attempts += 1
            headers = dict(base_headers)
            headers.setdefault("User-Agent", config.DEFAULT_USER_AGENT)
            headers["Referer"] = chapter_url

            try:
                async with domain_sem:
                    resp = await client.get(
                        img_url,
                        headers=headers,
                        cookies=cookies or None,
                    )
                status = resp.status_code

                if status in (404, 410) and allow_ext_fallback:
                    for alt_url in _alternate_ext_urls(img_url):
                        if job_id in self._paused_jobs or job_id in self._cancelled_jobs:
                            return False, "CANCELLED", "Tác vụ đã tạm dừng hoặc huỷ."
                        async with domain_sem:
                            alt_resp = await client.get(
                                alt_url,
                                headers=headers,
                                cookies=cookies or None,
                            )
                        if alt_resp.status_code == 200:
                            img_url = alt_url
                            resp = alt_resp
                            status = 200
                            break

                if status == 200:
                    data = resp.content
                    val = validate_image_bytes(
                        data,
                        reading_mode=reading_mode,
                        min_width=min_w,
                        min_bytes=min_b,
                        min_area=min_a,
                    )
                    if seen_hashes is not None:
                        is_dup = False
                        if hash_lock is not None:
                            async with hash_lock:
                                if val["sha256"] in seen_hashes:
                                    is_dup = True
                                else:
                                    seen_hashes.add(val["sha256"])
                        elif val["sha256"] in seen_hashes:
                            is_dup = True
                        else:
                            seen_hashes.add(val["sha256"])

                        if is_dup:
                            await db.update_image(
                                job_id,
                                idx,
                                status="skipped",
                                sha256=val["sha256"],
                                width=val["width"],
                                height=val["height"],
                                bytes=val["bytes"],
                                attempts=attempts,
                                error_code=None,
                                error_message="Ảnh trùng SHA-256",
                            )
                            return "skipped", None, None

                    dest = chapter_folder / f"{idx:04d}.{val['ext']}"
                    await asyncio.to_thread(write_bytes_atomic, dest, data)
                    thumb_path = Path(config.THUMBS_DIR) / str(job_id) / f"{idx}.jpg"
                    try:
                        await asyncio.to_thread(generate_thumbnail, dest, thumb_path, 240)
                    except Exception:
                        pass

                    await db.update_image(
                        job_id,
                        idx,
                        status="done",
                        path=str(dest),
                        sha256=val["sha256"],
                        width=val["width"],
                        height=val["height"],
                        bytes=val["bytes"],
                        attempts=attempts,
                        error_code=None,
                        error_message=None,
                    )
                    self.event_bus.emit(
                        "image.saved",
                        {
                            "job_id": job_id,
                            "idx": idx,
                            "thumb_url": f"/api/thumbs/{job_id}/{idx}",
                        },
                    )
                    return True, None, None

                if status in (404, 410):
                    last_err_code = "HTTP_404"
                    last_err_msg = f"HTTP {status} tại {img_url}"
                    break

                if status == 403:
                    last_err_code = "HTTP_403"
                    last_err_msg = f"HTTP 403 Forbidden tại {img_url}"
                    # First retry with cookies + Referer (already sent above, refresh origin Referer),
                    # then fall back to Playwright context.request
                    if retry_idx == 0:
                        origin = f"{urlparse(chapter_url).scheme}://{urlparse(chapter_url).netloc}/"
                        base_headers = {**base_headers, "Referer": origin}
                    else:
                        try:
                            pw_bytes = await download_via_playwright(
                                img_url,
                                domain=urlparse(chapter_url).netloc or domain,
                                referer=chapter_url,
                            )
                            val = validate_image_bytes(
                                pw_bytes,
                                reading_mode=reading_mode,
                                min_width=min_w,
                                min_bytes=min_b,
                                min_area=min_a,
                            )
                            dest = chapter_folder / f"{idx:04d}.{val['ext']}"
                            await asyncio.to_thread(write_bytes_atomic, dest, pw_bytes)
                            thumb_path = Path(config.THUMBS_DIR) / str(job_id) / f"{idx}.jpg"
                            try:
                                await asyncio.to_thread(generate_thumbnail, dest, thumb_path, 240)
                            except Exception:
                                pass
                            await db.update_image(
                                job_id,
                                idx,
                                status="done",
                                path=str(dest),
                                sha256=val["sha256"],
                                width=val["width"],
                                height=val["height"],
                                bytes=val["bytes"],
                                attempts=attempts,
                                error_code=None,
                                error_message=None,
                            )
                            self.event_bus.emit(
                                "image.saved",
                                {
                                    "job_id": job_id,
                                    "idx": idx,
                                    "thumb_url": f"/api/thumbs/{job_id}/{idx}",
                                },
                            )
                            return True, None, None
                        except AppError as pw_err:
                            last_err_code = pw_err.code
                            last_err_msg = pw_err.message
                            if pw_err.code in ("HTTP_404", "BROWSER_MISSING"):
                                break
                        except Exception as pw_exc:
                            last_err_msg = str(pw_exc)

                    if retry_idx < max_retries:
                        await asyncio.sleep(self._compute_backoff(retry_idx))
                    continue

                if status == 429:
                    last_err_code = "HTTP_429"
                    last_err_msg = f"HTTP 429 Too Many Requests tại {img_url}"
                    if retry_idx < max_retries:
                        ra = _parse_retry_after(resp.headers.get("Retry-After"))
                        wait_s = min(ra, 60.0) if ra is not None else self._compute_backoff(retry_idx)
                        await asyncio.sleep(max(0.0, wait_s))
                    continue

                if status >= 500:
                    last_err_code = "HTTP_5XX"
                    last_err_msg = f"HTTP {status} tại {img_url}"
                    if retry_idx < max_retries:
                        await asyncio.sleep(self._compute_backoff(retry_idx))
                    continue

                last_err_code = "NETWORK"
                last_err_msg = f"HTTP {status} tại {img_url}"
                if retry_idx < max_retries:
                    await asyncio.sleep(self._compute_backoff(retry_idx))

            except AppError as exc:
                last_err_code = exc.code
                last_err_msg = exc.detail or exc.message
                if exc.code in ("INVALID_IMAGE", "DISK_FULL"):
                    break
                if retry_idx < max_retries:
                    await asyncio.sleep(self._compute_backoff(retry_idx))
            except httpx.HTTPError as exc:
                last_err_code = "NETWORK"
                last_err_msg = str(exc)
                if retry_idx < max_retries:
                    await asyncio.sleep(self._compute_backoff(retry_idx))
            except Exception as exc:
                last_err_code = "NETWORK"
                last_err_msg = str(exc)
                if retry_idx < max_retries:
                    await asyncio.sleep(self._compute_backoff(retry_idx))

        await db.update_image(
            job_id,
            idx,
            status="failed",
            attempts=attempts,
            error_code=last_err_code,
            error_message=last_err_msg,
        )
        self.event_bus.emit(
            "image.failed",
            {
                "job_id": job_id,
                "idx": idx,
                "error_code": last_err_code,
                "error_message": last_err_msg,
            },
        )
        return False, last_err_code, last_err_msg

    def _compute_backoff(self, retry_idx: int) -> float:
        base = self.base_backoff_sec * (2 ** retry_idx)
        return base * random.uniform(0.75, 1.25)

    # ------------------------------------------------------------------
    # Legacy Task Compatibility Methods (/api/download, /api/tasks, /api/progress)
    # ------------------------------------------------------------------

    def create_task(self, url: str, chapter_ids: List[str], formats: List[str]) -> DownloadTask:
        task_id = str(uuid.uuid4())
        task = DownloadTask(task_id, url, chapter_ids, formats)
        self.tasks[task_id] = task
        asyncio.create_task(self._run_task(task))
        return task

    def get_task(self, task_id: str) -> Optional[DownloadTask]:
        return self.tasks.get(task_id)

    def get_all_tasks(self) -> List[dict]:
        task_list = []
        for task in self.tasks.values():
            data = asdict(task.progress)
            data["formats"] = task.formats
            data["url"] = task.url
            task_list.append(data)
        return sorted(task_list, key=lambda x: x.get("created_at", ""), reverse=True)

    def cancel_task(self, task_id: str) -> bool:
        task = self.tasks.get(task_id)
        if task:
            task.cancel()
            return True
        return False

    def remove_task(self, task_id: str) -> bool:
        if task_id in self.tasks:
            task = self.tasks[task_id]
            if task.progress.status in ("pending", "fetching_info", "downloading", "exporting"):
                task.cancel()
            del self.tasks[task_id]
            return True
        return False

    def clear_finished_tasks(self) -> int:
        to_delete = [
            tid for tid, t in self.tasks.items()
            if t.progress.status in ("completed", "failed", "cancelled")
        ]
        for tid in to_delete:
            del self.tasks[tid]
        return len(to_delete)

    async def _download_file_with_retry(
        self,
        client: httpx.AsyncClient,
        url: str,
        dest_path: Path,
        headers: Dict[str, str],
        max_retries: int = 3,
    ) -> bool:
        async with self.semaphore:
            for attempt in range(1, max_retries + 1):
                try:
                    resp = await client.get(url, headers=headers)
                    if resp.status_code == 200:
                        await asyncio.to_thread(write_bytes_atomic, dest_path, resp.content)
                        return True
                    elif resp.status_code in (404, 410):
                        logger.warning("File not found %s (status %s)", url, resp.status_code)
                        return False
                except Exception as e:
                    logger.warning("Download attempt %s/%s failed for %s: %s", attempt, max_retries, url, e)
                    if attempt == max_retries:
                        return False
                    await asyncio.sleep(0.5 * (2 ** (attempt - 1)))
            return False

    async def _run_task(self, task: DownloadTask) -> None:
        try:
            task.progress.status = "fetching_info"
            task.progress.message = "Extracting series information..."
            task.broadcast()

            extractor = get_extractor(task.url)
            metadata: MangaMetadata = await extractor.fetch_metadata(task.url)
            task.progress.manga_title = metadata.title

            selected_chapters: List[ChapterInfo] = []
            if not task.chapter_ids or "all" in [str(c).lower() for c in task.chapter_ids]:
                selected_chapters = metadata.chapters
            else:
                wanted_set = set(str(cid) for cid in task.chapter_ids)
                for ch in metadata.chapters:
                    if str(ch.id) in wanted_set or str(ch.chapter_number) in wanted_set:
                        selected_chapters.append(ch)

            if not selected_chapters:
                raise ValueError("No matching chapters found to download")

            task.progress.total_chapters = len(selected_chapters)
            task.progress.completed_chapters = 0
            task.progress.message = f"Found {len(selected_chapters)} chapters to download"
            task.broadcast()

            safe_manga_name = sanitize_filename(metadata.title)
            task.progress.manga_id = safe_manga_name
            manga_dir = DOWNLOAD_DIR / safe_manga_name
            manga_dir.mkdir(parents=True, exist_ok=True)

            meta_file = manga_dir / "metadata.json"
            meta_data = {
                "id": metadata.id,
                "title": metadata.title,
                "author": metadata.author,
                "description": metadata.description,
                "cover_url": metadata.cover_url,
                "source": metadata.source,
                "url": metadata.url,
                "status": metadata.status,
            }
            async with aiofiles.open(meta_file, "w", encoding="utf-8") as f:
                await f.write(json.dumps(meta_data, indent=2, ensure_ascii=False))

            cover_ext = ".jpg"
            if metadata.cover_url:
                if ".png" in metadata.cover_url.lower():
                    cover_ext = ".png"
                elif ".webp" in metadata.cover_url.lower():
                    cover_ext = ".webp"
                cover_dest = manga_dir / f"cover{cover_ext}"
                if not cover_dest.exists():
                    async with httpx.AsyncClient(timeout=config.REQUEST_TIMEOUT) as client:
                        headers = {"User-Agent": config.DEFAULT_USER_AGENT, "Referer": metadata.url}
                        await self._download_file_with_retry(client, metadata.cover_url, cover_dest, headers)

            async with httpx.AsyncClient(timeout=config.REQUEST_TIMEOUT) as client:
                for idx, chapter in enumerate(selected_chapters):
                    if task._cancelled:
                        break

                    task.progress.status = "downloading"
                    task.progress.current_chapter = chapter.title or f"Chapter {chapter.chapter_number}"
                    task.progress.message = (
                        f"Fetching page list for {task.progress.current_chapter} "
                        f"({idx + 1}/{len(selected_chapters)})"
                    )
                    task.broadcast()

                    chapter_pages = await extractor.fetch_chapter_pages(chapter.url)
                    image_urls = chapter_pages.pages
                    req_headers = chapter_pages.headers or {"User-Agent": config.DEFAULT_USER_AGENT}

                    task.progress.total_pages = len(image_urls)
                    task.progress.current_page = 0

                    safe_chapter_name = sanitize_filename(f"Chapter {chapter.chapter_number} - {chapter.title}")
                    chapter_folder = manga_dir / safe_chapter_name
                    chapter_folder.mkdir(parents=True, exist_ok=True)

                    for p_idx, page_url in enumerate(image_urls, start=1):
                        if task._cancelled:
                            break

                        ext = ".jpg"
                        if ".png" in page_url.lower():
                            ext = ".png"
                        elif ".webp" in page_url.lower():
                            ext = ".webp"
                        elif ".gif" in page_url.lower():
                            ext = ".gif"

                        dest = chapter_folder / f"{p_idx:04d}{ext}"
                        await self._download_file_with_retry(client, page_url, dest, req_headers)

                        task.progress.current_page = p_idx
                        chapter_base_percent = (idx / len(selected_chapters)) * 100
                        page_portion = (p_idx / max(1, len(image_urls))) * (100 / len(selected_chapters))
                        task.progress.percent = round(min(99.0, chapter_base_percent + page_portion), 1)
                        task.progress.message = (
                            f"Downloading {task.progress.current_chapter}: "
                            f"page {p_idx}/{len(image_urls)} "
                            f"({task.progress.percent}%)"
                        )
                        task.broadcast()

                    if task._cancelled:
                        break

                    task.progress.status = "exporting"
                    task.progress.message = f"Exporting {task.progress.current_chapter} to {task.formats}..."
                    task.broadcast()

                    export_results = await asyncio.to_thread(
                        export_chapter,
                        chapter_folder=chapter_folder,
                        formats=task.formats,
                        output_dir=manga_dir,
                        manga_title=metadata.title,
                        chapter_title=f"Ch.{chapter.chapter_number} {chapter.title}",
                        chapter_number=str(chapter.chapter_number or ""),
                        chapter_url=chapter.url,
                    )

                    for fmt_path in export_results.values():
                        rel = str(fmt_path.relative_to(DOWNLOAD_DIR))
                        if rel not in task.progress.created_files:
                            task.progress.created_files.append(rel)

                    task.progress.completed_chapters += 1

            if not task._cancelled:
                task.progress.status = "completed"
                task.progress.percent = 100.0
                task.progress.message = f"Download complete! Saved {task.progress.completed_chapters} chapters."
                task.broadcast()

        except Exception as e:
            logger.exception("Download task %s failed: %s", task.task_id, e)
            task.progress.status = "failed"
            task.progress.error = str(e)
            task.progress.message = f"Error: {e}"
            task.broadcast()


def _find_existing_page_file(chapter_folder: Path, idx: int) -> Optional[Path]:
    if not chapter_folder.is_dir():
        return None
    prefix = f"{idx:04d}."
    for ext in _IMAGE_EXTS:
        p = chapter_folder / f"{idx:04d}{ext}"
        if p.is_file():
            return p
    for f in chapter_folder.iterdir():
        if f.is_file() and f.name.startswith(prefix) and not f.name.endswith(".part"):
            return f
    return None


def _path_size(path: Path) -> int:
    if path.is_file():
        return path.stat().st_size
    if path.is_dir():
        return sum(f.stat().st_size for f in path.rglob("*") if f.is_file())
    return 0


downloader_service = DownloaderService()
