//! Dashboard reports preserve CLI profile order, but never hold the vault
//! writer lock while a plugin or session worker is answering.
use super::*;
use crate::{lifecycle::Refresh, status};
use std::{
    collections::VecDeque,
    sync::mpsc::{Receiver, TryRecvError},
    thread::JoinHandle,
};

enum Step {
    Start,
    Exchange(refresh::Job, Option<(Value, Value, Value)>),
    Validate(JoinHandle<(Value, Value, Result<Value>)>, bool),
    Session(Receiver<Result<Value>>),
}

pub(super) struct Report {
    sid: String,
    report: Value,
    single: Option<String>,
    rows: VecDeque<(String, String, usize)>,
    step: Step,
}

impl Report {
    pub fn new(
        sid: String,
        data: &Value,
        cat: &Value,
        test: bool,
        only: Option<(&str, &str)>,
    ) -> Result<Self> {
        vault::check_profile_refs(data)?;
        let profiles = data["config"]["profiles"]
            .as_object()
            .ok_or_else(|| config("Malformed profiles"))?;
        let mut report = json!({"version":env!("CARGO_PKG_VERSION"),"services":{}});
        let mut rows = VecDeque::new();
        for svc in vault::service_order(profiles, &cat["services"]) {
            let mut list = vec![];
            for entry in profiles[svc].as_array().into_iter().flatten() {
                if only.is_some_and(|(service, name)| {
                    service != svc || vault::name(entry) != Some(name)
                }) {
                    continue;
                }
                let mut row = status::row(entry);
                let id = js_field(&row, "profile");
                if !test {
                    row["status"] = if vault::has_stored(data, svc, &id) {
                        "skipped"
                    } else {
                        "no-creds"
                    }
                    .into()
                } else {
                    rows.push_back((svc.clone(), id, list.len()));
                }
                list.push(row);
                // getProfileStatus uses the first match in an imported vault.
                if only.is_some() {
                    break;
                }
            }
            if !list.is_empty() {
                report["services"][svc] = list.into()
            }
        }
        if let Some((svc, id)) = only
            && report["services"][svc].is_null()
        {
            return Err(crate::profiles::missing(svc, id));
        }
        let mut result = Self {
            sid,
            report,
            single: only.map(|(svc, _)| svc.to_owned()),
            rows,
            step: Step::Start,
        };
        result.resolve_stored(data);
        Ok(result)
    }

    // Only inspect credentials up to the next active check. Later grants
    // may be added or removed while that provider is responding.
    fn resolve_stored(&mut self, data: &Value) {
        while let Some((svc, id, index)) = self.rows.front() {
            let credentials = &data["credentials"][svc][id];
            let row = &mut self.report["services"][svc][*index];
            if !vault::credential_present(credentials) {
                row["status"] = "no-creds".into();
            } else if let Some(plugin) = crate::plugins::lookup(svc)
                && plugin.refresh.is_none()
                && matches!(plugin.validate, crate::plugins::Validator::StoredSummary(_))
            {
                // Keep secret values in the vault instead of cloning the map
                // into a worker just to count its string entries.
                let result = status::validation_info(plugin.validate.check(svc, credentials));
                status::apply(row, &result);
            } else {
                break;
            }
            self.rows.pop_front();
        }
    }

    pub fn done(&self) -> bool {
        self.rows.is_empty()
    }
    pub fn finish(mut self, data: &Value, cat: &Value) -> Value {
        if let Some(svc) = self.single {
            return self.report["services"][svc][0].take();
        }
        dashboard::describe(&mut self.report, data, cat);
        self.report
    }

