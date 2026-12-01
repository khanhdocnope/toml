import asyncio
import copy
import json
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Dict, List, Optional, Set, Union

import aiosqlite

import app.config as config

_db: Optional[aiosqlite.Connection] = None
_db_path: Optional[Path] = None
_db_loop_id: Optional[int] = None
_db_locks: Dict[int, asyncio.Lock] = {}


def _get_lock() -> asyncio.Lock:
    """Return an asyncio.Lock bound to the currently running event loop."""
    loop_id = id(asyncio.get_running_loop())
    lock = _db_locks.get(loop_id)
    if lock is None:
        lock = asyncio.Lock()
        _db_locks[loop_id] = lock
    return lock

_JOB_UPDATABLE_COLUMNS = {
    "batch_id",
    "series_id",
    "chapter_url",
    "chapter_title",
    "chapter_number",
    "chapter_slug",
    "status",
    "mode",
    "reading_mode",
    "total_images",
    "done_images",
    "failed_images",
    "output_dir",
    "error_code",
    "error_message",
    "position",
    "started_at",
    "finished_at",
}

_IMAGE_UPDATABLE_COLUMNS = {
    "url",
    "status",
    "path",
    "sha256",
    "width",
    "height",
    "bytes",
    "attempts",
    "error_code",
    "error_message",
}

MIGRATION_001_SQL = """
CREATE TABLE IF NOT EXISTS schema_migrations (
    version INTEGER PRIMARY KEY,
    applied_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS series (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    url TEXT UNIQUE,
    domain TEXT,
    title TEXT,
    slug TEXT,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS batches (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    series_id INTEGER REFERENCES series(id) ON DELETE SET NULL,
    export_formats TEXT NOT NULL DEFAULT '[]',
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS jobs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    batch_id INTEGER REFERENCES batches(id) ON DELETE SET NULL,
    series_id INTEGER REFERENCES series(id) ON DELETE SET NULL,
    chapter_url TEXT NOT NULL,
    chapter_title TEXT,
    chapter_number REAL,
    chapter_slug TEXT,
    status TEXT NOT NULL,
    mode TEXT,
    reading_mode TEXT,
    total_images INTEGER DEFAULT 0,
    done_images INTEGER DEFAULT 0,
    failed_images INTEGER DEFAULT 0,
    output_dir TEXT,
    error_code TEXT,
    error_message TEXT,
    position INTEGER NOT NULL,
    created_at TEXT NOT NULL,
    started_at TEXT,
    finished_at TEXT
);

CREATE INDEX IF NOT EXISTS idx_jobs_status ON jobs(status, position);

CREATE TABLE IF NOT EXISTS images (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    job_id INTEGER NOT NULL REFERENCES jobs(id) ON DELETE CASCADE,
    idx INTEGER NOT NULL,
    url TEXT NOT NULL,
    status TEXT NOT NULL,
    path TEXT,
    sha256 TEXT,
    width INTEGER,
    height INTEGER,
    bytes INTEGER,
    attempts INTEGER DEFAULT 0,
    error_code TEXT,
    error_message TEXT,
    UNIQUE(job_id, idx)
);

CREATE TABLE IF NOT EXISTS exports (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    job_id INTEGER REFERENCES jobs(id) ON DELETE CASCADE,
    format TEXT,
    path TEXT,
    bytes INTEGER,
    created_at TEXT
);

CREATE TABLE IF NOT EXISTS settings (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
"""


def _now_iso() -> str:
    return datetime.now(timezone.utc).isoformat()


async def _get_conn() -> aiosqlite.Connection:
    global _db, _db_loop_id
    loop_id = id(asyncio.get_running_loop())
    if _db is None or _db_loop_id != loop_id:
        return await init_db(_db_path)
    return _db


def _format_job_row(row: aiosqlite.Row) -> Dict[str, Any]:
    item = dict(row)
    raw_formats = item.pop("batch_export_formats", None)
    if raw_formats is not None:
        try:
            item["export_formats"] = json.loads(raw_formats)
        except (TypeError, ValueError):
            item["export_formats"] = []
    else:
        item.setdefault("export_formats", [])
    return item


