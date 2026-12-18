use chrono::{DateTime, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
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
    /// Số mục localStorage đã lưu cho domain này. Không xuất ra JSON khi bằng 0
    /// để giữ nguyên hợp đồng API cũ (chỉ có `domain`, `count`, `expires`).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub local_storage_count: usize,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// localStorage của một domain: key -> value (luôn là chuỗi, đúng như Web Storage API).
pub type LocalStorageMap = BTreeMap<String, String>;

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

fn ls_file(cookies_dir: &Path, domain: &str) -> CookieResult<PathBuf> {
    let clean = normalize_domain(domain)?;
    // Luôn lưu theo domain đã bỏ "www." để khớp cách app tra cứu (canonical_domain).
    let clean = clean.strip_prefix("www.").unwrap_or(&clean);
    Ok(cookies_dir.join(format!("{clean}.localstorage")))
}

fn storage_value_to_string(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Null => None,
        // Web Storage chỉ chứa chuỗi: số/bool/object được chuyển về chuỗi JSON.
        other => Some(other.to_string()),
    }
}

fn local_storage_from_value(v: &Value) -> LocalStorageMap {
    let mut out = LocalStorageMap::new();
    match v {
        Value::Object(map) => {
            for (k, val) in map {
                if k.is_empty() {
                    continue;
                }
                if let Some(s) = storage_value_to_string(val) {
                    out.insert(k.clone(), s);
                }
            }
        }
        // Dạng [{ "name"|"key": ..., "value": ... }] (Playwright, nhiều extension).
        Value::Array(items) => {
            for item in items {
                let Some(obj) = item.as_object() else { continue };
                let key = obj
                    .get("name")
                    .or_else(|| obj.get("key"))
                    .and_then(|k| k.as_str())
                    .unwrap_or("");
                if key.is_empty() {
                    continue;
                }
                if let Some(s) = obj.get("value").and_then(storage_value_to_string) {
                    out.insert(key.to_string(), s);
                }
            }
        }
        _ => {}
    }
    out
}

/// Đọc localStorage từ nội dung người dùng dán vào.
///
/// Chấp nhận:
/// - `{"token": "...", "user": "..."}` (kết quả của `JSON.stringify({...localStorage})`)
/// - `[{"name": "token", "value": "..."}]`
/// - `{"localStorage": {...}}` hoặc `{"localStorage": [...]}`
/// - Playwright `storage_state` (`{"cookies": [...], "origins": [{"origin": ..., "localStorage": [...]}]}`):
///   chỉ lấy các origin khớp `domain` (nếu có `domain`).
pub fn parse_local_storage(content: &str, domain: Option<&str>) -> CookieResult<LocalStorageMap> {
    let text = content.trim();
    if text.is_empty() {
        return Ok(LocalStorageMap::new());
    }
    let parsed: Value = serde_json::from_str(text)
        .map_err(|e| CookieError::Invalid(format!("JSON localStorage không hợp lệ: {e}")))?;
    let clean_domain = match domain {
        Some(d) if !d.trim().is_empty() => Some(normalize_domain(d)?),
        _ => None,
    };

    let out = match &parsed {
        Value::Object(map) if map.contains_key("origins") || map.contains_key("localStorage") => {
            let mut acc = LocalStorageMap::new();
            if let Some(ls) = map.get("localStorage") {
                acc.extend(local_storage_from_value(ls));
            }
            if let Some(Value::Array(origins)) = map.get("origins") {
                for origin in origins {
                    let Some(obj) = origin.as_object() else { continue };
                    let origin_host = obj
                        .get("origin")
                        .and_then(|o| o.as_str())
                        .and_then(|o| normalize_domain(o).ok());
                    let matches = match (&clean_domain, &origin_host) {
                        (Some(want), Some(got)) => host_matches(got, want),
                        _ => true,
                    };
                    if matches && let Some(ls) = obj.get("localStorage") {
                        acc.extend(local_storage_from_value(ls));
                    }
                }
            }
            acc
        }
        other => local_storage_from_value(other),
    };
    Ok(out)
}

/// Hai host "cùng site": bằng nhau, hoặc một bên là subdomain của bên kia (bỏ `www.`).
fn host_matches(a: &str, b: &str) -> bool {
    let a = a.trim_start_matches('.').strip_prefix("www.").unwrap_or(a.trim_start_matches('.'));
    let b = b.trim_start_matches('.').strip_prefix("www.").unwrap_or(b.trim_start_matches('.'));
    a == b || a.ends_with(&format!(".{b}")) || b.ends_with(&format!(".{a}"))
}

