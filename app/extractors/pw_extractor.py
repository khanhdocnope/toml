import asyncio
import posixpath
import re
from typing import Any, Dict, List, Optional, Tuple
from urllib.parse import urljoin, urlparse

from bs4 import BeautifulSoup

from app.config import DEFAULT_USER_AGENT
from app.extractors.base import get_domain_user_agent, make_app_error
from app.extractors.browser import playwright_pool
from app.extractors.candidates import (
    NEGATIVE_KEYWORD_RE,
    derive_gallery_image_urls,
    detect_paged_gallery,
    detect_reading_mode,
    extract_gallery_thumbnail_extensions,
    extract_image_candidates,
    extract_paged_gallery_candidates,
    filter_repeated_warning_images,
    is_banner_aspect_ratio,
)

CLOUDFLARE_MARKERS = (
    "just a moment",
    "cf-chl",
    "challenge-platform",
    "cf_chl_opt",
    "checking your browser before accessing",
    "enable javascript and cookies to continue",
)

MIN_INTERCEPTED_IMAGE_BYTES = 50 * 1024  # 50 KB

LOAD_MORE_SELECTORS = [
    "button:has-text('Xem thêm')",
    "a:has-text('Xem thêm')",
    "button:has-text('Load More')",
    "a:has-text('Load More')",
    "button:has-text('Show More')",
    "a:has-text('Show More')",
    "button:has-text('Show All')",
    "a:has-text('Show All')",
    ".load-more",
    ".btn-load-more",
    "#load-more",
    ".show-more-chapters",
    ".btn-show-more",
]

NEXT_PAGE_SELECTORS = [
    "a[rel='next']",
    "a.next-page",
    "button.next-page",
    ".btn-next",
    "a.next_page",
    ".nav-next a",
    "button[aria-label*='Next' i]",
    "a[aria-label*='Next' i]",
    "button:has-text('Next')",
    "a:has-text('Next Page')",
    "a:has-text('Trang sau')",
]


def is_cloudflare_challenge(html: str, status_code: int = 200) -> bool:
    """Detect Cloudflare interstitial / JS challenge pages."""
    if not html:
        return False
    lower = html.lower()
    if any(marker in lower for marker in CLOUDFLARE_MARKERS):
        return True
    if status_code in (403, 503) and ("cloudflare" in lower or "cf-ray" in lower):
        return True
    return False


def _raise_cloudflare(domain: str) -> None:
    raise make_app_error(
        code="CLOUDFLARE_CHALLENGE",
        message=f"Trang {domain} yêu cầu xác minh Cloudflare.",
        hint="Mở Cài đặt -> Cookies, thêm hoặc cập nhật cookies cho domain này rồi thử lại.",
        http_status=403,
    )


def _extract_numeric_name(url: str) -> Optional[int]:
    stem, _ = posixpath.splitext(posixpath.basename(urlparse(url).path))
    m = re.search(r"(\d+)$", stem)
    if m:
        try:
            return int(m.group(1))
        except ValueError:
            return None
    return None


def _order_intercepted_urls(urls: List[str]) -> List[str]:
    """Sort intercepted image URLs by numeric filename if most are numeric, else preserve arrival order."""
    deduped: List[str] = []
    seen = set()
    for u in urls:
        if u not in seen:
            seen.add(u)
            deduped.append(u)

    if len(deduped) < 2:
        return deduped

    nums = [_extract_numeric_name(u) for u in deduped]
    numeric_count = sum(1 for n in nums if n is not None)
    if numeric_count >= len(deduped) * 0.7:
        indexed = list(enumerate(deduped))
        indexed.sort(key=lambda pair: (_extract_numeric_name(pair[1]) or 10**9, pair[0]))
        return [u for _, u in indexed]
    return deduped


