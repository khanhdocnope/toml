import pytest
from unittest.mock import AsyncMock, patch, MagicMock
import httpx

from app.extractors import get_extractor, WebtoonsExtractor, MangaDexExtractor, GenericExtractor
from app.extractors.base import MangaMetadata, ChapterInfo, ChapterPages

def test_extractor_registry_and_url_parsing():
    # Webtoons series URLs
    url_wt1 = "https://www.webtoons.com/en/fantasy/tower-of-god/list?title_no=95"
    url_wt2 = "https://webtoons.com/en/action/omniscient-reader/viewer?title_no=2154&episode_no=1"
    url_wt_mobile = "https://m.webtoons.com/en/romance/lore-olympus/list?title_no=1320"

    assert isinstance(get_extractor(url_wt1), WebtoonsExtractor)
    assert isinstance(get_extractor(url_wt2), WebtoonsExtractor)
    assert isinstance(get_extractor(url_wt_mobile), WebtoonsExtractor)

    # MangaDex series and chapter URLs
    url_md1 = "https://mangadex.org/title/a9667631-b79e-4ada-8706-46e2e2f18265"
    url_md2 = "https://mangadex.org/chapter/5fa21d45-6677-4a0b-8772-23c34fbc9599"
    url_md_api = "https://api.mangadex.org/manga/a9667631-b79e-4ada-8706-46e2e2f18265"

    assert isinstance(get_extractor(url_md1), MangaDexExtractor)
    assert isinstance(get_extractor(url_md2), MangaDexExtractor)
    assert isinstance(get_extractor(url_md_api), MangaDexExtractor)

    # Generic / Universal fallback URLs for any website
    assert isinstance(get_extractor("https://asuracomic.net/series/solo-max-level-newbie"), GenericExtractor)
    assert isinstance(get_extractor("https://nettruyen.com/truyen-tranh/one-piece"), GenericExtractor)
    assert isinstance(get_extractor("https://manganelo.com/manga/manga-aa111"), GenericExtractor)

    # Invalid URLs (not http/https)
    with pytest.raises(ValueError) as excinfo:
        get_extractor("ftp://example.com/manga/test")
    assert "No supported extractor" in str(excinfo.value)

def test_webtoons_url_helpers():
    ext = WebtoonsExtractor()
    assert ext._extract_title_no("https://www.webtoons.com/en/fantasy/tower-of-god/list?title_no=95") == "95"
    assert ext._extract_title_no("https://www.webtoons.com/viewer?titleNo=123") == "123"
    assert ext._extract_episode_no("https://www.webtoons.com/viewer?title_no=95&episode_no=42") == "42"

    # Series normalization
    norm = ext._normalize_series_url("https://www.webtoons.com/en/fantasy/tower-of-god/episode-1/viewer?title_no=95&episode_no=1")
    assert "title_no=95" in norm
    assert "/list" in norm

def test_mangadex_uuid_helpers():
    ext = MangaDexExtractor()
    uuid = "a9667631-b79e-4ada-8706-46e2e2f18265"
    assert ext._extract_uuid(f"https://mangadex.org/title/{uuid}/solo-leveling") == uuid
    assert ext._extract_uuid(f"https://mangadex.org/chapter/{uuid}") == uuid
    assert ext._extract_uuid("invalid-url-without-uuid") is None

@pytest.mark.asyncio
async def test_webtoons_fetch_metadata_mocked():
    ext = WebtoonsExtractor()
    sample_html = """
    <!DOCTYPE html>
    <html>
    <head>
        <meta property="og:title" content="Tower of God" />
        <meta property="com-linewebtoon:webtoon:author" content="SIU" />
        <meta property="og:description" content="Reach the top of the tower." />
        <meta property="og:image" content="https://webtoon-phinf.pstatic.net/cover.jpg" />
    </head>
    <body>
        <ul id="_listUl">
            <li class="_episodeItem" id="episode_2" data-episode-no="2">
                <a href="https://www.webtoons.com/en/fantasy/tower-of-god/viewer?title_no=95&episode_no=2">
                    <span class="subj"><span>Episode 2</span></span>
                    <span class="tx">#2</span>
                </a>
            </li>
            <li class="_episodeItem" id="episode_1" data-episode-no="1">
                <a href="https://www.webtoons.com/en/fantasy/tower-of-god/viewer?title_no=95&episode_no=1">
                    <span class="subj"><span>Episode 1</span></span>
                    <span class="tx">#1</span>
                </a>
            </li>
        </ul>
    </body>
    </html>
    """

    mock_resp = MagicMock()
    mock_resp.text = sample_html
    mock_resp.raise_for_status = MagicMock()

    with patch("httpx.AsyncClient.get", new_callable=AsyncMock) as mock_get:
        mock_get.return_value = mock_resp
        meta = await ext.fetch_metadata("https://www.webtoons.com/en/fantasy/tower-of-god/list?title_no=95")

        assert meta.title == "Tower of God"
        assert meta.author == "SIU"
        assert meta.description == "Reach the top of the tower."
        assert meta.cover_url == "https://webtoon-phinf.pstatic.net/cover.jpg"
        assert len(meta.chapters) == 2
        assert meta.chapters[0].id == "1"
        assert meta.chapters[1].id == "2"

