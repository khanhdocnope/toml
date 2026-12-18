use chrono::Utc;
use mangadl_core::config::default_settings;
use rusqlite::{
    Connection, OptionalExtension, Row, params, params_from_iter,
    types::{Value as SqlValue, ValueRef},
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use thiserror::Error;

const MIGRATION_001_SQL: &str = r#"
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
"#;

#[derive(Debug, Error)]
pub enum DbError {
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("Task join error: {0}")]
    Join(String),
}

pub type DbResult<T> = Result<T, DbError>;

#[derive(Debug, Clone, Default)]
pub enum Patch<T> {
    #[default]
    Unchanged,
    Null,
    Set(T),
}

#[derive(Debug, Clone, Default)]
pub struct JobPatch {
    pub batch_id: Patch<i64>,
    pub series_id: Patch<i64>,
    pub chapter_url: Option<String>,
    pub chapter_title: Patch<String>,
    pub chapter_number: Patch<f64>,
    pub chapter_slug: Patch<String>,
    pub status: Option<String>,
    pub mode: Patch<String>,
    pub reading_mode: Patch<String>,
    pub total_images: Option<i64>,
    pub done_images: Option<i64>,
    pub failed_images: Option<i64>,
    pub output_dir: Patch<String>,
    pub error_code: Patch<String>,
    pub error_message: Patch<String>,
    pub position: Option<i64>,
    pub started_at: Patch<String>,
    pub finished_at: Patch<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ImagePatch {
    pub url: Option<String>,
    pub status: Option<String>,
    pub path: Patch<String>,
    pub sha256: Patch<String>,
    pub width: Patch<i64>,
    pub height: Patch<i64>,
    pub bytes: Patch<i64>,
    pub attempts: Option<i64>,
    pub error_code: Patch<String>,
    pub error_message: Patch<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct JobRow {
    pub id: i64,
    pub batch_id: Option<i64>,
    pub series_id: Option<i64>,
    pub chapter_url: String,
    pub chapter_title: Option<String>,
    pub chapter_number: Option<Value>,
    pub chapter_slug: Option<String>,
    pub status: String,
    pub mode: Option<String>,
    pub reading_mode: Option<String>,
    pub total_images: i64,
    pub done_images: i64,
    pub failed_images: i64,
    pub output_dir: Option<String>,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    pub position: i64,
    pub created_at: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub series_title: Option<String>,
    pub series_url: Option<String>,
    pub series_slug: Option<String>,
    pub series_domain: Option<String>,
    pub export_formats: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ImageRow {
    pub id: i64,
    pub job_id: i64,
    pub idx: i64,
    pub url: String,
    pub status: String,
    pub path: Option<String>,
    pub sha256: Option<String>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub bytes: Option<i64>,
    pub attempts: i64,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ExportRow {
    pub id: i64,
    pub job_id: Option<i64>,
    pub format: Option<String>,
    pub path: Option<String>,
    pub bytes: Option<i64>,
    pub created_at: Option<String>,
}

#[derive(Clone)]
pub struct Database {
    conn: Arc<Mutex<Connection>>,
    default_download_dir: PathBuf,
}

fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Micros, true)
}

fn read_flexible_number(row: &Row<'_>, col: &str) -> rusqlite::Result<Option<Value>> {
    match row.get_ref(col)? {
        ValueRef::Null => Ok(None),
        ValueRef::Integer(i) => Ok(Some(Value::from(i))),
        ValueRef::Real(f) => Ok(serde_json::Number::from_f64(f).map(Value::Number)),
        ValueRef::Text(bytes) => {
            let s = String::from_utf8_lossy(bytes).into_owned();
            if let Ok(f) = s.parse::<f64>()
                && let Some(num) = serde_json::Number::from_f64(f)
            {
                return Ok(Some(Value::Number(num)));
            }
            Ok(Some(Value::String(s)))
        }
        ValueRef::Blob(_) => Ok(None),
    }
}

fn row_to_job(row: &Row<'_>) -> rusqlite::Result<JobRow> {
    let raw_formats: Option<String> = row.get("batch_export_formats")?;
    let export_formats: Vec<String> = raw_formats
        .and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok())
        .unwrap_or_default();

    Ok(JobRow {
        id: row.get("id")?,
        batch_id: row.get("batch_id")?,
        series_id: row.get("series_id")?,
        chapter_url: row.get("chapter_url")?,
        chapter_title: row.get("chapter_title")?,
        chapter_number: read_flexible_number(row, "chapter_number")?,
        chapter_slug: row.get("chapter_slug")?,
        status: row.get("status")?,
        mode: row.get("mode")?,
        reading_mode: row.get("reading_mode")?,
        total_images: row.get::<_, Option<i64>>("total_images")?.unwrap_or(0),
        done_images: row.get::<_, Option<i64>>("done_images")?.unwrap_or(0),
        failed_images: row.get::<_, Option<i64>>("failed_images")?.unwrap_or(0),
        output_dir: row.get("output_dir")?,
        error_code: row.get("error_code")?,
        error_message: row.get("error_message")?,
        position: row.get("position")?,
        created_at: row.get("created_at")?,
        started_at: row.get("started_at")?,
        finished_at: row.get("finished_at")?,
        series_title: row.get("series_title")?,
        series_url: row.get("series_url")?,
        series_slug: row.get("series_slug")?,
        series_domain: row.get("series_domain")?,
        export_formats,
    })
}

fn row_to_image(row: &Row<'_>) -> rusqlite::Result<ImageRow> {
    Ok(ImageRow {
        id: row.get("id")?,
        job_id: row.get("job_id")?,
        idx: row.get("idx")?,
        url: row.get("url")?,
        status: row.get("status")?,
        path: row.get("path")?,
        sha256: row.get("sha256")?,
        width: row.get("width")?,
        height: row.get("height")?,
        bytes: row.get("bytes")?,
        attempts: row.get::<_, Option<i64>>("attempts")?.unwrap_or(0),
        error_code: row.get("error_code")?,
        error_message: row.get("error_message")?,
    })
}

fn push_patch_sql<T: Clone + Into<SqlValue>>(
    col: &str,
    patch: &Patch<T>,
    assignments: &mut Vec<String>,
    values: &mut Vec<SqlValue>,
) {
    match patch {
        Patch::Unchanged => {}
        Patch::Null => {
            assignments.push(format!("{col} = ?"));
            values.push(SqlValue::Null);
        }
        Patch::Set(v) => {
            assignments.push(format!("{col} = ?"));
            values.push(v.clone().into());
        }
    }
}

fn query_job_by_id_sync(conn: &Connection, job_id: i64) -> DbResult<Option<JobRow>> {
    let mut stmt = conn.prepare(
        r#"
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
        "#,
    )?;
    let row = stmt.query_row(params![job_id], row_to_job).optional()?;
    Ok(row)
}

impl Database {
    pub fn open(db_path: &Path, default_download_dir: &Path) -> DbResult<Self> {
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(db_path)?;
        conn.busy_timeout(Duration::from_millis(5000))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.execute_batch(MIGRATION_001_SQL)?;

        let has_m1: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM schema_migrations WHERE version = 1",
                [],
                |r| r.get(0),
            )
            .optional()?;
        if has_m1.is_none() {
            conn.execute(
                "INSERT INTO schema_migrations (version, applied_at) VALUES (?, ?)",
                params![1_i64, now_iso()],
            )?;
        }

        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            default_download_dir: default_download_dir.to_path_buf(),
        })
    }

    pub async fn run_blocking<F, T>(&self, f: F) -> DbResult<T>
    where
        F: FnOnce(&mut Connection, &Path) -> DbResult<T> + Send + 'static,
        T: Send + 'static,
    {
        let conn = Arc::clone(&self.conn);
        let dl_dir = self.default_download_dir.clone();
        tokio::task::spawn_blocking(move || {
            let mut guard = conn
                .lock()
                .map_err(|_| DbError::Join("DB mutex poisoned".to_string()))?;
            f(&mut guard, &dl_dir)
        })
        .await
        .map_err(|e| DbError::Join(e.to_string()))?
    }

    pub fn get_all_settings_sync(&self) -> DbResult<Map<String, Value>> {
        let guard = self
            .conn
            .lock()
            .map_err(|_| DbError::Join("DB mutex poisoned".to_string()))?;
        read_all_settings_conn(&guard, &self.default_download_dir)
    }

    pub async fn get_all_settings(&self) -> DbResult<Map<String, Value>> {
        self.run_blocking(|conn, dl_dir| read_all_settings_conn(conn, dl_dir))
            .await
    }

    pub async fn save_settings(&self, patch: Map<String, Value>) -> DbResult<Map<String, Value>> {
        self.run_blocking(move |conn, dl_dir| {
            let tx = conn.transaction()?;
            for (k, v) in &patch {
                let encoded = serde_json::to_string(v)?;
                tx.execute(
                    r#"
                    INSERT INTO settings (key, value) VALUES (?, ?)
                    ON CONFLICT(key) DO UPDATE SET value = excluded.value
                    "#,
                    params![k, encoded],
                )?;
            }
            tx.commit()?;
            read_all_settings_conn(conn, dl_dir)
        })
        .await
    }

    pub async fn upsert_series(
        &self,
        url: String,
        domain: String,
        title: String,
        slug: String,
    ) -> DbResult<i64> {
        self.run_blocking(move |conn, _| {
            let now = now_iso();
            conn.execute(
                r#"
                INSERT INTO series (url, domain, title, slug, created_at)
                VALUES (?, ?, ?, ?, ?)
                ON CONFLICT(url) DO UPDATE SET
                    domain = excluded.domain,
                    title = excluded.title,
                    slug = excluded.slug
                "#,
                params![url, domain, title, slug, now],
            )?;
            let id: i64 =
                conn.query_row("SELECT id FROM series WHERE url = ?", params![url], |r| {
                    r.get(0)
                })?;
            Ok(id)
        })
        .await
    }

    pub async fn create_batch(
        &self,
        series_id: Option<i64>,
        export_formats: Vec<String>,
    ) -> DbResult<i64> {
        self.run_blocking(move |conn, _| {
            let formats_json = serde_json::to_string(&export_formats)?;
            conn.execute(
                "INSERT INTO batches (series_id, export_formats, created_at) VALUES (?, ?, ?)",
                params![series_id, formats_json, now_iso()],
            )?;
            Ok(conn.last_insert_rowid())
        })
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn create_job(
        &self,
        batch_id: Option<i64>,
        series_id: Option<i64>,
        chapter_url: String,
        chapter_title: Option<String>,
        chapter_number: Option<f64>,
        chapter_slug: Option<String>,
        status: String,
        mode: Option<String>,
        reading_mode: Option<String>,
        output_dir: Option<String>,
        position: Option<i64>,
    ) -> DbResult<i64> {
        self.run_blocking(move |conn, _| {
            let pos = match position {
                Some(p) => p,
                None => conn.query_row(
                    "SELECT COALESCE(MAX(position), 0) + 1 FROM jobs",
                    [],
                    |r| r.get(0),
                )?,
            };
            conn.execute(
                r#"
                INSERT INTO jobs (
                    batch_id, series_id, chapter_url, chapter_title, chapter_number,
                    chapter_slug, status, mode, reading_mode, output_dir, position, created_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                "#,
                params![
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
                    pos,
                    now_iso(),
                ],
            )?;
            Ok(conn.last_insert_rowid())
        })
        .await
    }

    pub async fn get_job(&self, job_id: i64) -> DbResult<Option<JobRow>> {
        self.run_blocking(move |conn, _| query_job_by_id_sync(conn, job_id))
            .await
    }

    pub async fn list_jobs(
        &self,
        status: Option<String>,
        limit: i64,
        offset: i64,
    ) -> DbResult<Vec<JobRow>> {
        self.run_blocking(move |conn, _| {
            let mut sql_params: Vec<SqlValue> = Vec::new();
            let mut where_clause = String::new();
            if let Some(st) = status {
                let statuses: Vec<String> = st
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .collect();
                if statuses.len() == 1 {
                    where_clause = "WHERE j.status = ?".to_string();
                    sql_params.push(SqlValue::Text(statuses[0].clone()));
                } else if !statuses.is_empty() {
                    let placeholders = vec!["?"; statuses.len()].join(", ");
                    where_clause = format!("WHERE j.status IN ({placeholders})");
                    for s in statuses {
                        sql_params.push(SqlValue::Text(s));
                    }
                }
            }
            sql_params.push(SqlValue::Integer(limit));
            sql_params.push(SqlValue::Integer(offset));

            let query = format!(
                r#"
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
                "#
            );

            let mut stmt = conn.prepare(&query)?;
            let rows = stmt.query_map(params_from_iter(sql_params), row_to_job)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
        .await
    }

    pub async fn update_job(&self, job_id: i64, patch: JobPatch) -> DbResult<Option<JobRow>> {
        self.run_blocking(move |conn, _| {
            let mut assignments: Vec<String> = Vec::new();
            let mut values: Vec<SqlValue> = Vec::new();

            push_patch_sql("batch_id", &patch.batch_id, &mut assignments, &mut values);
            push_patch_sql("series_id", &patch.series_id, &mut assignments, &mut values);
            if let Some(v) = patch.chapter_url {
                assignments.push("chapter_url = ?".to_string());
                values.push(SqlValue::Text(v));
            }
            push_patch_sql("chapter_title", &patch.chapter_title, &mut assignments, &mut values);
            push_patch_sql("chapter_number", &patch.chapter_number, &mut assignments, &mut values);
            push_patch_sql("chapter_slug", &patch.chapter_slug, &mut assignments, &mut values);
            if let Some(v) = patch.status {
                assignments.push("status = ?".to_string());
                values.push(SqlValue::Text(v));
            }
            push_patch_sql("mode", &patch.mode, &mut assignments, &mut values);
            push_patch_sql("reading_mode", &patch.reading_mode, &mut assignments, &mut values);
            if let Some(v) = patch.total_images {
                assignments.push("total_images = ?".to_string());
                values.push(SqlValue::Integer(v));
            }
            if let Some(v) = patch.done_images {
                assignments.push("done_images = ?".to_string());
                values.push(SqlValue::Integer(v));
            }
            if let Some(v) = patch.failed_images {
                assignments.push("failed_images = ?".to_string());
                values.push(SqlValue::Integer(v));
            }
            push_patch_sql("output_dir", &patch.output_dir, &mut assignments, &mut values);
            push_patch_sql("error_code", &patch.error_code, &mut assignments, &mut values);
            push_patch_sql("error_message", &patch.error_message, &mut assignments, &mut values);
            if let Some(v) = patch.position {
                assignments.push("position = ?".to_string());
                values.push(SqlValue::Integer(v));
            }
            push_patch_sql("started_at", &patch.started_at, &mut assignments, &mut values);
            push_patch_sql("finished_at", &patch.finished_at, &mut assignments, &mut values);

            if !assignments.is_empty() {
                values.push(SqlValue::Integer(job_id));
                let sql = format!("UPDATE jobs SET {} WHERE id = ?", assignments.join(", "));
                conn.execute(&sql, params_from_iter(values))?;
            }
            query_job_by_id_sync(conn, job_id)
        })
        .await
    }

    pub async fn reorder_jobs(&self, job_ids: Vec<i64>) -> DbResult<()> {
        if job_ids.is_empty() {
            return Ok(());
        }
        self.run_blocking(move |conn, _| {
            let tx = conn.transaction()?;
            for (idx, jid) in job_ids.iter().enumerate() {
                tx.execute(
                    "UPDATE jobs SET position = ? WHERE id = ?",
                    params![(idx + 1) as i64, *jid],
                )?;
            }
            let placeholders = vec!["?"; job_ids.len()].join(", ");
            let sql = format!(
                "SELECT id FROM jobs WHERE id NOT IN ({placeholders}) ORDER BY position ASC, id ASC"
            );
            let mut rest_ids = Vec::new();
            {
                let mut stmt = tx.prepare(&sql)?;
                let id_vals: Vec<SqlValue> = job_ids.iter().copied().map(SqlValue::Integer).collect();
                let rows = stmt.query_map(params_from_iter(id_vals), |r| r.get::<_, i64>(0))?;
                for r in rows {
                    rest_ids.push(r?);
                }
            }
            let offset = (job_ids.len() + 1) as i64;
            for (i, jid) in rest_ids.into_iter().enumerate() {
                tx.execute(
                    "UPDATE jobs SET position = ? WHERE id = ?",
                    params![offset + i as i64, jid],
                )?;
            }
            tx.commit()?;
            Ok(())
        })
        .await
    }

    pub async fn replace_job_images(&self, job_id: i64, image_urls: Vec<String>) -> DbResult<()> {
        self.run_blocking(move |conn, _| {
            let tx = conn.transaction()?;
            tx.execute("DELETE FROM images WHERE job_id = ?", params![job_id])?;
            {
                let mut stmt = tx.prepare(
                    "INSERT INTO images (job_id, idx, url, status) VALUES (?, ?, ?, ?)",
                )?;
                for (i, url) in image_urls.iter().enumerate() {
                    stmt.execute(params![job_id, (i + 1) as i64, url, "pending"])?;
                }
            }
            tx.execute(
                "UPDATE jobs SET total_images = ?, done_images = 0, failed_images = 0 WHERE id = ?",
                params![image_urls.len() as i64, job_id],
            )?;
            tx.commit()?;
            Ok(())
        })
        .await
    }

    /// Thay thế toàn bộ ảnh của job với chỉ số (`idx`) và trạng thái (`status`) tùy chỉnh.
    /// Dùng để giữ nguyên `idx` theo thứ tự trang khi có trang thiếu (failed row).
    pub async fn replace_job_images_full(
        &self,
        job_id: i64,
        images: Vec<(i64, String, &str)>,
    ) -> DbResult<()> {
        // Closure chạy trên thread khác (`'static`): chuyển `&str` thành `String` và chốt tổng trước khi move.
        let images: Vec<(i64, String, String)> = images
            .into_iter()
            .map(|(idx, url, status)| (idx, url, status.to_string()))
            .collect();
        let total = images.len() as i64;
        self.run_blocking(move |conn, _| {
            let tx = conn.transaction()?;
            tx.execute("DELETE FROM images WHERE job_id = ?", params![job_id])?;
            {
                let mut stmt = tx.prepare(
                    "INSERT INTO images (job_id, idx, url, status) VALUES (?, ?, ?, ?)",
                )?;
                for (idx, url, status) in images {
                    stmt.execute(params![job_id, idx, url, status])?;
                }
            }
            tx.execute(
                "UPDATE jobs SET total_images = ?, done_images = 0, failed_images = 0 WHERE id = ?",
                params![total, job_id],
            )?;
            tx.commit()?;
            Ok(())
        })
        .await
    }

    pub async fn update_image(
        &self,
        job_id: i64,
        idx: i64,
        patch: ImagePatch,
    ) -> DbResult<Option<ImageRow>> {
        self.run_blocking(move |conn, _| {
            let mut assignments: Vec<String> = Vec::new();
            let mut values: Vec<SqlValue> = Vec::new();

            if let Some(v) = patch.url {
                assignments.push("url = ?".to_string());
                values.push(SqlValue::Text(v));
            }
            if let Some(v) = patch.status {
                assignments.push("status = ?".to_string());
                values.push(SqlValue::Text(v));
            }
            push_patch_sql("path", &patch.path, &mut assignments, &mut values);
            push_patch_sql("sha256", &patch.sha256, &mut assignments, &mut values);
            push_patch_sql("width", &patch.width, &mut assignments, &mut values);
            push_patch_sql("height", &patch.height, &mut assignments, &mut values);
            push_patch_sql("bytes", &patch.bytes, &mut assignments, &mut values);
            if let Some(v) = patch.attempts {
                assignments.push("attempts = ?".to_string());
                values.push(SqlValue::Integer(v));
            }
            push_patch_sql("error_code", &patch.error_code, &mut assignments, &mut values);
            push_patch_sql("error_message", &patch.error_message, &mut assignments, &mut values);

            if !assignments.is_empty() {
                values.push(SqlValue::Integer(job_id));
                values.push(SqlValue::Integer(idx));
                let sql = format!(
                    "UPDATE images SET {} WHERE job_id = ? AND idx = ?",
                    assignments.join(", ")
                );
                conn.execute(&sql, params_from_iter(values))?;
            }

            let row = conn
                .query_row(
                    "SELECT * FROM images WHERE job_id = ? AND idx = ?",
                    params![job_id, idx],
                    row_to_image,
                )
                .optional()?;
            Ok(row)
        })
        .await
    }

    pub async fn get_job_images(
        &self,
        job_id: i64,
        limit: i64,
        offset: i64,
    ) -> DbResult<Vec<ImageRow>> {
        self.run_blocking(move |conn, _| {
            let mut stmt = conn.prepare(
                "SELECT * FROM images WHERE job_id = ? ORDER BY idx ASC LIMIT ? OFFSET ?",
            )?;
            let rows = stmt.query_map(params![job_id, limit, offset], row_to_image)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
        .await
    }

    pub async fn get_failed_images(&self, job_id: i64) -> DbResult<Vec<ImageRow>> {
        self.run_blocking(move |conn, _| {
            let mut stmt = conn.prepare(
                "SELECT * FROM images WHERE job_id = ? AND status = 'failed' ORDER BY idx ASC",
            )?;
            let rows = stmt.query_map(params![job_id], row_to_image)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
        .await
    }

    pub async fn record_export(
        &self,
        job_id: i64,
        fmt: String,
        path: String,
        size_bytes: i64,
    ) -> DbResult<i64> {
        self.run_blocking(move |conn, _| {
            conn.execute(
                "INSERT INTO exports (job_id, format, path, bytes, created_at) VALUES (?, ?, ?, ?, ?)",
                params![job_id, fmt, path, size_bytes, now_iso()],
            )?;
            Ok(conn.last_insert_rowid())
        })
        .await
    }

    pub async fn get_job_exports(&self, job_id: i64) -> DbResult<Vec<ExportRow>> {
        self.run_blocking(move |conn, _| {
            let mut stmt = conn.prepare("SELECT * FROM exports WHERE job_id = ? ORDER BY id ASC")?;
            let rows = stmt.query_map(params![job_id], |r| {
                Ok(ExportRow {
                    id: r.get("id")?,
                    job_id: r.get("job_id")?,
                    format: r.get("format")?,
                    path: r.get("path")?,
                    bytes: r.get("bytes")?,
                    created_at: r.get("created_at")?,
                })
            })?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
        .await
    }

    pub async fn get_downloaded_chapter_urls(&self) -> DbResult<HashSet<String>> {
        self.run_blocking(|conn, _| {
            let mut stmt = conn.prepare(
                "SELECT DISTINCT chapter_url FROM jobs WHERE status = 'completed'",
            )?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            let mut out = HashSet::new();
            for row in rows {
                let u = row?;
                if !u.is_empty() {
                    out.insert(u);
                }
            }
            Ok(out)
        })
        .await
    }

    pub async fn reset_interrupted_jobs(&self) -> DbResult<usize> {
        self.run_blocking(|conn, _| {
            let count = conn.execute(
                r#"
                UPDATE jobs
                SET status = 'queued', started_at = NULL
                WHERE status IN ('resolving', 'downloading', 'exporting')
                "#,
                [],
            )?;
            Ok(count)
        })
        .await
    }

    pub async fn delete_job(&self, job_id: i64) -> DbResult<bool> {
        self.run_blocking(move |conn, _| {
            let count = conn.execute("DELETE FROM jobs WHERE id = ?", params![job_id])?;
            Ok(count > 0)
        })
        .await
    }
}

fn read_all_settings_conn(conn: &Connection, download_dir: &Path) -> DbResult<Map<String, Value>> {
    let mut merged = default_settings(download_dir);
    let mut stmt = conn.prepare("SELECT key, value FROM settings")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    for row in rows {
        let (k, raw) = row?;
        let parsed = serde_json::from_str::<Value>(&raw).unwrap_or(Value::String(raw));
        merged.insert(k, parsed);
    }
    Ok(merged)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn wal_foreign_keys_settings_and_crud_work() {
        let tmp = std::env::temp_dir().join("mangadl_db_test");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let db = Database::open(&tmp.join("test.db"), &tmp.join("downloads")).unwrap();

        let settings = db.get_all_settings().await.unwrap();
        assert_eq!(settings.get("max_parallel_images"), Some(&json!(4)));

        let mut patch = Map::new();
        patch.insert("max_parallel_images".to_string(), json!(8));
        patch.insert("dedupe_manga".to_string(), json!(false));
        let updated = db.save_settings(patch).await.unwrap();
        assert_eq!(updated.get("max_parallel_images"), Some(&json!(8)));
        assert_eq!(updated.get("dedupe_manga"), Some(&json!(false)));

        let sid = db
            .upsert_series(
                "https://example.test/m/1".into(),
                "example.test".into(),
                "Test Manga".into(),
                "test-manga".into(),
            )
            .await
            .unwrap();
        let bid = db.create_batch(Some(sid), vec!["cbz".into()]).await.unwrap();
        let jid = db
            .create_job(
                Some(bid),
                Some(sid),
                "https://example.test/m/1/ch-1".into(),
                Some("Chapter 1".into()),
                Some(1.0),
                Some("chapter-001".into()),
                "resolving".into(),
                None,
                None,
                None,
                None,
            )
            .await
            .unwrap();

        db.replace_job_images(jid, vec!["https://cdn/1.jpg".into(), "https://cdn/2.jpg".into()])
            .await
            .unwrap();
        let imgs = db.get_job_images(jid, 100, 0).await.unwrap();
        assert_eq!(imgs.len(), 2);
        assert_eq!(imgs[0].idx, 1);

        let reset = db.reset_interrupted_jobs().await.unwrap();
        assert_eq!(reset, 1);
        let j = db.get_job(jid).await.unwrap().unwrap();
        assert_eq!(j.status, "queued");
        assert_eq!(j.export_formats, vec!["cbz"]);

        assert!(db.delete_job(jid).await.unwrap());
        assert!(db.get_job_images(jid, 100, 0).await.unwrap().is_empty());

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