    fn poll(
        &mut self,
        state: &mut State,
        home: &Path,
        path: &Path,
        keepalive: &keepalive::Keepalive,
    ) -> Result<()> {
        let data = state
            .data
            .as_mut()
            .ok_or_else(|| Error("VAULT_LOCKED", "Vault locked".into()))?;
        if matches!(self.step, Step::Start) {
            self.resolve_stored(data);
        }
        let Some((svc, id, index)) = self.rows.front() else {
            return Ok(());
        };
        let cat = &state.extensions;
        let credentials = &data["credentials"][svc][id];
        let spec = &cat["external"][svc];
        let json = state.json;
        let validate = |data: &Value, forced: bool| -> Result<Step> {
            let (svc, id) = (svc.clone(), id.clone());
            let cat = if spec.is_object() {
                json!({"external":{(&svc):spec}})
            } else {
                Value::Null
            };
            let def = data["config"]["mcp"][&svc].clone();
            let c = data["credentials"][&svc][&id].clone();
            let runtime = state.admin.runtime.clone();
            let worker = std::thread::Builder::new().spawn(move || {
                let _session = crate::external::Session::worker(runtime, json);
                let result = status::validate_profile(&svc, &id, &cat, &def, &c, !forced);
                (c, def, result)
            })?;
            Ok(Step::Validate(worker, forced))
        };
        let selected = self.report["services"][svc][*index].get("profile");
        let result = match std::mem::replace(&mut self.step, Step::Start) {
            Step::Start => {
                if keepalive.busy(svc, id)
                    || state.refresh.busy(svc, id)
                    || state.checks.busy(svc, id)
                {
                    return Ok(());
                }
                if crate::plugins::session(svc).is_some() {
                    match state.sessions.health(id, data) {
                        Ok(rx) => {
                            self.step = Step::Session(rx);
                            return Ok(());
                        }
                        Err(e) => status::validation(Err(e)),
                    }
                } else {
                    self.step = if refresh::Job::supported(svc, data, cat) {
                        Step::Exchange(
                            refresh::Job::start_with(
                                home,
                                svc.clone(),
                                selected.cloned(),
                                Refresh::Local,
                                state.admin.runtime.clone(),
                            )?,
                            None,
                        )
                    } else {
                        validate(data, false)?
                    };
                    return Ok(());
                }
            }
            Step::Session(rx) => match rx.try_recv() {
                Ok(result) => status::session_validation(result.map_err(Into::into)),
                Err(TryRecvError::Disconnected) => {
                    status::validation(Err(config("WhatsApp worker unavailable")))
                }
                Err(TryRecvError::Empty) => {
                    self.step = Step::Session(rx);
                    return Ok(());
                }
            },
            Step::Exchange(mut job, previous) => {
                if let Some((_, old, def)) = &previous {
                    crate::lifecycle::ensure_selected(data, svc, id, selected, old, def)?;
                }
                job.advance(data, cat, json);
                let password = state
                    .admin
                    .password()
                    .ok_or_else(|| Error("VAULT_LOCKED", "Vault locked".into()))?;
                if !job.ready(VaultRef { home, path }, password) {
                    self.step = Step::Exchange(job, previous);
                    return Ok(());
                }
                match job.finish(data).map_err(|e| e.into_error()) {
                    Ok(false) if previous.is_some() => previous.unwrap().0,
                    Ok(changed) => {
                        state.admin.dirty |= changed;
                        self.step = validate(data, previous.is_some())?;
                        return Ok(());
                    }
                    Err(e) => status::checked(Err(e))?,
                }
            }
            Step::Validate(worker, forced) => {
                if !worker.is_finished() {
                    self.step = Step::Validate(worker, forced);
                    return Ok(());
                }
                let (old, def, outcome) = worker
                    .join()
                    .map_err(|_| config("Validation worker stopped"))?;
                // A rename or deletion can remove the grant while a provider
                // answers. Keep its result in the original report, but never
                // refresh a missing grant or associate it with a replacement.
                let removed = credentials.is_null();
                if (!removed && *credentials != old) || data["config"]["mcp"][svc] != def {
                    return Err(Error(
                        "API_ERROR",
                        "Profile changed during validation".into(),
                    ));
                }
                if let Ok(result) = &outcome
                    && !removed
                    && !forced
                    && status::retry(result)
                    && refresh::Job::supported(svc, data, cat)
                {
                    if state.refresh.busy(svc, id)
                        || keepalive.busy(svc, id)
                        || state.checks.busy(svc, id)
                    {
                        // Re-read the current profile after an intervening exchange.
                        return Ok(());
                    }
                    self.step = Step::Exchange(
                        refresh::Job::start_with(
                            home,
                            svc.clone(),
                            selected.cloned(),
                            Refresh::Forced,
                            state.admin.runtime.clone(),
                        )?,
                        Some((result.clone(), old, def)),
                    );
                    return Ok(());
                }
                status::checked(outcome)?
            }
        };
        status::apply(&mut self.report["services"][svc][*index], &result);
        self.rows.pop_front();
        Ok(())
    }
}

#[test]
fn stored_counts_finish_without_queueing_a_worker() {
    let data = json!({
        "config":{"profiles":{"secrets":["empty","missing","demo"]}},
        "credentials":{"secrets":{"empty":{},"demo":{"values":{"PRIVATE":"value"}}}}
    });
    let cat = json!({"services":["secrets"]});
    let report = Report::new(String::new(), &data, &cat, true, None).unwrap();
    assert!(report.done());
    let rows = &report.finish(&data, &cat)["services"]["secrets"];
    assert_eq!(rows[0]["info"], "0 secrets");
    assert_eq!(rows[1]["status"], "no-creds");
    assert_eq!(rows[2]["info"], "1 secret");
}

pub(super) enum Task {
    Profiles(Box<Report>),
    Usage(String),
}

// The worker sees only the database location. Keep authorization and HTTP
// delivery on the daemon loop, including after logout or a vault switch.
type Browser = (String, Request);

#[derive(Default)]
struct UsageReports {
    waiting: Vec<Browser>,
    running: Vec<Browser>,
    worker: Option<JoinHandle<Result<String>>>,
}

