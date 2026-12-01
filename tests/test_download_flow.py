import asyncio
import tempfile
from pathlib import Path
from unittest.mock import AsyncMock, patch
import pytest
from fastapi.testclient import TestClient
from PIL import Image

from app.main import app
from app.extractors.base import MangaMetadata, ChapterInfo, ChapterPages
from app.services.downloader import DownloaderService

client = TestClient(app)

@pytest.mark.asyncio
async def test_download_task_execution():
    with tempfile.TemporaryDirectory() as tmpdir:
        tmp_path = Path(tmpdir)

        # Mock metadata
        mock_meta = MangaMetadata(
            id="mock-1",
            title="Mock Manga",
            description="A test manga",
            cover_url="",
            author="Tester",
            status="Ongoing",
            source="test",
            chapters=[
                ChapterInfo(id="ch-1", title="Episode 1", chapter_number="1", url="https://mock/ch/1"),
            ],
            url="https://mock/series/1"
        )

        mock_pages = ChapterPages(
            chapter_id="ch-1",
            chapter_title="Episode 1",
            pages=["https://mock/img1.jpg", "https://mock/img2.jpg"],
            headers={}
        )

        dummy_img = Image.new("RGB", (50, 50), color=(255, 0, 0))
        img_bytes_io = Path(tmpdir) / "sample.jpg"
        dummy_img.save(img_bytes_io)
        img_bytes = img_bytes_io.read_bytes()

        downloader = DownloaderService()

        with patch("app.services.downloader.DOWNLOAD_DIR", tmp_path), \
             patch("app.services.downloader.get_extractor") as mock_get_ext, \
             patch.object(downloader, "_download_file_with_retry", new_callable=AsyncMock) as mock_dl:

            mock_extractor_instance = AsyncMock()
            mock_extractor_instance.fetch_metadata.return_value = mock_meta
            mock_extractor_instance.fetch_chapter_pages.return_value = mock_pages
            mock_get_ext.return_value = mock_extractor_instance

            # Mock download helper creating actual files
            async def fake_dl(client, url, dest_path, headers, max_retries=3):
                dest_path.parent.mkdir(parents=True, exist_ok=True)
                dest_path.write_bytes(img_bytes)
                return True

            mock_dl.side_effect = fake_dl

            task = downloader.create_task(
                url="https://www.webtoons.com/en/fantasy/tower-of-god/list?title_no=95",
                chapter_ids=["1"],
                formats=["folder", "cbz", "pdf"]
            )

            # Wait for task to finish
            for _ in range(50):
                if task.progress.status in ("completed", "failed"):
                    break
                await asyncio.sleep(0.1)

            assert task.progress.status == "completed"
            assert task.progress.percent == 100.0
            assert task.progress.completed_chapters == 1
            assert len(task.progress.created_files) >= 1
