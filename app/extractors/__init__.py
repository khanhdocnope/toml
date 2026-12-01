from typing import List, Type

from app.extractors.base import BaseExtractor, MangaMetadata, ChapterInfo, ChapterPages
from app.extractors.browser import (
    PlaywrightPool,
    cancel_interactive_verification,
    is_playwright_installed,
    open_interactive_verification,
    playwright_pool,
)
from app.extractors.candidates import (
    derive_gallery_image_urls,
    detect_paged_gallery,
    detect_reading_mode,
    extract_gallery_thumbnail_extensions,
    extract_image_candidates,
    filter_repeated_warning_images,
)
from app.extractors.generic import GenericExtractor
from app.extractors.mangadex import MangaDexExtractor
from app.extractors.pw_extractor import (
    PlaywrightExtractor,
    download_via_playwright,
    extract_chapter_via_playwright,
    fetch_series_html_via_playwright,
    is_cloudflare_challenge,
)
from app.extractors.webtoons import WebtoonsExtractor

# Dedicated extractors first; GenericExtractor acts as universal fallback for any website
EXTRACTORS: List[Type[BaseExtractor]] = [
    WebtoonsExtractor,
    MangaDexExtractor,
    GenericExtractor,
]


def get_extractor(url: str) -> BaseExtractor:
    for extractor_cls in EXTRACTORS:
        if extractor_cls.can_handle(url):
            return extractor_cls()
    raise ValueError(f"No supported extractor found for URL: {url}")


__all__ = [
    "BaseExtractor",
    "MangaMetadata",
    "ChapterInfo",
    "ChapterPages",
    "WebtoonsExtractor",
    "MangaDexExtractor",
    "GenericExtractor",
    "PlaywrightPool",
    "playwright_pool",
    "is_playwright_installed",
    "open_interactive_verification",
    "cancel_interactive_verification",
    "PlaywrightExtractor",
    "extract_chapter_via_playwright",
    "fetch_series_html_via_playwright",
    "download_via_playwright",
    "is_cloudflare_challenge",
    "extract_image_candidates",
    "detect_paged_gallery",
    "filter_repeated_warning_images",
    "detect_reading_mode",
    "EXTRACTORS",
    "get_extractor",
]
