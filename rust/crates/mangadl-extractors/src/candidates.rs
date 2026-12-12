use fancy_regex::Regex as FancyRegex;
use regex::Regex;
use scraper::{ElementRef, Html, Selector};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use url::Url;

static NEGATIVE_KEYWORD_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(?:^|[^a-z0-9])(logo|avatars?|avartars?|banner|ads?|advert|icon|sprite|thumb(?:nail)?|badge|button|btn|loading|spinner|emo(?:ji)?s?|sticker|gravatar|placeholder|blank|pixel|comments?|binh[-_]?luan)(?:[^a-z0-9]|$)",
    )
    .expect("negative keyword regex")
});

static SMALL_DIM_URL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[^a-z0-9])(\d{2,3})x(\d{2,3})(?:[^a-z0-9]|$)").expect("small dim regex")
});

static NON_PAGE_EXT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\.(?:svg|ico|css|js|html|htm|woff2?|ttf|eot|mp4|webm)(?:\?|$)")
        .expect("non page ext regex")
});

static SCRIPT_IMAGE_URL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)https?://[^"'\s<>\\]+\.(?:jpe?g|png|webp|avif)(?:\?[^"'\s<>\\]*)?"#)
        .expect("script image regex")
});

static READER_HINT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:read(?:ing|er)?|chapter|chap|viewer|comic|manga|vung[-_]?doc|page[-_]?chapter|chapter[-_]?page)")
        .expect("reader hint regex")
});

static PAGED_HINT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:single[-_]?page|paged|prev[-_]?page|next[-_]?page|page[-_]?select|pager|trang[-_]?sau|next[-_]?btn)")
        .expect("paged hint regex")
});

static VERTICAL_HINT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:vertical|webtoon|long[-_]?strip|scroll|vung[-_]?doc|infinite)")
        .expect("vertical hint regex")
});

static SRCSET_SPLIT_RE: LazyLock<FancyRegex> = LazyLock::new(|| {
    FancyRegex::new(r",\s*(?=(?:https?:|//|/|\S+\s+\d+(?:\.\d+)?[wx]|[^\s,]+))")
        .expect("srcset lookahead regex")
});

static PAGED_OF_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b(\d+)\s+(?:of|/)\s+(\d+)\b").expect("paged_of"));
static TOTAL_PAGES_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b(\d+)\s+pages?\b").expect("total_pages"));
static CHAPTER_WORD_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:ch(?:ap(?:ter)?)?|chuong|chương|tập|tap|ep(?:isode)?)").expect("chapter word")
});

static TRAILING_DIGITS_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(.*?)(\d+)$").expect("trailing digits"));
static ANY_DIGITS_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d+").expect("any digits"));
static HASH_FULL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\A[0-9a-fA-F_-]+\z").expect("hash full"));
static HEX_FULL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\A[0-9a-fA-F]+\z").expect("hex full"));
static EMBEDDED_NUM_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^([a-zA-Z_-]+?)[_-]?\d+[_-][a-zA-Z0-9_-]+$").expect("embedded num")
});
static JSON_IMG_EXT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\.(?:jpe?g|png|webp|avif)(?:\?|$)").expect("json img ext"));
static DIRECT_IMAGE_EXT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\.(?:jpe?g|png|webp|avif|gif)(?:\?|$)").expect("direct img ext"));

pub const IMG_LAZY_ATTRS: &[&str] = &[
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
];

const VALID_IMAGE_EXTS: &[&str] = &[".jpg", ".jpeg", ".png", ".webp", ".avif", ".gif"];

pub fn is_negative_url(url: &str) -> bool {
    NEGATIVE_KEYWORD_RE.is_match(url)
}

