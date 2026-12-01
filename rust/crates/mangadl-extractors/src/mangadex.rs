use crate::ExtractorContext;
use crate::http::{build_http_client, header_map_from_pairs, map_status_error};
use mangadl_core::DEFAULT_USER_AGENT;
use mangadl_core::errors::{AppError, ErrorCode};
use mangadl_core::models::{ChapterInfo, ChapterPages, MangaMetadata};
use regex::Regex;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

static UUID_REGEX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12})")
        .expect("uuid regex")
});

#[derive(Debug, Clone)]
pub struct MangaDexExtractor {
    pub base_api: String,
}

impl Default for MangaDexExtractor {
    fn default() -> Self {
        Self::new()
    }
}

fn capitalize_first(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) => format!("{}{}", c.to_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

impl MangaDexExtractor {
    pub fn new() -> Self {
        Self {
            base_api: "https://api.mangadex.org".to_string(),
        }
    }

    pub fn with_base_api(base_api: impl Into<String>) -> Self {
        Self {
            base_api: base_api.into().trim_end_matches('/').to_string(),
        }
    }

    pub fn can_handle(url: &str) -> bool {
        let lower = url.to_ascii_lowercase();
        lower.contains("mangadex.org") || lower.contains("api.mangadex.org")
    }

    pub fn extract_uuid(url_or_id: &str) -> Option<String> {
        UUID_REGEX.captures(url_or_id).map(|c| c[1].to_string())
    }

    fn pick_localized(val: Option<&Value>, fallback: &str) -> String {
        let Some(Value::Object(map)) = val else {
            return fallback.to_string();
        };
        if let Some(Value::String(en)) = map.get("en")
            && !en.is_empty()
        {
            return en.clone();
        }
        map.values()
            .find_map(|v| v.as_str().filter(|s| !s.is_empty()).map(str::to_string))
            .unwrap_or_else(|| fallback.to_string())
    }

    pub async fn fetch_metadata(
        &self,
        url: &str,
        ctx: &ExtractorContext,
    ) -> Result<MangaMetadata, AppError> {
        let target_uuid = Self::extract_uuid(url).ok_or_else(|| {
            AppError::new(ErrorCode::InvalidUrl)
                .with_detail(format!("Could not find valid MangaDex UUID in URL: {url}"))
        })?;
        let mut manga_id = target_uuid.clone();
        let client = build_http_client(ctx.allow_private_hosts)?;
        let headers = header_map_from_pairs([
            ("User-Agent", DEFAULT_USER_AGENT),
            ("Referer", "https://mangadex.org/"),
            ("Accept", "application/json"),
        ]);

        if url.contains("/chapter/") {
            let chap_url = format!("{}/chapter/{target_uuid}", self.base_api);
            let resp = client
                .get(&chap_url)
                .headers(headers.clone())
                .send()
                .await
                .map_err(|e| AppError::new(ErrorCode::Network).with_detail(e.to_string()))?;
            let status = resp.status().as_u16();
            if status >= 400 {
                return Err(map_status_error(status, &chap_url));
            }
            let body: Value = resp
                .json()
                .await
                .map_err(|e| AppError::new(ErrorCode::Network).with_detail(e.to_string()))?;
            if let Some(rels) = body["data"]["relationships"].as_array() {
                for rel in rels {
                    if rel["type"].as_str() == Some("manga")
                        && let Some(id) = rel["id"].as_str()
                    {
                        manga_id = id.to_string();
                        break;
                    }
                }
            }
        }

        let manga_url = format!("{}/manga/{manga_id}", self.base_api);
        let manga_resp = client
            .get(&manga_url)
            .headers(headers.clone())
            .query(&[
                ("includes[]", "cover_art"),
                ("includes[]", "author"),
                ("includes[]", "artist"),
            ])
            .send()
            .await
            .map_err(|e| AppError::new(ErrorCode::Network).with_detail(e.to_string()))?;
        let m_status = manga_resp.status().as_u16();
        if m_status >= 400 {
            return Err(map_status_error(m_status, &manga_url));
        }
        let manga_json: Value = manga_resp
            .json()
            .await
            .map_err(|e| AppError::new(ErrorCode::Network).with_detail(e.to_string()))?;

        let data = &manga_json["data"];
        let attr = &data["attributes"];
        let fallback_title = format!("Manga {manga_id}");
        let title = Self::pick_localized(attr.get("title"), &fallback_title);
        let description = Self::pick_localized(attr.get("description"), "");
        let status = capitalize_first(attr["status"].as_str().unwrap_or("unknown"));

        let mut author = "Unknown".to_string();
        let mut cover_url = String::new();
        if let Some(rels) = data["relationships"].as_array() {
            for rel in rels {
                let rel_type = rel["type"].as_str().unwrap_or("");
                let rel_attr = &rel["attributes"];
                if (rel_type == "author" || rel_type == "artist") && author == "Unknown" {
                    if let Some(name) = rel_attr["name"].as_str()
                        && !name.is_empty()
                    {
                        author = name.to_string();
                    }
                } else if rel_type == "cover_art"
                    && let Some(file_name) = rel_attr["fileName"].as_str()
                    && !file_name.is_empty()
                {
                    cover_url = format!("https://uploads.mangadex.org/covers/{manga_id}/{file_name}");
                }
            }
        }

        let mut chapters = Vec::new();
        let mut seen_ids = HashSet::new();
        let mut offset = 0usize;
        let limit = 500usize;

        loop {
            let feed_url = format!("{}/manga/{manga_id}/feed", self.base_api);
            let Ok(feed_resp) = client
                .get(&feed_url)
                .headers(headers.clone())
                .query(&[
                    ("limit", limit.to_string()),
                    ("offset", offset.to_string()),
                    ("translatedLanguage[]", "en".to_string()),
                    ("order[chapter]", "asc".to_string()),
                    ("includeExternalUrl", "0".to_string()),
                ])
                .send()
                .await
            else {
                break;
            };
            if feed_resp.status().as_u16() != 200 {
                break;
            }
            let Ok(feed_json) = feed_resp.json::<Value>().await else {
                break;
            };
            let Some(feed_data) = feed_json["data"].as_array() else {
                break;
            };
            let total = feed_json["total"].as_u64().unwrap_or(0) as usize;
            let batch_len = feed_data.len();

            for ch in feed_data {
                let ch_attr = &ch["attributes"];
                if ch_attr
                    .get("externalUrl")
                    .is_some_and(|v| !v.is_null() && v.as_str() != Some(""))
                {
                    continue;
                }
                let Some(ch_id) = ch["id"].as_str() else {
                    continue;
                };
                if !seen_ids.insert(ch_id.to_string()) {
                    continue;
                }
                let ch_num = ch_attr["chapter"].as_str().unwrap_or("0");
                let ch_name = ch_attr["title"].as_str().unwrap_or("");
                let pub_date = ch_attr["publishAt"].as_str().map(str::to_string);
                let display_title = if ch_name.is_empty() {
                    format!("Chapter {ch_num}")
                } else {
                    format!("Chapter {ch_num}: {ch_name}")
                };
                chapters.push(ChapterInfo {
                    id: ch_id.to_string(),
                    title: display_title,
                    chapter_number: ch_num.to_string(),
                    url: format!("https://mangadex.org/chapter/{ch_id}"),
                    upload_date: pub_date,
                });
            }

            offset += batch_len;
            if offset >= total || batch_len == 0 {
                break;
            }
        }

        chapters.sort_by(|a, b| {
            let fa = a.chapter_number.parse::<f64>().unwrap_or(0.0);
            let fb = b.chapter_number.parse::<f64>().unwrap_or(0.0);
            fa.partial_cmp(&fb).unwrap_or(std::cmp::Ordering::Equal)
        });

        let is_long_strip = attr["tags"].as_array().is_some_and(|tags| {
            tags.iter().any(|t| {
                t["attributes"]["name"]["en"]
                    .as_str()
                    .is_some_and(|s| s.eq_ignore_ascii_case("long strip"))
            })
        });

        Ok(MangaMetadata {
            id: manga_id.clone(),
            title,
            description,
            cover_url,
            author,
            status,
            source: "mangadex".to_string(),
            chapters,
            url: format!("https://mangadex.org/title/{manga_id}"),
            kind: "series".to_string(),
            reading_mode: if is_long_strip { "vertical" } else { "paged" }.to_string(),
            confidence: 1.0,
            site: "mangadex.org".to_string(),
            image_count: None,
        })
    }

    pub async fn fetch_chapter_pages(
        &self,
        chapter_url_or_id: &str,
        ctx: &ExtractorContext,
    ) -> Result<ChapterPages, AppError> {
        let chapter_id = Self::extract_uuid(chapter_url_or_id).ok_or_else(|| {
            AppError::new(ErrorCode::InvalidUrl)
                .with_detail(format!("Invalid MangaDex chapter identifier: {chapter_url_or_id}"))
        })?;
        let client = build_http_client(ctx.allow_private_hosts)?;
        let headers = header_map_from_pairs([
            ("User-Agent", DEFAULT_USER_AGENT),
            ("Referer", "https://mangadex.org/"),
            ("Accept", "application/json"),
        ]);

        let mut title = format!("Chapter {chapter_id}");
        let chap_url = format!("{}/chapter/{chapter_id}", self.base_api);
        if let Ok(resp) = client.get(&chap_url).headers(headers.clone()).send().await
            && resp.status().as_u16() == 200
            && let Ok(val) = resp.json::<Value>().await
        {
            let ch_attr = &val["data"]["attributes"];
            let ch_num = ch_attr["chapter"].as_str().unwrap_or("");
            let ch_name = ch_attr["title"].as_str().unwrap_or("");
            title = if ch_name.is_empty() {
                format!("Chapter {ch_num}")
            } else {
                format!("Chapter {ch_num}: {ch_name}")
            };
        }

        let at_home_url = format!("{}/at-home/server/{chapter_id}", self.base_api);
        let resp = client
            .get(&at_home_url)
            .headers(headers)
            .send()
            .await
            .map_err(|e| AppError::new(ErrorCode::Network).with_detail(e.to_string()))?;
        let status = resp.status().as_u16();
        if status >= 400 {
            return Err(map_status_error(status, &at_home_url));
        }
        let at_home: Value = resp
            .json()
            .await
            .map_err(|e| AppError::new(ErrorCode::Network).with_detail(e.to_string()))?;

        let base_url = at_home["baseUrl"].as_str().unwrap_or("");
        let ch_hash = at_home["chapter"]["hash"].as_str().unwrap_or("");
        let pages = at_home["chapter"]["data"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str())
                    .map(|fn_| format!("{base_url}/data/{ch_hash}/{fn_}"))
                    .collect()
            })
            .unwrap_or_default();

        let mut out_headers = HashMap::new();
        out_headers.insert("Referer".to_string(), "https://mangadex.org/".to_string());
        out_headers.insert("User-Agent".to_string(), DEFAULT_USER_AGENT.to_string());

        Ok(ChapterPages {
            chapter_id,
            chapter_title: title,
            pages,
            headers: out_headers,
            reading_mode: "paged".to_string(),
            mode: "http".to_string(),
            confidence: 1.0,
            derived_gallery: false,
            ..Default::default()
        })
    }
}