/// Script chèn vào mỗi trang (trước khi JS của trang chạy) để khôi phục localStorage.
///
/// - Chỉ chạy ở frame cùng site với `domain` (không rò token sang site khác).
/// - Chỉ ghi lại khi dữ liệu lưu đã đổi so với lần nạp trước (dấu vết trong `__mangadl_ls_seed`),
///   để không ghi đè token mới mà trang tự làm mới trong WebView có profile bền.
pub fn local_storage_init_script(domain: &str, items: &LocalStorageMap) -> Option<String> {
    if items.is_empty() {
        return None;
    }
    let clean = normalize_domain(domain).ok()?;
    let clean = clean.strip_prefix("www.").unwrap_or(&clean).to_string();
    let data = serde_json::to_string(items).ok()?;
    let host = serde_json::to_string(&clean).ok()?;
    // Chuỗi JSON hợp lệ cũng là literal JS hợp lệ; U+2028/2029 được thay để an toàn trên engine cũ.
    let data = data.replace('\u{2028}', "\\u2028").replace('\u{2029}', "\\u2029");
    Some(format!(
        r#"(function () {{
  try {{
    var want = {host};
    var h = (location.hostname || '').toLowerCase().replace(/^www\./, '');
    if (!h || !(h === want || h.endsWith('.' + want) || want.endsWith('.' + h))) return;
    var data = {data};
    var sig = String(JSON.stringify(data).length) + ':' + Object.keys(data).sort().join(',');
    var seedKey = '__mangadl_ls_seed';
    if (window.localStorage.getItem(seedKey) === sig) return;
    Object.keys(data).forEach(function (k) {{ window.localStorage.setItem(k, data[k]); }});
    window.localStorage.setItem(seedKey, sig);
  }} catch (e) {{}}
}})();"#
    ))
}

/// JS (một biểu thức) trả về chuỗi JSON `{host, items}` của localStorage trang hiện tại.
pub const DUMP_LOCAL_STORAGE_JS: &str = r#"(function () {
  try {
    var o = {};
    for (var i = 0; i < localStorage.length; i++) {
      var k = localStorage.key(i);
      if (k && k !== '__mangadl_ls_seed') o[k] = localStorage.getItem(k);
    }
    return JSON.stringify({ host: location.hostname || '', items: o });
  } catch (e) { return JSON.stringify({ host: '', items: {} }); }
})()"#;

