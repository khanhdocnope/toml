# Architecture Decisions (mangadl Python → Pure Rust)

## ADR-001: Whole-App Pure Rust Server (`axum` + `tokio` + `reqwest`)
Status: accepted (2026-11-26)
Context: Bundling Python + FastAPI + Playwright + Pillow + ReportLab + PySide6/QtWebEngine produces a slow-starting ~200MB executable. Profiling showed CPU hotspots in PDF/image processing and HTML DOM scoring, while the user wants a fast, lightweight standalone Rust binary.
Decision: Port the entire backend and desktop launcher to a single pure-Rust executable (`mangadl.exe`) built around `tokio`, `axum`, and `reqwest`, keeping Python only as reference until `app lift` removes all fallbacks.
Consequences: Eliminates Python runtime and PyInstaller unpacking overhead; targets ~12–20 MB release binary on Windows x64.

## ADR-002: Embedded Web UI + Chrome/Chromium `--app` Window (No Edge WebView2)
Status: accepted (2026-11-26)
Context: The user rejected Edge WebView2 and heavy QtWebEngine (~150MB) while wanting to preserve the existing "Công cụ yên tĩnh" HTML/CSS/JS Web UI and offline reader (`app/static/`).
Decision: Embed `app/static/` directly inside the Rust binary (`rust-embed`). On startup (unless `--web` / `WEB_ONLY=1` is passed), launch an installed Chromium-family browser (Chrome/Brave/Edge/Chromium, preferring Chrome/Chromium) in `--app=http://127.0.0.1:<port>` standalone window mode with a dedicated `--user-data-dir` under `data/app_profile/` and clean shutdown monitoring; fall back to opening the system default browser if unavailable.
Consequences: Keeps 100% of existing Web UI and `reader.html`, avoids Edge WebView2 dependency and 150MB browser-engine bundle bloat.

## ADR-003: Replace Playwright with Rust `chromiumoxide` CDP (+ Native Interactive Verification)
Status: accepted (2026-11-26)
Context: `playwright` (Node driver + Python bindings) has no Rust equivalent in the crate table.
Decision: Use `chromiumoxide` over CDP controlling an installed Chrome/Chromium/Edge binary on Windows/desktop for JS rendering fallback, network image interception, scroll/paged DOM extraction, and interactive `headless=False` Cloudflare verification (`open_interactive_verification` -> saves domain cookies + User-Agent). Never bypass CAPTCHAs automatically; interactive verification remains user-driven.
Consequences: Zero Node/Playwright driver runtime inside the Rust binary while preserving CDP features and manual Cloudflare cookie capture.

## ADR-004: Drop Legacy `/api/tasks*`, `/api/info`, `/api/download`, `/api/progress/*`, and `scripts/`
Status: accepted (2026-11-26)
Context: Legacy v1 routes (`/api/info`, `/api/download`, `/api/tasks*`, `/api/progress/*`) and `scripts/` are superseded by v2 `/api/resolve`, `/api/jobs*`, `/api/events`, `/api/library*`, and `/api/read*`.
Decision: Scope the Rust port strictly to the active v2 Web UI routes (`/`, `/static/*`, `/api/health`, `/api/resolve`, `/api/jobs*`, `/api/batches/*/export-merged`, `/api/thumbs/*`, `/api/open-folder`, `/api/settings`, `/api/cookies*`, `/api/events`, `/api/library*`, `/api/read*`, `/api/downloads/*`).
Consequences: Smaller surface area; legacy v1 compatibility shims are intentionally dropped.

## ADR-005: Preserve SQLite Schema (`data/mangadl.db`), Disk Layout, and Cookie Files
Status: accepted (2026-11-26)
Context: Users already have existing `data/mangadl.db`, `data/cookies/<domain>.json` + `<domain>.ua.txt`, `data/thumbs/`, and `downloads/<series>/<chapter>/` + `_exports/` folders.
Decision: Use `rusqlite` (bundled SQLite with WAL + `foreign_keys=ON`) operating on the exact `schema_migrations`, `series`, `batches`, `jobs`, `images`, `exports`, `settings` SQLite tables and identical JSON/Netscape cookie files (`data/cookies/<domain>.json`, `<domain>.ua.txt`) and `downloads/` directory hierarchy.
Consequences: Existing user data migrates seamlessly without re-downloading.

