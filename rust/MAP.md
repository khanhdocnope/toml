# Migration Map (`mangadl` → Pure Rust)

- **Goal**: Standalone pure Rust `mangadl.exe` (`axum` server + embedded `app/static/` + `chromiumoxide` CDP + Chrome `--app` window launcher), verified against `rust/app-cases/http/` via `app replay`.
- **Decisions**: [DECISIONS.md](DECISIONS.md) | **Glossary**: [GLOSSARY.md](GLOSSARY.md) | **Rules**: [RULES.md](RULES.md)

## Research Topics
- [chromiumoxide CDP & Interactive Chrome](research/chromiumoxide-cdp.md) (`done`)
- [Image Validation, ZIP/CBZ & PDF Export](research/image-pdf-archive.md) (`done`)
- [Axum, SQLite (rusqlite) & Scraper](research/axum-sqlite-scraper.md) (`done`)

## Port Units & Waves
| Wave | Unit ID | Scope | Status |
| :--- | :--- | :--- | :--- |
| 0 | `front-door` | `rust/app` Axum front-door server + static assets + proxy fallback (`app_record` / `app_front_door`, 19/19 replay pass) | `done` |
| 1 | `core-errors-config` | `app/config.py`, `app/errors.py`, SSRF `validate_target_url`, `slugify_vi` / `sanitize_filename` / `make_chapter_slug` (`mangadl-core`) | `done` |
| 1 | `db-store` | `app/db.py` (SQLite WAL, migrations, series/batches/jobs/images/exports/settings CRUD, resume interrupted) (`mangadl-db`) | `done` |
| 1 | `cookies-store` | `app/services/cookies.py` (JSON/Netscape parser, `save/list/load/delete`, `.ua.txt`, secret hiding) (`mangadl-cookies`) | `done` |
| 1 | `image-validate` | `app/services/validate.py` (magic bytes, image integrity/dims/area filter, atomic write, disk check, 240px JPEG thumb) (`mangadl-media`) | `done` |
| 1 | `exporter-archive` | `app/services/exporter.py` (ZIP/CBZ `ZIP_STORED` + `ComicInfo.xml`, PDF export, merged batch ZIP) (`mangadl-media`) | `done` |
| 1 | `library-reader` | `app/services/library.py` (`scan_library`, cover fallback, offline chapter pages, archive page stream, `delete_manga`) (`mangadl-library`) | `done` |
| 2 | `extract-candidates` | `app/extractors/candidates.py` (DOM/lazy/srcset/noscript/JSON extraction, clustering/scoring, `detect_paged_gallery`, `filter_repeated_warning_images`, `derive_gallery_image_urls`) (`mangadl-extractors`) | `done` |
| 2 | `extract-sites` | `app/extractors/{webtoons,mangadex,generic}.py` (HTTP Tier 0 + paged gallery probe + site APIs) (`mangadl-extractors`) | `done` |
| 2 | `browser-cdp` | `app/extractors/{browser,pw_extractor}.py` (`chromiumoxide` pool, intercept/scroll/paged/canvas, interactive CF verification) (`mangadl-browser`) | `done` |
| 3 | `downloader-queue` | `app/services/downloader.py` (queue worker pool, retries, 404 ext fallback, SHA-256 dedupe, SSE `EventBus`, pause/resume/cancel/retry) (`mangadl-downloader`) | `done` |
| 3 | `api-routes-app` | All active `/api/*` routes in `app/main.py` wired directly in `rust/app`, embedded `app/static`, Chrome `--app` launcher (`rust/app`) | `done` |
| 4 | `app-lift` | Remove Python proxy fallback, run pure Rust `mangadl.exe`, verify `app_replay` 19/19 & update Windows CI (`rust/app`, `.github/workflows/build-windows.yml`) | `done` |
