use chrono::{DateTime, Utc};
use rand::Rng;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Notify;
use tokio::time::Instant;
use url::Url;

/// Extract normalized `host[:port]` key from a URL so different ports/subdomains
/// track independent rate-limit state.
pub fn host_port_key(url: &str) -> String {
    let Ok(parsed) = Url::parse(url) else {
        return "default".to_string();
    };
    let Some(h) = parsed.host_str() else {
        return "default".to_string();
    };
    let mut host = h.to_ascii_lowercase();
    if let Some(stripped) = host.strip_prefix("www.") {
        host = stripped.to_string();
    }
    match parsed.port() {
        Some(p) => format!("{host}:{p}"),
        None => host,
    }
}

/// Parse an HTTP `Retry-After` header value (delta seconds or HTTP-date) into seconds.
pub fn parse_retry_after(val: Option<&str>) -> Option<f64> {
    let raw = val?.trim();
    if raw.is_empty() {
        return None;
    }
    if let Ok(secs) = raw.parse::<f64>() {
        return Some(secs.max(0.0));
    }
    if let Ok(sys_t) = httpdate::parse_http_date(raw) {
        let dt: DateTime<Utc> = sys_t.into();
        let delta = (dt - Utc::now()).num_milliseconds() as f64 / 1000.0;
        return Some(delta.max(0.0));
    }
    None
}

#[derive(Debug)]
struct HostInner {
    base_limit: usize,
    current_limit: usize,
    in_flight: usize,
    cooldown_until: Option<Instant>,
    consecutive_ok: usize,
    consecutive_429: usize,
}

#[derive(Debug)]
struct HostEntry {
    state: Mutex<HostInner>,
    notify: Notify,
}

/// RAII permit for an in-flight request against a host.
#[derive(Debug)]
pub struct HostPermit {
    entry: Arc<HostEntry>,
}

impl Drop for HostPermit {
    fn drop(&mut self) {
        {
            let mut g = self.entry.state.lock().unwrap_or_else(|e| e.into_inner());
            g.in_flight = g.in_flight.saturating_sub(1);
        }
        self.entry.notify.notify_waiters();
    }
}

/// Shared adaptive per-host rate limiter (AIMD concurrency + shared 429 cooldown).
#[derive(Debug, Clone, Default)]
pub struct AdaptiveHostLimiter {
    hosts: Arc<Mutex<HashMap<String, Arc<HostEntry>>>>,
}

impl AdaptiveHostLimiter {
    pub fn new() -> Self {
        Self::default()
    }

    fn normalize_host(host: &str) -> String {
        let trimmed = host.trim().to_ascii_lowercase();
        if trimmed.is_empty() {
            "default".to_string()
        } else {
            trimmed
        }
    }

    fn get_or_create(&self, host: &str, base_limit: usize) -> Arc<HostEntry> {
        let key = Self::normalize_host(host);
        let safe_base = base_limit.max(1);
        let mut map = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(key)
            .or_insert_with(|| {
                Arc::new(HostEntry {
                    state: Mutex::new(HostInner {
                        base_limit: safe_base,
                        current_limit: safe_base,
                        in_flight: 0,
                        cooldown_until: None,
                        consecutive_ok: 0,
                        consecutive_429: 0,
                    }),
                    notify: Notify::new(),
                })
            })
            .clone()
    }

    /// Acquire a concurrency slot for `host`, waiting for any host-wide cooldown first.
    pub async fn acquire(&self, host: &str, base_limit: usize) -> HostPermit {
        let entry = self.get_or_create(host, base_limit);
        let safe_base = base_limit.max(1);

        loop {
            let notified = entry.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();

            let sleep_until_deadline = {
                let mut g = entry.state.lock().unwrap_or_else(|e| e.into_inner());
                if g.base_limit != safe_base {
                    let was_full = g.current_limit >= g.base_limit;
                    g.base_limit = safe_base;
                    if was_full {
                        g.current_limit = safe_base;
                    } else {
                        g.current_limit = g.current_limit.clamp(1, safe_base);
                    }
                }
                let now = Instant::now();
                if let Some(until) = g.cooldown_until {
                    if until > now {
                        Some(until)
                    } else {
                        g.cooldown_until = None;
                        if g.in_flight < g.current_limit {
                            g.in_flight += 1;
                            return HostPermit { entry: Arc::clone(&entry) };
                        }
                        None
                    }
                } else if g.in_flight < g.current_limit {
                    g.in_flight += 1;
                    return HostPermit { entry: Arc::clone(&entry) };
                } else {
                    None
                }
            };

            if let Some(until) = sleep_until_deadline {
                tokio::time::sleep_until(until).await;
            } else {
                notified.await;
            }
        }
    }