async def _scroll_lazy_load(page: Any, max_steps: int = 200, step_delay_ms: int = 380) -> None:
    """Scroll down in ~1 viewport increments to trigger lazy-loaded images."""
    unchanged = 0
    prev_height = -1

    for _ in range(max_steps):
        metrics = await page.evaluate(
            """() => {
                const h = Math.max(
                    document.body ? document.body.scrollHeight : 0,
                    document.documentElement ? document.documentElement.scrollHeight : 0
                );
                const vh = window.innerHeight || 900;
                const y = window.scrollY || window.pageYOffset || 0;
                window.scrollBy(0, vh);
                return { h, vh, y };
            }"""
        )
        await page.wait_for_timeout(step_delay_ms)

        new_height = await page.evaluate(
            """() => Math.max(
                document.body ? document.body.scrollHeight : 0,
                document.documentElement ? document.documentElement.scrollHeight : 0
            )"""
        )
        at_bottom = (metrics["y"] + metrics["vh"]) >= (new_height - 5)

        if new_height == prev_height and at_bottom:
            unchanged += 1
            if unchanged >= 3:
                break
        else:
            unchanged = 0
        prev_height = new_height

    # Scroll back to top briefly so sticky headers/readers settle
    try:
        await page.evaluate("window.scrollTo(0, 0)")
    except Exception:
        pass


async def _collect_rendered_image_info(
    page: Any,
    urls: List[str],
    base_url: str,
) -> Tuple[List[Tuple[int, int]], set, str]:
    """
    Inspect live DOM <img> elements to return rendered (width, height) pairs for reading_mode
    detection, a set of blocked banner/ad image URLs, and the largest non-ad image URL.
    """
    if not urls:
        return [], set(), ""
    try:
        base_host = urlparse(base_url).netloc.lower().removeprefix("www.")
        info = await page.evaluate(
            """(arg) => {
                const set = new Set(arg.targetUrls);
                const baseHost = arg.baseHost || '';
                const dims = [];
                const blocked = [];
                const imgExtRe = /\\.(?:jpe?g|png|webp|avif|gif)(?:\\?|$)/i;
                const negRe = /(?:^|[^a-z0-9])(banner|ads?|advert|catfish|sponsor|popup|floating|quang[-_]?cao)(?:[^a-z0-9]|$)/i;
                for (const img of document.querySelectorAll('img')) {
                    const src = img.currentSrc || img.src || img.getAttribute('data-src') || '';
                    if (!src) continue;
                    const w = img.naturalWidth || img.clientWidth || 0;
                    const h = img.naturalHeight || img.clientHeight || 0;
                    let isAd = false;
                    const anchor = img.closest('a[href]');
                    if (anchor) {
                        const href = (anchor.getAttribute('href') || '').trim();
                        if (href && !href.startsWith('#') && !href.startsWith('javascript:')) {
                            try {
                                const u = new URL(href, location.href);
                                const hHost = u.hostname.toLowerCase().replace(/^www\\./, '');
                                if (baseHost && hHost && hHost !== baseHost && !imgExtRe.test(u.pathname)) {
                                    isAd = true;
                                }
                            } catch (e) {}
                        }
                    }
                    let ancText = '';
                    let cur = img.parentElement;
                    for (let i = 0; i < 4 && cur; i++) {
                        ancText += ' ' + (cur.className || '') + ' ' + (cur.id || '');
                        cur = cur.parentElement;
                    }
                    if (negRe.test(ancText)) isAd = true;
                    if (isAd) blocked.push(src);
                    if (set.has(src) || w >= 120) {
                        if (w > 0 && h > 0) {
                            dims.push([src, w, h, set.has(src) || w >= 250]);
                        }
                    }
                }
                return { dims, blocked };
            }""",
            {"targetUrls": urls, "baseHost": base_host},
        )
        valid_dims: List[Tuple[int, int]] = []
        blocked_urls = set(info.get("blocked") or [])
        largest_image_url = ""
        largest_area = 0
        for src, w_raw, h_raw, include_for_mode in info.get("dims") or []:
            w, h = int(w_raw), int(h_raw)
            if is_banner_aspect_ratio(w, h):
                blocked_urls.add(src)
                continue
            if include_for_mode:
                valid_dims.append((w, h))
            if src not in blocked_urls and w >= 120 and h >= 150:
                area = w * h
                if area > largest_area:
                    largest_area = area
                    largest_image_url = src
        return valid_dims, blocked_urls, largest_image_url
    except Exception:
        return [], set(), ""


