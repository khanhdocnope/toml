import json
import math
import posixpath
import re
from collections import Counter, defaultdict
from dataclasses import dataclass
from typing import Any, Dict, List, Optional, Tuple
from urllib.parse import urljoin, urlparse
from bs4 import BeautifulSoup, Tag

# Negative keywords checked with boundary awareness so "uploads" / "downloads" are NOT penalized
NEGATIVE_KEYWORD_RE = re.compile(
    r"(?:^|[^a-z0-9])(logo|avatars?|avartars?|banner|ads?|advert|icon|sprite|thumb(?:nail)?|"
    r"badge|button|btn|loading|spinner|emo(?:ji)?s?|sticker|gravatar|placeholder|blank|pixel|"
    r"comments?|binh[-_]?luan|catfish|sponsor(?:ed)?|popup|floating|quang[-_]?cao|aff(?:iliate)?)(?:[^a-z0-9]|$)",
    re.IGNORECASE,
)

DIRECT_IMAGE_EXT_RE = re.compile(r"\.(?:jpe?g|png|webp|avif|gif)(?:\?|$)", re.IGNORECASE)

# Small square/thumbnail dimension URL segments like /160x160/ or _120x120.
SMALL_DIM_URL_RE = re.compile(
    r"(?:^|[^a-z0-9])(\d{2,3})x(\d{2,3})(?:[^a-z0-9]|$)",
    re.IGNORECASE,
)

# Extensions we reject outright (not manga page formats)
NON_PAGE_EXT_RE = re.compile(r"\.(?:svg|ico|css|js|html|htm|woff2?|ttf|eot|mp4|webm)(?:\?|$)", re.IGNORECASE)

# Script/JSON image URL matcher
SCRIPT_IMAGE_URL_RE = re.compile(
    r"""https?://[^"'\s<>\\]+\.(?:jpe?g|png|webp|avif)(?:\?[^"'\s<>\\]*)?""",
    re.IGNORECASE,
)

# Reader container hints (non-site-specific structural cues)
READER_HINT_RE = re.compile(
    r"(?:read(?:ing|er)?|chapter|chap|viewer|comic|manga|vung[-_]?doc|page[-_]?chapter|chapter[-_]?page)",
    re.IGNORECASE,
)

PAGED_HINT_RE = re.compile(
    r"(?:single[-_]?page|paged|prev[-_]?page|next[-_]?page|page[-_]?select|pager|trang[-_]?sau|next[-_]?btn)",
    re.IGNORECASE,
)

VERTICAL_HINT_RE = re.compile(
    r"(?:vertical|webtoon|long[-_]?strip|scroll|vung[-_]?doc|infinite)",
    re.IGNORECASE,
)

IMG_LAZY_ATTRS = (
    "data-src",
    "data-lazy-src",
    "data-original",
    "data-url",
    "data-cdn",
    "data-full-url",
    "data-img",
    "data-srcset",
    "srcset",
    "src",
)


@dataclass
class ImageCandidate:
    url: str
    dom_order: int
    parent_key: str
    width: Optional[int] = None
    height: Optional[int] = None
    meta_text: str = ""
    ancestor_text: str = ""
    source_kind: str = "img"
    is_ad_link: bool = False


def _parse_int_attr(val: Any) -> Optional[int]:
    if val is None:
        return None
    s = str(val).strip().lower().rstrip("px")
    try:
        num = int(float(s))
        return num if num > 0 else None
    except (ValueError, TypeError):
        return None


def _pick_best_from_srcset(srcset: str) -> Optional[str]:
    """Parse an HTML srcset string and return the highest-resolution candidate URL."""
    if not srcset or not srcset.strip():
        return None
    # Split on commas that separate entries (descriptor or whitespace + URL-like token)
    raw_entries = re.split(r",\s*(?=(?:https?:|//|/|\S+\s+\d+(?:\.\d+)?[wx]|[^\s,]+))", srcset.strip())
    best_url: Optional[str] = None
    best_score = -1.0

    for entry in raw_entries:
        parts = entry.strip().split()
        if not parts:
            continue
        url = parts[0].strip()
        if not url or url.startswith("data:"):
            continue
        score = 1.0
        if len(parts) >= 2:
            desc = parts[-1].lower()
            if desc.endswith("w"):
                try:
                    score = float(desc[:-1])
                except ValueError:
                    pass
            elif desc.endswith("x"):
                try:
                    score = float(desc[:-1]) * 1000.0
                except ValueError:
                    pass
        if score > best_score:
            best_score = score
            best_url = url
    return best_url


