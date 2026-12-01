import base64
import json
import re
import shutil
import zipfile
import xml.etree.ElementTree as ET
from pathlib import Path
from typing import Any, Dict, List, Optional, Tuple
from urllib.parse import quote, urlparse

import httpx

from app.config import DEFAULT_USER_AGENT, DOWNLOAD_DIR
from app.extractors.base import get_domain_httpx_cookies, get_domain_user_agent

IMAGE_EXTENSIONS = {".jpg", ".jpeg", ".png", ".webp", ".avif", ".gif", ".bmp"}
ARCHIVE_EXTENSIONS = {".cbz", ".zip", ".pdf"}
READABLE_FORMATS = {"folder", "cbz", "zip"}
EXPORTS_DIR_NAME = "_exports"

_CHAPTER_NUM_RE = re.compile(
    r"(?:chapter|ch|chuong|chương|ep|episode)[\s\-_.:]*(\d+(?:[.\-]\d+)?)",
    re.IGNORECASE,
)


COVER_EXTENSIONS = (".jpg", ".jpeg", ".png", ".webp", ".avif", ".gif")


def infer_cover_extension(url_or_name: str = "", content_type: str = "") -> str:
    """Infer a safe cover file extension from content-type or filename/URL."""
    ct = (content_type or "").lower()
    if "png" in ct:
        return ".png"
    if "webp" in ct:
        return ".webp"
    if "avif" in ct:
        return ".avif"
    if "gif" in ct:
        return ".gif"
    if "jpeg" in ct or "jpg" in ct:
        return ".jpg"

    path_part = urlparse(url_or_name).path if "://" in url_or_name else url_or_name
    suffix = Path(path_part).suffix.lower()
    if suffix in COVER_EXTENSIONS:
        return suffix
    return ".jpg"


def find_existing_cover(manga_dir: Path) -> Optional[Path]:
    for ext in COVER_EXTENSIONS:
        cand = manga_dir / f"cover{ext}"
        if cand.is_file() and cand.stat().st_size > 0:
            return cand
    return None


def save_cover_bytes(manga_dir: Path, data: bytes, ext: str = ".jpg") -> Path:
    """Save cover image bytes into manga_dir/cover{ext}, removing older cover.* files."""
    if not data:
        raise ValueError("Empty cover image data")
    safe_ext = ext.lower() if ext and ext.lower() in COVER_EXTENSIONS else ".jpg"
    manga_dir.mkdir(parents=True, exist_ok=True)
    for old_ext in COVER_EXTENSIONS:
        old_path = manga_dir / f"cover{old_ext}"
        if old_ext != safe_ext and old_path.is_file():
            try:
                old_path.unlink()
            except OSError:
                pass
    dest = manga_dir / f"cover{safe_ext}"
    dest.write_bytes(data)
    return dest


async def save_cover_from_source(
    manga_dir: Path,
    cover_source: str,
    referer: str = "",
    overwrite: bool = False,
) -> Optional[Path]:
    """Download or decode a cover image (http/https URL or data:image URI) into manga_dir."""
    source = (cover_source or "").strip()
    if not source:
        return None
    if not overwrite:
        existing = find_existing_cover(manga_dir)
        if existing is not None:
            return existing

    if source.startswith("data:image/"):
        m = re.match(r"^data:image/([a-zA-Z0-9.+-]+);base64,(.+)$", source, re.DOTALL)
        if not m:
            return None
        subtype = m.group(1).lower()
        ext = infer_cover_extension(content_type=f"image/{subtype}")
        raw = base64.b64decode(m.group(2))
        return save_cover_bytes(manga_dir, raw, ext)

    if not source.startswith(("http://", "https://")):
        return None

    parsed = urlparse(source)
    domain = parsed.netloc.lower()
    if domain.startswith("www."):
        domain = domain[4:]
    ref_domain = urlparse(referer).netloc.lower() if referer else ""
    if ref_domain.startswith("www."):
        ref_domain = ref_domain[4:]

    ua = get_domain_user_agent(domain) or get_domain_user_agent(ref_domain) or DEFAULT_USER_AGENT
    cookies = get_domain_httpx_cookies(domain) or get_domain_httpx_cookies(ref_domain)
    headers = {
        "User-Agent": ua,
        "Accept": "image/avif,image/webp,image/apng,image/*,*/*;q=0.8",
    }
    if referer:
        headers["Referer"] = referer
    elif parsed.scheme and parsed.netloc:
        headers["Referer"] = f"{parsed.scheme}://{parsed.netloc}/"

    client_kwargs: Dict[str, Any] = {
        "timeout": 15.0,
        "follow_redirects": True,
        "max_redirects": 5,
    }
    if cookies:
        client_kwargs["cookies"] = cookies

    try:
        async with httpx.AsyncClient(**client_kwargs) as client:
            resp = await client.get(source, headers=headers)
            if resp.status_code >= 400 or len(resp.content) < 200:
                return None
            ct = resp.headers.get("content-type", "")
            if ct and not ct.lower().startswith("image/") and "octet-stream" not in ct.lower():
                return None
            ext = infer_cover_extension(source, ct)
            return save_cover_bytes(manga_dir, resp.content, ext)
    except Exception:
        return None


