import io
import json
from pathlib import Path
from unittest.mock import AsyncMock, patch

import httpx
import pytest
from fastapi.testclient import TestClient
from PIL import Image

import app.config as config
import app.db as db
from app.extractors.base import ChapterInfo, MangaMetadata
from app.main import app
from app.services.downloader import downloader_service


def _png_bytes(width: int = 400, height: int = 600, color=(30, 140, 210)) -> bytes:
    buf = io.BytesIO()
    Image.new("RGB", (width, height), color=color).save(buf, format="PNG")
    return buf.getvalue()


@pytest.fixture
def isolated_api_client(tmp_path, monkeypatch):
    data_dir = tmp_path / "data"
    dl_dir = tmp_path / "downloads"
    cookies_dir = data_dir / "cookies"
    thumbs_dir = data_dir / "thumbs"
    logs_dir = data_dir / "logs"
    for d in (data_dir, dl_dir, cookies_dir, thumbs_dir, logs_dir):
        d.mkdir(parents=True, exist_ok=True)

    monkeypatch.setattr(config, "DATA_DIR", data_dir)
    monkeypatch.setattr(config, "DOWNLOAD_DIR", dl_dir)
    monkeypatch.setitem(config.DEFAULT_SETTINGS, "download_dir", str(dl_dir))
    monkeypatch.setattr(config, "COOKIES_DIR", cookies_dir)
    monkeypatch.setattr(config, "THUMBS_DIR", thumbs_dir)
    monkeypatch.setattr(config, "LOGS_DIR", logs_dir)
    monkeypatch.setattr(config, "DB_PATH", data_dir / "api_test.db")

    with TestClient(app) as client:
        yield client, tmp_path


def test_api_health_and_settings(isolated_api_client):
    client, tmp_path = isolated_api_client

    r_health = client.get("/api/health")
    assert r_health.status_code == 200
    health = r_health.json()
    assert health["ok"] is True
    assert "version" in health
    assert isinstance(health["playwright_installed"], bool)

    r_get = client.get("/api/settings")
    assert r_get.status_code == 200
    assert r_get.json()["max_parallel_chapters"] == 2

    r_put = client.put("/api/settings", json={
        "download_dir": str(tmp_path / "downloads"),
        "max_parallel_chapters": 5,
        "max_parallel_images": 8,
        "dedupe_manga": False,
        "theme": "dark",
    })
    assert r_put.status_code == 200
    body = r_put.json()
    assert body["max_parallel_chapters"] == 5
    assert body["max_parallel_images"] == 8
    assert body["dedupe_manga"] is False
    assert body["theme"] == "dark"


def test_api_cookies_crud_and_secret_hiding(isolated_api_client):
    client, _ = isolated_api_client

    payload = json.dumps([
        {"name": "session", "value": "SUPER_SECRET_TOKEN_12345", "expires": 1893456000}
    ])
    r_post = client.post("/api/cookies", json={"domain": "example.test", "content": payload})
    assert r_post.status_code == 200
    assert r_post.json()["domain"] == "example.test"
    assert r_post.json()["count"] == 1

    r_list = client.get("/api/cookies")
    assert r_list.status_code == 200
    assert "SUPER_SECRET_TOKEN_12345" not in r_list.text
    items = r_list.json()
    assert len(items) == 1
    assert set(items[0].keys()) == {"domain", "count", "expires"}

    r_del = client.delete("/api/cookies/example.test")
    assert r_del.status_code == 200
    assert client.get("/api/cookies").json() == []