#[derive(Debug, Clone)]
pub struct ImageCandidate {
    pub url: String,
    pub dom_order: usize,
    pub parent_key: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub meta_text: String,
    pub ancestor_text: String,
    pub is_ad_link: bool,
    pub is_nav_link: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CandidatesResult {
    pub pages: Vec<String>,
    pub confidence: f64,
    pub reading_mode: String,
    pub candidate_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PagedGalleryInfo {
    pub gallery_url: String,
    pub page_urls: Vec<String>,
    pub total_pages: usize,
    pub is_overview: bool,
}

fn parse_int_attr(val: Option<&str>) -> Option<u32> {
    let raw = val?.trim().to_ascii_lowercase();
    let s = raw.strip_suffix("px").unwrap_or(&raw).trim();
    let f = s.parse::<f64>().ok()?;
    let n = f as i64;
    if n > 0 { Some(n as u32) } else { None }
}

fn split_srcset_entries(srcset: &str) -> Vec<&str> {
    let trimmed = srcset.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let mut entries = Vec::new();
    let mut last = 0usize;
    for mat in SRCSET_SPLIT_RE.find_iter(trimmed).flatten() {
        entries.push(&trimmed[last..mat.start()]);
        last = mat.end();
    }
    if last <= trimmed.len() {
        entries.push(&trimmed[last..]);
    }
    entries
}

pub fn pick_best_from_srcset(srcset: &str) -> Option<String> {
    if srcset.trim().is_empty() {
        return None;
    }
    let mut best_url: Option<String> = None;
    let mut best_score = -1.0_f64;

    for entry in split_srcset_entries(srcset) {
        let parts: Vec<&str> = entry.split_whitespace().collect();
        if parts.is_empty() {
            continue;
        }
        let url = parts[0].trim();
        if url.is_empty() || url.starts_with("data:") {
            continue;
        }
        let mut score = 1.0_f64;
        if parts.len() >= 2 {
            let desc = parts[parts.len() - 1].to_ascii_lowercase();
            if let Some(w_str) = desc.strip_suffix('w')
                && let Ok(w) = w_str.parse::<f64>()
            {
                score = w;
            } else if let Some(x_str) = desc.strip_suffix('x')
                && let Ok(x) = x_str.parse::<f64>()
            {
                score = x * 1000.0;
            }
        }
        if score > best_score {
            best_score = score;
            best_url = Some(url.to_string());
        }
    }
    best_url
}

fn extract_url_from_tag(tag: &ElementRef<'_>) -> Option<String> {
    for attr in IMG_LAZY_ATTRS {
        let Some(raw) = tag.value().attr(attr) else {
            continue;
        };
        let val = raw.trim();
        if val.is_empty()
            || val.starts_with("data:")
            || val.starts_with("javascript:")
            || val.starts_with("blob:")
        {
            continue;
        }
        if attr.contains("srcset") {
            if let Some(picked) = pick_best_from_srcset(val) {
                return Some(picked);
            }
        } else if val.contains(',')
            && (val.contains(" w") || val.contains("w,") || val.contains("x,") || val.contains(" 2x") || val.contains(" 3x"))
        {
            if let Some(picked) = pick_best_from_srcset(val) {
                return Some(picked);
            }
        } else {
            return Some(val.to_string());
        }
    }
    None
}

fn parent_signature(tag: &ElementRef<'_>) -> String {
    let mut cur = tag.parent();
    while let Some(node) = cur {
        if let Some(el) = ElementRef::wrap(node) {
            let name = el.value().name();
            if matches!(
                name,
                "div" | "section" | "main" | "article" | "ul" | "ol" | "figure" | "body"
            ) {
                let el_id = el.value().attr("id").unwrap_or("");
                let el_cls = el.value().attr("class").unwrap_or("");
                return format!("{name}#{el_id}.{el_cls}@{:?}", el.id());
            }
        }
        cur = node.parent();
    }
    "root".to_string()
}

fn ancestor_meta_text(tag: &ElementRef<'_>, max_ancestors: usize) -> String {
    let mut parts = Vec::new();
    let mut cur = tag.parent();
    let mut found = 0usize;
    while let Some(node) = cur
        && found < max_ancestors
    {
        if let Some(el) = ElementRef::wrap(node)
            && matches!(
                el.value().name(),
                "div" | "section" | "figure" | "ul" | "aside" | "footer" | "header"
            )
        {
            let cls = el.value().attr("class").unwrap_or("").trim();
            let el_id = el.value().attr("id").unwrap_or("").trim();
            if !cls.is_empty() || !el_id.is_empty() {
                parts.push(format!("{cls} {el_id}").trim().to_string());
            }
            found += 1;
        }
        cur = node.parent();
    }
    parts.join(" ").to_ascii_lowercase()
}

fn tag_meta_text(tag: &ElementRef<'_>, url: &str) -> String {
    let cls = tag.value().attr("class").unwrap_or("");
    let el_id = tag.value().attr("id").unwrap_or("");
    let alt = tag.value().attr("alt").unwrap_or("");
    let anc = ancestor_meta_text(tag, 4);
    format!("{url} {cls} {el_id} {alt} {anc}").to_ascii_lowercase()
}

fn has_small_dim_url(url: &str) -> bool {
    for caps in SMALL_DIM_URL_RE.captures_iter(url) {
        if let (Ok(w), Ok(h)) = (caps[1].parse::<u32>(), caps[2].parse::<u32>())
            && w <= 250
            && h <= 250
        {
            return true;
        }
    }
    false
}

fn has_negative_signal(meta_text: &str, url: &str) -> bool {
    NEGATIVE_KEYWORD_RE.is_match(meta_text) || has_small_dim_url(url)
}

pub fn is_banner_aspect_ratio(width: Option<u32>, height: Option<u32>) -> bool {
    let (Some(w), Some(h)) = (width, height) else {
        return false;
    };
    if w == 0 || h == 0 {
        return false;
    }
    w >= 300 && h <= 220 && (w as f64) >= (h as f64) * 3.2
}

/// Phân loại thẻ `<a href>` bọc quanh ảnh: `(is_external_ad, is_same_host_nav_card)`.
fn classify_anchor_link(tag: &ElementRef<'_>, base_url: &str) -> (bool, bool) {
    let mut anchor: Option<ElementRef<'_>> = None;
    let mut cur = tag.parent();
    while let Some(node) = cur {
        if let Some(el) = ElementRef::wrap(node)
            && el.value().name() == "a"
            && el.value().attr("href").is_some()
        {
            anchor = Some(el);
            break;
        }
        cur = node.parent();
    }
    let Some(anchor_el) = anchor else {
        return (false, false);
    };
    let href = anchor_el.value().attr("href").unwrap_or("").trim();
    if href.is_empty()
        || href.starts_with('#')
        || href.starts_with("javascript:")
        || href.starts_with("mailto:")
    {
        return (false, false);
    }
    let Ok(base) = Url::parse(base_url) else {
        return (false, false);
    };
    let Ok(parsed_href) = base.join(href) else {
        return (false, false);
    };
    if parsed_href.scheme() != "http" && parsed_href.scheme() != "https" {
        return (false, false);
    }
    let Some(href_host_raw) = parsed_href.host_str() else {
        return (false, false);
    };
    if DIRECT_IMAGE_EXT_RE.is_match(parsed_href.path()) {
        return (false, false);
    }
    let Some(base_host_raw) = base.host_str() else {
        return (false, false);
    };
    let base_host_lc = base_host_raw.to_ascii_lowercase();
    let base_host = base_host_lc.strip_prefix("www.").unwrap_or(&base_host_lc);
    let href_host_lc = href_host_raw.to_ascii_lowercase();
    let href_host = href_host_lc.strip_prefix("www.").unwrap_or(&href_host_lc);
    if base_host.is_empty() || href_host.is_empty() {
        return (false, false);
    }
    if href_host != base_host && !same_cdn_family(href_host, base_host) {
        return (true, false);
    }
    let same_page = parsed_href.path().trim_end_matches('/') == base.path().trim_end_matches('/');
    (false, !same_page)
}

fn is_small_candidate(c: &ImageCandidate) -> bool {
    c.width.is_some_and(|w| w < 100) || c.height.is_some_and(|h| h < 100)
}

fn is_rejected_candidate(c: &ImageCandidate) -> bool {
    c.is_ad_link
        || is_banner_aspect_ratio(c.width, c.height)
        || has_negative_signal(&c.meta_text, &c.url)
        || is_small_candidate(c)
}

fn posix_dir_and_base(path: &str) -> (&str, &str) {
    match path.rsplit_once('/') {
        Some(("", base)) => ("/", base),
        Some((dir, base)) => (if dir.is_empty() { "/" } else { dir }, base),
        None => ("/", path),
    }
}

fn split_ext(filename: &str) -> (&str, &str) {
    match filename.rsplit_once('.') {
        Some((stem, _ext)) if !stem.is_empty() => (stem, &filename[stem.len()..]),
        _ => (filename, ""),
    }
}

type ClusterKey = (String, String, String);

fn cluster_key(raw_url: &str) -> ClusterKey {
    let Ok(parsed) = Url::parse(raw_url) else {
        return ("".into(), "/".into(), "".into());
    };
    let host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
    let host_port = match parsed.port() {
        Some(p) => format!("{host}:{p}"),
        None => host,
    };
    let path = if parsed.path().is_empty() {
        "/"
    } else {
        parsed.path()
    };
    let (parent_dir, filename) = posix_dir_and_base(path);
    let (stem, _) = split_ext(filename);
    if stem.is_empty() {
        return (host_port, parent_dir.to_string(), String::new());
    }

    if let Some(caps) = TRAILING_DIGITS_RE.captures(stem) {
        let prefix = &caps[1];
        if stem.len() >= 14
            && HASH_FULL_RE.is_match(stem)
            && !prefix.contains('-')
            && !prefix.contains('_')
        {
            return (host_port, parent_dir.to_string(), "<hash>".to_string());
        }
        return (host_port, parent_dir.to_string(), prefix.to_ascii_lowercase());
    }

    if let Some(caps) = EMBEDDED_NUM_RE.captures(stem) {
        return (
            host_port,
            parent_dir.to_string(),
            caps[1].to_ascii_lowercase(),
        );
    }

    let has_alpha = stem.bytes().any(|b| b.is_ascii_alphabetic());
    let has_digit = stem.bytes().any(|b| b.is_ascii_digit());
    if stem.len() >= 12
        && (HEX_FULL_RE.is_match(stem)
            || (has_alpha && has_digit && !stem.contains('-') && !stem.contains('_')))
    {
        return (host_port, parent_dir.to_string(), "<hash>".to_string());
    }

    (host_port, parent_dir.to_string(), stem.to_ascii_lowercase())
}

pub fn extract_trailing_number(raw_url: &str) -> Option<usize> {
    let parsed = Url::parse(raw_url).ok()?;
    let (_, filename) = posix_dir_and_base(parsed.path());
    let (stem, _) = split_ext(filename);
    if let Some(caps) = TRAILING_DIGITS_RE.captures(stem) {
        return caps[2].parse::<usize>().ok();
    }
    ANY_DIGITS_RE
        .find_iter(stem)
        .last()
        .and_then(|m| m.as_str().parse::<usize>().ok())
}

fn walk_json_for_image_urls(obj: &Value, results: &mut Vec<String>) {
    match obj {
        Value::String(s) => {
            let cleaned = s.trim().replace("\\/", "/");
            if (cleaned.starts_with("http://")
                || cleaned.starts_with("https://")
                || cleaned.starts_with("//")
                || cleaned.starts_with('/'))
                && JSON_IMG_EXT_RE.is_match(&cleaned)
            {
                results.push(cleaned);
            }
        }
        Value::Array(arr) => {
            for item in arr {
                walk_json_for_image_urls(item, results);
            }
        }
        Value::Object(map) => {
            for v in map.values() {
                walk_json_for_image_urls(v, results);
            }
        }
        _ => {}
    }
}

fn normalize_candidate_url(raw_url: &str, base_url: &str) -> Option<String> {
    let raw = raw_url.trim();
    if raw.is_empty()
        || raw.starts_with("data:")
        || raw.starts_with("javascript:")
        || raw.starts_with("blob:")
        || raw.starts_with("mailto:")
        || raw.starts_with('#')
    {
        return None;
    }
    let base = Url::parse(base_url).ok()?;
    let full = base.join(raw).ok()?;
    if full.scheme() != "http" && full.scheme() != "https" {
        return None;
    }
    if full.host_str().unwrap_or("").is_empty() {
        return None;
    }
    if NON_PAGE_EXT_RE.is_match(full.path()) {
        return None;
    }
    Some(full.into())
}

fn candidate_in_reader_region(c: &ImageCandidate) -> bool {
    READER_HINT_RE.is_match(&c.ancestor_text)
        || READER_HINT_RE.is_match(&c.parent_key)
        || Url::parse(&c.url)
            .ok()
            .is_some_and(|u| READER_HINT_RE.is_match(&u.path().to_ascii_lowercase()))
}

fn score_cluster(items: &[ImageCandidate]) -> f64 {
    let count = items.len();
    if count == 0 {
        return -999.0;
    }
    let small_count = items.iter().filter(|c| is_small_candidate(c)).count();
    let neg_count = items
        .iter()
        .filter(|c| {
            c.is_ad_link
                || is_banner_aspect_ratio(c.width, c.height)
                || has_negative_signal(&c.meta_text, &c.url)
        })
        .count();

    let count_f = count as f64;
    if (small_count as f64 / count_f) >= 0.5 || (neg_count as f64 / count_f) >= 0.5 {
        return -999.0;
    }

    let has_reader_hint = items.iter().any(candidate_in_reader_region);
    let nav_count = items.iter().filter(|c| c.is_nav_link).count();
    if count >= 3 && !has_reader_hint && (nav_count as f64 / count_f) >= 0.8 {
        return -999.0;
    }

    let mut score = (count_f).ln_1p() * 3.0;
    if count >= 3 {
        score += 2.0;
    }

    let nums: Vec<usize> = items
        .iter()
        .filter_map(|c| extract_trailing_number(&c.url))
        .collect();
    if nums.len() >= 2 {
        let distinct = nums.iter().copied().collect::<HashSet<_>>().len();
        let inc_pairs = nums.windows(2).filter(|w| w[1] > w[0]).count();
        let denom = (nums.len() - 1).max(1) as f64;
        let seq_ratio = (inc_pairs as f64 / denom).max((distinct as f64 / count_f) * 0.7);
        score += 3.5 * seq_ratio;
    }

    let mut parent_counts: HashMap<&str, usize> = HashMap::new();
    for c in items {
        if !c.parent_key.starts_with("script") {
            *parent_counts.entry(c.parent_key.as_str()).or_insert(0) += 1;
        }
    }
    if let Some(&top_cnt) = parent_counts.values().max() {
        if count >= 2 {
            let share = top_cnt as f64 / count_f;
            if share >= 0.5 {
                score += 2.5 * share;
            }
        }
        if items
            .iter()
            .any(|c| READER_HINT_RE.is_match(&c.ancestor_text) || READER_HINT_RE.is_match(&c.parent_key))
        {
            score += 3.5;
        }
    }

    if let Ok(u) = Url::parse(&items[0].url) {
        if READER_HINT_RE.is_match(&u.path().to_ascii_lowercase()) {
            score += 0.5;
        }
    }

    if small_count > 0 {
        score -= 4.0 * (small_count as f64 / count_f);
    }
    if neg_count > 0 {
        score -= 5.0 * (neg_count as f64 / count_f);
    }

    score
}

pub fn detect_reading_mode(
    soup: Option<&Html>,
    pages: &[String],
    image_dimensions: Option<&[(u32, u32)]>,
) -> String {
    if let Some(dims) = image_dimensions {
        let valid: Vec<(u32, u32)> = dims
            .iter()
            .copied()
            .filter(|(w, h)| *w > 50 && *h > 50)
            .collect();
        if valid.len() >= 3 {
            let tall = valid
                .iter()
                .filter(|(w, h)| (*h as f64) >= (*w as f64) * 1.35)
                .count();
            let avg_w = valid.iter().map(|(w, _)| *w as f64).sum::<f64>() / valid.len() as f64;
            let similar_w = valid
                .iter()
                .filter(|(w, _)| ((*w as f64) - avg_w).abs() <= avg_w * 0.25)
                .count();
            if (tall as f64) >= valid.len() as f64 * 0.4
                && (similar_w as f64) >= valid.len() as f64 * 0.6
            {
                return "vertical".to_string();
            }
        }
    }

    if let Some(doc) = soup {
        let sel = Selector::parse("div, section, main, select, a, button").unwrap();
        let html_classes = doc
            .select(&sel)
            .take(150)
            .map(|el| {
                format!(
                    "{} {}",
                    el.value().attr("class").unwrap_or(""),
                    el.value().attr("id").unwrap_or("")
                )
            })
            .collect::<Vec<_>>()
            .join(" ");
        if pages.len() <= 2 && PAGED_HINT_RE.is_match(&html_classes) {
            return "paged".to_string();
        }
        let pager_sel =
            Selector::parse("select.single-pager, .select-pagination, .btn-next-page, .next-page")
                .unwrap();
        if doc.select(&pager_sel).next().is_some() && pages.len() <= 2 {
            return "paged".to_string();
        }
        if pages.len() >= 3 {
            let _ = VERTICAL_HINT_RE.is_match(&html_classes);
            return "vertical".to_string();
        }
    }

    if pages.len() >= 3 {
        "vertical".to_string()
    } else {
        "unknown".to_string()
    }
}

static CHAPTER_SLUG_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[-_ ])(?:ch(?:ap(?:ter)?)?|chuong|chương|tap|tập|ep(?:isode)?|vol(?:ume)?)(?:[-_ ]|$)")
        .expect("chapter slug")
});
static SEQ_LAST_SEG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(.*?)(\d+)(\.[A-Za-z0-9]{1,5})?$").expect("seq last seg"));
static START_READ_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^\s*(?:read(?:\s+(?:now|online|first|from\s+start|manga))?|start(?:\s+reading)?|begin\s+reading|đọc(?:\s+(?:ngay|truyện|từ\s+đầu|online))?|bắt\s+đầu(?:\s+đọc)?|読む|今すぐ読む|开始阅读|立即阅读|阅读|開始閱讀)\s*[!»>→]*\s*$",
    )
    .expect("start read")
});