async def init_db(db_path: Optional[Union[str, Path]] = None) -> aiosqlite.Connection:
    """Initialize SQLite connection with WAL mode, foreign keys, and migration 001."""
    global _db, _db_path, _db_loop_id
    target = Path(db_path) if db_path is not None else Path(config.DB_PATH)
    loop_id = id(asyncio.get_running_loop())
    async with _get_lock():
        if _db is not None and _db_path == target and _db_loop_id == loop_id:
            return _db
        if _db is not None:
            if _db_loop_id == loop_id:
                await _db.close()
            _db = None
            _db_loop_id = None

        target.parent.mkdir(parents=True, exist_ok=True)
        conn = await aiosqlite.connect(str(target))
        conn.row_factory = aiosqlite.Row
        await conn.execute("PRAGMA journal_mode=WAL;")
        await conn.execute("PRAGMA foreign_keys=ON;")
        await conn.execute("PRAGMA busy_timeout=5000;")

        await conn.executescript(MIGRATION_001_SQL)
        async with conn.execute("SELECT 1 FROM schema_migrations WHERE version = 1") as cur:
            row = await cur.fetchone()
        if row is None:
            await conn.execute(
                "INSERT INTO schema_migrations (version, applied_at) VALUES (?, ?)",
                (1, _now_iso()),
            )
        await conn.commit()
        _db = conn
        _db_path = target
        _db_loop_id = loop_id
        return _db


async def close_db() -> None:
    """Close the active SQLite database connection."""
    global _db, _db_path, _db_loop_id
    loop_id = id(asyncio.get_running_loop())
    async with _get_lock():
        if _db is not None:
            if _db_loop_id == loop_id:
                await _db.close()
            _db = None
            _db_path = None
            _db_loop_id = None


async def get_all_settings() -> Dict[str, Any]:
    """Return all application settings merged with DEFAULT_SETTINGS."""
    conn = await _get_conn()
    merged = copy.deepcopy(config.DEFAULT_SETTINGS)
    async with conn.execute("SELECT key, value FROM settings") as cur:
        rows = await cur.fetchall()
    for row in rows:
        try:
            merged[row["key"]] = json.loads(row["value"])
        except (TypeError, ValueError):
            merged[row["key"]] = row["value"]
    return merged


async def save_settings(patch: Dict[str, Any]) -> Dict[str, Any]:
    """Persist partial settings updates as JSON values and return the full settings dict."""
    conn = await _get_conn()
    async with _get_lock():
        for key, value in patch.items():
            await conn.execute(
                """
                INSERT INTO settings (key, value) VALUES (?, ?)
                ON CONFLICT(key) DO UPDATE SET value = excluded.value
                """,
                (key, json.dumps(value, ensure_ascii=False)),
            )
        await conn.commit()
    return await get_all_settings()


async def upsert_series(url: str, domain: str, title: str, slug: str) -> int:
    """Insert or update a series record by URL and return its id."""
    conn = await _get_conn()
    now = _now_iso()
    async with _get_lock():
        await conn.execute(
            """
            INSERT INTO series (url, domain, title, slug, created_at)
            VALUES (?, ?, ?, ?, ?)
            ON CONFLICT(url) DO UPDATE SET
                domain = excluded.domain,
                title = excluded.title,
                slug = excluded.slug
            """,
            (url, domain, title, slug, now),
        )
        await conn.commit()
        async with conn.execute("SELECT id FROM series WHERE url = ?", (url,)) as cur:
            row = await cur.fetchone()
    return int(row["id"])


async def create_batch(series_id: Optional[int], export_formats: List[str]) -> int:
    """Create a download batch record and return its id."""
    conn = await _get_conn()
    formats_json = json.dumps(list(export_formats or []), ensure_ascii=False)
    async with _get_lock():
        cur = await conn.execute(
            "INSERT INTO batches (series_id, export_formats, created_at) VALUES (?, ?, ?)",
            (series_id, formats_json, _now_iso()),
        )
        await conn.commit()
        return int(cur.lastrowid)


async def create_job(
    batch_id: Optional[int],
    series_id: Optional[int],
    chapter_url: str,
    chapter_title: Optional[str] = None,
    chapter_number: Optional[float] = None,
    chapter_slug: Optional[str] = None,
    status: str = "queued",
    mode: Optional[str] = None,
    reading_mode: Optional[str] = None,
    output_dir: Optional[str] = None,
    position: Optional[int] = None,
) -> int:
    """Create a chapter download job and return its id."""
    conn = await _get_conn()
    async with _get_lock():
        if position is None:
            async with conn.execute("SELECT COALESCE(MAX(position), 0) + 1 AS next_pos FROM jobs") as cur:
                row = await cur.fetchone()
                position = int(row["next_pos"])
        cur = await conn.execute(
            """
            INSERT INTO jobs (
                batch_id, series_id, chapter_url, chapter_title, chapter_number,
                chapter_slug, status, mode, reading_mode, output_dir, position, created_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            """,
            (
                batch_id,
                series_id,
                chapter_url,
                chapter_title,
                chapter_number,
                chapter_slug,
                status,
                mode,
                reading_mode,
                output_dir,
                position,
                _now_iso(),
            ),
        )
        await conn.commit()
        return int(cur.lastrowid)


