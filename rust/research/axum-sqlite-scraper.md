# Rust Crate Research: Axum, rusqlite, reqwest, and scraper / regex / fancy-regex

Target crates:
- `axum = { version = "0.8.9", features = ["multipart"] }`
- `tokio = { version = "1", features = ["full"] }`, `tokio-util = { version = "0.7", features = ["io"] }`, `tokio-stream = { version = "0.1", features = ["sync"] }`
- `tower-http = { version = "0.6", features = ["cors"] }`, `rust-embed = "8.12"`, `mime_guess = "2.0"`
- `rusqlite = { version = "0.43.0", features = ["bundled"] }` (or latest compatible bundled 0.3x/0.4x)
- `reqwest = { version = "0.13", features = ["cookies", "json", "stream", "gzip", "brotli", "deflate"] }`, `httpdate = "1.0"`
- `scraper = "0.29.0"`, `regex = "1"`, `fancy-regex = "0.20.2"`, `url = "2"`

## Critical Semantic Traps
1. **Axum 0.8 `matchit` route syntax & mid-path catch-all:** Use `/{id}` and `/{*path}` (never `/:id` or `/*path`). `matchit` forbids mid-path wildcards like `/api/read/{manga_id}/{*chapter_id}/page/{page_idx}`; register a single `/api/read/{manga_id}/{*rest}` and split trailing `/page/<idx>` inside the handler.
2. **CORS `Vary: Origin` with credentials:** `CorsLayer::new().allow_origin(AllowOrigin::mirror_request()).allow_credentials(true)` (using `AllowOrigin::any()` with `allow_credentials(true)` panics at runtime).
3. **Path traversal HTTP status parity:** Do lexical path normalization on percent-decoded paths + `\0` rejection + ancestor containment check before `canonicalize()` so missing traversal paths like `/api/downloads/..%2F..%2Fetc%2Fpasswd` return `403` (`Access denied`) rather than `404`.
4. **`rusqlite` WAL + `foreign_keys`:** Use `pragma_update(None, "journal_mode", "WAL")` (not `execute()`), enable `foreign_keys = ON` + `busy_timeout(5000ms)` on every connection, read `jobs.chapter_number` via `ValueRef` (supports `REAL`/`INTEGER`/`TEXT`/`NULL`), and flatten `batches.export_formats` into `export_formats`.
5. **`reqwest` cookies & SSRF redirects:** `reqwest::cookie::Jar` has no `remove`/`clear`; manage domain cookies + `.ua.txt` explicitly in `CookieStore` and enforce SSRF validation inside `redirect::Policy::custom` (limit 5 redirects).
6. **`scraper` `<noscript>` & `fancy-regex` lookahead:** `html5ever` parses `<noscript>` contents as a `Text` node (`inner_html()` HTML-escapes `<` and `>`!); extract `.text().collect::<String>()` and parse with `Html::parse_fragment`. Use `fancy_regex` ONLY for `_pick_best_from_srcset` lookahead (`candidates.py:92`), and `\A...\z` for fullmatch patterns.