const PAGE_QUERY_KEYS: &[&str] = &["page", "p", "pg", "pid", "paged", "pagenum", "index", "image", "img"];
const PAGINATOR_SEGMENTS: &[&str] = &["page", "pages", "trang"];

/// Tách URL thành "mẫu có số thứ tự": (path_tpl, query_tpl, n) với `{n}` đánh dấu chỗ số.
/// Không phụ thuộc cấu trúc riêng của site: số nằm ở đoạn path cuối (`/p/3/`, `page-3`, `3.html`)
/// hoặc ở query (`?page=3`). Slug kiểu chương (`chapter-5`, `/ch/5`) bị loại.
fn seq_template(u: &Url) -> Option<(String, String, usize)> {
    let path = u.path().trim_end_matches('/');
    let segs: Vec<&str> = path.split('/').collect();
    if let Some(last) = segs.last().copied()
        && !last.is_empty()
        && let Some(c) = SEQ_LAST_SEG_RE.captures(last)
    {
        let pre = c.get(1).map_or("", |m| m.as_str());
        let suf = c.get(3).map_or("", |m| m.as_str());
        let n: usize = c[2].parse().ok()?;
        let prev = if segs.len() >= 2 { segs[segs.len() - 2] } else { "" };
        if !pre.is_empty() && CHAPTER_SLUG_RE.is_match(pre) {
            return None;
        }
        if pre.is_empty() && suf.is_empty() && !prev.is_empty() && CHAPTER_SLUG_RE.is_match(prev) {
            return None;
        }
        let head = segs[..segs.len() - 1].join("/");
        return Some((format!("{head}/{pre}{{n}}{suf}"), String::new(), n));
    }
    let pairs: Vec<(String, String)> = u
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    let idx = pairs.iter().position(|(k, v)| {
        PAGE_QUERY_KEYS.contains(&k.to_ascii_lowercase().as_str())
            && !v.is_empty()
            && v.bytes().all(|b| b.is_ascii_digit())
    })?;
    let n: usize = pairs[idx].1.parse().ok()?;
    let q = pairs
        .iter()
        .enumerate()
        .map(|(i, (k, v))| if i == idx { format!("{k}={{n}}") } else { format!("{k}={v}") })
        .collect::<Vec<_>>()
        .join("&");
    Some((path.to_string(), q, n))
}

fn render_seq(origin: &str, path_tpl: &str, query_tpl: &str, trailing: bool, n: usize) -> String {
    let ns = n.to_string();
    let mut s = format!("{origin}{}", path_tpl.replace("{n}", &ns));
    if trailing {
        s.push('/');
    }
    if !query_tpl.is_empty() {
        s.push('?');
        s.push_str(&query_tpl.replace("{n}", &ns));
    }
    s
}

struct SeqGroup {
    path_tpl: String,
    query_tpl: String,
    nums: HashSet<usize>,
    thumbs: usize,
    img_thumbs: usize,
    trailing: bool,
    bad: bool,
    order: usize,
}

impl SeqGroup {
    fn is_overview_shape(&self) -> bool {
        let max = self.nums.iter().copied().max().unwrap_or(0);
        !self.bad
            && self.nums.len() >= 3
            && self.nums.contains(&1)
            && (self.thumbs as f64) >= (self.nums.len() as f64) * 0.5
            && (self.nums.len() as f64) >= (max as f64) * 0.5
    }

    fn img_majority(&self) -> bool {
        (self.img_thumbs as f64) >= (self.nums.len() as f64) * 0.5
    }

    fn paginator_like(&self) -> bool {
        if !self.query_tpl.is_empty() {
            return true;
        }
        let dir = self.path_tpl.rsplit_once('/').map_or("", |(d, _)| d);
        let last_dir = dir.rsplit('/').next().unwrap_or("").to_ascii_lowercase();
        PAGINATOR_SEGMENTS.contains(&last_dir.as_str())
    }
}

/// Phát hiện gallery đọc từng trang một (mỗi URL = 1 trang) theo cách tổng quát:
/// gom mọi link cùng domain theo "mẫu URL có số", chọn dãy số liên tục 1..N trông như trang
/// (có thumbnail, không phải chương). Hoạt động cho `/g/ID/N/`, `/<lang>/p/N/`, `?page=N`, `page-N.html`...
pub fn detect_paged_gallery(doc: &Html, current_url: &str) -> Option<PagedGalleryInfo> {
    if current_url.is_empty() {
        return None;
    }
    let parsed = Url::parse(current_url).ok()?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return None;
    }
    let host = parsed.host_str()?;
    if host.is_empty() {
        return None;
    }
    let has_trailing_slash = parsed.path().ends_with('/') && parsed.path().len() > 1;
    let full_path = parsed.path().trim_end_matches('/').to_string();
    if full_path.is_empty() {
        return None;
    }
    let origin = match parsed.port() {
        Some(p) => format!("{}://{host}:{p}", parsed.scheme()),
        None => format!("{}://{host}", parsed.scheme()),
    };
    let a_sel = Selector::parse("a[href]").unwrap();
    let img_sel = Selector::parse("img").unwrap();

    let mut groups: Vec<SeqGroup> = Vec::new();
    let mut index: HashMap<(String, String), usize> = HashMap::new();
    for a in doc.select(&a_sel) {
        let href = a.value().attr("href").unwrap_or("").trim();
        if href.is_empty() || href.starts_with('#') || href.starts_with("javascript:") {
            continue;
        }
        let Ok(full) = parsed.join(href) else {
            continue;
        };
        if !full.host_str().unwrap_or("").eq_ignore_ascii_case(host) || full.port() != parsed.port() {
            continue;
        }
        let Some((pt, qt, n)) = seq_template(&full) else {
            continue;
        };
        if n == 0 || n > 2000 {
            continue;
        }
        let key = (pt.clone(), qt.clone());
        let gi = *index.entry(key).or_insert_with(|| {
            groups.push(SeqGroup {
                path_tpl: pt,
                query_tpl: qt,
                nums: HashSet::new(),
                thumbs: 0,
                img_thumbs: 0,
                trailing: false,
                bad: false,
                order: groups.len(),
            });
            groups.len() - 1
        });
        let g = &mut groups[gi];
        let txt = a.text().collect::<Vec<_>>().join(" ");
        let txt_norm = txt.split_whitespace().collect::<Vec<_>>().join(" ");
        if CHAPTER_WORD_RE.is_match(&txt_norm) {
            g.bad = true;
            continue;
        }
        let has_img = a.select(&img_sel).next().is_some();
        if has_img
            || txt_norm.is_empty()
            || txt_norm.chars().all(|c| c.is_ascii_digit())
        {
            g.thumbs += 1;
        }
        if has_img {
            g.img_thumbs += 1;
        }
        if full.path().ends_with('/') && full.path().len() > 1 {
            g.trailing = true;
        }
        g.nums.insert(n);
    }

    let cur_dir = format!("{full_path}/");
    let is_descendant = |g: &SeqGroup| g.query_tpl.is_empty() && g.path_tpl.starts_with(&cur_dir);
    let rank = |g: &SeqGroup| (g.nums.len(), g.img_thumbs, usize::MAX - g.order);

    // 1) Trang truyện: dãy trang nằm dưới URL hiện tại (kiểu nhentai và các site có thumbnail).
    let overview = groups
        .iter()
        .filter(|g| is_descendant(g) && g.is_overview_shape() && (g.img_majority() || !g.paginator_like()))
        .max_by_key(|g| rank(g));

    let mut chosen: Option<(&SeqGroup, bool)> = overview.map(|g| (g, true));

