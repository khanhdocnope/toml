import asyncio
import re
from typing import Any, Dict, List, Optional, Tuple
from urllib.parse import urljoin, urlparse

import httpx
from bs4 import BeautifulSoup

from app.config import DEFAULT_USER_AGENT
from app.extractors.base import (
    BaseExtractor,
    ChapterInfo,
    ChapterPages,
    MangaMetadata,
    get_domain_httpx_cookies,
    get_domain_user_agent,
    make_app_error,
)
from app.extractors.candidates import (
    derive_gallery_image_urls,
    detect_paged_gallery,
    extract_gallery_thumbnail_extensions,
    extract_image_candidates,
    extract_paged_gallery_candidates,
    filter_repeated_warning_images,
)
from app.extractors.pw_extractor import (
    extract_chapter_via_playwright,
    fetch_series_html_via_playwright,
    is_cloudflare_challenge,
)

HTTP_TIMEOUT = httpx.Timeout(connect=10.0, read=30.0, write=10.0, pool=10.0)


def _chapter_sort_key(ch_num: str) -> Tuple[int, Tuple[int, ...], str]:
    if not ch_num:
        return (1, (), "")
    parts = [p for p in re.split(r"[.\-]", ch_num) if p.isdigit()]
    if parts:
        return (0, tuple(int(p) for p in parts), ch_num)
    return (1, (), ch_num)


