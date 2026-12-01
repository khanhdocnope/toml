from pathlib import Path
from unittest.mock import AsyncMock, MagicMock, patch

from bs4 import BeautifulSoup
import httpx
import pytest

from app.extractors.candidates import (
    derive_gallery_image_urls,
    detect_paged_gallery,
    extract_gallery_thumbnail_extensions,
    extract_image_candidates,
    filter_repeated_warning_images,
)
from app.extractors.generic import GenericExtractor
from app.extractors.pw_extractor import is_cloudflare_challenge

FIXTURES_DIR = Path(__file__).parent / "fixtures"


def _read_fixture(name: str) -> str:
    return (FIXTURES_DIR / name).read_text(encoding="utf-8")


def test_candidates_case1_lazy_load_attrs():
    html = _read_fixture("chapter_lazy_load.html")
    res = extract_image_candidates(html, "https://example.test/manga/hero/chapter-5")
    assert len(res["pages"]) == 5
    assert res["pages"] == [
        "https://img.example.test/comics/hero/ch05/001.jpg",
        "https://img.example.test/comics/hero/ch05/002.jpg",
        "https://img.example.test/comics/hero/ch05/003.jpg",
        "https://img.example.test/comics/hero/ch05/004.jpg",
        "https://img.example.test/comics/hero/ch05/005.jpg",
    ]
    assert res["reading_mode"] == "vertical"


def test_candidates_case2_srcset_picks_max_resolution():
    html = _read_fixture("chapter_srcset_noscript.html")
    res = extract_image_candidates(html, "https://example.test/manga/hero/chapter-10")
    assert "https://img.example.test/ch10/page_01_1600w.webp" in res["pages"]
    assert "https://img.example.test/ch10/page_02_2x.png" in res["pages"]
    assert "https://img.example.test/ch10/page_03_1400w.avif" in res["pages"]
    assert "https://img.example.test/ch10/page_01_400w.webp" not in res["pages"]


def test_candidates_case3_noscript_fallback():
    html = _read_fixture("chapter_srcset_noscript.html")
    res = extract_image_candidates(html, "https://example.test/manga/hero/chapter-10")
    assert "https://img.example.test/ch10/page_04_1600w.jpg" in res["pages"]
    assert len(res["pages"]) == 4


def test_candidates_case4_json_embedded_next_data():
    html = _read_fixture("chapter_next_data.html")
    res = extract_image_candidates(html, "https://example.test/series/99/chapter-7")
    assert res["pages"] == [
        "https://cdn.example.test/series/99/ch7/001.webp",
        "https://cdn.example.test/series/99/ch7/002.webp",
        "https://cdn.example.test/series/99/ch7/003.webp",
        "https://cdn.example.test/series/99/ch7/004.webp",
    ]
    assert res["confidence"] >= 0.7


def test_candidates_case5_ad_logo_icon_filtering():
    html = _read_fixture("chapter_lazy_load.html")
    res = extract_image_candidates(html, "https://example.test/manga/hero/chapter-5")
    joined = " ".join(res["pages"])
    assert "logo.png" not in joined
    assert "avatar_default.png" not in joined
    assert "banner-ad" not in joined
    assert "icon-star.png" not in joined
    assert "badge-verified.png" not in joined
    assert "loading-spinner.gif" not in joined


def test_candidates_case6_cluster_confidence_high_vs_low():
    high_html = _read_fixture("chapter_lazy_load.html")
    high_res = extract_image_candidates(high_html, "https://example.test/manga/hero/chapter-5")
    assert high_res["confidence"] >= 0.75

    low_html = """
    <html><body>
      <img src="https://cdn.example.test/assets/logo.png" width="40" height="40" />
    </body></html>
    """
    low_res = extract_image_candidates(low_html, "https://example.test/empty")
    assert low_res["confidence"] < 0.5


