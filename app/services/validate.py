import hashlib
import io
import os
import shutil
import uuid
from pathlib import Path
from typing import Any, Dict, Optional

from PIL import Image

from app.errors import AppError

_FORMAT_TO_EXT = {
    "JPEG": "jpg",
    "PNG": "png",
    "WEBP": "webp",
    "AVIF": "avif",
    "GIF": "gif",
}


def detect_image_ext(data: bytes) -> Optional[str]:
    """Detect image extension ('jpg', 'png', 'webp', 'avif', 'gif') from magic bytes."""
    if not data or len(data) < 6:
        return None
    if data.startswith(b"\xff\xd8\xff"):
        return "jpg"
    if data.startswith(b"\x89PNG\r\n\x1a\n"):
        return "png"
    if data[:6] in (b"GIF87a", b"GIF89a"):
        return "gif"
    if len(data) >= 12 and data[:4] == b"RIFF" and data[8:12] == b"WEBP":
        return "webp"
    if len(data) >= 12 and data[4:8] == b"ftyp":
        brand_window = data[8:32]
        if b"avif" in brand_window or b"avis" in brand_window:
            return "avif"
    return None


def validate_image_bytes(
    data: bytes,
    reading_mode: str = "unknown",
    min_width: int = 300,
    min_bytes: int = 30720,
    min_area: int = 90000,
) -> Dict[str, Any]:
    """Verify image integrity via magic bytes & Pillow, extract dimensions/sha256, and filter junk."""
    if not data:
        raise AppError("INVALID_IMAGE", detail="Empty image payload")

    ext = detect_image_ext(data)
    try:
        with Image.open(io.BytesIO(data)) as img:
            img.verify()
        with Image.open(io.BytesIO(data)) as img:
            img.load()
            width, height = img.size
            pil_fmt = (img.format or "").upper()
    except Exception as exc:
        raise AppError("INVALID_IMAGE", detail=f"Corrupt or unreadable image: {exc}") from exc

    if ext is None:
        ext = _FORMAT_TO_EXT.get(pil_fmt)
    if ext is None:
        raise AppError("INVALID_IMAGE", detail=f"Unsupported image format: {pil_fmt or 'unknown'}")

    byte_len = len(data)
    area = width * height
    # Reject junk only when small in dimension/bytes AND small in total pixel area,
    # so tall narrow webtoon slices pass cleanly.
    if (width < min_width or byte_len < min_bytes) and area < min_area:
        raise AppError(
            "INVALID_IMAGE",
            detail=f"Filtered junk image ({width}x{height}, {byte_len} bytes, area={area})",
        )

    sha256 = hashlib.sha256(data).hexdigest()
    return {
        "ext": ext,
        "width": width,
        "height": height,
        "bytes": byte_len,
        "sha256": sha256,
        "reading_mode": reading_mode,
    }


def check_disk_space(path: Path, min_free_bytes: int = 50 * 1024 * 1024) -> int:
    """Verify sufficient free disk space at path (or nearest existing ancestor). Returns free bytes."""
    probe = Path(path).resolve()
    while not probe.exists() and probe != probe.parent:
        probe = probe.parent
    usage = shutil.disk_usage(probe)
    if usage.free < min_free_bytes:
        free_mb = usage.free // (1024 * 1024)
        req_mb = min_free_bytes // (1024 * 1024)
        raise AppError("DISK_FULL", detail=f"Free {free_mb} MB < required {req_mb} MB")
    return int(usage.free)


def write_bytes_atomic(dest_path: Path, data: bytes) -> Path:
    """Atomically write bytes via a .part temporary file then rename to dest_path."""
    dest = Path(dest_path)
    dest.parent.mkdir(parents=True, exist_ok=True)
    part = dest.with_name(f"{dest.name}.{uuid.uuid4().hex[:8]}.part")
    try:
        with open(part, "wb") as f:
            f.write(data)
            f.flush()
            os.fsync(f.fileno())
        os.replace(part, dest)
    except Exception:
        if part.exists():
            try:
                part.unlink()
            except OSError:
                pass
        raise
    return dest


def generate_thumbnail(src_path: Path, thumb_path: Path, target_width: int = 240) -> Path:
    """Generate a proportional JPEG thumbnail at thumb_path using atomic write."""
    src = Path(src_path)
    if not src.exists():
        raise FileNotFoundError(f"Source image not found: {src}")

    with Image.open(src) as img:
        if img.mode in ("RGBA", "LA") or (img.mode == "P" and "transparency" in img.info):
            rgba = img.convert("RGBA")
            bg = Image.new("RGB", rgba.size, (15, 17, 21))
            bg.paste(rgba, mask=rgba.split()[3])
            rgb = bg
        elif img.mode != "RGB":
            rgb = img.convert("RGB")
        else:
            rgb = img.copy()

        w, h = rgb.size
        if w > 0 and w != target_width:
            new_w = min(w, target_width) if w < target_width else target_width
            new_h = max(1, int(round(h * (new_w / w))))
            rgb = rgb.resize((new_w, new_h), Image.Resampling.LANCZOS)

        buf = io.BytesIO()
        rgb.save(buf, format="JPEG", quality=82, optimize=True)
        return write_bytes_atomic(Path(thumb_path), buf.getvalue())
