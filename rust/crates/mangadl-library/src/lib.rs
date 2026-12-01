use base64::Engine as _;
use image::ImageReader;
use mangadl_core::DEFAULT_USER_AGENT;
use mangadl_core::security::resolve_safe_under;
use mangadl_media::exporter::IMAGE_EXTENSIONS;
use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};
use quick_xml::Reader;
use quick_xml::events::Event;
use regex::Regex;
use reqwest::header::{ACCEPT, HeaderMap, HeaderValue, REFERER, USER_AGENT};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;
use thiserror::Error;
use url::Url;
use zip::ZipArchive;

const EXPORTS_DIR_NAME: &str = "_exports";
const ARCHIVE_EXTENSIONS: &[&str] = &["cbz", "zip", "pdf"];
const READABLE_FORMATS: &[&str] = &["folder", "cbz", "zip"];
pub const COVER_EXTENSIONS: &[&str] = &[".jpg", ".jpeg", ".png", ".webp", ".avif", ".gif"];

// Percent-encode path segments cleanly (matching urllib.parse.quote(safe=""))
const SEGMENT_ENCODE_SET: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'%')
    .add(b'<')
    .add(b'>')
    .add(b'?')
    .add(b'`')
    .add(b'{')
    .add(b'}')
    .add(b'/')
    .add(b'\\')
    .add(b':')
    .add(b'&')
    .add(b'=')
    .add(b'+')
    .add(b'@')
    .add(b'[')
    .add(b']');

static CHAPTER_NUM_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:chapter|ch|chuong|chương|ep|episode)[\s\-_.:]*(\d+(?:[.\-]\d+)?)")
        .expect("valid regex")
});

fn quote_segment(s: &str) -> String {
    utf8_percent_encode(s, SEGMENT_ENCODE_SET).to_string()
}