def test_api_resolve_and_ssrf_block(isolated_api_client):
    client, _ = isolated_api_client

    # SSRF private/loopback host checks
    blocked_urls = [
        "http://localhost:8000/secret",
        "http://127.0.0.1/admin",
        "http://10.0.0.5/internal",
        "http://192.168.1.10/router",
        "http://169.254.169.254/latest/meta-data/",
        "http://[::1]:8080/test",
    ]
    for bad_url in blocked_urls:
        r = client.post("/api/resolve", json={"url": bad_url})
        assert r.status_code == 400
        err = r.json()["error"]
        assert err["code"] == "PRIVATE_HOST_BLOCKED"

    # Invalid scheme
    r_scheme = client.post("/api/resolve", json={"url": "file:///etc/passwd"})
    assert r_scheme.status_code == 400
    assert r_scheme.json()["error"]["code"] == "INVALID_URL"

    # Valid mocked resolve
    mock_meta = MangaMetadata(
        id="series-1",
        title="Hiệp Sĩ Bóng Đêm",
        description="Mô tả",
        cover_url="https://cdn.example.test/cover.jpg",
        author="Tác giả",
        status="Ongoing",
        source="example.test",
        chapters=[
            ChapterInfo(
                id="ch-1",
                title="Chương 1",
                chapter_number="1",
                url="https://example.test/series/1/ch-1",
                upload_date="2026-01-01",
            )
        ],
        url="https://example.test/series/1",
        kind="series",
        reading_mode="vertical",
        confidence=0.92,
        site="example.test",
    )
    mock_ext = AsyncMock()
    mock_ext.fetch_metadata.return_value = mock_meta

    with patch("app.main.get_extractor", return_value=mock_ext):
        r_ok = client.post("/api/resolve", json={"url": "https://example.test/series/1"})

    assert r_ok.status_code == 200
    data = r_ok.json()
    assert data["kind"] == "series"
    assert data["title"] == "Hiệp Sĩ Bóng Đêm"
    assert data["confidence"] == 0.92
    assert data["chapters"][0]["slug"] == "chapter-001"
    assert data["chapters"][0]["upload_date"] == "2026-01-01"

    # Forward kind_hint when provided, and reject invalid kind_hint
    with patch("app.main.get_extractor", return_value=mock_ext):
        r_hint = client.post(
            "/api/resolve",
            json={"url": "https://example.test/series/1", "kind_hint": "series"},
        )
        assert r_hint.status_code == 200
        mock_ext.fetch_metadata.assert_awaited_with("https://example.test/series/1", kind_hint="series")

        r_bad_hint = client.post(
            "/api/resolve",
            json={"url": "https://example.test/series/1", "kind_hint": "invalid"},
        )
        assert r_bad_hint.status_code == 400
        assert r_bad_hint.json()["error"]["code"] == "INVALID_URL"


def test_api_jobs_lifecycle_export_and_download(isolated_api_client):
    client, tmp_path = isolated_api_client

    # Prevent background dispatcher from hitting external network during job creation test
    with patch.object(downloader_service, "run_job", new_callable=AsyncMock):
        r_create = client.post("/api/jobs", json={
            "series": {"url": "https://example.test/s/1", "title": "Truyện Kiểm Thử"},
            "chapters": [
                {"url": "https://example.test/s/1/ch-1", "title": "Tập 1", "chapter_number": 1},
                {"url": "https://example.test/s/1/ch-2", "title": "Tập 2", "chapter_number": 2},
            ],
            "export_formats": ["cbz"],
        })
    assert r_create.status_code == 200
    created = r_create.json()
    batch_id = created["batch_id"]
    j1, j2 = created["job_ids"]

    assert len(client.get("/api/jobs").json()) == 2
    assert client.get(f"/api/jobs/{j1}").json()["series_title"] == "Truyện Kiểm Thử"

    # Pause, resume, reorder, cancel
    assert client.post(f"/api/jobs/{j1}/pause").json()["status"] == "paused"
    assert client.post(f"/api/jobs/{j1}/resume").json()["status"] == "queued"
    assert client.post("/api/jobs/reorder", json={"job_ids": [j2, j1]}).status_code == 200
    jobs_after_reorder = client.get("/api/jobs").json()
    assert [j["id"] for j in jobs_after_reorder] == [j2, j1]

    # Seed images on disk for j1 and j2 so /export, /download, and /export-merged work offline
    dl_dir = Path(config.DOWNLOAD_DIR)
    for jid, slug in ((j1, "chapter-001-tap-1"), (j2, "chapter-002-tap-2")):
        chap_dir = dl_dir / "truyen-kiem-thu" / slug
        chap_dir.mkdir(parents=True, exist_ok=True)
        (chap_dir / "0001.png").write_bytes(_png_bytes())

    r_exp1 = client.post(f"/api/jobs/{j1}/export", json={"formats": ["cbz"]})
    r_exp2 = client.post(f"/api/jobs/{j2}/export", json={"formats": ["cbz"]})
    assert r_exp1.status_code == 200
    assert r_exp2.status_code == 200

    r_dl = client.get(f"/api/jobs/{j1}/download?format=cbz")
    assert r_dl.status_code == 200
    assert r_dl.headers["content-type"].startswith("application/vnd.comicbook+zip")
    assert r_dl.content[:2] == b"PK"

    r_merge = client.post(f"/api/batches/{batch_id}/export-merged", json={"formats": ["cbz"]})
    assert r_merge.status_code == 200
    assert r_merge.json()["file_count"] == 2
    assert Path(r_merge.json()["path"]).exists()

    assert client.post(f"/api/jobs/{j2}/cancel").json()["status"] == "cancelled"
    assert client.delete(f"/api/jobs/{j2}?delete_files=true").status_code == 200
    assert client.get(f"/api/jobs/{j2}").status_code == 404