const PAGE_PREFIXES: &[&str] = &["p", "pg", "page", "pages", "trang", "img", "image"];

fn is_valid_page_prefix(prefix: &str) -> bool {
    if prefix.is_empty() {
        return true;
    }
    let trimmed = prefix.trim_end_matches(&['-', '_'][..]).to_ascii_lowercase();
    PAGE_PREFIXES.contains(&trimmed.as_str())
}

fn template_tail_prefix(path_tpl: &str) -> &str {
    let last = path_tpl.rsplit('/').next().unwrap_or("");
    last.split("{n}").next().unwrap_or("")
}

    // 2) Trang đọc: URL hiện tại chính là một phần tử của dãy (hỗ trợ cả trang 1 chỉ có link Next -> 2 kèm chỉ số "1 of N").
    let mut cur_n = 0usize;
    let doc_page_text = doc
        .root_element()
        .text()
        .collect::<Vec<_>>()
        .join(" ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let has_paged_of_hint = PAGED_OF_RE.captures(&doc_page_text).is_some_and(|caps| {
        matches!(
            (caps[1].parse::<usize>(), caps[2].parse::<usize>()),
            (Ok(c), Ok(t)) if c >= 1 && c <= t && (2..=2000).contains(&t)
        )
    });
    if chosen.is_none()
        && let Some((cpt, cqt, n)) = seq_template(&parsed)
        && (1..=2000).contains(&n)
        && (!cqt.is_empty() || is_valid_page_prefix(template_tail_prefix(&cpt)))
        && let Some(g) = index.get(&(cpt, cqt)).map(|&i| &groups[i])
        && !g.bad
        && (!g.paginator_like() || g.img_majority())
        && (g.nums.len() >= 2 || (n == 1 && g.nums.contains(&2) && has_paged_of_hint))
        && (g.img_majority()
            || g.nums.contains(&1)
            || g.nums.iter().any(|&k| k + 1 == n || k == n + 1))
    {
        cur_n = n;
        chosen = Some((g, false));
    }

    // 3) Trang truyện ở URL khác (vd /series/x/ → /read/x/N/): chấp nhận khi đa số là thumbnail ảnh và prefix trang hợp lệ.
    if chosen.is_none() {
        chosen = groups
            .iter()
            .filter(|g| {
                g.is_overview_shape()
                    && g.img_majority()
                    && (!g.query_tpl.is_empty()
                        || is_valid_page_prefix(template_tail_prefix(&g.path_tpl)))
            })
            .max_by_key(|g| rank(g))
            .map(|g| (g, true));
    }

    let (g, is_overview) = chosen?;
    let mut page_nums = g.nums.clone();
    if cur_n > 0 {
        page_nums.insert(cur_n);
    }

    let tail_is_number = g.path_tpl.ends_with("{n}");
    let trailing = if !g.query_tpl.is_empty() {
        g.trailing
    } else if tail_is_number {
        g.trailing || has_trailing_slash
    } else {
        false
    };

    let gallery_url = if g.query_tpl.is_empty() {
        let dir = g.path_tpl.rsplit_once('/').map_or("", |(d, _)| d);
        format!("{origin}{dir}/")
    } else {
        format!("{origin}{}{}", g.path_tpl, if trailing { "/" } else { "" })
    };

    // Tái sử dụng doc_page_text đã chuẩn hoá ở trên để tách tổng số trang.
    let mut indicated_total = 0usize;
    if let Some(caps) = PAGED_OF_RE.captures(&doc_page_text)
        && let (Ok(cur_v), Ok(tot_v)) = (caps[1].parse::<usize>(), caps[2].parse::<usize>())
        && cur_v >= 1
        && cur_v <= tot_v
        && tot_v <= 2000
    {
        indicated_total = indicated_total.max(tot_v);
    }
    if is_overview
        && let Some(caps) = TOTAL_PAGES_RE.captures(&doc_page_text)
        && let Ok(tot_v) = caps[1].parse::<usize>()
        && (2..=2000).contains(&tot_v)
    {
        indicated_total = indicated_total.max(tot_v);
    }

    let max_found = page_nums.iter().copied().max().unwrap_or(0);
    let total_pages = max_found.max(indicated_total);
    if !is_overview && (total_pages < 2 || page_nums.is_empty()) {
        return None;
    }

    let page_urls = (1..=total_pages)
        .map(|i| render_seq(&origin, &g.path_tpl, &g.query_tpl, trailing, i))
        .collect();

    Some(PagedGalleryInfo {
        gallery_url,
        page_urls,
        total_pages,
        is_overview,
    })
}

/// Tìm nút/link "Read Now / Đọc ngay / Start reading..." trên trang truyện để đi tới trang đọc đầu tiên.
pub fn find_start_reading_link(doc: &Html, current_url: &str) -> Option<String> {
    let parsed = Url::parse(current_url).ok()?;
    let host = parsed.host_str()?;
    let a_sel = Selector::parse("a[href]").unwrap();
    for a in doc.select(&a_sel) {
        let href = a.value().attr("href").unwrap_or("").trim();
        if href.is_empty() || href.starts_with('#') || href.starts_with("javascript:") {
            continue;
        }
        let txt = a.text().collect::<Vec<_>>().join(" ");
        let txt_norm = txt.split_whitespace().collect::<Vec<_>>().join(" ");
        let label_ok = START_READ_RE.is_match(&txt_norm)
            || ["aria-label", "title"]
                .iter()
                .any(|k| a.value().attr(k).is_some_and(|v| START_READ_RE.is_match(v)));
        if !label_ok {
            continue;
        }
        let Ok(full) = parsed.join(href) else {
            continue;
        };
        if !full.host_str().unwrap_or("").eq_ignore_ascii_case(host)
            || full.port() != parsed.port()
            || (full.path() == parsed.path() && full.query() == parsed.query())
        {
            continue;
        }
        let mut out = full;
        out.set_fragment(None);
        return Some(out.to_string());
    }
    None
}

pub fn filter_repeated_warning_images(per_page_candidates: &[Vec<String>]) -> Vec<String> {
    filter_repeated_warning_images_slots(per_page_candidates)
        .into_iter()
        .flatten()
        .collect()
}

/// Same as `filter_repeated_warning_images` but preserves page slots:
/// returns `Vec<Option<String>>` where position `i` corresponds to input page `i` (0-based).
/// `None` means that page had no usable image after filtering — callers can thus keep
/// the correct `idx` for every page instead of compressing away missing ones.
pub fn filter_repeated_warning_images_slots(
    per_page_candidates: &[Vec<String>],
) -> Vec<Option<String>> {
    if per_page_candidates.is_empty() {
        return Vec::new();
    }
    let mut page_freq: HashMap<&str, usize> = HashMap::new();
    for urls in per_page_candidates {
        let uniq: HashSet<&str> = urls.iter().map(String::as_str).collect();
        for u in uniq {
            *page_freq.entry(u).or_insert(0) += 1;
        }
    }

    let multi_page = per_page_candidates.len() >= 2;
    let mut selected: Vec<Option<String>> = Vec::with_capacity(per_page_candidates.len());
    let mut seen = HashSet::new();

    for (idx, urls) in per_page_candidates.iter().enumerate() {
        let page_idx = idx + 1;
        if urls.is_empty() {
            selected.push(None);
            continue;
        }
        let unique_to_page: Vec<&String> = urls
            .iter()
            .filter(|u| !(multi_page && page_freq.get(u.as_str()).copied().unwrap_or(0) >= 2))
            .collect();
        let pool: Vec<&String> = if !unique_to_page.is_empty() {
            unique_to_page
        } else {
            urls.iter().collect()
        };

        let mut chosen = None;
        for u in &pool {
            if let Ok(pu) = Url::parse(u) {
                let (_, fname) = posix_dir_and_base(pu.path());
                let (stem, _) = split_ext(fname);
                if stem == page_idx.to_string()
                    || stem.ends_with(&format!("/{page_idx}"))
                    || extract_trailing_number(u) == Some(page_idx)
                {
                    chosen = Some((*u).clone());
                    break;
                }
            }
        }
        let picked = chosen.unwrap_or_else(|| pool[0].clone());
        if seen.insert(picked.clone()) {
            selected.push(Some(picked));
        } else {
            selected.push(None);
        }
    }
    selected
}