def _extract_url_from_tag(tag: Tag) -> Optional[str]:
    """Extract the best candidate URL from an <img> or <source> tag."""
    for attr in IMG_LAZY_ATTRS:
        raw = tag.get(attr)
        if not raw or not isinstance(raw, str):
            continue
        val = raw.strip()
        if not val or val.startswith("data:") or val.startswith("javascript:") or val.startswith("blob:"):
            continue
        if "srcset" in attr:
            picked = _pick_best_from_srcset(val)
            if picked:
                return picked
        elif "," in val and (" w" in val or "w," in val or "x," in val or " 2x" in val or " 3x" in val):
            picked = _pick_best_from_srcset(val)
            if picked:
                return picked
        else:
            return val
    return None


def _parent_signature(tag: Optional[Tag]) -> str:
    """Build a lightweight DOM parent signature for grouping siblings in the same container."""
    cur = tag.parent if tag else None
    while cur is not None and isinstance(cur, Tag):
        if cur.name in ("div", "section", "main", "article", "ul", "ol", "figure", "body"):
            el_id = cur.get("id") or ""
            el_cls = " ".join(cur.get("class") or [])
            return f"{cur.name}#{el_id}.{el_cls}@{id(cur)}"
        cur = cur.parent
    return "root"


def _ancestor_meta_text(tag: Optional[Tag], max_ancestors: int = 4) -> str:
    """Collect class and id attributes from up to 4 structural ancestor tags."""
    parts: List[str] = []
    cur = tag.parent if tag is not None else None
    found = 0
    while cur is not None and isinstance(cur, Tag) and found < max_ancestors:
        if cur.name in ("div", "section", "figure", "ul", "aside", "footer", "header"):
            cls = " ".join(cur.get("class") or [])
            el_id = cur.get("id") or ""
            if cls or el_id:
                parts.append(f"{cls} {el_id}".strip())
            found += 1
        cur = cur.parent
    return " ".join(parts).lower()


def _tag_meta_text(tag: Tag, url: str) -> str:
    cls = " ".join(tag.get("class") or [])
    el_id = tag.get("id") or ""
    alt = tag.get("alt") or ""
    ancestor_cls = _ancestor_meta_text(tag, max_ancestors=4)
    return f"{url} {cls} {el_id} {alt} {ancestor_cls}".lower()


def _has_small_dim_url(url: str) -> bool:
    for m in SMALL_DIM_URL_RE.finditer(url):
        try:
            w, h = int(m.group(1)), int(m.group(2))
            if w <= 250 and h <= 250:
                return True
        except ValueError:
            continue
    return False


def is_banner_aspect_ratio(width: Optional[int], height: Optional[int]) -> bool:
    """Detect wide, thin horizontal strip ad banners (e.g. 728x90, 970x90, 800x120)."""
    if width is None or height is None or width <= 0 or height <= 0:
        return False
    return width >= 300 and height <= 220 and width >= height * 3.2


def _is_external_ad_link(tag: Tag, base_url: str) -> bool:
    """
    Return True if an image tag is wrapped inside an <a> linking to a different
    external domain (typical affiliate/casino ad banner), excluding direct image lightboxes.
    """
    anchor = tag.find_parent("a", href=True)
    if anchor is None:
        return False
    href = (anchor.get("href") or "").strip()
    if not href or href.startswith(("#", "javascript:", "mailto:")):
        return False
    full_href = urljoin(base_url, href)
    parsed_href = urlparse(full_href)
    if parsed_href.scheme not in ("http", "https") or not parsed_href.netloc:
        return False
    if DIRECT_IMAGE_EXT_RE.search(parsed_href.path):
        return False
    base_host = urlparse(base_url).netloc.lower().removeprefix("www.")
    href_host = parsed_href.netloc.lower().removeprefix("www.")
    if not base_host or not href_host:
        return False
    return href_host != base_host and not _same_cdn_family(href_host, base_host)


def _has_negative_signal(meta_text: str, url: str) -> bool:
    return bool(NEGATIVE_KEYWORD_RE.search(meta_text) or _has_small_dim_url(url))