def test_api_path_traversal_blocked(isolated_api_client):
    client, tmp_path = isolated_api_client
    outside_file = tmp_path / "secret.txt"
    outside_file.write_text("secret", encoding="utf-8")

    # /api/downloads traversal
    r1 = client.get("/api/downloads/..%2Fsecret.txt")
    assert r1.status_code in (403, 404)

    # /api/open-folder outside download_dir
    r2 = client.post("/api/open-folder", json={"path": str(tmp_path)})
    assert r2.status_code == 403

    r3 = client.post("/api/open-folder", json={"path": "../../secret.txt"})
    assert r3.status_code == 403

    # /api/read traversal
    r4 = client.get("/api/read/..%2F..%2F/secret")
    assert r4.status_code in (403, 404)


@pytest.mark.asyncio
async def test_api_events_sse_stream(isolated_api_client):
    _client, _ = isolated_api_client
    checks = {"n": 0}

    async def fake_is_disconnected(_self):
        checks["n"] += 1
        return checks["n"] > 1

    transport = httpx.ASGITransport(app=app)
    with patch("starlette.requests.Request.is_disconnected", fake_is_disconnected):
        async with httpx.AsyncClient(transport=transport, base_url="http://testserver") as async_client:
            async with async_client.stream("GET", "/api/events") as resp:
                assert resp.status_code == 200
                assert "text/event-stream" in resp.headers["content-type"]
                body = (await resp.aread()).decode("utf-8")
                assert "event: connected" in body
                assert '"ok": true' in body


def test_api_library_cover_fallback(isolated_api_client):
    import zipfile as zf_mod
    from app.services.library import LibraryService

    client, tmp_path = isolated_api_client
    dl_dir = tmp_path / "downloads"

    # 1. Folder with cover.jpg -> returns local cover URL
    m1 = dl_dir / "series-with-cover"
    (m1 / "chapter-001").mkdir(parents=True, exist_ok=True)
    (m1 / "cover.jpg").write_bytes(_png_bytes())
    (m1 / "chapter-001" / "001.png").write_bytes(_png_bytes())

    # 2. Folder without cover.* but with chapter images -> uses first image of first chapter
    m2 = dl_dir / "series-no-cover"
    (m2 / "chapter-001").mkdir(parents=True, exist_ok=True)
    (m2 / "chapter-001" / "001.png").write_bytes(_png_bytes())

    # 3. Folder with metadata.json only (0 chapters, no cover) -> empty cover_url
    m3 = dl_dir / "series-empty"
    m3.mkdir(parents=True, exist_ok=True)
    (m3 / "metadata.json").write_text(json.dumps({"title": "Empty Series"}), encoding="utf-8")

    # 4. CBZ-only chapter in _exports/ without cover.* -> uses /api/read/.../page/0
    m4 = dl_dir / "series-cbz-only"
    (m4 / "_exports").mkdir(parents=True, exist_ok=True)
    with zf_mod.ZipFile(m4 / "_exports" / "chapter-001.cbz", "w", compression=zf_mod.ZIP_STORED) as zf:
        zf.writestr("001.png", _png_bytes())

    # Verify via LibraryService & API
    res = client.get("/api/library")
    assert res.status_code == 200
    items = {m["id"]: m for m in res.json()}

    assert items["series-with-cover"]["cover_url"] == "/api/downloads/series-with-cover/cover.jpg"
    assert items["series-no-cover"]["cover_url"] == "/api/downloads/series-no-cover/chapter-001/001.png"
    assert items["series-cbz-only"]["cover_url"] == "/api/read/series-cbz-only/chapter-001.cbz/page/0"
    assert LibraryService(dl_dir)._scan_manga_dir(m3, include_empty=True)["cover_url"] == ""