@pytest.mark.asyncio
async def test_generic_extractor_series_fixture_and_cloudflare_detection():
    series_html = _read_fixture("series_list.html")
    ext = GenericExtractor()

    mock_resp = MagicMock()
    mock_resp.status_code = 200
    mock_resp.text = series_html
    mock_resp.url = httpx.URL("https://example.test/truyen/hiep-si-bong-dem")
    mock_resp.raise_for_status = MagicMock()

    with patch("httpx.AsyncClient.get", new_callable=AsyncMock) as mock_get:
        mock_get.return_value = mock_resp
        meta = await ext.fetch_metadata("https://example.test/truyen/hiep-si-bong-dem")

    assert meta.kind == "series"
    assert meta.title == "Hiệp Sĩ Bóng Đêm"
    assert meta.author == "Nguyễn Văn A"
    assert [c.chapter_number for c in meta.chapters] == ["1", "12", "12-2", "12.5", "13"]

    cf_html = _read_fixture("cloudflare_challenge.html")
    assert is_cloudflare_challenge(cf_html, 403) is True
    assert is_cloudflare_challenge(series_html, 200) is False


def test_candidates_single_page_chapter_ignores_comment_avatars():
    html = """
    <html><body>
      <div class="chapter_content">
        <div class="page-chapter">
          <img src="https://s135.example.test/11262/0/0.jpg" alt="Trang 1" />
        </div>
      </div>
      <section class="comment-list" id="binh-luan">
        <figure class="avartar-comment"><img src="https://avatar.example.test/160x160/avatar_1743339701.jpg" /></figure>
        <figure class="avartar-comment"><img src="https://avatar.example.test/160x160/avatar_1743339702.jpg" /></figure>
        <figure class="avartar-comment"><img src="https://avatar.example.test/160x160/avatar_1743339703.jpg" /></figure>
        <figure class="avartar-comment"><img src="https://avatar.example.test/160x160/avatar_1743339704.jpg" /></figure>
        <figure class="avartar-comment"><img src="https://avatar.example.test/160x160/avatar_1743339705.jpg" /></figure>
        <figure class="avartar-comment"><img src="https://avatar.example.test/160x160/avatar_1743339706.jpg" /></figure>
      </section>
    </body></html>
    """
    res = extract_image_candidates(html, "https://example.test/truyen-tranh/van-co-chap-0")
    assert res["pages"] == ["https://s135.example.test/11262/0/0.jpg"]
    assert res["confidence"] > 0.0

    # Avatars-only page must return empty pages & confidence 0.0 (never fallback to rejected avatars)
    avatars_only_html = """
    <html><body>
      <section class="comment-list">
        <figure class="avartar-comment"><img src="https://avatar.example.test/160x160/avatar_1.jpg" /></figure>
        <figure class="avartar-comment"><img src="https://avatar.example.test/160x160/avatar_2.jpg" /></figure>
        <figure class="avartar-comment"><img src="https://avatar.example.test/160x160/avatar_3.jpg" /></figure>
        <figure class="avartar-comment"><img src="https://avatar.example.test/160x160/avatar_4.jpg" /></figure>
        <figure class="avartar-comment"><img src="https://avatar.example.test/160x160/avatar_5.jpg" /></figure>
        <figure class="avartar-comment"><img src="https://avatar.example.test/160x160/avatar_6.jpg" /></figure>
      </section>
    </body></html>
    """
    res_only = extract_image_candidates(avatars_only_html, "https://example.test/truyen-tranh/empty")
    assert res_only["pages"] == []
    assert res_only["confidence"] == 0.0


def test_detect_paged_gallery_overview_and_reader_page():
    overview_html = _read_fixture("gallery_overview.html")
    soup_overview = BeautifulSoup(overview_html, "html.parser")
    info_overview = detect_paged_gallery(soup_overview, "https://example.test/g/436247/")
    assert info_overview is not None
    assert info_overview["is_overview"] is True
    assert info_overview["total_pages"] == 3
    assert info_overview["gallery_url"] == "https://example.test/g/436247/"
    assert info_overview["page_urls"] == [
        "https://example.test/g/436247/1/",
        "https://example.test/g/436247/2/",
        "https://example.test/g/436247/3/",
    ]

    page1_html = _read_fixture("gallery_page_1.html")
    soup_p1 = BeautifulSoup(page1_html, "html.parser")
    info_p1 = detect_paged_gallery(soup_p1, "https://example.test/g/436247/1/")
    assert info_p1 is not None
    assert info_p1["is_overview"] is False
    assert info_p1["total_pages"] == 3
    assert info_p1["page_urls"] == info_overview["page_urls"]

    # Normal multi-chapter series page must not be misclassified as a paged gallery
    series_html = _read_fixture("series_list.html")
    assert detect_paged_gallery(BeautifulSoup(series_html, "html.parser"), "https://example.test/truyen/hiep-si-bong-dem") is None