def _cluster_key(url: str) -> Tuple[str, str, str]:
    """Compute (host, parent_dir, filename_prefix) cluster key for a normalized URL."""
    parsed = urlparse(url)
    host = parsed.netloc.lower()
    path = parsed.path or "/"
    parent_dir = posixpath.dirname(path) or "/"
    filename = posixpath.basename(path)
    stem, _ext = posixpath.splitext(filename)

    if not stem:
        return (host, parent_dir, "")

    # Pure digits or prefix + trailing digits (e.g., 001, p01, page-002, ch1_03)
    m = re.match(r"^(.*?)(\d+)$", stem)
    if m:
        prefix = m.group(1)
        # Distinguish CDN hex hashes ending in digits from true prefixes
        if len(stem) >= 14 and re.fullmatch(r"[0-9a-fA-F_-]+", stem) and not re.search(r"[-_]", prefix):
            return (host, parent_dir, "<hash>")
        return (host, parent_dir, prefix.lower())

    # Numbers embedded inside filename (e.g. page_01_high)
    m_mid = re.match(r"^([a-zA-Z_-]+?)[_-]?\d+[_-][a-zA-Z0-9_-]+$", stem)
    if m_mid:
        return (host, parent_dir, m_mid.group(1).lower())

    # Hash-like filenames without trailing digits (e.g., a8f3c1e9d2b4)
    if len(stem) >= 12 and (
        re.fullmatch(r"[0-9a-fA-F]+", stem)
        or (re.search(r"[a-zA-Z]", stem) and re.search(r"\d", stem) and "-" not in stem and "_" not in stem)
    ):
        return (host, parent_dir, "<hash>")

    return (host, parent_dir, stem.lower())


def _extract_trailing_number(url: str) -> Optional[int]:
    path = urlparse(url).path
    stem, _ = posixpath.splitext(posixpath.basename(path))
    m = re.search(r"(\d+)$", stem)
    if m:
        try:
            return int(m.group(1))
        except ValueError:
            return None
    m_any = re.findall(r"\d+", stem)
    if m_any:
        try:
            return int(m_any[-1])
        except ValueError:
            return None
    return None


def _walk_json_for_image_urls(obj: Any, results: List[str]) -> None:
    if isinstance(obj, str):
        s = obj.strip().replace("\\/", "/")
        if (s.startswith("http://") or s.startswith("https://") or s.startswith("//") or s.startswith("/")) and re.search(
            r"\.(?:jpe?g|png|webp|avif)(?:\?|$)", s, re.IGNORECASE
        ):
            results.append(s)
    elif isinstance(obj, list):
        for item in obj:
            _walk_json_for_image_urls(item, results)
    elif isinstance(obj, dict):
        for v in obj.values():
            _walk_json_for_image_urls(v, results)


def _normalize_candidate_url(raw_url: str, base_url: str) -> Optional[str]:
    if not raw_url:
        return None
    raw = raw_url.strip()
    if not raw or raw.startswith(("data:", "javascript:", "blob:", "mailto:", "#")):
        return None
    full = urljoin(base_url, raw)
    parsed = urlparse(full)
    if parsed.scheme not in ("http", "https") or not parsed.netloc:
        return None
    if NON_PAGE_EXT_RE.search(parsed.path):
        return None
    return full


def _is_small_candidate(c: ImageCandidate) -> bool:
    return (c.width is not None and c.width < 100) or (c.height is not None and c.height < 100)


def _is_rejected_candidate(c: ImageCandidate) -> bool:
    return (
        c.is_ad_link
        or is_banner_aspect_ratio(c.width, c.height)
        or _has_negative_signal(c.meta_text, c.url)
        or _is_small_candidate(c)
    )


def _score_cluster(items: List[ImageCandidate]) -> float:
    count = len(items)
    if count == 0:
        return -999.0

    # Disqualify junk clusters immediately if >= 50% are small, ad links, banners, or negative signals
    small_count = sum(1 for c in items if _is_small_candidate(c))
    neg_count = sum(
        1
        for c in items
        if c.is_ad_link or is_banner_aspect_ratio(c.width, c.height) or _has_negative_signal(c.meta_text, c.url)
    )
    if (small_count / count) >= 0.5 or (neg_count / count) >= 0.5:
        return -999.0

    # 1. Count score (log-normalized + multi-image bonus)
    score = math.log1p(count) * 3.0
    if count >= 3:
        score += 2.0

    # 2. Sequential numeric filenames
    nums = [n for n in (_extract_trailing_number(c.url) for c in items) if n is not None]
    if len(nums) >= 2:
        distinct = len(set(nums))
        inc_pairs = sum(1 for a, b in zip(nums, nums[1:]) if b > a)
        seq_ratio = max(inc_pairs / max(len(nums) - 1, 1), (distinct / count) * 0.7)
        score += 3.5 * seq_ratio

    # 3. Same DOM parent container & ancestor reader container signal
    parent_counts = Counter(c.parent_key for c in items if not c.parent_key.startswith("script"))
    if parent_counts:
        top_parent, top_cnt = parent_counts.most_common(1)[0]
        if count >= 2:
            share = top_cnt / count
            if share >= 0.5:
                score += 2.5 * share
        in_reader_ancestor = any(
            READER_HINT_RE.search(c.ancestor_text) or READER_HINT_RE.search(c.parent_key)
            for c in items
        )
        if in_reader_ancestor:
            score += 3.5

    # 4. Path hint bonus (light tie-breaker)
    first_dir = urlparse(items[0].url).path.lower()
    if READER_HINT_RE.search(first_dir):
        score += 0.5

    # 5. Penalties for remaining minority junk items
    if small_count:
        score -= 4.0 * (small_count / count)
    if neg_count:
        score -= 5.0 * (neg_count / count)

    return score


