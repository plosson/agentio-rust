//! One exchange at a time per profile, shared by scheduled and on-demand work.
//! Only the daemon loop can authorize a response or commit a replacement.
use super::*;
use crate::lifecycle::{Refresh, exchange};
use std::thread::JoinHandle;

pub(super) struct Job {
    pub service: String,
    pub name: String,
    selected: Option<Value>,
    work: Work,
    runtime: crate::external::Runtime,
}

enum Work {
    Waiting(fs::File, Refresh),
    Acquired(fs::File, Refresh),
    Running(JoinHandle<Exchange>),
    Received(Box<Exchange>, Option<Box<Store>>),
    Failed(Error),
}

// Only redacted service failures may be returned verbatim over HTTP.
// Internal vault errors use the hub's conflict or unavailable responses.
pub(super) enum Failure {
    Service(Error),
    Internal(Error),
}
impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Self::Internal(error)
    }
}
impl Failure {
    pub fn into_error(self) -> Error {
        match self {
            Self::Service(e) | Self::Internal(e) => e,
        }
    }
}

struct Exchange {
    _guard: fs::File,
    original: Value,
    definition: Value,
    result: Result<Option<Value>>,
}

// A plugin or provider may echo a private field in its failure message.
// Apply the service's response allowlist to error details as well.
fn safe_error(svc: &str, cat: &Value, old: &Value, mut error: Error) -> Error {
    let old = crate::lifecycle::credential_fields(old);
    let public = public_credentials(cat, svc, &old);
    for (field, value) in old.as_object().into_iter().flatten() {
        if public.get(field).is_none()
            && let Some(secret) = value.as_str().filter(|s| !s.is_empty())
        {
            error.1 = error.1.replace(secret, "[redacted]");
        }
    }
    error
}

fn request_access(req: &Request, data: &Value, token: &str, svc: &str, id: &str) -> Result<bool> {
    let key = request_key(req, data, token)
        .ok_or_else(|| Error("AUTH_FAILED", "Invalid or missing token".into()))?;
    let entry =
        crate::profiles::named(data, svc, id)?.ok_or_else(|| crate::profiles::missing(svc, id))?;
    if !allowed(key, svc, id) {
        return Err(Error(
            "PERMISSION_DENIED",
            format!("This token is not allowed to use {svc}/{id}"),
        ));
    }
    Ok(effective_read_only(key, entry))
}

impl Job {
    // A request may have waited for a CLI process to release its profile
    // lock. Never start a new exchange on behalf of a revoked caller.
    pub fn advance_request(
        &mut self,
        req: &Request,
        data: &Value,
        token: &str,
        extensions: &Value,
        json: bool,
    ) {
        if matches!(self.work, Work::Waiting(..) | Work::Acquired(..))
            && let Err(error) = request_access(req, data, token, &self.service, &self.name)
        {
            self.work = Work::Failed(error);
            return;
        }
        self.advance(data, extensions, json);
    }