async def _try_paged_navigation(page: Any, initial_pages: List[str], base_url: str, max_turns: int = 300) -> List[str]:
    """Follow Next button / ArrowRight for single-page (paged) readers, stripping repeated warning images."""
    per_page_lists: List[List[str]] = [list(initial_pages)] if initial_pages else []
    seen_last_set = set(initial_pages)
    no_new_streak = 0

    for _ in range(max_turns):
        clicked = False
        for sel in NEXT_PAGE_SELECTORS:
            try:
                loc = page.locator(sel).first
                if await loc.count() > 0 and await loc.is_visible():
                    disabled = await loc.get_attribute("disabled")
                    cls = (await loc.get_attribute("class") or "").lower()
                    if disabled is not None or "disabled" in cls:
                        continue
                    await loc.click(timeout=3000)
                    clicked = True
                    break
            except Exception:
                continue

        if not clicked:
            try:
                await page.keyboard.press("ArrowRight")
            except Exception:
                break

        await page.wait_for_timeout(450)
        html = await page.content()
        res = extract_image_candidates(html, page.url or base_url)
        page_imgs = res["pages"]
        new_unique = [u for u in page_imgs if u not in seen_last_set]
        if page_imgs:
            per_page_lists.append(page_imgs)

        if not new_unique:
            no_new_streak += 1
            if no_new_streak >= 3:
                break
        else:
            seen_last_set.update(new_unique)
            no_new_streak = 0

    return filter_repeated_warning_images(per_page_lists)


async def _fetch_gallery_pages_via_context(
    page: Any,
    page_urls: List[str],
    referer: str,
    gallery_url: Optional[str] = None,
    overview_soup: Optional[BeautifulSoup] = None,
) -> Tuple[List[str], bool, bool]:
    """Fetch paginated gallery URLs via Playwright's verified browser context session."""
    sem = asyncio.Semaphore(3)
    per_page_results: List[List[str]] = [[] for _ in page_urls]
    blocked = False
    domain = urlparse(referer).netloc
    headers = {
        "User-Agent": get_domain_user_agent(domain) or DEFAULT_USER_AGENT,
        "Referer": referer,
        "Accept": "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
    }

    async def fetch_one(idx: int, p_url: str) -> None:
        nonlocal blocked
        async with sem:
            if blocked:
                return
            try:
                resp = await page.context.request.get(p_url, headers=headers, timeout=25000)
                text = await resp.text()
                if resp.status in (403, 503) or is_cloudflare_challenge(text, resp.status):
                    blocked = True
                    return
                if resp.ok:
                    pages = extract_paged_gallery_candidates(text, resp.url or p_url)
                    if pages:
                        per_page_results[idx] = pages
            except Exception:
                pass

    if len(page_urls) >= 3:
        ext_map: Dict[int, str] = {}
        if overview_soup is not None and gallery_url:
            ext_map = extract_gallery_thumbnail_extensions(overview_soup, gallery_url)

        async def _fetch_ov() -> None:
            nonlocal ext_map
            if overview_soup is None and gallery_url:
                try:
                    ov_resp = await page.context.request.get(gallery_url, headers=headers, timeout=25000)
                    if ov_resp.ok:
                        ov_text = await ov_resp.text()
                        if not is_cloudflare_challenge(ov_text, ov_resp.status):
                            ext_map = extract_gallery_thumbnail_extensions(
                                BeautifulSoup(ov_text, "html.parser"),
                                ov_resp.url or gallery_url,
                            )
                except Exception:
                    pass

        await asyncio.gather(fetch_one(0, page_urls[0]), fetch_one(1, page_urls[1]), _fetch_ov())
        if blocked:
            return [], True, False

        derived = derive_gallery_image_urls(
            per_page_results[0],
            per_page_results[1],
            len(page_urls),
            ext_map=ext_map,
        )
        if derived:
            return derived, False, True

        await asyncio.gather(*(fetch_one(i, u) for i, u in enumerate(page_urls[2:], start=2)))
    else:
        await asyncio.gather(*(fetch_one(i, u) for i, u in enumerate(page_urls)))

    return filter_repeated_warning_images(per_page_results), blocked, False