def _safe_resolve_under(base_dir: Path, *parts: str) -> Path:
    base_resolved = base_dir.resolve()
    target = base_dir.joinpath(*parts).resolve()
    try:
        target.relative_to(base_resolved)
    except ValueError as exc:
        raise FileNotFoundError("Access denied: path outside library directory") from exc
    return target


def _dir_size_bytes(path: Path) -> int:
    total = 0
    try:
        for p in path.rglob("*"):
            if p.is_file():
                total += p.stat().st_size
    except Exception:
        pass
    return total


def _extract_chapter_number(chap_id: str, title: str) -> str:
    for text in (chap_id, title):
        if not text:
            continue
        m = _CHAPTER_NUM_RE.search(text)
        if m:
            raw = m.group(1).replace("-", ".")
            # Strip leading zeros like 003 -> 3, keeping 003.5 -> 3.5
            if "." in raw:
                head, tail = raw.split(".", 1)
                return f"{int(head)}.{tail}"
            return str(int(raw))
    return ""


def _read_comicinfo_title(archive_path: Path) -> Optional[str]:
    try:
        with zipfile.ZipFile(archive_path, "r") as zf:
            if "ComicInfo.xml" not in zf.namelist():
                return None
            root = ET.fromstring(zf.read("ComicInfo.xml"))
            title = (root.findtext("Title") or "").strip()
            return title or None
    except Exception:
        return None