    pub fn supported(svc: &str, data: &Value, extensions: &Value) -> bool {
        crate::lifecycle::supported(svc, data, extensions)
    }
    pub fn start(
        home: &Path,
        service: String,
        name: String,
        runtime: crate::external::Runtime,
    ) -> Result<Self> {
        Self::start_with(home, service, Some(name.into()), Refresh::Hub, runtime)
    }
    pub fn start_with(
        home: &Path,
        service: String,
        selected: Option<Value>,
        policy: Refresh,
        runtime: crate::external::Runtime,
    ) -> Result<Self> {
        let name = vault::name_label(selected.as_ref()).into_owned();
        let lock = crate::lifecycle::profile_lock(home, &service, &name)?;
        Ok(Self {
            service,
            name,
            selected,
            runtime,
            work: Self::acquire(lock, policy),
        })
    }
    fn acquire(lock: fs::File, policy: Refresh) -> Work {
        match lock.try_lock() {
            Ok(()) => Work::Acquired(lock, policy),
            Err(fs::TryLockError::WouldBlock) => Work::Waiting(lock, policy),
            Err(fs::TryLockError::Error(e)) => Work::Failed(e.into()),
        }
    }
    // Leave one event loop iteration between acquisition and dispatch so
    // the vault snapshot includes any changes made by the previous holder.
    pub fn advance(&mut self, data: &Value, extensions: &Value, json: bool) {
        if matches!(
            self.work,
            Work::Running(_) | Work::Received(..) | Work::Failed(_)
        ) {
            return;
        }
        self.work =
            match std::mem::replace(&mut self.work, Work::Failed(config("Refresh interrupted"))) {
                Work::Waiting(lock, policy) => Self::acquire(lock, policy),
                Work::Acquired(lock, policy) => {
                    match self.launch(data, extensions, policy, lock, json) {
                        Ok(worker) => Work::Running(worker),
                        Err(e) => Work::Failed(e),
                    }
                }
                other => other,
            }
    }
    fn launch(
        &self,
        data: &Value,
        extensions: &Value,
        policy: Refresh,
        lock: fs::File,
        json: bool,
    ) -> Result<JoinHandle<Exchange>> {
        let (service, name) = (self.service.clone(), self.name.clone());
        let old = data["credentials"][&service][&name].clone();
        let definition = data["config"]["mcp"][&service].clone();
        let spec = &extensions["external"][&service];
        let cat = if spec.is_object() {
            json!({"external":{(&service):spec}})
        } else {
            Value::Null
        };
        // The registry can change while a job waits for another process.
        // Never fall back to handing out a grant for a removed plugin.
        if !vault::credential_present(&old) || !Self::supported(&service, data, extensions) {
            return Err(Error("API_ERROR", "Profile changed during refresh".into()));
        }
        // A waiter may now see a different imported name with the same
        // credential key. Never exchange that profile's token.
        if !crate::google::items(&data["config"]["profiles"], &service)
            .iter()
            .any(|entry| vault::name_value(entry) == self.selected.as_ref())
        {
            return Err(Error("API_ERROR", "Profile changed during refresh".into()));
        }
        let (svc, id) = (service, name);
        let runtime = self.runtime.clone();
        let thread = std::thread::Builder::new().spawn(move || {
            let _session = crate::external::Session::worker(runtime, json);
            let result = exchange(&svc, &id, &old, &definition, &cat, policy)
                .map_err(|e| safe_error(&svc, &cat, &old, e));
            Exchange {
                _guard: lock,
                original: old,
                definition,
                result,
            }
        })?;
        Ok(thread)
    }
    pub fn dispatched(&self) -> bool {
        matches!(self.work, Work::Running(_) | Work::Received(..))
    }

    // Keep the per-profile guard and provider result while another
    // process owns the vault. Never repeat a rotating token exchange.
    pub fn ready(&mut self, vault: VaultRef<'_>, password: &str) -> bool {
        if matches!(&self.work,Work::Running(worker) if worker.is_finished()) {
            let Work::Running(worker) = std::mem::replace(
                &mut self.work,
                Work::Failed(config("Refresh worker stopped")),
            ) else {
                unreachable!()
            };
            if let Ok(exchange) = worker.join() {
                self.work = Work::Received(Box::new(exchange), None);
            }
        }
        match &mut self.work {
            Work::Received(exchange, writer) if matches!(exchange.result, Ok(Some(_))) => {
                match vault.try_open(password) {
                    Ok(None) => return false,
                    Ok(Some(store)) => *writer = Some(Box::new(store)),
                    Err(err) => self.work = Work::Failed(err),
                }
                true
            }
            Work::Received(..) | Work::Failed(_) => true,
            _ => false,
        }
    }
    pub fn conflicts(service: &str, name: &str, req: &Request) -> bool {
        let path = req.url().split('?').next().unwrap_or("");
        let method = req.method().as_str();
        // Dashboard reports authenticate on arrival and independently wait
        // for the active row in checks::Report::poll.
        let matches = |rest: &str, action| {
            profile_path(rest)
                .is_ok_and(|p| p.service == service && p.name == name && p.action == action)
        };
        path.strip_prefix("/v1/profiles/")
            .is_some_and(|rest| match method {
                "GET" => matches(rest, None),
                "POST" => matches(rest, Some("credentials")) && enabled(req.url(), "refresh"),
                _ => false,
            })
    }
    pub fn finish(self, data: &mut Value) -> std::result::Result<bool, Failure> {
        let (exchange, writer) = match self.work {
            Work::Received(exchange, writer) => (*exchange, writer),
            Work::Failed(e) => return Err(e.into()),
            _ => return Err(config("Refresh still pending").into()),
        };
        let Exchange {
            _guard,
            original: old,
            definition,
            result,
        } = exchange;
        let (svc, name) = (&self.service, &self.name);
        if data["credentials"][svc][name] != old || data["config"]["mcp"][svc] != definition {
            return Err(Error("API_ERROR", "Profile changed during refresh".into()).into());
        }
        let Some(next) = result.map_err(Failure::Service)? else {
            return Ok(false);
        };
        let mut store = writer.ok_or_else(|| config("Missing refresh writer"))?;
        crate::lifecycle::ensure_selected(
            &store.data,
            svc,
            name,
            self.selected.as_ref(),
            &old,
            &definition,
        )?;
        store.data["credentials"][svc][name] = next;
        store.save()?;
        *data = store.data;
        Ok(true)
    }
}

