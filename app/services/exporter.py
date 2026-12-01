import os
import re
import shutil
import tempfile
import unicodedata
import zipfile
import xml.etree.ElementTree as ET
from pathlib import Path
from typing import Any, Dict, List, Optional

from PIL import Image

IMAGE_EXTENSIONS = {".jpg", ".jpeg", ".png", ".webp", ".avif", ".gif", ".bmp"}

_WINDOWS_RESERVED_NAMES = {
    "con", "prn", "aux", "nul",
    *(f"com{i}" for i in range(1, 10)),
    *(f"lpt{i}" for i in range(1, 10)),
}


def sanitize_filename(name: str) -> str:
    """Sanitize string to be safe for directory/file names across Windows and POSIX."""
    sanitized = re.sub(r'[\\/*?:"<>|]', "_", name)
    sanitized = re.sub(r"\s+", " ", sanitized).strip(". ")
    return sanitized or "untitled"


def slugify_vi(text: str, max_len: int = 80) -> str:
    """Convert Vietnamese and arbitrary text into a Windows-safe ASCII slug."""
    if not text:
        return "untitled"

    normalized = text.replace("đ", "d").replace("Đ", "D")
    normalized = unicodedata.normalize("NFKD", normalized)
    ascii_text = "".join(
        ch for ch in normalized if unicodedata.category(ch) != "Mn"
    )
    ascii_text = ascii_text.encode("ascii", "ignore").decode("ascii").lower()
    slug = re.sub(r"[^a-z0-9]+", "-", ascii_text).strip("-")

    if max_len > 0 and len(slug) > max_len:
        slug = slug[:max_len].rstrip("-")

    if not slug:
        return "untitled"

    if slug in _WINDOWS_RESERVED_NAMES:
        slug = f"{slug}-item"
        if max_len > 0 and len(slug) > max_len:
            slug = slug[:max_len].rstrip("-")

    return slug or "untitled"


def make_chapter_slug(
    chapter_number: Optional[str] = None,
    title: Optional[str] = None,
    max_len: int = 80,
) -> str:
    """Build a canonical chapter slug like 'chapter-003' or 'chapter-003-title'."""
    num_str = str(chapter_number).strip() if chapter_number is not None else ""
    prefix = ""

    if num_str:
        match = re.match(r"^(\d+)(?:[.\-_](\d+))?$", num_str)
        if match:
            main_num = int(match.group(1))
            frac = match.group(2)
            prefix = f"chapter-{main_num:03d}"
            if frac:
                prefix = f"{prefix}-{frac}"
        else:
            prefix = slugify_vi(num_str, max_len=max_len)

    title_slug = ""
    if title:
        candidate = slugify_vi(title, max_len=max_len)
        if candidate != "untitled":
            # Avoid duplicating bare "chapter-3" / "ch-3" / "chuong-3" when prefix already encodes it
            if prefix:
                redundant_patterns = {
                    prefix,
                    re.sub(r"^chapter-0*", "chapter-", prefix),
                    re.sub(r"^chapter-0*", "ch-", prefix),
                    re.sub(r"^chapter-0*", "chuong-", prefix),
                    re.sub(r"^chapter-0*", "episode-", prefix),
                    re.sub(r"^chapter-0*", "ep-", prefix),
                }
                if candidate not in redundant_patterns:
                    title_slug = candidate
            else:
                title_slug = candidate

    if prefix and title_slug:
        combined = f"{prefix}-{title_slug}"
    elif prefix:
        combined = prefix
    elif title_slug:
        combined = title_slug
    else:
        combined = "chapter"

    if max_len > 0 and len(combined) > max_len:
        combined = combined[:max_len].rstrip("-")
    return combined or "chapter"


def _build_comic_info_xml(
    page_count: int,
    series: str = "",
    title: str = "",
    number: str = "",
    web: str = "",
    manga: str = "Yes",
) -> bytes:
    """Generate ComicInfo.xml bytes with standard ComicRack metadata fields."""
    root = ET.Element(
        "ComicInfo",
        {
            "xmlns:xsi": "http://www.w3.org/2001/XMLSchema-instance",
            "xmlns:xsd": "http://www.w3.org/2001/XMLSchema",
        },
    )

    fields = [
        ("Series", series),
        ("Title", title),
        ("Number", str(number) if number is not None else ""),
        ("PageCount", str(page_count)),
        ("Web", web),
        ("Manga", manga or "Yes"),
    ]
    for tag, value in fields:
        elem = ET.SubElement(root, tag)
        elem.text = str(value or "")

    try:
        ET.indent(root, space="  ")
    except AttributeError:
        pass
    return ET.tostring(root, encoding="utf-8", xml_declaration=True)


