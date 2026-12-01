"""Seed a demo library directory for UI & visual testing (non-CI)."""

import json
import os
import sys
import zipfile
from pathlib import Path
from PIL import Image, ImageDraw

ROOT_DIR = Path(__file__).resolve().parent.parent
if str(ROOT_DIR) not in sys.path:
    sys.path.insert(0, str(ROOT_DIR))

from app.config import DOWNLOAD_DIR


def make_gradient_cover(dest: Path, title: str, c1: tuple, c2: tuple) -> None:
    w, h = 600, 900
    img = Image.new("RGB", (w, h))
    draw = ImageDraw.Draw(img)
    for y in range(h):
        ratio = y / max(h - 1, 1)
        r = int(c1[0] + (c2[0] - c1[0]) * ratio)
        g = int(c1[1] + (c2[1] - c1[1]) * ratio)
        b = int(c1[2] + (c2[2] - c1[2]) * ratio)
        draw.line([(0, y), (w, y)], fill=(r, g, b))
    draw.rectangle([32, 32, w - 32, h - 32], outline=(255, 255, 255), width=3)
    draw.text((52, 120), title[:36], fill=(255, 255, 255))
    img.save(dest, "JPEG", quality=90)


def make_page_image(dest: Path, page_num: int, accent: tuple) -> None:
    w, h = 800, 1200
    img = Image.new("RGB", (w, h), color=(24, 28, 36))
    draw = ImageDraw.Draw(img)
    draw.rectangle([24, 24, w - 24, h - 24], outline=accent, width=6)
    draw.text((w // 2 - 40, h // 2 - 20), f"PAGE {page_num:03d}", fill=(241, 245, 249))
    img.save(dest, "JPEG", quality=85)


def seed_library(target_dir: Path) -> None:
    target_dir.mkdir(parents=True, exist_ok=True)

    demos = [
        {
            "slug": "thap-than-toa",
            "title": "Tháp Thần Tọa",
            "author": "SIU",
            "status": "Đang ra",
            "source": "Webtoons",
            "reading_mode": "vertical",
            "description": "Cuộc hành trình leo lên đỉnh tháp bí ẩn để tìm lại người bạn đồng hành duy nhất.",
            "chapters": 4,
            "pages": 5,
            "has_cover": True,
            "colors": ((15, 118, 110), (17, 24, 39)),
        },
        {
            "slug": "tho-san-don-doc",
            "title": "Thợ Săn Đơn Độc",
            "author": "Chugong",
            "status": "Hoàn thành",
            "source": "MangaDex",
            "reading_mode": "vertical",
            "description": "Từ thợ săn yếu nhất nhân loại trở thành Quân Vương Bóng Tối.",
            "chapters": 5,
            "pages": 4,
            "has_cover": True,
            "colors": ((79, 70, 229), (15, 23, 42)),
        },
        {
            "slug": "bo-truyen-khong-anh-bia",
            "title": "Bộ Truyện Thiếu Ảnh Bìa",
            "author": "Tác giả ẩn danh",
            "status": "Đang ra",
            "source": "Universal",
            "reading_mode": "paged",
            "description": "Trường hợp biên: thư mục không có cover.jpg, dùng ảnh đầu chương đầu tiên làm bìa dự phòng.",
            "chapters": 3,
            "pages": 4,
            "has_cover": False,
            "colors": ((180, 83, 9), (30, 41, 59)),
        },
        {
            "slug": "bo-truyen-ten-rat-dai",
            "title": "Hành Trình Bất Tận Của Kiếm Sĩ Vô Danh Ở Thế Giới Ma Thuật Cổ Đại Và Những Người Bạn Đồng Hành",
            "author": "Nguyễn Văn A",
            "status": "Đang ra",
            "source": "TruyenQQ",
            "reading_mode": "paged",
            "description": "Trường hợp biên: tên truyện rất dài trên 80 ký tự có dấu tiếng Việt để kiểm tra cắt 2 dòng không vỡ thẻ.",
            "chapters": 3,
            "pages": 4,
            "has_cover": True,
            "colors": ((190, 24, 93), (15, 23, 42)),
        },
        {
            "slug": "truyen-chi-co-cbz",
            "title": "Truyện Chỉ Có File CBZ",
            "author": "Studio K",
            "status": "Hoàn thành",
            "source": "MangaDex",
            "reading_mode": "paged",
            "description": "Trường hợp biên: chỉ có file .cbz nằm trong _exports/, không có thư mục ảnh thô.",
            "chapters": 3,
            "pages": 4,
            "has_cover": True,
            "cbz_only": True,
            "colors": ((2, 132, 199), (15, 23, 42)),
        },
        {
            "slug": "truyen-rong-0-chuong",
            "title": "Truyện Chưa Có Chương",
            "author": "Đang cập nhật",
            "status": "Đang ra",
            "source": "Webtoons",
            "reading_mode": "unknown",
            "description": "Trường hợp biên: có metadata.json nhưng 0 chương.",
            "chapters": 0,
            "pages": 0,
            "has_cover": True,
            "colors": ((71, 85, 105), (15, 23, 42)),
        },
    ]

    for item in demos:
        mdir = target_dir / item["slug"]
        mdir.mkdir(parents=True, exist_ok=True)
        meta = {
            "id": item["slug"],
            "title": item["title"],
            "author": item["author"],
            "description": item["description"],
            "status": item["status"],
            "source": item["source"],
            "reading_mode": item["reading_mode"],
            "url": f"https://example.com/{item['slug']}",
        }
        (mdir / "metadata.json").write_text(json.dumps(meta, ensure_ascii=False, indent=2), encoding="utf-8")

        if item["has_cover"]:
            make_gradient_cover(mdir / "cover.jpg", item["title"], item["colors"][0], item["colors"][1])

        if item.get("cbz_only"):
            exp_dir = mdir / "_exports"
            exp_dir.mkdir(parents=True, exist_ok=True)
            tmp_dir = mdir / "_tmp_pages"
            tmp_dir.mkdir(parents=True, exist_ok=True)
            for c_idx in range(1, item["chapters"] + 1):
                cbz_path = exp_dir / f"chapter-{c_idx:03d}.cbz"
                with zipfile.ZipFile(cbz_path, "w", compression=zipfile.ZIP_STORED) as zf:
                    for p_idx in range(1, item["pages"] + 1):
                        p_file = tmp_dir / f"{p_idx:03d}.jpg"
                        make_page_image(p_file, p_idx, item["colors"][0])
                        zf.write(p_file, arcname=f"{p_idx:03d}.jpg")
            for f in tmp_dir.iterdir():
                f.unlink()
            tmp_dir.rmdir()
        else:
            for c_idx in range(1, item["chapters"] + 1):
                cdir = mdir / f"chapter-{c_idx:03d}"
                cdir.mkdir(parents=True, exist_ok=True)
                for p_idx in range(1, item["pages"] + 1):
                    make_page_image(cdir / f"{p_idx:03d}.jpg", p_idx, item["colors"][0])

    print(f"Seeded {len(demos)} demo manga folders in {target_dir}")


if __name__ == "__main__":
    dest = Path(os.getenv("DOWNLOAD_DIR", str(DOWNLOAD_DIR)))
    seed_library(dest)