class LibraryService:
    def __init__(self, download_dir: Path = DOWNLOAD_DIR):
        self.download_dir = download_dir

    def _find_manga_dir(self, manga_id: str) -> Path:
        if not self.download_dir.exists():
            raise FileNotFoundError(f"Manga '{manga_id}' not found in library")

        candidate = _safe_resolve_under(self.download_dir, manga_id)
        if candidate.exists() and candidate.is_dir():
            return candidate

        for d in self.download_dir.iterdir():
            if d.is_dir() and d.name.lower() == manga_id.lower():
                return d

        raise FileNotFoundError(f"Manga '{manga_id}' not found in library")

    def _register_export_file(
        self,
        f: Path,
        rel_url_path: str,
        chapters_dict: Dict[str, Dict[str, Any]],
    ) -> None:
        ext = f.suffix.lower().lstrip(".")
        stem = f.stem
        chap_key = stem.split(" - ", 1)[1] if " - " in stem else stem

        matched_id = None
        if stem in chapters_dict:
            matched_id = stem
        else:
            for existing_id in chapters_dict:
                if existing_id in stem or stem in existing_id or chap_key in existing_id:
                    matched_id = existing_id
                    break

        file_info = {
            "format": ext,
            "name": f.name,
            "size": f.stat().st_size,
            "path": rel_url_path,
        }

        if matched_id:
            entry = chapters_dict[matched_id]
            if ext not in entry["formats"]:
                entry["formats"].append(ext)
            entry["files"].append(file_info)
            if not entry.get("page_count") and ext in ("cbz", "zip"):
                entry["page_count"] = self._count_archive_pages(f)
        else:
            page_count = self._count_archive_pages(f) if ext in ("cbz", "zip") else 0
            title = (_read_comicinfo_title(f) if ext == "cbz" else None) or chap_key
            chapters_dict[stem] = {
                "id": stem,
                "title": title,
                "type": ext,
                "page_count": page_count,
                "formats": [ext],
                "files": [file_info],
            }

    @staticmethod
    def _count_archive_pages(archive_path: Path) -> int:
        try:
            with zipfile.ZipFile(archive_path, "r") as zf:
                return len([
                    n for n in zf.namelist()
                    if Path(n).suffix.lower() in IMAGE_EXTENSIONS
                ])
        except Exception:
            return 0

    def _scan_manga_dir(
        self, manga_dir: Path, include_empty: bool = False
    ) -> Optional[Dict[str, Any]]:
        meta_file = manga_dir / "metadata.json"
        metadata: Dict[str, Any] = {}
        if meta_file.exists():
            try:
                with open(meta_file, "r", encoding="utf-8") as f:
                    metadata = json.load(f)
            except Exception:
                pass

        cover_path = None
        for ext in [".jpg", ".png", ".webp", ".avif", ".jpeg"]:
            candidate = manga_dir / f"cover{ext}"
            if candidate.exists():
                cover_path = (
                    f"/api/downloads/{quote(manga_dir.name)}/{quote(candidate.name)}"
                )
                break

        chapters_dict: Dict[str, Dict[str, Any]] = {}

        # 1. Chapter subdirectories (ignore _exports and hidden folders)
        for sub in sorted(manga_dir.iterdir()):
            if not sub.is_dir() or sub.name == EXPORTS_DIR_NAME or sub.name.startswith("."):
                continue
            images = [
                img.name for img in sorted(sub.iterdir())
                if img.is_file() and img.suffix.lower() in IMAGE_EXTENSIONS
            ]
            if images:
                chap_id = sub.name
                chapters_dict[chap_id] = {
                    "id": chap_id,
                    "title": sub.name,
                    "type": "folder",
                    "page_count": len(images),
                    "formats": ["folder"],
                    "files": [{
                        "format": "folder",
                        "name": sub.name,
                        "size": _dir_size_bytes(sub),
                        "path": f"/api/downloads/{quote(manga_dir.name)}/{quote(sub.name)}",
                    }],
                }

        # 2. Exported files inside _exports/
        exports_dir = manga_dir / EXPORTS_DIR_NAME
        if exports_dir.is_dir():
            for f in sorted(exports_dir.iterdir()):
                if f.is_file() and f.suffix.lower() in ARCHIVE_EXTENSIONS:
                    url_path = (
                        f"/api/downloads/{quote(manga_dir.name)}/"
                        f"{EXPORTS_DIR_NAME}/{quote(f.name)}"
                    )
                    self._register_export_file(f, url_path, chapters_dict)

        # 3. Exported files directly in manga_dir (legacy layout)
        for f in sorted(manga_dir.iterdir()):
            if f.is_file() and f.suffix.lower() in ARCHIVE_EXTENSIONS:
                url_path = f"/api/downloads/{quote(manga_dir.name)}/{quote(f.name)}"
                self._register_export_file(f, url_path, chapters_dict)

        chapters = list(chapters_dict.values())
        if not include_empty and not chapters:
            return None

        # Fallback cover: first image of first chapter folder (or first archive page) before remote URL
        if not cover_path:
            for ch in chapters:
                if ch.get("type") == "folder" and ch.get("files"):
                    chap_dir = manga_dir / ch["id"]
                    if chap_dir.is_dir():
                        first_img = next(
                            (
                                img.name for img in sorted(chap_dir.iterdir())
                                if img.is_file() and img.suffix.lower() in IMAGE_EXTENSIONS
                            ),
                            None,
                        )
                        if first_img:
                            cover_path = (
                                f"/api/downloads/{quote(manga_dir.name)}/"
                                f"{quote(chap_dir.name)}/{quote(first_img)}"
                            )
                            break
            if not cover_path:
                for ch in chapters:
                    if ch.get("page_count", 0) > 0 and ch.get("type") in ("cbz", "zip"):
                        files = ch.get("files") or []
                        arc_name = files[0].get("name") if files else None
                        if arc_name:
                            cover_path = (
                                f"/api/read/{quote(manga_dir.name)}/"
                                f"{quote(arc_name)}/page/0"
                            )
                            break

        return {
            "id": manga_dir.name,
            "title": metadata.get("title", manga_dir.name),
            "author": metadata.get("author", "Unknown"),
            "description": metadata.get("description", ""),
            "source": metadata.get("source", "Unknown"),
            "status": metadata.get("status", ""),
            "url": metadata.get("url", ""),
            "reading_mode": metadata.get("reading_mode", "unknown"),
            "cover_url": cover_path or metadata.get("cover_url", ""),
            "chapter_count": len(chapters),
            "chapters": chapters,
        }

    def scan_library(self) -> List[Dict[str, Any]]:
        """Scan download directory and return list of all downloaded mangas."""
        mangas: List[Dict[str, Any]] = []
        if not self.download_dir.exists():
            return mangas

        for item in sorted(self.download_dir.iterdir()):
            if not item.is_dir() or item.name.startswith("."):
                continue
            entry = self._scan_manga_dir(item, include_empty=False)
            if entry is not None:
                mangas.append(entry)

        return mangas

    def delete_manga(self, manga_id: str) -> Path:
        """Delete a downloaded manga directory safely from the library."""
        manga_dir = self._find_manga_dir(manga_id)
        shutil.rmtree(manga_dir)
        return manga_dir

    def update_manga_metadata(
        self,
        manga_id: str,
        title: Optional[str] = None,
        cover_url: Optional[str] = None,
    ) -> Dict[str, Any]:
        """Update title and/or cover_url in metadata.json for a library manga."""
        manga_dir = self._find_manga_dir(manga_id)
        meta_file = manga_dir / "metadata.json"
        metadata: Dict[str, Any] = {}
        if meta_file.is_file():
            try:
                metadata = json.loads(meta_file.read_text(encoding="utf-8"))
            except Exception:
                metadata = {}

        if not metadata.get("id"):
            metadata["id"] = manga_dir.name
        if title is not None and title.strip():
            metadata["title"] = title.strip()
        if cover_url is not None and not cover_url.strip().startswith("data:"):
            metadata["cover_url"] = cover_url.strip()

        meta_file.write_text(
            json.dumps(metadata, ensure_ascii=False, indent=2),
            encoding="utf-8",
        )
        return self._scan_manga_dir(manga_dir, include_empty=True) or {
            "id": manga_dir.name,
            "title": metadata.get("title", manga_dir.name),
            "cover_url": "",
            "chapters": [],
        }

    def save_uploaded_cover(
        self,
        manga_id: str,
        data: bytes,
        filename: str = "",
        content_type: str = "",
    ) -> Dict[str, Any]:
        """Save an uploaded cover image for a library manga."""
        manga_dir = self._find_manga_dir(manga_id)
        ext = infer_cover_extension(filename, content_type)
        save_cover_bytes(manga_dir, data, ext)
        return self._scan_manga_dir(manga_dir, include_empty=True) or {
            "id": manga_dir.name,
            "title": manga_dir.name,
            "cover_url": "",
            "chapters": [],
        }

    def _build_readable_chapters(self, manga_entry: Dict[str, Any]) -> List[Dict[str, Any]]:
        readable: List[Dict[str, Any]] = []
        for ch in manga_entry.get("chapters", []):
            formats = {str(fmt).lower() for fmt in ch.get("formats", [])}
            if not (formats & READABLE_FORMATS):
                continue
            cid = str(ch["id"])
            title = str(ch.get("title") or cid)
            readable.append({
                "id": cid,
                "title": title,
                "number": _extract_chapter_number(cid, title),
            })
        return readable

    def _find_chapter_archive(self, manga_dir: Path, chapter_id: str) -> Optional[Path]:
        """Search for a matching CBZ/ZIP archive in _exports/ and manga_dir."""
        try:
            direct = _safe_resolve_under(manga_dir, chapter_id)
            if direct.is_file() and direct.suffix.lower() in {".cbz", ".zip"}:
                return direct
        except FileNotFoundError:
            pass

        search_dirs = []
        exports_dir = manga_dir / EXPORTS_DIR_NAME
        if exports_dir.is_dir():
            search_dirs.append(exports_dir)
        search_dirs.append(manga_dir)

        clean_id = Path(chapter_id).name
        candidates = [f"{clean_id}.cbz", f"{clean_id}.zip", clean_id]
        for sdir in search_dirs:
            for name in candidates:
                archive_path = sdir / name
                if archive_path.is_file() and archive_path.suffix.lower() in {".cbz", ".zip"}:
                    return archive_path

        target_lower = clean_id.lower()
        for sdir in search_dirs:
            for f in sorted(sdir.iterdir()):
                if f.is_file() and f.suffix.lower() in {".cbz", ".zip"}:
                    if f.stem.lower() == target_lower or f.name.lower() == target_lower:
                        return f
        return None

    def get_chapter_pages(self, manga_id: str, chapter_id: str) -> Dict[str, Any]:
        """
        Get image page URLs for a specific chapter for offline reading.
        Supports folder and .cbz/.zip archives (both in _exports/ and manga_dir).
        """
        manga_dir = self._find_manga_dir(manga_id)
        manga_entry = self._scan_manga_dir(manga_dir, include_empty=True) or {
            "title": manga_dir.name,
            "chapters": [],
        }
        manga_title = str(manga_entry.get("title") or manga_dir.name)
        readable_chapters = self._build_readable_chapters(manga_entry)

        lookup_id = chapter_id
        if lookup_id == "latest" and readable_chapters:
            lookup_id = readable_chapters[-1]["id"]

        # 1. Check if chapter directory exists (never match _exports)
        chapter_dir: Optional[Path] = None
        if lookup_id != EXPORTS_DIR_NAME and not lookup_id.startswith(f"{EXPORTS_DIR_NAME}/"):
            try:
                candidate = _safe_resolve_under(manga_dir, lookup_id)
                if candidate.is_dir() and candidate.name != EXPORTS_DIR_NAME:
                    chapter_dir = candidate
            except FileNotFoundError:
                candidate = None

            if chapter_dir is None:
                for d in sorted(manga_dir.iterdir()):
                    if d.is_dir() and d.name != EXPORTS_DIR_NAME:
                        if lookup_id.lower() in d.name.lower() or d.name.lower() in lookup_id.lower():
                            chapter_dir = d
                            break

        if chapter_dir is not None and chapter_dir.is_dir():
            images = [
                img.name for img in sorted(chapter_dir.iterdir())
                if img.is_file() and img.suffix.lower() in IMAGE_EXTENSIONS
            ]
            if images:
                pages = [
                    f"/api/downloads/{quote(manga_dir.name)}/{quote(chapter_dir.name)}/{quote(img_name)}"
                    for img_name in images
                ]
                return {
                    "manga_id": manga_dir.name,
                    "manga_title": manga_title,
                    "chapter_id": chapter_dir.name,
                    "chapter_title": chapter_dir.name,
                    "title": chapter_dir.name,
                    "page_count": len(pages),
                    "pages": pages,
                    "chapters": readable_chapters,
                }

        # 2. Check if archive exists in _exports/ or manga_dir (.cbz or .zip)
        archive_path = self._find_chapter_archive(manga_dir, lookup_id)
        if archive_path is not None:
            with zipfile.ZipFile(archive_path, "r") as zf:
                img_names = sorted([
                    n for n in zf.namelist()
                    if Path(n).suffix.lower() in IMAGE_EXTENSIONS
                ])
                rel_archive = archive_path.relative_to(manga_dir).as_posix()
                pages = [
                    f"/api/read/{quote(manga_dir.name)}/{rel_archive}/page/{idx}"
                    for idx in range(len(img_names))
                ]
                chap_title = _read_comicinfo_title(archive_path) or archive_path.stem
                return {
                    "manga_id": manga_dir.name,
                    "manga_title": manga_title,
                    "chapter_id": archive_path.stem,
                    "chapter_title": chap_title,
                    "title": chap_title,
                    "page_count": len(pages),
                    "pages": pages,
                    "chapters": readable_chapters,
                }

        raise FileNotFoundError(f"Chapter '{chapter_id}' not found for manga '{manga_id}'")

    def get_archive_page_data(
        self, manga_id: str, archive_name: str, page_idx: int
    ) -> Tuple[bytes, str]:
        """Extract a single page's bytes and MIME type from a CBZ/ZIP archive."""
        manga_dir = self._find_manga_dir(manga_id)
        archive_path = self._find_chapter_archive(manga_dir, archive_name)
        if archive_path is None or not archive_path.exists():
            raise FileNotFoundError(f"Archive '{archive_name}' not found")

        with zipfile.ZipFile(archive_path, "r") as zf:
            img_names = sorted([
                n for n in zf.namelist()
                if Path(n).suffix.lower() in IMAGE_EXTENSIONS
            ])
            if page_idx < 0 or page_idx >= len(img_names):
                raise IndexError(
                    f"Page index {page_idx} out of range (0-{len(img_names) - 1})"
                )

            target_file = img_names[page_idx]
            data = zf.read(target_file)

            ext = Path(target_file).suffix.lower()
            mime_map = {
                ".jpg": "image/jpeg",
                ".jpeg": "image/jpeg",
                ".png": "image/png",
                ".webp": "image/webp",
                ".avif": "image/avif",
                ".gif": "image/gif",
                ".bmp": "image/bmp",
            }
            media_type = mime_map.get(ext, "image/jpeg")
            return data, media_type


library_service = LibraryService()