@pytest.mark.asyncio
async def test_webtoons_fetch_chapter_pages_mocked():
    ext = WebtoonsExtractor()
    sample_viewer_html = """
    <div id="_imageList">
        <img class="_images" data-url="https://webtoon-phinf.pstatic.net/img1.jpg" />
        <img class="_images" src="https://webtoon-phinf.pstatic.net/img2.jpg" />
    </div>
    """

    mock_resp = MagicMock()
    mock_resp.text = sample_viewer_html
    mock_resp.raise_for_status = MagicMock()

    with patch("httpx.AsyncClient.get", new_callable=AsyncMock) as mock_get:
        mock_get.return_value = mock_resp
        pages = await ext.fetch_chapter_pages(
            "https://www.webtoons.com/en/fantasy/tower-of-god/viewer?title_no=95&episode_no=1"
        )
        assert pages.chapter_id == "1"
        assert len(pages.pages) == 2
        assert "https://webtoon-phinf.pstatic.net/img1.jpg" in pages.pages
        assert "https://webtoon-phinf.pstatic.net/img2.jpg" in pages.pages
        assert "webtoons.com" in pages.headers["Referer"]

@pytest.mark.asyncio
async def test_mangadex_fetch_metadata_mocked():
    ext = MangaDexExtractor()
    manga_id = "a9667631-b79e-4ada-8706-46e2e2f18265"

    manga_json = {
        "data": {
            "id": manga_id,
            "attributes": {
                "title": {"en": "Solo Leveling"},
                "description": {"en": "Sung Jin-Woo awakens."},
                "status": "completed"
            },
            "relationships": [
                {
                    "type": "author",
                    "attributes": {"name": "Chugong"}
                },
                {
                    "type": "cover_art",
                    "attributes": {"fileName": "cover.jpg"}
                }
            ]
        }
    }

    feed_json = {
        "data": [
            {
                "id": "5fa21d45-6677-4a0b-8772-23c34fbc9599",
                "attributes": {
                    "chapter": "1",
                    "title": "Prologue",
                    "translatedLanguage": "en"
                }
            },
            {
                "id": "6eb32e56-7788-5b1c-9883-34d45ecd0600",
                "attributes": {
                    "chapter": "2",
                    "title": "D-Rank Dungeon",
                    "translatedLanguage": "en"
                }
            }
        ],
        "total": 2
    }

    async def mock_get(url, **kwargs):
        resp = MagicMock()
        resp.raise_for_status = MagicMock()
        resp.status_code = 200
        if f"/manga/{manga_id}/feed" in url:
            resp.json.return_value = feed_json
        elif f"/manga/{manga_id}" in url:
            resp.json.return_value = manga_json
        return resp

    with patch("httpx.AsyncClient.get", side_effect=mock_get):
        meta = await ext.fetch_metadata(f"https://mangadex.org/title/{manga_id}")
        assert meta.title == "Solo Leveling"
        assert meta.author == "Chugong"
        assert meta.status == "Completed"
        assert "cover.jpg" in meta.cover_url
        assert len(meta.chapters) == 2
        assert meta.chapters[0].chapter_number == "1"

@pytest.mark.asyncio
async def test_mangadex_fetch_chapter_pages_mocked():
    ext = MangaDexExtractor()
    chap_id = "5fa21d45-6677-4a0b-8772-23c34fbc9599"

    athome_json = {
        "baseUrl": "https://uploads.mangadex.org",
        "chapter": {
            "hash": "abc123hash",
            "data": ["01.png", "02.png", "03.png"]
        }
    }

    mock_resp = MagicMock()
    mock_resp.status_code = 200
    mock_resp.raise_for_status = MagicMock()
    mock_resp.json.return_value = athome_json

    with patch("httpx.AsyncClient.get", new_callable=AsyncMock) as mock_get:
        mock_get.return_value = mock_resp
        pages = await ext.fetch_chapter_pages(f"https://mangadex.org/chapter/{chap_id}")
        assert pages.chapter_id == chap_id
        assert len(pages.pages) == 3
        assert pages.pages[0] == "https://uploads.mangadex.org/data/abc123hash/01.png"
        assert "mangadex.org" in pages.headers["Referer"]

