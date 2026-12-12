use axum::{Router, response::Html as AxumHtml, routing::get};
use mangadl_cookies::CookieStore;
use mangadl_extractors::candidates::{
    derive_gallery_image_urls, detect_paged_gallery, extract_gallery_thumbnail_extensions, find_start_reading_link,
    extract_image_candidates, filter_repeated_warning_images, filter_repeated_warning_images_slots,
    is_banner_aspect_ratio,
};
use mangadl_extractors::{ExtractorContext, GenericExtractor, MangaDexExtractor, is_cloudflare_challenge};
use scraper::Html;
use serde_json::json;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;

const FIX_LAZY: &str = include_str!("../../../../tests/fixtures/chapter_lazy_load.html");
const FIX_SRCSET: &str = include_str!("../../../../tests/fixtures/chapter_srcset_noscript.html");
const FIX_NEXT_DATA: &str = include_str!("../../../../tests/fixtures/chapter_next_data.html");
const FIX_SERIES: &str = include_str!("../../../../tests/fixtures/series_list.html");
const FIX_CF: &str = include_str!("../../../../tests/fixtures/cloudflare_challenge.html");
const FIX_GAL_OV: &str = include_str!("../../../../tests/fixtures/gallery_overview.html");
const FIX_GAL_1: &str = include_str!("../../../../tests/fixtures/gallery_page_1.html");
const FIX_GAL_2: &str = include_str!("../../../../tests/fixtures/gallery_page_2.html");
const FIX_GAL_3: &str = include_str!("../../../../tests/fixtures/gallery_page_3.html");

#[test]
fn candidates_cover_all_fixtures() {
    let lazy = extract_image_candidates(FIX_LAZY, "https://example.test/manga/hero/chapter-5");
    assert_eq!(
        lazy.pages,
        vec![
            "https://img.example.test/comics/hero/ch05/001.jpg",
            "https://img.example.test/comics/hero/ch05/002.jpg",
            "https://img.example.test/comics/hero/ch05/003.jpg",
            "https://img.example.test/comics/hero/ch05/004.jpg",
            "https://img.example.test/comics/hero/ch05/005.jpg",
        ]
    );
    assert_eq!(lazy.reading_mode, "vertical");
    assert!(lazy.confidence >= 0.75);

    let srcset = extract_image_candidates(FIX_SRCSET, "https://example.test/manga/hero/chapter-10");
    assert!(srcset.pages.contains(&"https://img.example.test/ch10/page_01_1600w.webp".into()));
    assert!(srcset.pages.contains(&"https://img.example.test/ch10/page_02_2x.png".into()));
    assert!(srcset.pages.contains(&"https://img.example.test/ch10/page_03_1400w.avif".into()));
    assert!(srcset.pages.contains(&"https://img.example.test/ch10/page_04_1600w.jpg".into()));
    assert!(!srcset.pages.contains(&"https://img.example.test/ch10/page_01_400w.webp".into()));
    assert_eq!(srcset.pages.len(), 4);

    let next = extract_image_candidates(FIX_NEXT_DATA, "https://example.test/series/99/chapter-7");
    assert_eq!(
        next.pages,
        vec![
            "https://cdn.example.test/series/99/ch7/001.webp",
            "https://cdn.example.test/series/99/ch7/002.webp",
            "https://cdn.example.test/series/99/ch7/003.webp",
            "https://cdn.example.test/series/99/ch7/004.webp",
        ]
    );
    assert!(next.confidence >= 0.7);
}

#[test]
fn paged_gallery_and_warning_filtering() {
    let ov_doc = Html::parse_document(FIX_GAL_OV);
    let info = detect_paged_gallery(&ov_doc, "https://example.test/g/436247/").unwrap();
    assert!(info.is_overview);
    assert_eq!(info.total_pages, 3);
    assert_eq!(
        info.page_urls,
        vec![
            "https://example.test/g/436247/1/",
            "https://example.test/g/436247/2/",
            "https://example.test/g/436247/3/",
        ]
    );

    let p1_doc = Html::parse_document(FIX_GAL_1);
    let p1_info = detect_paged_gallery(&p1_doc, "https://example.test/g/436247/1/").unwrap();
    assert!(!p1_info.is_overview);
    assert_eq!(p1_info.total_pages, 3);

    let series_doc = Html::parse_document(FIX_SERIES);
    assert!(detect_paged_gallery(&series_doc, "https://example.test/truyen/hiep-si-bong-dem").is_none());

    let warning = "https://static.example.test/media/header_strip_00.jpg".to_string();
    let filtered = filter_repeated_warning_images(&[
        vec![warning.clone(), "https://i.example.test/galleries/436247/1.jpg".into()],
        vec![warning.clone(), "https://i.example.test/galleries/436247/2.jpg".into()],
        vec![warning, "https://i.example.test/galleries/436247/3.jpg".into()],
    ]);
    assert_eq!(
        filtered,
        vec![
            "https://i.example.test/galleries/436247/1.jpg",
            "https://i.example.test/galleries/436247/2.jpg",
            "https://i.example.test/galleries/436247/3.jpg",
        ]
    );

    // Slot-based filter: giữ nguyên chỉ số trang, trang rỗng → None, không nén danh sách.
    let filtered_slots = filter_repeated_warning_images_slots(&[
        vec!["https://i.example.test/galleries/436247/1.jpg".into()],
        vec![], // trang 2 không có ảnh dùng được
        vec!["https://i.example.test/galleries/436247/3.jpg".into()],
    ]);
    assert_eq!(
        filtered_slots,
        vec![
            Some("https://i.example.test/galleries/436247/1.jpg".to_string()),
            None,
            Some("https://i.example.test/galleries/436247/3.jpg".to_string()),
        ]
    );

    // Tất cả trang rỗng → toàn bộ None.
    let all_empty = filter_repeated_warning_images_slots(&[vec![], vec![]]);
    assert_eq!(all_empty, vec![None, None]);

    // Một trang duy nhất, có ảnh → Some.
    let single = filter_repeated_warning_images_slots(&[vec!["https://i.example.test/solo.jpg".into()]]);
    assert_eq!(single, vec![Some("https://i.example.test/solo.jpg".to_string())]);

    let mut expected_exts = HashMap::new();
    expected_exts.insert(1, ".jpg".to_string());
    expected_exts.insert(2, ".png".to_string());
    expected_exts.insert(3, ".webp".to_string());
    expected_exts.insert(4, ".jpg".to_string());

    let ov_html = r#"
    <html><body>
      <a href="/g/436247/1/"><img src="https://t1.example.test/galleries/2429375/1t.jpg" /></a>
      <a href="/g/436247/2/"><img data-src="https://t2.example.test/galleries/2429375/2t.png" /></a>
      <a href="/g/436247/3/"><img data-src="https://t3.example.test/galleries/2429375/3t.webp" /></a>
      <a href="/g/436247/4/"><img src="https://t1.example.test/galleries/2429375/4t.jpg" /></a>
    </body></html>"#;
    let exts = extract_gallery_thumbnail_extensions(&Html::parse_document(ov_html), "https://example.test/g/436247/");
    assert_eq!(exts, expected_exts);

    let warn = "https://static.example.test/media/header_strip_00.jpg".to_string();
    let derived = derive_gallery_image_urls(
        &[warn.clone(), "https://i1.example.test/galleries/2429375/1.jpg".into()],
        &[warn, "https://i3.example.test/galleries/2429375/2.png".into()],
        4,
        Some(&exts),
    )
    .unwrap();
    assert_eq!(
        derived,
        vec![
            "https://i1.example.test/galleries/2429375/1.jpg",
            "https://i3.example.test/galleries/2429375/2.png",
            "https://i1.example.test/galleries/2429375/3.webp",
            "https://i3.example.test/galleries/2429375/4.jpg",
        ]
    );

    assert!(is_cloudflare_challenge(FIX_CF, 403));
    assert!(!is_cloudflare_challenge(FIX_SERIES, 200));
}

