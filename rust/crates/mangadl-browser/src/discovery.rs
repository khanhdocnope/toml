use mangadl_core::DEFAULT_USER_AGENT;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserBinary {
    pub path: PathBuf,
    pub kind: &'static str,
}

fn push_playwright_bins(out: &mut Vec<BrowserBinary>, root: &Path) {
    if !root.is_dir() {
        return;
    }
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    let mut dirs: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|x| x.path())).collect();
    dirs.sort();
    dirs.reverse(); // Prefer newest revision
    for entry in dirs {
        if !entry.is_dir() {
            continue;
        }
        let name = entry
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if !name.starts_with("chromium") {
            continue;
        }
        for rel in [
            "chrome-win64/chrome.exe",
            "chrome-win/chrome.exe",
            "chrome-win32/chrome.exe",
            "chrome-linux/chrome",
            "chrome-mac/Chromium.app/Contents/MacOS/Chromium",
        ] {
            let cand = entry.join(rel);
            if cand.is_file() {
                out.push(BrowserBinary {
                    path: cand,
                    kind: "playwright-chromium",
                });
            }
        }
    }
}

/// Probe installed Chrome -> Edge -> Chromium binaries on Windows/macOS/Linux.
pub fn find_all_chromium_binaries() -> Vec<BrowserBinary> {
    let mut found = Vec::new();

    if let Ok(explicit) = std::env::var("MANGADL_BROWSER_PATH") {
        let p = PathBuf::from(explicit.trim());
        if p.is_file() {
            found.push(BrowserBinary {
                path: p,
                kind: "custom",
            });
        }
    }

    #[cfg(target_os = "windows")]
    {
        let mut chrome_candidates = vec![
            PathBuf::from(r"C:\Program Files\Google\Chrome\Application\chrome.exe"),
            PathBuf::from(r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe"),
        ];
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let l = PathBuf::from(&local);
            chrome_candidates.push(l.join(r"Google\Chrome\Application\chrome.exe"));
            chrome_candidates.push(l.join(r"Chromium\Application\chrome.exe"));
        }
        for p in chrome_candidates {
            if p.is_file() {
                found.push(BrowserBinary {
                    path: p,
                    kind: "chrome",
                });
            }
        }

        let mut edge_candidates = vec![
            PathBuf::from(r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"),
            PathBuf::from(r"C:\Program Files\Microsoft\Edge\Application\msedge.exe"),
        ];
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            edge_candidates
                .push(PathBuf::from(local).join(r"Microsoft\Edge\Application\msedge.exe"));
        }
        for p in edge_candidates {
            if p.is_file() {
                found.push(BrowserBinary {
                    path: p,
                    kind: "msedge",
                });
            }
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        for p in [
            "/usr/bin/google-chrome",
            "/usr/bin/chromium",
            "/usr/bin/chromium-browser",
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
        ] {
            let pb = PathBuf::from(p);
            if pb.is_file() {
                found.push(BrowserBinary {
                    path: pb,
                    kind: "chrome",
                });
            }
        }
    }

    if let Some(pw_env) = std::env::var_os("PLAYWRIGHT_BROWSERS_PATH")
        && pw_env != "0"
    {
        push_playwright_bins(&mut found, &PathBuf::from(pw_env));
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        push_playwright_bins(&mut found, &PathBuf::from(local).join("ms-playwright"));
    } else if let Some(home) = std::env::var_os("HOME") {
        let h = PathBuf::from(home);
        push_playwright_bins(&mut found, &h.join(".cache").join("ms-playwright"));
        push_playwright_bins(&mut found, &h.join("Library/Caches/ms-playwright"));
    }

    found
}

pub fn find_chromium_binary() -> Option<BrowserBinary> {
    find_all_chromium_binaries().into_iter().next()
}

pub fn is_chromium_installed() -> bool {
    find_chromium_binary().is_some()
}

pub fn derive_chrome_ua(product_version: Option<&str>) -> String {
    if let Some(ver) = product_version {
        let trimmed = ver.trim();
        let ver_part = trimmed.split('/').next_back().unwrap_or(trimmed);
        if let Some(major_str) = ver_part.split('.').next()
            && let Ok(major) = major_str.parse::<u32>()
            && major >= 100
        {
            return format!(
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{major}.0.0.0 Safari/537.36"
            );
        }
    }
    DEFAULT_USER_AGENT.to_string()
}