#[derive(Debug, Error)]
pub enum LibraryError {
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    BadIndex(String),
    #[error("{0}")]
    InvalidCover(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

pub type LibraryResult<T> = Result<T, LibraryError>;

/// Infer a safe cover file extension from content-type or filename/URL.
pub fn infer_cover_extension(url_or_name: &str, content_type: &str) -> String {
    let ct = content_type.to_ascii_lowercase();
    if ct.contains("png") {
        return ".png".to_string();
    }
    if ct.contains("webp") {
        return ".webp".to_string();
    }
    if ct.contains("avif") {
        return ".avif".to_string();
    }
    if ct.contains("gif") {
        return ".gif".to_string();
    }
    if ct.contains("jpeg") || ct.contains("jpg") {
        return ".jpg".to_string();
    }

    let path_part = if url_or_name.contains("://") {
        Url::parse(url_or_name)
            .ok()
            .map(|u| u.path().to_string())
            .unwrap_or_else(|| url_or_name.to_string())
    } else {
        url_or_name.to_string()
    };

    if let Some(ext) = Path::new(&path_part).extension().and_then(|e| e.to_str()) {
        let dotted = format!(".{}", ext.to_ascii_lowercase());
        if COVER_EXTENSIONS.contains(&dotted.as_str()) {
            return dotted;
        }
    }
    ".jpg".to_string()
}

/// Find an existing non-empty `cover.*` file in `manga_dir`.
pub fn find_existing_cover(manga_dir: &Path) -> Option<PathBuf> {
    for ext in COVER_EXTENSIONS {
        let cand = manga_dir.join(format!("cover{ext}"));
        if cand.is_file() && cand.metadata().map(|m| m.len() > 0).unwrap_or(false) {
            return Some(cand);
        }
    }
    None
}

fn validate_cover_image(data: &[u8]) -> LibraryResult<()> {
    if data.is_empty() {
        return Err(LibraryError::InvalidCover("Empty cover image data".into()));
    }
    let reader = ImageReader::new(Cursor::new(data))
        .with_guessed_format()
        .map_err(|e| LibraryError::InvalidCover(format!("Unreadable cover image: {e}")))?;
    reader
        .decode()
        .map_err(|e| LibraryError::InvalidCover(format!("Invalid or corrupt cover image: {e}")))?;
    Ok(())
}

/// Save cover image bytes into `manga_dir/cover{ext}`, removing older `cover.*` files.
pub fn save_cover_bytes(manga_dir: &Path, data: &[u8], ext: &str) -> LibraryResult<PathBuf> {
    if data.is_empty() {
        return Err(LibraryError::InvalidCover("Empty cover image data".into()));
    }
    let ext_lower = ext.to_ascii_lowercase();
    let safe_ext = if COVER_EXTENSIONS.contains(&ext_lower.as_str()) {
        ext_lower.as_str()
    } else {
        ".jpg"
    };
    std::fs::create_dir_all(manga_dir)?;
    for old_ext in COVER_EXTENSIONS {
        if *old_ext != safe_ext {
            let old_path = manga_dir.join(format!("cover{old_ext}"));
            if old_path.is_file() {
                let _ = std::fs::remove_file(&old_path);
            }
        }
    }
    let dest = manga_dir.join(format!("cover{safe_ext}"));
    std::fs::write(&dest, data)?;
    Ok(dest)
}

/// Download or decode a cover image (`http`/`https` URL or `data:image/` URI) into `manga_dir`.
pub async fn save_cover_from_source(
    manga_dir: &Path,
    cover_source: &str,
    referer: &str,
    overwrite: bool,
) -> Option<PathBuf> {
    let source = cover_source.trim();
    if source.is_empty() {
        return None;
    }
    if !overwrite
        && let Some(existing) = find_existing_cover(manga_dir)
    {
        return Some(existing);
    }

    if let Some(rest) = source.strip_prefix("data:image/") {
        let (subtype_raw, b64_raw) = rest.split_once(";base64,")?;
        let subtype = subtype_raw.trim().to_ascii_lowercase();
        let ext = infer_cover_extension("", &format!("image/{subtype}"));
        let cleaned_b64: String = b64_raw.chars().filter(|c| !c.is_whitespace()).collect();
        let raw = base64::engine::general_purpose::STANDARD
            .decode(cleaned_b64.as_bytes())
            .ok()?;
        validate_cover_image(&raw).ok()?;
        return save_cover_bytes(manga_dir, &raw, &ext).ok();
    }

    if !source.starts_with("http://") && !source.starts_with("https://") {
        return None;
    }

    let parsed = Url::parse(source).ok()?;
    let mut headers = HeaderMap::new();
    if let Ok(ua) = HeaderValue::from_str(DEFAULT_USER_AGENT) {
        headers.insert(USER_AGENT, ua);
    }
    headers.insert(
        ACCEPT,
        HeaderValue::from_static("image/avif,image/webp,image/apng,image/*,*/*;q=0.8"),
    );

    let ref_str = if !referer.trim().is_empty() {
        referer.trim().to_string()
    } else if let Some(host) = parsed.host_str() {
        format!("{}://{host}/", parsed.scheme())
    } else {
        String::new()
    };
    if !ref_str.is_empty()
        && let Ok(ref_val) = HeaderValue::from_str(&ref_str)
    {
        headers.insert(REFERER, ref_val);
    }

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::limited(5))
        .default_headers(headers)
        .build()
        .ok()?;

    let resp = client.get(source).send().await.ok()?;
    if resp.status().as_u16() >= 400 {
        return None;
    }
    let ct = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let ct_lower = ct.to_ascii_lowercase();
    if !ct_lower.is_empty()
        && !ct_lower.starts_with("image/")
        && !ct_lower.contains("octet-stream")
    {
        return None;
    }

    let bytes = resp.bytes().await.ok()?;
    validate_cover_image(&bytes).ok()?;
    let ext = infer_cover_extension(source, &ct);
    save_cover_bytes(manga_dir, &bytes, &ext).ok()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ChapterFileInfo {
    pub format: String,
    pub name: String,
    pub size: u64,
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LibraryChapter {
    pub id: String,
    pub title: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub page_count: usize,
    pub formats: Vec<String>,
    pub files: Vec<ChapterFileInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LibraryManga {
    pub id: String,
    pub title: String,
    pub author: String,
    pub description: String,
    pub source: String,
    pub status: String,
    pub url: String,
    pub reading_mode: String,
    pub cover_url: String,
    pub chapter_count: usize,
    pub chapters: Vec<LibraryChapter>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ReadableChapterRef {
    pub id: String,
    pub title: String,
    pub number: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OfflineChapterPages {
    pub manga_id: String,
    pub manga_title: String,
    pub chapter_id: String,
    pub chapter_title: String,
    pub title: String,
    pub page_count: usize,
    pub pages: Vec<String>,
    pub chapters: Vec<ReadableChapterRef>,
}

fn is_image_ext(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|ext| IMAGE_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

fn is_archive_ext(path: &Path) -> Option<String> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    if ARCHIVE_EXTENSIONS.contains(&ext.as_str()) {
        Some(ext)
    } else {
        None
    }
}

fn dir_size_bytes(path: &Path) -> u64 {
    let mut total = 0_u64;
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            total += dir_size_bytes(&p);
        } else if let Ok(meta) = p.metadata() {
            total += meta.len();
        }
    }
    total
}

fn extract_chapter_number(chap_id: &str, title: &str) -> String {
    for text in [chap_id, title] {
        if text.is_empty() {
            continue;
        }
        if let Some(caps) = CHAPTER_NUM_RE.captures(text) {
            let raw = caps[1].replace('-', ".");
            if let Some((head, tail)) = raw.split_once('.') {
                let head_num: u64 = head.parse().unwrap_or(0);
                return format!("{head_num}.{tail}");
            }
            let n: u64 = raw.parse().unwrap_or(0);
            return n.to_string();
        }
    }
    String::new()
}

fn read_comicinfo_title(archive_path: &Path) -> Option<String> {
    let f = std::fs::File::open(archive_path).ok()?;
    let mut za = ZipArchive::new(f).ok()?;
    let mut entry = za.by_name("ComicInfo.xml").ok()?;
    let mut xml = String::new();
    entry.read_to_string(&mut xml).ok()?;

    let mut reader = Reader::from_str(&xml);
    let mut in_title = false;
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) if e.name().as_ref() == b"Title" => in_title = true,
            Ok(Event::Text(t)) if in_title => {
                let text = t.unescape().ok()?.trim().to_string();
                return if text.is_empty() { None } else { Some(text) };
            }
            Ok(Event::End(e)) if e.name().as_ref() == b"Title" => in_title = false,
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    None
}

fn count_archive_pages(archive_path: &Path) -> usize {
    let Ok(f) = std::fs::File::open(archive_path) else {
        return 0;
    };
    let Ok(mut za) = ZipArchive::new(f) else {
        return 0;
    };
    (0..za.len())
        .filter_map(|i| za.by_index(i).ok().map(|e| e.name().to_string()))
        .filter(|name| is_image_ext(Path::new(name)))
        .count()
}

fn list_sorted_dir(dir: &Path) -> Vec<PathBuf> {
    let mut items: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok().map(|x| x.path()))
        .collect();
    items.sort();
    items
}

#[derive(Clone)]
pub struct LibraryService {
    pub download_dir: PathBuf,
}

impl LibraryService {
    pub fn new(download_dir: impl Into<PathBuf>) -> Self {
        Self {
            download_dir: download_dir.into(),
        }
    }

    pub fn find_manga_dir(&self, manga_id: &str) -> LibraryResult<PathBuf> {
        if !self.download_dir.exists() {
            return Err(LibraryError::NotFound(format!(
                "Manga '{manga_id}' not found in library"
            )));
        }
        let candidate = resolve_safe_under(&self.download_dir, manga_id)
            .map_err(|_| LibraryError::NotFound("Access denied: path outside library directory".into()))?;
        if candidate.is_dir() {
            return Ok(candidate);
        }
        for d in list_sorted_dir(&self.download_dir) {
            if d.is_dir()
                && d.file_name()
                    .and_then(|n| n.to_str())
                    .map(|n| n.eq_ignore_ascii_case(manga_id))
                    .unwrap_or(false)
            {
                return Ok(d);
            }
        }
        Err(LibraryError::NotFound(format!(
            "Manga '{manga_id}' not found in library"
        )))
    }

    fn register_export_file(
        f: &Path,
        rel_url_path: String,
        chapters_map: &mut BTreeMap<String, LibraryChapter>,
    ) {
        let Some(ext) = is_archive_ext(f) else {
            return;
        };
        let stem = f
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("chapter")
            .to_string();
        let file_name = f
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("chapter")
            .to_string();
        let chap_key = stem
            .split_once(" - ")
            .map(|(_, r)| r.to_string())
            .unwrap_or_else(|| stem.clone());

        let matched_id = if chapters_map.contains_key(&stem) {
            Some(stem.clone())
        } else {
            chapters_map
                .keys()
                .find(|eid| eid.contains(&stem) || stem.contains(eid.as_str()) || eid.contains(&chap_key))
                .cloned()
        };

        let size = f.metadata().map(|m| m.len()).unwrap_or(0);
        let file_info = ChapterFileInfo {
            format: ext.clone(),
            name: file_name,
            size,
            path: rel_url_path,
        };

        if let Some(mid) = matched_id
            && let Some(entry) = chapters_map.get_mut(&mid)
        {
            if !entry.formats.contains(&ext) {
                entry.formats.push(ext.clone());
            }
            entry.files.push(file_info);
            if entry.page_count == 0 && (ext == "cbz" || ext == "zip") {
                entry.page_count = count_archive_pages(f);
            }
            return;
        }

        let page_count = if ext == "cbz" || ext == "zip" {
            count_archive_pages(f)
        } else {
            0
        };
        let title = if ext == "cbz" {
            read_comicinfo_title(f).unwrap_or(chap_key)
        } else {
            chap_key
        };
        chapters_map.insert(
            stem.clone(),
            LibraryChapter {
                id: stem,
                title,
                kind: ext.clone(),
                page_count,
                formats: vec![ext],
                files: vec![file_info],
            },
        );
    }

    pub fn scan_manga_dir(&self, manga_dir: &Path, include_empty: bool) -> Option<LibraryManga> {
        let dir_name = manga_dir.file_name()?.to_str()?.to_string();
        let meta_file = manga_dir.join("metadata.json");
        let metadata: serde_json::Map<String, Value> = std::fs::read_to_string(&meta_file)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();

        let mut cover_path: Option<String> = None;
        for ext in [".jpg", ".png", ".webp", ".avif", ".jpeg"] {
            let fname = format!("cover{ext}");
            if manga_dir.join(&fname).is_file() {
                cover_path = Some(format!(
                    "/api/downloads/{}/{}",
                    quote_segment(&dir_name),
                    quote_segment(&fname)
                ));
                break;
            }
        }

        let mut chapters_map: BTreeMap<String, LibraryChapter> = BTreeMap::new();

        for sub in list_sorted_dir(manga_dir) {
            if !sub.is_dir() {
                continue;
            }
            let Some(sub_name) = sub.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if sub_name == EXPORTS_DIR_NAME || sub_name.starts_with('.') {
                continue;
            }
            let img_count = list_sorted_dir(&sub)
                .into_iter()
                .filter(|p| p.is_file() && is_image_ext(p))
                .count();
            if img_count > 0 {
                let cid = sub_name.to_string();
                chapters_map.insert(
                    cid.clone(),
                    LibraryChapter {
                        id: cid.clone(),
                        title: cid.clone(),
                        kind: "folder".to_string(),
                        page_count: img_count,
                        formats: vec!["folder".to_string()],
                        files: vec![ChapterFileInfo {
                            format: "folder".to_string(),
                            name: cid.clone(),
                            size: dir_size_bytes(&sub),
                            path: format!(
                                "/api/downloads/{}/{}",
                                quote_segment(&dir_name),
                                quote_segment(&cid)
                            ),
                        }],
                    },
                );
            }
        }

        let exports_dir = manga_dir.join(EXPORTS_DIR_NAME);
        if exports_dir.is_dir() {
            for f in list_sorted_dir(&exports_dir) {
                if f.is_file() && is_archive_ext(&f).is_some() {
                    let fname = f.file_name().and_then(|s| s.to_str()).unwrap_or("");
                    let url_path = format!(
                        "/api/downloads/{}/{EXPORTS_DIR_NAME}/{}",
                        quote_segment(&dir_name),
                        quote_segment(fname)
                    );
                    Self::register_export_file(&f, url_path, &mut chapters_map);
                }
            }
        }

        for f in list_sorted_dir(manga_dir) {
            if f.is_file() && is_archive_ext(&f).is_some() {
                let fname = f.file_name().and_then(|s| s.to_str()).unwrap_or("");
                let url_path = format!(
                    "/api/downloads/{}/{}",
                    quote_segment(&dir_name),
                    quote_segment(fname)
                );
                Self::register_export_file(&f, url_path, &mut chapters_map);
            }
        }

        let chapters: Vec<LibraryChapter> = chapters_map.into_values().collect();
        if !include_empty && chapters.is_empty() {
            return None;
        }

        if cover_path.is_none() {
            for ch in &chapters {
                if ch.kind == "folder" {
                    let chap_dir = manga_dir.join(&ch.id);
                    if let Some(first_img) = list_sorted_dir(&chap_dir)
                        .into_iter()
                        .find(|p| p.is_file() && is_image_ext(p))
                        && let Some(img_name) = first_img.file_name().and_then(|s| s.to_str())
                    {
                        cover_path = Some(format!(
                            "/api/downloads/{}/{}/{}",
                            quote_segment(&dir_name),
                            quote_segment(&ch.id),
                            quote_segment(img_name)
                        ));
                        break;
                    }
                }
            }
            if cover_path.is_none() {
                for ch in &chapters {
                    if ch.page_count > 0 && (ch.kind == "cbz" || ch.kind == "zip")
                        && let Some(first_file) = ch.files.first()
                    {
                        cover_path = Some(format!(
                            "/api/read/{}/{}/page/0",
                            quote_segment(&dir_name),
                            quote_segment(&first_file.name)
                        ));
                        break;
                    }
                }
            }
        }

        let get_str = |k: &str, default: &str| -> String {
            metadata
                .get(k)
                .and_then(|v| v.as_str())
                .unwrap_or(default)
                .to_string()
        };

        let meta_cover = get_str("cover_url", "");
        Some(LibraryManga {
            id: dir_name.clone(),
            title: get_str("title", &dir_name),
            author: get_str("author", "Unknown"),
            description: get_str("description", ""),
            source: get_str("source", "Unknown"),
            status: get_str("status", ""),
            url: get_str("url", ""),
            reading_mode: get_str("reading_mode", "unknown"),
            cover_url: cover_path.unwrap_or(meta_cover),
            chapter_count: chapters.len(),
            chapters,
        })
    }

    pub fn scan_library(&self) -> Vec<LibraryManga> {
        if !self.download_dir.is_dir() {
            return Vec::new();
        }
        list_sorted_dir(&self.download_dir)
            .into_iter()
            .filter(|p| {
                p.is_dir()
                    && !p
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("")
                        .starts_with('.')
            })
            .filter_map(|p| self.scan_manga_dir(&p, false))
            .collect()
    }

    fn build_readable_chapters(manga: &LibraryManga) -> Vec<ReadableChapterRef> {
        let readable_set: HashSet<&str> = READABLE_FORMATS.iter().copied().collect();
        manga
            .chapters
            .iter()
            .filter(|ch| ch.formats.iter().any(|f| readable_set.contains(f.to_ascii_lowercase().as_str())))
            .map(|ch| ReadableChapterRef {
                id: ch.id.clone(),
                title: ch.title.clone(),
                number: extract_chapter_number(&ch.id, &ch.title),
            })
            .collect()
    }

    fn find_chapter_archive(&self, manga_dir: &Path, chapter_id: &str) -> Option<PathBuf> {
        if let Ok(direct) = resolve_safe_under(manga_dir, chapter_id)
            && direct.is_file()
            && matches!(is_archive_ext(&direct).as_deref(), Some("cbz" | "zip"))
        {
            return Some(direct);
        }

        let clean_id = Path::new(chapter_id)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(chapter_id);

        let mut search_dirs = Vec::new();
        let exports_dir = manga_dir.join(EXPORTS_DIR_NAME);
        if exports_dir.is_dir() {
            search_dirs.push(exports_dir);
        }
        search_dirs.push(manga_dir.to_path_buf());

        let candidates = [
            format!("{clean_id}.cbz"),
            format!("{clean_id}.zip"),
            clean_id.to_string(),
        ];
        for sdir in &search_dirs {
            for name in &candidates {
                let p = sdir.join(name);
                if p.is_file() && matches!(is_archive_ext(&p).as_deref(), Some("cbz" | "zip")) {
                    return Some(p);
                }
            }
        }

        let target_lower = clean_id.to_ascii_lowercase();
        for sdir in &search_dirs {
            for f in list_sorted_dir(sdir) {
                if f.is_file() && matches!(is_archive_ext(&f).as_deref(), Some("cbz" | "zip")) {
                    let stem = f.file_stem().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
                    let name = f.file_name().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
                    if stem == target_lower || name == target_lower {
                        return Some(f);
                    }
                }
            }
        }
        None
    }

    pub fn get_chapter_pages(&self, manga_id: &str, chapter_id: &str) -> LibraryResult<OfflineChapterPages> {
        let manga_dir = self.find_manga_dir(manga_id)?;
        let dir_name = manga_dir
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(manga_id)
            .to_string();

        let manga_entry = self.scan_manga_dir(&manga_dir, true);
        let manga_title = manga_entry
            .as_ref()
            .map(|m| m.title.clone())
            .unwrap_or_else(|| dir_name.clone());
        let readable_chapters = manga_entry
            .as_ref()
            .map(Self::build_readable_chapters)
            .unwrap_or_default();

        let lookup_id = if chapter_id == "latest" {
            readable_chapters
                .last()
                .map(|c| c.id.as_str())
                .unwrap_or(chapter_id)
        } else {
            chapter_id
        };

        let mut chapter_dir: Option<PathBuf> = None;
        if lookup_id != EXPORTS_DIR_NAME && !lookup_id.starts_with(&format!("{EXPORTS_DIR_NAME}/")) {
            if let Ok(candidate) = resolve_safe_under(&manga_dir, lookup_id)
                && candidate.is_dir()
                && candidate.file_name().and_then(|s| s.to_str()) != Some(EXPORTS_DIR_NAME)
            {
                chapter_dir = Some(candidate);
            }
            if chapter_dir.is_none() {
                let target_lower = lookup_id.to_ascii_lowercase();
                for d in list_sorted_dir(&manga_dir) {
                    if d.is_dir() {
                        let dname = d.file_name().and_then(|s| s.to_str()).unwrap_or("");
                        if dname == EXPORTS_DIR_NAME {
                            continue;
                        }
                        let d_lower = dname.to_ascii_lowercase();
                        if d_lower.contains(&target_lower) || target_lower.contains(&d_lower) {
                            chapter_dir = Some(d);
                            break;
                        }
                    }
                }
            }
        }

        if let Some(cdir) = chapter_dir
            && cdir.is_dir()
        {
            let cname = cdir
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_string();
            let images: Vec<String> = list_sorted_dir(&cdir)
                .into_iter()
                .filter(|p| p.is_file() && is_image_ext(p))
                .filter_map(|p| p.file_name().and_then(|s| s.to_str()).map(ToString::to_string))
                .collect();
            if !images.is_empty() {
                let pages: Vec<String> = images
                    .iter()
                    .map(|img_name| {
                        format!(
                            "/api/downloads/{}/{}/{}",
                            quote_segment(&dir_name),
                            quote_segment(&cname),
                            quote_segment(img_name)
                        )
                    })
                    .collect();
                return Ok(OfflineChapterPages {
                    manga_id: dir_name,
                    manga_title,
                    chapter_id: cname.clone(),
                    chapter_title: cname.clone(),
                    title: cname,
                    page_count: pages.len(),
                    pages,
                    chapters: readable_chapters,
                });
            }
        }

        if let Some(arc_path) = self.find_chapter_archive(&manga_dir, lookup_id) {
            let f = std::fs::File::open(&arc_path)?;
            let mut za = ZipArchive::new(f)
                .map_err(|e| LibraryError::NotFound(format!("Invalid archive: {e}")))?;
            let mut img_names: Vec<String> = (0..za.len())
                .filter_map(|i| za.by_index(i).ok().map(|e| e.name().to_string()))
                .filter(|n| is_image_ext(Path::new(n)))
                .collect();
            img_names.sort();

            let rel_archive = arc_path
                .strip_prefix(&manga_dir)
                .unwrap_or(&arc_path)
                .to_string_lossy()
                .replace('\\', "/");
            let pages: Vec<String> = (0..img_names.len())
                .map(|idx| {
                    format!(
                        "/api/read/{}/{}/page/{idx}",
                        quote_segment(&dir_name),
                        rel_archive
                    )
                })
                .collect();
            let arc_stem = arc_path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or(lookup_id)
                .to_string();
            let chap_title = read_comicinfo_title(&arc_path).unwrap_or_else(|| arc_stem.clone());
            return Ok(OfflineChapterPages {
                manga_id: dir_name,
                manga_title,
                chapter_id: arc_stem,
                chapter_title: chap_title.clone(),
                title: chap_title,
                page_count: pages.len(),
                pages,
                chapters: readable_chapters,
            });
        }

        Err(LibraryError::NotFound(format!(
            "Chapter '{chapter_id}' not found for manga '{manga_id}'"
        )))
    }

    pub fn get_archive_page_data(
        &self,
        manga_id: &str,
        archive_name: &str,
        page_idx: isize,
    ) -> LibraryResult<(Vec<u8>, &'static str)> {
        let manga_dir = self.find_manga_dir(manga_id)?;
        let archive_path = self
            .find_chapter_archive(&manga_dir, archive_name)
            .ok_or_else(|| LibraryError::NotFound(format!("Archive '{archive_name}' not found")))?;

        let f = std::fs::File::open(&archive_path)?;
        let mut za = ZipArchive::new(f)
            .map_err(|e| LibraryError::NotFound(format!("Invalid archive: {e}")))?;
        let mut img_names: Vec<String> = (0..za.len())
            .filter_map(|i| za.by_index(i).ok().map(|e| e.name().to_string()))
            .filter(|n| is_image_ext(Path::new(n)))
            .collect();
        img_names.sort();

        if page_idx < 0 || (page_idx as usize) >= img_names.len() {
            return Err(LibraryError::BadIndex(format!(
                "Page index {page_idx} out of range (0-{})",
                img_names.len().saturating_sub(1)
            )));
        }

        let target = &img_names[page_idx as usize];
        let mut entry = za
            .by_name(target)
            .map_err(|e| LibraryError::NotFound(format!("Entry read error: {e}")))?;
        let mut data = Vec::with_capacity(entry.size() as usize);
        entry.read_to_end(&mut data)?;

        let mime = match Path::new(target)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .as_deref()
        {
            Some("png") => "image/png",
            Some("webp") => "image/webp",
            Some("avif") => "image/avif",
            Some("gif") => "image/gif",
            Some("bmp") => "image/bmp",
            _ => "image/jpeg",
        };
        Ok((data, mime))
    }

    pub fn delete_manga(&self, manga_id: &str) -> LibraryResult<PathBuf> {
        let manga_dir = self.find_manga_dir(manga_id)?;
        std::fs::remove_dir_all(&manga_dir)?;
        Ok(manga_dir)
    }

    /// Update `title` and/or `cover_url` in `metadata.json` for a library manga.
    pub fn update_manga_metadata(
        &self,
        manga_id: &str,
        title: Option<&str>,
        cover_url: Option<&str>,
    ) -> LibraryResult<LibraryManga> {
        let manga_dir = self.find_manga_dir(manga_id)?;
        let dir_name = manga_dir
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(manga_id)
            .to_string();
        let meta_file = manga_dir.join("metadata.json");
        let mut metadata: serde_json::Map<String, Value> = if meta_file.is_file() {
            std::fs::read_to_string(&meta_file)
                .ok()
                .and_then(|raw| serde_json::from_str(&raw).ok())
                .unwrap_or_default()
        } else {
            serde_json::Map::new()
        };

        let missing_id = metadata
            .get("id")
            .and_then(|v| v.as_str())
            .map(|s| s.is_empty())
            .unwrap_or(true);
        if missing_id {
            metadata.insert("id".to_string(), Value::String(dir_name.clone()));
        }
        if let Some(t) = title {
            let trimmed = t.trim();
            if !trimmed.is_empty() {
                metadata.insert("title".to_string(), Value::String(trimmed.to_string()));
            }
        }
        if let Some(cu) = cover_url {
            let trimmed = cu.trim();
            if !trimmed.starts_with("data:") {
                metadata.insert("cover_url".to_string(), Value::String(trimmed.to_string()));
            }
        }

        let serialized = serde_json::to_string_pretty(&Value::Object(metadata.clone()))
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        std::fs::write(&meta_file, serialized)?;

        Ok(self
            .scan_manga_dir(&manga_dir, true)
            .unwrap_or_else(|| LibraryManga {
                id: dir_name.clone(),
                title: metadata
                    .get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or(&dir_name)
                    .to_string(),
                author: "Unknown".to_string(),
                description: String::new(),
                source: "Unknown".to_string(),
                status: String::new(),
                url: String::new(),
                reading_mode: "unknown".to_string(),
                cover_url: String::new(),
                chapter_count: 0,
                chapters: Vec::new(),
            }))
    }

    /// Validate and save an uploaded cover image for a library manga.
    pub fn save_uploaded_cover(
        &self,
        manga_id: &str,
        data: &[u8],
        filename: &str,
        content_type: &str,
    ) -> LibraryResult<LibraryManga> {
        let manga_dir = self.find_manga_dir(manga_id)?;
        validate_cover_image(data)?;
        let ext = infer_cover_extension(filename, content_type);
        save_cover_bytes(&manga_dir, data, &ext)?;
        let dir_name = manga_dir
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(manga_id)
            .to_string();
        Ok(self
            .scan_manga_dir(&manga_dir, true)
            .unwrap_or_else(|| LibraryManga {
                id: dir_name.clone(),
                title: dir_name,
                author: "Unknown".to_string(),
                description: String::new(),
                source: "Unknown".to_string(),
                status: String::new(),
                url: String::new(),
                reading_mode: "unknown".to_string(),
                cover_url: String::new(),
                chapter_count: 0,
                chapters: Vec::new(),
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{DynamicImage, ImageFormat, Rgb, RgbImage};
    use mangadl_media::{ComicInfo, export_to_cbz};
    use std::io::Cursor;

    fn png_bytes() -> Vec<u8> {
        let mut buf = Vec::new();
        DynamicImage::ImageRgb8(RgbImage::from_pixel(200, 300, Rgb([30, 140, 210])))
            .write_to(&mut Cursor::new(&mut buf), ImageFormat::Png)
            .unwrap();
        buf
    }

    #[test]
    fn scans_ignores_ghosts_reads_cbz_and_deletes_manga() {
        let tmp = std::env::temp_dir().join("mangadl_library_test");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        // Ghost dir (metadata.json only, 0 chapters) must be skipped by scan_library
        let ghost = tmp.join("ghost-series");
        std::fs::create_dir_all(&ghost).unwrap();
        std::fs::write(ghost.join("metadata.json"), r#"{"title":"Ghost"}"#).unwrap();

        // Real CBZ-only manga
        let real = tmp.join("real-manga");
        let ch_src = tmp.join("_src");
        std::fs::create_dir_all(real.join("_exports")).unwrap();
        std::fs::create_dir_all(&ch_src).unwrap();
        let img_p = ch_src.join("0001.png");
        std::fs::write(&img_p, png_bytes()).unwrap();
        let cbz = real.join("_exports").join("chapter-001.cbz");
        export_to_cbz(
            &[img_p],
            &cbz,
            Some(&ComicInfo {
                series: "Real Manga".into(),
                title: "Chương 1".into(),
                number: "1".into(),
                web: "".into(),
                manga: "Yes".into(),
            }),
        )
        .unwrap();

        let svc = LibraryService::new(&tmp);
        let items = svc.scan_library();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].id, "real-manga");
        assert_eq!(items[0].cover_url, "/api/read/real-manga/chapter-001.cbz/page/0");

        let pages = svc.get_chapter_pages("real-manga", "chapter-001").unwrap();
        assert_eq!(pages.page_count, 1);
        assert_eq!(pages.chapter_title, "Chương 1");

        let (bytes, mime) = svc.get_archive_page_data("real-manga", "chapter-001.cbz", 0).unwrap();
        assert_eq!(mime, "image/png");
        assert!(!bytes.is_empty());

        svc.delete_manga("real-manga").unwrap();
        assert!(svc.scan_library().is_empty());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    fn jpeg_bytes() -> Vec<u8> {
        let mut buf = Vec::new();
        DynamicImage::ImageRgb8(RgbImage::from_pixel(120, 160, Rgb([210, 80, 30])))
            .write_to(&mut Cursor::new(&mut buf), ImageFormat::Jpeg)
            .unwrap();
        buf
    }

    #[test]
    fn library_cover_fallback_matches_python() {
        let tmp = tempfile::tempdir().unwrap();
        let dl_dir = tmp.path().join("downloads");

        // 1. Folder with cover.jpg -> returns local cover URL
        let m1 = dl_dir.join("series-with-cover");
        std::fs::create_dir_all(m1.join("chapter-001")).unwrap();
        std::fs::write(m1.join("cover.jpg"), png_bytes()).unwrap();
        std::fs::write(m1.join("chapter-001").join("001.png"), png_bytes()).unwrap();

        // 2. Folder without cover.* but with chapter images -> uses first image of first chapter
        let m2 = dl_dir.join("series-no-cover");
        std::fs::create_dir_all(m2.join("chapter-001")).unwrap();
        std::fs::write(m2.join("chapter-001").join("001.png"), png_bytes()).unwrap();

        // 3. Folder with metadata.json only (0 chapters, no cover) -> empty cover_url
        let m3 = dl_dir.join("series-empty");
        std::fs::create_dir_all(&m3).unwrap();
        std::fs::write(m3.join("metadata.json"), r#"{"title":"Empty Series"}"#).unwrap();

        // 4. CBZ-only chapter in _exports/ without cover.* -> uses /api/read/.../page/0
        let m4 = dl_dir.join("series-cbz-only");
        let ch_src = tmp.path().join("_src_cbz");
        std::fs::create_dir_all(m4.join("_exports")).unwrap();
        std::fs::create_dir_all(&ch_src).unwrap();
        let p = ch_src.join("001.png");
        std::fs::write(&p, png_bytes()).unwrap();
        export_to_cbz(&[p], &m4.join("_exports").join("chapter-001.cbz"), None).unwrap();

        let svc = LibraryService::new(&dl_dir);
        let items: std::collections::HashMap<String, LibraryManga> = svc
            .scan_library()
            .into_iter()
            .map(|m| (m.id.clone(), m))
            .collect();

        assert_eq!(
            items["series-with-cover"].cover_url,
            "/api/downloads/series-with-cover/cover.jpg"
        );
        assert_eq!(
            items["series-no-cover"].cover_url,
            "/api/downloads/series-no-cover/chapter-001/001.png"
        );
        assert_eq!(
            items["series-cbz-only"].cover_url,
            "/api/read/series-cbz-only/chapter-001.cbz/page/0"
        );
        assert!(!items.contains_key("series-empty"));
        assert_eq!(svc.scan_manga_dir(&m3, true).unwrap().cover_url, "");
    }

    #[tokio::test]
    async fn library_update_title_and_upload_cover_service() {
        let tmp = tempfile::tempdir().unwrap();
        let dl_dir = tmp.path().join("downloads");
        let manga_dir = dl_dir.join("sample-manga");
        std::fs::create_dir_all(manga_dir.join("chapter-001")).unwrap();
        std::fs::write(
            manga_dir.join("metadata.json"),
            r#"{"id":"sample-manga","title":"Truyện Cũ"}"#,
        )
        .unwrap();
        std::fs::write(manga_dir.join("chapter-001").join("001.png"), png_bytes()).unwrap();

        let svc = LibraryService::new(&dl_dir);

        // 1. Update title + save data URI cover
        let b64 = base64::engine::general_purpose::STANDARD.encode(png_bytes());
        let data_uri = format!("data:image/png;base64,{b64}");
        let updated = svc
            .update_manga_metadata("sample-manga", Some("Tên Mới Đã Sửa"), Some(&data_uri))
            .unwrap();
        assert_eq!(updated.title, "Tên Mới Đã Sửa");

        let saved = save_cover_from_source(&manga_dir, &data_uri, "", true).await;
        assert!(saved.is_some());
        let rescanned = svc.scan_manga_dir(&manga_dir, true).unwrap();
        assert_eq!(rescanned.cover_url, "/api/downloads/sample-manga/cover.png");
        assert!(manga_dir.join("cover.png").is_file());

        // 2. Upload new jpg cover (removes old cover.png)
        let uploaded = svc
            .save_uploaded_cover("sample-manga", &jpeg_bytes(), "new-cover.jpg", "image/jpeg")
            .unwrap();
        assert_eq!(uploaded.cover_url, "/api/downloads/sample-manga/cover.jpg");
        assert!(manga_dir.join("cover.jpg").is_file());
        assert!(!manga_dir.join("cover.png").exists());

        // 3. Reject invalid image bytes and path traversal
        let bad = svc.save_uploaded_cover("sample-manga", b"not-an-image", "bad.jpg", "image/jpeg");
        assert!(matches!(bad, Err(LibraryError::InvalidCover(_))));
        let trav = svc.update_manga_metadata("../escape", Some("X"), None);
        assert!(matches!(trav, Err(LibraryError::NotFound(_))));
    }
}