/// Select the primary image URL for a single gallery page `page_idx` (1-based) in rolling mode,
/// filtering out repeated banner/warning URLs observed in `baseline_samples` (e.g. pages 1..2).
pub fn pick_gallery_page_image(
    page_idx: usize,
    candidates: &[String],
    baseline_samples: &[Vec<String>],
) -> Option<String> {
    if candidates.is_empty() {
        return None;
    }
    let mut baseline_freq: HashMap<&str, usize> = HashMap::new();
    for sample in baseline_samples {
        let uniq: HashSet<&str> = sample.iter().map(String::as_str).collect();
        for u in uniq {
            *baseline_freq.entry(u).or_insert(0) += 1;
        }
    }

    let multi_page = !baseline_samples.is_empty();
    let unique_to_page: Vec<&String> = candidates
        .iter()
        .filter(|u| !(multi_page && baseline_freq.get(u.as_str()).copied().unwrap_or(0) >= 1))
        .collect();
    if multi_page && unique_to_page.is_empty() {
        return None;
    }
    let pool: Vec<&String> = if !unique_to_page.is_empty() {
        unique_to_page
    } else {
        candidates.iter().collect()
    };

    for u in &pool {
        if let Ok(pu) = Url::parse(u) {
            let (_, fname) = posix_dir_and_base(pu.path());
            let (stem, _) = split_ext(fname);
            if stem == page_idx.to_string()
                || stem.ends_with(&format!("/{page_idx}"))
                || extract_trailing_number(u) == Some(page_idx)
            {
                return Some((*u).clone());
            }
        }
    }
    // Khi không có số trang ở tên file, ưu tiên ảnh cùng cluster/thư mục với ảnh nội dung riêng (freq == 1) ở các trang mẫu trước.
    if !baseline_samples.is_empty() {
        let mut baseline_clusters: HashSet<ClusterKey> = HashSet::new();
        let mut baseline_dirs: HashSet<(String, String)> = HashSet::new();
        for sample in baseline_samples {
            let unique_in_sample: Vec<&String> = sample
                .iter()
                .filter(|u| baseline_freq.get(u.as_str()).copied().unwrap_or(0) == 1)
                .collect();
            let picks: Vec<&String> = if !unique_in_sample.is_empty() {
                unique_in_sample
            } else if baseline_samples.len() == 1 {
                sample.iter().take(1).collect()
            } else {
                Vec::new()
            };
            for u in picks {
                let ck = cluster_key(u);
                baseline_dirs.insert((ck.0.clone(), ck.1.clone()));
                baseline_clusters.insert(ck);
            }
        }
        if let Some(matched) = pool
            .iter()
            .find(|u| baseline_clusters.contains(&cluster_key(u)))
        {
            return Some((*matched).clone());
        }
        if let Some(matched) = pool.iter().find(|u| {
            let ck = cluster_key(u);
            baseline_dirs.contains(&(ck.0, ck.1))
        }) {
            return Some((*matched).clone());
        }
    }
    Some(pool[0].clone())
}