def _write_zip_atomic(output_path: Path, writer_fn) -> Path:
    """Write a ZIP/CBZ archive via a temporary .part file and atomic replace."""
    output_path.parent.mkdir(parents=True, exist_ok=True)
    fd, tmp_name = tempfile.mkstemp(
        prefix=f".{output_path.stem}.",
        suffix=".part",
        dir=str(output_path.parent),
    )
    os.close(fd)
    tmp_path = Path(tmp_name)
    try:
        with zipfile.ZipFile(tmp_path, "w", compression=zipfile.ZIP_STORED) as zf:
            writer_fn(zf)
        os.replace(tmp_path, output_path)
    except Exception:
        tmp_path.unlink(missing_ok=True)
        raise
    return output_path


def export_to_zip(image_files: List[Path], output_path: Path) -> Path:
    """Export images to an uncompressed (ZIP_STORED) ZIP archive."""
    valid_images = sorted(f for f in image_files if f.is_file())

    def _write(zf: zipfile.ZipFile) -> None:
        for img in valid_images:
            zf.write(img, arcname=img.name)

    return _write_zip_atomic(output_path, _write)


def export_to_cbz(
    image_files: List[Path],
    output_path: Path,
    comic_info: Optional[Dict[str, Any]] = None,
    series: str = "",
    title: str = "",
    number: str = "",
    web: str = "",
    manga: str = "Yes",
) -> Path:
    """Export images to a ZIP_STORED CBZ archive with embedded ComicInfo.xml."""
    valid_images = sorted(f for f in image_files if f.is_file())
    info = comic_info or {}
    xml_bytes = _build_comic_info_xml(
        page_count=len(valid_images),
        series=str(info.get("series", info.get("Series", series)) or ""),
        title=str(info.get("title", info.get("Title", title)) or ""),
        number=str(info.get("number", info.get("Number", number)) or ""),
        web=str(info.get("web", info.get("Web", web)) or ""),
        manga=str(info.get("manga", info.get("Manga", manga)) or "Yes"),
    )

    def _write(zf: zipfile.ZipFile) -> None:
        for img in valid_images:
            zf.write(img, arcname=img.name)
        zf.writestr("ComicInfo.xml", xml_bytes)

    return _write_zip_atomic(output_path, _write)


def _prepare_image_for_img2pdf(img_path: Path, temp_dir: Path, idx: int) -> Path:
    """Return a path compatible with img2pdf, converting WEBP/AVIF/RGBA only when needed."""
    ext = img_path.suffix.lower()
    needs_format_convert = ext in {".webp", ".avif", ".bmp", ".gif"}

    with Image.open(img_path) as img:
        has_alpha = img.mode in {"RGBA", "LA", "PA"} or (
            img.mode == "P" and "transparency" in img.info
        )
        needs_mode_convert = img.mode not in {"RGB", "L", "1", "CMYK"}

        if not needs_format_convert and not has_alpha and not needs_mode_convert:
            return img_path

        out_path = temp_dir / f"{idx:05d}.jpg"
        if has_alpha:
            rgba = img.convert("RGBA")
            bg = Image.new("RGB", rgba.size, (255, 255, 255))
            bg.paste(rgba, mask=rgba.split()[3])
            bg.save(out_path, format="JPEG", quality=95)
        else:
            img.convert("RGB").save(out_path, format="JPEG", quality=95)
        return out_path


