import asyncio
import importlib.util
import os
import re
import sys
from contextlib import asynccontextmanager
from pathlib import Path
from typing import Any, AsyncIterator, Dict, List, Optional

import app.config as config
from app.config import DEFAULT_USER_AGENT
from app.extractors.base import get_domain_cookies_list, get_domain_user_agent, make_app_error

ANALYTICS_BLOCK_RE = re.compile(
    r"(?:google-analytics\.com|googletagmanager\.com|googlesyndication\.com|"
    r"doubleclick\.net|adservice\.google\.|connect\.facebook\.net|"
    r"hotjar\.com|clarity\.ms|mixpanel\.com|segment\.io|scorecardresearch\.com|"
    r"mc\.yandex\.ru|sentry\.io/api)",
    re.IGNORECASE,
)

AD_NETWORK_BLOCK_RE = re.compile(
    r"(?:/banners-web/|mplmncb\.com|googlesyndication\.com|doubleclick\.net|"
    r"adservice\.google\.|popads\.net|popcash\.net|exoclick\.com|realsrv\.com|"
    r"juicyads\.com|trafficjunky\.|mgid\.com|adsterra\.|hilltopads\.|"
    r"propellerads\.|onclickalgo\.com|adskeeper\.|outbrain\.com|taboola\.com)",
    re.IGNORECASE,
)

BLOCKED_RESOURCE_TYPES = {"font", "media"}
_CHANNEL_ORDER: tuple = ("chrome", "msedge", None)


def _derive_chrome_ua(browser: Any) -> str:
    """Build a non-headless Chrome User-Agent matching the launched Chromium major version."""
    try:
        ver = str(getattr(browser, "version", "") or "").strip()
        major = ver.split(".")[0]
        if major.isdigit() and int(major) >= 100:
            return (
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) "
                f"AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{major}.0.0.0 Safari/537.36"
            )
    except Exception:
        pass
    return DEFAULT_USER_AGENT


def _playwright_browsers_dirs() -> List[Path]:
    dirs: List[Path] = []
    env_path = os.environ.get("PLAYWRIGHT_BROWSERS_PATH", "").strip()
    if env_path and env_path != "0":
        dirs.append(Path(env_path))
    elif env_path == "0":
        spec = importlib.util.find_spec("playwright")
        if spec and spec.origin:
            dirs.append(Path(spec.origin).parent / "driver" / "package" / ".local-browsers")

    if sys.platform.startswith("win"):
        local_app = os.environ.get("LOCALAPPDATA")
        base = Path(local_app) if local_app else (Path.home() / "AppData" / "Local")
        dirs.append(base / "ms-playwright")
    elif sys.platform == "darwin":
        dirs.append(Path.home() / "Library" / "Caches" / "ms-playwright")
    else:
        xdg = os.environ.get("XDG_CACHE_HOME")
        base = Path(xdg) if xdg else (Path.home() / ".cache")
        dirs.append(base / "ms-playwright")
    return dirs


def is_playwright_installed() -> bool:
    """
    Check if Playwright Python package is importable and Chromium binary exists on disk.
    Safe to call synchronously inside an active asyncio event loop.
    """
    if importlib.util.find_spec("playwright") is None:
        return False

    if playwright_pool._browser is not None and playwright_pool._browser.is_connected():
        return True

    for root in _playwright_browsers_dirs():
        if not root.exists():
            continue
        for entry in root.iterdir():
            if not entry.is_dir():
                continue
            name = entry.name.lower()
            if name.startswith("chromium") or name.startswith("chromium_headless_shell"):
                # Verify an actual executable exists inside
                for exe_name in ("chrome.exe", "chrome", "headless_shell.exe", "headless_shell"):
                    if any(entry.rglob(exe_name)):
                        return True
    return False