/// Trích tổng số trang được khai báo rõ trên HTML (`Page 1 of 24`, `24 pages`, `24 trang`).
pub fn extract_declared_total_pages(doc: &Html) -> Option<usize> {
    let text = doc
        .root_element()
        .text()
        .collect::<Vec<_>>()
        .join(" ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let mut best: Option<usize> = None;
    if let Some(caps) = PAGED_OF_RE.captures(&text)
        && let (Ok(c), Ok(t)) = (caps[1].parse::<usize>(), caps[2].parse::<usize>())
        && c >= 1
        && c <= t
        && (2..=2000).contains(&t)
    {
        best = Some(t);
    }
    if let Some(caps) = TOTAL_PAGES_RE.captures(&text)
        && let Ok(t) = caps[1].parse::<usize>()
        && (2..=2000).contains(&t)
    {
        best = Some(best.map_or(t, |b| b.max(t)));
    }
    best
}

/// Kiểm tra nhanh trang có thanh phân trang danh mục (`/page/2/`, `?page=2`) hoặc lưới nhiều thẻ nav (`>= 3`).
pub fn extract_nav_card_count(html: &str, base_url: &str) -> usize {
    let Some((_, _, scored)) = extract_scored_clusters(html, base_url) else {
        return 0;
    };
    scored
        .into_iter()
        .flat_map(|(_, _, items)| items)
        .filter(|c| c.is_nav_link && !is_small_candidate(c) && !has_negative_signal(&c.meta_text, &c.url))
        .count()
}

/// Extract distinct `host[:port]` entries in order of first appearance from observed image URLs.
pub fn collect_observed_cdn_hosts(urls: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for u in urls {
        let Ok(parsed) = Url::parse(u) else {
            continue;
        };
        let Some(h) = parsed.host_str() else {
            continue;
        };
        let hp = match parsed.port() {
            Some(p) => format!("{}:{p}", h.to_ascii_lowercase()),
            None => h.to_ascii_lowercase(),
        };
        if seen.insert(hp.clone()) {
            out.push(hp);
        }
    }
    out
}

/// Rewrite the host (and optional `:port`) of `url` to `new_host_port`, preserving scheme, path, and query.
pub fn rewrite_url_host(url: &str, new_host_port: &str) -> Option<String> {
    let mut parsed = Url::parse(url).ok()?;
    let (host, port) = match new_host_port.rsplit_once(':') {
        Some((h, p)) if !h.contains(']') && p.parse::<u16>().is_ok() => {
            (h, p.parse::<u16>().ok())
        }
        _ => (new_host_port, None),
    };
    parsed.set_host(Some(host)).ok()?;
    parsed.set_port(port).ok()?;
    Some(parsed.to_string())
}

pub fn extract_gallery_thumbnail_extensions(
    doc: &Html,
    gallery_url: &str,
) -> HashMap<usize, String> {
    let mut ext_map = HashMap::new();
    let Ok(parsed) = Url::parse(gallery_url) else {
        return ext_map;
    };
    let host = parsed.host_str().unwrap_or("");
    let parts: Vec<&str> = parsed
        .path()
        .trim_end_matches('/')
        .split('/')
        .filter(|p| !p.is_empty())
        .collect();
    if parts.is_empty() {
        return ext_map;
    }
    let base_path = format!("/{}", parts.join("/"));
    let pat = format!(r"\A{}/(\d+)/?\z", regex::escape(&base_path));
    let Ok(link_re) = Regex::new(&pat) else {
        return ext_map;
    };

    let a_sel = Selector::parse("a[href]").unwrap();
    let img_sel = Selector::parse("img").unwrap();

    for a in doc.select(&a_sel) {
        let href = a.value().attr("href").unwrap_or("").trim();
        if href.is_empty() || href.starts_with('#') || href.starts_with("javascript:") {
            continue;
        }
        let Ok(full) = parsed.join(href) else {
            continue;
        };
        if !full.host_str().unwrap_or("").eq_ignore_ascii_case(host) || full.port() != parsed.port() {
            continue;
        }
        let Some(caps) = link_re.captures(full.path()) else {
            continue;
        };
        let Ok(page_num) = caps[1].parse::<usize>() else {
            continue;
        };
        let Some(img) = a.select(&img_sel).next() else {
            continue;
        };
        let mut raw_src = None;
        for attr in ["data-src", "data-lazy-src", "data-original", "src"] {
            if let Some(val) = img.value().attr(attr) {
                let s = val.trim();
                if !s.is_empty() && !s.to_ascii_lowercase().starts_with("data:") {
                    raw_src = Some(s.to_string());
                    break;
                }
            }
        }
        let Some(src) = raw_src else {
            continue;
        };
        if let Ok(thumb_u) = parsed.join(&src) {
            let (_, fname) = posix_dir_and_base(thumb_u.path());
            let (_, ext) = split_ext(fname);
            let ext_l = ext.to_ascii_lowercase();
            if VALID_IMAGE_EXTS.contains(&ext_l.as_str()) {
                ext_map.insert(page_num, ext_l);
            }
        }
    }

    ext_map
}

fn strip_port(hp: &str) -> &str {
    match hp.rsplit_once(':') {
        Some((h, p)) if !h.contains(']') && !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => h,
        _ => hp,
    }
}

fn same_cdn_family(host1: &str, host2: &str) -> bool {
    let h1 = strip_port(&host1.to_ascii_lowercase()).to_string();
    let h2 = strip_port(&host2.to_ascii_lowercase()).to_string();
    if h1 == h2 {
        return true;
    }
    if let (Some((sub1, dom1)), Some((sub2, dom2))) = (h1.split_once('.'), h2.split_once('.'))
        && dom1 == dom2
    {
        return ANY_DIGITS_RE.replace_all(sub1, "") == ANY_DIGITS_RE.replace_all(sub2, "");
    }
    false
}

pub fn derive_gallery_image_urls(
    page1_cands: &[String],
    page2_cands: &[String],
    total_pages: usize,
    ext_map: Option<&HashMap<usize, String>>,
) -> Option<Vec<String>> {
    if total_pages < 3 || page1_cands.is_empty() || page2_cands.is_empty() {
        return None;
    }
    let picked =
        filter_repeated_warning_images(&[page1_cands.to_vec(), page2_cands.to_vec()]);
    if picked.len() != 2 {
        return None;
    }
    let img1 = &picked[0];
    let img2 = &picked[1];
    let p1 = Url::parse(img1).ok()?;
    let p2 = Url::parse(img2).ok()?;

    let host_port = |u: &Url| -> String {
        let h = u.host_str().unwrap_or("");
        match u.port() {
            Some(p) => format!("{h}:{p}"),
            None => h.to_string(),
        }
    };
    let hp1 = host_port(&p1);
    let hp2 = host_port(&p2);
    if p1.scheme() != p2.scheme() || !same_cdn_family(&hp1, &hp2) {
        return None;
    }

    let (dir1, base1) = posix_dir_and_base(p1.path());
    let (dir2, base2) = posix_dir_and_base(p2.path());
    if dir1 != dir2 {
        return None;
    }
    let (stem1, ext1) = split_ext(base1);
    let (stem2, ext2) = split_ext(base2);
    let ext1_l = ext1.to_ascii_lowercase();
    let ext2_l = ext2.to_ascii_lowercase();
    if stem1 != "1"
        || stem2 != "2"
        || !VALID_IMAGE_EXTS.contains(&ext1_l.as_str())
        || !VALID_IMAGE_EXTS.contains(&ext2_l.as_str())
    {
        return None;
    }

    let hosts: Vec<&str> = if hp1 == hp2 { vec![&hp1] } else { vec![&hp1, &hp2] };
    let default_ext = if ext2_l.is_empty() { &ext1_l } else { &ext2_l };
    let query = p1.query().map(|q| format!("?{q}")).unwrap_or_default();
    let dir_prefix = if dir1 == "/" { "" } else { dir1.trim_end_matches('/') };

    let mut out = Vec::with_capacity(total_pages);
    out.push(img1.clone());
    out.push(img2.clone());
    for k in 3..=total_pages {
        let ext = ext_map
            .and_then(|m| m.get(&k).map(String::as_str))
            .unwrap_or(default_ext);
        let host = hosts[(k - 1) % hosts.len()];
        out.push(format!("{}://{host}{dir_prefix}/{k}{ext}{query}", p1.scheme()));
    }
    Some(out)
}

fn has_ancestor_tag(el: &ElementRef<'_>, names: &[&str]) -> bool {
    let mut cur = el.parent();
    while let Some(node) = cur {
        if let Some(parent_el) = ElementRef::wrap(node)
            && names.contains(&parent_el.value().name())
        {
            return true;
        }
        cur = node.parent();
    }
    false
}

fn extract_scored_clusters(
    html: &str,
    base_url: &str,
) -> Option<(Html, usize, Vec<(f64, ClusterKey, Vec<ImageCandidate>)>)> {
    if html.trim().is_empty() {
        return None;
    }
    let doc = Html::parse_document(html);
    let mut candidates: Vec<ImageCandidate> = Vec::new();
    let mut order = 0usize;

    let mut add_candidate = |raw_url: &str,
                             parent_key: String,
                             width: Option<u32>,
                             height: Option<u32>,
                             meta_text: String,
                             ancestor_text: String,
                             is_ad_link: bool,
                             is_nav_link: bool| {
        let Some(norm) = normalize_candidate_url(raw_url, base_url) else {
            return;
        };
        let meta = if meta_text.is_empty() {
            norm.to_ascii_lowercase()
        } else {
            meta_text
        };
        candidates.push(ImageCandidate {
            url: norm,
            dom_order: order,
            parent_key,
            width,
            height,
            meta_text: meta,
            ancestor_text,
            is_ad_link,
            is_nav_link,
        });
        order += 1;
    };

    let main_sel = Selector::parse("img, noscript, picture, link, script").unwrap();
    let img_sel = Selector::parse("img").unwrap();
    let source_sel = Selector::parse("source").unwrap();

    for tag in doc.select(&main_sel) {
        match tag.value().name() {
            "img" => {
                if has_ancestor_tag(&tag, &["picture", "noscript"]) {
                    continue;
                }
                if let Some(raw_url) = extract_url_from_tag(&tag) {
                    let (is_ad, is_nav) = classify_anchor_link(&tag, base_url);
                    add_candidate(
                        &raw_url,
                        parent_signature(&tag),
                        parse_int_attr(tag.value().attr("width")),
                        parse_int_attr(tag.value().attr("height")),
                        tag_meta_text(&tag, &raw_url),
                        ancestor_meta_text(&tag, 4),
                        is_ad,
                        is_nav,
                    );
                }
            }
            "noscript" => {
                let p_sig = parent_signature(&tag);
                let anc = ancestor_meta_text(&tag, 4);
                let (parent_is_ad, parent_is_nav) = classify_anchor_link(&tag, base_url);
                // html5ever stores <noscript> contents as text node
                let mut inner_imgs_found = false;
                for inner_img in tag.select(&img_sel) {
                    inner_imgs_found = true;
                    if let Some(raw_url) = extract_url_from_tag(&inner_img) {
                        let meta = format!("{} {anc}", tag_meta_text(&inner_img, &raw_url))
                            .trim()
                            .to_string();
                        let (img_ad, img_nav) = classify_anchor_link(&inner_img, base_url);
                        add_candidate(
                            &raw_url,
                            p_sig.clone(),
                            parse_int_attr(inner_img.value().attr("width")),
                            parse_int_attr(inner_img.value().attr("height")),
                            meta,
                            anc.clone(),
                            parent_is_ad || img_ad,
                            parent_is_nav || img_nav,
                        );
                    }
                }
                if !inner_imgs_found {
                    let raw_text = tag.text().collect::<String>();
                    let inner_html = if raw_text.trim().is_empty() {
                        tag.inner_html()
                    } else {
                        raw_text
                    };
                    if inner_html.to_ascii_lowercase().contains("<img") {
                        let frag = Html::parse_fragment(&inner_html);
                        for inner_img in frag.select(&img_sel) {
                            if let Some(raw_url) = extract_url_from_tag(&inner_img) {
                                let meta = format!("{} {anc}", tag_meta_text(&inner_img, &raw_url))
                                    .trim()
                                    .to_string();
                                let (img_ad, img_nav) = classify_anchor_link(&inner_img, base_url);
                                add_candidate(
                                    &raw_url,
                                    p_sig.clone(),
                                    parse_int_attr(inner_img.value().attr("width")),
                                    parse_int_attr(inner_img.value().attr("height")),
                                    meta,
                                    anc.clone(),
                                    parent_is_ad || img_ad,
                                    parent_is_nav || img_nav,
                                );
                            }
                        }
                    }
                }
            }
            "picture" => {
                let p_sig = parent_signature(&tag);
                let anc = ancestor_meta_text(&tag, 4);
                let (mut is_ad, mut is_nav) = classify_anchor_link(&tag, base_url);
                let mut picked_url: Option<String> = None;
                let mut width = None;
                let mut height = None;
                let mut meta_text = String::new();

                for src_tag in tag.select(&source_sel) {
                    if let Some(u) = extract_url_from_tag(&src_tag) {
                        meta_text = format!("{} {anc}", tag_meta_text(&src_tag, &u))
                            .trim()
                            .to_string();
                        picked_url = Some(u);
                        break;
                    }
                }
                if let Some(nested_img) = tag.select(&img_sel).next() {
                    width = parse_int_attr(nested_img.value().attr("width"));
                    height = parse_int_attr(nested_img.value().attr("height"));
                    let (na, nn) = classify_anchor_link(&nested_img, base_url);
                    is_ad = is_ad || na;
                    is_nav = is_nav || nn;
                    if picked_url.is_none()
                        && let Some(u) = extract_url_from_tag(&nested_img)
                    {
                        meta_text = format!("{} {anc}", tag_meta_text(&nested_img, &u))
                            .trim()
                            .to_string();
                        picked_url = Some(u);
                    }
                }
                if let Some(u) = picked_url {
                    add_candidate(
                        &u,
                        p_sig,
                        width,
                        height,
                        meta_text,
                        anc,
                        is_ad,
                        is_nav,
                    );
                }
            }
            "link" => {
                let rel = tag.value().attr("rel").unwrap_or("").to_ascii_lowercase();
                let as_attr = tag.value().attr("as").unwrap_or("").to_ascii_lowercase();
                if rel.split_whitespace().any(|r| r == "preload") && as_attr == "image" {
                    let raw = tag
                        .value()
                        .attr("href")
                        .map(str::to_string)
                        .or_else(|| {
                            tag.value()
                                .attr("imagesrcset")
                                .and_then(pick_best_from_srcset)
                        });
                    if let Some(raw_url) = raw {
                        let meta = raw_url.to_ascii_lowercase();
                        add_candidate(&raw_url, "preload".to_string(), None, None, meta, String::new(), false, false);
                    }
                }
            }
            "script" => {
                let script_type = tag.value().attr("type").unwrap_or("").to_ascii_lowercase();
                let script_id = tag.value().attr("id").unwrap_or("");
                let text = tag.text().collect::<String>();
                if text.trim().is_empty() {
                    continue;
                }
                if (script_id == "__NEXT_DATA__" || script_type.contains("json"))
                    && let Ok(data) = serde_json::from_str::<Value>(&text)
                {
                    let mut found_urls = Vec::new();
                    walk_json_for_image_urls(&data, &mut found_urls);
                    let pk = format!(
                        "script#{}",
                        if script_id.is_empty() { "json" } else { script_id }
                    );
                    for u in found_urls {
                        let meta = u.to_ascii_lowercase();
                        add_candidate(&u, pk.clone(), None, None, meta, String::new(), false, false);
                    }
                    continue;
                }
                let cleaned = text.replace("\\/", "/");
                for mat in SCRIPT_IMAGE_URL_RE.find_iter(&cleaned) {
                    let u = mat.as_str();
                    add_candidate(
                        u,
                        "script#inline".to_string(),
                        None,
                        None,
                        u.to_ascii_lowercase(),
                        String::new(),
                        false,
                        false,
                    );
                }
            }
            _ => {}
        }
    }

    if candidates.is_empty() {
        return Some((doc, 0, Vec::new()));
    }

    let uniq_count = candidates
        .iter()
        .map(|c| c.url.as_str())
        .collect::<HashSet<_>>()
        .len();

    let mut clusters: HashMap<ClusterKey, Vec<ImageCandidate>> = HashMap::new();
    let mut seen_per_cluster: HashMap<ClusterKey, HashSet<String>> = HashMap::new();

    for c in candidates {
        let key = cluster_key(&c.url);
        let seen_set = seen_per_cluster.entry(key.clone()).or_default();
        if seen_set.insert(c.url.clone()) {
            clusters.entry(key).or_default().push(c);
        }
    }

    let mut scored: Vec<(f64, ClusterKey, Vec<ImageCandidate>)> = clusters
        .into_iter()
        .map(|(k, items)| (score_cluster(&items), k, items))
        .collect();
    scored.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.2.len().cmp(&a.2.len()))
    });

    Some((doc, uniq_count, scored))
}