#[tokio::test]
async fn generic_and_mangadex_extractors_work_against_mock_http() {
    let visited = Arc::new(Mutex::new(Vec::<String>::new()));
    let visited_g = visited.clone();

    let app = Router::new()
        .route("/truyen/hiep-si-bong-dem", get(|| async { AxumHtml(FIX_SERIES) }))
        .route("/g/436247/", get({
            let v = visited_g.clone();
            move || async move {
                v.lock().unwrap().push("ov".into());
                AxumHtml(FIX_GAL_OV)
            }
        }))
        .route("/g/436247/1/", get({
            let v = visited_g.clone();
            move || async move {
                v.lock().unwrap().push("1".into());
                AxumHtml(FIX_GAL_1)
            }
        }))
        .route("/g/436247/2/", get({
            let v = visited_g.clone();
            move || async move {
                v.lock().unwrap().push("2".into());
                AxumHtml(FIX_GAL_2)
            }
        }))
        .route("/g/436247/3/", get({
            let v = visited_g;
            move || async move {
                v.lock().unwrap().push("3".into());
                AxumHtml(FIX_GAL_3)
            }
        }))
        .route("/manga/11111111-1111-1111-1111-111111111111", get(|| async {
            axum::Json(json!({
                "data": {
                    "id": "11111111-1111-1111-1111-111111111111",
                    "attributes": { "title": {"en": "Mock Dex"}, "description": {"en": "Desc"}, "status": "ongoing", "tags": [] },
                    "relationships": [
                        { "type": "author", "attributes": { "name": "Dex Author" } },
                        { "type": "cover_art", "attributes": { "fileName": "cov.jpg" } }
                    ]
                }
            }))
        }))
        .route("/manga/11111111-1111-1111-1111-111111111111/feed", get(|| async {
            axum::Json(json!({
                "total": 1,
                "data": [{
                    "id": "22222222-2222-2222-2222-222222222222",
                    "attributes": { "chapter": "1", "title": "First", "publishAt": "2026-01-01" }
                }]
            }))
        }))
        .route("/at-home/server/22222222-2222-2222-2222-222222222222", get(|| async {
            axum::Json(json!({
                "baseUrl": "https://img.dex.test",
                "chapter": { "hash": "abc", "data": ["1.jpg", "2.jpg"] }
            }))
        }));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let tmp = std::env::temp_dir().join("mangadl_extractors_test_cookies");
    let ctx = ExtractorContext::new(CookieStore::new(&tmp), true);
    let ext = GenericExtractor::new();

    let meta = ext
        .fetch_metadata(&format!("http://{addr}/truyen/hiep-si-bong-dem"), &ctx)
        .await
        .unwrap();
    assert_eq!(meta.kind, "series");
    assert_eq!(meta.title, "Hiệp Sĩ Bóng Đêm");
    assert_eq!(meta.author, "Nguyễn Văn A");
    let nums: Vec<&str> = meta.chapters.iter().map(|c| c.chapter_number.as_str()).collect();
    assert_eq!(nums, vec!["1", "12", "12-2", "12.5", "13"]);

    visited.lock().unwrap().clear();
    let ch_pages = ext
        .fetch_chapter_pages(&format!("http://{addr}/g/436247/"), &ctx)
        .await
        .unwrap();
    assert_eq!(ch_pages.reading_mode, "paged");
    assert!(ch_pages.derived_gallery);
    assert!(!visited.lock().unwrap().contains(&"3".to_string()));
    assert_eq!(
        ch_pages.pages,
        vec![
            "https://i.example.test/galleries/436247/1.jpg",
            "https://i.example.test/galleries/436247/2.jpg",
            "https://i.example.test/galleries/436247/3.jpg",
        ]
    );

    let md = MangaDexExtractor::with_base_api(format!("http://{addr}"));
    let md_meta = md
        .fetch_metadata("https://mangadex.org/title/11111111-1111-1111-1111-111111111111", &ctx)
        .await
        .unwrap();
    assert_eq!(md_meta.title, "Mock Dex");
    assert_eq!(md_meta.author, "Dex Author");
    assert_eq!(md_meta.chapters.len(), 1);
    let md_pages = md
        .fetch_chapter_pages("https://mangadex.org/chapter/22222222-2222-2222-2222-222222222222", &ctx)
        .await
        .unwrap();
    assert_eq!(
        md_pages.pages,
        vec![
            "https://img.dex.test/data/abc/1.jpg",
            "https://img.dex.test/data/abc/2.jpg",
        ]
    );
}

#[test]
fn candidates_case5_ad_logo_icon_filtering() {
    let res = extract_image_candidates(FIX_LAZY, "https://example.test/manga/hero/chapter-5");
    let joined = res.pages.join(" ");
    assert!(!joined.contains("logo.png"));
    assert!(!joined.contains("avatar_default.png"));
    assert!(!joined.contains("banner-ad"));
    assert!(!joined.contains("icon-star.png"));
    assert!(!joined.contains("badge-verified.png"));
    assert!(!joined.contains("loading-spinner.gif"));
}

