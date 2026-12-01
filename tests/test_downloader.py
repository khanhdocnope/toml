import io
from unittest.mock import AsyncMock, patch

import httpx
import pytest
from PIL import Image

import app.config as config
import app.db as db
from app.errors import AppError
from app.extractors.base import ChapterPages
from app.services.downloader import DownloaderService


def _png_bytes(width: int = 400, height: int = 600, color=(20, 120, 220)) -> bytes:
    buf = io.BytesIO()
    Image.new("RGB", (width, height), color=color).save(buf, format="PNG")
    return buf.getvalue()


@pytest.fixture
def isolated_env(tmp_path, monkeypatch):
    monkeypatch.setattr(config, "DATA_DIR", tmp_path / "data")
    monkeypatch.setattr(config, "DOWNLOAD_DIR", tmp_path / "downloads")
    monkeypatch.setattr(config, "COOKIES_DIR", tmp_path / "data" / "cookies")
    monkeypatch.setattr(config, "THUMBS_DIR", tmp_path / "data" / "thumbs")
    monkeypatch.setattr(config, "LOGS_DIR", tmp_path / "data" / "logs")
    monkeypatch.setattr(config, "DB_PATH", tmp_path / "data" / "test.db")
    return tmp_path


@pytest.mark.asyncio
async def test_downloader_mock_transport_429_5xx_403_and_404(isolated_env):
    await db.init_db(isolated_env / "data" / "test.db")
    try:
        await db.save_settings({
            "download_dir": str(isolated_env / "downloads"),
            "request_delay_min_ms": 0,
            "request_delay_max_ms": 0,
            "max_retries": 3,
            "default_formats": ["cbz"],
            "keep_original_images": True,
        })

        img1 = _png_bytes(400, 600, (10, 20, 30))
        img2 = _png_bytes(400, 600, (40, 50, 60))
        img3 = _png_bytes(400, 600, (70, 80, 90))
        counts = {"1": 0, "2": 0, "3": 0, "4": 0}

        def handler(request: httpx.Request) -> httpx.Response:
            path = request.url.path
            if path.endswith("/1.png"):
                counts["1"] += 1
                if counts["1"] == 1:
                    return httpx.Response(429, headers={"Retry-After": "0"})
                return httpx.Response(200, content=img1, headers={"Content-Type": "image/png"})
            if path.endswith("/2.png"):
                counts["2"] += 1
                if counts["2"] == 1:
                    return httpx.Response(503)
                return httpx.Response(200, content=img2, headers={"Content-Type": "image/png"})
            if path.endswith("/3.png"):
                counts["3"] += 1
                # First request returns 403 -> retry with origin Referer returns 200
                if counts["3"] == 1:
                    return httpx.Response(403)
                return httpx.Response(200, content=img3, headers={"Content-Type": "image/png"})
            if path.endswith("/4.png"):
                counts["4"] += 1
                return httpx.Response(404)
            return httpx.Response(404)

        transport = httpx.MockTransport(handler)
        svc = DownloaderService(
            http_client_factory=lambda **kw: httpx.AsyncClient(transport=transport, **kw),
            base_backoff_sec=0.0,
        )

        mock_ext = AsyncMock()
        mock_ext.fetch_chapter_pages.return_value = ChapterPages(
            chapter_id="ch-1",
            chapter_title="Chapter 1",
            pages=[
                "https://cdn.example.test/ch1/1.png",
                "https://cdn.example.test/ch1/2.png",
                "https://cdn.example.test/ch1/3.png",
                "https://cdn.example.test/ch1/4.png",
            ],
            reading_mode="vertical",
            mode="http",
        )

        created = await svc.create_batch_jobs(
            series_info={"url": "https://example.test/s/1", "title": "Mock Series"},
            chapters=[{"url": "https://example.test/s/1/ch-1", "title": "Chapter 1", "chapter_number": 1}],
            export_formats=["cbz"],
        )
        job_id = created["job_ids"][0]

        with patch("app.services.downloader.get_extractor", return_value=mock_ext):
            await svc.run_job(job_id)

        job = await db.get_job(job_id)
        assert job is not None
        assert job["status"] == "partial"
        assert job["done_images"] == 3
        assert job["failed_images"] == 1
        # 404 breaks immediately after 1 attempt; 429/503/403 retried once and succeeded
        assert counts["1"] == 2
        assert counts["2"] == 2
        assert counts["3"] == 2
        assert counts["4"] == 1

        failed = await db.get_failed_images(job_id)
        assert len(failed) == 1
        assert failed[0]["error_code"] == "HTTP_404"
    finally:
        await db.close_db()


@pytest.mark.asyncio
async def test_downloader_403_falls_back_to_playwright_and_exhausted_5xx(isolated_env):
    await db.init_db(isolated_env / "data" / "test.db")
    try:
        await db.save_settings({
            "download_dir": str(isolated_env / "downloads"),
            "request_delay_min_ms": 0,
            "request_delay_max_ms": 0,
            "max_retries": 1,
            "default_formats": ["cbz"],
        })

        pw_img = _png_bytes(400, 600, (90, 10, 200))

        def handler(request: httpx.Request) -> httpx.Response:
            if request.url.path.endswith("/cf.png"):
                return httpx.Response(403)
            return httpx.Response(502)

        transport = httpx.MockTransport(handler)
        svc = DownloaderService(
            http_client_factory=lambda **kw: httpx.AsyncClient(transport=transport, **kw),
            base_backoff_sec=0.0,
        )

        mock_ext = AsyncMock()
        mock_ext.fetch_chapter_pages.return_value = ChapterPages(
            chapter_id="ch-2",
            chapter_title="Chapter 2",
            pages=[
                "https://cdn.example.test/ch2/cf.png",
                "https://cdn.example.test/ch2/down.png",
            ],
            reading_mode="paged",
            mode="http",
        )

        created = await svc.create_batch_jobs(
            series_info={"url": "https://example.test/s/2", "title": "Fallback Series"},
            chapters=[{"url": "https://example.test/s/2/ch-2", "title": "Chapter 2", "chapter_number": 2}],
            export_formats=["cbz"],
        )
        job_id = created["job_ids"][0]

        with patch("app.services.downloader.get_extractor", return_value=mock_ext), \
             patch("app.services.downloader.download_via_playwright", new_callable=AsyncMock, return_value=pw_img) as mock_pw:
            await svc.run_job(job_id)
            mock_pw.assert_awaited_once()

        job = await db.get_job(job_id)
        assert job["status"] == "partial"
        assert job["done_images"] == 1
        assert job["failed_images"] == 1
        failed = await db.get_failed_images(job_id)
        assert failed[0]["error_code"] == "HTTP_5XX"
    finally:
        await db.close_db()