fn keep_valid_items(items: &[ImageCandidate]) -> Vec<ImageCandidate> {
    items
        .iter()
        .filter(|c| !is_rejected_candidate(c))
        .cloned()
        .collect()
}

pub fn extract_paged_gallery_candidates(html: &str, base_url: &str) -> Vec<String> {
    let Some((_, _, scored)) = extract_scored_clusters(html, base_url) else {
        return Vec::new();
    };
    let mut kept_all: Vec<(f64, ImageCandidate)> = Vec::new();
    for (score, _, items) in scored {
        if score <= 0.0 {
            break;
        }
        for c in keep_valid_items(&items) {
            kept_all.push((score, c));
        }
    }

    kept_all.sort_by(|a, b| {
        let reader_a = candidate_in_reader_region(&a.1) && !a.1.is_nav_link;
        let reader_b = candidate_in_reader_region(&b.1) && !b.1.is_nav_link;
        let area_a = a.1.width.unwrap_or(0) as u64 * a.1.height.unwrap_or(0) as u64;
        let area_b = b.1.width.unwrap_or(0) as u64 * b.1.height.unwrap_or(0) as u64;
        reader_b
            .cmp(&reader_a)
            .then_with(|| area_b.cmp(&area_a))
            .then_with(|| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal))
            .then_with(|| a.1.dom_order.cmp(&b.1.dom_order))
    });

    let mut urls = Vec::new();
    let mut seen = HashSet::new();
    for (_, c) in kept_all {
        if seen.insert(c.url.clone()) {
            urls.push(c.url);
        }
    }
    urls
}

pub fn extract_image_candidates(html: &str, base_url: &str) -> CandidatesResult {
    let Some((doc, candidate_count, scored)) = extract_scored_clusters(html, base_url) else {
        return CandidatesResult {
            pages: Vec::new(),
            confidence: 0.0,
            reading_mode: "unknown".to_string(),
            candidate_count: 0,
        };
    };

    if scored.is_empty() {
        return CandidatesResult {
            pages: Vec::new(),
            confidence: 0.0,
            reading_mode: "unknown".to_string(),
            candidate_count,
        };
    }

    let mut best_score: f64 = 0.0;
    let mut filtered_items = Vec::new();

    // Merge TẤT CẢ các cluster có score > 0 thay vì chỉ lấy cluster top-1.
    // Điều này tránh việc mất ảnh khi chapter chia ảnh ra nhiều block DOM/host khác nhau.
    for (score, _, items) in &scored {
        if *score <= 0.0 {
            break;
        }
        let kept = keep_valid_items(items);
        filtered_items.extend(kept);
        best_score = best_score.max(*score);
    }

    if filtered_items.is_empty() {
        return CandidatesResult {
            pages: Vec::new(),
            confidence: 0.0,
            reading_mode: "unknown".to_string(),
            candidate_count,
        };
    }

    filtered_items.sort_by_key(|c| c.dom_order);
    let mut pages = Vec::new();
    let mut seen = HashSet::new();
    for c in filtered_items {
        if seen.insert(c.url.clone()) {
            pages.push(c.url);
        }
    }

    let n = pages.len();
    let confidence = match n {
        0 => 0.0,
        1 => 0.25,
        2 => 0.45,
        _ => {
            let s1 = best_score.max(0.0);
            // Tất cả cluster dương đã được gộp nên không có cluster đối thủ (second_score = 0),
            // margin = 1.0 khi có ít nhất 1 cluster hợp lệ.
            let margin = if s1 > 0.0 { 1.0 } else { 0.0 };
            let size_factor = 0.7 + 0.3 * (n as f64 / 5.0).min(1.0);
            let raw = (0.55 + 0.45 * margin) * size_factor;
            ((raw.clamp(0.0, 1.0)) * 1000.0).round() / 1000.0
        }
    };

    let reading_mode = detect_reading_mode(Some(&doc), &pages, None);

    CandidatesResult {
        pages,
        confidence,
        reading_mode,
        candidate_count,
    }
}

// ---------------------------------------------------------------------------
// Suy URL ảnh theo "mẫu số" (không phụ thuộc tên file cố định như 1.jpg / 2.jpg)
// ---------------------------------------------------------------------------

static TOKEN_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d+|\D+").expect("token"));

/// Mẫu URL ảnh: `{scheme}://{host}{prefix}{số}{suffix}{ext}{query}`; số tăng 1 mỗi trang.
#[derive(Debug, Clone)]
pub struct ImagePattern {
    pub scheme: String,
    pub hosts: Vec<String>,
    prefix: String,
    suffix: String,
    first_num: u64,
    pad_width: usize,
    pub ext_first: String,
    pub ext_default: String,
    query: String,
    first_url: String,
    second_url: String,
}

impl ImagePattern {
    pub fn url_for(&self, page: usize, ext: &str) -> String {
        let n = self.first_num + (page as u64).saturating_sub(1);
        let ns = if self.pad_width > 0 {
            format!("{:0width$}", n, width = self.pad_width)
        } else {
            n.to_string()
        };
        let host = &self.hosts[(page.max(1) - 1) % self.hosts.len()];
        format!(
            "{}://{host}{}{ns}{}{ext}{}",
            self.scheme, self.prefix, self.suffix, self.query
        )
    }

    /// Dựng danh sách `total` URL; trang 1-2 giữ nguyên URL thật, từ trang 3 dùng mẫu.
    pub fn build_urls(
        &self,
        total: usize,
        ext_map: Option<&HashMap<usize, String>>,
        default_ext: &str,
    ) -> Vec<String> {
        let mut out = vec![self.first_url.clone(), self.second_url.clone()];
        for k in 3..=total {
            let ext = ext_map
                .and_then(|m| m.get(&k).map(String::as_str))
                .unwrap_or(default_ext);
            out.push(self.url_for(k, ext));
        }
        out.truncate(total.max(2));
        out
    }
}

/// So hai URL ảnh mẫu (trang 1 và 2): nếu chúng chỉ khác nhau đúng một token số, và số đó
/// tăng đúng 1, trả về mẫu (giữ độ rộng số 001→002, tiền tố, hậu tố, query).
pub fn derive_numeric_pattern(
    page1_cands: &[String],
    page2_cands: &[String],
    total_pages: usize,
) -> Option<ImagePattern> {
    if total_pages < 3 || page1_cands.is_empty() || page2_cands.is_empty() {
        return None;
    }
    let picked = filter_repeated_warning_images(&[page1_cands.to_vec(), page2_cands.to_vec()]);
    if picked.len() != 2 {
        return None;
    }
    let (img1, img2) = (&picked[0], &picked[1]);
    let p1 = Url::parse(img1).ok()?;
    let p2 = Url::parse(img2).ok()?;
    let host_port = |u: &Url| -> String {
        let h = u.host_str().unwrap_or("");
        match u.port() {
            Some(p) => format!("{h}:{p}"),
            None => h.to_string(),
        }
    };
    let (hp1, hp2) = (host_port(&p1), host_port(&p2));
    if p1.scheme() != p2.scheme() || !same_cdn_family(&hp1, &hp2) {
        return None;
    }
    // Query khác nhau (token ký, hết hạn...) thì không thể suy ra URL các trang khác.
    if p1.query() != p2.query() {
        return None;
    }
    let (_, base1) = posix_dir_and_base(p1.path());
    let (_, base2) = posix_dir_and_base(p2.path());
    let (_, ext1) = split_ext(base1);
    let (_, ext2) = split_ext(base2);
    let (ext1_l, ext2_l) = (ext1.to_ascii_lowercase(), ext2.to_ascii_lowercase());
    if !VALID_IMAGE_EXTS.contains(&ext1_l.as_str()) || !VALID_IMAGE_EXTS.contains(&ext2_l.as_str()) {
        return None;
    }
    let stem_path1 = p1.path().strip_suffix(ext1)?;
    let stem_path2 = p2.path().strip_suffix(ext2)?;
    let t1: Vec<&str> = TOKEN_RE.find_iter(stem_path1).map(|m| m.as_str()).collect();
    let t2: Vec<&str> = TOKEN_RE.find_iter(stem_path2).map(|m| m.as_str()).collect();
    if t1.len() != t2.len() {
        return None;
    }
    let diff: Vec<usize> = (0..t1.len()).filter(|&i| t1[i] != t2[i]).collect();
    if diff.len() != 1 {
        return None;
    }
    let i = diff[0];
    let (a, b) = (t1[i], t2[i]);
    if !a.bytes().all(|c| c.is_ascii_digit()) || !b.bytes().all(|c| c.is_ascii_digit()) || a.len() > 15 || b.len() > 15 {
        return None;
    }
    let (na, nb): (u64, u64) = (a.parse().ok()?, b.parse().ok()?);
    if nb != na + 1 {
        return None;
    }
    let pad_width = if a.len() > 1 && a.starts_with('0') {
        a.len()
    } else if b.len() > 1 && b.starts_with('0') {
        b.len()
    } else {
        0
    };
    let hosts = if hp1 == hp2 { vec![hp1] } else { vec![hp1, hp2] };
    Some(ImagePattern {
        scheme: p1.scheme().to_string(),
        hosts,
        prefix: t1[..i].concat(),
        suffix: t1[i + 1..].concat(),
        first_num: na,
        pad_width,
        ext_first: ext1_l,
        ext_default: ext2_l,
        query: p1.query().map(|q| format!("?{q}")).unwrap_or_default(),
        first_url: img1.clone(),
        second_url: img2.clone(),
    })
}