impl UsageReports {
    fn poll(&mut self, admin: &admin::Admin, path: &Path) {
        for requests in [&mut self.running, &mut self.waiting] {
            for i in (0..requests.len()).rev() {
                if !admin.active(&requests[i].0) {
                    let (_, req) = requests.swap_remove(i);
                    respond(
                        req,
                        error_response(Error("AUTH_FAILED", "Unauthorized".into())),
                    );
                }
            }
        }
        // Keep the worker slot occupied even if every browser has left.
        if self.worker.as_ref().is_some_and(|job| !job.is_finished()) {
            return;
        }
        if let Some(worker) = self.worker.take() {
            let result = worker
                .join()
                .unwrap_or_else(|_| Err(config("Usage worker stopped")));
            let (code, body) = match result {
                Ok(body) => (200, body),
                Err(e) => {
                    let (code, body) = error_response(e);
                    (code, body.to_string())
                }
            };
            if let Some((_, last)) = self.running.pop() {
                for (_, req) in self.running.drain(..) {
                    respond_json(req, code, body.clone());
                }
                respond_json(last, code, body);
            }
        }
        // Only share a snapshot among requests received before it began.
        if !self.waiting.is_empty() {
            let path = path.to_owned();
            match std::thread::Builder::new().spawn(move || {
                crate::usage::dashboard(&path).map(|report| crate::cli::js_json(&report, false))
            }) {
                Ok(worker) => {
                    self.worker = Some(worker);
                    std::mem::swap(&mut self.running, &mut self.waiting);
                }
                Err(_) => {
                    for (_, req) in self.waiting.drain(..) {
                        respond(req, error_response(config("Cannot start usage worker")));
                    }
                }
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Queue {
    profiles: VecDeque<(Report, Request)>,
    pub(super) progressed: bool,
    // A provider can invalidate the original token as soon as it receives
    // a refresh. Retain only that exchange after logout, never the report.
    finishing: Vec<refresh::Job>,
    usage: UsageReports,
}
impl Queue {
    pub fn active(&self) -> bool {
        !self.profiles.is_empty()
            || !self.finishing.is_empty()
            || self.usage.worker.is_some()
            || !self.usage.waiting.is_empty()
    }
    pub fn submit(&mut self, task: Task, req: Request) {
        // A backlog of usage reads must not displace profile validation.
        let outstanding = match &task {
            Task::Profiles(_) => self.profiles.len() + self.finishing.len(),
            Task::Usage(_) => self.usage.waiting.len() + self.usage.running.len(),
        };
        if outstanding >= 16 {
            respond(
                req,
                error_response(Error("RATE_LIMITED", "Too many dashboard checks".into())),
            );
            return;
        }
        match task {
            Task::Profiles(report) => {
                self.profiles.push_back((*report, req));
                self.progressed = true;
            }
            Task::Usage(sid) => self.usage.waiting.push((sid, req)),
        }
    }
    fn exchanges(&self) -> impl Iterator<Item = &refresh::Job> {
        self.profiles
            .iter()
            .filter_map(|(r, _)| match &r.step {
                Step::Exchange(job, _) => Some(job),
                _ => None,
            })
            .chain(&self.finishing)
    }
    pub fn busy(&self, svc: &str, id: &str) -> bool {
        self.exchanges().any(|j| j.service == svc && j.name == id)
    }
    pub fn conflicts(&self, req: &Request) -> bool {
        self.exchanges()
            .any(|j| refresh::Job::conflicts(&j.service, &j.name, req))
    }
}
impl State {
    pub(super) fn poll_checks(
        &mut self,
        home: &Path,
        path: &Path,
        keepalive: &keepalive::Keepalive,
    ) {
        self.checks.progressed = false;
        self.checks.usage.poll(&self.admin, path);
        if let (Some(data), Some(password)) = (&mut self.data, self.admin.password()) {
            let mut dirty = false;
            for i in (0..self.checks.finishing.len()).rev() {
                if self.checks.finishing[i].ready(VaultRef { home, path }, password) {
                    let job = self.checks.finishing.swap_remove(i);
                    match job.finish(data) {
                        Ok(changed) => dirty |= changed,
                        Err(_) => log(self.json, "Dashboard refresh after logout did not commit"),
                    }
                }
            }
            self.admin.dirty |= dirty;
        } else {
            // Locking or switching the vault ends all write authority.
            self.checks.finishing.clear();
        }
        for _ in 0..self.checks.profiles.len() {
            let (mut report, req) = self.checks.profiles.pop_front().unwrap();
            if !self.admin.active(&report.sid) {
                if self.data.is_some()
                    && let Step::Exchange(job, _) = report.step
                    && job.dispatched()
                {
                    self.checks.finishing.push(job);
                }
                respond(
                    req,
                    error_response(Error("AUTH_FAILED", "Unauthorized".into())),
                );
                continue;
            }
            let previous = std::mem::discriminant(&report.step);
            let remaining = report.rows.len();
            match report.poll(self, home, path, keepalive) {
                Err(e) => respond(req, error_response(e)),
                Ok(()) if report.done() => respond(
                    req,
                    (
                        200,
                        report.finish(self.data.as_ref().unwrap(), &self.extensions),
                    ),
                ),
                Ok(()) => {
                    self.checks.progressed |= previous != std::mem::discriminant(&report.step)
                        || remaining != report.rows.len();
                    self.checks.profiles.push_back((report, req));
                }
            }
        }
    }
}