#[test]
fn candidates_reject_external_ad_links_and_wide_strip_banners() {
    assert!(is_banner_aspect_ratio(Some(728), Some(90)));
    assert!(is_banner_aspect_ratio(Some(970), Some(90)));
    assert!(is_banner_aspect_ratio(Some(800), Some(120)));
    assert!(!is_banner_aspect_ratio(Some(800), Some(1200)));
    assert!(!is_banner_aspect_ratio(None, Some(90)));
    assert!(!is_banner_aspect_ratio(Some(0), Some(90)));

    let html = r#"
    <html><body>
      <div id="top-banner-info-container">
        <a target="_blank" rel="dofollow" href="https://rikvip.example/">
          <img src="https://ads-cdn.other.test/promo_1.jpg" width="728" height="90" />
        </a>
        <a target="_blank" href="https://win79.example/">
          <img src="https://ads-cdn.other.test/promo_2.jpg" />
        </a>
        <a target="_blank" href="https://sunwin.example/">
          <img src="https://ads-cdn.other.test/promo_3.jpg" />
        </a>
      </div>
      <div class="chapter-content">
        <a href="/truyen-tranh/demo-chap-2"><img src="https://cdn.example.test/ch1/001.jpg" width="800" height="1200" /></a>
        <a href="https://other-lightbox.test/full/002.jpg"><img src="https://cdn.example.test/ch1/002.jpg" width="800" height="1200" /></a>
        <img src="https://cdn.example.test/ch1/003.jpg" width="800" height="1200" />
        <img src="https://cdn.example.test/ch1/004.jpg" width="800" height="120" />
      </div>
      <div id="catfish-banner-info-container">
        <img src="https://static.example.test/media/floating_1.jpg" />
      </div>
    </body></html>
    "#;
    let res = extract_image_candidates(html, "https://example.test/truyen-tranh/demo-chap-1");
    assert_eq!(
        res.pages,
        vec![
            "https://cdn.example.test/ch1/001.jpg",
            "https://cdn.example.test/ch1/002.jpg",
            "https://cdn.example.test/ch1/003.jpg",
        ]
    );
}

#[test]
fn clean_title_cjk_chapters_and_series_largest_cover() {
    assert_eq!(
        GenericExtractor::clean_title("Truyện Không Phải Chứ, Quân Tử - Đọc truyện"),
        "Không Phải Chứ, Quân Tử"
    );
    assert_eq!(
        GenericExtractor::clean_title("Truyện Tranh: Hiệp Sĩ Bóng Đêm | Đọc truyện"),
        "Hiệp Sĩ Bóng Đêm"
    );
    assert_eq!(GenericExtractor::clean_title("Truyện"), "Truyện");

    let ext = GenericExtractor::new();
    let html = r#"
    <html>
      <head>
        <meta property="og:title" content="Truyện Test Series" />
        <meta property="og:image" content="https://example.test/small-og.jpg" />
      </head>
      <body>
        <div class="book_avatar"><img src="https://example.test/selector-cover.jpg" /></div>
      </body>
    </html>
    "#;
    let meta = ext.parse_metadata_fields(
        html,
        "https://example.test/truyen/test",
        &[],
        0.0,
        "unknown",
        None,
        Vec::new(),
        "series",
        Some("https://example.test/largest-rendered.jpg"),
    );
    assert_eq!(meta.title, "Test Series");
    assert_eq!(meta.cover_url, "https://example.test/largest-rendered.jpg");

    let meta_no_pw = ext.parse_metadata_fields(
        html,
        "https://example.test/truyen/test",
        &[],
        0.0,
        "unknown",
        None,
        Vec::new(),
        "series",
        None,
    );
    assert_eq!(meta_no_pw.cover_url, "https://example.test/selector-cover.jpg");

    let cjk_html = r#"
    <html><body>
      <a href="/comic/10/439790">読む</a>
      <div class="chapter-list">
        <a href="/comic/10/280">第1.1話 昨年</a>
        <a href="/comic/10/327">第12话 昨年</a>
        <a href="/comic/10/328">제1화 昨年</a>
      </div>
      <a href="/comic/10/439790">第1話 2 か月前</a>
    </body></html>
    "#;
    let (chapters, in_container) = ext.extract_chapters_with_scope(
        &Html::parse_document(cjk_html),
        "https://example.test/comic/10",
    );
    assert!(in_container);
    let nums: Vec<&str> = chapters.iter().map(|c| c.chapter_number.as_str()).collect();
    assert_eq!(nums, vec!["1", "1.1", "12"]);

    let cjk_no_container = r#"
    <html><body>
      <a href="/chapter/439790">読む</a>
      <a href="/chapter/280">第1.1話 昨年</a>
      <a href="/chapter/439790">第1話 2 か月前</a>
    </body></html>
    "#;
    let (chs_no_c, in_c2) = ext.extract_chapters_with_scope(
        &Html::parse_document(cjk_no_container),
        "https://example.test/manga/12",
    );
    assert!(!in_c2);
    let nums2: Vec<&str> = chs_no_c.iter().map(|c| c.chapter_number.as_str()).collect();
    assert_eq!(nums2, vec!["1", "1.1"]);
    assert_eq!(chs_no_c[0].title, "第1話 2 か月前");
}