async def _extract_canvas_fallback(page: Any) -> List[str]:
    """Extract large <canvas> elements via canvas.toDataURL() as a last resort."""
    try:
        data_urls = await page.evaluate(
            """() => {
                const out = [];
                for (const canvas of document.querySelectorAll('canvas')) {
                    if (canvas.width >= 300 && canvas.height >= 300) {
                        try {
                            const url = canvas.toDataURL('image/png');
                            if (url && url.startsWith('data:image/')) {
                                out.push(url);
                            }
                        } catch (e) {
                            // Cross-origin tainted canvas cannot be exported
                        }
                    }
                }
                return out;
            }"""
        )
        return [u for u in (data_urls or []) if isinstance(u, str) and u.startswith("data:image/")]
    except Exception:
        return []


async def extract_chapter_via_playwright(url: str) -> Dict[str, Any]:
    """
    Tier 1 Playwright chapter extractor:
    1. Network interception (image/* > 50KB)
    2. Scroll lazy-load + DOM candidates.py extraction
    3. Paged reader next-button traversal
    4. Canvas toDataURL() fallback
    """
    domain = urlparse(url).netloc
    intercepted: List[str] = []
    intercepted_seen = set()

    async with playwright_pool.acquire_page(domain) as page:
        async def on_response(response: Any) -> None:
            try:
                headers = response.headers or {}
                ctype = (headers.get("content-type") or "").lower()
                if not ctype.startswith("image/"):
                    return
                if "svg" in ctype:
                    return
                img_url = response.url
                if NEGATIVE_KEYWORD_RE.search(img_url):
                    return
                size = 0
                cl = headers.get("content-length")
                if cl and cl.isdigit():
                    size = int(cl)
                else:
                    try:
                        body = await response.body()
                        size = len(body)
                    except Exception:
                        size = 0
                if size > MIN_INTERCEPTED_IMAGE_BYTES and img_url not in intercepted_seen:
                    intercepted_seen.add(img_url)
                    intercepted.append(img_url)
            except Exception:
                pass

        page.on("response", on_response)

        try:
            resp = await page.goto(url, wait_until="domcontentloaded", timeout=35000)
            status_code = resp.status if resp else 200
        except Exception as exc:
            raise make_app_error(
                code="NETWORK",
                message=f"Không thể tải trang bằng trình duyệt: {exc}",
                hint="Kiểm tra kết nối mạng hoặc URL.",
                http_status=502,
            ) from exc

        # Give client-side JS a moment to hydrate
        await page.wait_for_timeout(1200)
        initial_html = await page.content()
        if is_cloudflare_challenge(initial_html, status_code):
            # Brief wait in case auto-challenge passes immediately with saved cookies
            await page.wait_for_timeout(2500)
            initial_html = await page.content()
            if is_cloudflare_challenge(initial_html, status_code):
                _raise_cloudflare(domain)

        # Strategy 2: Check for paginated 1-image-per-URL gallery first (fast context.request fan-out)
        final_url = page.url or url
        initial_soup = BeautifulSoup(initial_html, "html.parser")
        gallery_info = detect_paged_gallery(initial_soup, final_url)
        if gallery_info and gallery_info.get("page_urls"):
            gallery_pages, sub_blocked, is_derived = await _fetch_gallery_pages_via_context(
                page,
                gallery_info["page_urls"],
                final_url,
                gallery_url=gallery_info.get("gallery_url"),
                overview_soup=initial_soup if gallery_info.get("is_overview") else None,
            )
            if sub_blocked and not gallery_pages:
                _raise_cloudflare(domain)
            if gallery_pages:
                title = ""
                h1 = initial_soup.find("h1")
                if h1 and h1.get_text(strip=True):
                    title = h1.get_text(strip=True)
                elif initial_soup.title and initial_soup.title.string:
                    title = initial_soup.title.string.strip()
                return {
                    "pages": gallery_pages,
                    "confidence": 0.9,
                    "reading_mode": "paged",
                    "title": title,
                    "final_url": final_url,
                    "mode": "playwright",
                    "derived_gallery": is_derived,
                }
            if gallery_info.get("is_overview"):
                raise make_app_error(
                    code="NO_IMAGES",
                    message=f"Không thể lấy ảnh từ các trang con của gallery {final_url}.",
                    hint="Thử xác minh Cloudflare lại hoặc kiểm tra cookies của trang.",
                    http_status=422,
                )

        # Strategy 2b: Scroll lazy-load + DOM scan
        await _scroll_lazy_load(page)
        final_url = page.url or url
        html_after_scroll = await page.content()
        dom_res = extract_image_candidates(html_after_scroll, final_url)

        pages = list(dom_res["pages"])
        confidence = float(dom_res["confidence"])
        reading_mode = dom_res["reading_mode"]

        # Check rendered dimensions & live DOM ad-banner rules
        all_check_urls = list(dict.fromkeys(pages + intercepted))
        dims, blocked_banner_urls, largest_image_url = await _collect_rendered_image_info(page, all_check_urls, final_url)
        if blocked_banner_urls:
            pages = [u for u in pages if u not in blocked_banner_urls]
            intercepted = [u for u in intercepted if u not in blocked_banner_urls]

        soup = BeautifulSoup(html_after_scroll, "html.parser")
        if dims:
            reading_mode = detect_reading_mode(soup, pages, image_dimensions=dims)

        # Prefer network interception if DOM yielded < 3 or low confidence while network captured >= 3 large images
        if (len(pages) < 3 or confidence < 0.5) and len(intercepted) >= 3:
            pages = _order_intercepted_urls(intercepted)
            confidence = 0.8 if len(pages) >= 5 else 0.7
            if reading_mode == "unknown":
                reading_mode = "vertical"

        # Strategy 3: Paged reader fallback when still <= 2 pages
        if len(pages) <= 2:
            paged_urls = await _try_paged_navigation(page, pages, final_url)
            if len(paged_urls) > len(pages):
                pages = paged_urls
                reading_mode = "paged"
                confidence = max(confidence, 0.75 if len(pages) >= 3 else 0.5)

        # Strategy 4: Canvas fallback
        if not pages:
            canvas_urls = await _extract_canvas_fallback(page)
            if canvas_urls:
                pages = canvas_urls
                confidence = 0.7 if len(pages) >= 3 else 0.4
                if reading_mode == "unknown":
                    reading_mode = "vertical" if len(pages) >= 3 else "paged"

        title = ""
        h1 = soup.find("h1")
        if h1 and h1.get_text(strip=True):
            title = h1.get_text(strip=True)
        elif soup.title and soup.title.string:
            title = soup.title.string.strip()

        return {
            "pages": pages,
            "confidence": confidence,
            "reading_mode": reading_mode,
            "title": title,
            "final_url": final_url,
            "mode": "playwright",
            "largest_image_url": largest_image_url,
        }


