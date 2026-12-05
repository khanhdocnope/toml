use axum::{
    Router,
    http::StatusCode,
    response::{Html, IntoResponse},
    routing::get,
};
use image::{DynamicImage, ImageFormat, Rgb, RgbImage};
use mangadl_browser::CdpPool;
use mangadl_cookies::CookieStore;
use mangadl_core::AppPaths;
use mangadl_db::Database;
use mangadl_downloader::{CreateJobsInput, DownloaderService};
use serde_json::{Map, json};
use std::io::Cursor;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tempfile::TempDir;
use tokio::net::TcpListener;

fn jpeg_bytes(w: u32, h: u32, color: [u8; 3]) -> Vec<u8> {
    let mut buf = Vec::new();
    DynamicImage::ImageRgb8(RgbImage::from_pixel(w, h, Rgb(color)))
        .write_to(&mut Cursor::new(&mut buf), ImageFormat::Jpeg)
        .unwrap();
    buf
}

#[tokio::test]
async fn downloader_executes_batch_dedupe_ext_fallback_and_cbz_export() {
    let img_1 = jpeg_bytes(600, 900, [20, 40, 60]);
    let img_2 = jpeg_bytes(600, 900, [80, 100, 120]);
    let img_dup = img_1.clone();
    let img1_c = img_1.clone();
    let img2_c = img_2.clone();
    let img3_c = img_dup.clone();

    let hits_page3 = Arc::new(AtomicUsize::new(0));
    let hits3_c = hits_page3.clone();

    let mock_site = Router::new()
        .route("/g/100/", get(|| async {
            Html(r#"
            <html><body>
              <h1>Test Gallery</h1>
              <div>3 pages</div>
              <a href="/g/100/1/"><img src="/t/1t.jpg" /></a>
              <a href="/g/100/2/"><img src="/t/2t.jpg" /></a>
              <a href="/g/100/3/"><img src="/t/3t.jpg" /></a>
            </body></html>
            "#)
        }))
        .route("/g/100/1/", get(|| async {
            Html(r#"<html><body><div id="image-container"><img src="/cdn/1.jpg" width="600" height="900" /></div></body></html>"#)
        }))
        .route("/g/100/2/", get(|| async {
            Html(r#"<html><body><div id="image-container"><img src="/cdn/2.jpg" width="600" height="900" /></div></body></html>"#)
        }))
        .route("/cdn/1.jpg", get(move || {
            let d = img1_c.clone();
            async move { ([(axum::http::header::CONTENT_TYPE, "image/jpeg")], d) }
        }))
        .route("/cdn/2.jpg", get(move || {
            let d = img2_c.clone();
            async move { ([(axum::http::header::CONTENT_TYPE, "image/jpeg")], d) }
        }))
        .route("/cdn/3.jpg", get(move || {
            let d = img3_c.clone();
            hits3_c.fetch_add(1, Ordering::SeqCst);
            async move {
                (
                    StatusCode::OK,
                    [(axum::http::header::CONTENT_TYPE, "image/jpeg")],
                    d,
                )
                    .into_response()
            }
        }));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, mock_site).await;
    });

    let tmp = TempDir::new().unwrap();
    let base = tmp.path();
    let data_dir = base.join("data");
    let dl_dir = base.join("downloads");
    let paths = AppPaths {
        base_dir: base.to_path_buf(),
        download_dir: dl_dir.clone(),
        cookies_dir: data_dir.join("cookies"),
        thumbs_dir: data_dir.join("thumbs"),
        logs_dir: data_dir.join("logs"),
        db_path: data_dir.join("test.db"),
        data_dir,
    };
    paths.ensure_dirs().unwrap();

    let db = Database::open(&paths.db_path, &paths.download_dir).unwrap();
    let mut patch = Map::new();
    patch.insert("allow_private_hosts".into(), json!(true));
    patch.insert("request_delay_min_ms".into(), json!(0));
    patch.insert("request_delay_max_ms".into(), json!(0));
    patch.insert("min_image_bytes".into(), json!(100));
    db.save_settings(patch).await.unwrap();

    let cookies = CookieStore::new(&paths.cookies_dir);
    let pool = CdpPool::new(paths.clone(), cookies.clone(), 2);
    let dl = DownloaderService::new(paths.clone(), db.clone(), cookies, pool);
    dl.start().await;

    let created = dl
        .create_batch_jobs(CreateJobsInput {
            series_title: "Test Series".into(),
            series_url: format!("http://{addr}/series"),
            chapters: vec![json!({
                "title": "Chapter 1",
                "chapter_number": "1",
                "url": format!("http://{addr}/g/100/"),
                "reading_mode": "paged"
            })],
            export_formats: Some(vec!["cbz".into()]),
        })
        .await
        .unwrap();

    let job_id = created["job_ids"][0].as_i64().unwrap();

    for _ in 0..80 {
        if let Some(detail) = dl.get_job_detail(job_id, 50, 0).await.unwrap()
            && matches!(detail.job.status.as_str(), "completed" | "failed" | "partial")
        {
            assert_eq!(detail.job.status, "completed");
            assert_eq!(detail.job.done_images, 2); // 3rd image deduped by SHA-256
            assert_eq!(detail.exports.len(), 1);
            assert!(std::path::Path::new(detail.exports[0].path.as_deref().unwrap()).is_file());
            assert!(paths.thumbs_dir.join(job_id.to_string()).join("1.jpg").is_file());
            // 1 request Range kiểm tra mẫu URL (trang 3) + 1 lần tải thật.
            assert_eq!(hits_page3.load(Ordering::SeqCst), 2);

            assert!(dl.delete_job(job_id, true).await);
            assert!(dl.get_job_detail(job_id, 50, 0).await.unwrap().is_none());
            dl.stop().await;
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    dl.stop().await;
    panic!("Downloader job timed out");
}

fn setup_test_service(tmp: &TempDir) -> (AppPaths, Database, DownloaderService) {
    let base = tmp.path();
    let data_dir = base.join("data");
    let dl_dir = base.join("downloads");
    let paths = AppPaths {
        base_dir: base.to_path_buf(),
        download_dir: dl_dir,
        cookies_dir: data_dir.join("cookies"),
        thumbs_dir: data_dir.join("thumbs"),
        logs_dir: data_dir.join("logs"),
        db_path: data_dir.join("test.db"),
        data_dir,
    };
    paths.ensure_dirs().unwrap();
    let db = Database::open(&paths.db_path, &paths.download_dir).unwrap();
    let cookies = CookieStore::new(&paths.cookies_dir);
    let pool = CdpPool::new(paths.clone(), cookies.clone(), 2);
    let dl = DownloaderService::new(paths.clone(), db.clone(), cookies, pool);
    (paths, db, dl)
}

#[tokio::test]
async fn rolling_paged_gallery_paces_site_requests_and_respects_site_limit() {
    use axum::http::{HeaderMap, Uri};
    use std::sync::Mutex;

    let img_hashes = ["ha11", "hb22", "hc33", "hd44", "he55", "hf66"];
    let colors: [[u8; 3]; 6] = [
        [10, 20, 30],
        [40, 50, 60],
        [70, 80, 90],
        [100, 110, 120],
        [130, 140, 150],
        [160, 170, 180],
    ];
    let imgs: Vec<Vec<u8>> = colors.iter().map(|c| jpeg_bytes(600, 900, *c)).collect();

    let site_in_flight = Arc::new(AtomicUsize::new(0));
    let site_max_seen = Arc::new(AtomicUsize::new(0));
    let timeline = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_p3_ref = Arc::new(Mutex::new(String::new()));

    let imgs_c = imgs.clone();
    let tl_cdn = timeline.clone();
    let p3_ref_c = seen_p3_ref.clone();
    let cdn_app = Router::new().fallback(move |uri: Uri, headers: HeaderMap| {
        let imgs = imgs_c.clone();
        let tl = tl_cdn.clone();
        let p3_ref = p3_ref_c.clone();
        async move {
            let path = uri.path().to_string();
            for (i, h) in img_hashes.iter().enumerate() {
                if path == format!("/cdn/{h}.jpg") {
                    if i == 2
                        && let Some(r) = headers.get(axum::http::header::REFERER).and_then(|v| v.to_str().ok())
                    {
                        *p3_ref.lock().unwrap() = r.to_string();
                    }
                    tokio::time::sleep(Duration::from_millis(25)).await;
                    tl.lock().unwrap().push(format!("img:{}", i + 1));
                    return (
                        StatusCode::OK,
                        [(axum::http::header::CONTENT_TYPE, "image/jpeg")],
                        imgs[i].clone(),
                    )
                        .into_response();
                }
            }
            StatusCode::NOT_FOUND.into_response()
        }
    });
    let cdn_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let cdn_addr = cdn_listener.local_addr().unwrap();
    tokio::spawn(async move { let _ = axum::serve(cdn_listener, cdn_app).await; });

    let sif = site_in_flight.clone();
    let sms = site_max_seen.clone();
    let tl_site = timeline.clone();
    let site_app = Router::new().fallback(move |uri: Uri| {
        let sif = sif.clone();
        let sms = sms.clone();
        let tl = tl_site.clone();
        async move {
            let path = uri.path().to_string();
            if path == "/xyz/mnpq-oui/" {
                let thumbs: String = (1..=6)
                    .map(|i| format!(r#"<a href="/xyz/mnpq-oui/vi/p/{i}/"><img src="http://{cdn_addr}/t/{i}.jpg"></a>"#))
                    .collect();
                return Html(format!("<html><body><h1>Manga</h1>{thumbs}</body></html>")).into_response();
            }
            if let Some(rest) = path.strip_prefix("/xyz/mnpq-oui/vi/p/") {
                let n: usize = rest.trim_end_matches('/').parse().unwrap_or(1);
                let cur = sif.fetch_add(1, Ordering::SeqCst) + 1;
                sms.fetch_max(cur, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(15)).await;
                sif.fetch_sub(1, Ordering::SeqCst);
                tl.lock().unwrap().push(format!("page:{n}"));
                let nav: String = (1..=6)
                    .map(|k| format!(r#"<a href="/xyz/mnpq-oui/vi/p/{k}/">{k}</a>"#))
                    .collect();
                let img = format!(
                    r#"<img src="http://{cdn_addr}/cdn/{}.jpg"><img src="http://{cdn_addr}/banner.jpg">"#,
                    img_hashes[n - 1]
                );
                return Html(format!("<html><body>{img}{nav}</body></html>")).into_response();
            }
            StatusCode::NOT_FOUND.into_response()
        }
    });
    let site_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let site_addr = site_listener.local_addr().unwrap();
    tokio::spawn(async move { let _ = axum::serve(site_listener, site_app).await; });

    let tmp = TempDir::new().unwrap();
    let (_paths, db, dl) = setup_test_service(&tmp);
    let mut patch = Map::new();
    patch.insert("allow_private_hosts".into(), json!(true));
    patch.insert("request_delay_min_ms".into(), json!(0));
    patch.insert("request_delay_max_ms".into(), json!(0));
    patch.insert("site_max_connections".into(), json!(2));
    patch.insert("max_parallel_images".into(), json!(2));
    patch.insert("min_image_bytes".into(), json!(100));
    db.save_settings(patch).await.unwrap();

    dl.start().await;
    let created = dl
        .create_batch_jobs(CreateJobsInput {
            series_title: "Rolling Manga".into(),
            series_url: format!("http://{site_addr}/xyz/mnpq-oui/"),
            chapters: vec![json!({
                "title": "Oneshot",
                "chapter_number": "1",
                "url": format!("http://{site_addr}/xyz/mnpq-oui/"),
                "reading_mode": "paged"
            })],
            export_formats: Some(vec![]),
        })
        .await
        .unwrap();
    let job_id = created["job_ids"][0].as_i64().unwrap();

    for _ in 0..250 {
        if let Some(detail) = dl.get_job_detail(job_id, 50, 0).await.unwrap()
            && matches!(detail.job.status.as_str(), "completed" | "failed" | "partial")
        {
            assert_eq!(detail.job.status, "completed");
            assert_eq!(detail.job.done_images, 6);
            assert!(site_max_seen.load(Ordering::SeqCst) <= 2, "site concurrency exceeded 2");
            assert_eq!(
                *seen_p3_ref.lock().unwrap(),
                format!("http://{site_addr}/xyz/mnpq-oui/vi/p/3/"),
                "rolling download should pass per-page Referer"
            );
            let tl = timeline.lock().unwrap();
            let first_img_pos = tl.iter().position(|e| e.starts_with("img:")).unwrap();
            let page6_pos = tl.iter().position(|e| e == "page:6").unwrap();
            assert!(
                first_img_pos < page6_pos,
                "images should begin downloading before all site pages are fetched: {tl:?}"
            );
            dl.stop().await;
            return;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    dl.stop().await;
    panic!("Rolling downloader job timed out");
}

#[tokio::test]
async fn shared_adaptive_rate_limiter_handles_429_and_cdn_host_failover() {
    use axum::http::Uri;

    let imgs: Vec<Vec<u8>> = (1..=5)
        .map(|i| jpeg_bytes(600, 900, [(i * 35) as u8, 90, 140]))
        .collect();
    let c2_p4_hits = Arc::new(AtomicUsize::new(0));
    let c1_p5_hits = Arc::new(AtomicUsize::new(0));

    let imgs1 = imgs.clone();
    let c1_p5_c = c1_p5_hits.clone();
    let cdn1_app = Router::new().fallback(move |uri: Uri| {
        let imgs = imgs1.clone();
        let c1_p5 = c1_p5_c.clone();
        async move {
            // CDN1 only serves page 1; returns 404 on pages 3 & 5 (testing probe failover + download failover to CDN2).
            if uri.path() == "/img/001.jpg" {
                (
                    StatusCode::OK,
                    [(axum::http::header::CONTENT_TYPE, "image/jpeg")],
                    imgs[0].clone(),
                )
                    .into_response()
            } else {
                if uri.path() == "/img/005.jpg" {
                    c1_p5.fetch_add(1, Ordering::SeqCst);
                }
                StatusCode::NOT_FOUND.into_response()
            }
        }
    });
    let l1 = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let cdn1 = l1.local_addr().unwrap();
    tokio::spawn(async move { let _ = axum::serve(l1, cdn1_app).await; });

    let imgs2 = imgs.clone();
    let p4_hits_c = c2_p4_hits.clone();
    let cdn2_app = Router::new().fallback(move |uri: Uri| {
        let imgs = imgs2.clone();
        let p4_hits = p4_hits_c.clone();
        async move {
            match uri.path() {
                "/img/002.jpg" => (
                    StatusCode::OK,
                    [(axum::http::header::CONTENT_TYPE, "image/jpeg")],
                    imgs[1].clone(),
                )
                    .into_response(),
                "/img/003.jpg" => (
                    StatusCode::OK,
                    [(axum::http::header::CONTENT_TYPE, "image/jpeg")],
                    imgs[2].clone(),
                )
                    .into_response(),
                "/img/004.jpg" => {
                    let prev = p4_hits.fetch_add(1, Ordering::SeqCst);
                    if prev == 0 {
                        (
                            StatusCode::TOO_MANY_REQUESTS,
                            [(axum::http::header::RETRY_AFTER, "0")],
                            "slow down",
                        )
                            .into_response()
                    } else {
                        (
                            StatusCode::OK,
                            [(axum::http::header::CONTENT_TYPE, "image/jpeg")],
                            imgs[3].clone(),
                        )
                            .into_response()
                    }
                }
                "/img/005.jpg" => (
                    StatusCode::OK,
                    [(axum::http::header::CONTENT_TYPE, "image/jpeg")],
                    imgs[4].clone(),
                )
                    .into_response(),
                _ => StatusCode::NOT_FOUND.into_response(),
            }
        }
    });
    let l2 = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let cdn2 = l2.local_addr().unwrap();
    tokio::spawn(async move { let _ = axum::serve(l2, cdn2_app).await; });

    // 5 pages: resolve_numeric_pattern probes idx 2 (page 3) and idx 3 (page 4, even-parity switch);
    // page 5 (idx 4) is derived on cdn1 and fails over to observed cdn2 during download_and_save_image.
    let site_app = Router::new().fallback(move |uri: Uri| async move {
        let p = uri.path().to_string();
        if let Some(rest) = p.strip_prefix("/g/vi/p/") {
            let n: usize = rest.trim_end_matches('/').parse().unwrap_or(1);
            let nav: String = (1..=5).map(|k| format!(r#"<a href="/g/vi/p/{k}/">{k}</a>"#)).collect();
            let host = if n == 1 { cdn1 } else { cdn2 };
            return Html(format!(
                r#"<html><body><img src="http://{host}/img/{n:03}.jpg">{nav}</body></html>"#
            ))
            .into_response();
        }
        StatusCode::NOT_FOUND.into_response()
    });
    let ls = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let saddr = ls.local_addr().unwrap();
    tokio::spawn(async move { let _ = axum::serve(ls, site_app).await; });

    let tmp = TempDir::new().unwrap();
    let (_paths, db, dl) = setup_test_service(&tmp);
    let mut patch = Map::new();
    patch.insert("allow_private_hosts".into(), json!(true));
    patch.insert("request_delay_min_ms".into(), json!(0));
    patch.insert("request_delay_max_ms".into(), json!(0));
    patch.insert("min_image_bytes".into(), json!(100));
    db.save_settings(patch).await.unwrap();

    dl.start().await;
    let created = dl
        .create_batch_jobs(CreateJobsInput {
            series_title: "Failover Manga".into(),
            series_url: format!("http://{saddr}/g/vi/p/1/"),
            chapters: vec![json!({
                "title": "Chapter 1",
                "chapter_number": "1",
                "url": format!("http://{saddr}/g/vi/p/1/"),
                "reading_mode": "paged"
            })],
            export_formats: Some(vec![]),
        })
        .await
        .unwrap();
    let job_id = created["job_ids"][0].as_i64().unwrap();

    for _ in 0..250 {
        if let Some(detail) = dl.get_job_detail(job_id, 50, 0).await.unwrap()
            && matches!(detail.job.status.as_str(), "completed" | "failed" | "partial")
        {
            assert_eq!(detail.job.status, "completed");
            assert_eq!(detail.job.done_images, 5);
            assert!(c2_p4_hits.load(Ordering::SeqCst) >= 2, "429 should have retried");
            assert!(c1_p5_hits.load(Ordering::SeqCst) >= 1, "page 5 should have hit cdn1 404 then failed over to cdn2");
            dl.stop().await;
            return;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    dl.stop().await;
    panic!("Failover downloader job timed out");
}

#[tokio::test]
async fn rolling_circuit_breaker_aborts_after_consecutive_duplicates() {
    use axum::http::Uri;

    let img_1 = jpeg_bytes(300, 450, [15, 25, 35]);
    let img_2 = jpeg_bytes(300, 450, [125, 135, 145]);
    let page_hits = Arc::new(AtomicUsize::new(0));
    let page_hits_c = page_hits.clone();
    let img_1_c = img_1.clone();
    let img_2_c = img_2.clone();

    let app = Router::new().fallback(move |uri: Uri| {
        let hits = page_hits_c.clone();
        let d1 = img_1_c.clone();
        let d2 = img_2_c.clone();
        async move {
            let p = uri.path();
            if p == "/g/dup/" {
                let thumbs: String = (1..=10)
                    .map(|i| format!(r#"<a href="/g/dup/p/{i}/"><img src="/t/{i}.jpg"></a>"#))
                    .collect();
                return Html(format!("<html><body><h1>Dup</h1>{thumbs}</body></html>")).into_response();
            }
            if let Some(rest) = p.strip_prefix("/g/dup/p/") {
                let n: usize = rest.trim_end_matches('/').parse().unwrap_or(1);
                if n >= 3 {
                    hits.fetch_add(1, Ordering::SeqCst);
                }
                let nav: String = (1..=10)
                    .map(|k| format!(r#"<a href="/g/dup/p/{k}/">{k}</a>"#))
                    .collect();
                // Page 1 & 2 distinct; pages 3..=10 all serve hash-identical duplicate image with distinct URL query
                let img = if n == 2 {
                    "/cdn/u_2.jpg".to_string()
                } else {
                    format!("/cdn/u_dup_{n}.jpg")
                };
                return Html(format!(r#"<html><body><div class="reader-area"><img src="{img}"></div>{nav}</body></html>"#)).into_response();
            }
            if p == "/cdn/u_2.jpg" {
                return (StatusCode::OK, [(axum::http::header::CONTENT_TYPE, "image/jpeg")], d2).into_response();
            }
            if p.starts_with("/cdn/u_dup_") {
                return (StatusCode::OK, [(axum::http::header::CONTENT_TYPE, "image/jpeg")], d1).into_response();
            }
            StatusCode::NOT_FOUND.into_response()
        }
    });

    let ls = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = ls.local_addr().unwrap();
    tokio::spawn(async move { let _ = axum::serve(ls, app).await; });

    let tmp = TempDir::new().unwrap();
    let (_paths, db, dl) = setup_test_service(&tmp);
    let mut patch = Map::new();
    patch.insert("allow_private_hosts".into(), json!(true));
    patch.insert("request_delay_min_ms".into(), json!(0));
    patch.insert("request_delay_max_ms".into(), json!(0));
    patch.insert("site_max_connections".into(), json!(1));
    patch.insert("max_parallel_images".into(), json!(1));
    patch.insert("min_image_bytes".into(), json!(100));
    db.save_settings(patch).await.unwrap();

    dl.start().await;

    let created = dl
        .create_batch_jobs(CreateJobsInput {
            series_title: "Dup Circuit".into(),
            series_url: format!("http://{addr}/g/dup/"),
            chapters: vec![json!({
                "title": "Chapter 1",
                "chapter_number": "1",
                "url": format!("http://{addr}/g/dup/"),
                "reading_mode": "paged"
            })],
            export_formats: Some(vec![]),
        })
        .await
        .unwrap();
    let job_id = created["job_ids"][0].as_i64().unwrap();

    for _ in 0..250 {
        if let Some(detail) = dl.get_job_detail(job_id, 50, 0).await.unwrap()
            && matches!(detail.job.status.as_str(), "completed" | "failed" | "partial")
        {
            assert_eq!(detail.job.done_images, 2);
            // Rolling pages 3..=10 had 8 items; circuit breaker after 3 duplicates must stop before fetching all 8
            assert!(
                page_hits.load(Ordering::SeqCst) <= 4,
                "circuit breaker should abort before all 8 remaining pages, got {} hits",
                page_hits.load(Ordering::SeqCst)
            );
            dl.stop().await;
            return;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    dl.stop().await;
    panic!("Duplicate circuit breaker job timed out");
}

#[tokio::test]
async fn rolling_circuit_breaker_cancels_concurrent_workers_early() {
    use axum::http::Uri;

    let img_1 = jpeg_bytes(300, 450, [15, 25, 35]);
    let img_2 = jpeg_bytes(300, 450, [125, 135, 145]);
    let page_hits = Arc::new(AtomicUsize::new(0));
    let page_hits_c = page_hits.clone();
    let img_1_c = img_1.clone();
    let img_2_c = img_2.clone();

    let app = Router::new().fallback(move |uri: Uri| {
        let hits = page_hits_c.clone();
        let d1 = img_1_c.clone();
        let d2 = img_2_c.clone();
        async move {
            let p = uri.path();
            if p == "/g/conc/" {
                let thumbs: String = (1..=16)
                    .map(|i| format!(r#"<a href="/g/conc/p/{i}/"><img src="/t/{i}.jpg"></a>"#))
                    .collect();
                return Html(format!("<html><body><h1>Conc</h1>{thumbs}</body></html>")).into_response();
            }
            if let Some(rest) = p.strip_prefix("/g/conc/p/") {
                let n: usize = rest.trim_end_matches('/').parse().unwrap_or(1);
                if n >= 3 {
                    hits.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    return StatusCode::NOT_FOUND.into_response();
                }
                let nav: String = (1..=16)
                    .map(|k| format!(r#"<a href="/g/conc/p/{k}/">{k}</a>"#))
                    .collect();
                return Html(format!(
                    r#"<html><body><div class="reader-area"><img src="/cdn/c_{n}.jpg"></div>{nav}</body></html>"#
                ))
                .into_response();
            }
            if p == "/cdn/c_1.jpg" {
                return (StatusCode::OK, [(axum::http::header::CONTENT_TYPE, "image/jpeg")], d1).into_response();
            }
            if p == "/cdn/c_2.jpg" {
                return (StatusCode::OK, [(axum::http::header::CONTENT_TYPE, "image/jpeg")], d2).into_response();
            }
            StatusCode::NOT_FOUND.into_response()
        }
    });

    let ls = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = ls.local_addr().unwrap();
    tokio::spawn(async move { let _ = axum::serve(ls, app).await; });

    let tmp = TempDir::new().unwrap();
    let (_paths, db, dl) = setup_test_service(&tmp);
    let mut patch = Map::new();
    patch.insert("allow_private_hosts".into(), json!(true));
    patch.insert("request_delay_min_ms".into(), json!(0));
    patch.insert("request_delay_max_ms".into(), json!(0));
    patch.insert("site_max_connections".into(), json!(3));
    patch.insert("max_parallel_images".into(), json!(3));
    patch.insert("min_image_bytes".into(), json!(100));
    db.save_settings(patch).await.unwrap();

    dl.start().await;
    let created = dl
        .create_batch_jobs(CreateJobsInput {
            series_title: "Concurrent Abort".into(),
            series_url: format!("http://{addr}/g/conc/"),
            chapters: vec![json!({
                "title": "Chapter 1",
                "chapter_number": "1",
                "url": format!("http://{addr}/g/conc/"),
                "reading_mode": "paged"
            })],
            export_formats: Some(vec![]),
        })
        .await
        .unwrap();
    let job_id = created["job_ids"][0].as_i64().unwrap();

    for _ in 0..250 {
        if let Some(detail) = dl.get_job_detail(job_id, 50, 0).await.unwrap()
            && matches!(detail.job.status.as_str(), "completed" | "failed" | "partial")
        {
            assert_eq!(detail.job.done_images, 2, "status={} err={:?}:{:?}", detail.job.status, detail.job.error_code, detail.job.error_message);
            // 14 remaining pages (3..=16) with 3 parallel workers: once 3 hit 404, cancellation token aborts queued tasks well before all 14 run
            assert!(
                page_hits.load(Ordering::SeqCst) <= 6,
                "concurrent rolling breaker should cancel remaining queued pages, got {} hits",
                page_hits.load(Ordering::SeqCst)
            );
            dl.stop().await;
            return;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    dl.stop().await;
    panic!("Concurrent rolling circuit breaker job timed out");
}
