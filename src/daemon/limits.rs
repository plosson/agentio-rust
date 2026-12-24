use crate::cli::{Error, Result};
use std::{
    collections::HashMap,
    net::Ipv6Addr,
    time::{Duration, Instant},
};
use tiny_http::Request;

const WINDOW: Duration = Duration::from_secs(60);
const CAPACITY: usize = 1000;

#[derive(Default)]
pub(super) struct Limits(HashMap<String, (Instant, u64)>);

impl Limits {
    pub fn allow(&mut self, key: &str, limit: u64) -> bool {
        self.hit(key, limit, Instant::now())
    }

    fn hit(&mut self, key: &str, limit: u64, now: Instant) -> bool {
        if limit == 0 {
            return true;
        }
        if let Some((start, hits)) = self.0.get_mut(key) {
            if now.duration_since(*start) >= WINDOW {
                *start = now;
                *hits = 0;
            }
            *hits = hits.saturating_add(1);
            return *hits <= limit;
        }
        if self.0.len() >= CAPACITY
            && let Some(oldest) = self
                .0
                .iter()
                .min_by_key(|(_, v)| v.0)
                .map(|(k, _)| k.clone())
        {
            self.0.remove(&oldest);
        }
        self.0.insert(key.to_owned(), (now, 1));
        true
    }

    pub fn check(&mut self, req: &Request, limit: u64, message: &str) -> Result<()> {
        self.allow(&client(req), limit)
            .then_some(())
            .ok_or_else(|| Error("RATE_LIMITED", message.into()))
    }

    // Only failed passphrase verification consumes the shared hub budget.
    pub fn verify<T>(&mut self, check: impl FnOnce() -> Result<T>) -> Result<T> {
        if !self.allow("*", 10) {
            return Err(Error(
                "RATE_LIMITED",
                "Too many wrong passphrases on this hub, try again in a minute\nSuggestion: Sign in with a passkey, which this limit does not block".into(),
            ));
        }
        let result = check();
        if !matches!(result, Err(Error("AUTH_FAILED", _)))
            && let Some((_, count)) = self.0.get_mut("*")
        {
            *count -= 1;
        }
        result
    }
}

pub(super) fn client(req: &Request) -> String {
    // Only a configured proxy can supply the client address. Use its last hop.
    if let Ok(header) = std::env::var("AGENTIO_TRUSTED_IP_HEADER")
        && !header.trim().is_empty()
        && let Some(ip) = req
            .headers()
            .iter()
            .rev()
            .filter(|h| {
                h.field
                    .as_str()
                    .as_str()
                    .eq_ignore_ascii_case(header.trim())
            })
            .flat_map(|h| h.value.as_str().rsplit(','))
            .map(str::trim)
            .find(|s| !s.is_empty())
    {
        return bucket(ip);
    }
    req.remote_addr()
        .map(|a| bucket(&a.ip().to_string()))
        .unwrap_or_else(|| "unknown".into())
}
fn bucket(ip: &str) -> String {
    let bare = ip
        .trim_start_matches('[')
        .trim_end_matches(']')
        .split('%')
        .next()
        .unwrap_or("");
    let Ok(addr) = bare.parse::<Ipv6Addr>() else {
        return ip.into();
    };
    if let Some(v4) = addr.to_ipv4_mapped() {
        return v4.to_string();
    }
    let [a, b, c, d, ..] = addr.segments();
    format!("{a:x}:{b:x}:{c:x}:{d:x}::/64")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn addresses_and_windows() {
        assert_eq!(bucket("[fe80::2%eth0]"), "fe80:0:0:0::/64");
        assert_eq!(bucket("::ffff:192.0.2.1"), "192.0.2.1");
        let mut limits = Limits::default();
        let now = Instant::now();
        assert!(limits.hit("one", 0, now));
        assert!(limits.hit("one", 1, now));
        assert!(!limits.hit("one", 1, now + Duration::from_secs(59)));
        assert!(limits.hit("two", 1, now));
        assert!(limits.hit("one", 1, now + WINDOW));
        for n in 0..1100 {
            limits.hit(&n.to_string(), 1, now + WINDOW);
        }
        assert_eq!(limits.0.len(), CAPACITY);
    }
}