/// Giải mã kết quả của [`DUMP_LOCAL_STORAGE_JS`]; chỉ trả về nếu host khớp `domain`.
pub fn parse_local_storage_dump(raw: &str, domain: &str) -> LocalStorageMap {
    let mut v: Value = serde_json::from_str(raw).unwrap_or(Value::Null);
    // WebView2 trả chuỗi bị bọc thêm một lớp JSON.
    if let Value::String(inner) = &v {
        v = serde_json::from_str(inner).unwrap_or(Value::Null);
    }
    let Some(host) = v.get("host").and_then(|h| h.as_str()) else {
        return LocalStorageMap::new();
    };
    let Ok(want) = normalize_domain(domain) else {
        return LocalStorageMap::new();
    };
    if !host_matches(&host.to_ascii_lowercase(), &want) {
        return LocalStorageMap::new();
    }
    v.get("items").map(local_storage_from_value).unwrap_or_default()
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

        let local_storage_count = self.load_local_storage(&clean).len();
        Ok(CookieSummary {
            domain: clean,
            count: entries.len(),
            expires: summarize_expiry(entries),
            local_storage_count,
        })
    }

    /// Tóm tắt (số cookie, hạn, số mục localStorage) của một domain.
    pub fn summary(&self, domain: &str) -> CookieResult<CookieSummary> {
        let clean = normalize_domain(domain)?;
        let cookies = self
            .find_domain_file(&clean, ".json")
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|raw| serde_json::from_str::<Vec<CookieEntry>>(&raw).ok())
            .unwrap_or_default();
        Ok(CookieSummary {
            domain: clean.clone(),
            count: cookies.len(),
            expires: summarize_expiry(&cookies),
            local_storage_count: self.load_local_storage(&clean).len(),
        })
    }

    /// Lưu cookies và/hoặc localStorage do người dùng dán vào.
    ///
    /// - `cookie_content`: JSON / Netscape cookies.txt (có thể rỗng nếu chỉ lưu localStorage).
    /// - `local_storage_content`: JSON localStorage (xem [`parse_local_storage`]); nếu `None`,
    ///   tự nhận localStorage nằm trong `cookie_content` (`{"localStorage":...}` hoặc Playwright `origins`).
    ///
    /// Cần ít nhất một trong hai có dữ liệu hợp lệ.
    pub fn save_bundle(
        &self,
        domain: &str,
        cookie_content: &str,
        local_storage_content: Option<&str>,
    ) -> CookieResult<CookieSummary> {
        let clean = normalize_domain(domain)?;

        let ls_items = match local_storage_content.map(str::trim).filter(|t| !t.is_empty()) {
            Some(text) => parse_local_storage(text, Some(&clean))?,
            None => match serde_json::from_str::<Value>(cookie_content.trim()) {
                Ok(Value::Object(map)) if map.contains_key("localStorage") || map.contains_key("origins") => {
                    parse_local_storage(cookie_content, Some(&clean))?
                }
                _ => LocalStorageMap::new(),
            },
        };

        let mut cookie_err: Option<CookieError> = None;
        let mut cookies_saved = false;
        if !cookie_content.trim().is_empty() {
            match self.save_cookies_text(&clean, cookie_content) {
                Ok(_) => cookies_saved = true,
                Err(e) => cookie_err = Some(e),
            }
        }

        if !ls_items.is_empty() {
            self.save_local_storage(&clean, &ls_items)?;
        } else if !cookies_saved {
            return Err(cookie_err.unwrap_or_else(|| {
                CookieError::Invalid("Cần dán cookies hoặc localStorage.".to_string())
            }));
        }
        self.summary(&clean)
    }

    /// Lưu (thay thế toàn bộ) localStorage của một domain. Map rỗng = xoá.
    pub fn save_local_storage(&self, domain: &str, items: &LocalStorageMap) -> CookieResult<usize> {
        let clean = normalize_domain(domain)?;
        let dest = ls_file(&self.dir, &clean)?;
        if items.is_empty() {
            if dest.exists() {
                std::fs::remove_file(dest)?;
            }
            return Ok(0);
        }
        self.ensure_dir()?;
        let part = dest.with_extension("localstorage.part");
        let payload = serde_json::to_string_pretty(items)
            .map_err(|e| CookieError::Invalid(e.to_string()))?;
        std::fs::write(&part, payload.as_bytes())?;
        atomic_replace(&part, &dest)?;
        Ok(items.len())
    }

    /// Gộp `items` vào localStorage đã lưu (key mới ghi đè key cũ).
    pub fn merge_local_storage(&self, domain: &str, items: &LocalStorageMap) -> CookieResult<usize> {
        if items.is_empty() {
            return Ok(self.load_local_storage(domain).len());
        }
        let mut current = self.load_local_storage(domain);
        current.extend(items.iter().map(|(k, v)| (k.clone(), v.clone())));
        self.save_local_storage(domain, &current)
    }

    pub fn load_local_storage(&self, domain: &str) -> LocalStorageMap {
        let Some(path) = self.find_domain_file(domain, ".localstorage") else {
            return LocalStorageMap::new();
        };
        std::fs::read_to_string(path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default()
    }

    /// Script khôi phục localStorage cho `domain` (None nếu chưa lưu gì).
    pub fn local_storage_script(&self, domain: &str) -> Option<String> {
        local_storage_init_script(domain, &self.load_local_storage(domain))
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

        let mut results: BTreeMap<String, CookieSummary> = BTreeMap::new();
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
            results.insert(
                domain.clone(),
                CookieSummary {
                    domain,
                    count: cookies.len(),
                    expires: summarize_expiry(&cookies),
                    local_storage_count: 0,
                },
            );
        }

        // Gắn số mục localStorage; domain chỉ có localStorage vẫn hiện trong danh sách.
        for entry in std::fs::read_dir(&self.dir)?.filter_map(|e| e.ok()) {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("localstorage") {
                continue;
            }
            let domain = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_string();
            if domain.is_empty() {
                continue;
            }
            let n = std::fs::read_to_string(&path)
                .ok()
                .and_then(|raw| serde_json::from_str::<LocalStorageMap>(&raw).ok())
                .map(|m| m.len())
                .unwrap_or(0);
            results
                .entry(domain.clone())
                .or_insert_with(|| CookieSummary {
                    domain,
                    count: 0,
                    expires: None,
                    local_storage_count: 0,
                })
                .local_storage_count = n;
        }
        Ok(results.into_values().collect())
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
        let mut removed = false;
        if let Ok(ls) = ls_file(&self.dir, domain)
            && ls.exists()
        {
            std::fs::remove_file(ls)?;
            removed = true;
        }
        if path.exists() {
            std::fs::remove_file(path)?;
            removed = true;
        }
        Ok(removed)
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

    #[test]
    fn local_storage_roundtrip_parse_and_script() {
        let tmp = std::env::temp_dir().join("mangadl_ls_test");
        let _ = std::fs::remove_dir_all(&tmp);
        let store = CookieStore::new(&tmp);

        // Dạng {...localStorage}: giá trị không phải chuỗi được chuyển thành chuỗi JSON.
        let m = parse_local_storage(r#"{"token":"abc","n":5,"o":{"a":1}}"#, None).unwrap();
        assert_eq!(m.get("token").map(String::as_str), Some("abc"));
        assert_eq!(m.get("n").map(String::as_str), Some("5"));
        assert_eq!(m.get("o").map(String::as_str), Some("{\"a\":1}"));

        // Dạng mảng name/value + Playwright storage_state chỉ lấy đúng origin.
        let arr = parse_local_storage(r#"[{"name":"k","value":"v"},{"key":"k2","value":"v2"}]"#, None).unwrap();
        assert_eq!(arr.len(), 2);
        let state = r#"{"cookies":[],"origins":[
            {"origin":"https://www.site.test","localStorage":[{"name":"jwt","value":"J"}]},
            {"origin":"https://other.test","localStorage":[{"name":"x","value":"y"}]}]}"#;
        let st = parse_local_storage(state, Some("site.test")).unwrap();
        assert_eq!(st.len(), 1);
        assert_eq!(st.get("jwt").map(String::as_str), Some("J"));
        assert!(parse_local_storage("không phải json", None).is_err());
        assert!(parse_local_storage("   ", None).unwrap().is_empty());

        // Lưu / nạp theo domain cha, hiện trong list, và xoá cùng cookies.
        assert_eq!(store.save_local_storage("https://www.site.test/x", &st).unwrap(), 1);
        assert_eq!(store.load_local_storage("cdn.site.test").len(), 1);
        let listed = store.list_cookies().unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].domain, "site.test");
        assert_eq!(listed[0].count, 0);
        assert_eq!(listed[0].local_storage_count, 1);
        assert!(!serde_json::to_string(&listed).unwrap().contains("\"J\""));

        // Script: có domain guard, có dữ liệu, escape an toàn.
        let mut tricky = LocalStorageMap::new();
        tricky.insert("a".into(), "</script>\"'\u{2028}".into());
        let js = local_storage_init_script("www.site.test", &tricky).unwrap();
        assert!(js.contains("\"site.test\""));
        assert!(js.contains("localStorage.setItem"));
        assert!(!js.contains('\u{2028}'));
        assert!(local_storage_init_script("site.test", &LocalStorageMap::new()).is_none());

        // Dump từ trang: chỉ nhận khi host khớp, chấp nhận chuỗi bị bọc 2 lớp.
        let raw = r#"{"host":"www.site.test","items":{"t":"1"}}"#;
        assert_eq!(parse_local_storage_dump(raw, "site.test").len(), 1);
        let wrapped = serde_json::to_string(raw).unwrap();
        assert_eq!(parse_local_storage_dump(&wrapped, "site.test").len(), 1);
        assert!(parse_local_storage_dump(raw, "other.test").is_empty());

        // merge giữ key cũ, ghi đè key trùng.
        let mut add = LocalStorageMap::new();
        add.insert("jwt".into(), "NEW".into());
        add.insert("extra".into(), "1".into());
        assert_eq!(store.merge_local_storage("site.test", &add).unwrap(), 2);
        assert_eq!(store.load_local_storage("site.test").get("jwt").map(String::as_str), Some("NEW"));

        assert!(store.delete_cookies("www.site.test").unwrap());
        assert!(store.load_local_storage("www.site.test").is_empty());

        // save_bundle: chỉ localStorage / cookies + localStorage / cả hai rỗng.
        let only_ls = store.save_bundle("b.test", "", Some(r#"{"jwt":"X"}"#)).unwrap();
        assert_eq!((only_ls.count, only_ls.local_storage_count), (0, 1));
        let both = store
            .save_bundle(
                "b.test",
                r#"{"cookies":[{"name":"sid","value":"1"}],"localStorage":{"jwt":"Y","u":"2"}}"#,
                None,
            )
            .unwrap();
        assert_eq!((both.count, both.local_storage_count), (1, 2));
        assert_eq!(store.load_local_storage("b.test").get("jwt").map(String::as_str), Some("Y"));
        let cookies_only = store
            .save_bundle("c.test", r#"[{"name":"a","value":"b"}]"#, None)
            .unwrap();
        assert_eq!((cookies_only.count, cookies_only.local_storage_count), (1, 0));
        assert!(store.save_bundle("d.test", "  ", None).is_err());
        assert!(store.save_bundle("d.test", "", Some("{")).is_err());
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
