use crate::errors::{AppError, ErrorCode};
use std::net::IpAddr;
use std::path::{Component, Path, PathBuf};
use url::Url;

pub fn is_private_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_multicast()
                || v4.is_broadcast()
                || (v4.octets()[0] == 100 && (v4.octets()[1] & 0b1100_0000) == 64)
        }
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_private_ip(IpAddr::V4(mapped));
            }
            let seg0 = v6.segments()[0];
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (seg0 & 0xfe00) == 0xfc00
                || (seg0 & 0xffc0) == 0xfe80
        }
    }
}

pub fn validate_target_url(raw_url: &str, allow_private_hosts: bool) -> Result<String, AppError> {
    let cleaned = raw_url.trim();
    let parsed = Url::parse(cleaned).map_err(|_| {
        AppError::new(ErrorCode::InvalidUrl).with_detail(format!("URL không hợp lệ: '{raw_url}'"))
    })?;

    let scheme = parsed.scheme();
    if scheme != "http" && scheme != "https" {
        return Err(AppError::new(ErrorCode::InvalidUrl)
            .with_detail(format!("URL không hợp lệ: '{raw_url}'")));
    }
    let Some(host) = parsed.host_str() else {
        return Err(AppError::new(ErrorCode::InvalidUrl)
            .with_detail(format!("URL không hợp lệ: '{raw_url}'")));
    };

    let host_lower = host.trim_matches(|c| c == '[' || c == ']').to_ascii_lowercase();
    if host_lower.is_empty() {
        return Err(AppError::new(ErrorCode::InvalidUrl)
            .with_detail(format!("URL không hợp lệ: '{raw_url}'")));
    }

    if !allow_private_hosts {
        if host_lower == "localhost"
            || host_lower.ends_with(".localhost")
            || host_lower.ends_with(".local")
            || host_lower == "0.0.0.0"
        {
            return Err(AppError::new(ErrorCode::PrivateHostBlocked)
                .with_detail(format!("Host bị chặn: {host_lower}")));
        }

        if let Ok(ip) = host_lower.parse::<IpAddr>()
            && is_private_ip(ip)
        {
            return Err(AppError::new(ErrorCode::PrivateHostBlocked)
                .with_detail(format!("IP bị chặn: {host_lower}")));
        }
    }

    Ok(cleaned.to_string())
}

/// Lexically normalize a path (resolving `.` and `..` without requiring the target to exist)
/// so path-traversal probes consistently return AccessDenied (403) before existence checks.
pub fn resolve_safe_under(base_dir: &Path, untrusted_path: &str) -> Result<PathBuf, AppError> {
    if untrusted_path.contains('\0') {
        return Err(AppError::new(ErrorCode::Http403)
            .with_message("Access denied")
            .with_http_status(403));
    }

    let base_abs = std::fs::canonicalize(base_dir).unwrap_or_else(|_| lexical_normalize(base_dir));
    let norm_rel = untrusted_path.replace('\\', "/");
    let rel_path = Path::new(&norm_rel);
    if rel_path.is_absolute() {
        return Err(AppError::new(ErrorCode::Http403)
            .with_message("Access denied")
            .with_http_status(403));
    }
    let candidate = base_abs.join(rel_path);
    let normalized = lexical_normalize(&candidate);

    if !normalized.starts_with(&base_abs) {
        return Err(AppError::new(ErrorCode::Http403)
            .with_message("Access denied")
            .with_http_status(403));
    }

    // If the resolved target exists on disk, canonicalize to block symlink escapes
    if normalized.exists()
        && let Ok(canon) = std::fs::canonicalize(&normalized)
        && !canon.starts_with(&base_abs)
    {
        return Err(AppError::new(ErrorCode::Http403)
            .with_message("Access denied")
            .with_http_status(403));
    }

    Ok(normalized)
}

pub fn lexical_normalize(path: &Path) -> PathBuf {
    let mut stack: Vec<Component<'_>> = Vec::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(_) => {
                stack.clear();
                stack.push(comp);
            }
            Component::RootDir => {
                if !matches!(stack.last(), Some(Component::Prefix(_))) {
                    stack.clear();
                }
                stack.push(comp);
            }
            Component::CurDir => {}
            Component::ParentDir => match stack.last() {
                Some(Component::Normal(_)) => {
                    stack.pop();
                }
                Some(Component::RootDir) | Some(Component::Prefix(_)) => {}
                _ => stack.push(comp),
            },
            Component::Normal(_) => stack.push(comp),
        }
    }
    stack.iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_ssrf_and_schemes() {
        assert!(validate_target_url("https://example.test/manga/1", false).is_ok());
        assert_eq!(
            validate_target_url("file:///etc/passwd", false)
                .unwrap_err()
                .code,
            ErrorCode::InvalidUrl
        );
        for bad in [
            "http://localhost:8000/secret",
            "http://127.0.0.1/admin",
            "http://10.0.0.5/internal",
            "http://192.168.1.10/router",
            "http://169.254.169.254/latest/meta-data/",
            "http://[::1]:8080/test",
        ] {
            let err = validate_target_url(bad, false).unwrap_err();
            assert_eq!(err.code, ErrorCode::PrivateHostBlocked);
            assert_eq!(err.http_status, 400);
        }
        assert!(validate_target_url("http://127.0.0.1/admin", true).is_ok());
    }

    #[test]
    fn blocks_path_traversal() {
        let base = std::env::temp_dir().join("mangadl_sec_test");
        std::fs::create_dir_all(&base).unwrap();
        assert!(resolve_safe_under(&base, "../../etc/passwd").is_err());
        assert!(resolve_safe_under(&base, "ok/001.png").is_ok());
        let _ = std::fs::remove_dir_all(&base);
    }
}
