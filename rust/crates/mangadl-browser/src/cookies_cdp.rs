use chromiumoxide::cdp::browser_protocol::network::{
    Cookie, CookieParam, CookieSameSite, DeleteCookiesParams, TimeSinceEpoch,
};
use mangadl_cookies::{CookieEntry, normalize_domain};

pub fn canonical_domain(domain_or_url: &str) -> String {
    normalize_domain(domain_or_url)
        .map(|d| d.strip_prefix("www.").unwrap_or(&d).to_string())
        .unwrap_or_else(|_| "default".to_string())
}

pub fn domain_matches_cookie(cookie_domain: &str, target_domain: &str) -> bool {
    let cd = cookie_domain.trim().trim_start_matches('.').to_ascii_lowercase();
    let td = target_domain.trim().trim_start_matches('.').to_ascii_lowercase();
    if cd.is_empty() || td.is_empty() {
        return false;
    }
    cd == td || td.ends_with(&format!(".{cd}")) || cd.ends_with(&format!(".{td}"))
}

pub fn to_cdp_cookie_params(entries: &[CookieEntry], domain: &str) -> Vec<CookieParam> {
    let clean = canonical_domain(domain);
    entries
        .iter()
        .filter(|c| !c.name.is_empty())
        .map(|c| {
            let mut param = CookieParam::new(c.name.clone(), c.value.clone());
            let dom = if c.domain.trim().is_empty() {
                format!(".{clean}")
            } else {
                c.domain.clone()
            };
            param.domain = Some(dom);
            param.path = Some(if c.path.is_empty() {
                "/".to_string()
            } else {
                c.path.clone()
            });
            param.http_only = Some(c.http_only);
            param.secure = Some(c.secure);
            if let Some(exp) = c.expires
                && exp > 0.0
            {
                param.expires = Some(TimeSinceEpoch::new(exp));
            }
            if let Some(ss) = c.same_site.as_deref() {
                match ss.to_ascii_lowercase().as_str() {
                    "strict" => param.same_site = Some(CookieSameSite::Strict),
                    "lax" => param.same_site = Some(CookieSameSite::Lax),
                    "none" | "no_restriction" => {
                        param.same_site = Some(CookieSameSite::None);
                        param.secure = Some(true);
                    }
                    _ => {}
                }
            }
            param
        })
        .collect()
}

pub fn from_cdp_cookies(cookies: Vec<Cookie>) -> Vec<CookieEntry> {
    cookies
        .into_iter()
        .filter(|c| !c.name.is_empty())
        .map(|c| {
            let same_site = c.same_site.map(|ss| match ss {
                CookieSameSite::Strict => "Strict".to_string(),
                CookieSameSite::Lax => "Lax".to_string(),
                CookieSameSite::None => "None".to_string(),
            });
            let expires = if c.expires > 0.0 {
                Some(c.expires)
            } else {
                None
            };
            CookieEntry {
                name: c.name,
                value: c.value,
                domain: c.domain,
                path: c.path,
                http_only: c.http_only,
                secure: c.secure,
                expires,
                same_site,
            }
        })
        .collect()
}

pub fn build_delete_cookie_params(cookies: &[Cookie], target_domain: &str) -> Vec<DeleteCookiesParams> {
    cookies
        .iter()
        .filter(|c| domain_matches_cookie(&c.domain, target_domain))
        .map(|c| {
            DeleteCookiesParams::builder()
                .name(c.name.clone())
                .domain(c.domain.clone())
                .path(c.path.clone())
                .build()
                .expect("valid DeleteCookiesParams")
        })
        .collect()
}
