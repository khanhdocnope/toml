use mangadl_browser::discovery::find_all_chromium_binaries;
use std::net::{Ipv4Addr, TcpListener};
use std::path::Path;
use std::process::Child;

pub fn is_web_only_mode() -> bool {
    if std::env::args().any(|a| a == "--web" || a == "-w") {
        return true;
    }
    if matches!(
        std::env::var("WEB_ONLY").as_deref(),
        Ok("1" | "true" | "TRUE" | "yes")
    ) {
        return true;
    }
    std::env::var_os("PORT").is_some() || std::env::var_os("RUST_ANYTHING_FALLBACK_LOG").is_some()
}

pub fn pick_desktop_port(host: [u8; 4], preferred: u16) -> u16 {
    let ip = Ipv4Addr::from(host);
    for candidate in [preferred, 0] {
        if let Ok(listener) = TcpListener::bind((ip, candidate))
            && let Ok(addr) = listener.local_addr()
        {
            return addr.port();
        }
    }
    preferred
}

#[allow(dead_code)]
pub fn launch_app_window(base_url: &str, data_dir: &Path) -> Option<Child> {
    let app_profile = data_dir.join("app_profile");
    let _ = std::fs::create_dir_all(&app_profile);

    let bins = find_all_chromium_binaries();
    let preferred = bins
        .iter()
        .find(|b| b.kind == "chrome")
        .or_else(|| bins.iter().find(|b| b.kind == "msedge"))
        .or_else(|| bins.first());

    if let Some(bin) = preferred {
        let mut cmd = std::process::Command::new(&bin.path);
        cmd.arg(format!("--app={base_url}"))
            .arg(format!("--user-data-dir={}", app_profile.display()))
            .arg("--window-size=1280,840")
            .arg("--no-first-run")
            .arg("--no-default-browser-check");
        if let Ok(child) = cmd.spawn() {
            return Some(child);
        }
    }

    // Fallback: open in default system browser (server keeps running until Ctrl+C)
    #[cfg(target_os = "windows")]
    {
        let _ = std::process::Command::new("cmd")
            .args(["/C", "start", "", base_url])
            .spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(base_url).spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(base_url).spawn();
    }
    None
}
