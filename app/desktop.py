import ctypes
import logging
import os
import socket
import sys
import threading
import time
import urllib.request
import webbrowser
from pathlib import Path
from typing import Optional

import uvicorn

import app.config as config


def ensure_stdio_for_windowed() -> None:
    """
    When packaged with PyInstaller console=False on Windows, sys.stdout and
    sys.stderr are None. Redirect them to a persistent log file so uvicorn and
    standard libraries never crash on .write() or .isatty().
    """
    if sys.stdout is not None and sys.stderr is not None:
        return

    log_stream = None
    try:
        logs_dir = Path(config.LOGS_DIR)
        logs_dir.mkdir(parents=True, exist_ok=True)
        log_stream = open(logs_dir / "desktop.log", "a", encoding="utf-8", buffering=1)
    except Exception:
        try:
            log_stream = open(os.devnull, "w", encoding="utf-8")
        except Exception:
            log_stream = None

    if sys.stdout is None and log_stream is not None:
        sys.stdout = log_stream
    if sys.stderr is None and log_stream is not None:
        sys.stderr = log_stream


def pick_free_port(host: str = "127.0.0.1", preferred_port: int = 8000) -> int:
    """Return preferred_port if available on host, otherwise bind an ephemeral free port."""
    for candidate in (preferred_port, 0):
        try:
            with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
                s.bind((host, candidate))
                return int(s.getsockname()[1])
        except OSError:
            continue
    return preferred_port


def _wait_for_health(url: str, timeout_sec: float = 12.0) -> bool:
    deadline = time.monotonic() + timeout_sec
    while time.monotonic() < deadline:
        try:
            with urllib.request.urlopen(url, timeout=1.0) as resp:
                if resp.status == 200:
                    return True
        except Exception:
            time.sleep(0.15)
    return False


def _set_windows_app_id(app_id: str = "mangadl.desktop.app") -> None:
    if sys.platform.startswith("win"):
        try:
            ctypes.windll.shell32.SetCurrentProcessExplicitAppUserModelID(app_id)
        except Exception:
            pass


def _find_app_icon_path() -> Optional[Path]:
    for name in ("app-icon.ico", "app-icon.png"):
        p = Path(config.BUNDLE_DIR) / "app" / "static" / "img" / name
        if p.is_file():
            return p
    return None


def launch_desktop_app(app_obj: object, host: str = "127.0.0.1", preferred_port: int = 8000) -> int:
    """
    Start FastAPI/Uvicorn in a background thread and open the native Chromium
    desktop window via PySide6 QtWebEngineWidgets (without Edge WebView2).
    """
    ensure_stdio_for_windowed()
    _set_windows_app_id()

    from PySide6.QtCore import QUrl
    from PySide6.QtGui import QColor, QIcon
    from PySide6.QtWidgets import QApplication, QFileDialog, QMainWindow
    from PySide6.QtWebEngineCore import QWebEnginePage, QWebEngineProfile
    from PySide6.QtWebEngineWidgets import QWebEngineView

    port = pick_free_port(host, preferred_port)
    base_url = f"http://{host}:{port}"

    uvi_config = uvicorn.Config(
        app_obj,
        host=host,
        port=port,
        reload=False,
        log_config=None,
        log_level="warning",
    )
    server = uvicorn.Server(uvi_config)
    server.install_signal_handlers = lambda: None  # type: ignore[method-assign]

    server_thread = threading.Thread(target=server.run, name="mangadl-uvicorn", daemon=True)
    server_thread.start()

    _wait_for_health(f"{base_url}/api/health", timeout_sec=12.0)

    qt_app = QApplication(sys.argv)
    qt_app.setApplicationName("mangadl")
    qt_app.setOrganizationName("mangadl")

    icon_path = _find_app_icon_path()
    app_icon = QIcon(str(icon_path)) if icon_path else QIcon()
    if not app_icon.isNull():
        qt_app.setWindowIcon(app_icon)

    class _AppWebPage(QWebEnginePage):
        def acceptNavigationRequest(self, url, nav_type, is_main_frame):  # type: ignore[override]
            target = url.toString()
            if target.startswith(base_url) or target.startswith("data:") or target.startswith("about:"):
                return True
            if target.startswith(("http://", "https://")):
                try:
                    webbrowser.open(target)
                except Exception:
                    pass
                return False
            return True

    class _MainWindow(QMainWindow):
        def __init__(self) -> None:
            super().__init__()
            self.setWindowTitle("mangadl — Trình tải Manga & Webtoon")
            if not app_icon.isNull():
                self.setWindowIcon(app_icon)
            self.resize(1280, 840)
            self.setMinimumSize(900, 600)

            profile_root = Path(config.DATA_DIR) / "qt_profile"
            (profile_root / "storage").mkdir(parents=True, exist_ok=True)
            (profile_root / "cache").mkdir(parents=True, exist_ok=True)

            self.profile = QWebEngineProfile("mangadl", self)
            self.profile.setPersistentStoragePath(str(profile_root / "storage"))
            self.profile.setCachePath(str(profile_root / "cache"))
            self.profile.setPersistentCookiesPolicy(
                QWebEngineProfile.PersistentCookiesPolicy.ForcePersistentCookies
            )
            self.profile.downloadRequested.connect(self._on_download_requested)

            self.view = QWebEngineView(self)
            self.page = _AppWebPage(self.profile, self.view)
            self.page.setBackgroundColor(QColor("#0f1115"))
            self.view.setPage(self.page)
            self.setCentralWidget(self.view)
            self.view.setUrl(QUrl(f"{base_url}/"))

        def _on_download_requested(self, download) -> None:
            suggested_name = download.downloadFileName() or "download.cbz"
            default_dir = Path(config.DOWNLOAD_DIR)
            default_dir.mkdir(parents=True, exist_ok=True)
            chosen_path, _ = QFileDialog.getSaveFileName(
                self,
                "Lưu tệp",
                str(default_dir / suggested_name),
            )
            if not chosen_path:
                download.cancel()
                return
            dest = Path(chosen_path)
            download.setDownloadDirectory(str(dest.parent))
            download.setDownloadFileName(dest.name)
            download.accept()

        def closeEvent(self, event) -> None:  # type: ignore[override]
            server.should_exit = True
            super().closeEvent(event)

    window = _MainWindow()
    window.show()

    try:
        exit_code = qt_app.exec()
    finally:
        server.should_exit = True
        server_thread.join(timeout=3.0)

    return int(exit_code)
