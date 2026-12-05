use crate::candidates::{
    CandidatesResult, PagedGalleryInfo, detect_paged_gallery, extract_declared_total_pages,
    extract_image_candidates, extract_nav_card_count, find_start_reading_link,
};
use mangadl_core::models::ChapterInfo;
use scraper::Html;
use url::Url;

/// Phân loại cấu trúc của một trang HTML đã tải (hoặc từ WebView2/CDP).
#[derive(Debug, Clone)]
pub enum PageKind {
    Listing,
    Series,
    ReaderVertical,
    ReaderPaged { gallery: PagedGalleryInfo },
    Unknown,
}

impl PageKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Listing => "listing",
            Self::Series => "series",
            Self::ReaderVertical => "chapter",
            Self::ReaderPaged { .. } => "chapter",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone)]
pub struct PageClassification {
    pub kind: PageKind,
    pub candidates: CandidatesResult,
    pub chapters: Vec<ChapterInfo>,
    pub in_chapter_container: bool,
    pub start_reading_url: Option<String>,
    pub declared_total_pages: Option<usize>,
}

const LISTING_PATH_SEGMENTS: &[&str] = &[
    "convention",
    "tag",
    "tags",
    "genre",
    "genres",
    "category",
    "categories",
    "parody",
    "parodies",
    "artist",
    "artists",
    "author",
    "authors",
    "character",
    "characters",
    "group",
    "groups",
    "language",
    "languages",
    "search",
    "the-loai",
    "danh-sach",
    "tim-kiem",
];

fn has_listing_url_signal(url: &str) -> bool {
    let Ok(parsed) = Url::parse(url) else {
        return false;
    };
    let seg_match = parsed.path().split('/').any(|seg| {
        let low = seg.trim().to_ascii_lowercase();
        LISTING_PATH_SEGMENTS.contains(&low.as_str())
    });
    if seg_match {
        return true;
    }
    parsed.query_pairs().any(|(k, v)| {
        !v.trim().is_empty() && matches!(k.to_ascii_lowercase().as_str(), "s" | "q" | "keyword" | "search")
    })
}

/// Phân loại trang thống nhất dựa trên URL, gallery phân trang, danh sách chương và cụm ảnh.
/// Được dùng chung cho cả luồng HTTP và các BrowserBackend (WebView2 / CDP).
#[allow(clippy::too_many_arguments)]
pub fn classify_page(
    doc: &Html,
    html: &str,
    final_url: &str,
    chapters: Vec<ChapterInfo>,
    in_chapter_container: bool,
    url_looks_like_chapter: bool,
    kind_hint: Option<&str>,
) -> PageClassification {
    let hint = kind_hint.unwrap_or("").trim().to_ascii_lowercase();
    let declared_total_pages = extract_declared_total_pages(doc);
    let has_series_list =
        chapters.len() >= 3 || (!chapters.is_empty() && in_chapter_container);

    // Chặn sớm trang taxonomy/listing dù có kind_hint="chapter" hay có link đánh số paginator.
    if !url_looks_like_chapter && !has_series_list && has_listing_url_signal(final_url) {
        return PageClassification {
            kind: PageKind::Listing,
            candidates: CandidatesResult {
                pages: Vec::new(),
                confidence: 0.0,
                reading_mode: "unknown".to_string(),
                candidate_count: 0,
            },
            chapters: Vec::new(),
            in_chapter_container,
            start_reading_url: None,
            declared_total_pages,
        };
    }

    if hint != "series"
        && let Some(gallery) = detect_paged_gallery(doc, final_url)
    {
        return PageClassification {
            kind: PageKind::ReaderPaged { gallery },
            candidates: CandidatesResult {
                pages: Vec::new(),
                confidence: 0.9,
                reading_mode: "paged".to_string(),
                candidate_count: 0,
            },
            chapters: Vec::new(),
            in_chapter_container,
            start_reading_url: None,
            declared_total_pages,
        };
    }

    let candidates = extract_image_candidates(html, final_url);
    let start_reading_url = if hint != "series" && chapters.is_empty() {
        find_start_reading_link(doc, final_url)
    } else {
        None
    };

    let nav_listing = !url_looks_like_chapter
        && !has_series_list
        && extract_nav_card_count(html, final_url) >= 3
        && candidates.pages.len() < 3;

    let kind = if nav_listing {
        PageKind::Listing
    } else if hint == "series" {
        if chapters.is_empty() {
            PageKind::Unknown
        } else {
            PageKind::Series
        }
    } else if hint == "chapter" {
        if !candidates.pages.is_empty() && candidates.confidence >= 0.25 {
            PageKind::ReaderVertical
        } else {
            PageKind::Unknown
        }
    } else if !url_looks_like_chapter
        && has_series_list
        && (candidates.pages.len() < 5 || candidates.confidence < 0.5)
    {
        PageKind::Series
    } else if candidates.pages.len() >= 3
        && candidates.confidence >= 0.5
        && (chapters.len() < 3
            || url_looks_like_chapter
            || candidates.pages.len() >= chapters.len())
    {
        PageKind::ReaderVertical
    } else if has_series_list
        && (candidates.pages.len() < 3
            || candidates.confidence < 0.5
            || !url_looks_like_chapter)
    {
        PageKind::Series
    } else {
        PageKind::Unknown
    };

    PageClassification {
        kind,
        candidates,
        chapters,
        in_chapter_container,
        start_reading_url,
        declared_total_pages,
    }
}

/// Phân loại trực tiếp từ chuỗi HTML thô/DOM (dùng chung cho BrowserBackend: WebView2 / CDP).
pub fn classify_html(html: &str, final_url: &str, kind_hint: Option<&str>) -> PageClassification {
    let doc = Html::parse_document(html);
    let (chapters, in_chapter_container) =
        crate::GenericExtractor::new().extract_chapters_with_scope(&doc, final_url);
    let path = Url::parse(final_url)
        .map(|u| u.path().to_string())
        .unwrap_or_default();
    let url_looks_like_chapter = crate::generic::CHAPTER_REGEX.is_match(&path);
    classify_page(
        &doc,
        html,
        final_url,
        chapters,
        in_chapter_container,
        url_looks_like_chapter,
        kind_hint,
    )
}