def _normalize_cookies_for_playwright(raw_cookies: List[Dict[str, Any]], domain: str) -> List[Dict[str, Any]]:
    normalized: List[Dict[str, Any]] = []
    clean_domain = domain.lstrip(".").lower()
    if clean_domain.startswith("www."):
        clean_domain = clean_domain[4:]

    for c in raw_cookies:
        name = c.get("name")
        value = c.get("value")
        if not name or value is None:
            continue

        item: Dict[str, Any] = {
            "name": str(name),
            "value": str(value),
            "domain": str(c.get("domain") or f".{clean_domain}"),
            "path": str(c.get("path") or "/"),
        }

        if "secure" in c:
            item["secure"] = bool(c["secure"])
        if "httpOnly" in c:
            item["httpOnly"] = bool(c["httpOnly"])

        expires = c.get("expires", c.get("expirationDate"))
        if expires is not None:
            try:
                exp_f = float(expires)
                if exp_f > 0:
                    item["expires"] = exp_f
            except (ValueError, TypeError):
                pass

        same_site = str(c.get("sameSite") or "").strip().lower()
        if same_site == "strict":
            item["sameSite"] = "Strict"
        elif same_site == "lax":
            item["sameSite"] = "Lax"
        elif same_site in ("none", "no_restriction"):
            item["sameSite"] = "None"
            item["secure"] = True

        normalized.append(item)
    return normalized


async def _route_filter(route: Any) -> None:
    """Abort unnecessary fonts, media, analytics, and ad-network assets; NEVER block manga images."""
    req = route.request
    rtype = req.resource_type
    if rtype in BLOCKED_RESOURCE_TYPES:
        await route.abort()
        return
    if AD_NETWORK_BLOCK_RE.search(req.url):
        await route.abort()
        return
    if rtype in ("script", "xhr", "fetch", "sub_frame", "other") and ANALYTICS_BLOCK_RE.search(req.url):
        await route.abort()
        return
    await route.continue_()


