use chrono::{DateTime, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use thiserror::Error;
use url::Url;

static DOMAIN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\A[a-z0-9](?:[a-z0-9.\-]*[a-z0-9])?\z").expect("valid regex"));

#[derive(Debug, Error)]
pub enum CookieError {
    #[error("{0}")]
    Invalid(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

pub type CookieResult<T> = Result<T, CookieError>;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CookieEntry {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    #[serde(rename = "httpOnly")]
    pub http_only: bool,
    pub secure: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires: Option<f64>,
    #[serde(rename = "sameSite", skip_serializing_if = "Option::is_none")]
    pub same_site: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CookieSummary {
    pub domain: String,
    pub count: usize,
    pub expires: Option<String>,
}

pub fn normalize_domain(domain: &str) -> CookieResult<String> {
    let mut raw = domain.trim().to_ascii_lowercase();
    if raw.is_empty() || raw.contains("..") || raw.contains('\\') {
        return Err(CookieError::Invalid(format!(
            "Tên miền không hợp lệ: {domain:?}"
        )));
    }
    if raw.contains("://") {
        let parsed = Url::parse(&raw)
            .map_err(|_| CookieError::Invalid(format!("Tên miền không hợp lệ: {domain:?}")))?;
        if parsed.scheme() != "http" && parsed.scheme() != "https" {
            return Err(CookieError::Invalid(format!(
                "Tên miền không hợp lệ: {domain:?}"
            )));
        }
        raw = parsed.host_str().unwrap_or("").to_ascii_lowercase();
    } else {
        if raw.contains('/') {
            return Err(CookieError::Invalid(format!(
                "Tên miền không hợp lệ: {domain:?}"
            )));
        }
        raw = raw.split(':').next().unwrap_or("").to_string();
    }

    raw = raw.trim_start_matches('.').to_string();
    if raw.is_empty() || raw.contains("..") || !DOMAIN_RE.is_match(&raw) {
        return Err(CookieError::Invalid(format!(
            "Tên miền không hợp lệ: {domain:?}"
        )));
    }
    Ok(raw)
}

fn cookie_file(cookies_dir: &Path, domain: &str) -> CookieResult<PathBuf> {
    let clean = normalize_domain(domain)?;
    Ok(cookies_dir.join(format!("{clean}.json")))
}

fn ua_file(cookies_dir: &Path, domain: &str) -> CookieResult<PathBuf> {
    let clean = normalize_domain(domain)?;
    Ok(cookies_dir.join(format!("{clean}.ua.txt")))
}

fn map_same_site(raw: Option<&str>) -> Option<String> {
    match raw?.trim().to_ascii_lowercase().as_str() {
        "no_restriction" | "none" => Some("None".to_string()),
        "lax" => Some("Lax".to_string()),
        "strict" => Some("Strict".to_string()),
        _ => None,
    }
}

fn value_as_string(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn normalize_cookie_value_obj(
    obj: &serde_json::Map<String, Value>,
    default_domain: Option<&str>,
) -> Option<CookieEntry> {
    let name = obj.get("name").and_then(value_as_string)?;
    if name.is_empty() {
        return None;
    }
    let value = obj.get("value").and_then(value_as_string)?;
    let dom = obj
        .get("domain")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or(default_domain)
        .unwrap_or("")
        .to_string();
    if dom.is_empty() {
        return None;
    }

    let expires = obj
        .get("expires")
        .or_else(|| obj.get("expirationDate"))
        .and_then(|v| match v {
            Value::Number(n) => n.as_f64(),
            Value::String(s) => s.trim().parse::<f64>().ok(),
            _ => None,
        })
        .filter(|e| *e > 0.0);

    let same_site = map_same_site(obj.get("sameSite").and_then(|v| v.as_str()));
    let path = obj
        .get("path")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("/")
        .to_string();

    Some(CookieEntry {
        name,
        value,
        domain: dom,
        path,
        http_only: obj.get("httpOnly").and_then(|v| v.as_bool()).unwrap_or(false),
        secure: obj.get("secure").and_then(|v| v.as_bool()).unwrap_or(false),
        expires,
        same_site,
    })
}

fn parse_netscape_cookies(text: &str, default_domain: Option<&str>) -> Vec<CookieEntry> {
    let mut cookies = Vec::new();
    for raw_line in text.lines() {
        let mut line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let mut http_only = false;
        if let Some(rest) = line.strip_prefix("#HttpOnly_") {
            http_only = true;
            line = rest;
        } else if line.starts_with('#') {
            continue;
        }

        let tab_parts: Vec<&str> = line.split('\t').collect();
        let (dom, path, secure_str, exp_str, name, value) = if tab_parts.len() >= 7 {
            (
                tab_parts[0],
                tab_parts[2],
                tab_parts[3],
                tab_parts[4],
                tab_parts[5],
                tab_parts[6..].join("\t"),
            )
        } else {
            let ws_parts: Vec<&str> = line.split_whitespace().collect();
            if ws_parts.len() < 7 {
                continue;
            }
            (
                ws_parts[0],
                ws_parts[2],
                ws_parts[3],
                ws_parts[4],
                ws_parts[5],
                ws_parts[6].to_string(),
            )
        };

        let clean_dom = if dom.is_empty() {
            default_domain.unwrap_or("")
        } else {
            dom
        };
        if clean_dom.is_empty() || name.is_empty() {
            continue;
        }
        let expires = exp_str.trim().parse::<f64>().ok().filter(|e| *e > 0.0);

        cookies.push(CookieEntry {
            name: name.to_string(),
            value,
            domain: clean_dom.to_string(),
            path: if path.is_empty() {
                "/".to_string()
            } else {
                path.to_string()
            },
            http_only,
            secure: secure_str.eq_ignore_ascii_case("TRUE"),
            expires,
            same_site: None,
        });
    }
    cookies
}

pub fn parse_cookies(content: &str, default_domain: Option<&str>) -> CookieResult<Vec<CookieEntry>> {
    let text = content.trim();
    if text.is_empty() {
        return Err(CookieError::Invalid("Nội dung cookies trống.".to_string()));
    }
    let clean_default = match default_domain {
        Some(d) if !d.trim().is_empty() => Some(normalize_domain(d)?),
        _ => None,
    };

    if text.starts_with('[') || text.starts_with('{') {
        let parsed: Value = serde_json::from_str(text)
            .map_err(|e| CookieError::Invalid(format!("JSON cookies không hợp lệ: {e}")))?;

        let mut cookies = Vec::new();
        match parsed {
            Value::Array(arr) => {
                for item in arr {
                    if let Some(obj) = item.as_object()
                        && let Some(c) = normalize_cookie_value_obj(obj, clean_default.as_deref())
                    {
                        cookies.push(c);
                    }
                }
            }
            Value::Object(map) => {
                if let Some(Value::Array(arr)) = map.get("cookies") {
                    for item in arr {
                        if let Some(obj) = item.as_object()
                            && let Some(c) =
                                normalize_cookie_value_obj(obj, clean_default.as_deref())
                        {
                            cookies.push(c);
                        }
                    }
                } else {
                    for (k, v) in &map {
                        if let Some(val_str) = value_as_string(v)
                            && let Some(dom) = clean_default.as_deref()
                        {
                            cookies.push(CookieEntry {
                                name: k.clone(),
                                value: val_str,
                                domain: dom.to_string(),
                                path: "/".to_string(),
                                http_only: false,
                                secure: false,
                                expires: None,
                                same_site: None,
                            });
                        }
                    }
                }
            }
            _ => {}
        }

        if cookies.is_empty() {
            return Err(CookieError::Invalid(
                "Không tìm thấy cookie hợp lệ trong JSON.".to_string(),
            ));
        }
        return Ok(cookies);
    }

    let cookies = parse_netscape_cookies(text, clean_default.as_deref());
    if cookies.is_empty() {
        return Err(CookieError::Invalid(
            "Không nhận diện được định dạng cookies (cần JSON hoặc Netscape cookies.txt)."
                .to_string(),
        ));
    }
    Ok(cookies)
}

fn summarize_expiry(cookies: &[CookieEntry]) -> Option<String> {
    let max_exp = cookies
        .iter()
        .filter_map(|c| c.expires)
        .filter(|e| *e > 0.0)
        .reduce(f64::max)?;
    let secs = max_exp.trunc() as i64;
    let nanos = ((max_exp.fract()) * 1_000_000_000.0).clamp(0.0, 999_999_999.0) as u32;
    DateTime::<Utc>::from_timestamp(secs, nanos)
        .map(|dt| dt.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
}

fn atomic_replace(part: &Path, dest: &Path) -> std::io::Result<()> {
    if dest.exists() {
        let _ = std::fs::remove_file(dest);
    }
    std::fs::rename(part, dest)
}

#[derive(Clone)]
pub struct CookieStore {
    dir: PathBuf,
}

impl CookieStore {
    pub fn new(cookies_dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: cookies_dir.into(),
        }
    }

    fn ensure_dir(&self) -> CookieResult<()> {
        std::fs::create_dir_all(&self.dir)?;
        Ok(())
    }

    pub fn save_cookies_text(&self, domain: &str, content: &str) -> CookieResult<CookieSummary> {
        let clean = normalize_domain(domain)?;
        let cookies = parse_cookies(content, Some(&clean))?;
        self.save_cookies_entries(&clean, &cookies)
    }

    pub fn save_cookies_entries(
        &self,
        domain: &str,
        entries: &[CookieEntry],
    ) -> CookieResult<CookieSummary> {
        let clean = normalize_domain(domain)?;
        if entries.is_empty() {
            return Err(CookieError::Invalid(
                "Danh sách cookies không có mục hợp lệ.".to_string(),
            ));
        }
        self.ensure_dir()?;
        let dest = cookie_file(&self.dir, &clean)?;
        let part = dest.with_extension("json.part");
        let payload = serde_json::to_string_pretty(entries)
            .map_err(|e| CookieError::Invalid(e.to_string()))?;
        std::fs::write(&part, payload.as_bytes())?;
        atomic_replace(&part, &dest)?;

        Ok(CookieSummary {
            domain: clean,
            count: entries.len(),
            expires: summarize_expiry(entries),
        })
    }

    pub fn list_cookies(&self) -> CookieResult<Vec<CookieSummary>> {
        if !self.dir.exists() {
            return Ok(Vec::new());
        }
        let mut files: Vec<PathBuf> = std::fs::read_dir(&self.dir)?
            .filter_map(|e| e.ok().map(|x| x.path()))
            .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("json"))
            .collect();
        files.sort();

        let mut results = Vec::new();
        for path in files {
            let domain = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_string();
            let cookies: Vec<CookieEntry> = std::fs::read_to_string(&path)
                .ok()
                .and_then(|raw| serde_json::from_str(&raw).ok())
                .unwrap_or_default();
            results.push(CookieSummary {
                domain,
                count: cookies.len(),
                expires: summarize_expiry(&cookies),
            });
        }
        Ok(results)
    }

    fn find_domain_file(&self, domain: &str, suffix: &str) -> Option<PathBuf> {
        let clean = normalize_domain(domain).ok()?;
        let exact = self.dir.join(format!("{clean}{suffix}"));
        if exact.is_file() {
            return Some(exact);
        }
        let parts: Vec<&str> = clean.split('.').collect();
        for i in 1..parts.len().saturating_sub(1) {
            let parent = parts[i..].join(".");
            let candidate = self.dir.join(format!("{parent}{suffix}"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        None
    }

    pub fn load_cookies(&self, domain: &str) -> Vec<CookieEntry> {
        let Some(path) = self.find_domain_file(domain, ".json") else {
            return Vec::new();
        };
        std::fs::read_to_string(path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default()
    }

    pub fn get_cookie_map(&self, domain: &str) -> HashMap<String, String> {
        self.load_cookies(domain)
            .into_iter()
            .map(|c| (c.name, c.value))
            .collect()
    }

    pub fn get_cookie_header(&self, domain: &str) -> Option<String> {
        let entries = self.load_cookies(domain);
        if entries.is_empty() {
            return None;
        }
        let joined = entries
            .into_iter()
            .map(|c| format!("{}={}", c.name, c.value))
            .collect::<Vec<_>>()
            .join("; ");
        Some(joined)
    }

    pub fn delete_cookies(&self, domain: &str) -> CookieResult<bool> {
        let path = cookie_file(&self.dir, domain)?;
        if let Ok(ua) = ua_file(&self.dir, domain)
            && ua.exists()
        {
            let _ = std::fs::remove_file(ua);
        }
        if path.exists() {
            std::fs::remove_file(path)?;
            return Ok(true);
        }
        Ok(false)
    }

    pub fn save_domain_user_agent(&self, domain: &str, ua: &str) -> CookieResult<()> {
        let clean_ua = ua.trim();
        if clean_ua.is_empty() {
            return Ok(());
        }
        self.ensure_dir()?;
        let dest = ua_file(&self.dir, domain)?;
        let part = dest.with_extension("ua.txt.part");
        std::fs::write(&part, clean_ua.as_bytes())?;
        atomic_replace(&part, &dest)?;
        Ok(())
    }

    pub fn load_domain_user_agent(&self, domain: &str) -> Option<String> {
        let path = self.find_domain_file(domain, ".ua.txt")?;
        let val = std::fs::read_to_string(path).ok()?.trim().to_string();
        if val.is_empty() { None } else { Some(val) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_json_and_netscape_and_hides_secrets() {
        let tmp = std::env::temp_dir().join("mangadl_cookies_test");
        let _ = std::fs::remove_dir_all(&tmp);
        let store = CookieStore::new(&tmp);

        let json_payload = r#"[{"name":"session","value":"TOP_SECRET_TOKEN","expires":1893456000}]"#;
        let saved = store
            .save_cookies_text("https://www.Example.Test/manga/1", json_payload)
            .unwrap();
        assert_eq!(saved.domain, "www.example.test");
        assert_eq!(saved.count, 1);

        let listed = store.list_cookies().unwrap();
        let serialized = serde_json::to_string(&listed).unwrap();
        assert!(!serialized.contains("TOP_SECRET_TOKEN"));

        // Netscape + HttpOnly + parent domain matching
        let netscape = ".parent.test\tTRUE\t/\tTRUE\t1893456000\tsid\tparent_val\n#HttpOnly_sub.parent.test\tFALSE\t/\tFALSE\t1893456000\tauth\thidden_val";
        store.save_cookies_text("parent.test", netscape).unwrap();
        assert_eq!(
            store.get_cookie_map("cdn.parent.test").get("sid").map(String::as_str),
            Some("parent_val")
        );

        store.save_domain_user_agent("parent.test", "Mozilla/5.0 Chrome/158.0.0.0").unwrap();
        assert_eq!(
            store.load_domain_user_agent("cdn.parent.test").as_deref(),
            Some("Mozilla/5.0 Chrome/158.0.0.0")
        );
        assert!(store.delete_cookies("parent.test").unwrap());
        assert!(store.load_domain_user_agent("parent.test").is_none());

        for bad in ["../etc/passwd", "..\\windows", "", "foo/../../bar"] {
            assert!(normalize_domain(bad).is_err());
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