#[tokio::test]
async fn generic_extractor_single_chapter_series_and_kind_hint() {
    let one_chap_series_html = r#"
    <html>
      <head>
        <title>Truyện Demo - TruyenQQ</title>
        <meta property="og:image" content="https://i178.example.test/cover.png" />
      </head>
      <body>
        <h1>Truyện Demo</h1>
        <div class="detail-info">
          <img src="https://i178.example.test/cover.png" />
        </div>
        <div id="top-banner-info-container">
          <a target="_blank" href="https://rikvip.example/"><img src="https://ad.other.test/b1.jpg" /></a>
          <a target="_blank" href="https://win79.example/"><img src="https://ad.other.test/b2.jpg" /></a>
          <a target="_blank" href="https://sunwin.example/"><img src="https://ad.other.test/b3.jpg" /></a>
          <a target="_blank" href="https://gemwin.example/"><img src="https://ad.other.test/b4.jpg" /></a>
        </div>
        <div class="list_chapter">
          <div class="works-chapter-list">
            <div class="works-chapter-item">
              <a href="/truyen-tranh/truyen-demo-22807-chap-1">Chương 1</a>
            </div>
          </div>
        </div>
      </body>
    </html>
    "#;

    let ambiguous_html = r#"
    <html><body>
      <h1>Truyện 1 Chap</h1>
      <img src="https://cdn.example.test/a1.jpg" width="800" height="1200" />
      <img src="https://cdn.example.test/a2.jpg" width="800" height="1200" />
      <img src="https://cdn.example.test/a3.jpg" width="800" height="1200" />
      <a href="/doc/truyen-1-chap-1">Chương 1</a>
    </body></html>
    "#;

    let app = Router::new()
        .route(
            "/truyen-tranh/truyen-demo-22807",
            get(move || async move { AxumHtml(one_chap_series_html) }),
        )
        .route(
            "/truyen/truyen-1",
            get(move || async move { AxumHtml(ambiguous_html) }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let tmp = std::env::temp_dir().join("mangadl_extractors_test_kind_hint");
    let ctx = ExtractorContext::new(CookieStore::new(&tmp), true);
    let ext = GenericExtractor::new();

    let meta = ext
        .fetch_metadata(&format!("http://{addr}/truyen-tranh/truyen-demo-22807"), &ctx)
        .await
        .unwrap();
    assert_eq!(meta.kind, "series");
    assert_eq!(meta.chapters.len(), 1);
    assert_eq!(meta.chapters[0].chapter_number, "1");
    assert_eq!(
        meta.chapters[0].url,
        format!("http://{addr}/truyen-tranh/truyen-demo-22807-chap-1")
    );

    let forced_series = ext
        .fetch_metadata_with_hint(&format!("http://{addr}/truyen/truyen-1"), &ctx, Some("series"))
        .await
        .unwrap();
    assert_eq!(forced_series.kind, "series");

    let forced_chapter = ext
        .fetch_metadata_with_hint(&format!("http://{addr}/truyen/truyen-1"), &ctx, Some("chapter"))
        .await
        .unwrap();
    assert_eq!(forced_chapter.kind, "chapter");
}

#[test]
fn cloudflare_jsd_script_on_normal_page_is_not_challenge() {
    let html = "<html><head><title>Gallery</title></head><body><div class=\"thumb\"></div>\
        <script>var a=document.createElement('script');\
        a.src='/cdn-cgi/challenge-platform/scripts/jsd/main.js';</script></body></html>";
    assert!(!is_cloudflare_challenge(html, 200));
}

fn thumbs_html(base: &str, n: usize) -> String {
    (1..=n)
        .map(|i| format!(r#"<a href="{base}{i}/"><img src="https://cdn.example.test/t/{i}t.jpg"></a>"#))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn generic_gallery_with_language_and_p_segments() {
    let html = format!(
        r#"<html><body><a class="btn" href="/xyz/mnpq-oui/vi/p/1/"><svg></svg> Read Now</a>
        <div>{}</div><div>{}</div></body></html>"#,
        thumbs_html("/xyz/mnpq-oui/vi/p/", 5),
        thumbs_html("/xyz/mnpq-oui/en/p/", 3),
    );
    let doc = Html::parse_document(&html);
    let info = detect_paged_gallery(&doc, "https://abc.test/xyz/mnpq-oui/").unwrap();
    assert!(info.is_overview);
    assert_eq!(info.total_pages, 5);
    assert_eq!(info.page_urls[0], "https://abc.test/xyz/mnpq-oui/vi/p/1/");
    assert_eq!(info.page_urls[4], "https://abc.test/xyz/mnpq-oui/vi/p/5/");
    let exts = extract_gallery_thumbnail_extensions(&doc, &info.gallery_url);
    assert_eq!(exts.get(&3).map(String::as_str), Some(".jpg"));

    let reader = format!(r#"<html><body><img src="https://cdn.example.test/p/2.jpg">{}</body></html>"#,
        thumbs_html("/xyz/mnpq-oui/vi/p/", 5));
    let rinfo = detect_paged_gallery(&Html::parse_document(&reader), "https://abc.test/xyz/mnpq-oui/vi/p/2/").unwrap();
    assert!(!rinfo.is_overview);
    assert_eq!(rinfo.total_pages, 5);
    assert_eq!(rinfo.page_urls[1], "https://abc.test/xyz/mnpq-oui/vi/p/2/");
}

#[test]
fn generic_gallery_query_and_html_suffix_templates() {
    let q = (1..=4)
        .map(|i| format!(r#"<a href="/read/abc?lang=vi&page={i}"><img src="/t/{i}.webp"></a>"#))
        .collect::<String>();
    let info = detect_paged_gallery(&Html::parse_document(&q), "https://abc.test/series/abc/").unwrap();
    assert_eq!(info.total_pages, 4);
    assert_eq!(info.page_urls[2], "https://abc.test/read/abc?lang=vi&page=3");

    let h = (1..=4)
        .map(|i| format!(r#"<a href="/s/abc/page-{i}.html"><img src="/t/{i}.jpg"></a>"#))
        .collect::<String>();
    let info = detect_paged_gallery(&Html::parse_document(&h), "https://abc.test/s/abc/").unwrap();
    assert_eq!(info.page_urls[3], "https://abc.test/s/abc/page-4.html");
}

#[test]
fn generic_gallery_rejects_chapter_lists_and_paginators() {
    let chapters = (1..=6)
        .map(|i| format!(r#"<a href="/manga/x/{i}/"><img src="/c/{i}.jpg">Chapter {i}</a>"#))
        .collect::<String>();
    assert!(detect_paged_gallery(&Html::parse_document(&chapters), "https://abc.test/manga/x/").is_none());

    let slugs = (1..=6)
        .map(|i| format!(r#"<a href="/manga/x/chapter-{i}/"><img src="/c/{i}.jpg"></a>"#))
        .collect::<String>();
    assert!(detect_paged_gallery(&Html::parse_document(&slugs), "https://abc.test/manga/x/").is_none());

    let pager = (1..=6)
        .map(|i| format!(r#"<a href="/manga/x/page/{i}/">{i}</a>"#))
        .collect::<String>();
    assert!(detect_paged_gallery(&Html::parse_document(&pager), "https://abc.test/manga/x/").is_none());
}

#[test]
fn finds_read_now_entry_link() {
    let doc = Html::parse_document(r#"<a href="/about">About</a><a href="/xyz/m/vi/p/1/"><svg></svg>Read Now</a>"#);
    assert_eq!(
        find_start_reading_link(&doc, "https://abc.test/xyz/m/").as_deref(),
        Some("https://abc.test/xyz/m/vi/p/1/")
    );
}

// ---- Tải ảnh: mẫu số + danh sách nhúng sẵn, đếm request thật sự tới site ----

const HASHES: [&str; 5] = ["aa91", "b7c2", "c3d4", "d5e6", "e7f8"];

async fn spawn_reader_site(mode: &'static str) -> (std::net::SocketAddr, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use axum::http::{HeaderMap, StatusCode, Uri, header};
    use axum::response::IntoResponse;
    let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let log2 = log.clone();
    let app = Router::new().fallback(move |uri: Uri, headers: HeaderMap| {
        let log = log2.clone();
        async move {
            let path = uri.path().to_string();
            let ranged = headers.contains_key(header::RANGE);
            log.lock().unwrap().push(format!("{path}{}", if ranged { " [range]" } else { "" }));
            if let Some(rest) = path.strip_prefix("/s/abc/p/") {
                let n: usize = rest.trim_end_matches('/').parse().unwrap_or(0);
                let nav: String = (1..=5)
                    .map(|k| format!(r#"<a href="/s/abc/p/{k}/">{k}</a>"#))
                    .collect();
                let img = match mode {
                    "embedded" => format!(r#"<img src="/cdn/{}.jpg">"#, HASHES[n - 1]),
                    _ => format!(r#"<img src="/img/{n:03}.jpg">"#),
                };
                let data = if mode == "embedded" && n == 1 {
                    let items: Vec<String> = HASHES.iter().map(|h| format!(r#"{{"url":"/cdn/{h}.jpg"}}"#)).collect();
                    format!(
                        r#"<script id="__NEXT_DATA__" type="application/json">{{"props":{{"pageProps":{{"pages":[{}]}}}}}}</script>"#,
                        items.join(",")
                    )
                } else {
                    String::new()
                };
                return AxumHtml(format!("<html><body>{img}{nav}{data}</body></html>")).into_response();
            }
            let exists = if let Some(name) = path.strip_prefix("/img/") {
                let (stem, ext) = name.split_once('.').unwrap_or((name, ""));
                let k: usize = stem.parse().unwrap_or(0);
                (1..=5).contains(&k) && (mode != "ladder" || k <= 2 || ext == "webp")
            } else if let Some(name) = path.strip_prefix("/cdn/") {
                HASHES.iter().any(|h| name == format!("{h}.jpg"))
            } else {
                false
            };
            if !exists {
                return StatusCode::NOT_FOUND.into_response();
            }
            let ct = if path.ends_with(".webp") { "image/webp" } else { "image/jpeg" };
            (StatusCode::PARTIAL_CONTENT, [(header::CONTENT_TYPE, ct)], vec![0u8]).into_response()
        }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (addr, log)
}

fn count_hits(log: &std::sync::Arc<std::sync::Mutex<Vec<String>>>, prefix: &str) -> usize {
    log.lock().unwrap().iter().filter(|l| l.starts_with(prefix)).count()
}

#[tokio::test]
async fn gallery_images_derived_from_numeric_pattern_with_light_probes() {
    let (addr, log) = spawn_reader_site("numeric").await;
    let tmp = std::env::temp_dir().join("mangadl_extractors_test_cookies_numeric");
    let ctx = ExtractorContext::new(CookieStore::new(&tmp), true);
    let got = GenericExtractor::new()
        .fetch_chapter_pages(&format!("http://{addr}/s/abc/p/1/"), &ctx)
        .await
        .unwrap();
    assert!(got.derived_gallery);
    let expect: Vec<String> = (1..=5).map(|k| format!("http://{addr}/img/{k:03}.jpg")).collect();
    assert_eq!(got.pages, expect);
    for k in 3..=5 {
        assert_eq!(count_hits(&log, &format!("/s/abc/p/{k}/")), 0, "không được tải trang đọc {k}");
    }
    assert!(count_hits(&log, "/img/003.jpg [range]") >= 1, "phải kiểm tra trang 3 bằng Range");
    assert!(count_hits(&log, "/img/005.jpg [range]") >= 1, "phải kiểm tra trang cuối bằng Range");
}

#[tokio::test]
async fn gallery_extension_ladder_finds_webp_for_later_pages() {
    let (addr, _log) = spawn_reader_site("ladder").await;
    let tmp = std::env::temp_dir().join("mangadl_extractors_test_cookies_ladder");
    let ctx = ExtractorContext::new(CookieStore::new(&tmp), true);
    let got = GenericExtractor::new()
        .fetch_chapter_pages(&format!("http://{addr}/s/abc/p/1/"), &ctx)
        .await
        .unwrap();
    assert!(got.derived_gallery);
    assert_eq!(got.pages[1], format!("http://{addr}/img/002.jpg"));
    assert_eq!(got.pages[2], format!("http://{addr}/img/003.webp"));
    assert_eq!(got.pages[4], format!("http://{addr}/img/005.webp"));
}

#[tokio::test]
async fn gallery_images_from_embedded_list_even_with_hashed_names() {
    let (addr, log) = spawn_reader_site("embedded").await;
    let tmp = std::env::temp_dir().join("mangadl_extractors_test_cookies_embedded");
    let ctx = ExtractorContext::new(CookieStore::new(&tmp), true);
    let got = GenericExtractor::new()
        .fetch_chapter_pages(&format!("http://{addr}/s/abc/p/1/"), &ctx)
        .await
        .unwrap();
    assert!(got.derived_gallery);
    let expect: Vec<String> = HASHES.iter().map(|h| format!("http://{addr}/cdn/{h}.jpg")).collect();
    assert_eq!(got.pages, expect);
    for k in 3..=5 {
        assert_eq!(count_hits(&log, &format!("/s/abc/p/{k}/")), 0);
    }
}

#[test]
fn numeric_pattern_keeps_padding_prefix_suffix_and_rejects_bad_samples() {
    use mangadl_extractors::candidates::derive_numeric_pattern;
    let v = |s: &str| vec![s.to_string()];
    let p = derive_numeric_pattern(
        &v("https://cdn.test/a/ch12/page_009_hd.jpg"),
        &v("https://cdn.test/a/ch12/page_010_hd.jpg"),
        30,
    )
    .unwrap();
    assert_eq!(p.url_for(3, ".webp"), "https://cdn.test/a/ch12/page_011_hd.webp");
    let q = derive_numeric_pattern(
        &v("https://cdn.test/x/001.jpg"),
        &v("https://cdn.test/x/002.jpg"),
        10,
    )
    .unwrap();
    assert_eq!(q.url_for(10, ".jpg"), "https://cdn.test/x/010.jpg");
    // không tăng đúng 1, tên có hash, hoặc query ký khác nhau → không dựng mẫu
    assert!(derive_numeric_pattern(&v("https://cdn.test/x/1.jpg"), &v("https://cdn.test/x/3.jpg"), 10).is_none());
    assert!(derive_numeric_pattern(&v("https://cdn.test/x/ab12.jpg"), &v("https://cdn.test/x/cd34.jpg"), 10).is_none());
    assert!(derive_numeric_pattern(&v("https://cdn.test/x/1.jpg?sig=a"), &v("https://cdn.test/x/2.jpg?sig=b"), 10).is_none());
}

#[test]
fn embedded_list_from_js_array_data_src_and_rejects_thumbnails() {
    use mangadl_extractors::candidates::extract_embedded_image_list;
    let js = r#"<script>var pages = ["\/u\/a1.jpg", "\/u\/b2.jpg", "\/u\/c3.jpg"];</script>"#;
    let got = extract_embedded_image_list(js, "https://abc.test/r/1/", 3).unwrap();
    assert_eq!(got[1], "https://abc.test/u/b2.jpg");
    assert!(extract_embedded_image_list(js, "https://abc.test/r/1/", 4).is_none());

    let lazy = r#"<img data-src="/u/x1.webp"><img data-src="/u/x2.webp"><img src="data:image/gif;base64,AAA">"#;
    assert_eq!(extract_embedded_image_list(lazy, "https://abc.test/r/", 2).unwrap().len(), 2);

    let thumbs = r#"<script>var t = ["/t/1.jpg","/t/2.jpg","/t/3.jpg"];</script>"#;
    assert!(extract_embedded_image_list(thumbs, "https://abc.test/r/", 3).is_none());

    let json_parse = r#"<script>window._gallery = JSON.parse("{\"images\":[{\"url\":\"/img/p1.jpg\"},{\"url\":\"/img/p2.jpg\"},{\"url\":\"/img/p3.jpg\"}]}");</script>"#;
    let jp = extract_embedded_image_list(json_parse, "https://abc.test/g/1/", 3).unwrap();
    assert_eq!(jp[0], "https://abc.test/img/p1.jpg");
    assert_eq!(jp[2], "https://abc.test/img/p3.jpg");
}

#[tokio::test]
async fn rolling_gallery_defers_later_pages_when_not_derivable() {
    use axum::http::Uri;
    use axum::response::IntoResponse;
    let hits = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let hits_c = hits.clone();
    let app = Router::new().fallback(move |uri: Uri| {
        let hits = hits_c.clone();
        async move {
            let path = uri.path().to_string();
            hits.lock().unwrap().push(path.clone());
            if let Some(rest) = path.strip_prefix("/x/vi/p/") {
                let n: usize = rest.trim_end_matches('/').parse().unwrap_or(1);
                let nav: String = (1..=5)
                    .map(|k| format!(r#"<a href="/x/vi/p/{k}/">{k}</a>"#))
                    .collect();
                let img = format!(r#"<img src="/cdn/{}.jpg">"#, HASHES[n - 1]);
                return AxumHtml(format!("<html><body>{img}{nav}</body></html>")).into_response();
            }
            axum::http::StatusCode::NOT_FOUND.into_response()
        }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let tmp = std::env::temp_dir().join("mangadl_extractors_test_cookies_rolling");
    let ctx = ExtractorContext::new(CookieStore::new(&tmp), true).with_rolling_gallery(true);
    let got = GenericExtractor::new()
        .fetch_chapter_pages(&format!("http://{addr}/x/vi/p/1/"), &ctx)
        .await
        .unwrap();

    assert_eq!(got.reading_mode, "paged");
    assert!(!got.derived_gallery);
    assert_eq!(got.gallery_page_urls.len(), 5);
    assert_eq!(got.pages.len(), 2);
    assert_eq!(got.pages[0], format!("http://{addr}/cdn/{}.jpg", HASHES[0]));
    assert_eq!(got.pages[1], format!("http://{addr}/cdn/{}.jpg", HASHES[1]));
    for k in 3..=5 {
        assert_eq!(count_hits(&hits, &format!("/x/vi/p/{k}/")), 0, "rolling mode must defer page {k}");
    }
}

#[tokio::test]
async fn numeric_pattern_probe_failover_across_observed_hosts() {
    use axum::http::{HeaderMap, StatusCode, Uri, header};
    use axum::response::IntoResponse;

    let cdn1_app = Router::new().fallback(|uri: Uri| async move {
        let p = uri.path();
        if p == "/img/001.jpg" {
            (StatusCode::PARTIAL_CONTENT, [(header::CONTENT_TYPE, "image/jpeg")], vec![0u8]).into_response()
        } else {
            StatusCode::NOT_FOUND.into_response()
        }
    });
    let cdn2_app = Router::new().fallback(|uri: Uri| async move {
        let p = uri.path();
        if matches!(p, "/img/002.jpg" | "/img/003.jpg" | "/img/004.jpg") {
            (StatusCode::PARTIAL_CONTENT, [(header::CONTENT_TYPE, "image/jpeg")], vec![0u8]).into_response()
        } else {
            StatusCode::NOT_FOUND.into_response()
        }
    });
    let l1 = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let c1 = l1.local_addr().unwrap();
    tokio::spawn(async move { let _ = axum::serve(l1, cdn1_app).await; });

    let l2 = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let c2 = l2.local_addr().unwrap();
    tokio::spawn(async move { let _ = axum::serve(l2, cdn2_app).await; });

    let site_app = Router::new().fallback(move |uri: Uri, _h: HeaderMap| async move {
        let nav: String = (1..=4).map(|k| format!(r#"<a href="/g/vi/p/{k}/">{k}</a>"#)).collect();
        let img = if uri.path().ends_with("/1/") {
            format!(r#"<img src="http://{c1}/img/001.jpg">"#)
        } else {
            format!(r#"<img src="http://{c2}/img/002.jpg">"#)
        };
        AxumHtml(format!("<html><body>{img}{nav}</body></html>")).into_response()
    });
    let ls = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let saddr = ls.local_addr().unwrap();
    tokio::spawn(async move { let _ = axum::serve(ls, site_app).await; });

    let tmp = std::env::temp_dir().join("mangadl_extractors_test_cookies_host_failover");
    let ctx = ExtractorContext::new(CookieStore::new(&tmp), true);
    let got = GenericExtractor::new()
        .fetch_chapter_pages(&format!("http://{saddr}/g/vi/p/1/"), &ctx)
        .await
        .unwrap();

    assert!(got.derived_gallery);
    assert_eq!(got.cdn_hosts, vec![c1.to_string(), c2.to_string()]);
    // Page 3 defaulted to c1, returned 404, failed over to observed c2
    assert_eq!(got.pages[2], format!("http://{c2}/img/003.jpg"));
}

#[tokio::test]
async fn convention_archive_url_does_not_trigger_paged_gallery_or_404_storm() {
    use mangadl_core::errors::ErrorCode;
    use mangadl_extractors::is_crowdsec_or_ip_ban;

    let archive_html = r#"
    <html><body>
      <h1>Convention: C106</h1>
      <a href="/convention/c106/">C106</a>
      <a href="/convention/c105/">C105</a>
      <div class="manga-grid">
        <a href="/hentai/item-one/"><img src="https://cdn.example.test/thumb/a.jpg" width="250" height="350"></a>
        <a href="/hentai/item-two/"><img src="https://cdn.example.test/thumb/b.jpg" width="250" height="350"></a>
        <a href="/hentai/item-three/"><img src="https://cdn.example.test/thumb/c.jpg" width="250" height="350"></a>
        <a href="/hentai/item-four/"><img src="https://cdn.example.test/thumb/d.jpg" width="250" height="350"></a>
      </div>
    </body></html>
    "#;
    let doc = Html::parse_document(archive_html);
    assert!(
        detect_paged_gallery(&doc, "https://hentairead.com/convention/c106/").is_none(),
        "archive slug c106 must not be mistaken for a 106-page gallery"
    );
    let cand = extract_image_candidates(archive_html, "https://hentairead.com/convention/c106/");
    assert!(
        cand.pages.is_empty(),
        "clickable series cover grid must not be treated as chapter pages"
    );

    let crowdsec_html = "<html><body><h1>CrowdSec Access Forbidden</h1><p>You are unable to visit the website.</p><!-- cloudflare --></body></html>";
    assert!(is_crowdsec_or_ip_ban(crowdsec_html));
    assert!(!is_cloudflare_challenge(crowdsec_html, 403));

    let app = Router::new()
        .route("/convention/c106/", get(move || async move { AxumHtml(archive_html) }))
        .route("/blocked", get(move || async move { (axum::http::StatusCode::FORBIDDEN, AxumHtml(crowdsec_html)) }));
    let ls = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = ls.local_addr().unwrap();
    tokio::spawn(async move { let _ = axum::serve(ls, app).await; });

    let tmp = std::env::temp_dir().join("mangadl_extractors_test_cookies_c106");
    let ctx = ExtractorContext::new(CookieStore::new(&tmp), true).with_rolling_gallery(true);
    let ext = GenericExtractor::new();
    let meta = ext
        .fetch_metadata(&format!("http://{addr}/convention/c106/"), &ctx)
        .await
        .unwrap();
    assert_eq!(meta.kind, "listing");

    // Ngay cả khi truyền kind_hint="chapter", trang taxonomy /convention/ vẫn phải là listing và không probe /1..N.
    let forced = ext
        .fetch_metadata_with_hint(&format!("http://{addr}/convention/c106/"), &ctx, Some("chapter"))
        .await
        .unwrap();
    assert_eq!(forced.kind, "listing");

    let ch_err = ext
        .fetch_chapter_pages(&format!("http://{addr}/convention/c106/"), &ctx)
        .await
        .unwrap_err();
    assert_eq!(ch_err.code, ErrorCode::NoImages);

    let err = ext
        .fetch_chapter_pages(&format!("http://{addr}/blocked"), &ctx)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Http403);
}

#[test]
fn paged_gallery_next_only_page_one_and_reader_container_priority() {
    use mangadl_extractors::candidates::extract_paged_gallery_candidates;

    let p1_next_only = r#"
    <html><body>
      <div>1 / 4</div>
      <a href="/g/687956/2/"><img src="https://i.example.test/687956/1.jpg"></a>
    </body></html>"#;
    let info = detect_paged_gallery(&Html::parse_document(p1_next_only), "https://nhentai.net/g/687956/1/").unwrap();
    assert_eq!(info.total_pages, 4);
    assert_eq!(info.page_urls[3], "https://nhentai.net/g/687956/4/");

    let reader_vs_sidebar = r#"
    <html><body>
      <div class="sidebar">
        <img src="https://cdn.example.test/ads/promo_big.jpg" width="400" height="600" />
      </div>
      <div id="image-container" class="reading-content">
        <img src="https://cdn.example.test/chapters/p3.webp" />
      </div>
    </body></html>"#;
    let cands = extract_paged_gallery_candidates(reader_vs_sidebar, "https://site.test/read/3/");
    assert_eq!(cands.first().map(String::as_str), Some("https://cdn.example.test/chapters/p3.webp"));
}

#[tokio::test]
async fn suspicious_single_image_escalates_to_browser_backend() {
    use async_trait::async_trait;
    use mangadl_core::errors::AppError;
    use mangadl_extractors::{BrowserBackend, BrowserChapterResult};

    struct MockBrowser;

    #[async_trait]
    impl BrowserBackend for MockBrowser {
        async fn fetch_series_html(&self, url: &str) -> Result<(String, String), AppError> {
            let thumbs = (1..=4)
                .map(|i| format!(r#"<a href="/g/999/{i}/"><img src="/t/{i}.jpg"></a>"#))
                .collect::<String>();
            Ok((format!("<html><body><h1>Gallery</h1><div>4 pages</div>{thumbs}</body></html>"), url.to_string()))
        }

        async fn extract_chapter(&self, url: &str) -> Result<BrowserChapterResult, AppError> {
            Ok(BrowserChapterResult {
                pages: vec![
                    "https://cdn.test/1.jpg".into(),
                    "https://cdn.test/2.jpg".into(),
                    "https://cdn.test/3.jpg".into(),
                    "https://cdn.test/4.jpg".into(),
                ],
                confidence: 0.9,
                reading_mode: "paged".into(),
                title: "Gallery".into(),
                final_url: url.to_string(),
                mode: "mock".into(),
                derived_gallery: false,
                largest_image_url: String::new(),
            })
        }
    }

    let app = Router::new().route(
        "/g/999/",
        get(|| async {
            AxumHtml(r#"<html><body><h1>Gallery</h1><div>24 pages</div><div class="reader"><img src="https://cdn.test/cover.jpg" width="600" height="900"></div></body></html>"#)
        }),
    );
    let ls = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = ls.local_addr().unwrap();
    tokio::spawn(async move { let _ = axum::serve(ls, app).await; });

    let tmp = std::env::temp_dir().join("mangadl_extractors_test_cookies_escalate");
    let ctx = ExtractorContext::new(CookieStore::new(&tmp), true).with_browser(Arc::new(MockBrowser));
    let meta = GenericExtractor::new()
        .fetch_metadata(&format!("http://{addr}/g/999/"), &ctx)
        .await
        .unwrap();
    assert_eq!(meta.kind, "chapter");
    assert_eq!(meta.reading_mode, "paged");
    assert_eq!(meta.image_count, Some(4));
}

#[test]
fn pick_gallery_page_image_returns_none_when_all_candidates_duplicate_baseline() {
    use mangadl_extractors::candidates::pick_gallery_page_image;
    use mangadl_extractors::classifier::{PageKind, classify_html};
    use mangadl_extractors::{BlockOrGate, detect_block_or_gate};

    let baseline = vec![
        vec!["https://cdn.test/banner.jpg".to_string(), "https://cdn.test/cover.jpg".to_string()],
        vec!["https://cdn.test/banner.jpg".to_string(), "https://cdn.test/cover.jpg".to_string()],
    ];
    let page3_all_dup = vec![
        "https://cdn.test/banner.jpg".to_string(),
        "https://cdn.test/cover.jpg".to_string(),
    ];
    assert_eq!(
        pick_gallery_page_image(3, &page3_all_dup, &baseline),
        None,
        "must return None when all candidates match baseline_samples"
    );

    let listing_cls = classify_html(
        r#"<html><body><a href="/tag/action/">Action</a></body></html>"#,
        "https://site.test/tag/action/",
        Some("chapter"),
    );
    assert!(matches!(listing_cls.kind, PageKind::Listing));

    let age_html = "<html><body><h1>Adult Content</h1><p>Are you 18 years or older?</p><button>Yes, I'm 18</button></body></html>";
    assert_eq!(detect_block_or_gate(age_html, 200), Some(BlockOrGate::AgeGate));
}

#[tokio::test]
async fn fetch_gallery_page_image_falls_back_to_browser_when_http_has_only_duplicates() {
    use async_trait::async_trait;
    use mangadl_core::errors::AppError;
    use mangadl_extractors::{BrowserBackend, BrowserChapterResult, fetch_gallery_page_image};

    struct JsPageBrowser;

    #[async_trait]
    impl BrowserBackend for JsPageBrowser {
        async fn fetch_series_html(&self, url: &str) -> Result<(String, String), AppError> {
            Ok((
                r#"<html><body><div class="reader-area"><img src="https://cdn.test/real_page_3.webp" width="800" height="1200"></div></body></html>"#.into(),
                url.to_string(),
            ))
        }

        async fn extract_chapter(&self, url: &str) -> Result<BrowserChapterResult, AppError> {
            Ok(BrowserChapterResult {
                final_url: url.to_string(),
                ..Default::default()
            })
        }
    }

    let app = Router::new().route(
        "/g/js/p/3/",
        get(|| async {
            AxumHtml(r#"<html><body><img src="https://cdn.test/banner.jpg" width="600" height="900"></body></html>"#)
        }),
    );
    let ls = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = ls.local_addr().unwrap();
    tokio::spawn(async move { let _ = axum::serve(ls, app).await; });

    let tmp = std::env::temp_dir().join("mangadl_extractors_test_cookies_js_dup");
    let ctx = ExtractorContext::new(CookieStore::new(&tmp), true).with_browser(Arc::new(JsPageBrowser));
    let baseline = vec![
        vec!["https://cdn.test/banner.jpg".to_string(), "https://cdn.test/1.jpg".to_string()],
        vec!["https://cdn.test/banner.jpg".to_string(), "https://cdn.test/2.jpg".to_string()],
    ];
    let url = format!("http://{addr}/g/js/p/3/");
    let (picked, _) = fetch_gallery_page_image(&url, 3, &url, &baseline, &ctx)
        .await
        .unwrap();
    assert_eq!(picked, "https://cdn.test/real_page_3.webp");
}

#[test]
fn browser_result_from_classification_handles_reader_paged_and_listing() {
    use mangadl_core::errors::ErrorCode;
    use mangadl_extractors::classifier::{
        PageKind, browser_result_from_classification, classify_html,
    };

    let ov_html = r#"
    <html><body>
      <a href="/g/777/1/"><img src="https://t.test/1t.jpg"></a>
      <a href="/g/777/2/"><img src="https://t.test/2t.jpg"></a>
      <a href="/g/777/3/"><img src="https://t.test/3t.jpg"></a>
    </body></html>"#;
    let ov_cls = classify_html(ov_html, "https://site.test/g/777/", None);
    assert!(matches!(ov_cls.kind, PageKind::ReaderPaged { .. }));
    assert!(ov_cls.candidates.pages.is_empty());

    let resolved = browser_result_from_classification(
        ov_cls,
        ov_html,
        "https://site.test/g/777/",
        "Demo".into(),
        "webview2",
        Some((
            vec![
                "https://i.test/1.jpg".into(),
                "https://i.test/2.jpg".into(),
                "https://i.test/3.jpg".into(),
            ],
            true,
        )),
    )
    .unwrap();
    assert_eq!(resolved.reading_mode, "paged");
    assert!(resolved.derived_gallery);
    assert_eq!(resolved.pages.len(), 3);

    let reader_p1 = r#"
    <html><body>
      <div>1 / 3</div>
      <div id="image-container"><img src="https://i.test/galleries/777/a1.jpg" width="800" height="1200"></div>
      <a href="/g/777/2/">Next</a>
      <script>var list = ["https://i.test/galleries/777/a1.jpg","https://i.test/galleries/777/b2.jpg","https://i.test/galleries/777/c3.jpg"];</script>
    </body></html>"#;
    let p1_cls = classify_html(reader_p1, "https://site.test/g/777/1/", None);
    assert!(matches!(p1_cls.kind, PageKind::ReaderPaged { .. }));
    let p1_res = browser_result_from_classification(
        p1_cls,
        reader_p1,
        "https://site.test/g/777/1/",
        "Demo".into(),
        "webview2",
        None,
    )
    .unwrap();
    assert_eq!(p1_res.reading_mode, "paged");
    assert_eq!(p1_res.pages.len(), 3);
    assert_eq!(p1_res.pages[1], "https://i.test/galleries/777/b2.jpg");

    let list_cls = classify_html(
        r#"<html><body><a href="/tag/action/">Action</a></body></html>"#,
        "https://site.test/tag/action/",
        None,
    );
    let err = browser_result_from_classification(
        list_cls,
        "",
        "https://site.test/tag/action/",
        "Tag".into(),
        "webview2",
        None,
    )
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::NoImages);
}

#[test]
fn pick_gallery_page_image_ignores_repeated_banner_at_index_zero_for_baseline_dirs() {
    use mangadl_extractors::candidates::pick_gallery_page_image;

    let baseline = vec![
        vec![
            "https://ads.test/top/repeated_banner.jpg".to_string(),
            "https://img.test/chapter1/hash_aa.webp".to_string(),
        ],
        vec![
            "https://ads.test/top/repeated_banner.jpg".to_string(),
            "https://img.test/chapter1/hash_bb.webp".to_string(),
        ],
    ];
    let p3_candidates = vec![
        "https://ads.test/sidebar/unseen_promo.jpg".to_string(),
        "https://img.test/chapter1/hash_cc.webp".to_string(),
    ];
    let picked = pick_gallery_page_image(3, &p3_candidates, &baseline);
    assert_eq!(
        picked.as_deref(),
        Some("https://img.test/chapter1/hash_cc.webp"),
        "must ignore index-0 repeated banner dir and match unique sample dir"
    );
}


#[test]
fn derive_numeric_pattern_from_sniffed_handles_blob_reader_cdn() {
    use mangadl_extractors::candidates::derive_numeric_pattern_from_sniffed;

    let base = "https://henread.xyz/304841/92140";
    // Thứ tự đến của response không theo số (0002 về trước 0001) và có ảnh rác (logo).
    let sniffed = vec![
        "https://hentairead.com/wp-content/uploads/site-logo.png".to_string(),
        format!("{base}/hr_0002.jpg"),
        format!("{base}/hr_0001.jpg"),
        format!("{base}/hr_0003.jpg"),
        format!("{base}/hr_0004.jpg"),
    ];
    let pat = derive_numeric_pattern_from_sniffed(&sniffed, 24).expect("phải suy ra được mẫu");
    assert_eq!(pat.url_for(1, ".jpg"), format!("{base}/hr_0001.jpg"));
    assert_eq!(pat.url_for(3, ".jpg"), format!("{base}/hr_0003.jpg"));
    assert_eq!(pat.url_for(24, ".jpg"), format!("{base}/hr_0024.jpg"));
}

#[test]
fn derive_numeric_pattern_from_sniffed_requires_consecutive_pair() {
    use mangadl_extractors::candidates::derive_numeric_pattern_from_sniffed;

    let base = "https://henread.xyz/304841/92140";
    let gap = vec![format!("{base}/hr_0001.jpg"), format!("{base}/hr_0003.jpg")];
    assert!(derive_numeric_pattern_from_sniffed(&gap, 24).is_none());
    assert!(derive_numeric_pattern_from_sniffed(&[], 24).is_none());
    // Quá ít trang thì không suy mẫu.
    let two = vec![format!("{base}/hr_0001.jpg"), format!("{base}/hr_0002.jpg")];
    assert!(derive_numeric_pattern_from_sniffed(&two, 2).is_none());
}