def test_api_resolve_image_count_and_verify_browser_cookies(isolated_api_client):
    from app.services import cookies as cookie_service

    client, _ = isolated_api_client

    paged_meta = MangaMetadata(
        id="436247",
        title="Sample Doujin Gallery",
        description="",
        cover_url=None,
        author=None,
        status=None,
        source="example.test",
        url="https://example.test/g/436247/",
        kind="chapter",
        reading_mode="paged",
        image_count=23,
        chapters=[
            ChapterInfo(
                id="gallery-436247",
                title="Sample Doujin Gallery",
                chapter_number="1",
                url="https://example.test/g/436247/",
            )
        ],
    )

    class FakeGalleryExtractor:
        name = "generic"

        async def fetch_metadata(self, _url):
            return paged_meta

    with patch("app.main.get_extractor", return_value=FakeGalleryExtractor()):
        r_resolve = client.post("/api/resolve", json={"url": "https://example.test/g/436247/"})
        assert r_resolve.status_code == 200
        data = r_resolve.json()
        assert data["kind"] == "chapter"
        assert data["reading_mode"] == "paged"
        assert data["image_count"] == 23

    # SSRF guard must block localhost/private target URLs
    r_ssrf = client.post("/api/cookies/verify-browser", json={"url": "http://127.0.0.1/g/436247/"})
    assert r_ssrf.status_code == 400

    async def fake_verify(url: str, timeout_sec: int = 180):
        saved = cookie_service.save_cookies(
            "example.test",
            json.dumps([
                {"name": "cf_clearance", "value": "tok_123", "domain": ".example.test", "path": "/"},
                {"name": "sessionid", "value": "sess_456", "domain": "example.test", "path": "/"},
            ]),
        )
        return {"ok": True, **saved, "url": url}

    with patch("app.main.open_interactive_verification", new=AsyncMock(side_effect=fake_verify)) as mock_verify:
        r_ok = client.post(
            "/api/cookies/verify-browser",
            json={"url": "https://example.test/g/436247/", "timeout_sec": 120},
        )
        assert r_ok.status_code == 200
        body = r_ok.json()
        assert body["ok"] is True
        assert body["domain"] == "example.test"
        assert body["count"] == 2
        mock_verify.assert_awaited_once()

    # Cookies saved by interactive verification are persisted in the isolated cookies dir
    listed = client.get("/api/cookies").json()
    assert any(c["domain"] == "example.test" and c["count"] == 2 for c in listed)

    with patch("app.main.cancel_interactive_verification", return_value=True) as mock_cancel:
        r_cancel = client.post("/api/cookies/verify-browser/cancel")
        assert r_cancel.status_code == 200
        assert r_cancel.json()["ok"] is True
        mock_cancel.assert_called_once()


def test_api_library_ignores_ghost_empty_series_and_deletes_manga(isolated_api_client):
    client, tmp_path = isolated_api_client
    dl_dir = tmp_path / "downloads"

    # 1. Ghost directory: only metadata.json (0 chapters) -> must NOT appear in /api/library
    ghost_dir = dl_dir / "ghost-series"
    ghost_dir.mkdir(parents=True, exist_ok=True)
    (ghost_dir / "metadata.json").write_text(json.dumps({"title": "Ghost Manga"}), encoding="utf-8")

    # 2. Real manga with 1 chapter
    real_dir = dl_dir / "real-manga"
    (real_dir / "chapter-001").mkdir(parents=True, exist_ok=True)
    (real_dir / "metadata.json").write_text(json.dumps({"title": "Real Manga"}), encoding="utf-8")
    (real_dir / "chapter-001" / "001.png").write_bytes(_png_bytes())

    res = client.get("/api/library")
    assert res.status_code == 200
    items = res.json()
    ids = [m["id"] for m in items]
    assert "ghost-series" not in ids
    assert "real-manga" in ids

    # 3. Delete real-manga via DELETE /api/library/{manga_id}
    r_del = client.delete("/api/library/real-manga")
    assert r_del.status_code == 200
    assert r_del.json()["ok"] is True
    assert not real_dir.exists()
    assert all(m["id"] != "real-manga" for m in client.get("/api/library").json())

    # 4. Path traversal / missing manga blocked cleanly
    assert client.delete("/api/library/nonexistent-manga").status_code == 404
    assert client.delete("/api/library/..%2F..%2Fsecret").status_code in (400, 404)


