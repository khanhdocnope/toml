import os
import sys
from pathlib import Path
from typing import Any, Dict

APP_VERSION = "2.0.0"

BUNDLE_DIR = Path(getattr(sys, "_MEIPASS", Path(__file__).resolve().parent.parent))
BASE_DIR = (
    Path(sys.executable).resolve().parent
    if getattr(sys, "frozen", False)
    else Path(__file__).resolve().parent.parent
)
DOWNLOAD_DIR = Path(os.getenv("DOWNLOAD_DIR", BASE_DIR / "downloads"))
DATA_DIR = Path(os.getenv("DATA_DIR", BASE_DIR / "data"))
COOKIES_DIR = DATA_DIR / "cookies"
THUMBS_DIR = DATA_DIR / "thumbs"
LOGS_DIR = DATA_DIR / "logs"
DB_PATH = Path(os.getenv("DB_PATH", DATA_DIR / "mangadl.db"))

for _dir in (DOWNLOAD_DIR, DATA_DIR, COOKIES_DIR, THUMBS_DIR, LOGS_DIR):
    _dir.mkdir(parents=True, exist_ok=True)

MAX_CONCURRENT_DOWNLOADS = int(os.getenv("MAX_CONCURRENT_DOWNLOADS", 5))
REQUEST_TIMEOUT = float(os.getenv("REQUEST_TIMEOUT", 30.0))
DEFAULT_USER_AGENT = (
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) "
    "AppleWebKit/537.36 (KHTML, like Gecko) "
    "Chrome/124.0.0.0 Safari/537.36"
)

DEFAULT_SETTINGS: Dict[str, Any] = {
    "download_dir": str(DOWNLOAD_DIR),
    "max_parallel_chapters": 2,
    "max_parallel_images": 4,
    "max_connections_per_domain": 6,
    "request_delay_min_ms": 200,
    "request_delay_max_ms": 600,
    "playwright_max_pages": 2,
    "max_retries": 3,
    "default_formats": ["cbz"],
    "keep_original_images": True,
    "min_image_width": 300,
    "min_image_bytes": 30720,
    "min_image_area": 90000,
    "dedupe_manga": True,
    "allow_private_hosts": False,
    "keep_add_scan_state": False,
    "theme": "system",
}