@pytest.mark.asyncio
async def test_downloader_sha256_dedupe_toggle_in_paged_mode(isolated_env):
    await db.init_db(isolated_env / "data" / "test.db")
    try:
        identical_img = _png_bytes(400, 600, (111, 111, 111))

        def handler(_request: httpx.Request) -> httpx.Response:
            return httpx.Response(200, content=identical_img, headers={"Content-Type": "image/png"})

        transport = httpx.MockTransport(handler)
        svc = DownloaderService(
            http_client_factory=lambda **kw: httpx.AsyncClient(transport=transport, **kw),
            base_backoff_sec=0.0,
        )

        mock_ext = AsyncMock()
        mock_ext.fetch_chapter_pages.return_value = ChapterPages(
            chapter_id="ch-dedupe",
            chapter_title="Chapter Dedupe",
            pages=[
                "https://cdn.example.test/p1.png",
                "https://cdn.example.test/p2.png",
            ],
            reading_mode="paged",
            mode="http",
        )

        # 1. dedupe_manga=True -> second identical image is skipped
        await db.save_settings({
            "download_dir": str(isolated_env / "downloads"),
            "request_delay_min_ms": 0,
            "request_delay_max_ms": 0,
            "dedupe_manga": True,
            "max_parallel_images": 1,
        })
        c1 = await svc.create_batch_jobs(
            series_info={"url": "https://example.test/s/d", "title": "Dedupe Manga"},
            chapters=[{"url": "https://example.test/s/d/1", "title": "Ch 1", "chapter_number": 1}],
            export_formats=["cbz"],
        )
        with patch("app.services.downloader.get_extractor", return_value=mock_ext):
            await svc.run_job(c1["job_ids"][0])

        imgs1 = await db.get_job_images(c1["job_ids"][0])
        assert [i["status"] for i in imgs1] == ["done", "skipped"]

        # 2. dedupe_manga=False -> both identical images are kept
        await db.save_settings({"dedupe_manga": False})
        c2 = await svc.create_batch_jobs(
            series_info={"url": "https://example.test/s/d", "title": "Dedupe Manga"},
            chapters=[{"url": "https://example.test/s/d/2", "title": "Ch 2", "chapter_number": 2}],
            export_formats=["cbz"],
        )
        with patch("app.services.downloader.get_extractor", return_value=mock_ext):
            await svc.run_job(c2["job_ids"][0])

        imgs2 = await db.get_job_images(c2["job_ids"][0])
        assert [i["status"] for i in imgs2] == ["done", "done"]
    finally:
        await db.close_db()


@pytest.mark.asyncio
async def test_downloader_derived_gallery_404_extension_fallback(isolated_env):
    await db.init_db(isolated_env / "data" / "test.db")
    try:
        await db.save_settings({
            "download_dir": str(isolated_env / "downloads"),
            "request_delay_min_ms": 0,
            "request_delay_max_ms": 0,
            "max_retries": 0,
            "default_formats": ["cbz"],
        })

        p1 = _png_bytes(400, 600, (10, 20, 30))
        p2 = _png_bytes(400, 600, (90, 180, 30))

        def handler(request: httpx.Request) -> httpx.Response:
            path = request.url.path
            if path.endswith("/1.jpg"):
                return httpx.Response(200, content=p1, headers={"Content-Type": "image/png"})
            if path.endswith("/2.jpg"):
                return httpx.Response(404)
            if path.endswith("/2.png"):
                return httpx.Response(200, content=p2, headers={"Content-Type": "image/png"})
            return httpx.Response(404)

        transport = httpx.MockTransport(handler)
        svc = DownloaderService(
            http_client_factory=lambda **kw: httpx.AsyncClient(transport=transport, **kw),
            base_backoff_sec=0.0,
        )

        mock_ext = AsyncMock()
        mock_ext.fetch_chapter_pages.return_value = ChapterPages(
            chapter_id="gal-1",
            chapter_title="Gallery 1",
            pages=[
                "https://i1.example.test/galleries/2429375/1.jpg",
                "https://i1.example.test/galleries/2429375/2.jpg",
            ],
            reading_mode="paged",
            mode="http",
            derived_gallery=True,
        )

        created = await svc.create_batch_jobs(
            series_info={"url": "https://example.test/g/436247/", "title": "Derived Gallery"},
            chapters=[{"url": "https://example.test/g/436247/", "title": "Ch 1", "chapter_number": 1}],
            export_formats=["cbz"],
        )
        job_id = created["job_ids"][0]
        with patch("app.services.downloader.get_extractor", return_value=mock_ext):
            await svc.run_job(job_id)

        job = await db.get_job(job_id)
        assert job["status"] == "completed"
        assert job["done_images"] == 2
        assert job["failed_images"] == 0
    finally:
        await db.close_db()