async def fetch_series_html_via_playwright(url: str, max_clicks: int = 10) -> Tuple[str, str]:
    """
    Fetch a series/chapter-list page via Playwright, clicking 'load more / xem thêm'
    buttons and scrolling so JS-loaded chapters appear in the DOM.
    """
    domain = urlparse(url).netloc

    async with playwright_pool.acquire_page(domain) as page:
        try:
            resp = await page.goto(url, wait_until="domcontentloaded", timeout=35000)
            status_code = resp.status if resp else 200
        except Exception as exc:
            raise make_app_error(
                code="NETWORK",
                message=f"Không thể tải trang bằng trình duyệt: {exc}",
                hint="Kiểm tra kết nối mạng hoặc URL.",
                http_status=502,
            ) from exc

        await page.wait_for_timeout(1000)
        html = await page.content()
        if is_cloudflare_challenge(html, status_code):
            await page.wait_for_timeout(2500)
            html = await page.content()
            if is_cloudflare_challenge(html, status_code):
                _raise_cloudflare(domain)

        # Wait for JS/SPA hydration if the page still looks like a minimal shell
        try:
            await page.wait_for_function(
                "() => (document.body?.innerText?.trim()?.length || 0) >= 150 || document.querySelectorAll('a').length >= 15",
                timeout=6000,
            )
        except Exception:
            pass

        # Click "load more / xem thêm" buttons if present
        for _ in range(max_clicks):
            clicked_any = False
            for sel in LOAD_MORE_SELECTORS:
                try:
                    loc = page.locator(sel).first
                    if await loc.count() > 0 and await loc.is_visible():
                        await loc.scroll_into_view_if_needed(timeout=2000)
                        await loc.click(timeout=3000)
                        clicked_any = True
                        await page.wait_for_timeout(600)
                        break
                except Exception:
                    continue
            if not clicked_any:
                break

        # Light scroll to trigger lazy chapter lists or images
        await _scroll_lazy_load(page, max_steps=15, step_delay_ms=250)

        return await page.content(), (page.url or url)