def detect_reading_mode(
    soup: Optional[BeautifulSoup],
    pages: List[str],
    image_dimensions: Optional[List[Tuple[int, int]]] = None,
) -> str:
    """
    Detect reading mode ('vertical', 'paged', 'unknown') for informational metadata only.
    Never rejects webtoons.
    """
    # If rendered dimensions are provided (from Playwright), inspect aspect ratios
    if image_dimensions:
        valid_dims = [(w, h) for w, h in image_dimensions if w > 50 and h > 50]
        if len(valid_dims) >= 3:
            tall = sum(1 for w, h in valid_dims if h >= w * 1.35)
            widths = [w for w, _ in valid_dims]
            avg_w = sum(widths) / len(widths)
            similar_w = sum(1 for w in widths if abs(w - avg_w) <= avg_w * 0.25)
            if tall >= len(valid_dims) * 0.4 and similar_w >= len(valid_dims) * 0.6:
                return "vertical"

    if soup is not None:
        html_classes = " ".join(
            " ".join(el.get("class") or []) + " " + (el.get("id") or "")
            for el in soup.find_all(["div", "section", "main", "select", "a", "button"], limit=150)
        )
        if len(pages) <= 2 and PAGED_HINT_RE.search(html_classes):
            return "paged"
        if soup.select("select.single-pager, .select-pagination, .btn-next-page, .next-page"):
            if len(pages) <= 2:
                return "paged"
        if len(pages) >= 3:
            if VERTICAL_HINT_RE.search(html_classes):
                return "vertical"
            return "vertical"

    if len(pages) >= 3:
        return "vertical"
    return "unknown"


PAGED_OF_RE = re.compile(r"\b(\d+)\s+(?:of|/)\s+(\d+)\b", re.IGNORECASE)
TOTAL_PAGES_RE = re.compile(r"\b(\d+)\s+pages?\b", re.IGNORECASE)
CHAPTER_WORD_RE = re.compile(r"(?:ch(?:ap(?:ter)?)?|chuong|chương|tập|tap|ep(?:isode)?)", re.IGNORECASE)


