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
    Session(Receiver<Result<String>>),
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
        let profiles = data["config"]["profiles"]
            .as_object()
            .ok_or_else(|| config("Malformed profiles"))?;
        let mut report = json!({"version":env!("CARGO_PKG_VERSION"),"services":{}});
        let mut rows = VecDeque::new();
        for svc in vault::service_order(profiles, &cat["services"]) {
            let mut list = vec![];
            for entry in profiles[svc].as_array().into_iter().flatten() {
                let id = vault::name(entry).ok_or_else(|| config("Malformed profile"))?;
                if only.is_some_and(|pair| pair != (svc.as_str(), id)) {
                    continue;
                }
                let mut row = status::row(entry, id);
                if !test {
                    row["status"] = if vault::has_stored(data, svc, id) {
                        "skipped"
                    } else {
                        "no-creds"
                    }
                    .into()
                } else {
                    rows.push_back((svc.clone(), id.to_owned(), list.len()));
                }
                list.push(row);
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
        result.skip_missing(data);
        Ok(result)
    }

    // Only inspect credentials up to the next active check. Later grants
    // may be added or removed while that provider is responding.
    fn skip_missing(&mut self, data: &Value) {
        while let Some((svc, id, index)) = self.rows.front() {
            if vault::has_stored(data, svc, id) {
                break;
            }
            self.report["services"][svc][*index]["status"] = "no-creds".into();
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
        if !state.admin.active(&self.sid) {
            return Err(Error("AUTH_FAILED", "Unauthorized".into()));
        }
        let data = state
            .data
            .as_mut()
            .ok_or_else(|| Error("VAULT_LOCKED", "Vault locked".into()))?;
        if matches!(self.step, Step::Start) {
            self.skip_missing(data);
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
            let worker = std::thread::Builder::new().spawn(move || {
                let _session = crate::external::Session::worker(json);
                let result = status::validate_profile(&svc, &id, &cat, &def, &c);
                (c, def, result)
            })?;
            Ok(Step::Validate(worker, forced))
        };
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
                                id.clone(),
                                Refresh::Local,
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
                Ok(result) => status::validation(result),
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
                    crate::lifecycle::ensure_current(data, svc, id, old, def)?;
                }
                job.advance(data, cat, json);
                if !job.ready() {
                    self.step = Step::Exchange(job, previous);
                    return Ok(());
                }
                let password = state
                    .admin
                    .password()
                    .ok_or_else(|| Error("VAULT_LOCKED", "Vault locked".into()))?;
                match job
                    .finish(home, path, password, data, |_| Ok(()))
                    .map_err(|e| e.into_error())
                {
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
                if *credentials != old || data["config"]["mcp"][svc] != def {
                    return Err(Error(
                        "API_ERROR",
                        "Profile changed during validation".into(),
                    ));
                }
                if let Ok(result) = &outcome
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
                        refresh::Job::start_with(home, svc.clone(), id.clone(), Refresh::Forced)?,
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

#[derive(Default)]
pub(super) struct Queue(VecDeque<(Report, Request)>);
impl Queue {
    pub fn active(&self) -> bool {
        !self.0.is_empty()
    }
    pub fn submit(&mut self, report: Report, req: Request) {
        if self.0.len() >= 16 {
            respond(
                req,
                error_response(Error("RATE_LIMITED", "Too many dashboard checks".into())),
            );
        } else {
            self.0.push_back((report, req))
        }
    }
    fn exchanges(&self) -> impl Iterator<Item = &refresh::Job> {
        self.0.iter().filter_map(|(r, _)| match &r.step {
            Step::Exchange(job, _) => Some(job),
            _ => None,
        })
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
        for _ in 0..self.checks.0.len() {
            let (mut report, req) = self.checks.0.pop_front().unwrap();
            match report.poll(self, home, path, keepalive) {
                Err(e) => respond(req, error_response(e)),
                Ok(()) if report.done() => respond(
                    req,
                    (
                        200,
                        report.finish(self.data.as_ref().unwrap(), &self.extensions),
                    ),
                ),
                Ok(()) => self.checks.0.push_back((report, req)),
            }
        }
    }
}