async def download_via_playwright(
    url: str,
    domain: Optional[str] = None,
    referer: Optional[str] = None,
) -> bytes:
    """
    Download an image (or resource) using Playwright's context.request.get
    so browser session cookies and TLS/headers bypass hotlink/403 blocks.
    """
    target_domain = domain or urlparse(referer or url).netloc
    ctx = await playwright_pool.get_context(target_domain)

    headers: Dict[str, str] = {
        "Accept": "image/avif,image/webp,image/apng,image/*,*/*;q=0.8",
    }
    saved_ua = get_domain_user_agent(target_domain)
    if saved_ua:
        headers["User-Agent"] = saved_ua
    if referer:
        headers["Referer"] = referer

    resp = await ctx.request.get(url, headers=headers, timeout=30000)
    if resp.status == 403:
        raise make_app_error(
            code="HTTP_403",
            message=f"Server từ chối tải ảnh (403): {url}",
            hint="Thử cập nhật cookies hoặc kiểm tra Referer của trang.",
            http_status=403,
        )
    if resp.status == 404 or resp.status == 410:
        raise make_app_error(
            code="HTTP_404",
            message=f"Không tìm thấy ảnh ({resp.status}): {url}",
            hint="Ảnh có thể đã bị xoá trên nguồn.",
            http_status=404,
        )
    if not resp.ok:
        raise make_app_error(
            code="NETWORK",
            message=f"Lỗi tải ảnh qua trình duyệt (HTTP {resp.status}).",
            hint="Thử lại sau.",
            http_status=502,
        )
    return await resp.body()


class PlaywrightExtractor:
    """Convenience class facade around Tier 1 Playwright extraction helpers."""

    async def extract_chapter(self, url: str) -> Dict[str, Any]:
        return await extract_chapter_via_playwright(url)

    async def fetch_series_html(self, url: str, max_clicks: int = 10) -> Tuple[str, str]:
        return await fetch_series_html_via_playwright(url, max_clicks=max_clicks)

    async def download_bytes(
        self,
        url: str,
        domain: Optional[str] = None,
        referer: Optional[str] = None,
    ) -> bytes:
        return await download_via_playwright(url, domain=domain, referer=referer)