def detect_paged_gallery(soup: Optional[BeautifulSoup], current_url: str) -> Optional[Dict[str, Any]]:
    """
    Detect a paginated 1-image-per-URL gallery (e.g. https://nhentai.net/g/436247/
    with page links /g/436247/1/, /g/436247/2/, ... or reader page /g/436247/1/ with '1 of 23').
    Returns {"gallery_url", "page_urls", "total_pages", "is_overview"} or None.
    """
    if soup is None or not current_url:
        return None

    parsed = urlparse(current_url)
    if parsed.scheme not in ("http", "https") or not parsed.netloc:
        return None

    raw_path = parsed.path or "/"
    has_trailing_slash = raw_path.endswith("/")
    stripped_path = raw_path.rstrip("/")
    parts = [p for p in stripped_path.split("/") if p]
    if not parts:
        return None

    origin = f"{parsed.scheme}://{parsed.netloc}"
    full_path = "/" + "/".join(parts)

    def _scan_links(base_path: str) -> Optional[Tuple[set, int, int, bool]]:
        link_re = re.compile(r"^" + re.escape(base_path) + r"/(\d+)(/?)$")
        nums: set = set()
        trailing = has_trailing_slash
        thumbs = 0
        matched = 0
        for a in soup.find_all("a", href=True):
            href = (a.get("href") or "").strip()
            if not href or href.startswith(("#", "javascript:")):
                continue
            full = urljoin(current_url, href)
            p = urlparse(full)
            if p.netloc.lower() != parsed.netloc.lower():
                continue
            m = link_re.match(p.path)
            if not m:
                continue
            num = int(m.group(1))
            if num <= 0 or num > 2000:
                continue
            txt = a.get_text(" ", strip=True)
            if CHAPTER_WORD_RE.search(txt):
                return None
            matched += 1
            if a.find("img") is not None or txt.isdigit() or txt == "":
                thumbs += 1
            if m.group(2) == "/":
                trailing = True
            nums.add(num)
        return nums, thumbs, matched, trailing

    # 1. Check current URL as overview gallery first (handles numeric IDs like /g/436247/)
    overview_scan = _scan_links(full_path)
    if overview_scan is None:
        return None
    ov_nums, ov_thumbs, ov_matched, ov_trailing = overview_scan
    if len(ov_nums) >= 3 and 1 in ov_nums and ov_matched > 0 and ov_thumbs >= len(ov_nums) * 0.5:
        gallery_base_path = full_path
        current_page_num: Optional[int] = None
        page_nums = ov_nums
        link_trailing_slash = ov_trailing
        is_overview = True
    elif parts[-1].isdigit() and len(parts) >= 2 and 1 <= int(parts[-1]) <= 2000:
        # 2. Otherwise check if trailing numeric segment is a reader page (/g/436247/1/)
        current_page_num = int(parts[-1])
        gallery_base_path = "/" + "/".join(parts[:-1])
        page_scan = _scan_links(gallery_base_path)
        if page_scan is None:
            return None
        page_nums, _thumbs, _matched, link_trailing_slash = page_scan
        is_overview = False
    else:
        return None

    gallery_url = origin + gallery_base_path + ("/" if link_trailing_slash or has_trailing_slash else "")

    # Check page-text total indicators like "1 of 23" or "23 pages"
    page_text = soup.get_text(" ", strip=True)
    indicated_total = 0
    m_of = PAGED_OF_RE.search(page_text)
    if m_of:
        cur_v, tot_v = int(m_of.group(1)), int(m_of.group(2))
        if 1 <= cur_v <= tot_v <= 2000:
            indicated_total = max(indicated_total, tot_v)

    if is_overview:
        m_tot = TOTAL_PAGES_RE.search(page_text)
        if m_tot:
            tot_v = int(m_tot.group(1))
            if 2 <= tot_v <= 2000:
                indicated_total = max(indicated_total, tot_v)

    max_found = max(page_nums) if page_nums else 0
    total_pages = max(max_found, indicated_total)

    if not is_overview and (total_pages < 2 or not page_nums):
        return None

    suffix = "/" if link_trailing_slash else ""
    page_urls = [f"{origin}{gallery_base_path}/{i}{suffix}" for i in range(1, total_pages + 1)]

    return {
        "gallery_url": gallery_url,
        "page_urls": page_urls,
        "total_pages": total_pages,
        "is_overview": is_overview,
    }


def filter_repeated_warning_images(per_page_candidates: List[List[str]]) -> List[str]:
    """
    Given candidate image lists collected from sequential gallery pages (/1/, /2/, ...),
    remove any image URL that appears across >= 2 different pages (static warning/notice/banner <img>),
    and select the single primary manga page image per page.
    """
    if not per_page_candidates:
        return []

    page_freq: Counter = Counter()
    for urls in per_page_candidates:
        for u in set(urls):
            page_freq[u] += 1

    multi_page = len(per_page_candidates) >= 2
    selected: List[str] = []
    seen = set()

    for page_idx, urls in enumerate(per_page_candidates, start=1):
        if not urls:
            continue
        # Strip any static repeated banner/warning <img> shared across multiple pages
        unique_to_page = [u for u in urls if not (multi_page and page_freq[u] >= 2)]
        pool = unique_to_page if unique_to_page else urls

        # Prefer an image whose filename contains the page number, or fallback to first candidate
        chosen = None
        for u in pool:
            stem, _ = posixpath.splitext(posixpath.basename(urlparse(u).path))
            if stem == str(page_idx) or stem.endswith(f"/{page_idx}") or _extract_trailing_number(u) == page_idx:
                chosen = u
                break
        if chosen is None:
            chosen = pool[0]

        if chosen not in seen:
            seen.add(chosen)
            selected.append(chosen)

    return selected


_VALID_IMAGE_EXTS = {".jpg", ".jpeg", ".png", ".webp", ".avif", ".gif"}


