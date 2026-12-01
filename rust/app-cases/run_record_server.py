import os
import shutil
import sys
from pathlib import Path
import uvicorn

REPO_ROOT = Path(__file__).resolve().parents[2]
if str(REPO_ROOT) not in sys.path:
    sys.path.insert(0, str(REPO_ROOT))
os.chdir(str(REPO_ROOT))

if __name__ == "__main__":
    record_root = REPO_ROOT / "rust" / "app-cases" / ".tmp_record_env"
    shared_env = os.getenv("MANGADL_SHARED_RECORD_ENV") == "1"
    if not shared_env:
        if record_root.exists():
            shutil.rmtree(record_root, ignore_errors=True)
        data_dir = record_root / "data"
        dl_dir = record_root / "downloads"
        cookies_dir = data_dir / "cookies"
        thumbs_dir = data_dir / "thumbs"
        logs_dir = data_dir / "logs"
        for d in (data_dir, dl_dir, cookies_dir, thumbs_dir, logs_dir):
            d.mkdir(parents=True, exist_ok=True)

        os.environ["DATA_DIR"] = str(data_dir)
        os.environ["DOWNLOAD_DIR"] = str(dl_dir)
        os.environ["DB_PATH"] = str(data_dir / "record.db")

    port = int(os.getenv("PORT", "8000"))
    try:
        uvicorn.run("app.main:app", host="127.0.0.1", port=port, log_level="warning")
    finally:
        if not shared_env:
            shutil.rmtree(record_root, ignore_errors=True)
