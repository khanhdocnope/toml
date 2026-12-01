import json
import pytest

import app.config as config
from app.services import cookies


def test_parse_cookies_json_and_netscape():
    # 1. JSON array (EditThisCookie / Playwright format)
    json_list = json.dumps([
        {
            "name": "cf_clearance",
            "value": "secret-cf-token",
            "domain": ".example.test",
            "path": "/",
            "expirationDate": 1893456000,
            "httpOnly": True,
            "secure": True,
            "sameSite": "no_restriction",
        }
    ])
    parsed_json = cookies.parse_cookies(json_list)
    assert len(parsed_json) == 1
    assert parsed_json[0]["name"] == "cf_clearance"
    assert parsed_json[0]["value"] == "secret-cf-token"
    assert parsed_json[0]["sameSite"] == "None"
    assert parsed_json[0]["httpOnly"] is True

    # 2. Netscape cookies.txt including #HttpOnly_
    netscape_txt = "\n".join([
        "# Netscape HTTP Cookie File",
        ".example.test\tTRUE\t/\tTRUE\t1893456000\tsession_id\tabc123xyz",
        "#HttpOnly_sub.example.test\tFALSE\t/\tFALSE\t1893456000\tauth\thidden_val",
    ])
    parsed_ns = cookies.parse_cookies(netscape_txt)
    assert len(parsed_ns) == 2
    assert parsed_ns[0]["name"] == "session_id"
    assert parsed_ns[0]["value"] == "abc123xyz"
    assert parsed_ns[0]["secure"] is True
    assert parsed_ns[1]["httpOnly"] is True
    assert parsed_ns[1]["name"] == "auth"


def test_save_list_load_delete_and_secret_hiding(tmp_path, monkeypatch):
    monkeypatch.setattr(config, "COOKIES_DIR", tmp_path / "cookies")

    saved = cookies.save_cookies(
        "https://www.Example.Test/manga/1",
        json.dumps([
            {"name": "secret_cookie", "value": "TOP_SECRET_VALUE_999", "expires": 1893456000},
            {"name": "prefs", "value": "dark", "expires": 1893456000},
        ]),
    )
    assert saved["domain"] == "www.example.test"
    assert saved["count"] == 2
    assert saved["expires"] is not None

    # list_cookies NEVER leaks cookie values
    listed = cookies.list_cookies()
    assert len(listed) == 1
    assert listed[0]["domain"] == "www.example.test"
    assert listed[0]["count"] == 2
    assert "TOP_SECRET_VALUE_999" not in json.dumps(listed)
    assert set(listed[0].keys()) == {"domain", "count", "expires"}

    # load_cookies & get_httpx_cookies (also test parent domain match)
    cookies.save_cookies("parent.test", json.dumps([{"name": "sid", "value": "parent_val"}]))
    sub_loaded = cookies.load_cookies("cdn.parent.test")
    assert len(sub_loaded) == 1 and sub_loaded[0]["name"] == "sid"
    assert cookies.get_httpx_cookies("cdn.parent.test") == {"sid": "parent_val"}

    # delete_cookies
    assert cookies.delete_cookies("www.example.test") is True
    assert cookies.load_cookies("www.example.test") == []
    assert cookies.delete_cookies("www.example.test") is False


def test_normalize_domain_blocks_path_traversal():
    assert cookies.normalize_domain("https://Sub.Domain.Test:8443/path") == "sub.domain.test"
    for bad in ("../etc/passwd", "..\\windows", "", "foo/../../bar"):
        with pytest.raises(ValueError):
            cookies.normalize_domain(bad)


def test_domain_user_agent_persistence_and_cf_marker(tmp_path, monkeypatch):
    from app.extractors.browser import _has_cloudflare_marker

    monkeypatch.setattr(config, "COOKIES_DIR", tmp_path / "cookies")

    cookies.save_cookies("example.test", json.dumps([{"name": "cf_clearance", "value": "tok"}]))
    cookies.save_domain_user_agent("example.test", "Mozilla/5.0 Chrome/158.0.0.0 Safari/537.36")

    assert cookies.load_domain_user_agent("example.test") == "Mozilla/5.0 Chrome/158.0.0.0 Safari/537.36"
    assert cookies.load_domain_user_agent("i.example.test") == "Mozilla/5.0 Chrome/158.0.0.0 Safari/537.36"
    assert len(cookies.list_cookies()) == 1  # .ua.txt must not appear as cookie file

    assert cookies.delete_cookies("example.test") is True
    assert cookies.load_domain_user_agent("example.test") is None

    assert _has_cloudflare_marker("<html><head><title>Just a moment...</title></head><body>ok</body></html>") is True
    assert _has_cloudflare_marker("<html><body>normal gallery content</body></html>", title="Gallery", url="https://example.test/g/1/?__cf_chl_rt_tk=abc") is True
    assert _has_cloudflare_marker("<html><body>normal gallery content</body></html>", title="Gallery", url="https://example.test/g/1/") is False