/// Dựng `ImagePattern` từ các URL ảnh bắt được qua mạng khi mở trang đọc ĐẦU TIÊN (site chỉ đặt
/// `blob:` trong HTML nên không có URL mẫu nào để so sánh). Gom URL theo (host, thư mục, tiền tố tên,
/// đuôi, query, độ rộng số), lấy nhóm đông nhất có cặp số liên tiếp (n, n+1) và dùng cặp nhỏ nhất:
/// khi mở trang 1, ảnh có số nhỏ nhất chính là ảnh trang 1 (các ảnh còn lại là prefetch trang kế).
pub fn derive_numeric_pattern_from_sniffed(
    sniffed: &[String],
    total_pages: usize,
) -> Option<ImagePattern> {
    if total_pages < 3 {
        return None;
    }
    type Key = (String, String, String, String, String, usize);
    let mut order: Vec<Key> = Vec::new();
    let mut groups: HashMap<Key, Vec<(u64, String)>> = HashMap::new();

    for raw in sniffed {
        if is_negative_url(raw) {
            continue;
        }
        let Ok(u) = Url::parse(raw) else { continue };
        if !matches!(u.scheme(), "http" | "https") {
            continue;
        }
        let (dir, base) = posix_dir_and_base(u.path());
        let (stem, ext) = split_ext(base);
        let ext_l = ext.to_ascii_lowercase();
        if !VALID_IMAGE_EXTS.contains(&ext_l.as_str()) {
            continue;
        }
        let digits_start = stem
            .char_indices()
            .rev()
            .find(|(_, c)| !c.is_ascii_digit())
            .map(|(i, c)| i + c.len_utf8())
            .unwrap_or(0);
        let digits = &stem[digits_start..];
        if digits.is_empty() || digits.len() > 15 {
            continue;
        }
        let Ok(n) = digits.parse::<u64>() else { continue };
        let host = match u.port() {
            Some(p) => format!("{}:{p}", u.host_str().unwrap_or("")),
            None => u.host_str().unwrap_or("").to_string(),
        };
        let key: Key = (
            u.scheme().to_string(),
            host,
            format!("{dir}/{}", &stem[..digits_start]),
            ext_l,
            u.query().unwrap_or("").to_string(),
            digits.len(),
        );
        if !groups.contains_key(&key) {
            order.push(key.clone());
        }
        groups.entry(key).or_default().push((n, raw.clone()));
    }

    let mut best: Option<(usize, String, String)> = None;
    for key in &order {
        let mut items: Vec<&(u64, String)> = groups[key].iter().collect();
        items.sort_by_key(|e| e.0);
        items.dedup_by_key(|e| e.0);
        let Some(w) = items.windows(2).find(|w| w[1].0 == w[0].0 + 1) else {
            continue;
        };
        let cand = (items.len(), w[0].1.clone(), w[1].1.clone());
        if best.as_ref().map_or(true, |b| cand.0 > b.0) {
            best = Some(cand);
        }
    }
    let (_, a, b) = best?;
    derive_numeric_pattern(&[a], &[b], total_pages)
}

// ---------------------------------------------------------------------------
// Danh sách ảnh nhúng sẵn trong trang đọc (__NEXT_DATA__, JSON-LD, biến JS, data-src)
// ---------------------------------------------------------------------------

static JS_ARRAY_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"\[\s*(?:(?:"(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*')\s*,?\s*)+\]"#).expect("js array")
});
static JS_STRING_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#""((?:[^"\\]|\\.)*)"|'((?:[^'\\]|\\.)*)'"#).expect("js string")
});
static JSON_PARSE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"JSON\.parse\(\s*(?:"((?:[^"\\]|\\.)*)"|'((?:[^'\\]|\\.)*)')\s*\)"#)
        .expect("json parse")
});
static THUMB_HINT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:thumb|thumbnail|/t/|[-_]t\.|[-_/]small|cover|avatar|logo|banner|sprite|icon|placeholder|loading)")
        .expect("thumb hint")
});
const IMG_URL_KEYS: &[&str] = &[
    "url", "src", "image", "img", "file", "path", "link", "original", "large", "source", "href",
];

fn is_image_like(u: &str) -> bool {
    let cut = u.split(['?', '#']).next().unwrap_or("").to_ascii_lowercase();
    VALID_IMAGE_EXTS.iter().any(|e| cut.ends_with(e))
}

fn unescape_js_string(s: &str, double_quoted: bool) -> String {
    if double_quoted
        && let Ok(v) = serde_json::from_str::<String>(&format!("\"{s}\""))
    {
        return v;
    }
    s.replace("\\/", "/").replace("\\'", "'").replace("\\u0026", "&")
}

fn collect_image_arrays(v: &Value, out: &mut Vec<Vec<String>>) {
    match v {
        Value::Array(arr) => {
            let list: Vec<String> = arr
                .iter()
                .filter_map(|e| match e {
                    Value::String(s) if is_image_like(s) => Some(s.clone()),
                    Value::Object(o) => IMG_URL_KEYS.iter().find_map(|k| {
                        o.get(*k)
                            .and_then(Value::as_str)
                            .filter(|s| is_image_like(s))
                            .map(str::to_string)
                    }),
                    _ => None,
                })
                .collect();
            if !list.is_empty() && list.len() == arr.len() {
                out.push(list);
            }
            for e in arr {
                collect_image_arrays(e, out);
            }
        }
        Value::Object(o) => {
            for e in o.values() {
                collect_image_arrays(e, out);
            }
        }
        _ => {}
    }
}

/// Tìm danh sách URL ảnh của cả chương đã nhúng sẵn trong HTML trang đọc.
/// Chỉ nhận khi số URL đúng bằng `expected_total` (tổng số trang đã biết) và không giống thumbnail.
pub fn extract_embedded_image_list(html: &str, base_url: &str, expected_total: usize) -> Option<Vec<String>> {
    if expected_total < 2 {
        return None;
    }
    let base = Url::parse(base_url).ok()?;
    let doc = Html::parse_document(html);
    let script_sel = Selector::parse("script").unwrap();
    let mut lists: Vec<Vec<String>> = Vec::new();

    for sc in doc.select(&script_sel) {
        let text: String = sc.text().collect();
        let t = text.trim();
        if t.len() < 20 {
            continue;
        }
        if (t.starts_with('{') || t.starts_with('['))
            && let Ok(v) = serde_json::from_str::<Value>(t)
        {
            collect_image_arrays(&v, &mut lists);
        }
        for cap in JSON_PARSE_RE.captures_iter(t) {
            let unescaped = match (cap.get(1), cap.get(2)) {
                (Some(d), _) => unescape_js_string(d.as_str(), true),
                (_, Some(s)) => unescape_js_string(s.as_str(), false),
                _ => continue,
            };
            if let Ok(v) = serde_json::from_str::<Value>(&unescaped) {
                collect_image_arrays(&v, &mut lists);
            }
        }
        for m in JS_ARRAY_RE.find_iter(t) {
            let strs: Vec<String> = JS_STRING_RE
                .captures_iter(m.as_str())
                .map(|c| match (c.get(1), c.get(2)) {
                    (Some(d), _) => unescape_js_string(d.as_str(), true),
                    (_, Some(s)) => unescape_js_string(s.as_str(), false),
                    _ => String::new(),
                })
                .collect();
            if !strs.is_empty() && strs.iter().all(|s| is_image_like(s)) {
                lists.push(strs);
            }
        }
    }

    // Ưu tiên script; data-src/data-original... chỉ là phương án cuối.
    let mut attr_list: Vec<String> = Vec::new();
    let img_sel = Selector::parse("img").unwrap();
    for img in doc.select(&img_sel) {
        let el = img.value();
        let v = ["data-src", "data-original", "data-lazy-src", "data-lazy", "data-url", "src"]
            .iter()
            .filter_map(|k| el.attr(k))
            .map(str::trim)
            .find(|s| !s.is_empty() && !s.starts_with("data:") && is_image_like(s));
        if let Some(v) = v {
            attr_list.push(v.to_string());
        }
    }
    lists.push(attr_list);

    let resolve_all = |l: &Vec<String>| -> Option<Vec<String>> {
        l.iter()
            .map(|s| {
                let j = base.join(s.trim()).ok()?;
                matches!(j.scheme(), "http" | "https").then(|| j.to_string())
            })
            .collect()
    };
    for l in &lists {
        if l.len() != expected_total {
            continue;
        }
        let Some(abs) = resolve_all(l) else { continue };
        let distinct: HashSet<&String> = abs.iter().collect();
        if (distinct.len() as f64) < (expected_total as f64) * 0.9 {
            continue;
        }
        let thumbish = abs.iter().filter(|u| THUMB_HINT_RE.is_match(u)).count();
        if thumbish * 2 > abs.len() {
            continue;
        }
        return Some(abs);
    }
    None
}