def export_to_pdf(image_files: List[Path], output_path: Path) -> Path:
    """Export images to PDF using img2pdf first, falling back to reportlab or Pillow."""
    output_path.parent.mkdir(parents=True, exist_ok=True)
    sorted_images = sorted(f for f in image_files if f.is_file())
    if not sorted_images:
        raise ValueError("No images provided for PDF export")

    fd, tmp_name = tempfile.mkstemp(
        prefix=f".{output_path.stem}.",
        suffix=".part",
        dir=str(output_path.parent),
    )
    os.close(fd)
    tmp_path = Path(tmp_name)

    try:
        try:
            import img2pdf

            with tempfile.TemporaryDirectory() as conv_dir:
                conv_path = Path(conv_dir)
                prepared = [
                    str(_prepare_image_for_img2pdf(p, conv_path, idx))
                    for idx, p in enumerate(sorted_images, start=1)
                ]
                pdf_bytes = img2pdf.convert(prepared)
            tmp_path.write_bytes(pdf_bytes)
            os.replace(tmp_path, output_path)
            return output_path
        except Exception:
            pass

        try:
            from reportlab.pdfgen import canvas

            c = None
            for img_path in sorted_images:
                with Image.open(img_path) as img:
                    width, height = img.size
                    if c is None:
                        c = canvas.Canvas(str(tmp_path), pagesize=(width, height))
                    else:
                        c.setPageSize((width, height))
                    c.drawImage(str(img_path), 0, 0, width=width, height=height)
                    c.showPage()
            if c:
                c.save()
            os.replace(tmp_path, output_path)
            return output_path
        except Exception:
            pil_images = []
            try:
                for p in sorted_images:
                    with Image.open(p) as img:
                        pil_images.append(img.convert("RGB"))
                if pil_images:
                    first = pil_images[0]
                    rest = pil_images[1:]
                    first.save(
                        str(tmp_path),
                        "PDF",
                        save_all=True,
                        append_images=rest,
                    )
                    os.replace(tmp_path, output_path)
            finally:
                for im in pil_images:
                    try:
                        im.close()
                    except Exception:
                        pass
            return output_path
    except Exception:
        tmp_path.unlink(missing_ok=True)
        raise
    finally:
        if tmp_path.exists():
            tmp_path.unlink(missing_ok=True)


def export_chapter(
    chapter_folder: Path,
    formats: List[str],
    output_dir: Path,
    manga_title: str,
    chapter_title: str,
    chapter_number: str = "",
    chapter_url: str = "",
    chapter_slug: Optional[str] = None,
    keep_original_images: bool = True,
) -> Dict[str, Path]:
    """
    Exports a downloaded chapter folder to the requested formats:
    'folder', 'cbz', 'zip', 'pdf'.
    Archive outputs are saved to `output_dir / '_exports' / '<chapter_slug>.<ext>'`.
    """
    results: Dict[str, Path] = {}
    normalized_formats = [f.lower().strip() for f in formats if f and f.strip()]
    if not normalized_formats:
        normalized_formats = ["folder"]

    images = sorted(
        f for f in chapter_folder.iterdir()
        if f.is_file() and f.suffix.lower() in IMAGE_EXTENSIONS
    )

    slug = chapter_slug or make_chapter_slug(chapter_number, chapter_title)
    exports_dir = output_dir / "_exports"

    if "folder" in normalized_formats:
        results["folder"] = chapter_folder

    if "cbz" in normalized_formats:
        cbz_file = exports_dir / f"{slug}.cbz"
        export_to_cbz(
            images,
            cbz_file,
            series=manga_title,
            title=chapter_title,
            number=chapter_number,
            web=chapter_url,
            manga="Yes",
        )
        results["cbz"] = cbz_file

    if "zip" in normalized_formats:
        zip_file = exports_dir / f"{slug}.zip"
        export_to_zip(images, zip_file)
        results["zip"] = zip_file

    if "pdf" in normalized_formats:
        pdf_file = exports_dir / f"{slug}.pdf"
        export_to_pdf(images, pdf_file)
        results["pdf"] = pdf_file

    if (
        not keep_original_images
        and "folder" not in normalized_formats
        and chapter_folder.exists()
    ):
        shutil.rmtree(chapter_folder, ignore_errors=True)

    return results


def export_merged_zip(export_files: List[Path], output_zip_path: Path) -> Path:
    """Package multiple exported chapter files (CBZ/PDF/ZIP) into one ZIP archive."""
    valid_files = [Path(f) for f in export_files if Path(f).is_file()]
    if not valid_files:
        raise ValueError("No export files provided for merged ZIP")

    def _write(zf: zipfile.ZipFile) -> None:
        used_names: Dict[str, int] = {}
        for f in valid_files:
            arcname = f.name
            if arcname in used_names:
                used_names[arcname] += 1
                arcname = f"{f.stem}_{used_names[arcname]}{f.suffix}"
            else:
                used_names[arcname] = 1
            zf.write(f, arcname=arcname)

    return _write_zip_atomic(output_zip_path, _write)
