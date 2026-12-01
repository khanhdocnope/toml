# Domain Glossary (Python → Rust)

| Python Term / Symbol | Meaning | Rust Target |
| :--- | :--- | :--- |
| `AppError` / `ERROR_CATALOG` | Standardized error (`code`, Vietnamese `message`, `hint`, `http_status`, `detail`) | `mangadl_core::errors::AppError` (`ErrorCode` enum + catalog) |
| `MangaMetadata` | Resolved URL metadata (`kind`: `chapter\|series\|unknown`, `reading_mode`, `chapters`, `image_count`) | `mangadl_core::models::MangaMetadata` |
| `ChapterInfo` | Single chapter entry (`id`, `title`, `chapter_number`, `url`, `upload_date`) | `mangadl_core::models::ChapterInfo` |
| `ChapterPages` | Extracted page URLs (`pages`, `headers`, `reading_mode`, `mode`, `confidence`, `derived_gallery`) | `mangadl_core::models::ChapterPages` |
| `PagedGalleryInfo` | Detected 1-image-per-URL gallery (`gallery_url`, `page_urls`, `total_pages`, `is_overview`) | `mangadl_extractors::candidates::PagedGalleryInfo` |
| `Series` / `Batch` / `Job` / `ImageRow` / `ExportRow` | SQLite rows in `mangadl.db` | `mangadl_db::models::{Series, Batch, Job, ImageRow, ExportRow}` |
| `DEFAULT_SETTINGS` | App configuration map stored as JSON values in `settings` table | `mangadl_core::config::Settings` |
| `validate_target_url` | SSRF validator blocking loopback/private/link-local hosts unless `allow_private_hosts=true` | `mangadl_core::security::validate_target_url` |
| `LibraryService` | Scans `downloads/` for folders & `_exports/*.cbz\|zip\|pdf`, reads archive pages, deletes manga | `mangadl_library::LibraryService` |
| `DownloaderService` + `EventBus` | Worker pool + 3-tier semaphores (chapter × image × domain) + SSE broadcast channel | `mangadl_downloader::{DownloaderService, EventBus}` |
| `PlaywrightPool` / `open_interactive_verification` | Headless CDP browser pool + interactive `headless=False` Cloudflare window | `mangadl_browser::{CdpPool, open_interactive_verification}` |
