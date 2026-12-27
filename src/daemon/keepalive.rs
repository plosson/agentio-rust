//! Refresh idle profiles on unlock, then wait a full interval after each pass.
//! The network worker only sees a single profile. The event loop retains the
//! passphrase, checks the current vault and commits any replacement.
use super::refresh::{Failure, Job};
use super::*;
use std::collections::VecDeque;

fn hours(raw: &str, json: bool) -> f64 {
    if raw.trim_matches(crate::cli::js_space).is_empty() {
        return 168.;
    }
    let Some(value) = crate::cli::numeric_option(raw).filter(|v| v.is_finite() && *v >= 0.) else {
        super::log(
            json,
            &format!(r#"Ignoring AGENTIO_KEEPALIVE_HOURS="{raw}": not a number of hours"#),
        );
        return 168.;
    };
    if value == 0. {
        return 0.;
    }
    let clamped = value.clamp(1., 336.);
    if clamped != value {
        super::log(
            json,
            &format!(
                "AGENTIO_KEEPALIVE_HOURS={} is outside 1-336, using {clamped}",
                crate::cli::decimal_string(value)
            ),
        )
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
    queue: VecDeque<(String, Option<Value>)>,
    refreshed: usize,
    fresh: usize,
    skipped: usize,
    failed: usize,
}
impl Pass {
    fn start(data: &Value, order: &Value) -> Self {
        // Snapshot eligibility without retaining the grants. Re-read the actual
        // credentials when a job starts, after any earlier exchange commits.
        let mut pass = Self::default();
        if let Some(profiles) = data["config"]["profiles"].as_object() {
            for svc in vault::service_order(profiles, order) {
                for entry in profiles[svc].as_array().into_iter().flatten() {
                    let name = vault::profile_label(entry);
                    if vault::has_stored(data, svc, &name) {
                        pass.queue
                            .push_back((svc.clone(), vault::name_value(entry).cloned()));
                    } else {
                        pass.skipped += 1;
                    }
                }
            }
        }
        pass
    }

    fn failure(&mut self, json: bool, profile: &str, reason: &str) {
        self.failed += 1;
        report(
            json,
            &format!("profile={profile} outcome=failed reason={reason}"),
        );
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
    pub fn busy(&self, svc: &str, id: &str) -> bool {
        self.job
            .as_ref()
            .is_some_and(|job| job.service == svc && job.name == id)
    }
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
            let h = hours(
                &env::var("AGENTIO_KEEPALIVE_HOURS").unwrap_or_default(),
                state.json,
            );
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
            if let Err(error) = vault::check_profile_refs(data) {
                report(
                    state.json,
                    &format!("outcome=aborted reason={}", error.message()),
                );
                self.next = Some(Instant::now() + self.gap);
                return false;
            }
            self.next = None;
            self.pass = Some(Pass::start(data, &state.extensions["services"]));
        }
        let Some(pass) = &mut self.pass else {
            return false;
        };
        let mut changed = false;
        if let Some(mut job) = self.job.take() {
            job.advance(data, &state.extensions, state.json);
            if !job.ready(VaultRef { home, path }, password) {
                self.job = Some(job);
                return false;
            }
            let profile = format!("{}/{}", job.service, job.name);
            match job.finish(data) {
                Ok(true) => {
                    pass.refreshed += 1;
                    changed = true
                }
                Ok(false) => pass.fresh += 1,
                // A plain plugin exception has no CLI code. Report the
                // redacted service message, never an internal vault error.
                Err(Failure::Service(e))
                    if matches!(e.0, "UNKNOWN_ERROR" | "PLUGIN_THROWN_VALUE") =>
                {
                    let reason = e.message().replace(['\r', '\n'], " ");
                    pass.failure(state.json, &profile, &reason);
                }
                Err(e) => pass.failure(state.json, &profile, e.into_error().0),
            }
        }
        while let Some((svc, selected)) = pass.queue.pop_front() {
            let id = vault::name_label(selected.as_ref());
            if !vault::has_stored(data, &svc, &id) {
                pass.failure(state.json, &format!("{svc}/{id}"), "AUTH_FAILED");
                continue;
            }
            if !Job::supported(&svc, data, &state.extensions) {
                pass.fresh += 1;
                continue;
            }
            // Let an ordinary credential request run first, then re-read the
            // profile next tick. Never exchange the same rotating token twice.
            if state.refresh.busy(&svc, &id)
                || state.checks.busy(&svc, &id)
                || request.is_some_and(|r| Job::conflicts(&svc, &id, r))
            {
                pass.queue.push_front((svc, selected));
                return changed;
            }
            let profile = format!("{svc}/{id}");
            match Job::start_with(
                home,
                svc,
                selected,
                crate::lifecycle::Refresh::Hub,
                state.admin.runtime.clone(),
            ) {
                Ok(job) => self.job = Some(job),
                Err(e) => {
                    pass.failure(state.json, &profile, e.0);
                    continue;
                }
            }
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
        ("0x0", 0.),
        (" 0X18 ", 24.),
        ("0b10", 2.),
        ("\u{feff}2\u{feff}", 2.),
        ("\u{85}2", 168.),
        ("0o10", 8.),
        ("0.5", 1.),
        ("24.25", 24.25),
        ("-3", 168.),
        ("NaN", 168.),
        ("inf", 168.),
        ("336", 336.),
        ("20000", 336.),
    ] {
        assert_eq!(hours(raw, false), expected)
    }
}