    /// Record an HTTP 429 response for `host`: pause all requests to this host and halve concurrency.
    /// Returns the applied cooldown duration.
    pub fn report_429(&self, host: &str, retry_after_secs: Option<f64>) -> Duration {
        let entry = self.get_or_create(host, 2);
        let pause_secs = {
            let mut g = entry.state.lock().unwrap_or_else(|e| e.into_inner());
            let backoff = match retry_after_secs {
                Some(ra) => ra.clamp(0.5, 120.0),
                None => {
                    let exp = (2.0_f64 * 2.0_f64.powi(g.consecutive_429.min(4) as i32)).min(60.0);
                    let jitter = rand::thread_rng().gen_range(0.0..0.75);
                    exp + jitter
                }
            };
            let dur = Duration::from_secs_f64(backoff);
            let target = Instant::now() + dur;
            g.cooldown_until = Some(match g.cooldown_until {
                Some(prev) if prev > target => prev,
                _ => target,
            });
            g.current_limit = (g.current_limit / 2).max(1);
            g.consecutive_ok = 0;
            g.consecutive_429 = g.consecutive_429.saturating_add(1);
            dur
        };
        entry.notify.notify_waiters();
        pause_secs
    }

    /// Record a successful response for `host`: recover concurrency gradually after consecutive successes.
    pub fn report_success(&self, host: &str) {
        let key = Self::normalize_host(host);
        let entry = {
            let map = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
            map.get(&key).cloned()
        };
        let Some(entry) = entry else {
            return;
        };
        let increased = {
            let mut g = entry.state.lock().unwrap_or_else(|e| e.into_inner());
            g.consecutive_429 = 0;
            g.consecutive_ok = g.consecutive_ok.saturating_add(1);
            let threshold = (g.current_limit * 2).max(3);
            if g.current_limit < g.base_limit && g.consecutive_ok >= threshold {
                g.current_limit += 1;
                g.consecutive_ok = 0;
                true
            } else {
                false
            }
        };
        if increased {
            entry.notify.notify_waiters();
        }
    }

    /// Return `(current_limit, base_limit, in_flight, in_cooldown)` for diagnostics and testing.
    pub fn snapshot(&self, host: &str) -> Option<(usize, usize, usize, bool)> {
        let key = Self::normalize_host(host);
        let entry = {
            let map = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
            map.get(&key).cloned()
        }?;
        let g = entry.state.lock().unwrap_or_else(|e| e.into_inner());
        let in_cd = g.cooldown_until.is_some_and(|u| u > Instant::now());
        Some((g.current_limit, g.base_limit, g.in_flight, in_cd))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_retry_after_handles_seconds_and_invalid() {
        assert_eq!(parse_retry_after(Some("12")), Some(12.0));
        assert_eq!(parse_retry_after(Some(" 3.5 ")), Some(3.5));
        assert_eq!(parse_retry_after(Some("-2")), Some(0.0));
        assert_eq!(parse_retry_after(Some("")), None);
        assert_eq!(parse_retry_after(None), None);
        assert_eq!(parse_retry_after(Some("not-a-date")), None);
    }

    #[tokio::test]
    async fn adaptive_limiter_halves_on_429_and_recovers_on_success() {
        let limiter = AdaptiveHostLimiter::new();
        {
            let _p = limiter.acquire("cdn.example.test", 8).await;
            assert_eq!(limiter.snapshot("cdn.example.test"), Some((8, 8, 1, false)));
        }
        let dur = limiter.report_429("cdn.example.test", Some(0.05));
        assert!(dur >= Duration::from_millis(45));
        let snap = limiter.snapshot("cdn.example.test").unwrap();
        assert_eq!(snap.0, 4); // halved from 8 -> 4
        assert!(snap.3); // cooldown active

        // Waiting to acquire respects cooldown
        let start = Instant::now();
        let _p2 = limiter.acquire("cdn.example.test", 8).await;
        assert!(start.elapsed() >= Duration::from_millis(40));
        drop(_p2);

        // Consecutive successes gradually restore limit from 4 -> 5
        for _ in 0..8 {
            limiter.report_success("cdn.example.test");
        }
        let snap2 = limiter.snapshot("cdn.example.test").unwrap();
        assert_eq!(snap2.0, 5);
    }
}