#[derive(Default)]
pub(super) struct Requests {
    pub next: Option<Job>,
    pub running: Vec<(Job, Request)>,
}
impl Requests {
    pub fn busy(&self, svc: &str, id: &str) -> bool {
        self.running
            .iter()
            .any(|(j, _)| j.service == svc && j.name == id)
    }
    pub fn conflicts(&self, req: &Request) -> bool {
        self.running
            .iter()
            .any(|(j, _)| Job::conflicts(&j.service, &j.name, req))
    }
    pub fn completed(
        &mut self,
        vault: VaultRef<'_>,
        password: Option<&str>,
    ) -> Option<(Job, Request)> {
        let i = self
            .running
            .iter_mut()
            .position(|(j, _)| password.is_none_or(|pw| j.ready(vault, pw)))?;
        Some(self.running.swap_remove(i))
    }
}

// Keep the service error separate until the request is recorded. HTTP
// status alone cannot distinguish hub limits from provider limits, or a
// typed API_ERROR from an unexpected exception.
pub(super) enum Completion {
    Reply((u16, Value)),
    ServiceError(Error),
}

impl Completion {
    pub fn response(self) -> ((u16, Value), Option<&'static str>) {
        match self {
            Self::Reply(reply) => (reply, None),
            Self::ServiceError(Error("PLUGIN_THROWN_VALUE", _)) => (
                error_response(Error("API_ERROR", "Unexpected error".into())),
                Some("error"),
            ),
            Self::ServiceError(Error("UNKNOWN_ERROR", message)) => {
                (error_response(Error("API_ERROR", message)), Some("error"))
            }
            Self::ServiceError(e) => {
                let code = e.0;
                (error_response(e), Some(code))
            }
        }
    }
}

impl State {
    pub(super) fn refreshed(&mut self, job: Job, req: &Request) -> Completion {
        use Completion::Reply;
        let Some(data) = self.data.as_mut() else {
            return Reply(error_response(Error(
                "VAULT_LOCKED",
                "Vault is locked on the hub".into(),
            )));
        };
        let (svc, id) = (job.service.clone(), job.name.clone());
        // A provider can invalidate the original token before we get its
        // reply. Once dispatched, finish the vault's rotation independently
        // of the request, then authorize delivery against the latest keys.
        let result = job.finish(data);
        self.admin.dirty |= matches!(result, Ok(true));
        let ro = match request_access(req, data, &self.sessions.token, &svc, &id) {
            Ok(ro) => ro,
            Err(e) => return Reply(error_response(e)),
        };
        let status = req.method().as_str() == "GET";
        let refreshed = match result {
            Ok(v) => v,
            Err(Failure::Service(Error("TOKEN_EXPIRED", _))) if status => {
                return Reply((200, json!({"status":"needs_reauth","readOnly":ro})));
            }
            Err(Failure::Service(error)) => return Completion::ServiceError(error),
            Err(Failure::Internal(error @ Error("PERMISSION_DENIED" | "AUTH_FAILED", _))) => {
                return Reply(error_response(error));
            }
            Err(Failure::Internal(Error("API_ERROR", _))) => {
                return Reply((
                    409,
                    json!({"code":"API_ERROR","error":"Profile changed during refresh"}),
                ));
            }
            Err(_) => {
                return Reply((
                    503,
                    json!({"code":"API_ERROR","error":"Could not complete credential refresh"}),
                ));
            }
        };
        if status {
            return Reply((200, json!({"status":"ok","readOnly":ro})));
        }
        let credentials =
            public_credentials(&self.extensions, &svc, &data["credentials"][&svc][&id]);
        Reply((
            200,
            json!({"service":svc,"name":id,"readOnly":ro,"refreshed":refreshed,"credentials":credentials}),
        ))
    }
}
