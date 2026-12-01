import re
from typing import Optional
import httpx
from app.extractors.base import BaseExtractor, MangaMetadata, ChapterInfo, ChapterPages
from app.config import DEFAULT_USER_AGENT, REQUEST_TIMEOUT

UUID_REGEX = re.compile(r"([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12})")

class MangaDexExtractor(BaseExtractor):
    BASE_API = "https://api.mangadex.org"
    BASE_HEADERS = {
        "User-Agent": DEFAULT_USER_AGENT,
        "Referer": "https://mangadex.org/",
        "Accept": "application/json",
    }

    @classmethod
    def can_handle(cls, url: str) -> bool:
        return "mangadex.org" in url.lower() or "api.mangadex.org" in url.lower()

    @staticmethod
    def _extract_uuid(url_or_id: str) -> Optional[str]:
        match = UUID_REGEX.search(url_or_id)
        if match:
            return match.group(1)
        return None

    async def fetch_metadata(self, url: str) -> MangaMetadata:
        target_uuid = self._extract_uuid(url)
        if not target_uuid:
            raise ValueError(f"Could not find valid MangaDex UUID in URL: {url}")

        manga_id = target_uuid

        async with httpx.AsyncClient(headers=self.BASE_HEADERS, timeout=REQUEST_TIMEOUT) as client:
            # If the URL is a chapter URL, resolve the parent manga_id
            if "/chapter/" in url:
                chap_resp = await client.get(f"{self.BASE_API}/chapter/{target_uuid}")
                chap_resp.raise_for_status()
                chap_data = chap_resp.json().get("data", {})
                for rel in chap_data.get("relationships", []):
                    if rel.get("type") == "manga":
                        manga_id = rel.get("id")
                        break

            # Fetch manga metadata
            manga_resp = await client.get(
                f"{self.BASE_API}/manga/{manga_id}",
                params={"includes[]": ["cover_art", "author", "artist"]}
            )
            manga_resp.raise_for_status()
            data = manga_resp.json().get("data", {})
            attr = data.get("attributes", {})

            # Titles
            title_dict = attr.get("title", {})
            title = title_dict.get("en") or (next(iter(title_dict.values())) if title_dict else f"Manga {manga_id}")

            # Descriptions
            desc_dict = attr.get("description", {})
            description = desc_dict.get("en") or (next(iter(desc_dict.values())) if desc_dict else "")

            # Status
            status = (attr.get("status") or "unknown").capitalize()

            # Authors and Cover
            author = "Unknown"
            cover_url = ""
            for rel in data.get("relationships", []):
                rel_type = rel.get("type")
                rel_attr = rel.get("attributes") or {}
                if rel_type in ("author", "artist") and author == "Unknown":
                    author = rel_attr.get("name") or "Unknown"
                elif rel_type == "cover_art":
                    file_name = rel_attr.get("fileName")
                    if file_name:
                        cover_url = f"https://uploads.mangadex.org/covers/{manga_id}/{file_name}"

            # Fetch chapters feed with pagination
            chapters: list[ChapterInfo] = []
            offset = 0
            limit = 500

            while True:
                feed_resp = await client.get(
                    f"{self.BASE_API}/manga/{manga_id}/feed",
                    params={
                        "limit": limit,
                        "offset": offset,
                        "translatedLanguage[]": ["en"],
                        "order[chapter]": "asc",
                        "includeExternalUrl": 0
                    }
                )
                if feed_resp.status_code != 200:
                    break

                feed_json = feed_resp.json()
                feed_data = feed_json.get("data", [])
                total = feed_json.get("total", 0)

                for ch in feed_data:
                    ch_attr = ch.get("attributes", {})
                    # Skip external-only chapters
                    if ch_attr.get("externalUrl"):
                        continue

                    ch_id = ch.get("id")
                    ch_num = ch_attr.get("chapter") or "0"
                    ch_name = ch_attr.get("title") or ""
                    pub_date = ch_attr.get("publishAt")

                    display_title = f"Chapter {ch_num}"
                    if ch_name:
                        display_title += f": {ch_name}"

                    chapters.append(ChapterInfo(
                        id=ch_id,
                        title=display_title,
                        chapter_number=str(ch_num),
                        url=f"https://mangadex.org/chapter/{ch_id}",
                        upload_date=pub_date
                    ))

                offset += len(feed_data)
                if offset >= total or len(feed_data) == 0:
                    break

            # Deduplicate chapters by chapter_number if multiple scanlations exist, preferring latest or unique
            # Or keep all chapters with unique ids
            unique_chapters = []
            seen_ids = set()
            for c in chapters:
                if c.id not in seen_ids:
                    seen_ids.add(c.id)
                    unique_chapters.append(c)

            def ch_sort_key(c: ChapterInfo):
                try:
                    return float(c.chapter_number)
                except ValueError:
                    return 0.0

            unique_chapters.sort(key=ch_sort_key)

            tags = attr.get("tags") or []
            is_long_strip = any(
                (t.get("attributes", {}).get("name", {}).get("en") or "").lower() == "long strip"
                for t in tags
                if isinstance(t, dict)
            )
            reading_mode = "vertical" if is_long_strip else "paged"

            return MangaMetadata(
                id=manga_id,
                title=title,
                description=description,
                cover_url=cover_url,
                author=author,
                status=status,
                source="mangadex",
                chapters=unique_chapters,
                url=f"https://mangadex.org/title/{manga_id}",
                kind="series",
                reading_mode=reading_mode,
                confidence=1.0,
                site="mangadex.org",
            )

    async def fetch_chapter_pages(self, chapter_url_or_id: str) -> ChapterPages:
        chapter_id = self._extract_uuid(chapter_url_or_id)
        if not chapter_id:
            raise ValueError(f"Invalid MangaDex chapter identifier: {chapter_url_or_id}")

        async with httpx.AsyncClient(headers=self.BASE_HEADERS, timeout=REQUEST_TIMEOUT) as client:
            # Fetch chapter metadata for title
            title = f"Chapter {chapter_id}"
            chap_resp = await client.get(f"{self.BASE_API}/chapter/{chapter_id}")
            if chap_resp.status_code == 200:
                ch_attr = chap_resp.json().get("data", {}).get("attributes", {})
                ch_num = ch_attr.get("chapter") or ""
                ch_name = ch_attr.get("title") or ""
                title = f"Chapter {ch_num}" + (f": {ch_name}" if ch_name else "")

            # Fetch at-home server info
            at_home_resp = await client.get(f"{self.BASE_API}/at-home/server/{chapter_id}")
            at_home_resp.raise_for_status()
            at_home_data = at_home_resp.json()

            base_url = at_home_data.get("baseUrl")
            chapter_obj = at_home_data.get("chapter", {})
            ch_hash = chapter_obj.get("hash")
            filenames = chapter_obj.get("data", [])

            pages = [f"{base_url}/data/{ch_hash}/{fn}" for fn in filenames]

            return ChapterPages(
                chapter_id=chapter_id,
                chapter_title=title,
                pages=pages,
                headers={"Referer": "https://mangadex.org/", "User-Agent": DEFAULT_USER_AGENT},
                reading_mode="paged",
                mode="http",
                confidence=1.0,
            )
