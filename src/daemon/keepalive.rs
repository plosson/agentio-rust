//! Refresh idle profiles on unlock, then wait a full interval after each pass.
//! The network worker only sees a single profile. The event loop retains the
//! passphrase, checks the current vault and commits any replacement.
use super::*;
use crate::{
    lifecycle::{self, Refresh},
    store::Store,
};
use std::{collections::VecDeque, thread::JoinHandle};

fn hours(raw: &str) -> f64 {
    if raw.trim().is_empty() {
        return 168.;
    }
    let Some(value) = raw
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v >= 0.)
    else {
        eprintln!("Ignoring AGENTIO_KEEPALIVE_HOURS={raw:?}: not a number of hours");
        return 168.;
    };
    if value == 0. {
        return 0.;
    }
    let clamped = value.clamp(1., 336.);
    if clamped != value {
        eprintln!("AGENTIO_KEEPALIVE_HOURS={value} is outside 1-336, using {clamped}")
    }
    clamped
}
fn report(json: bool, message: &str) {
    super::log(
        json,
        &format!(
            "{} keepalive {message}",
            chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
        ),
    )
}

#[derive(Default)]
struct Pass {
    queue: VecDeque<(String, String)>,
    refreshed: usize,
    fresh: usize,
    skipped: usize,
    failed: usize,
}
struct Job {
    service: String,
    name: String,
    thread: JoinHandle<Result<Option<(Value, Value, Value)>>>,
}
impl Job {
    fn conflicts(service: &str, name: &str, req: &Request) -> bool {
        let path = req.url().split('?').next().unwrap_or("");
        if path == "/ui/api/status"
            || (path.starts_with("/ui/api/profiles/") && path.ends_with("/status"))
        {
            return true;
        }
        if let Some(path) = path.strip_prefix("/v1/profiles/") {
            let mut fields = path.split('/');
            return fields.next().and_then(|s| decode_name(s).ok()).as_deref() == Some(service)
                && fields.next().and_then(|s| decode_name(s).ok()).as_deref() == Some(name)
                && matches!(req.method().as_str(), "GET" | "POST");
        }
        false
    }
    fn finish(self, home: &Path, path: &Path, password: &str, data: &mut Value) -> Result<bool> {
        let Some((old, next, definition)) = self
            .thread
            .join()
            .map_err(|_| config("Refresh worker stopped"))??
        else {
            return Ok(false);
        };
        let mut store = Store::open_with(home.to_owned(), &Args::default(), Some(password))?;
        let (svc, name) = (&self.service, &self.name);
        if store.path != path
            || store.data["credentials"][svc][name] != old
            || store.data["config"]["mcp"][svc] != definition
            || !crate::google::items(&store.data["config"]["profiles"], svc)
                .iter()
                .any(|e| vault::name(e) == Some(name))
        {
            return Err(config("Profile changed during refresh"));
        }
        store.data["credentials"][svc][name] = next;
        store.save()?;
        *data = store.data;
        Ok(true)
    }
}

#[derive(Default)]
pub(super) struct Keepalive {
    next: Option<Instant>,
    gap: Duration,
    pass: Option<Pass>,
    job: Option<Job>,
    unlocked: bool,
}

impl Keepalive {
    pub fn conflicts(&self, req: &Request) -> bool {
        self.job
            .as_ref()
            .is_some_and(|job| Job::conflicts(&job.service, &job.name, req))
    }
    pub fn interval(&self, normal: Duration) -> Duration {
        if self.pass.is_some() {
            normal.min(Duration::from_millis(40))
        } else if let Some(next) = self.next {
            normal.min(next.saturating_duration_since(Instant::now()))
        } else {
            normal
        }
    }
    pub fn poll(
        &mut self,
        state: &mut State,
        home: &Path,
        path: &Path,
        request: Option<&Request>,
    ) -> bool {
        let (Some(data), Some(password)) = (state.data.as_mut(), state.admin.password()) else {
            // A detached worker cannot write the vault or start the next job.
            *self = Self::default();
            return false;
        };
        if !self.unlocked {
            self.unlocked = true;
            let h = hours(&env::var("AGENTIO_KEEPALIVE_HOURS").unwrap_or_default());
            if h == 0. {
                super::log(
                    state.json,
                    "Token keepalive is off (AGENTIO_KEEPALIVE_HOURS=0)",
                )
            } else {
                super::log(state.json, &format!("Token keepalive every {h}h"));
                self.gap = Duration::from_secs_f64(h * 3600.);
                self.next = Some(Instant::now());
            }
        }
        if self.next.is_some_and(|t| t <= Instant::now()) {
            self.next = None;
            let mut pass = Pass::default();
            for (svc, entries) in data["config"]["profiles"].as_object().into_iter().flatten() {
                for name in entries
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(vault::name)
                {
                    pass.queue.push_back((svc.clone(), name.to_owned()));
                }
            }
            self.pass = Some(pass);
        }
        let Some(pass) = &mut self.pass else {
            return false;
        };
        let mut changed = false;
        if let Some(job) = self.job.take() {
            if !job.thread.is_finished() {
                self.job = Some(job);
                return false;
            }
            let profile = format!("{}/{}", job.service, job.name);
            match job.finish(home, path, password, data) {
                Ok(true) => {
                    pass.refreshed += 1;
                    changed = true
                }
                Ok(false) => pass.fresh += 1,
                Err(e) => {
                    pass.failed += 1;
                    report(
                        state.json,
                        &format!("profile={profile} outcome=failed reason={}", e.0),
                    )
                }
            }
        }
        while let Some((svc, id)) = pass.queue.pop_front() {
            let c = &data["credentials"][&svc][&id];
            if c.is_null() {
                pass.skipped += 1;
                continue;
            }
            let def = &data["config"]["mcp"][&svc];
            let spec = &state.extensions["external"][&svc];
            if !spec["spec"]["profile"]["refresh"].is_array()
                && !def.is_object()
                && crate::plugins::lookup(&svc)
                    .and_then(|p| p.refresh)
                    .is_none()
            {
                pass.fresh += 1;
                continue;
            }
            // Let an ordinary credential request run first, then re-read the
            // profile next tick. Never exchange the same rotating token twice.
            if request.is_some_and(|r| Job::conflicts(&svc, &id, r)) {
                pass.queue.push_front((svc, id));
                return changed;
            }
            let old = c.clone();
            let definition = def.clone();
            let cat = if spec.is_object() {
                json!({"external":{(&svc):spec}})
            } else {
                Value::Null
            };
            let (service, name) = (svc.clone(), id.clone());
            let thread = std::thread::spawn(move || {
                let next = lifecycle::exchange(
                    &svc,
                    &id,
                    &old,
                    definition.is_object(),
                    &cat,
                    Refresh::Hub,
                )?;
                Ok(next.map(|updated| (old, updated, definition)))
            });
            self.job = Some(Job {
                service,
                name,
                thread,
            });
            return changed;
        }
        report(
            state.json,
            &format!(
                "outcome=pass refreshed={} fresh={} skipped={} failed={}",
                pass.refreshed, pass.fresh, pass.skipped, pass.failed
            ),
        );
        self.pass = None;
        self.next = Some(Instant::now() + self.gap);
        changed
    }
}

#[test]
fn interval_limits() {
    for (raw, expected) in [
        ("", 168.),
        (" ", 168.),
        ("0", 0.),
        ("0.5", 1.),
        ("24.25", 24.25),
        ("-3", 168.),
        ("NaN", 168.),
        ("inf", 168.),
        ("336", 336.),
        ("20000", 336.),
    ] {
        assert_eq!(hours(raw), expected)
    }
}