def extract_gallery_thumbnail_extensions(
    soup: Optional[BeautifulSoup], gallery_url: str
) -> Dict[int, str]:
    """
    Scan gallery overview thumbnails (<a href=".../k/"><img ...></a>) to learn
    the per-page image file extensions (e.g. {1: '.jpg', 2: '.png', 3: '.webp'}).
    """
    ext_map: Dict[int, str] = {}
    if soup is None or not gallery_url:
        return ext_map

    parsed = urlparse(gallery_url)
    base_path = "/" + "/".join(p for p in (parsed.path or "/").rstrip("/").split("/") if p)
    if base_path == "/":
        return ext_map
    link_re = re.compile(r"^" + re.escape(base_path) + r"/(\d+)/?$")

    for a in soup.find_all("a", href=True):
        href = (a.get("href") or "").strip()
        if not href or href.startswith(("#", "javascript:")):
            continue
        full = urljoin(gallery_url, href)
        p = urlparse(full)
        if p.netloc.lower() != parsed.netloc.lower():
            continue
        m = link_re.match(p.path)
        if not m:
            continue
        page_num = int(m.group(1))
        img = a.find("img")
        if img is None:
            continue
        raw_src = None
        for attr in ("data-src", "data-lazy-src", "data-original", "src"):
            val = img.get(attr)
            if val and not str(val).strip().lower().startswith("data:"):
                raw_src = str(val).strip()
                break
        if not raw_src:
            continue
        thumb_path = urlparse(urljoin(gallery_url, raw_src)).path
        _, ext = posixpath.splitext(posixpath.basename(thumb_path))
        ext_l = ext.lower()
        if ext_l in _VALID_IMAGE_EXTS:
            ext_map[page_num] = ext_l

    return ext_map


def _same_cdn_family(netloc1: str, netloc2: str) -> bool:
    h1 = netloc1.lower()
    h2 = netloc2.lower()
    if h1 == h2:
        return True
    p1 = h1.split(".", 1)
    p2 = h2.split(".", 1)
    if len(p1) == 2 and len(p2) == 2 and p1[1] == p2[1]:
        return re.sub(r"\d+", "", p1[0]) == re.sub(r"\d+", "", p2[0])
    return False


def derive_gallery_image_urls(
    page1_cands: List[str],
    page2_cands: List[str],
    total_pages: int,
    ext_map: Optional[Dict[int, str]] = None,
) -> Optional[List[str]]:
    """
    Given candidate image lists from gallery page 1 and page 2, strip any static
    repeated warning images, verify a sequential .../1.<ext>, .../2.<ext> template,
    and synthesize all 1..total_pages direct image URLs without fetching HTML 3..N.
    """
    if total_pages < 3 or not page1_cands or not page2_cands:
        return None

    picked = filter_repeated_warning_images([page1_cands, page2_cands])
    if len(picked) != 2:
        return None

    img1, img2 = picked[0], picked[1]
    p1 = urlparse(img1)
    p2 = urlparse(img2)
    if p1.scheme != p2.scheme or not _same_cdn_family(p1.netloc, p2.netloc):
        return None

    dir1 = posixpath.dirname(p1.path)
    dir2 = posixpath.dirname(p2.path)
    if dir1 != dir2:
        return None

    stem1, ext1 = posixpath.splitext(posixpath.basename(p1.path))
    stem2, ext2 = posixpath.splitext(posixpath.basename(p2.path))
    ext1_l = ext1.lower()
    ext2_l = ext2.lower()
    if stem1 != "1" or stem2 != "2":
        return None
    if ext1_l not in _VALID_IMAGE_EXTS or ext2_l not in _VALID_IMAGE_EXTS:
        return None

    hosts = [p1.netloc] if p1.netloc == p2.netloc else [p1.netloc, p2.netloc]
    default_ext = ext2_l or ext1_l
    query = f"?{p1.query}" if p1.query else ""

    out = [img1, img2]
    for k in range(3, total_pages + 1):
        ext = (ext_map or {}).get(k) or default_ext
        host = hosts[(k - 1) % len(hosts)]
        dir_prefix = "" if dir1 == "/" else dir1.rstrip("/")
        out.append(f"{p1.scheme}://{host}{dir_prefix}/{k}{ext}{query}")

    return out