## ADR-006: Equivalence Bar (JSON/Error Codes/Layouts, Normalized Noise)
Status: accepted (2026-11-26)
Context: Exact timestamps, SQLite timestamps, JSON key order, UUID temp names, and detailed log phrasing vary naturally across async runtimes.
Decision: Require exact parity for HTTP status codes, JSON response structures, `ERROR_CATALOG` error codes (`NETWORK`, `CLOUDFLARE_CHALLENGE`, `PRIVATE_HOST_BLOCKED`, etc.), security guards (SSRF private host blocking, path traversal rejection, cookie value redaction), and output CBZ/ZIP/PDF/`ComicInfo.xml` validity; normalize timestamps, key order, and UUIDs during replay.
Consequences: Replay checks remain strict on behavior and security without breaking on non-deterministic fields.

## ADR-007: Pure-Rust PDF, Archive (`zip`), Image Validation (`image`), and HTML Scraping (`scraper`)
Status: accepted (2026-11-26)
Context: `pillow`, `img2pdf`, `reportlab`, and `beautifulsoup4` have Rust equivalents `image`, `lopdf`, `zip`, `quick-xml`, and `scraper`.
Decision: Implement image magic-byte + decode validation & thumbnail generation with `image`, `ZIP_STORED` CBZ/ZIP + `ComicInfo.xml` with `zip` + `quick-xml`, lossless/fallback PDF generation with `lopdf` (+ `image`), and HTML candidate/chapter/gallery extraction with `scraper` + `regex`/`fancy-regex`.
Consequences: Zero C/Python external dependencies for image/archive/PDF/HTML work; static Windows binary compiles cleanly.

## ADR-008: Target Platform & CI Packaging
Status: accepted (2026-11-26)
Context: Primary user runs Windows x64 and builds via GitHub Actions with Artifact storage quota limits.
Decision: Target `x86_64-pc-windows-msvc` (`cargo build --release`) producing single `mangadl.exe` (~12–20 MB), tested with `cargo test` + `app replay` in CI and published to GitHub Releases.
Consequences: Clean fast single-binary release pipeline.

## ADR-009: Checkpoints
Status: accepted (2026-11-26)
Context: User requested end-to-end execution through lift to pure Rust binary before stopping for final review.
Decision: Port continuously across Wave 1 (core models/DB/cookies/validate/exporter/library) → Wave 2 (extractors/candidates/CDP browser) → Wave 3 (downloader queue/API routes/SSE/launcher) → `app lift`, keeping `rust/MAP.md` and `app replay` green at every step.
Consequences: Every wired unit is verified incrementally via unit tests + `app replay`.

## ADR-010: localStorage Beside Cookies (`<domain>.localstorage`)
Status: accepted (2026-12-18)
Context: Some sites (e.g. 18+ gated webtoon/scroll readers) keep the login token in `localStorage`, not in cookies, so saved cookies alone never restore the session.
Decision: Store per-domain `localStorage` as a flat `{key: value}` JSON object in `data/cookies/<domain>.localstorage` (additive; existing `<domain>.json` / `<domain>.ua.txt` are untouched, `www.` stripped). It is replayed by an init script injected before page JS (CDP `Page.addScriptToEvaluateOnNewDocument`, WebView2 `with_initialization_script`), guarded to the same site, and re-applied only when the saved data changes. Captured on "Hoàn tất" in both verify browsers, and written back after CDP page use so rotated tokens survive. `POST /api/cookies` accepts an optional `local_storage` (and auto-detects `localStorage` / Playwright `origins` inside `content`); `GET /api/cookies` adds `local_storage_count` only when non-zero, keeping the original response contract.
Consequences: Token-in-localStorage logins work for downloads. sessionStorage and IndexedDB are not covered.