def test_filter_repeated_warning_images():
    warning = "https://static.example.test/media/header_strip_00.jpg"
    per_page = [
        [warning, "https://i.example.test/galleries/436247/1.jpg"],
        [warning, "https://i.example.test/galleries/436247/2.jpg"],
        [warning, "https://i.example.test/galleries/436247/3.jpg"],
    ]
    filtered = filter_repeated_warning_images(per_page)
    assert filtered == [
        "https://i.example.test/galleries/436247/1.jpg",
        "https://i.example.test/galleries/436247/2.jpg",
        "https://i.example.test/galleries/436247/3.jpg",
    ]


@pytest.mark.asyncio
async def test_generic_extractor_paged_gallery_overview_and_pages():
    pages_html = {
        "https://example.test/g/436247/": _read_fixture("gallery_overview.html"),
        "https://example.test/g/436247/1/": _read_fixture("gallery_page_1.html"),
        "https://example.test/g/436247/2/": _read_fixture("gallery_page_2.html"),
        "https://example.test/g/436247/3/": _read_fixture("gallery_page_3.html"),
    }

    visited_urls = []

    async def fake_get(url, *args, **kwargs):
        key = str(url)
        visited_urls.append(key)
        resp = MagicMock()
        resp.status_code = 200
        resp.text = pages_html[key]
        resp.url = httpx.URL(key)
        resp.raise_for_status = MagicMock()
        return resp

    ext = GenericExtractor()
    with patch("httpx.AsyncClient.get", new_callable=AsyncMock, side_effect=fake_get):
        meta = await ext.fetch_metadata("https://example.test/g/436247/")
        assert meta.kind == "chapter"
        assert meta.reading_mode == "paged"
        assert meta.image_count == 3
        assert len(meta.chapters) == 1
        assert meta.chapters[0].url == "https://example.test/g/436247/"

        visited_urls.clear()
        pages = await ext.fetch_chapter_pages("https://example.test/g/436247/")
        assert pages.reading_mode == "paged"
        assert pages.derived_gallery is True
        assert "https://example.test/g/436247/3/" not in visited_urls
        assert pages.pages == [
            "https://i.example.test/galleries/436247/1.jpg",
            "https://i.example.test/galleries/436247/2.jpg",
            "https://i.example.test/galleries/436247/3.jpg",
        ]
        assert "https://static.example.test/media/header_strip_00.jpg" not in pages.pages


def test_derive_gallery_image_urls_mixed_extensions_and_cdn_shards():
    html_ov = """
    <html><body>
      <a href="/g/436247/1/"><img src="https://t1.example.test/galleries/2429375/1t.jpg" /></a>
      <a href="/g/436247/2/"><img data-src="https://t2.example.test/galleries/2429375/2t.png" /></a>
      <a href="/g/436247/3/"><img data-src="https://t3.example.test/galleries/2429375/3t.webp" /></a>
      <a href="/g/436247/4/"><img src="https://t1.example.test/galleries/2429375/4t.jpg" /></a>
    </body></html>
    """
    ext_map = extract_gallery_thumbnail_extensions(
        BeautifulSoup(html_ov, "html.parser"),
        "https://example.test/g/436247/",
    )
    assert ext_map == {1: ".jpg", 2: ".png", 3: ".webp", 4: ".jpg"}

    warn = "https://static.example.test/media/header_strip_00.jpg"
    derived = derive_gallery_image_urls(
        [warn, "https://i1.example.test/galleries/2429375/1.jpg"],
        [warn, "https://i3.example.test/galleries/2429375/2.png"],
        total_pages=4,
        ext_map=ext_map,
    )
    assert derived == [
        "https://i1.example.test/galleries/2429375/1.jpg",
        "https://i3.example.test/galleries/2429375/2.png",
        "https://i1.example.test/galleries/2429375/3.webp",
        "https://i3.example.test/galleries/2429375/4.jpg",
    ]


