from abc import ABC, abstractmethod
from dataclasses import dataclass, field
from typing import Optional, List, Dict, Any
import importlib


@dataclass
class ChapterInfo:
    id: str
    title: str
    chapter_number: str
    url: str
    upload_date: Optional[str] = None


@dataclass
class MangaMetadata:
    id: str
    title: str
    description: str
    cover_url: str
    author: str
    status: str
    source: str
    chapters: List[ChapterInfo]
    url: str
    kind: str = "series"          # chapter | series | unknown
    reading_mode: str = "unknown" # paged | vertical | unknown
    confidence: float = 1.0
    site: str = ""
    image_count: Optional[int] = None


@dataclass
class ChapterPages:
    chapter_id: str
    chapter_title: str
    pages: List[str]
    headers: Dict[str, str] = field(default_factory=dict)
    reading_mode: str = "unknown" # paged | vertical | unknown
    mode: str = "http"            # http | playwright
    confidence: float = 1.0
    derived_gallery: bool = False


class _FallbackAppError(Exception):
    """Fallback exception used only if app.errors is not yet available."""

    def __init__(self, code: str, message: str = "", hint: str = "", http_status: int = 400):
        super().__init__(message or code)
        self.code = code
        self.message = message or code
        self.hint = hint
        self.http_status = http_status


def make_app_error(
    code: str,
    message: str = "",
    hint: str = "",
    http_status: int = 400,
) -> Exception:
    """Create an AppError instance, dynamically resolving app.errors.AppError if available."""
    try:
        mod = importlib.import_module("app.errors")
        err_cls = getattr(mod, "AppError", None)
        if err_cls is not None:
            try:
                return err_cls(code=code, message=message, hint=hint, http_status=http_status)
            except TypeError:
                try:
                    return err_cls(code, message)
                except TypeError:
                    return err_cls(code)
    except ImportError:
        pass
    return _FallbackAppError(code=code, message=message, hint=hint, http_status=http_status)


def get_app_error_class() -> type:
    """Return app.errors.AppError if available, otherwise fallback."""
    try:
        mod = importlib.import_module("app.errors")
        err_cls = getattr(mod, "AppError", None)
        if err_cls is not None:
            return err_cls
    except ImportError:
        pass
    return _FallbackAppError


def get_domain_httpx_cookies(domain: str) -> Dict[str, str]:
    """Load cookies dict {name: value} for a domain if app.services.cookies is available."""
    if not domain:
        return {}
    try:
        mod = importlib.import_module("app.services.cookies")
        fn = getattr(mod, "get_httpx_cookies", None)
        if fn is not None:
            return fn(domain) or {}
    except Exception:
        pass
    return {}


def get_domain_cookies_list(domain: str) -> List[Dict[str, Any]]:
    """Load cookie dicts list for Playwright context if app.services.cookies is available."""
    if not domain:
        return []
    try:
        mod = importlib.import_module("app.services.cookies")
        fn = getattr(mod, "load_cookies", None)
        if fn is not None:
            return fn(domain) or []
    except Exception:
        pass
    return []


def get_domain_user_agent(domain: str) -> Optional[str]:
    """Load persisted User-Agent for a domain if available."""
    if not domain:
        return None
    try:
        mod = importlib.import_module("app.services.cookies")
        fn = getattr(mod, "load_domain_user_agent", None)
        if fn is not None:
            return fn(domain)
    except Exception:
        pass
    return None


class BaseExtractor(ABC):
    @classmethod
    @abstractmethod
    def can_handle(cls, url: str) -> bool:
        """Check if this extractor can handle the given URL."""
        pass

    @abstractmethod
    async def fetch_metadata(self, url: str) -> MangaMetadata:
        """Fetch manga metadata and chapter list from the URL."""
        pass

    @abstractmethod
    async def fetch_chapter_pages(self, chapter_url_or_id: str) -> ChapterPages:
        """Fetch list of image URLs and required headers for a specific chapter."""
        pass