def test_clean_title_strips_truyen_prefix_and_series_largest_cover():
    from app.extractors.generic import GenericExtractor

    ext = GenericExtractor()
    assert ext._clean_title("Truyện Không Phải Chứ, Quân Tử - Đọc truyện") == "Không Phải Chứ, Quân Tử"
    assert ext._clean_title("Truyện Tranh: Hiệp Sĩ Bóng Đêm | Đọc truyện") == "Hiệp Sĩ Bóng Đêm"
    assert ext._clean_title("Truyện") == "Truyện"

    html = """
    <html>
      <head>
        <meta property="og:title" content="Truyện Test Series" />
        <meta property="og:image" content="https://example.test/small-og.jpg" />
      </head>
      <body>
        <div class="book_avatar"><img src="https://example.test/selector-cover.jpg" /></div>
      </body>
    </html>
    """
    meta = ext._parse_metadata_fields(
        html=html,
        final_url="https://example.test/truyen/test",
        cand_res={"largest_image_url": "https://example.test/largest-rendered.jpg"},
        chapters=[],
        kind="series",
    )
    assert meta.title == "Test Series"
    assert meta.cover_url == "https://example.test/largest-rendered.jpg"

    meta_no_pw = ext._parse_metadata_fields(
        html=html,
        final_url="https://example.test/truyen/test",
        cand_res={},
        chapters=[],
        kind="series",
    )
    assert meta_no_pw.cover_url == "https://example.test/selector-cover.jpg"

    cjk_html = """
    <html><body>
      <a href="/comic/10/439790">読む</a>
      <div class="chapter-list">
        <a href="/comic/10/280">第1.1話 昨年</a>
        <a href="/comic/10/327">第1.2話 昨年</a>
        <a href="/comic/10/328">第1.3話 昨年</a>
      </div>
      <a href="/comic/10/439790">第1話 2 か月前</a>
    </body></html>
    """
    from bs4 import BeautifulSoup
    chapters, in_container = ext._extract_chapters_with_scope(
        BeautifulSoup(cjk_html, "html.parser"),
        "https://example.test/comic/10",
    )
    assert in_container is True
    assert [c.chapter_number for c in chapters] == ["1.1", "1.2", "1.3"]

    cjk_no_container = """
    <html><body>
      <a href="/chapter/439790">読む</a>
      <a href="/chapter/280">第1.1話 昨年</a>
      <a href="/chapter/439790">第1話 2 か月前</a>
    </body></html>
    """
    chs_no_c, _ = ext._extract_chapters_with_scope(
        BeautifulSoup(cjk_no_container, "html.parser"),
        "https://example.test/manga/12",
    )
    assert [c.chapter_number for c in chs_no_c] == ["1", "1.1"]
    assert chs_no_c[0].title == "第1話 2 か月前"


def test_api_library_update_title_and_upload_cover(isolated_api_client):
    client, tmp_path = isolated_api_client
    dl_dir = tmp_path / "downloads"
    manga_dir = dl_dir / "sample-manga"
    (manga_dir / "chapter-001").mkdir(parents=True, exist_ok=True)
    (manga_dir / "metadata.json").write_text(
        json.dumps({"id": "sample-manga", "title": "Truyện Cũ"}),
        encoding="utf-8",
    )
    (manga_dir / "chapter-001" / "001.png").write_bytes(_png_bytes())

    # 1. Update title + data URI cover via PATCH /api/library/{manga_id}
    import base64
    b64_png = base64.b64encode(_png_bytes()).decode("ascii")
    r_patch = client.patch(
        "/api/library/sample-manga",
        json={
            "title": "Tên Mới Đã Sửa",
            "cover_url": f"data:image/png;base64,{b64_png}",
        },
    )
    assert r_patch.status_code == 200
    patched = r_patch.json()
    assert patched["title"] == "Tên Mới Đã Sửa"
    assert patched["cover_url"] == "/api/downloads/sample-manga/cover.png"
    assert (manga_dir / "cover.png").is_file()

    # 2. Upload new jpg cover via POST /api/library/{manga_id}/cover (removes old cover.png)
    r_up = client.post(
        "/api/library/sample-manga/cover",
        files={"file": ("new-cover.jpg", b"\xff\xd8\xff\xe0" + b"0" * 300, "image/jpeg")},
    )
    assert r_up.status_code == 200
    uploaded = r_up.json()
    assert uploaded["cover_url"] == "/api/downloads/sample-manga/cover.jpg"
    assert (manga_dir / "cover.jpg").is_file()
    assert not (manga_dir / "cover.png").exists()
