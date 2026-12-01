import io
import socket
import sys
from unittest.mock import patch

import app.config as config
import app.desktop as desktop
import run


def test_ensure_stdio_for_windowed_redirects_none_streams(tmp_path, monkeypatch):
    monkeypatch.setattr(config, "LOGS_DIR", tmp_path / "logs")
    monkeypatch.setattr(sys, "stdout", None)
    monkeypatch.setattr(sys, "stderr", None)

    desktop.ensure_stdio_for_windowed()

    assert sys.stdout is not None
    assert sys.stderr is not None
    assert (tmp_path / "logs" / "desktop.log").exists()
    sys.stdout.close()
    if sys.stderr is not sys.stdout:
        sys.stderr.close()


def test_pick_free_port_falls_back_when_preferred_busy():
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as occupied:
        occupied.bind(("127.0.0.1", 0))
        busy_port = occupied.getsockname()[1]

        chosen = desktop.pick_free_port("127.0.0.1", preferred_port=busy_port)
        assert chosen != busy_port
        assert chosen > 0


def test_should_use_desktop_ui_flags(monkeypatch):
    monkeypatch.delenv("WEB_ONLY", raising=False)
    monkeypatch.delenv("DESKTOP_UI", raising=False)

    assert run._should_use_desktop_ui(["--web"]) is False
    assert run._should_use_desktop_ui(["--desktop"]) is True

    monkeypatch.setenv("WEB_ONLY", "1")
    assert run._should_use_desktop_ui(["--desktop"]) is False
    monkeypatch.delenv("WEB_ONLY", raising=False)

    # Without flags and without PySide6 installed, falls back to web server
    with patch.dict(sys.modules, {"PySide6": None, "PySide6.QtWebEngineWidgets": None}):
        assert run._should_use_desktop_ui([]) is False
