use super::Request;
use crate::cli::{Error, Result};
use std::{
    collections::{HashMap, VecDeque},
    net::Ipv6Addr,
    sync::Arc,
    time::{Duration, Instant},
};

const WINDOW: Duration = Duration::from_secs(60);
const CAPACITY: usize = 1000;

#[derive(Default)]
pub(super) struct Limits {
    hits: HashMap<Arc<str>, (Instant, u64)>,
    // The Bun map evicts in window creation order, even when timestamps tie.
    windows: VecDeque<Arc<str>>,
}

impl Limits {
    pub fn allow(&mut self, key: &str, limit: u64) -> bool {
        self.hit(key, limit, Instant::now())
    }

    fn hit(&mut self, key: &str, limit: u64, now: Instant) -> bool {
        if limit == 0 {
            return true;
        }
        if let Some((start, hits)) = self.hits.get_mut(key)
            && now.duration_since(*start) < WINDOW
        {
            *hits = hits.saturating_add(1);
            return *hits <= limit;
        }
        // Every window has the same length and the clock is monotonic. An
        // expired key can only occur in this prefix, so renewing it never
        // leaves a stale queue entry that could evict its new window.
        while let Some(oldest) = self.windows.front() {
            if self.hits.len() < CAPACITY && now.duration_since(self.hits[oldest].0) < WINDOW {
                break;
            }
            self.hits.remove(oldest);
            self.windows.pop_front();
        }
        let key: Arc<str> = key.into();
        self.windows.push_back(key.clone());
        self.hits.insert(key, (now, 1));
        true
    }

    pub fn check(&mut self, req: &Request, limit: u64, message: &str) -> Result<()> {
        self.allow(&client(req), limit)
            .then_some(())
            .ok_or_else(|| Error("RATE_LIMITED", message.into()))
    }

    // Charge queued checks at admission so a burst cannot overrun the
    // shared budget. Never refund a reservation into a later window.
    pub fn reserve_guess(&mut self) -> Result<Instant> {
        if !self.allow("*", 10) {
            return Err(Error("RATE_LIMITED","Too many wrong passphrases on this hub, try again in a minute\nSuggestion: Sign in with a passkey, which this limit does not block".into()));
        }
        Ok(self.hits["*"].0)
    }
    pub fn refund_guess(&mut self, window: Instant) {
        if let Some((start, hits)) = self.hits.get_mut("*")
            && *start == window
        {
            *hits -= 1;
        }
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
    bucket(&req.peer().ip().to_string())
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
    fn late_password_refund_does_not_affect_a_new_window() {
        let mut limits = Limits::default();
        let original = limits.reserve_guess().unwrap();
        assert!(limits.hit("*", 10, original + WINDOW));
        limits.refund_guess(original);
        assert_eq!(limits.hits["*"].1, 1);
        limits.refund_guess(original + WINDOW);
        assert_eq!(limits.hits["*"].1, 0);
    }

    #[test]
    fn oldest_window_is_evicted_even_when_start_times_tie() {
        let now = Instant::now();
        let mut limits = Limits::default();
        for n in 0..CAPACITY {
            assert!(limits.hit(&n.to_string(), 1, now));
        }
        assert!(!limits.hit("0", 1, now));
        assert!(limits.hit("new", 1, now));
        assert!(!limits.hit("1", 1, now));
        assert!(limits.hit("0", 1, now));
        assert!(limits.hit("1", 1, now));
        assert!(limits.hit("2", 1, now + WINDOW));
        assert!(!limits.hit("2", 1, now + WINDOW));
        assert_eq!(limits.windows.len(), 1);
        assert_eq!(limits.hits.len(), 1);
    }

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
        assert_eq!(limits.hits.len(), CAPACITY);
    }
}