def _extract_scored_clusters(
    html: str,
    base_url: str,
) -> Tuple[Optional[BeautifulSoup], int, List[Tuple[float, Tuple[str, str, str], List[ImageCandidate]]]]:
    if not html or not html.strip():
        return None, 0, []

    soup = BeautifulSoup(html, "html.parser")
    candidates: List[ImageCandidate] = []
    order = 0

    def add_candidate(
        raw_url: Optional[str],
        parent_key: str,
        width: Optional[int] = None,
        height: Optional[int] = None,
        meta_text: str = "",
        ancestor_text: str = "",
        source_kind: str = "img",
        is_ad_link: bool = False,
    ) -> None:
        nonlocal order
        norm = _normalize_candidate_url(raw_url or "", base_url)
        if not norm:
            return
        candidates.append(
            ImageCandidate(
                url=norm,
                dom_order=order,
                parent_key=parent_key,
                width=width,
                height=height,
                meta_text=meta_text or norm.lower(),
                ancestor_text=ancestor_text,
                source_kind=source_kind,
                is_ad_link=is_ad_link,
            )
        )
        order += 1

    # Walk relevant elements in document order: img, noscript, picture, link[rel=preload], script
    for tag in soup.find_all(["img", "noscript", "picture", "link", "script"]):
        name = tag.name.lower()

        if name == "img":
            if tag.find_parent("picture") is not None or tag.find_parent("noscript") is not None:
                continue
            raw_url = _extract_url_from_tag(tag)
            if raw_url:
                add_candidate(
                    raw_url=raw_url,
                    parent_key=_parent_signature(tag),
                    width=_parse_int_attr(tag.get("width")),
                    height=_parse_int_attr(tag.get("height")),
                    meta_text=_tag_meta_text(tag, raw_url),
                    ancestor_text=_ancestor_meta_text(tag),
                    source_kind="img",
                    is_ad_link=_is_external_ad_link(tag, base_url),
                )

        elif name == "noscript":
            inner_imgs = tag.find_all("img")
            if not inner_imgs:
                inner_html = tag.decode_contents() or tag.get_text() or ""
                if "<img" in inner_html.lower():
                    inner_soup = BeautifulSoup(inner_html, "html.parser")
                    inner_imgs = inner_soup.find_all("img")
            parent_sig = _parent_signature(tag)
            anc_text = _ancestor_meta_text(tag)
            parent_is_ad = _is_external_ad_link(tag, base_url)
            for inner_img in inner_imgs:
                raw_url = _extract_url_from_tag(inner_img)
                if raw_url:
                    add_candidate(
                        raw_url=raw_url,
                        parent_key=parent_sig,
                        width=_parse_int_attr(inner_img.get("width")),
                        height=_parse_int_attr(inner_img.get("height")),
                        meta_text=f"{_tag_meta_text(inner_img, raw_url)} {anc_text}".strip(),
                        ancestor_text=anc_text,
                        source_kind="noscript",
                        is_ad_link=parent_is_ad or _is_external_ad_link(inner_img, base_url),
                    )

        elif name == "picture":
            parent_sig = _parent_signature(tag)
            anc_text = _ancestor_meta_text(tag)
            picked_url: Optional[str] = None
            width: Optional[int] = None
            height: Optional[int] = None
            meta_text = ""
            for src_tag in tag.find_all("source"):
                u = _extract_url_from_tag(src_tag)
                if u:
                    picked_url = u
                    meta_text = f"{_tag_meta_text(src_tag, u)} {anc_text}".strip()
                    break
            nested_img = tag.find("img")
            if nested_img is not None:
                width = _parse_int_attr(nested_img.get("width"))
                height = _parse_int_attr(nested_img.get("height"))
                if not picked_url:
                    picked_url = _extract_url_from_tag(nested_img)
                    if picked_url:
                        meta_text = f"{_tag_meta_text(nested_img, picked_url)} {anc_text}".strip()
            if picked_url:
                add_candidate(
                    raw_url=picked_url,
                    parent_key=parent_sig,
                    width=width,
                    height=height,
                    meta_text=meta_text,
                    ancestor_text=anc_text,
                    source_kind="picture",
                    is_ad_link=_is_external_ad_link(tag, base_url),
                )

        elif name == "link":
            rels = [r.lower() for r in (tag.get("rel") or [])]
            as_attr = (tag.get("as") or "").lower()
            if "preload" in rels and as_attr == "image":
                raw_url = tag.get("href") or _pick_best_from_srcset(tag.get("imagesrcset") or "")
                if raw_url:
                    add_candidate(
                        raw_url=raw_url,
                        parent_key="preload",
                        meta_text=str(raw_url).lower(),
                        source_kind="preload",
                    )

        elif name == "script":
            script_type = (tag.get("type") or "").lower()
            script_id = tag.get("id") or ""
            text = tag.string or tag.get_text() or ""
            if not text.strip():
                continue

            if script_id == "__NEXT_DATA__" or "json" in script_type:
                try:
                    data = json.loads(text)
                    found_urls: List[str] = []
                    _walk_json_for_image_urls(data, found_urls)
                    for u in found_urls:
                        add_candidate(
                            raw_url=u,
                            parent_key=f"script#{script_id or 'json'}",
                            meta_text=u.lower(),
                            source_kind="json",
                        )
                    continue
                except Exception:
                    pass

            cleaned = text.replace("\\/", "/")
            for m in SCRIPT_IMAGE_URL_RE.finditer(cleaned):
                u = m.group(0)
                add_candidate(
                    raw_url=u,
                    parent_key="script#inline",
                    meta_text=u.lower(),
                    source_kind="json",
                )

    if not candidates:
        return soup, 0, []

    candidate_count = len({c.url for c in candidates})
    clusters: Dict[Tuple[str, str, str], List[ImageCandidate]] = defaultdict(list)
    cluster_seen_urls: Dict[Tuple[str, str, str], set] = defaultdict(set)

    for c in candidates:
        key = _cluster_key(c.url)
        if c.url not in cluster_seen_urls[key]:
            cluster_seen_urls[key].add(c.url)
            clusters[key].append(c)

    scored: List[Tuple[float, Tuple[str, str, str], List[ImageCandidate]]] = []
    for key, items in clusters.items():
        scored.append((_score_cluster(items), key, items))
    scored.sort(key=lambda x: (x[0], len(x[2])), reverse=True)
    return soup, candidate_count, scored


