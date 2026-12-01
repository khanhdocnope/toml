#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

mod desktop;
mod units;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use axum::serve::ListenerExt;
use mangadl_browser::CdpPool;
use mangadl_cookies::CookieStore;
use mangadl_core::AppPaths;
use mangadl_core::security::lexical_normalize;
use mangadl_db::Database;
use mangadl_downloader::DownloaderService;

const REPO_ROOT: &str = match option_env!("RUST_ANYTHING_REPO") {
    Some(root) => root,
    None => concat!(env!("CARGO_MANIFEST_DIR"), "/../.."),
};

fn touch_fallback_log() {
    if let Some(path) = std::env::var_os("RUST_ANYTHING_FALLBACK_LOG") {
        let _ = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path);
    }
}

fn resolve_app_paths() -> (AppPaths, Option<PathBuf>) {
    if std::env::var_os("DATA_DIR").is_none()
        && std::env::var_os("RUST_ANYTHING_FALLBACK_LOG").is_some()
    {
        let root_norm = lexical_normalize(&PathBuf::from(REPO_ROOT));
        let rec_root = root_norm.join("rust").join("app-cases").join(".tmp_record_env");
        let _ = std::fs::remove_dir_all(&rec_root);
        let data_dir = rec_root.join("data");
        let paths = AppPaths {
            base_dir: root_norm,
            download_dir: rec_root.join("downloads"),
            cookies_dir: data_dir.join("cookies"),
            thumbs_dir: data_dir.join("thumbs"),
            logs_dir: data_dir.join("logs"),
            db_path: data_dir.join("record.db"),
            data_dir,
        };
        return (paths, Some(rec_root));
    }
    (AppPaths::from_env(), None)
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

#[tokio::main]
async fn main() {
    if std::env::args().any(|a| a == "--version" || a == "-V") {
        println!("mangadl {}", mangadl_core::APP_VERSION);
        return;
    }
    if std::env::args().any(|a| a == "--help" || a == "-h") {
        println!("mangadl {} - Pure Rust Webtoon & Manga Downloader", mangadl_core::APP_VERSION);
        println!("Usage: mangadl.exe [--web] [--version]");
        return;
    }

    touch_fallback_log();
    let (paths, cleanup_root) = resolve_app_paths();
    paths.ensure_dirs().expect("creating app directories");

    let db = Database::open(&paths.db_path, &paths.download_dir)
        .expect("initializing SQLite database");
    let cookies = CookieStore::new(&paths.cookies_dir);
    let browser_pool = CdpPool::new(paths.clone(), cookies.clone(), 2);
    let downloader = DownloaderService::new(
        paths.clone(),
        db.clone(),
        cookies.clone(),
        browser_pool.clone(),
    );
    downloader.start().await;

    let web_only = desktop::is_web_only_mode();
    let state = units::make_state(
        paths.clone(),
        db,
        cookies,
        browser_pool,
        downloader.clone(),
    );
    let app = units::router().with_state(state);

    let (bind_host, port) = if web_only {
        let port = std::env::var("PORT")
            .ok()
            .and_then(|p| p.parse().ok())
            .unwrap_or(8000);
        ([0, 0, 0, 0], port)
    } else {
        ([127, 0, 0, 1], desktop::pick_desktop_port([127, 0, 0, 1], 8000))
    };

    let listener = tokio::net::TcpListener::bind(SocketAddr::from((bind_host, port)))
        .await
        .expect("binding the port");
    let actual_port = listener.local_addr().map(|a| a.port()).unwrap_or(port);
    let listener = listener.tap_io(|tcp| {
        let _ = tcp.set_nodelay(true);
    });

    if web_only {
        axum::serve(listener, app)
            .with_graceful_shutdown(shutdown_signal())
            .await
            .expect("serving");
    } else {
        let base_url = format!("http://127.0.0.1:{actual_port}/");
        let data_dir = paths.data_dir.clone();
        let (close_tx, close_rx) = tokio::sync::oneshot::channel::<()>();

        std::thread::spawn(move || {
            if let Some(mut child) = desktop::launch_app_window(&base_url, &data_dir) {
                let _ = child.wait();
                let _ = close_tx.send(());
            } else {
                // Keep server alive until Ctrl+C if no controllable browser child was spawned
                std::mem::forget(close_tx);
            }
        });

        axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                tokio::select! {
                    _ = shutdown_signal() => {}
                    _ = close_rx => {}
                }
            })
            .await
            .expect("serving");
    }

    tokio::time::timeout(Duration::from_secs(5), downloader.stop())
        .await
        .ok();
    if let Some(root) = cleanup_root {
        let _ = std::fs::remove_dir_all(root);
    }
}
