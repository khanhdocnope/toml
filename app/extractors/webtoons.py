import re
from urllib.parse import urlparse, parse_qs, urljoin
import httpx
from bs4 import BeautifulSoup
from app.extractors.base import BaseExtractor, MangaMetadata, ChapterInfo, ChapterPages
from app.config import DEFAULT_USER_AGENT, REQUEST_TIMEOUT

class WebtoonsExtractor(BaseExtractor):
    BASE_HEADERS = {
        "User-Agent": DEFAULT_USER_AGENT,
        "Referer": "https://www.webtoons.com/",
        "Accept-Language": "en-US,en;q=0.9",
    }

    @classmethod
    def can_handle(cls, url: str) -> bool:
        return "webtoons.com" in url.lower()

    @staticmethod
    def _extract_title_no(url: str) -> str:
        parsed = urlparse(url)
        qs = parse_qs(parsed.query)
        if "title_no" in qs:
            return qs["title_no"][0]
        if "titleNo" in qs:
            return qs["titleNo"][0]
        match = re.search(r"title_no=(\d+)", url)
        if match:
            return match.group(1)
        return ""

    @staticmethod
    def _extract_episode_no(url: str) -> str:
        parsed = urlparse(url)
        qs = parse_qs(parsed.query)
        if "episode_no" in qs:
            return qs["episode_no"][0]
        if "episodeNo" in qs:
            return qs["episodeNo"][0]
        match = re.search(r"episode_no=(\d+)", url)
        if match:
            return match.group(1)
        return ""

    @staticmethod
    def _normalize_series_url(url: str) -> str:
        title_no = WebtoonsExtractor._extract_title_no(url)
        if "/viewer" in url:
            base = url.split("/viewer")[0]
            # remove episode slug if present in path, e.g. /genre/title/episode-1 -> /genre/title/list
            parts = base.rstrip("/").split("/")
            if len(parts) > 5:
                # e.g. https://www.webtoons.com/en/fantasy/tower-of-god/episode-1
                base = "/".join(parts[:-1])
            return f"{base}/list?title_no={title_no}"
        return url

    async def fetch_metadata(self, url: str) -> MangaMetadata:
        list_url = self._normalize_series_url(url)
        title_no = self._extract_title_no(list_url)

        async with httpx.AsyncClient(headers=self.BASE_HEADERS, follow_redirects=True, timeout=REQUEST_TIMEOUT) as client:
            resp = await client.get(list_url)
            resp.raise_for_status()
            html = resp.text

            soup = BeautifulSoup(html, "html.parser")

            # Extract title
            title_tag = soup.select_one(".subj_info .subj") or soup.select_one(".detail_header .subj") or soup.select_one("h1.subj") or soup.select_one("meta[property='og:title']")
            if title_tag:
                title = title_tag.get("content") if title_tag.name == "meta" else title_tag.get_text(strip=True)
            else:
                title = f"Webtoon {title_no}"

            # Extract author
            author_tag = soup.select_one(".subj_info .author") or soup.select_one(".detail_header .author") or soup.select_one("a.author") or soup.select_one("meta[property='com-linewebtoon:webtoon:author']")
            if author_tag:
                author = author_tag.get("content") if author_tag.name == "meta" else author_tag.get_text(strip=True)
            else:
                author = "Unknown"

            # Extract description
            desc_tag = soup.select_one("p.summary") or soup.select_one(".detail_body .summary") or soup.select_one("meta[property='og:description']")
            if desc_tag:
                desc = desc_tag.get("content") if desc_tag.name == "meta" else desc_tag.get_text(strip=True)
            else:
                desc = ""

            # Extract cover URL
            cover_tag = soup.select_one(".detail_header .thmb img") or soup.select_one(".subj_info .thmb img") or soup.select_one("meta[property='og:image']")
            if cover_tag:
                cover_url = cover_tag.get("content") if cover_tag.name == "meta" else (cover_tag.get("src") or "")
            else:
                cover_url = ""

            # Extract status
            status = "Ongoing"
            if soup.select_one(".txt_ico_completed") or soup.select_one(".completed"):
                status = "Completed"

            # Parse chapters from page 1 and paginate if needed
            chapters: list[ChapterInfo] = []
            visited_episode_nos = set()

            current_page = 1
            max_pages = 50

            while current_page <= max_pages:
                if current_page > 1:
                    page_url = f"{list_url}&page={current_page}"
                    page_resp = await client.get(page_url)
                    if page_resp.status_code != 200:
                        break
                    soup = BeautifulSoup(page_resp.text, "html.parser")

                items = soup.select("#_listUl li, ul#_episodeList li, .detail_lst li")
                new_items_found = 0

                for item in items:
                    link = item.find("a")
                    if not link or not link.get("href"):
                        continue
                    href = link.get("href")
                    href = urljoin(list_url, href)

                    ep_no = item.get("data-episode-no") or self._extract_episode_no(href)
                    if not ep_no:
                        tx_tag = item.select_one(".tx")
                        if tx_tag:
                            m = re.search(r"\d+", tx_tag.get_text(strip=True))
                            if m:
                                ep_no = m.group(0)

                    if not ep_no or ep_no in visited_episode_nos:
                        continue

                    visited_episode_nos.add(ep_no)
                    new_items_found += 1

                    subj_tag = item.select_one(".subj span") or item.select_one(".subj")
                    ep_title = subj_tag.get_text(strip=True) if subj_tag else f"Episode {ep_no}"

                    date_tag = item.select_one(".date")
                    ep_date = date_tag.get_text(strip=True) if date_tag else None

                    chapters.append(ChapterInfo(
                        id=str(ep_no),
                        title=ep_title,
                        chapter_number=str(ep_no),
                        url=href,
                        upload_date=ep_date
                    ))

                # Check if there is a next page
                paginate = soup.select_one(".paginate")
                if not paginate or new_items_found == 0:
                    break
                next_page_link = paginate.find("a", href=re.compile(f"page={current_page + 1}"))
                if not next_page_link:
                    break
                current_page += 1

            # Sort chapters by episode number ascending (1, 2, 3...)
            def ep_key(c: ChapterInfo):
                try:
                    return float(c.chapter_number)
                except ValueError:
                    return 0.0

            chapters.sort(key=ep_key)

            return MangaMetadata(
                id=title_no or "webtoon",
                title=title,
                description=desc,
                cover_url=cover_url,
                author=author,
                status=status,
                source="webtoons",
                chapters=chapters,
                url=list_url,
                kind="series",
                reading_mode="vertical",
                confidence=1.0,
                site="webtoons.com",
            )

    async def fetch_chapter_pages(self, chapter_url_or_id: str) -> ChapterPages:
        headers = dict(self.BASE_HEADERS)
        if chapter_url_or_id.startswith("http"):
            url = chapter_url_or_id
            ep_no = self._extract_episode_no(url)
        else:
            raise ValueError(f"Cannot resolve chapter pages for non-URL Webtoons identifier: {chapter_url_or_id}")

        headers["Referer"] = url

        async with httpx.AsyncClient(headers=headers, follow_redirects=True, timeout=REQUEST_TIMEOUT) as client:
            resp = await client.get(url)
            resp.raise_for_status()
            soup = BeautifulSoup(resp.text, "html.parser")

            # Extract title
            title_tag = soup.select_one(".subj_episode") or soup.select_one("h1.subj_episode") or soup.select_one(".subj")
            title = title_tag.get_text(strip=True) if title_tag else f"Episode {ep_no}"

            # Extract images from #_imageList
            image_list = soup.select("#_imageList img, .viewer_img img, .viewer_lst img")
            pages: list[str] = []

            for img in image_list:
                src = img.get("data-url") or img.get("src")
                if not src:
                    continue
                # ignore small icons or tracking pixels
                if "bg_trans" in src or "blank.gif" in src:
                    continue
                pages.append(src)

            return ChapterPages(
                chapter_id=str(ep_no),
                chapter_title=title,
                pages=pages,
                headers={"Referer": "https://www.webtoons.com/", "User-Agent": DEFAULT_USER_AGENT},
                reading_mode="vertical",
                mode="http",
                confidence=1.0,
            )
