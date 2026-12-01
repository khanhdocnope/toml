use regex::Regex;
use std::sync::LazyLock;
use unicode_normalization::UnicodeNormalization;
use unicode_properties::{GeneralCategory, UnicodeGeneralCategory};

static INVALID_FILENAME_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"[\\/*?:"<>|]"#).expect("valid regex"));
static MULTI_SPACE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\s+").expect("valid regex"));
static NON_SLUG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[^a-z0-9]+").expect("valid regex"));
static CHAPTER_NUM_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\A(\d+)(?:[.\-_](\d+))?\z").expect("valid regex"));

fn is_windows_reserved(slug: &str) -> bool {
    if matches!(slug, "con" | "prn" | "aux" | "nul") {
        return true;
    }
    if let Some(rest) = slug.strip_prefix("com").or_else(|| slug.strip_prefix("lpt")) {
        return rest.len() == 1 && matches!(rest.as_bytes()[0], b'1'..=b'9');
    }
    false
}

pub fn sanitize_filename(name: &str) -> String {
    let step1 = INVALID_FILENAME_RE.replace_all(name, "_");
    let step2 = MULTI_SPACE_RE.replace_all(&step1, " ");
    let trimmed = step2.trim_matches(|c: char| c == '.' || c == ' ');
    if trimmed.is_empty() {
        "untitled".to_string()
    } else {
        trimmed.to_string()
    }
}

pub fn slugify_vi(text: &str, max_len: usize) -> String {
    if text.is_empty() {
        return "untitled".to_string();
    }

    let replaced = text.replace('đ', "d").replace('Đ', "D");
    let ascii: String = replaced
        .nfkd()
        .filter(|ch| ch.general_category() != GeneralCategory::NonspacingMark)
        .filter(|ch| ch.is_ascii())
        .map(|ch| ch.to_ascii_lowercase())
        .collect();

    let collapsed = NON_SLUG_RE.replace_all(&ascii, "-");
    let mut slug = collapsed.trim_matches('-').to_string();

    if max_len > 0 && slug.len() > max_len {
        slug.truncate(max_len);
        slug = slug.trim_end_matches('-').to_string();
    }
    if slug.is_empty() {
        return "untitled".to_string();
    }
    if is_windows_reserved(&slug) {
        slug.push_str("-item");
        if max_len > 0 && slug.len() > max_len {
            slug.truncate(max_len);
            slug = slug.trim_end_matches('-').to_string();
        }
    }
    if slug.is_empty() {
        "untitled".to_string()
    } else {
        slug
    }
}

pub fn make_chapter_slug(
    chapter_number: Option<&str>,
    title: Option<&str>,
    max_len: usize,
) -> String {
    let num_str = chapter_number.map(str::trim).unwrap_or("");
    let prefix = if !num_str.is_empty() {
        if let Some(caps) = CHAPTER_NUM_RE.captures(num_str) {
            let main_num: u64 = caps[1].parse().unwrap_or(0);
            let mut p = format!("chapter-{main_num:03}");
            if let Some(frac) = caps.get(2) {
                p.push('-');
                p.push_str(frac.as_str());
            }
            p
        } else {
            slugify_vi(num_str, max_len)
        }
    } else {
        String::new()
    };

    let title_slug = if let Some(t) = title.filter(|s| !s.is_empty()) {
        let candidate = slugify_vi(t, max_len);
        if candidate != "untitled" {
            if !prefix.is_empty() {
                let tail = prefix.strip_prefix("chapter-").unwrap_or(&prefix);
                let tail_no_zeros = tail.trim_start_matches('0');
                let tail_norm = if tail_no_zeros.is_empty() {
                    "0"
                } else {
                    tail_no_zeros
                };
                let redundant = [
                    prefix.as_str(),
                    &format!("chapter-{tail_norm}"),
                    &format!("ch-{tail_norm}"),
                    &format!("chuong-{tail_norm}"),
                    &format!("episode-{tail_norm}"),
                    &format!("ep-{tail_norm}"),
                ];
                if redundant.iter().any(|r| *r == candidate) {
                    String::new()
                } else {
                    candidate
                }
            } else {
                candidate
            }
        } else {
            String::new()
        }
    } else {
        String::new()
    };

    let mut combined = match (prefix.is_empty(), title_slug.is_empty()) {
        (false, false) => format!("{prefix}-{title_slug}"),
        (false, true) => prefix,
        (true, false) => title_slug,
        (true, true) => "chapter".to_string(),
    };

    if max_len > 0 && combined.len() > max_len {
        combined.truncate(max_len);
        combined = combined.trim_end_matches('-').to_string();
    }
    if combined.is_empty() {
        "chapter".to_string()
    } else {
        combined
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugifies_vietnamese_and_reserved_names() {
        assert_eq!(slugify_vi("Đấu Phá Thương Khung", 80), "dau-pha-thuong-khung");
        assert_eq!(slugify_vi("CON", 80), "con-item");
        assert_eq!(sanitize_filename("a/b:c*d?.png "), "a_b_c_d_.png");
        assert_eq!(
            make_chapter_slug(Some("3"), Some("Chương 3"), 80),
            "chapter-003"
        );
        assert_eq!(
            make_chapter_slug(Some("12.5"), Some("Khởi đầu"), 80),
            "chapter-012-5-khoi-dau"
        );
    }
}