def _keep_valid_items(items: List[ImageCandidate]) -> List[ImageCandidate]:
    return [c for c in items if not _is_rejected_candidate(c)]


def extract_paged_gallery_candidates(html: str, base_url: str) -> List[str]:
    """
    Collect all valid candidate image URLs across all positive clusters on a single
    paginated gallery page so cross-page filtering can strip repeated warning banners
    even when the warning banner sits on a separate CDN/cluster from the comic page.
    """
    _soup, _count, scored = _extract_scored_clusters(html, base_url)
    kept_all: List[Tuple[float, ImageCandidate]] = []
    for score, _key, items in scored:
        if score <= 0:
            break
        for c in _keep_valid_items(items):
            kept_all.append((score, c))

    # Prefer largest pixel area & higher cluster score, preserving DOM order on ties
    kept_all.sort(
        key=lambda sc: (
            (sc[1].width or 0) * (sc[1].height or 0),
            sc[0],
            -sc[1].dom_order,
        ),
        reverse=True,
    )
    urls: List[str] = []
    seen = set()
    for _score, c in kept_all:
        if c.url not in seen:
            seen.add(c.url)
            urls.append(c.url)
    return urls


def extract_image_candidates(html: str, base_url: str) -> Dict[str, Any]:
    """
    Extract and score candidate manga/webtoon page images from raw HTML.

    Returns:
        {
            "pages": List[str],
            "confidence": float,       # 0.0 .. 1.0
            "reading_mode": str,       # "vertical" | "paged" | "unknown"
            "candidate_count": int,
        }
    """
    soup, candidate_count, scored = _extract_scored_clusters(html, base_url)
    if soup is None or not scored:
        return {"pages": [], "confidence": 0.0, "reading_mode": "unknown", "candidate_count": candidate_count}

    best_score = 0.0
    second_score = 0.0
    filtered_items: List[ImageCandidate] = []

    for idx, (score, _key, items) in enumerate(scored):
        if score <= 0:
            break
        kept = _keep_valid_items(items)
        if not kept:
            continue
        best_score = score
        filtered_items = kept
        for next_score, _next_key, next_items in scored[idx + 1 :]:
            if next_score <= 0:
                break
            if _keep_valid_items(next_items):
                second_score = next_score
                break
        break

    if not filtered_items:
        return {
            "pages": [],
            "confidence": 0.0,
            "reading_mode": "unknown",
            "candidate_count": candidate_count,
        }

    # Preserve DOM order and deduplicate
    filtered_items.sort(key=lambda c: c.dom_order)
    pages: List[str] = []
    seen = set()
    for c in filtered_items:
        if c.url not in seen:
            seen.add(c.url)
            pages.append(c.url)

    # Compute confidence (0.0 .. 1.0) from winning vs runner-up score and cluster size
    n = len(pages)
    if n == 0:
        confidence = 0.0
    elif n == 1:
        confidence = 0.25
    elif n == 2:
        confidence = 0.45
    else:
        s1 = max(best_score, 0.0)
        s2 = max(second_score, 0.0)
        margin = (s1 - s2) / (s1 + 1.0) if s2 > 0 else 1.0
        size_factor = 0.7 + 0.3 * min(1.0, n / 5.0)
        confidence = min(1.0, max(0.0, round((0.55 + 0.45 * margin) * size_factor, 3)))

    reading_mode = detect_reading_mode(soup, pages)

    return {
        "pages": pages,
        "confidence": confidence,
        "reading_mode": reading_mode,
        "candidate_count": candidate_count,
    }
