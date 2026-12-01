use mangadl_core::errors::{AppError, ErrorCode};
use mangadl_core::security::validate_target_url;
use reqwest::header::{HeaderMap, HeaderValue, USER_AGENT};
use reqwest::{Client, redirect::Policy};
use std::time::Duration;

/// Build a reqwest client with bounded redirects and per-hop SSRF validation.
pub fn build_http_client(allow_private_hosts: bool) -> Result<Client, AppError> {
    let policy = Policy::custom(move |attempt| {
        if attempt.previous().len() >= 5 {
            return attempt.error("Too many redirects");
        }
        let target = attempt.url().as_str();
        if let Err(err) = validate_target_url(target, allow_private_hosts) {
            return attempt.error(err.detail.unwrap_or(err.message));
        }
        attempt.follow()
    });

    Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(30))
        .redirect(policy)
        .build()
        .map_err(|e| AppError::new(ErrorCode::Network).with_detail(format!("HTTP client init failed: {e}")))
}

pub fn header_map_from_pairs<'a, I>(pairs: I) -> HeaderMap
where
    I: IntoIterator<Item = (&'a str, &'a str)>,
{
    let mut map = HeaderMap::new();
    for (k, v) in pairs {
        if let (Ok(name), Ok(val)) = (
            reqwest::header::HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(v),
        ) {
            map.insert(name, val);
        }
    }
    if !map.contains_key(USER_AGENT)
        && let Ok(val) = HeaderValue::from_str(mangadl_core::DEFAULT_USER_AGENT)
    {
        map.insert(USER_AGENT, val);
    }
    map
}

pub fn map_status_error(status: u16, url: &str) -> AppError {
    match status {
        404 => AppError::new(ErrorCode::Http404)
            .with_message(format!("Không tìm thấy trang (404): {url}"))
            .with_hint("Kiểm tra lại đường dẫn truyện/chapter.")
            .with_http_status(404),
        429 => AppError::new(ErrorCode::Http429)
            .with_message("Trang nguồn giới hạn tốc độ truy cập (429).")
            .with_hint("Chờ một lát hoặc giảm số kết nối đồng thời trong Cài đặt.")
            .with_http_status(429),
        s if s >= 500 => AppError::new(ErrorCode::Http5xx)
            .with_message(format!("Lỗi HTTP {s} khi truy cập {url}"))
            .with_hint("Thử lại sau.")
            .with_http_status(502),
        s => AppError::new(ErrorCode::Network)
            .with_message(format!("Lỗi HTTP {s} khi truy cập {url}"))
            .with_hint("Thử lại sau.")
            .with_http_status(502),
    }
}
