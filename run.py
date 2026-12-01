import multiprocessing
import os
import sys
import threading
import webbrowser
import uvicorn

from app.desktop import ensure_stdio_for_windowed
from app.main import app


def _open_browser_later(url: str, delay: float = 1.2) -> None:
    def _target() -> None:
        try:
            webbrowser.open(url)
        except Exception:
            pass

    timer = threading.Timer(delay, _target)
    timer.daemon = True
    timer.start()


def _should_use_desktop_ui(argv: list[str]) -> bool:
    if "--web" in argv or os.getenv("WEB_ONLY", "0").lower() in ("1", "true", "yes"):
        return False
    if "--desktop" in argv or os.getenv("DESKTOP_UI", "0").lower() in ("1", "true", "yes"):
        return True
    try:
        import PySide6.QtWebEngineWidgets  # noqa: F401
        return True
    except ImportError:
        return False


if __name__ == "__main__":
    multiprocessing.freeze_support()
    ensure_stdio_for_windowed()

    is_frozen = getattr(sys, "frozen", False)
    host = os.getenv("HOST", "127.0.0.1")
    port = int(os.getenv("PORT", "8000"))
    reload_enabled = (not is_frozen) and os.getenv("RELOAD", "0").lower() in ("1", "true", "yes")

    if not reload_enabled and _should_use_desktop_ui(sys.argv[1:]):
        from app.desktop import launch_desktop_app

        raise SystemExit(launch_desktop_app(app, host=host, preferred_port=port))

    default_auto_open = "1" if is_frozen else "0"
    if os.getenv("AUTO_OPEN_BROWSER", default_auto_open).lower() in ("1", "true", "yes"):
        browse_host = "127.0.0.1" if host in ("0.0.0.0", "::") else host
        _open_browser_later(f"http://{browse_host}:{port}")

    if reload_enabled:
        uvicorn.run("app.main:app", host=host, port=port, reload=True)
    elif is_frozen:
        uvicorn.run(app, host=host, port=port, reload=False, log_config=None)
    else:
        uvicorn.run(app, host=host, port=port, reload=False)