class PlaywrightPool:
    """
    Lazy shared Chromium pool:
    - Single shared async Chromium browser instance
    - One BrowserContext per domain (loads domain cookies, blocks font/media/analytics)
    - Bounded concurrent pages via page_semaphore
    """

    def __init__(self, max_pages: int = 2):
        self._max_pages = max(1, max_pages)
        self.page_semaphore = asyncio.Semaphore(self._max_pages)
        self._lock = asyncio.Lock()
        self._playwright: Any = None
        self._browser: Any = None
        self._contexts: Dict[str, Any] = {}
        self._context_cookies_loaded: Dict[str, int] = {}

    def set_max_pages(self, max_pages: int) -> None:
        new_val = max(1, int(max_pages))
        if new_val != self._max_pages:
            self._max_pages = new_val
            self.page_semaphore = asyncio.Semaphore(new_val)

    @staticmethod
    def is_installed() -> bool:
        return is_playwright_installed()

    async def _ensure_browser(self) -> Any:
        if self._browser is not None and self._browser.is_connected():
            return self._browser

        async with self._lock:
            if self._browser is not None and self._browser.is_connected():
                return self._browser

            try:
                from playwright.async_api import async_playwright
            except ImportError as exc:
                raise make_app_error(
                    code="BROWSER_MISSING",
                    message="Chưa cài đặt Playwright hoặc Chromium.",
                    hint="Cài đặt bằng lệnh: pip install playwright && playwright install chromium",
                    http_status=503,
                ) from exc

            try:
                if self._playwright is None:
                    self._playwright = await async_playwright().start()
                last_exc: Optional[Exception] = None
                for ch in _CHANNEL_ORDER:
                    launch_kwargs: Dict[str, Any] = {
                        "headless": True,
                        "ignore_default_args": ["--enable-automation"],
                        "args": [
                            "--disable-blink-features=AutomationControlled",
                            "--no-sandbox",
                            "--disable-dev-shm-usage",
                        ],
                    }
                    if ch is not None:
                        launch_kwargs["channel"] = ch
                    try:
                        self._browser = await self._playwright.chromium.launch(**launch_kwargs)
                        break
                    except Exception as exc:
                        last_exc = exc
                if self._browser is None:
                    assert last_exc is not None
                    raise last_exc
            except Exception as exc:
                msg = str(exc)
                if "executable" in msg.lower() or "playwright install" in msg.lower() or "browser" in msg.lower():
                    raise make_app_error(
                        code="BROWSER_MISSING",
                        message="Thiếu trình duyệt Chromium cho Playwright.",
                        hint="Chạy lệnh: playwright install chromium",
                        http_status=503,
                    ) from exc
                raise make_app_error(
                    code="BROWSER_MISSING",
                    message=f"Không thể khởi chạy Chromium: {msg}",
                    hint="Kiểm tra cài đặt Playwright bằng: playwright install chromium",
                    http_status=503,
                ) from exc

            return self._browser

    @staticmethod
    def _canonical_domain(domain: str) -> str:
        d = (domain or "").strip().lower()
        if ":" in d:
            d = d.split(":", 1)[0]
        if d.startswith("www."):
            d = d[4:]
        return d or "default"

    async def get_context(self, domain: str) -> Any:
        browser = await self._ensure_browser()
        key = self._canonical_domain(domain)

        ctx = self._contexts.get(key)
        if ctx is None:
            context_ua = get_domain_user_agent(key)
            if not context_ua and domain and domain.lower() != key:
                context_ua = get_domain_user_agent(domain.lower())
            if not context_ua:
                context_ua = _derive_chrome_ua(browser)
            ctx = await browser.new_context(
                user_agent=context_ua,
                viewport={"width": 1280, "height": 1800},
                locale="en-US",
                ignore_https_errors=True,
            )
            await ctx.route("**/*", _route_filter)
            self._contexts[key] = ctx

        # Load/refresh domain cookies if present
        raw_cookies = get_domain_cookies_list(key)
        if not raw_cookies and domain and domain.lower() != key:
            raw_cookies = get_domain_cookies_list(domain.lower())
        if raw_cookies:
            pw_cookies = _normalize_cookies_for_playwright(raw_cookies, key)
            if pw_cookies:
                try:
                    await ctx.add_cookies(pw_cookies)
                except Exception:
                    pass

        return ctx

    @asynccontextmanager
    async def acquire_page(self, domain: str) -> AsyncIterator[Any]:
        async with self.page_semaphore:
            ctx = await self.get_context(domain)
            page = await ctx.new_page()
            page.set_default_timeout(30000)
            try:
                yield page
            finally:
                try:
                    await page.close()
                except Exception:
                    pass

    async def invalidate_context(self, domain: str) -> None:
        key = self._canonical_domain(domain)
        ctx = self._contexts.pop(key, None)
        if ctx is not None:
            try:
                await ctx.close()
            except Exception:
                pass

    async def close(self) -> None:
        for ctx in list(self._contexts.values()):
            try:
                await ctx.close()
            except Exception:
                pass
        self._contexts.clear()

        if self._browser is not None:
            try:
                await self._browser.close()
            except Exception:
                pass
            self._browser = None

        if self._playwright is not None:
            try:
                await self._playwright.stop()
            except Exception:
                pass
            self._playwright = None


playwright_pool = PlaywrightPool()

_verify_cancel_event: Optional[asyncio.Event] = None


def cancel_interactive_verification() -> bool:
    """Signal any active interactive browser verification session to stop."""
    if _verify_cancel_event is not None:
        _verify_cancel_event.set()
        return True
    return False


def _has_cloudflare_marker(html: str, title: str = "", url: str = "") -> bool:
    if not html:
        return True
    lower = html.lower()
    lower_title = (title or "").lower()
    lower_url = (url or "").lower()
    if "just a moment" in lower_title or "attention required!" in lower_title:
        return True
    if "__cf_chl_" in lower_url:
        return True
    markers = (
        "just a moment",
        "cf-chl",
        "challenge-platform",
        "cf_chl_opt",
        "checking your browser before accessing",
        "enable javascript and cookies to continue",
        "attention required! | cloudflare",
    )
    return any(m in lower for m in markers)


