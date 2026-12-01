import json
import os
import re
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Dict, List, Optional, Union
from urllib.parse import urlparse

import app.config as config

_DOMAIN_RE = re.compile(r"^[a-z0-9](?:[a-z0-9.-]*[a-z0-9])?$")

_SAMESITE_MAP = {
    "no_restriction": "None",
    "none": "None",
    "lax": "Lax",
    "strict": "Strict",
}


def normalize_domain(domain: str) -> str:
    """Normalize and validate a domain name to prevent path traversal."""
    raw = (domain or "").strip().lower()
    if not raw or ".." in raw or "\\" in raw:
        raise ValueError(f"Tên miền không hợp lệ: {domain!r}")
    if "://" in raw:
        parsed = urlparse(raw)
        if parsed.scheme not in ("http", "https"):
            raise ValueError(f"Tên miền không hợp lệ: {domain!r}")
        raw = (parsed.hostname or "").lower()
    else:
        if "/" in raw:
            raise ValueError(f"Tên miền không hợp lệ: {domain!r}")
        raw = raw.split(":")[0]
    raw = raw.lstrip(".")
    if not raw or ".." in raw or not _DOMAIN_RE.match(raw):
        raise ValueError(f"Tên miền không hợp lệ: {domain!r}")
    return raw


def _cookies_dir() -> Path:
    d = Path(config.COOKIES_DIR)
    d.mkdir(parents=True, exist_ok=True)
    return d


def _cookie_file(domain: str) -> Path:
    clean = normalize_domain(domain)
    return _cookies_dir() / f"{clean}.json"


def _ua_file(domain: str) -> Path:
    clean = normalize_domain(domain)
    return _cookies_dir() / f"{clean}.ua.txt"


def _normalize_cookie_dict(raw: Dict[str, Any], default_domain: Optional[str] = None) -> Optional[Dict[str, Any]]:
    name = raw.get("name")
    value = raw.get("value")
    if not name or value is None:
        return None

    dom = raw.get("domain") or default_domain or ""
    dom = str(dom).strip()
    if not dom:
        return None

    expires_raw = raw.get("expires", raw.get("expirationDate"))
    expires: Optional[float] = None
    if expires_raw is not None and expires_raw != "":
        try:
            exp_val = float(expires_raw)
            if exp_val > 0:
                expires = exp_val
        except (TypeError, ValueError):
            expires = None

    same_site_raw = str(raw.get("sameSite") or "").strip().lower()
    same_site = _SAMESITE_MAP.get(same_site_raw)

    cookie: Dict[str, Any] = {
        "name": str(name),
        "value": str(value),
        "domain": dom,
        "path": str(raw.get("path") or "/"),
        "httpOnly": bool(raw.get("httpOnly", False)),
        "secure": bool(raw.get("secure", False)),
    }
    if expires is not None:
        cookie["expires"] = expires
    if same_site:
        cookie["sameSite"] = same_site
    return cookie


def _parse_netscape_cookies(text: str, default_domain: Optional[str] = None) -> List[Dict[str, Any]]:
    cookies: List[Dict[str, Any]] = []
    for raw_line in text.splitlines():
        line = raw_line.strip()
        if not line:
            continue
        http_only = False
        if line.startswith("#HttpOnly_"):
            http_only = True
            line = line[len("#HttpOnly_"):]
        elif line.startswith("#"):
            continue

        parts = line.split("\t")
        if len(parts) < 7:
            # Also tolerate whitespace-separated Netscape lines if tabs were normalized
            parts = line.split()
            if len(parts) < 7:
                continue

        dom, _include_subdomains, path, secure_str, exp_str, name = parts[:6]
        value = "\t".join(parts[6:]) if "\t" in raw_line else parts[6]
        cookie = _normalize_cookie_dict(
            {
                "name": name,
                "value": value,
                "domain": dom or default_domain,
                "path": path or "/",
                "secure": secure_str.upper() == "TRUE",
                "httpOnly": http_only,
                "expires": exp_str,
            },
            default_domain=default_domain,
        )
        if cookie:
            cookies.append(cookie)
    return cookies


def parse_cookies(content: str, default_domain: Optional[str] = None) -> List[Dict[str, Any]]:
    """Parse cookies from JSON (EditThisCookie/Playwright list) or Netscape cookies.txt text."""
    text = (content or "").strip()
    if not text:
        raise ValueError("Nội dung cookies trống.")

    clean_default = normalize_domain(default_domain) if default_domain else None

    if text.startswith("[") or text.startswith("{"):
        try:
            parsed = json.loads(text)
        except json.JSONDecodeError as exc:
            raise ValueError(f"JSON cookies không hợp lệ: {exc}") from exc

        items: List[Dict[str, Any]] = []
        if isinstance(parsed, list):
            items = [x for x in parsed if isinstance(x, dict)]
        elif isinstance(parsed, dict):
            if isinstance(parsed.get("cookies"), list):
                items = [x for x in parsed["cookies"] if isinstance(x, dict)]
            else:
                # Simple {name: value} mapping
                for k, v in parsed.items():
                    if isinstance(v, (str, int, float)):
                        items.append({"name": str(k), "value": str(v), "domain": clean_default})

        cookies = [
            c
            for item in items
            if (c := _normalize_cookie_dict(item, default_domain=clean_default)) is not None
        ]
        if not cookies:
            raise ValueError("Không tìm thấy cookie hợp lệ trong JSON.")
        return cookies

    cookies = _parse_netscape_cookies(text, default_domain=clean_default)
    if not cookies:
        raise ValueError("Không nhận diện được định dạng cookies (cần JSON hoặc Netscape cookies.txt).")
    return cookies


