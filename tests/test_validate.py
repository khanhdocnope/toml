import io

import pytest
from PIL import Image

from app.errors import AppError
from app.services.validate import (
    check_disk_space,
    detect_image_ext,
    generate_thumbnail,
    validate_image_bytes,
    write_bytes_atomic,
)


def _make_img_bytes(width: int, height: int, fmt: str = "PNG", color=(120, 180, 220)) -> bytes:
    buf = io.BytesIO()
    img = Image.new("RGB", (width, height), color=color)
    img.save(buf, format=fmt)
    return buf.getvalue()


def test_detect_image_ext_magic_bytes():
    jpg_bytes = _make_img_bytes(50, 50, "JPEG")
    png_bytes = _make_img_bytes(50, 50, "PNG")
    webp_bytes = _make_img_bytes(50, 50, "WEBP")
    gif_bytes = _make_img_bytes(50, 50, "GIF")

    assert detect_image_ext(jpg_bytes) == "jpg"
    assert detect_image_ext(png_bytes) == "png"
    assert detect_image_ext(webp_bytes) == "webp"
    assert detect_image_ext(gif_bytes) == "gif"
    assert detect_image_ext(b"\x00\x00\x00\x1cftypavif\x00\x00\x00\x00") == "avif"
    assert detect_image_ext(b"<html>not an image</html>") is None


def test_validate_narrow_webtoon_slice_passes_while_small_icon_rejected():
    # Tall narrow webtoon slice: width=200 (< 300), height=1200 => area=240000 (>= 90000) -> MUST PASS
    slice_bytes = _make_img_bytes(200, 1200, "PNG")
    res = validate_image_bytes(
        slice_bytes,
        reading_mode="vertical",
        min_width=300,
        min_bytes=30720,
        min_area=90000,
    )
    assert res["ext"] == "png"
    assert res["width"] == 200
    assert res["height"] == 1200
    assert res["reading_mode"] == "vertical"
    assert len(res["sha256"]) == 64

    # Small icon: 48x48 => width < 300, small bytes < 30720, area=2304 < 90000 -> MUST REJECT
    icon_bytes = _make_img_bytes(48, 48, "PNG")
    with pytest.raises(AppError) as exc_info:
        validate_image_bytes(
            icon_bytes,
            reading_mode="vertical",
            min_width=300,
            min_bytes=30720,
            min_area=90000,
        )
    assert exc_info.value.code == "INVALID_IMAGE"

    # Corrupt bytes -> INVALID_IMAGE
    with pytest.raises(AppError) as exc_corrupt:
        validate_image_bytes(b"corrupt-data")
    assert exc_corrupt.value.code == "INVALID_IMAGE"


def test_atomic_write_thumbnail_and_disk_space(tmp_path):
    raw = _make_img_bytes(600, 900, "PNG")
    dest = tmp_path / "ch1" / "0001.png"
    write_bytes_atomic(dest, raw)
    assert dest.exists()
    assert dest.read_bytes() == raw
    assert list(dest.parent.glob("*.part")) == []

    thumb = tmp_path / "thumbs" / "1.jpg"
    generate_thumbnail(dest, thumb, target_width=240)
    assert thumb.exists()
    with Image.open(thumb) as im:
        assert im.format == "JPEG"
        assert im.size == (240, 360)

    assert check_disk_space(tmp_path, min_free_bytes=1024) >= 1024