async def get_job(job_id: int) -> Optional[Dict[str, Any]]:
    """Fetch a single job with joined series metadata and batch export formats."""
    conn = await _get_conn()
    async with conn.execute(
        """
        SELECT
            j.*,
            s.title AS series_title,
            s.url AS series_url,
            s.slug AS series_slug,
            s.domain AS series_domain,
            b.export_formats AS batch_export_formats
        FROM jobs j
        LEFT JOIN series s ON j.series_id = s.id
        LEFT JOIN batches b ON j.batch_id = b.id
        WHERE j.id = ?
        """,
        (job_id,),
    ) as cur:
        row = await cur.fetchone()
    if row is None:
        return None
    return _format_job_row(row)


async def list_jobs(
    status: Optional[str] = None,
    limit: int = 100,
    offset: int = 0,
) -> List[Dict[str, Any]]:
    """List jobs optionally filtered by status (single or comma-separated)."""
    conn = await _get_conn()
    params: List[Any] = []
    where_clause = ""
    if status:
        statuses = [s.strip() for s in status.split(",") if s.strip()]
        if len(statuses) == 1:
            where_clause = "WHERE j.status = ?"
            params.append(statuses[0])
        elif statuses:
            placeholders = ", ".join("?" for _ in statuses)
            where_clause = f"WHERE j.status IN ({placeholders})"
            params.extend(statuses)

    params.extend([limit, offset])
    query = f"""
        SELECT
            j.*,
            s.title AS series_title,
            s.url AS series_url,
            s.slug AS series_slug,
            s.domain AS series_domain,
            b.export_formats AS batch_export_formats
        FROM jobs j
        LEFT JOIN series s ON j.series_id = s.id
        LEFT JOIN batches b ON j.batch_id = b.id
        {where_clause}
        ORDER BY j.position ASC, j.id ASC
        LIMIT ? OFFSET ?
    """
    async with conn.execute(query, params) as cur:
        rows = await cur.fetchall()
    return [_format_job_row(r) for r in rows]


async def update_job(job_id: int, **fields: Any) -> Optional[Dict[str, Any]]:
    """Update allowed fields on a job and return the updated job dict."""
    if not fields:
        return await get_job(job_id)

    unknown = set(fields.keys()) - _JOB_UPDATABLE_COLUMNS
    if unknown:
        raise ValueError(f"Invalid job column(s): {sorted(unknown)}")

    assignments = ", ".join(f"{col} = ?" for col in fields.keys())
    values = list(fields.values()) + [job_id]
    conn = await _get_conn()
    async with _get_lock():
        await conn.execute(f"UPDATE jobs SET {assignments} WHERE id = ?", values)
        await conn.commit()
    return await get_job(job_id)


async def reorder_jobs(job_ids: List[int]) -> None:
    """Reorder jobs by setting positions according to the provided job_ids list."""
    if not job_ids:
        return
    conn = await _get_conn()
    async with _get_lock():
        for idx, jid in enumerate(job_ids, start=1):
            await conn.execute("UPDATE jobs SET position = ? WHERE id = ?", (idx, jid))
        placeholders = ", ".join("?" for _ in job_ids)
        async with conn.execute(
            f"SELECT id FROM jobs WHERE id NOT IN ({placeholders}) ORDER BY position ASC, id ASC",
            job_ids,
        ) as cur:
            rest = await cur.fetchall()
        offset = len(job_ids) + 1
        for i, row in enumerate(rest):
            await conn.execute("UPDATE jobs SET position = ? WHERE id = ?", (offset + i, row["id"]))
        await conn.commit()