def test_candidates_reject_external_ad_links_and_wide_strip_banners():
    html = """
    <html><body>
      <div id="top-banner-info-container">
        <a target="_blank" rel="dofollow" href="https://rikvip.example/">
          <img src="https://ads-cdn.other.test/promo_1.jpg" width="728" height="90" />
        </a>
        <a target="_blank" href="https://win79.example/">
          <img src="https://ads-cdn.other.test/promo_2.jpg" />
        </a>
        <a target="_blank" href="https://sunwin.example/">
          <img src="https://ads-cdn.other.test/promo_3.jpg" />
        </a>
      </div>
      <div class="chapter-content">
        <a href="/truyen-tranh/demo-chap-2"><img src="https://cdn.example.test/ch1/001.jpg" width="800" height="1200" /></a>
        <a href="https://cdn.example.test/ch1/002.jpg"><img src="https://cdn.example.test/ch1/002.jpg" width="800" height="1200" /></a>
        <img src="https://cdn.example.test/ch1/003.jpg" width="800" height="1200" />
        <img src="https://cdn.example.test/ch1/004.jpg" width="800" height="120" />
      </div>
      <div id="catfish-banner-info-container">
        <img src="https://static.example.test/media/floating_1.jpg" />
      </div>
    </body></html>
    """
    res = extract_image_candidates(html, "https://example.test/truyen-tranh/demo-chap-1")
    assert res["pages"] == [
        "https://cdn.example.test/ch1/001.jpg",
        "https://cdn.example.test/ch1/002.jpg",
        "https://cdn.example.test/ch1/003.jpg",
    ]


@pytest.mark.asyncio
async def test_generic_extractor_single_chapter_series_and_kind_hint():
    one_chap_series_html = """
    <html>
      <head>
        <title>Truyện Demo - TruyenQQ</title>
        <meta property="og:image" content="https://i178.example.test/cover.png" />
      </head>
      <body>
        <h1>Truyện Demo</h1>
        <div class="detail-info">
          <img src="https://i178.example.test/cover.png" />
        </div>
        <div id="top-banner-info-container">
          <a target="_blank" href="https://rikvip.example/"><img src="https://ad.other.test/b1.jpg" /></a>
          <a target="_blank" href="https://win79.example/"><img src="https://ad.other.test/b2.jpg" /></a>
          <a target="_blank" href="https://sunwin.example/"><img src="https://ad.other.test/b3.jpg" /></a>
          <a target="_blank" href="https://gemwin.example/"><img src="https://ad.other.test/b4.jpg" /></a>
        </div>
        <div class="list_chapter">
          <div class="works-chapter-list">
            <div class="works-chapter-item">
              <a href="/truyen-tranh/truyen-demo-22807-chap-1">Chương 1</a>
            </div>
          </div>
        </div>
      </body>
    </html>
    """
    ext = GenericExtractor()

    mock_resp = MagicMock()
    mock_resp.status_code = 200
    mock_resp.text = one_chap_series_html
    mock_resp.url = httpx.URL("https://example.test/truyen-tranh/truyen-demo-22807")
    mock_resp.raise_for_status = MagicMock()

    with patch("httpx.AsyncClient.get", new_callable=AsyncMock, return_value=mock_resp):
        meta = await ext.fetch_metadata("https://example.test/truyen-tranh/truyen-demo-22807")

    assert meta.kind == "series"
    assert len(meta.chapters) == 1
    assert meta.chapters[0].chapter_number == "1"
    assert meta.chapters[0].url == "https://example.test/truyen-tranh/truyen-demo-22807-chap-1"

    # Explicit kind_hint="series" works even when chapter container is absent and <3 chapters exist
    ambiguous_html = """
    <html><body>
      <h1>Truyện 1 Chap</h1>
      <img src="https://cdn.example.test/a1.jpg" width="800" height="1200" />
      <img src="https://cdn.example.test/a2.jpg" width="800" height="1200" />
      <img src="https://cdn.example.test/a3.jpg" width="800" height="1200" />
      <a href="/doc/truyen-1-chap-1">Chương 1</a>
    </body></html>
    """
    mock_resp2 = MagicMock()
    mock_resp2.status_code = 200
    mock_resp2.text = ambiguous_html
    mock_resp2.url = httpx.URL("https://example.test/truyen/truyen-1")
    mock_resp2.raise_for_status = MagicMock()

    with patch("httpx.AsyncClient.get", new_callable=AsyncMock, return_value=mock_resp2):
        forced_series = await ext.fetch_metadata(
            "https://example.test/truyen/truyen-1", kind_hint="series"
        )
        forced_chapter = await ext.fetch_metadata(
            "https://example.test/truyen/truyen-1", kind_hint="chapter"
        )

    assert forced_series.kind == "series"
    assert len(forced_series.chapters) == 1
    assert forced_chapter.kind == "chapter"
    assert forced_chapter.image_count == 3
