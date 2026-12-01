import os
import shutil
import tempfile
from pathlib import Path
from PIL import Image
import pytest
from fastapi.testclient import TestClient

from app.main import app
from app.extractors import get_extractor, WebtoonsExtractor, MangaDexExtractor, GenericExtractor
from app.services.exporter import export_to_cbz, export_to_zip, export_to_pdf, export_chapter
from app.services.library import LibraryService

client = TestClient(app)

def test_extractors_detection():
    # Webtoons URLs
    assert isinstance(get_extractor("https://www.webtoons.com/en/fantasy/tower-of-god/list?title_no=95"), WebtoonsExtractor)
    assert isinstance(get_extractor("https://webtoons.com/en/action/omniscient-reader/viewer?title_no=2154&episode_no=1"), WebtoonsExtractor)

    # MangaDex URLs
    assert isinstance(get_extractor("https://mangadex.org/title/a9667631-b79e-4ada-8706-46e2e2f18265"), MangaDexExtractor)
    assert isinstance(get_extractor("https://mangadex.org/chapter/5fa21d45-6677-4a0b-8772-23c34fbc9599"), MangaDexExtractor)

    # Generic fallback
    assert isinstance(get_extractor("https://unknown-comics-website.com/comic/123"), GenericExtractor)

    # Unsupported / Invalid URL
    with pytest.raises(ValueError):
        get_extractor("ftp://unknown-comics-website.com/comic/123")
    with pytest.raises(ValueError):
        get_extractor("invalid-url-string")

def test_exporter_formats():
    with tempfile.TemporaryDirectory() as tmpdir:
        tmp_path = Path(tmpdir)
        img_folder = tmp_path / "chapter_raw"
        img_folder.mkdir()

        # Create dummy images
        for i in range(1, 4):
            img = Image.new("RGB", (100, 150), color=(i * 40, i * 50, i * 60))
            img.save(img_folder / f"{i:03d}.jpg")

        # Test export_to_zip
        zip_path = tmp_path / "test.zip"
        export_to_zip([img_folder / f"{i:03d}.jpg" for i in range(1, 4)], zip_path)
        assert zip_path.exists() and zip_path.stat().st_size > 0

        # Test export_to_cbz
        cbz_path = tmp_path / "test.cbz"
        export_to_cbz([img_folder / f"{i:03d}.jpg" for i in range(1, 4)], cbz_path)
        assert cbz_path.exists() and cbz_path.stat().st_size > 0

        # Test export_to_pdf
        pdf_path = tmp_path / "test.pdf"
        export_to_pdf([img_folder / f"{i:03d}.jpg" for i in range(1, 4)], pdf_path)
        assert pdf_path.exists() and pdf_path.stat().st_size > 0

        # Test export_chapter all formats
        out_dir = tmp_path / "output"
        res = export_chapter(
            chapter_folder=img_folder,
            formats=["folder", "cbz", "zip", "pdf"],
            output_dir=out_dir,
            manga_title="Test Manga",
            chapter_title="Ch 1",
            chapter_number="1",
        )
        assert "folder" in res
        assert "cbz" in res
        assert "zip" in res
        assert "pdf" in res
        assert (out_dir / "_exports" / "chapter-001.cbz").exists()
        assert (out_dir / "_exports" / "chapter-001.zip").exists()
        assert (out_dir / "_exports" / "chapter-001.pdf").exists()

def test_library_service():
    with tempfile.TemporaryDirectory() as tmpdir:
        lib_path = Path(tmpdir)
        manga_folder = lib_path / "Solo Leveling"
        manga_folder.mkdir()

        # Write metadata.json
        meta_json = manga_folder / "metadata.json"
        meta_json.write_text('{"title": "Solo Leveling", "author": "Chugong", "status": "Completed"}', encoding="utf-8")

        # Create dummy cover
        cover = Image.new("RGB", (200, 300), color=(10, 20, 30))
        cover.save(manga_folder / "cover.jpg")

        # Create Chapter 1 folder
        ch1 = manga_folder / "Chapter 1"
        ch1.mkdir()
        p1 = Image.new("RGB", (100, 100), color=(1, 2, 3))
        p1.save(ch1 / "0001.jpg")

        # Create Chapter 2 CBZ
        export_to_cbz([ch1 / "0001.jpg"], manga_folder / "Solo Leveling - Chapter 2.cbz")

        svc = LibraryService(download_dir=lib_path)
        mangas = svc.scan_library()

        assert len(mangas) == 1
        m = mangas[0]
        assert m["title"] == "Solo Leveling"
        assert m["author"] == "Chugong"
        assert len(m["chapters"]) >= 1

        # Test get_chapter_pages
        ch_pages = svc.get_chapter_pages("Solo Leveling", "Chapter 1")
        assert ch_pages["page_count"] == 1
        assert len(ch_pages["pages"]) == 1
        assert ch_pages["manga_title"] == "Solo Leveling"
        assert ch_pages["chapter_title"] == "Chapter 1"
        assert isinstance(ch_pages["chapters"], list)
        assert len(ch_pages["chapters"]) >= 2
        assert all("id" in c and "title" in c and "number" in c for c in ch_pages["chapters"])

def test_api_endpoints():
    # Test Root
    resp = client.get("/")
    assert resp.status_code == 200

    # Test library
    resp = client.get("/api/library")
    assert resp.status_code == 200
    assert isinstance(resp.json(), list)

    # Test bad URL in info (no external network call)
    resp = client.post("/api/info", json={"url": "ftp://invalid.com/comic/1"})
    assert resp.status_code == 400

    # Test download request validation
    resp = client.post("/api/download", json={
        "url": "https://www.webtoons.com/en/fantasy/tower-of-god/list?title_no=95",
        "formats": ["invalid_format"]
    })
    assert resp.status_code == 400

    # Test tasks endpoints
    resp = client.get("/api/tasks")
    assert resp.status_code == 200
    assert isinstance(resp.json(), list)

    resp = client.delete("/api/tasks")
    assert resp.status_code == 200
    assert "cleared" in resp.json()

    resp = client.post("/api/tasks/fake-id/cancel")
    assert resp.status_code == 404

    resp = client.delete("/api/tasks/fake-id")
    assert resp.status_code == 404