async def replace_job_images(job_id: int, image_urls: List[str]) -> None:
    """Replace all image rows for a job with fresh pending entries (1-based idx)."""
    conn = await _get_conn()
    async with _get_lock():
        await conn.execute("DELETE FROM images WHERE job_id = ?", (job_id,))
        rows = [(job_id, idx, url, "pending") for idx, url in enumerate(image_urls, start=1)]
        if rows:
            await conn.executemany(
                "INSERT INTO images (job_id, idx, url, status) VALUES (?, ?, ?, ?)",
                rows,
            )
        await conn.execute(
            "UPDATE jobs SET total_images = ?, done_images = 0, failed_images = 0 WHERE id = ?",
            (len(image_urls), job_id),
        )
        await conn.commit()


async def update_image(job_id: int, idx: int, **fields: Any) -> Optional[Dict[str, Any]]:
    """Update allowed fields on an image entry identified by (job_id, idx)."""
    conn = await _get_conn()
    if fields:
        unknown = set(fields.keys()) - _IMAGE_UPDATABLE_COLUMNS
        if unknown:
            raise ValueError(f"Invalid image column(s): {sorted(unknown)}")
        assignments = ", ".join(f"{col} = ?" for col in fields.keys())
        values = list(fields.values()) + [job_id, idx]
        async with _get_lock():
            await conn.execute(
                f"UPDATE images SET {assignments} WHERE job_id = ? AND idx = ?",
                values,
            )
            await conn.commit()

    async with conn.execute(
        "SELECT * FROM images WHERE job_id = ? AND idx = ?",
        (job_id, idx),
    ) as cur:
        row = await cur.fetchone()
    return dict(row) if row is not None else None


async def get_job_images(
    job_id: int,
    limit: int = 200,
    offset: int = 0,
) -> List[Dict[str, Any]]:
    """Return paginated image rows for a job ordered by idx."""
    conn = await _get_conn()
    async with conn.execute(
        "SELECT * FROM images WHERE job_id = ? ORDER BY idx ASC LIMIT ? OFFSET ?",
        (job_id, limit, offset),
    ) as cur:
        rows = await cur.fetchall()
    return [dict(r) for r in rows]


async def get_failed_images(job_id: int) -> List[Dict[str, Any]]:
    """Return all failed image rows for a job ordered by idx."""
    conn = await _get_conn()
    async with conn.execute(
        "SELECT * FROM images WHERE job_id = ? AND status = 'failed' ORDER BY idx ASC",
        (job_id,),
    ) as cur:
        rows = await cur.fetchall()
    return [dict(r) for r in rows]


async def record_export(job_id: int, fmt: str, path: str, size_bytes: int) -> int:
    """Record an exported file (cbz/pdf/zip/folder) for a job and return its id."""
    conn = await _get_conn()
    async with _get_lock():
        cur = await conn.execute(
            "INSERT INTO exports (job_id, format, path, bytes, created_at) VALUES (?, ?, ?, ?, ?)",
            (job_id, fmt, path, size_bytes, _now_iso()),
        )
        await conn.commit()
        return int(cur.lastrowid)


async def get_job_exports(job_id: int) -> List[Dict[str, Any]]:
    """Return all recorded exports for a job."""
    conn = await _get_conn()
    async with conn.execute(
        "SELECT * FROM exports WHERE job_id = ? ORDER BY id ASC",
        (job_id,),
    ) as cur:
        rows = await cur.fetchall()
    return [dict(r) for r in rows]


async def get_downloaded_chapter_urls() -> Set[str]:
    """Return the set of chapter_url values that have a completed job."""
    conn = await _get_conn()
    async with conn.execute(
        "SELECT DISTINCT chapter_url FROM jobs WHERE status = 'completed'"
    ) as cur:
        rows = await cur.fetchall()
    return {row["chapter_url"] for row in rows if row["chapter_url"]}


async def reset_interrupted_jobs() -> int:
    """Reset jobs interrupted in resolving/downloading/exporting back to queued."""
    conn = await _get_conn()
    async with _get_lock():
        cur = await conn.execute(
            """
            UPDATE jobs
            SET status = 'queued', started_at = NULL
            WHERE status IN ('resolving', 'downloading', 'exporting')
            """
        )
        await conn.commit()
        return int(cur.rowcount or 0)


async def delete_job(job_id: int) -> bool:
    """Delete a job (and cascading images/exports). Returns True if deleted."""
    conn = await _get_conn()
    async with _get_lock():
        cur = await conn.execute("DELETE FROM jobs WHERE id = ?", (job_id,))
        await conn.commit()
        return (cur.rowcount or 0) > 0
