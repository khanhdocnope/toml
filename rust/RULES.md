# Port Behavioral Rules

- Keep UTF-8 encoding and exact Vietnamese UI/error messages (`ERROR_CATALOG`) across all JSON error payloads (`{"error": {"code", "message", "hint", "detail"}}`).
- Never return cookie `value` strings in `GET /api/cookies` or any listing endpoint (metadata `{domain, count, expires}` only).
- Enforce SSRF protection (`PRIVATE_HOST_BLOCKED` HTTP 400) on all URL-accepting endpoints unless `allow_private_hosts=true` in settings.
- Enforce path containment on `/api/downloads/*`, `/api/read/*`, `/api/library/*`, `/api/open-folder`, and cookie domain normalization (`normalize_domain`).
- Use `ZIP_STORED` (uncompressed) for CBZ and ZIP exports with `ComicInfo.xml` UTF-8 metadata.
- Strip repeated static warning/notice images shared across >= 2 pages in paginated galleries before returning page image lists.
- Never hide panics or `unwrap()` in runtime request handlers; convert errors cleanly to `AppError`.