class GenericExtractor(BaseExtractor):
    """
    Universal / Generic Extractor with Tier 0 HTTP + Tier 1 Playwright fallback.
    Handles chapter pages and series chapter lists across arbitrary manga/webtoon sites.
    """

    DEFAULT_HEADERS = {
        "User-Agent": DEFAULT_USER_AGENT,
        "Accept": "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,*/*;q=0.8",
        "Accept-Language": "en-US,en;q=0.9,vi;q=0.8",
        "Cache-Control": "no-cache",
        "Pragma": "no-cache",
    }

    # Supports 12, 12.5, 12-2 across English, Vietnamese & CJK patterns
    CHAPTER_REGEX = re.compile(
        r"(?:^|[^a-z0-9])(?:ch(?:ap(?:ter)?)?|chuong|chương|tập|tap|ep(?:isode)?|c\.?)[\s\-_.:/]*(\d+(?:[.\-]\d+)?)",
        re.IGNORECASE,
    )
    CJK_CHAPTER_REGEX = re.compile(
        r"(?:第|제)\s*(\d+(?:[.\-]\d+)?)\s*(?:話|话|章|回|集|巻|卷|화|장|회)"
        r"|(\d+(?:[.\-]\d+)?)\s*(?:話|话|章|回|화|장|회)(?:$|\s|[^\w])",
    )

    CHAPTER_CONTAINER_SELECTORS = [
        ".chapter-list", "#chapter-list", ".list-chapter", "#list-chapter",
        ".row-content-chapter", ".listing-chapters_wrap", ".wp-manga-chapter",
        ".list-item", ".episodes-list", "#episodes", ".chapter-wrap",
        ".sub-chap", ".list-chapters", ".chapter-box", ".box-list-chapter",
        "#list-chapters", ".chapter-block", ".list_chapter", "#tab-chapper",
        ".all-chapters", ".chapters", "ul.main",
    ]

    @classmethod
    def can_handle(cls, url: str) -> bool:
        parsed = urlparse(url)
        return parsed.scheme in ("http", "https") and bool(parsed.netloc)

    def _get_headers_for_url(self, url: str) -> Dict[str, str]:
        parsed = urlparse(url)
        origin = f"{parsed.scheme}://{parsed.netloc}"
        domain = self._clean_site_name(url)
        headers = dict(self.DEFAULT_HEADERS)
        saved_ua = get_domain_user_agent(domain)
        if saved_ua:
            headers["User-Agent"] = saved_ua
        headers["Referer"] = origin + "/"
        return headers

    @staticmethod
    def _clean_site_name(url: str) -> str:
        netloc = urlparse(url).netloc.lower()
        if ":" in netloc:
            netloc = netloc.split(":", 1)[0]
        if netloc.startswith("www."):
            netloc = netloc[4:]
        return netloc

    @staticmethod
    def _clean_title(title: str) -> str:
        title = re.sub(
            r"(\s*[-|–:]\s*(Read Online|Đọc truyện|Manga|Manhwa|Webtoon|Online|Full|Latest|Chapter).*)$",
            "",
            title,
            flags=re.IGNORECASE,
        )
        title = re.sub(r"\s+", " ", title).strip()
        stripped_prefix = re.sub(
            r"^(?:truyện\s+tranh|truyện)\s*[:\-–]?\s+",
            "",
            title,
            flags=re.IGNORECASE,
        ).strip()
        if stripped_prefix:
            title = stripped_prefix
        return title or "Untitled Manga"

    @staticmethod
    def _is_empty_js_shell(html: str, soup: BeautifulSoup) -> bool:
        if not html or len(html.strip()) < 200:
            return True
        spa_markers = ('id="root"', 'id="__next"', 'id="app"', "__NEXT_DATA__", "window.__NUXT__")
        has_spa_marker = any(m in html for m in spa_markers)
        if not has_spa_marker:
            return False
        # Strip scripts/styles to inspect visible text
        text_len = 0
        body = soup.body
        if body is not None:
            text_len = len(body.get_text(" ", strip=True))
        return text_len < 120

    async def _http_get(self, url: str) -> Tuple[int, str, str]:
        """Tier 0 HTTP fetch with cookies, redirect limit 5, connect 10s / read 30s."""
        headers = self._get_headers_for_url(url)
        domain = self._clean_site_name(url)
        cookies = get_domain_httpx_cookies(domain)

        client_kwargs: Dict[str, Any] = {
            "timeout": HTTP_TIMEOUT,
            "follow_redirects": True,
            "max_redirects": 5,
        }
        if cookies:
            client_kwargs["cookies"] = cookies

        try:
            async with httpx.AsyncClient(**client_kwargs) as client:
                resp = await client.get(url, headers=headers)
                status = getattr(resp, "status_code", 200)
                if status not in (403, 503):
                    resp.raise_for_status()
                return status, resp.text, str(resp.url)
        except httpx.HTTPStatusError as exc:
            code = exc.response.status_code if exc.response is not None else 500
            if code in (403, 503):
                return code, exc.response.text if exc.response is not None else "", url
            if code == 404:
                raise make_app_error(
                    code="HTTP_404",
                    message=f"Không tìm thấy trang (404): {url}",
                    hint="Kiểm tra lại đường dẫn truyện/chapter.",
                    http_status=404,
                ) from exc
            if code == 429:
                raise make_app_error(
                    code="HTTP_429",
                    message="Trang nguồn giới hạn tốc độ truy cập (429).",
                    hint="Chờ một lát hoặc giảm số kết nối đồng thời trong Cài đặt.",
                    http_status=429,
                ) from exc
            raise make_app_error(
                code="HTTP_5XX" if code >= 500 else "NETWORK",
                message=f"Lỗi HTTP {code} khi truy cập {url}",
                hint="Thử lại sau.",
                http_status=502,
            ) from exc
        except httpx.HTTPError as exc:
            raise make_app_error(
                code="NETWORK",
                message=f"Lỗi kết nối mạng: {exc}",
                hint="Kiểm tra kết nối internet hoặc URL.",
                http_status=502,
            ) from exc

    def _extract_chapters_with_scope(
        self, soup: BeautifulSoup, final_url: str
    ) -> Tuple[List[ChapterInfo], bool]:
        parsed_base = urlparse(final_url)
        base_host = parsed_base.netloc.lower()
        base_parts = [p for p in parsed_base.path.strip("/").split("/") if p]
        base_prefix = "/" + "/".join(base_parts[:2]) if len(base_parts) >= 2 else (parsed_base.path.rstrip("/") or "/")

        search_scope = []
        for sel in self.CHAPTER_CONTAINER_SELECTORS:
            found = soup.select(sel)
            if found:
                search_scope.extend(found)

        in_chapter_container = bool(search_scope)
        if search_scope:
            candidate_links = []
            for container in search_scope:
                candidate_links.extend(container.find_all("a"))
        else:
            candidate_links = soup.find_all("a")

        seen_chapters: Dict[str, Tuple[int, ChapterInfo]] = {}
        seen_from_label: Dict[str, bool] = {}

        for idx, a in enumerate(candidate_links):
            href = a.get("href")
            if not href or not isinstance(href, str):
                continue
            href = href.strip()
            if not href or href.startswith(("#", "javascript:", "mailto:")):
                continue

            full_url = urljoin(final_url, href)
            parsed_href = urlparse(full_url)
            if parsed_href.scheme not in ("http", "https"):
                continue

            norm_url = full_url.split("#", 1)[0]
            if norm_url.rstrip("/") == final_url.rstrip("/"):
                continue

            link_text = re.sub(r"\s+", " ", a.get_text(" ", strip=True)).strip()
            title_attr = (a.get("title") or "").strip()
            label_text = f"{link_text} {title_attr}".strip()

            ch_num = None
            from_label = False
            cjk_match = self.CJK_CHAPTER_REGEX.search(label_text)
            if cjk_match:
                ch_num = cjk_match.group(1) or cjk_match.group(2)
                from_label = True
            else:
                label_match = self.CHAPTER_REGEX.search(label_text)
                if label_match:
                    ch_num = label_match.group(1)
                    from_label = True
                else:
                    path_match = self.CHAPTER_REGEX.search(parsed_href.path)
                    if path_match:
                        ch_num = path_match.group(1)

            same_path_family = (
                parsed_href.netloc.lower() == base_host
                and len(base_prefix) > 1
                and parsed_href.path.startswith(base_prefix)
                and parsed_href.path.rstrip("/") != parsed_base.path.rstrip("/")
            )

            # Fallback pattern inside chapter containers or matching URL prefix: trailing #?\d+
            if ch_num is None and (search_scope or same_path_family):
                fallback_m = re.search(r"(?:^|[\s#/_\-])(\d+(?:[.\-]\d+)?)(?:[/]|$)", f"{link_text} {parsed_href.path}")
                if fallback_m and (search_scope or re.search(r"\d", parsed_href.path.rsplit("/", 1)[-1])):
                    ch_num = fallback_m.group(1)

            if ch_num is None:
                continue

            if norm_url in seen_chapters:
                if not (not seen_from_label[norm_url] and from_label):
                    continue

            ch_title = link_text or title_attr or f"Chapter {ch_num}"
            ch_title = re.sub(r"\s+", " ", ch_title).strip()
            # Strip trailing noisy "NEW" / "UP" badges
            ch_title = re.sub(r"\s+(?:NEW|HOT|UP)$", "", ch_title, flags=re.IGNORECASE).strip() or f"Chapter {ch_num}"

            seen_from_label[norm_url] = from_label
            seen_chapters[norm_url] = (
                idx,
                ChapterInfo(
                    id=f"ch-{len(seen_chapters) + 1}",
                    title=ch_title,
                    chapter_number=ch_num,
                    url=norm_url,
                ),
            )

        chapters = [entry[1] for entry in seen_chapters.values()]
        seen_order = {url: entry[0] for url, entry in seen_chapters.items()}
        for i, ch in enumerate(chapters, start=1):
            ch.id = f"ch-{i}"

        if chapters:
            numbered = sum(1 for c in chapters if _chapter_sort_key(c.chapter_number)[0] == 0)
            if numbered >= len(chapters) * 0.5:
                chapters.sort(key=lambda c: (_chapter_sort_key(c.chapter_number), seen_order.get(c.url, 0)))

        return chapters, in_chapter_container

    def _extract_chapters_from_soup(self, soup: BeautifulSoup, final_url: str) -> List[ChapterInfo]:
        chapters, _ = self._extract_chapters_with_scope(soup, final_url)
        return chapters

    def _parse_metadata_fields(
        self,
        html: str,
        final_url: str,
        cand_res: Dict[str, Any],
        chapters: List[ChapterInfo],
        kind: str,
    ) -> MangaMetadata:
        soup = BeautifulSoup(html, "html.parser")
        domain = self._clean_site_name(final_url)

        # Title
        title = ""
        og_title = soup.find("meta", property="og:title") or soup.find("meta", attrs={"name": "twitter:title"})
        if og_title and og_title.get("content"):
            title = og_title["content"].strip()
        if not title:
            h1 = soup.find("h1")
            if h1 and h1.get_text(strip=True):
                title = h1.get_text(strip=True)
        if not title and soup.title and soup.title.string:
            title = soup.title.string.strip()
        title = self._clean_title(title)

        # Description
        description = ""
        og_desc = soup.find("meta", property="og:description") or soup.find("meta", attrs={"name": "description"})
        if og_desc and og_desc.get("content"):
            description = og_desc["content"].strip()
        if not description:
            for selector in [".summary", ".manga-excerpt", ".description", ".review", "#noidungm", ".detail-content"]:
                el = soup.select_one(selector)
                if el and el.get_text(strip=True):
                    description = el.get_text(" ", strip=True)
                    break

        # Cover URL
        og_cover_url = ""
        og_img = soup.find("meta", property="og:image") or soup.find("meta", attrs={"name": "twitter:image"})
        if og_img and og_img.get("content"):
            og_cover_url = urljoin(final_url, og_img["content"].strip())

        selector_cover_url = ""
        for selector in [
            ".book_avatar img",
            ".cover img",
            ".manga-cover img",
            ".detail-info img",
            ".story-info-left img",
            ".summary_image img",
            ".comic-info img",
            ".info-manga img",
            ".poster img",
            ".featured-image img",
            ".thumb img",
        ]:
            el = soup.select_one(selector)
            if el:
                img_src = el.get("data-src") or el.get("data-original") or el.get("src")
                if img_src and not str(img_src).startswith("data:"):
                    selector_cover_url = urljoin(final_url, str(img_src).strip())
                    break

        largest_cover_url = str(cand_res.get("largest_image_url") or "").strip()
        if kind == "series":
            fallback_pages = cand_res.get("pages") or []
            cover_url = (
                largest_cover_url
                or selector_cover_url
                or og_cover_url
                or (fallback_pages[0] if fallback_pages else "")
            )
        else:
            cover_url = og_cover_url or selector_cover_url or largest_cover_url

        # Author & Status
        author = "Unknown Author"
        author_meta = soup.find("meta", attrs={"name": "author"})
        if author_meta and author_meta.get("content"):
            author = author_meta["content"].strip()
        else:
            for el in soup.find_all(["span", "div", "p", "td", "li"], limit=200):
                txt = el.get_text(" ", strip=True).lower()
                if ("author" in txt or "tác giả" in txt) and len(txt) < 80:
                    nxt = el.find_next_sibling() or el.find("a")
                    if nxt and nxt.get_text(strip=True):
                        author = nxt.get_text(strip=True)
                        break

        status = "Ongoing"
        page_text = soup.get_text(" ", strip=True).lower()
        if "completed" in page_text or "hoàn thành" in page_text:
            status = "Completed"

        # If chapter page or paged gallery, return single ChapterInfo pointing to itself/gallery
        image_count: Optional[int] = None
        if kind == "chapter":
            gallery_info = cand_res.get("_gallery_info")
            if gallery_info:
                ch_url = gallery_info["gallery_url"]
                ch_num = "1"
                ch_title = title or "Gallery"
                image_count = int(gallery_info.get("total_pages") or 0) or None
                confidence = float(cand_res.get("confidence", 0.9))
                reading_mode = "paged"
            else:
                ch_url = final_url
                match = self.CHAPTER_REGEX.search(final_url)
                ch_num = match.group(1) if match else "1"
                ch_title = f"Chapter {ch_num}" if match else (title or "Chapter 1")
                confidence = float(cand_res.get("confidence", 0.0))
                reading_mode = cand_res.get("reading_mode", "unknown")
                image_count = len(cand_res.get("pages") or []) or None
            chapters = [
                ChapterInfo(
                    id="ch-1",
                    title=ch_title,
                    chapter_number=ch_num,
                    url=ch_url,
                )
            ]
        elif kind == "series":
            confidence = min(1.0, round(0.65 + 0.03 * len(chapters), 3)) if chapters else 0.4
            reading_mode = "unknown"
        else:
            confidence = float(cand_res.get("confidence", 0.0))
            reading_mode = cand_res.get("reading_mode", "unknown")

        manga_id = re.sub(r"[^a-zA-Z0-9_\-]+", "_", domain + "_" + title).strip("_").lower()

        return MangaMetadata(
            id=manga_id or "generic_manga",
            title=title or "Untitled Manga",
            description=description or "No description provided.",
            cover_url=cover_url or "",
            author=author or "Unknown Author",
            status=status,
            source=f"Universal ({domain})",
            chapters=chapters,
            url=final_url,
            kind=kind,
            reading_mode=reading_mode,
            confidence=confidence,
            site=domain,
            image_count=image_count,
        )

    def _classify_kind(
        self,
        cand_res: Dict[str, Any],
        chapters: List[ChapterInfo],
        url: str,
        in_chapter_container: bool = False,
        kind_hint: Optional[str] = None,
    ) -> str:
        pages = cand_res.get("pages") or []
        conf = float(cand_res.get("confidence") or 0.0)
        hint = (kind_hint or "").strip().lower()

        if hint == "series":
            return "series" if chapters else "unknown"
        if hint == "chapter":
            if cand_res.get("_gallery_info") or (len(pages) >= 1 and conf >= 0.25):
                return "chapter"
            return "unknown"

        url_looks_like_chapter = bool(self.CHAPTER_REGEX.search(urlparse(url).path))
        has_series_list = len(chapters) >= 3 or (len(chapters) >= 1 and in_chapter_container)

        if not url_looks_like_chapter and has_series_list and (len(pages) < 5 or conf < 0.5):
            return "series"
        if len(pages) >= 3 and conf >= 0.5:
            if len(chapters) < 3 or url_looks_like_chapter or len(pages) >= len(chapters):
                return "chapter"
        if has_series_list and (len(pages) < 3 or conf < 0.5 or not url_looks_like_chapter):
            return "series"
        return "unknown"

    async def _fetch_gallery_pages_http(
        self,
        page_urls: List[str],
        referer: str,
        gallery_url: Optional[str] = None,
        overview_soup: Optional[BeautifulSoup] = None,
    ) -> Tuple[Optional[List[str]], bool]:
        """
        Fetch sequential 1-image-per-URL gallery pages via HTTP.
        Probes pages 1-2 first to derive .../1.<ext>, .../2.<ext>..N direct CDN URLs
        using overview thumbnail extensions (avoiding N-page HTML 429s); falls back
        to fetching pages 3..N if filenames do not follow a numeric template.
        """
        if not page_urls:
            return None, False
        headers = self._get_headers_for_url(referer)
        domain = self._clean_site_name(referer)
        cookies = get_domain_httpx_cookies(domain)
        sem = asyncio.Semaphore(4)
        per_page_results: List[List[str]] = [[] for _ in page_urls]
        blocked = False

        client_kwargs: Dict[str, Any] = {
            "timeout": HTTP_TIMEOUT,
            "follow_redirects": True,
            "max_redirects": 5,
        }
        if cookies:
            client_kwargs["cookies"] = cookies

        async with httpx.AsyncClient(**client_kwargs) as client:
            async def fetch_one(idx: int, p_url: str) -> None:
                nonlocal blocked
                async with sem:
                    if blocked:
                        return
                    try:
                        resp = await client.get(p_url, headers=headers)
                        if resp.status_code in (403, 503) or is_cloudflare_challenge(resp.text, resp.status_code):
                            blocked = True
                            return
                        if resp.status_code != 200:
                            return
                        pages = extract_paged_gallery_candidates(resp.text, str(resp.url))
                        if pages:
                            per_page_results[idx] = pages
                    except Exception:
                        pass

            if len(page_urls) >= 3:
                # Probe only pages 1 and 2 first (plus overview once if needed for per-page extensions)
                ext_map: Dict[int, str] = {}
                if overview_soup is not None and gallery_url:
                    ext_map = extract_gallery_thumbnail_extensions(overview_soup, gallery_url)

                probe_tasks = [fetch_one(0, page_urls[0]), fetch_one(1, page_urls[1])]

                async def _fetch_overview_exts() -> None:
                    nonlocal ext_map
                    if overview_soup is None and gallery_url:
                        try:
                            ov_resp = await client.get(gallery_url, headers=headers)
                            if ov_resp.status_code == 200 and not is_cloudflare_challenge(ov_resp.text, ov_resp.status_code):
                                ext_map = extract_gallery_thumbnail_extensions(
                                    BeautifulSoup(ov_resp.text, "html.parser"),
                                    str(ov_resp.url),
                                )
                        except Exception:
                            pass

                await asyncio.gather(*probe_tasks, _fetch_overview_exts())
                if blocked:
                    return None, False

                derived = derive_gallery_image_urls(
                    per_page_results[0],
                    per_page_results[1],
                    len(page_urls),
                    ext_map=ext_map,
                )
                if derived:
                    return derived, True

                # Non-sequential filenames -> fall back to fetching pages 3..N
                await asyncio.gather(*(fetch_one(i, u) for i, u in enumerate(page_urls[2:], start=2)))
            else:
                await asyncio.gather(*(fetch_one(i, u) for i, u in enumerate(page_urls)))

        if blocked:
            return None, False
        filtered = filter_repeated_warning_images(per_page_results)
        return (filtered if filtered else None), False

    async def fetch_metadata(self, url: str, kind_hint: Optional[str] = None) -> MangaMetadata:
        hint = (kind_hint or "").strip().lower()
        if hint not in ("series", "chapter"):
            hint = ""

        status_code, html, final_url = await self._http_get(url)
        cf_blocked = status_code in (403, 503) or is_cloudflare_challenge(html, status_code)
        in_chapter_container = False

        if not cf_blocked:
            soup = BeautifulSoup(html, "html.parser")
            if hint != "series":
                gallery_info = detect_paged_gallery(soup, final_url)
                if gallery_info:
                    cand_res = {
                        "pages": [],
                        "confidence": 0.9,
                        "reading_mode": "paged",
                        "candidate_count": gallery_info["total_pages"],
                        "_gallery_info": gallery_info,
                    }
                    return self._parse_metadata_fields(html, final_url, cand_res, [], "chapter")

            cand_res = extract_image_candidates(html, final_url)
            chapters, in_chapter_container = self._extract_chapters_with_scope(soup, final_url)
            kind = self._classify_kind(
                cand_res,
                chapters,
                final_url,
                in_chapter_container=in_chapter_container,
                kind_hint=hint,
            )

            if kind in ("chapter", "series"):
                return self._parse_metadata_fields(html, final_url, cand_res, chapters, kind)

            # Decide if we should fallback to Playwright (unknown / empty JS shell / forced mode needs JS)
            need_pw = self._is_empty_js_shell(html, soup) or kind == "unknown"
        else:
            cand_res = {"pages": [], "confidence": 0.0, "reading_mode": "unknown", "candidate_count": 0}
            chapters = []
            kind = "unknown"
            need_pw = True

        if need_pw:
            try:
                if hint == "chapter":
                    chap_res = await extract_chapter_via_playwright(url)
                    pw_url = chap_res.get("final_url") or url
                    pw_html = html if not cf_blocked else ""
                    if chap_res.get("pages"):
                        return self._parse_metadata_fields(pw_html, pw_url, chap_res, [], "chapter")
                    return self._parse_metadata_fields(pw_html, pw_url, chap_res, [], "unknown")

                pw_html, pw_url = await fetch_series_html_via_playwright(url)
                pw_soup = BeautifulSoup(pw_html, "html.parser")
                if hint != "series":
                    pw_gallery = detect_paged_gallery(pw_soup, pw_url)
                    if pw_gallery:
                        pw_cand = {
                            "pages": [],
                            "confidence": 0.9,
                            "reading_mode": "paged",
                            "candidate_count": pw_gallery["total_pages"],
                            "_gallery_info": pw_gallery,
                        }
                        return self._parse_metadata_fields(pw_html, pw_url, pw_cand, [], "chapter")

                pw_cand = extract_image_candidates(pw_html, pw_url)
                pw_chapters, pw_in_container = self._extract_chapters_with_scope(pw_soup, pw_url)
                pw_kind = self._classify_kind(
                    pw_cand,
                    pw_chapters,
                    pw_url,
                    in_chapter_container=pw_in_container,
                    kind_hint=hint,
                )

                # If still unknown as series (and not forced to series), check full chapter extraction
                if pw_kind == "unknown" and hint != "series":
                    chap_res = await extract_chapter_via_playwright(url)
                    if len(chap_res.get("pages") or []) >= 3:
                        pw_cand = chap_res
                        pw_kind = "chapter"
                        pw_url = chap_res.get("final_url") or pw_url

                return self._parse_metadata_fields(pw_html, pw_url, pw_cand, pw_chapters, pw_kind)
            except Exception as exc:
                # Re-raise Cloudflare / Browser missing when Tier 0 was blocked
                if cf_blocked:
                    raise exc
                # If Tier 0 wasn't blocked and had partial chapters/images, degrade gracefully
                if chapters and hint != "chapter":
                    return self._parse_metadata_fields(html, final_url, cand_res, chapters, "series")
                if cand_res.get("pages") and hint != "series":
                    return self._parse_metadata_fields(html, final_url, cand_res, chapters, "chapter")
                return self._parse_metadata_fields(html, final_url, cand_res, chapters, "unknown")

        return self._parse_metadata_fields(html, final_url, cand_res, chapters, kind)

    async def fetch_chapter_pages(self, chapter_url_or_id: str) -> ChapterPages:
        status_code, html, final_url = await self._http_get(chapter_url_or_id)
        cf_blocked = status_code in (403, 503) or is_cloudflare_challenge(html, status_code)

        cand_res: Dict[str, Any] = {"pages": [], "confidence": 0.0, "reading_mode": "unknown", "candidate_count": 0}
        soup: Optional[BeautifulSoup] = None
        mode = "http"

        if not cf_blocked:
            soup = BeautifulSoup(html, "html.parser")
            gallery_info = detect_paged_gallery(soup, final_url)
            if gallery_info:
                gallery_pages, is_derived = await self._fetch_gallery_pages_http(
                    gallery_info["page_urls"],
                    final_url,
                    gallery_url=gallery_info.get("gallery_url"),
                    overview_soup=soup if gallery_info.get("is_overview") else None,
                )
                if gallery_pages:
                    cand_res = {
                        "pages": gallery_pages,
                        "confidence": 0.9,
                        "reading_mode": "paged",
                        "candidate_count": len(gallery_pages),
                        "derived_gallery": is_derived,
                    }
                else:
                    # Fallback to Playwright if gallery sub-pages hit anti-bot/JS
                    cand_res = {"pages": [], "confidence": 0.0, "reading_mode": "paged", "candidate_count": 0}
            else:
                cand_res = extract_image_candidates(html, final_url)

        need_pw = (
            cf_blocked
            or (soup is not None and self._is_empty_js_shell(html, soup))
            or len(cand_res["pages"]) < 3
            or float(cand_res["confidence"]) < 0.5
        )

        if need_pw:
            try:
                pw_res = await extract_chapter_via_playwright(chapter_url_or_id)
                if pw_res.get("pages") and (
                    cf_blocked or len(pw_res["pages"]) > len(cand_res["pages"]) or pw_res["confidence"] > cand_res["confidence"]
                ):
                    cand_res = pw_res
                    final_url = pw_res.get("final_url") or final_url
                    mode = "playwright"
            except Exception as exc:
                if cf_blocked or not cand_res["pages"]:
                    raise exc

        ch_title = "Chapter"
        match = self.CHAPTER_REGEX.search(final_url)
        if match:
            ch_title = f"Chapter {match.group(1)}"
        elif soup is not None and soup.title and soup.title.string:
            ch_title = self._clean_title(soup.title.string)
        elif cand_res.get("title"):
            ch_title = self._clean_title(str(cand_res["title"]))

        verified_ua = get_domain_user_agent(self._clean_site_name(final_url)) or DEFAULT_USER_AGENT
        req_headers = {
            "User-Agent": verified_ua,
            "Referer": final_url,
            "Accept": "image/avif,image/webp,image/apng,image/svg+xml,image/*,*/*;q=0.8",
        }

        return ChapterPages(
            chapter_id=chapter_url_or_id,
            chapter_title=ch_title,
            pages=list(cand_res.get("pages") or []),
            headers=req_headers,
            reading_mode=str(cand_res.get("reading_mode") or "unknown"),
            mode=mode,
            confidence=float(cand_res.get("confidence") or 0.0),
            derived_gallery=bool(cand_res.get("derived_gallery", False)),
        )
