use chromiumoxide::cdp::browser_protocol::network::{Cookie, CookieSameSite};
use mangadl_browser::cookies_cdp::{
    build_delete_cookie_params, canonical_domain, domain_matches_cookie, from_cdp_cookies,
    to_cdp_cookie_params,
};
use mangadl_browser::discovery::{derive_chrome_ua, find_all_chromium_binaries};
use mangadl_browser::pool::has_cloudflare_marker;
use mangadl_browser::{CdpPool, order_intercepted_urls};
use mangadl_cookies::{CookieEntry, CookieStore};
use mangadl_core::AppPaths;
use serde_json::json;

#[test]
fn cdp_cookie_conversion_and_domain_filter() {
    assert_eq!(canonical_domain("https://www.Example.Test/a"), "example.test");
    assert!(domain_matches_cookie(".example.test", "example.test"));
    assert!(!domain_matches_cookie(".other.test", "example.test"));

    let entries = vec![CookieEntry {
        name: "cf_clearance".into(),
        value: "tok".into(),
        domain: "".into(),
        path: "".into(),
        http_only: true,
        secure: true,
        expires: Some(1893456000.0),
        same_site: Some("none".into()),
    }];
    let params = to_cdp_cookie_params(&entries, "example.test");
    assert_eq!(params.len(), 1);
    assert_eq!(params[0].domain.as_deref(), Some(".example.test"));
    assert_eq!(params[0].same_site, Some(CookieSameSite::None));

    let fake_cdp_cookies: Vec<Cookie> = serde_json::from_value(json!([
        {
            "name": "cf_clearance",
            "value": "abc",
            "domain": ".example.test",
            "path": "/",
            "expires": 0.0,
            "size": 0,
            "httpOnly": true,
            "secure": true,
            "session": false,
            "priority": "Medium",
            "sameParty": false,
            "sourceScheme": "Secure",
            "sourcePort": 443
        },
        {
            "name": "keep",
            "value": "xyz",
            "domain": ".unrelated.org",
            "path": "/",
            "expires": 0.0,
            "size": 0,
            "httpOnly": false,
            "secure": false,
            "session": false,
            "priority": "Medium",
            "sameParty": false,
            "sourceScheme": "Secure",
            "sourcePort": 443
        }
    ]))
    .unwrap();
    let dels = build_delete_cookie_params(&fake_cdp_cookies, "example.test");
    assert_eq!(dels.len(), 1);
    assert_eq!(dels[0].name, "cf_clearance");

    let converted = from_cdp_cookies(fake_cdp_cookies);
    assert_eq!(converted.len(), 2);
}

#[test]
fn discovery_ua_cf_markers_and_intercept_ordering() {
    let ua = derive_chrome_ua(Some("Chrome/134.0.6998.89"));
    assert!(ua.contains("Chrome/134.0.0.0"));

    assert!(has_cloudflare_marker("<html><title>Just a moment...</title></html>", "Just a moment...", "https://a.test"));
    assert!(has_cloudflare_marker("<html>ok</html>", "ok", "https://a.test/?__cf_chl_tk=1"));
    assert!(!has_cloudflare_marker(&"x".repeat(600), "Chapter 1", "https://a.test/ch1"));

    let ordered = order_intercepted_urls(&[
        "https://cdn.test/003.jpg".into(),
        "https://cdn.test/001.jpg".into(),
        "https://cdn.test/002.jpg".into(),
        "https://cdn.test/002.jpg".into(),
    ]);
    assert_eq!(
        ordered,
        vec![
            "https://cdn.test/001.jpg",
            "https://cdn.test/002.jpg",
            "https://cdn.test/003.jpg",
        ]
    );

    let _ = find_all_chromium_binaries();

    let tmp = std::env::temp_dir().join("mangadl_browser_pool_test");
    let mut paths = AppPaths::from_env();
    paths.data_dir = tmp.clone();
    let pool = CdpPool::new(paths, CookieStore::new(tmp.join("cookies")), 2);
    assert!(!pool.cancel_interactive_verification());
}

#[test]
fn has_cloudflare_marker_ignores_jsd_script_on_normal_page() {
    let html = format!(
        "<html><head><title>Gallery</title></head><body>{}<script src=\"/cdn-cgi/challenge-platform/scripts/jsd/main.js\"></script></body></html>",
        "x".repeat(600)
    );
    assert!(!has_cloudflare_marker(&html, "Gallery", "https://a.test/g/1"));
}