@pytest.mark.asyncio
async def test_generic_fetch_metadata_and_pages_mocked():
    ext = GenericExtractor()

    sample_html = """
    <!DOCTYPE html>
    <html>
    <head>
        <meta property="og:title" content="The Return of the Disaster-Class Hero - Read Online" />
        <meta property="og:description" content="Lee Gun was betrayed and trapped in the tower." />
        <meta property="og:image" content="https://example.com/covers/hero.jpg" />
        <meta name="author" content="Sanji" />
    </head>
    <body>
        <h1>The Return of the Disaster-Class Hero</h1>
        <div class="chapter-list">
            <a href="/manga/hero/chapter-1">Chapter 1</a>
            <a href="/manga/hero/chapter-2">Chapter 2</a>
            <a href="/manga/hero/chapter-3">Chapter 3</a>
        </div>
    </body>
    </html>
    """

    mock_resp = MagicMock()
    mock_resp.status_code = 200
    mock_resp.text = sample_html
    mock_resp.url = httpx.URL("https://example.com/manga/hero")
    mock_resp.raise_for_status = MagicMock()

    with patch("httpx.AsyncClient.get", new_callable=AsyncMock) as mock_get:
        mock_get.return_value = mock_resp
        meta = await ext.fetch_metadata("https://example.com/manga/hero")
        assert meta.title == "The Return of the Disaster-Class Hero"
        assert meta.cover_url == "https://example.com/covers/hero.jpg"
        assert len(meta.chapters) == 3
        assert meta.chapters[0].chapter_number == "1"
        assert meta.chapters[0].url == "https://example.com/manga/hero/chapter-1"

    # Test chapter reading page with lazy loaded images
    chapter_html = """
    <div class="reading-content">
        <img class="page" data-src="https://cdn.example.com/p01.jpg" src="data:image/svg+xml,loading" />
        <img class="page" data-original="https://cdn.example.com/p02.jpg" />
        <img class="ad-banner" src="https://cdn.example.com/ad_banner.png" />
        <img class="page" src="https://cdn.example.com/p03.jpg" />
    </div>
    """
    mock_chap_resp = MagicMock()
    mock_chap_resp.status_code = 200
    mock_chap_resp.text = chapter_html
    mock_chap_resp.url = httpx.URL("https://example.com/manga/hero/chapter-1")
    mock_chap_resp.raise_for_status = MagicMock()

    with patch("httpx.AsyncClient.get", new_callable=AsyncMock) as mock_get:
        mock_get.return_value = mock_chap_resp
        pages = await ext.fetch_chapter_pages("https://example.com/manga/hero/chapter-1")
        assert len(pages.pages) == 3
        assert pages.pages[0] == "https://cdn.example.com/p01.jpg"
        assert pages.pages[1] == "https://cdn.example.com/p02.jpg"
        assert pages.pages[2] == "https://cdn.example.com/p03.jpg"
        assert "https://cdn.example.com/ad_banner.png" not in pages.pages


@pytest.mark.asyncio
async def test_generic_extractor_paged_gallery_single_page_url_mocked():
    from pathlib import Path

    fixtures = Path(__file__).parent / "fixtures"
    pages_html = {
        "https://example.test/g/436247/1/": (fixtures / "gallery_page_1.html").read_text(encoding="utf-8"),
        "https://example.test/g/436247/2/": (fixtures / "gallery_page_2.html").read_text(encoding="utf-8"),
        "https://example.test/g/436247/3/": (fixtures / "gallery_page_3.html").read_text(encoding="utf-8"),
    }

    async def fake_get(url, *args, **kwargs):
        key = str(url)
        resp = MagicMock()
        resp.status_code = 200
        resp.text = pages_html[key]
        resp.url = httpx.URL(key)
        resp.raise_for_status = MagicMock()
        return resp

    ext = GenericExtractor()
    with patch("httpx.AsyncClient.get", new_callable=AsyncMock, side_effect=fake_get):
        meta = await ext.fetch_metadata("https://example.test/g/436247/1/")
        assert meta.kind == "chapter"
        assert meta.reading_mode == "paged"
        assert meta.image_count == 3
        assert len(meta.chapters) == 1

        pages = await ext.fetch_chapter_pages("https://example.test/g/436247/1/")
        assert pages.reading_mode == "paged"
        assert pages.pages == [
            "https://i.example.test/galleries/436247/1.jpg",
            "https://i.example.test/galleries/436247/2.jpg",
            "https://i.example.test/galleries/436247/3.jpg",
        ]
        assert "https://static.example.test/media/header_strip_00.jpg" not in pages.pages