async def open_interactive_verification(url: str, timeout_sec: int = 180) -> Dict[str, Any]:
    """
    Open a small visible Chromium/Chrome window (headless=False) with native
    User-Agent and persistent browser profile so the user can manually complete
    Cloudflare verification without UA/Sec-CH-UA or automation-hook mismatch loops,
    then capture and save cookies + exact User-Agent for the domain.
    """
    global _verify_cancel_event

    if sys.platform.startswith("linux") and not (os.environ.get("DISPLAY") or os.environ.get("WAYLAND_DISPLAY")):
        raise make_app_error(
            code="GUI_UNAVAILABLE",
            message="Môi trường Linux hiện tại không có màn hình GUI ($DISPLAY).",
            hint="Hãy dán hoặc tải lên file cookies thủ công trong Cài đặt -> Quản lý Cookies.",
            http_status=400,
        )

    try:
        from playwright.async_api import async_playwright
    except ImportError as exc:
        raise make_app_error(
            code="BROWSER_MISSING",
            message="Chưa cài đặt Playwright hoặc Chromium.",
            hint="Cài đặt bằng lệnh: pip install playwright && playwright install chromium",
            http_status=503,
        ) from exc

    from urllib.parse import urlparse
    import importlib

    domain = PlaywrightPool._canonical_domain(urlparse(url).netloc)
    _verify_cancel_event = asyncio.Event()

    pw = None
    browser = None
    ctx = None
    profile_dir = Path(config.DATA_DIR) / "browser_profile" / "interactive"
    profile_dir.mkdir(parents=True, exist_ok=True)
    common_args = [
        "--disable-blink-features=AutomationControlled",
        "--window-size=620,760",
        "--no-first-run",
        "--no-default-browser-check",
        "--no-sandbox",
    ]

    try:
        pw = await async_playwright().start()
        last_exc: Optional[Exception] = None

        # Prefer persistent profile with real Chrome/Edge -> bundled Chromium so
        # Turnstile sees real plugins, matching UA + Sec-CH-UA, and persistent storage.
        for ch in _CHANNEL_ORDER:
            p_kwargs: Dict[str, Any] = {
                "headless": False,
                "ignore_default_args": ["--enable-automation"],
                "args": common_args,
                "viewport": {"width": 600, "height": 720},
                "ignore_https_errors": True,
            }
            if ch is not None:
                p_kwargs["channel"] = ch
            try:
                ctx = await pw.chromium.launch_persistent_context(str(profile_dir), **p_kwargs)
                break
            except Exception as exc:
                last_exc = exc
                ctx = None

        # Fallback to non-persistent launch if persistent profile is locked/unavailable
        if ctx is None:
            for ch in _CHANNEL_ORDER:
                l_kwargs: Dict[str, Any] = {
                    "headless": False,
                    "ignore_default_args": ["--enable-automation"],
                    "args": common_args,
                }
                if ch is not None:
                    l_kwargs["channel"] = ch
                try:
                    browser = await pw.chromium.launch(**l_kwargs)
                    ctx = await browser.new_context(
                        viewport={"width": 600, "height": 720},
                        ignore_https_errors=True,
                    )
                    break
                except Exception as exc:
                    last_exc = exc
                    browser = None
                    ctx = None

        if ctx is None:
            raise make_app_error(
                code="BROWSER_MISSING",
                message=f"Không thể mở cửa sổ trình duyệt: {last_exc}",
                hint="Chạy lệnh: playwright install chromium rồi thử lại.",
                http_status=503,
            )

        # Drop stale cf_clearance/bm cookies for this domain before challenge, while
        # preserving any non-CF login/session cookies the user previously saved.
        try:
            await ctx.clear_cookies(domain=domain)
        except Exception:
            pass
        raw_cookies = [
            c
            for c in get_domain_cookies_list(domain)
            if str(c.get("name") or "") not in ("cf_clearance", "__cf_bm")
        ]
        if raw_cookies:
            pw_cookies = _normalize_cookies_for_playwright(raw_cookies, domain)
            if pw_cookies:
                try:
                    await ctx.add_cookies(pw_cookies)
                except Exception:
                    pass

        page = ctx.pages[0] if ctx.pages else await ctx.new_page()
        last_cookies: List[Dict[str, Any]] = []
        verified_ua = ""
        closed_by_user = False

        def _on_close(*_args: Any) -> None:
            nonlocal closed_by_user
            closed_by_user = True

        page.on("close", _on_close)

        try:
            await page.goto(url, wait_until="domcontentloaded", timeout=35000)
        except Exception:
            # Even if initial navigation times out on challenge redirect, keep polling window
            pass

        try:
            verified_ua = str(await page.evaluate("() => navigator.userAgent") or "").strip()
        except Exception:
            pass

        deadline = asyncio.get_running_loop().time() + timeout_sec
        verified = False

        while asyncio.get_running_loop().time() < deadline:
            if _verify_cancel_event.is_set():
                raise make_app_error(code="VERIFICATION_CANCELLED")

            try:
                last_cookies = await ctx.cookies()
            except Exception:
                pass

            if closed_by_user or page.is_closed():
                break

            try:
                html = await page.content()
                title = await page.title()
                cur_url = page.url or ""
                if not _has_cloudflare_marker(html, title=title, url=cur_url) and len(html) > 500:
                    # Settle window briefly and re-check so mid-redirect re-challenges are NOT treated as done
                    await asyncio.sleep(1.5)
                    if closed_by_user or page.is_closed():
                        break
                    html2 = await page.content()
                    title2 = await page.title()
                    cur_url2 = page.url or ""
                    if not _has_cloudflare_marker(html2, title=title2, url=cur_url2) and len(html2) > 500:
                        last_cookies = await ctx.cookies()
                        try:
                            ua_now = str(await page.evaluate("() => navigator.userAgent") or "").strip()
                            if ua_now:
                                verified_ua = ua_now
                        except Exception:
                            pass
                        verified = True
                        break
            except Exception:
                pass

            await asyncio.sleep(0.8)

        # Save cookies if verified OR user closed after receiving cf_clearance
        has_cf_clearance = any(c.get("name") == "cf_clearance" for c in last_cookies)
        if not verified and not has_cf_clearance:
            if closed_by_user:
                raise make_app_error(
                    code="VERIFICATION_CANCELLED",
                    message="Cửa sổ xác minh đã bị đóng trước khi hoàn tất.",
                    hint="Mở lại trình duyệt xác minh và chờ trang tải xong nội dung trước khi đóng.",
                    http_status=499,
                )
            raise make_app_error(
                code="CLOUDFLARE_CHALLENGE",
                message=f"Hết thời gian chờ xác minh Cloudflare cho {domain}.",
                hint="Thử mở lại trình duyệt xác minh hoặc dán cookies thủ công trong Cài đặt.",
                http_status=408,
            )

        cookies_mod = importlib.import_module("app.services.cookies")
        res = cookies_mod.save_cookies(domain, last_cookies)
        if verified_ua:
            cookies_mod.save_domain_user_agent(domain, verified_ua)
        await playwright_pool.invalidate_context(domain)
        return {"ok": True, "domain": res["domain"], "count": res["count"], "user_agent": verified_ua}

    finally:
        _verify_cancel_event = None
        if ctx is not None and browser is None:
            try:
                await ctx.close()
            except Exception:
                pass
        if browser is not None:
            try:
                await browser.close()
            except Exception:
                pass
        if pw is not None:
            try:
                await pw.stop()
            except Exception:
                pass
