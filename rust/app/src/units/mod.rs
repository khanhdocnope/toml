pub mod app_update;
pub mod ui_ota;
pub mod wave1;
pub mod wave3;

use axum::{
    Router,
    extract::Request,
    http::{HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
};

use wave1::Wave1State;

async fn cors_layer(req: Request, next: Next) -> Response {
    let origin = req.headers().get(header::ORIGIN).cloned();
    let is_preflight = req.method() == Method::OPTIONS;

    let mut resp = if is_preflight {
        (StatusCode::OK, "").into_response()
    } else {
        next.run(req).await
    };

    let headers = resp.headers_mut();
    if !headers.contains_key(header::VARY) {
        headers.insert(header::VARY, HeaderValue::from_static("Origin"));
    }
    if let Some(orig) = origin {
        headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, orig);
        headers.insert(
            header::ACCESS_CONTROL_ALLOW_CREDENTIALS,
            HeaderValue::from_static("true"),
        );
        if is_preflight {
            headers.insert(
                header::ACCESS_CONTROL_ALLOW_METHODS,
                HeaderValue::from_static("DELETE, GET, HEAD, OPTIONS, PATCH, POST, PUT"),
            );
            headers.insert(
                header::ACCESS_CONTROL_ALLOW_HEADERS,
                HeaderValue::from_static("*"),
            );
        }
    }
    resp
}

pub fn router() -> Router<Wave1State> {
    Router::new()
        .merge(wave1::router())
        .merge(wave3::router())
        .merge(ui_ota::router())
        .merge(app_update::router())
        .layer(middleware::from_fn(cors_layer))
}

pub fn make_state(
    paths: mangadl_core::AppPaths,
    db: mangadl_db::Database,
    cookies: mangadl_cookies::CookieStore,
    browser_pool: mangadl_browser::CdpPool,
    downloader: mangadl_downloader::DownloaderService,
) -> Wave1State {
    Wave1State {
        paths,
        db,
        cookies,
        browser_pool,
        downloader,
        webview_bridge: None,
        browser_backend: None,
    }
}

pub fn make_state_with_webview(
    paths: mangadl_core::AppPaths,
    db: mangadl_db::Database,
    cookies: mangadl_cookies::CookieStore,
    browser_pool: mangadl_browser::CdpPool,
    downloader: mangadl_downloader::DownloaderService,
    webview_bridge: Option<std::sync::Arc<crate::webview_host::WebViewBridge>>,
    browser_backend: Option<std::sync::Arc<dyn mangadl_extractors::BrowserBackend>>,
) -> Wave1State {
    Wave1State {
        paths,
        db,
        cookies,
        browser_pool,
        downloader,
        webview_bridge,
        browser_backend,
    }
}
