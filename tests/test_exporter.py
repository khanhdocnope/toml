import tempfile
import xml.etree.ElementTree as ET
import zipfile
from pathlib import Path

import pytest
from PIL import Image

from app.services.exporter import (
    export_chapter,
    export_merged_zip,
    export_to_cbz,
    export_to_pdf,
    export_to_zip,
    make_chapter_slug,
    sanitize_filename,
    slugify_vi,
)


def test_sanitize_and_slugify_helpers():
    assert sanitize_filename('My: Comic / Manga * "Test" <1>? |') == "My_ Comic _ Manga _ _Test_ _1__ _"
    assert sanitize_filename("   A / B \\ C   ") == "A _ B _ C"
    assert sanitize_filename("...") == "untitled"
    assert sanitize_filename("Tower of God: Season 2") == "Tower of God_ Season 2"

    assert slugify_vi("Hiệp Sĩ Bóng Đêm: Tập Đặc Biệt") == "hiep-si-bong-dem-tap-dac-biet"
    assert slugify_vi("CON") == "con-item"
    assert make_chapter_slug("12.5", "Trận Chiến Cuối") == "chapter-012-5-tran-chien-cuoi"
    assert make_chapter_slug("3", "Chapter 3") == "chapter-003"


def test_export_to_zip_and_cbz_stored_and_comicinfo():
    with tempfile.TemporaryDirectory() as tmpdir:
        tmp_path = Path(tmpdir)
        img_paths = []
        for i in range(1, 4):
            p = tmp_path / f"page_{i:02d}.png"
            img = Image.new("RGB", (60, 80), color=(i * 30, i * 40, i * 50))
            img.save(p)
            img_paths.append(p)

        # Test ZIP (ZIP_STORED)
        zip_target = tmp_path / "chapter.zip"
        res_zip = export_to_zip(img_paths, zip_target)
        assert res_zip.exists()
        assert zipfile.is_zipfile(res_zip)
        with zipfile.ZipFile(res_zip, "r") as zf:
            namelist = zf.namelist()
            assert namelist == ["page_01.png", "page_02.png", "page_03.png"]
            for info in zf.infolist():
                assert info.compress_type == zipfile.ZIP_STORED

        # Test CBZ (ZIP_STORED + valid ComicInfo.xml)
        cbz_target = tmp_path / "chapter.cbz"
        res_cbz = export_to_cbz(
            img_paths,
            cbz_target,
            series="Hiệp Sĩ Bóng Đêm",
            title="Khởi đầu",
            number="1",
            web="https://example.test/ch/1",
        )
        assert res_cbz.exists()
        assert zipfile.is_zipfile(res_cbz)
        with zipfile.ZipFile(res_cbz, "r") as zf:
            namelist = zf.namelist()
            assert len(namelist) == 4
            assert "page_01.png" in namelist
            assert "ComicInfo.xml" in namelist
            for info in zf.infolist():
                assert info.compress_type == zipfile.ZIP_STORED

            xml_root = ET.fromstring(zf.read("ComicInfo.xml"))
            assert xml_root.tag == "ComicInfo"
            assert xml_root.findtext("Series") == "Hiệp Sĩ Bóng Đêm"
            assert xml_root.findtext("Title") == "Khởi đầu"
            assert xml_root.findtext("Number") == "1"
            assert xml_root.findtext("PageCount") == "3"
            assert xml_root.findtext("Web") == "https://example.test/ch/1"
            assert xml_root.findtext("Manga") == "Yes"


def test_export_to_pdf_handles_rgb_rgba_and_webp():
    with tempfile.TemporaryDirectory() as tmpdir:
        tmp_path = Path(tmpdir)
        p1 = tmp_path / "001.jpg"
        p2 = tmp_path / "002.png"
        p3 = tmp_path / "003.webp"

        Image.new("RGB", (120, 200), color=(100, 150, 200)).save(p1)
        Image.new("RGBA", (120, 200), color=(10, 20, 30, 128)).save(p2)
        Image.new("RGB", (120, 200), color=(50, 90, 130)).save(p3, format="WEBP")

        pdf_target = tmp_path / "chapter.pdf"
        res_pdf = export_to_pdf([p1, p2, p3], pdf_target)
        assert res_pdf.exists()
        assert res_pdf.stat().st_size > 0
        assert res_pdf.read_bytes().startswith(b"%PDF")

        with pytest.raises(ValueError):
            export_to_pdf([], tmp_path / "empty.pdf")


def test_export_chapter_keep_original_and_merged_zip():
    with tempfile.TemporaryDirectory() as tmpdir:
        tmp_path = Path(tmpdir)
        raw_dir_1 = tmp_path / "out" / "chapter-001"
        raw_dir_2 = tmp_path / "out" / "chapter-002"
        raw_dir_1.mkdir(parents=True)
        raw_dir_2.mkdir(parents=True)
        out_dir = tmp_path / "out"

        for d in (raw_dir_1, raw_dir_2):
            for i in range(1, 4):
                Image.new("RGB", (80, 100), color=(i * 40, 20, 30)).save(d / f"{i:03d}.jpg")

        # keep_original_images=True preserves raw_dir_1
        res1 = export_chapter(
            chapter_folder=raw_dir_1,
            formats=["cbz", "zip", "pdf"],
            output_dir=out_dir,
            manga_title="Test Series",
            chapter_title="Ch. 1",
            chapter_number="1",
            keep_original_images=True,
        )
        assert raw_dir_1.exists()
        assert res1["cbz"].parent == out_dir / "_exports"
        assert res1["cbz"].exists() and zipfile.is_zipfile(res1["cbz"])
        assert res1["zip"].exists() and zipfile.is_zipfile(res1["zip"])
        assert res1["pdf"].exists() and res1["pdf"].read_bytes().startswith(b"%PDF")

        # keep_original_images=False removes raw_dir_2 when 'folder' not in formats
        res2 = export_chapter(
            chapter_folder=raw_dir_2,
            formats=["cbz"],
            output_dir=out_dir,
            manga_title="Test Series",
            chapter_title="Ch. 2",
            chapter_number="2",
            keep_original_images=False,
        )
        assert res2["cbz"].exists()
        assert not raw_dir_2.exists()

        # export_merged_zip packages multiple exports + handles duplicate filenames
        merged_zip = out_dir / "_exports" / "merged.zip"
        export_merged_zip([res1["cbz"], res2["cbz"], res1["cbz"]], merged_zip)
        assert merged_zip.exists()
        with zipfile.ZipFile(merged_zip, "r") as zf:
            names = zf.namelist()
            assert len(names) == 3
            assert "chapter-001.cbz" in names
            assert "chapter-002.cbz" in names
            assert "chapter-001_2.cbz" in names