def _summarize_expiry(cookies: List[Dict[str, Any]]) -> Optional[str]:
    expirations = [float(c["expires"]) for c in cookies if isinstance(c.get("expires"), (int, float)) and c["expires"] > 0]
    if not expirations:
        return None
    max_exp = max(expirations)
    return datetime.fromtimestamp(max_exp, tz=timezone.utc).isoformat()


def save_cookies(domain: str, content: Union[str, List[Dict[str, Any]]]) -> Dict[str, Any]:
    """Parse and persist cookies for a domain under COOKIES_DIR/<domain>.json."""
    clean_domain = normalize_domain(domain)
    if isinstance(content, str):
        cookies = parse_cookies(content, default_domain=clean_domain)
    elif isinstance(content, list):
        cookies = [
            c
            for item in content
            if isinstance(item, dict)
            and (c := _normalize_cookie_dict(item, default_domain=clean_domain)) is not None
        ]
        if not cookies:
            raise ValueError("Danh sách cookies không có mục hợp lệ.")
    else:
        raise ValueError("Định dạng cookies không được hỗ trợ.")

    dest = _cookie_file(clean_domain)
    part = dest.with_suffix(".json.part")
    payload = json.dumps(cookies, ensure_ascii=False, indent=2)
    part.write_text(payload, encoding="utf-8")
    os.replace(part, dest)

    return {
        "domain": clean_domain,
        "count": len(cookies),
        "expires": _summarize_expiry(cookies),
    }


def list_cookies() -> List[Dict[str, Any]]:
    """List saved cookie domains with metadata only (never cookie values)."""
    results: List[Dict[str, Any]] = []
    cookies_dir = _cookies_dir()
    for path in sorted(cookies_dir.glob("*.json")):
        domain = path.stem
        try:
            raw = json.loads(path.read_text(encoding="utf-8"))
            cookies = raw if isinstance(raw, list) else []
        except Exception:
            cookies = []
        results.append(
            {
                "domain": domain,
                "count": len(cookies),
                "expires": _summarize_expiry(cookies),
            }
        )
    return results


def _find_cookie_file(domain: str) -> Optional[Path]:
    clean = normalize_domain(domain)
    cookies_dir = _cookies_dir()
    exact = cookies_dir / f"{clean}.json"
    if exact.exists():
        return exact
    parts = clean.split(".")
    for i in range(1, len(parts) - 1):
        parent = ".".join(parts[i:])
        candidate = cookies_dir / f"{parent}.json"
        if candidate.exists():
            return candidate
    return None


def load_cookies(domain: str) -> List[Dict[str, Any]]:
    """Load saved cookie dicts for a domain (or matching parent domain)."""
    try:
        path = _find_cookie_file(domain)
    except ValueError:
        return []
    if path is None or not path.exists():
        return []
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
        return data if isinstance(data, list) else []
    except Exception:
        return []


def get_httpx_cookies(domain: str) -> Dict[str, str]:
    """Return {name: value} cookie dict suitable for httpx requests."""
    cookies = load_cookies(domain)
    return {
        str(c["name"]): str(c["value"])
        for c in cookies
        if isinstance(c, dict) and c.get("name") and c.get("value") is not None
    }


def delete_cookies(domain: str) -> bool:
    """Delete saved cookies file for the given domain. Returns True if deleted."""
    path = _cookie_file(domain)
    ua_path = _ua_file(domain)
    if ua_path.exists():
        try:
            ua_path.unlink()
        except OSError:
            pass
    if path.exists():
        path.unlink()
        return True
    return False


def save_domain_user_agent(domain: str, user_agent: str) -> None:
    """Persist the exact browser User-Agent that earned verification cookies for a domain."""
    clean_ua = (user_agent or "").strip()
    if not clean_ua:
        return
    dest = _ua_file(domain)
    part = dest.with_suffix(".ua.txt.part")
    part.write_text(clean_ua, encoding="utf-8")
    os.replace(part, dest)


def load_domain_user_agent(domain: str) -> Optional[str]:
    """Load persisted User-Agent for a domain (or matching parent domain)."""
    try:
        clean = normalize_domain(domain)
    except ValueError:
        return None
    cookies_dir = _cookies_dir()
    candidates = [cookies_dir / f"{clean}.ua.txt"]
    parts = clean.split(".")
    for i in range(1, len(parts) - 1):
        candidates.append(cookies_dir / f"{'.'.join(parts[i:])}.ua.txt")
    for p in candidates:
        if p.exists():
            try:
                val = p.read_text(encoding="utf-8").strip()
                if val:
                    return val
            except Exception:
                pass
    return None
