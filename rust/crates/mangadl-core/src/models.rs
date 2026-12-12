use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ChapterInfo {
    pub id: String,
    pub title: String,
    pub chapter_number: String,
    pub url: String,
    pub upload_date: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MangaMetadata {
    pub id: String,
    pub title: String,
    pub description: String,
    pub cover_url: String,
    pub author: String,
    pub status: String,
    pub source: String,
    pub chapters: Vec<ChapterInfo>,
    pub url: String,
    pub kind: String,
    pub reading_mode: String,
    pub confidence: f64,
    pub site: String,
    pub image_count: Option<usize>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ChapterPages {
    pub chapter_id: String,
    pub chapter_title: String,
    pub pages: Vec<String>,
    pub headers: HashMap<String, String>,
    pub reading_mode: String,
    pub mode: String,
    pub confidence: f64,
    pub derived_gallery: bool,
    /// Distinct CDN hosts actually observed from sample pages (used for host failover).
    #[serde(default)]
    pub cdn_hosts: Vec<String>,
    /// When paged gallery images cannot be derived upfront, holds reader page URLs (1..=N)
    /// so the downloader can resolve & download each page in a rolling pipeline.
    #[serde(default)]
    pub gallery_page_urls: Vec<String>,
    /// Candidate image lists observed during initial page 1..2 probe (used to filter repeated banners).
    #[serde(default)]
    pub resolved_page_samples: Vec<Vec<String>>,
    /// Tổng số trang dự kiến (dùng cho chế độ non-rolling: so sánh với pages.len() để phát hiện thiếu).
    #[serde(default)]
    pub total_expected_pages: Option<usize>,
    /// Chỉ số trang (1-based) không có ảnh để downloader tạo row `failed` (dùng cho non-rolling).
    #[serde(default)]
    pub failed_page_indices: Vec<usize>,
}
