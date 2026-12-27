mod address;
mod admin;
mod audit;
pub(crate) mod client;
use audit::Audit;
mod checks;
mod dashboard;
mod definitions;
mod keepalive;
mod limits;
mod passkeys;
mod refresh;
mod sessions;
mod web;
use crate::{cli::*, store::Store, vault};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    env, fs,
    path::Path,
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;
mod transport;
use tiny_http::{Header, Response};
use transport::{Request, Server};

pub(crate) const MAX_REQUEST_BYTES: usize = 128 * 1024 * 1024;

fn token_proof(token: &str) -> Option<(String, String)> {
    let parts = crate::keys::decode_token(token)?;
    Some((
        parts.kid,
        format!("{:x}", Sha256::digest(parts.secret.as_bytes())),
    ))
}
fn authenticate<'a>(request: &Request, data: &'a Value) -> Option<&'a Value> {
    let auth = request
        .headers()
        .iter()
        .find(|h| h.field.equiv("Authorization"))?
        .value
        .as_str();
    let (id, hash) = token_proof(auth.strip_prefix("Bearer ")?)?;
    let k = data["config"]["apiKeys"]
        .as_array()?
        .iter()
        .find(|v| v["id"] == id)?;
    bool::from(hash.as_bytes().ct_eq(k["secretHash"].as_str()?.as_bytes())).then_some(k)
}
// The private daemon record grants the same owner access as the local
// vault. This identity is scoped to one process and never stored as an API key.
static LOCAL_OWNER: std::sync::LazyLock<Value> = std::sync::LazyLock::new(|| {
    json!({
        "id":"local","name":"local owner","allowedProfiles":"*","readOnly":false,
        "canManageProfiles":true,"requestsPerMinute":120,"createdAt":"1970-01-01T00:00:00.000Z"
    })
});
fn request_key<'a>(req: &Request, data: &'a Value, token: &str) -> Option<&'a Value> {
    let auth = admin::header(req, "Authorization")
        .strip_prefix("Bearer ")?
        .trim();
    if bool::from(auth.as_bytes().ct_eq(token.as_bytes())) {
        Some(&LOCAL_OWNER)
    } else {
        authenticate(req, data)
    }
}
/// Every operation in one iteration must refer to the same vault, even
/// when a CLI process changes vault.path while a request is being read.
#[derive(Clone, Copy)]
struct VaultRef<'a> {
    home: &'a Path,
    path: &'a Path,
}
impl VaultRef<'_> {
    fn try_open(self, password: &str) -> Result<Option<Store>> {
        let store = Store::try_open(self.home, password)?;
        if store.as_ref().is_some_and(|s| s.path != self.path) {
            return Err(Error("VAULT_LOCKED", "Vault changed during request".into()));
        }
        Ok(store)
    }
}

// Atomic replacements can have identical modification times.
fn stamp(path: &Path) -> Option<(u64, u64, std::time::SystemTime)> {
    use std::os::unix::fs::MetadataExt;
    let m = fs::metadata(path).ok()?;
    Some((m.dev(), m.ino(), m.modified().ok()?))
}

fn touch_due(key: &Value, now: chrono::DateTime<chrono::Utc>) -> bool {
    key["lastUsedAt"]
        .as_str()
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .is_none_or(|last| now.signed_duration_since(last) >= chrono::Duration::minutes(1))
}

fn touch_key(store: &mut Store, id: &Value, now: chrono::DateTime<chrono::Utc>) -> Result<()> {
    let entry = store.data["config"]["apiKeys"]
        .as_array_mut()
        .and_then(|keys| keys.iter_mut().find(|k| k["id"] == *id))
        .ok_or_else(|| Error("AUTH_FAILED", "Unauthorized".into()))?;
    crate::keys::normalize(entry);
    entry["lastUsedAt"] = now
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
        .into();
    store.save()
}

fn allowed(key: &Value, svc: &str, id: &str) -> bool {
    key["allowedProfiles"] == "*"
        || key["allowedProfiles"]
            .as_array()
            .is_some_and(|s| s.iter().any(|r| r == &format!("{svc}/{id}")))
}
// Imported profiles may predate flag validation. The hub treats every
// truthy restriction on either side as read-only, including during rechecks.
fn effective_read_only(key: &Value, entry: &Value) -> bool {
    js_truthy(&key["readOnly"]) || js_truthy(&entry["readOnly"])
}

// An authenticated owner sees the stored description, including an explicit
// empty string. A machine sees scoped rows with effective access and grant
// availability, and only nonempty descriptions.
fn profile_rows(data: &Value, order: &Value, machine: Option<&Value>) -> Result<Vec<Value>> {
    vault::check_profile_refs(data)?;
    let mut profiles = vec![];
    let services = data["config"]["profiles"]
        .as_object()
        .map(|p| vault::service_order(p, order))
        .unwrap_or_default();
    for svc in services {
        let entries = &data["config"]["profiles"][svc];
        for e in entries.as_array().into_iter().flatten() {
            let mut item = json!({"service":svc});
            if let Some(name) = vault::name_value(e) {
                item["name"] = name.clone();
            }
            if let Some(key) = machine {
                let id = vault::profile_label(e);
                if !allowed(key, svc, &id) {
                    continue;
                }
                item["readOnly"] = effective_read_only(key, e).into();
                item["hasCredentials"] = vault::has_stored(data, svc, &id).into();
            } else {
                item["readOnly"] = e
                    .get("readOnly")
                    .filter(|v| !v.is_null())
                    .cloned()
                    .unwrap_or(Value::Bool(false));
            }
            if let Some(desc) = e
                .get("description")
                .filter(|d| machine.is_none() || js_truthy(d))
            {
                item["description"] = desc.clone();
            }
            profiles.push(item);
        }
    }
    Ok(profiles)
}
fn list(data: &Value, key: &Value, order: &Value) -> Result<Value> {
    let profiles = profile_rows(data, order, Some(key))?;
    let services = definitions::visible(data, &profiles);
    Ok(json!({"profiles":profiles,"services":services,"canManageProfiles":manages(key)}))
}
fn error_response(Error(code, detail): Error) -> (u16, Value) {
    // Plain exceptions have no CLI error code on the hub wire.
    let code = if code == "UNKNOWN_ERROR" {
        "API_ERROR"
    } else {
        code
    };
    let status = match code {
        "AUTH_FAILED" => 401,
        "AUTH_EXPIRED" | "TOKEN_EXPIRED" => 409,
        "PERMISSION_DENIED" | "READ_ONLY_PROFILE" | "PREMIUM_REQUIRED" => 403,
        "NOT_FOUND" | "PROFILE_NOT_FOUND" | "NO_ACTIVE_DEVICE" => 404,
        "RATE_LIMITED" | "QUOTA_EXCEEDED" => 429,
        "VAULT_LOCKED" => 503,
        "INVALID_PARAMS" => 400,
        _ => 500,
    };
    let body = if let Some((message, suggestion)) = detail.split_once("\nSuggestion: ") {
        json!({"error":message,"code":code,"suggestion":suggestion})
    } else {
        json!({"error":detail,"code":code})
    };
    (status, body)
}
type Reply = Response<std::io::Cursor<Vec<u8>>>;

fn empty_response(code: u16) -> Reply {
    Response::from_data(Vec::new()).with_status_code(code)
}

fn json_response(code: u16, body: String) -> Reply {
    if code == 204 {
        return empty_response(code);
    }
    Response::from_data(body.into_bytes())
        .with_status_code(code)
        .with_header(Header::from_bytes("Content-Type", "application/json").unwrap())
        .with_header(Header::from_bytes("Cache-Control", "no-store").unwrap())
}

fn respond(req: Request, (code, body): (u16, Value)) {
    respond_json(req, code, body.to_string());
}
fn respond_json(req: Request, code: u16, body: String) {
    let _ = req.respond(json_response(code, body));
}
fn respond_with_cookie(req: Request, code: u16, body: String, cookie: Option<String>) {
    let mut response = json_response(code, body);
    if let Some(cookie) = cookie {
        response.add_header(Header::from_bytes("Set-Cookie", cookie).unwrap())
    }
    let _ = req.respond(response);
}
struct State {
    json: bool,
    extensions: Value,
    admin: admin::Admin,
    sessions: sessions::Sessions,
    refresh: refresh::Requests,
    checks: checks::Queue,
    started: Instant,
    data: Option<Value>,
    limits: limits::Limits,
    bad_tokens: limits::Limits,
}
impl State {
    fn respond(
        &mut self,
        vault: VaultRef<'_>,
        req: &mut Request,
        mut writer: Option<Store>,
        waiting: bool,
    ) -> (u16, Value) {
        let raw = req.url().to_owned();
        let path = raw.split('?').next().unwrap_or("");
        let method = req.method().as_str();
        // Static UI assets have already been served. Even unknown dashboard
        // paths use session cookies and must not consume the token failure limit.
        if path.starts_with("/ui")
            || (method == "POST" && matches!(path, "/v1/device" | "/v1/device/token"))
        {
            return match self
                .admin
                .handle(&self.extensions, vault, req, path, &mut self.data)
            {
                Ok(result) => result,
                Err(e) => error_response(e),
            };
        }
        if path == "/health" && method == "GET" {
            return (
                200,
                json!({"status":"ok","version":env!("CARGO_PKG_VERSION"),"timestamp":chrono::Utc::now().timestamp_millis(),"uptime":self.started.elapsed().as_millis(),"locked":self.data.is_none()}),
            );
        }
        // Unrecognized public URLs never consume the failed-token budget.
        // Every remaining /v1/ request must authenticate before route lookup.
        let missing = || error_response(Error("NOT_FOUND", "Not found".into()));
        if !path.starts_with("/v1/") {
            return missing();
        }
        let Some(data) = self.data.as_ref() else {
            return error_response(Error("VAULT_LOCKED", "Vault is locked on the hub".into()));
        };
        let profile = path
            .strip_prefix("/v1/profiles/")
            .map(profile_path)
            .transpose();
        let profile_write = matches!(&profile, Ok(Some(target)) if target.action.is_none())
            && matches!(method, "PUT" | "PATCH" | "DELETE");
        let service = path
            .strip_prefix("/v1/services/")
            .filter(|id| is_service_id(id));
        let mutation = profile_write || (service.is_some() && matches!(method, "PUT" | "DELETE"));
        let mut definition = None;
        let mut prepared = None;
        let now = chrono::Utc::now();
        let due = |key: &Value| !std::ptr::eq(key, &*LOCAL_OWNER) && touch_due(key, now);
        let cached = request_key(req, data, &self.sessions.token);
        // Charge once on arrival. Resumed requests already passed the limit.
        if writer.is_none() {
            let Some(key) = cached else {
                if !self.bad_tokens.allow(&limits::client(req), 5) {
                    return (
                        429,
                        json!({"code":"RATE_LIMITED","error":"Too many attempts, try again in a minute"}),
                    );
                }
                return (
                    401,
                    json!({"code":"AUTH_FAILED","error":"Invalid or missing token","suggestion":"Set AGENTIO_TOKEN to a token from the hub"}),
                );
            };
            let limit = crate::keys::request_limit(key);
            if !self
                .limits
                .allow(key["id"].as_str().unwrap_or_default(), limit)
            {
                return (
                    429,
                    json!({"code":"RATE_LIMITED","error":format!("More than {limit} requests a minute for this key, try again in a minute")}),
                );
            }
            let touch = due(key);
            // Once lastUsedAt is current, malformed writes need neither
            // the vault lock nor an audit record. Never resolve a profile
            // or its permissions here: both can change while queued.
            if mutation && manages(key) && !touch {
                if let Ok(Some(target)) = &profile {
                    prepared = Some(match ProfileWrite::parse(req, target) {
                        Ok(edit) => edit,
                        Err(e) => return error_response(e),
                    });
                } else if let Some(id) = service
                    && method == "PUT"
                {
                    definition = Some(match definitions::parse(req, id, &self.extensions) {
                        Ok(edit) => edit,
                        Err(e) => return error_response(e),
                    });
                }
            }
            if touch || (mutation && manages(key)) {
                if !waiting && let Some(password) = self.admin.password() {
                    match vault.try_open(password) {
                        Ok(Some(store)) => writer = Some(store),
                        Ok(None) => (),
                        _ => {
                            return error_response(Error(
                                "VAULT_LOCKED",
                                "Vault unavailable".into(),
                            ));
                        }
                    }
                }
                if writer.is_none() {
                    self.admin.edit = Some(dashboard::Edit::Remote);
                    return (202, Value::Null);
                }
            }
        }
        // Recheck the grant under the writer lock. Rotation, revocation and
        // changes to scope can all happen between admission and dispatch.
        let fresh;
        let (data, key) = if let Some(store) = writer.as_mut() {
            let Some(key) = request_key(req, &store.data, &self.sessions.token) else {
                return error_response(Error("AUTH_FAILED", "Unauthorized".into()));
            };
            let touch = due(key);
            fresh = key.clone();
            if touch && let Err(e) = touch_key(store, &fresh["id"], now) {
                return error_response(e);
            }
            if mutation {
                (data, &fresh)
            } else {
                let current = self.data.insert(std::mem::take(&mut store.data));
                drop(writer.take());
                (&*current, &fresh)
            }
        } else {
            (data, cached.expect("authenticated on arrival"))
        };
        if let Some(rest) = path.strip_prefix("/v1/sessions/") {
            return self
                .sessions
                .route(vault.home, req, rest, data, key, self.json)
                .unwrap_or_else(error_response);
        }
        if let Some(id) = service {
            if method == "GET" {
                return definitions::read(data, key, id).unwrap_or_else(error_response);
            }
            if !mutation {
                return missing();
            }
            if !manages(key) {
                return error_response(cannot_manage());
            }
            if method == "PUT" && definition.is_none() {
                definition = Some(match definitions::parse(req, id, &self.extensions) {
                    Ok(edit) => edit,
                    Err(e) => return error_response(e),
                });
            }
            let action = if definition.is_some() {
                "define"
            } else {
                "undefine"
            };
            let audit = Audit::new(self.json, key, action, id, "-");
            let result = definitions::write(writer, id, key, definition);
            audit.finish(&result);
            return result.unwrap_or_else(error_response);
        }
        if path == "/v1/profiles" && method == "GET" {
            return list(data, key, &self.extensions["services"])
                .map(|body| (200, body))
                .unwrap_or_else(error_response);
        }
        let profile = match profile {
            Ok(p) => p,
            Err(e) => return error_response(e),
        };
        if let Some(target) = &profile
            && profile_write
        {
            if !manages(key) {
                return error_response(cannot_manage());
            }
            let edit = match prepared {
                Some(edit) => edit,
                None => match ProfileWrite::parse(req, target) {
                    Ok(edit) => edit,
                    Err(e) => return error_response(e),
                },
            };
            let svc = &target.service;
            let id = &target.name;
            let audit = Audit::new(self.json, key, edit.action(), svc, id);
            let result = write_profile(writer, edit, svc, id, key, &mut self.sessions);
            audit.finish(&result);
            return result.unwrap_or_else(error_response);
        }
        if let Some(ProfilePath {
            service: svc,
            name: id,
            action,
        }) = profile
        {
            let status_only = match (method, action) {
                ("GET", None) => true,
                ("POST", Some("credentials")) => false,
                _ => return error_response(Error("NOT_FOUND", "Not found".into())),
            };
            let e = match crate::profiles::named(data, &svc, &id) {
                Ok(Some(entry)) => entry,
                Ok(None) => return error_response(crate::profiles::missing(&svc, &id)),
                Err(error) => return error_response(error),
            };
            if !allowed(key, &svc, &id) {
                return (
                    403,
                    json!({"code":"PERMISSION_DENIED","error":format!("This token is not allowed to use {svc}/{id}")}),
                );
            }
            let ro = effective_read_only(key, e);
            let status =
                |value: &str, read_only: bool| (200, json!({"status":value,"readOnly":read_only}));
            let credentials = &data["credentials"][svc.as_ref()][id.as_ref()];
            let present = vault::credential_present(credentials);
            if status_only && !present {
                return status("no_creds", ro);
            }
            if crate::plugins::session(&svc).is_some() {
                if status_only {
                    return status("ok", ro);
                }
                return (
                    404,
                    json!({"error":format!("{svc} credentials never leave the daemon"),"code":"NOT_FOUND","suggestion":format!("Use agentio {svc} commands, which run through the daemon")}),
                );
            }
            if !present {
                return (
                    404,
                    json!({"code":"NOT_FOUND","error":format!("No credentials stored for {svc}/{id}"),"suggestion":"Add them on the hub host"}),
                );
            }
            use crate::lifecycle::{ProfileKind, profile_kind};
            let kind = profile_kind(&svc, data, &self.extensions);
            if !status_only && kind == ProfileKind::Unregistered {
                return (
                    404,
                    json!({"code":"NOT_FOUND","error":format!("Plugin \"{svc}\" is not installed on this hub"),"suggestion":"Update the hub to an agentio version that includes this plugin"}),
                );
            }
            if (status_only || enabled(&raw, "refresh")) && kind == ProfileKind::Refreshable {
                if self.refresh.running.len() >= 16 {
                    return error_response(Error("RATE_LIMITED", "Refresh queue full".into()));
                }
                return match refresh::Job::start(
                    vault.home,
                    svc.into_owned(),
                    id.into_owned(),
                    self.admin.runtime.clone(),
                ) {
                    Ok(job) => {
                        self.refresh.next = Some(job);
                        (202, Value::Null)
                    }
                    Err(_) => error_response(Error(
                        "API_ERROR",
                        "Could not start credential refresh".into(),
                    )),
                };
            }
            if status_only {
                return status("ok", ro);
            }
            let credentials = public_credentials(&self.extensions, &svc, credentials);
            return (
                200,
                json!({"service":svc,"name":id,"readOnly":ro,"refreshed":false,"credentials":credentials}),
            );
        }
        missing()
    }
}
fn log(json: bool, message: &str) {
    if json {
        eprintln!("{message}")
    } else {
        println!("{message}")
    }
}

fn shutdown(json: bool, signal: usize, cleanup: impl FnOnce()) -> Result<()> {
    let name = if signal == signal_hook::consts::SIGINT as usize {
        "SIGINT"
    } else {
        "SIGTERM"
    };
    log(json, &format!("\nReceived {name}, shutting down..."));
    cleanup();
    log(json, "Daemon stopped");
    if json {
        println!("{}", json!({"v":1,"event":"stopped"}))
    }
    Ok(())
}

pub fn run(
    home: &Path,
    path: Option<&str>,
    a: &Args,
    cat: &Value,
    password: Option<zeroize::Zeroizing<String>>,
) -> Result<()> {
    let json = a.has("json");
    if a.path[1] == "status" {
        client::status(home, json);
        return Ok(());
    }
    let path = path.filter(|p| Path::new(p).exists()).ok_or_else(|| {
        Error(
            "VAULT_NOT_CONFIGURED",
            "No vault configured\nSuggestion: Run: agentio vault init".into(),
        )
    })?;
    crate::crypto::with_hub_cache(|| serve(home, path, a, cat, password))
}

fn serve(
    home: &Path,
    path: &str,
    a: &Args,
    cat: &Value,
    password: Option<zeroize::Zeroizing<String>>,
) -> Result<()> {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let json = a.has("json");
    let (host, port) = address::resolve(a)?;
    let stopping = Arc::new(AtomicUsize::new(0));
    for signal in [signal_hook::consts::SIGINT, signal_hook::consts::SIGTERM] {
        signal_hook::flag::register_usize(signal, stopping.clone(), signal as usize)?;
    }
    log(
        json,
        &format!("agentio-daemon starting (PID {})", std::process::id()),
    );
    let mut selected = Path::new(path).to_owned();
    let mut usage = crate::usage::Recorder::default();
    let mut modified = stamp(&selected);
    // A shutdown requested while opening the vault takes precedence
    // over the unlock result. Do not bind or publish a cancelled restart.
    let snapshot = password
        .as_deref()
        .map(|pw| Store::read_snapshot(home, &selected, pw))
        .transpose();
    let signal = stopping.load(Ordering::Relaxed);
    if signal != 0 {
        return shutdown(json, signal, || {});
    }
    let data = snapshot?;
    let unlocked = data.is_some();
    log(
        json,
        if unlocked {
            "Vault unlocked from AGENTIO_PASSPHRASE"
        } else {
            "Vault is locked"
        },
    );
    let server = address::listen(&host, port)?;
    let port = server.port;
    let url = address::url(&host, port);
    log(json, &format!("Daemon API listening on {host}:{port}"));
    log(json, &format!("Admin UI at {url}/ui"));
    let mut state = State {
        json,
        extensions: json!({"services":cat["services"],"external":cat["external"]}),
        started: Instant::now(),
        data,
        admin: admin::Admin::new(password, json, crate::external::Runtime::registered()?),
        sessions: sessions::Sessions::new(json),
        refresh: Default::default(),
        checks: Default::default(),
        limits: Default::default(),
        bad_tokens: Default::default(),
    };
    let signal = stopping.load(Ordering::Relaxed);
    if signal != 0 {
        return shutdown(json, signal, || drop(server));
    }
    let token = &state.sessions.token;
    let cancelled = || stopping.load(Ordering::Relaxed) != 0;
    let registration = match client::Registration::publish(home, &url, token, cancelled) {
        Ok(record) => record,
        Err(Error(_, message)) => {
            eprintln!("Could not record the daemon address: {message}");
            None
        }
    };
    let signal = stopping.load(Ordering::Relaxed);
    if signal != 0 {
        return shutdown(json, signal, || drop((server, registration)));
    }
    if json {
        streams::progress(&json!({"v":1,"event":"listening","url":url,"locked":!unlocked}))?;
    }
    passkeys::page_on_boot(home, unlocked, json);
    log(json, "Daemon ready");
    state.sessions.reconcile(home, state.data.as_ref());
    let mut pending = std::collections::VecDeque::new();
    let mut edits = dashboard::Edits::default();
    let mut keepalive = keepalive::Keepalive::default();
    keepalive.poll(&mut state, home, Path::new(path), None);
    while stopping.load(Ordering::Relaxed) == 0 {
        let completed = state.refresh.completed(
            VaultRef {
                home,
                path: &selected,
            },
            state.admin.password(),
        );
        let request = if completed.is_some() {
            None
        } else if let Some(i) = pending.iter().position(|r| {
            !keepalive.conflicts(r) && !state.refresh.conflicts(r) && !state.checks.conflicts(r)
        }) {
            pending.remove(i)
        } else {
            // A report may need several loop iterations per profile. Give
            // each new step one quick poll, then back off for slow providers.
            let interval = if state.checks.progressed {
                1
            } else if state.refresh.running.is_empty()
                && !state.admin.verifying()
                && !state.checks.active()
                && !edits.active()
                && state.admin.deliveries.is_empty()
            {
                200
            } else {
                20
            };
            server
                .recv_timeout(
                    keepalive
                        .interval(state.sessions.interval())
                        .min(Duration::from_millis(interval)),
                )
                .map_err(|e| config(e.to_string()))?
        };
        if stopping.load(Ordering::Relaxed) != 0 {
            break;
        }
        let target = vault::read_pointer(home).unwrap_or_default();
        let path = Path::new(&target);
        if path != selected {
            // A new vault is a new authentication boundary. Never carry the
            // previous browser sessions, device approvals or workers across it.
            state.data = None;
            usage.close();
            state.admin.switch_vault();
            // The very request that observes the switch may unlock the
            // next vault. Discard old exchanges before dispatching it,
            // even if both vaults contain an identical copy of a profile.
            let cancelled =
                || error_response(Error("VAULT_LOCKED", "Vault changed during request".into()));
            for (_, req) in state.refresh.running.drain(..) {
                respond(req, cancelled());
            }
            for req in pending.drain(..) {
                respond(req, cancelled());
            }
            state.sessions.reconcile(home, None);
            keepalive = Default::default();
            selected = path.to_owned();
            modified = None;
            log(json, "Vault selection changed; sign in again to unlock");
        }
        let vault = VaultRef { home, path };
        let current = stamp(path);
        if current != modified || current.is_none() {
            state.data = state
                .admin
                .password()
                .and_then(|pw| Store::read_snapshot(home, path, pw).ok());
            if state.data.is_none() {
                state.admin.lock()
            }
            modified = current;
        }
        state.admin.poll_passwords(vault, &mut state.data);
        if let Some(data) = &state.data {
            for (job, req) in &mut state.refresh.running {
                job.advance_request(
                    req,
                    data,
                    &state.sessions.token,
                    &state.extensions,
                    state.json,
                );
            }
        }
        if completed.is_none() && keepalive.poll(&mut state, home, path, request.as_ref()) {
            modified = None;
        }
        state.sessions.reconcile(home, state.data.as_ref());
        if let Some(data) = state.data.as_mut()
            && state
                .sessions
                .advance_pairings(vault, data, state.admin.password())
        {
            modified = None;
        }
        state.sessions.poll(state.data.as_ref());
        state.poll_checks(home, path, &keepalive);
        state.admin.poll_deliveries();
        let ready = if completed.is_none() {
            edits.poll(vault, &mut state, &keepalive)
        } else {
            None
        };
        if state.admin.dirty {
            modified = None;
            state.admin.dirty = false;
        }
        let (req, code, body, service_error) = if let Some((job, req)) = completed {
            let ((code, body), service_error) = state.refreshed(job, &req).response();
            (req, code, body, service_error)
        } else {
            let (mut req, writer) = if let Some((req, store)) = ready {
                if let Some(incoming) = request {
                    pending.push_front(incoming);
                }
                (req, Some(store))
            } else {
                let Some(req) = request else { continue };
                (req, None)
            };

            // Defer only consumers of the in-flight profile. Waiting requests
            // authenticate against current grants when they actually run.
            if keepalive.conflicts(&req)
                || state.refresh.conflicts(&req)
                || state.checks.conflicts(&req)
            {
                if pending.len() < 128 {
                    pending.push_back(req)
                } else {
                    let _ = req.respond(
                        Response::from_string(r#"{"error":"Refresh queue full"}"#)
                            .with_status_code(429),
                    );
                }
                continue;
            }
            if req.method().as_str() == "GET"
                && matches!(req.url().split('?').next(), Some("/ui" | "/ui/"))
            {
                // Boot the owner's page with the current registry. Loading a
                // static page does not renew the browser's idle deadline.
                let definitions = state
                    .data
                    .as_ref()
                    .filter(|_| state.admin.active(admin::session_id(&req)))
                    .map(|data| &data["config"]["mcp"])
                    .unwrap_or(&Value::Null);
                let metadata = dashboard::metadata(definitions, &state.extensions);
                let _ = req.respond(web::page(metadata));
                continue;
            }
            if let Some(page) = web::route(&mut req, &state.extensions) {
                let _ = req.respond(page);
                continue;
            }
            let was_locked = state.data.is_none();
            let (code, body) = state.respond(vault, &mut req, writer, edits.active());
            if was_locked != state.data.is_none() {
                keepalive.poll(&mut state, home, path, None);
            }
            let Some(req) = state.admin.submit_password(req) else {
                continue;
            };
            if let Some(job) = state.admin.page.take() {
                state.admin.deliveries.push((job, Some(req)));
                continue;
            }
            if let Some(edit) = state.admin.edit.take() {
                edits.submit(edit, req);
                continue;
            }
            if let Some(report) = state.admin.check.take() {
                state.checks.submit(report, req);
                continue;
            }
            if let Some(job) = state.refresh.next.take() {
                state.refresh.running.push((job, req));
                continue;
            }
            if state.sessions.awaiting_edit_reply() {
                modified = None;
                state.sessions.reply_to_edit(req, (code, body));
                continue;
            }
            if state.sessions.deferred() {
                state.sessions.submit(req);
                continue;
            }
            if state.data.is_none() {
                state.sessions.reconcile(home, None)
            }
            (req, code, body, None)
        };
        let mut encoded_grant = None;
        if req.method().as_str() == "POST"
            && (code != 429 || service_error.is_some())
            && let Some(rest) = req
                .url()
                .split('?')
                .next()
                .and_then(|p| p.strip_prefix("/v1/profiles/"))
            && let Ok(ProfilePath {
                service: svc,
                name: profile,
                action: Some("credentials"),
            }) = profile_path(rest)
            && let Some(data) = &state.data
            && let Some(key) = request_key(&req, data, &state.sessions.token)
        {
            let outcome = if code == 200 {
                if let Some(original) = data["credentials"][svc.as_ref()][profile.as_ref()].as_str()
                {
                    encoded_grant = encode_indexed_string(&body, original);
                }
                "ok".to_owned()
            } else {
                service_error
                    .or_else(|| body["code"].as_str())
                    .unwrap_or("error")
                    .to_ascii_lowercase()
            };
            if code == 200 || code == 409 || service_error.is_some_and(|e| e != "error") {
                Audit::new(state.json, key, "credentials", &svc, &profile)
                    .log(&outcome, body["refreshed"].as_bool());
            }
            usage.record(
                path,
                crate::usage::Event {
                    svc: &svc,
                    profile: &profile,
                    command: &req.combined_header("X-Agentio-Command"),
                    host: &req.combined_header("X-Agentio-Host"),
                    id: key["id"].as_str().unwrap_or(""),
                    name: key["name"].as_str().unwrap_or(""),
                    version: &req.combined_header("X-Agentio-Version"),
                    outcome: &outcome,
                    refreshed: body["refreshed"].as_bool(),
                },
            );
        }
        if state.admin.dirty
            || body["refreshed"] == true
            || (200..300).contains(&code)
                && matches!(req.method().as_str(), "PUT" | "PATCH" | "DELETE")
        {
            modified = None;
            state.admin.dirty = false;
        }
        respond_with_cookie(
            req,
            code,
            encoded_grant.unwrap_or_else(|| body.to_string()),
            state.admin.cookie.take(),
        );
    }
    shutdown(json, stopping.load(Ordering::Relaxed), || {
        drop(server);
        usage.close();
        drop(keepalive);
        drop(pending);
        state.sessions.shutdown(home);
        state.admin.lock();
        drop(registration);
    })
}

fn cannot_manage() -> Error {
    Error("PERMISSION_DENIED","This token may not manage profiles\nSuggestion: Ask the hub owner to allow this key to manage profiles".into())
}
fn manages(k: &Value) -> bool {
    k.get("canManageProfiles").unwrap_or(&k["canAddProfiles"]) == true
}
fn parse_object(bytes: &[u8], allow_empty: bool) -> Result<Value> {
    let text = crate::services::fetch_text(bytes);
    if allow_empty && text.trim_matches(js_space).is_empty() {
        return Ok(json!({}));
    }
    let body = parse_bounded(text.as_bytes()).map_err(|_| invalid("Body must be JSON"))?;
    if !body.is_object() {
        return Err(invalid("Body must be a JSON object"));
    }
    Ok(body)
}
fn enabled(url: &str, key: &str) -> bool {
    url.split_once('?')
        .and_then(|(_, q)| url::form_urlencoded::parse(q.as_bytes()).find(|(k, _)| k == key))
        .is_none_or(|(_, v)| v != "false")
}

struct ProfilePath<'a> {
    service: std::borrow::Cow<'a, str>,
    name: std::borrow::Cow<'a, str>,
    action: Option<&'a str>,
}

fn decode_segment(segment: &str) -> Result<std::borrow::Cow<'_, str>> {
    let malformed = || Error("API_ERROR", "URI error".into());
    for (i, _) in segment.match_indices('%') {
        if !segment
            .as_bytes()
            .get(i + 1..i + 3)
            .is_some_and(|pair| pair.iter().all(u8::is_ascii_hexdigit))
        {
            return Err(malformed());
        }
    }
    percent_encoding::percent_decode_str(segment)
        .decode_utf8()
        .map_err(|_| malformed())
}

fn profile_path(rest: &str) -> Result<ProfilePath<'_>> {
    let missing = || Error("NOT_FOUND", "Not found".into());
    let mut parts = rest.split('/');
    let svc = parts.next().ok_or_else(missing)?;
    let id = parts.next().ok_or_else(missing)?;
    let action = parts.next();
    if svc.is_empty() || id.is_empty() || action == Some("") || parts.next().is_some() {
        return Err(missing());
    }
    let service = decode_segment(svc)?;
    if !is_service_id(&service) {
        return Err(missing());
    }
    Ok(ProfilePath {
        service,
        name: decode_segment(id)?,
        action,
    })
}

fn is_service_id(id: &str) -> bool {
    crate::plugins::identifier(id) && id != "constructor"
}

// Dashboard and remote writes share the same JSON envelope. Validate
// every value, but only materialize the fields used by the requested change.
// In particular, a rename takes precedence over description and flag edits.
struct ObjectBody<'a>(HashMap<String, &'a serde_json::value::RawValue>);

impl<'a> ObjectBody<'a> {
    fn parse(text: &'a str) -> Result<Self> {
        let invalid_json = |_| invalid("Body must be JSON");
        if !text
            .trim_start_matches([' ', '\t', '\r', '\n'])
            .starts_with('{')
        {
            serde_json::from_str::<&serde_json::value::RawValue>(text).map_err(invalid_json)?;
            return Err(invalid("Body must be a JSON object"));
        }
        // Keep the last occurrence, including an explicit null.
        serde_json::from_str(text).map(Self).map_err(invalid_json)
    }

    fn string(&self, key: &str) -> Result<Option<String>> {
        self.0
            .get(key)
            .map(|value| {
                if !value.get().starts_with('"') {
                    return Err(invalid(format!("{key} must be a string")));
                }
                serde_json::from_str(value.get()).map_err(|_| invalid("Body must be JSON"))
            })
            .transpose()
    }

    fn flag(&self, key: &str) -> Result<Option<bool>> {
        self.0
            .get(key)
            .map(|value| match value.get() {
                "true" => Ok(true),
                "false" => Ok(false),
                _ => Err(invalid(format!("{key} must be true or false"))),
            })
            .transpose()
    }

    fn credentials(&self) -> Result<Value> {
        if let Some(raw) = self.0.get("credentials")
            && raw.get().starts_with('{')
        {
            // Credentials go into the vault in full. Never project or
            // substitute their contents if the document cannot be stored.
            let value =
                parse_bounded(raw.get().as_bytes()).map_err(|_| invalid("Body must be JSON"))?;
            if value.as_object().is_some_and(|fields| !fields.is_empty()) {
                return Ok(value);
            }
        }
        Err(invalid("credentials must be a non-empty object"))
    }
}

enum ProfileWrite {
    Save {
        credentials: Value,
        read_only: Option<bool>,
        replace_only: bool,
    },
    Rename(String),
    Delete,
}
impl ProfileWrite {
    fn action(&self) -> &'static str {
        match self {
            Self::Save { .. } => "save",
            Self::Rename(_) => "rename",
            Self::Delete => "delete",
        }
    }

    fn parse(req: &Request, target: &ProfilePath<'_>) -> Result<Self> {
        let svc = &target.service;
        let id = &target.name;
        let edit = match req.method().as_str() {
            "PUT" => {
                if crate::plugins::session(svc).is_some() {
                    return Err(invalid(format!(
                        "{svc} profiles are added by pairing\nSuggestion: Run: agentio {svc} profile add --profile {id}"
                    )));
                }
                let text = crate::services::fetch_text(req.body());
                let body = ObjectBody::parse(&text)?;
                let read_only = body.flag("readOnly")?;
                let replace_only = body.flag("replaceOnly")?.unwrap_or(false);
                Self::Save {
                    credentials: body.credentials()?,
                    read_only,
                    replace_only,
                }
            }
            "PATCH" => {
                let text = crate::services::fetch_text(req.body());
                let name = ObjectBody::parse(&text)?
                    .string("name")?
                    .ok_or_else(|| invalid("name must be a string"))?;
                Self::Rename(name)
            }
            "DELETE" => Self::Delete,
            _ => return Err(invalid("Unknown profile method")),
        };
        Ok(edit)
    }
}

fn write_profile(
    writer: Option<Store>,
    edit: ProfileWrite,
    svc: &str,
    id: &str,
    key: &Value,
    sessions: &mut sessions::Sessions,
) -> Result<(u16, Value)> {
    let mut store = writer.ok_or_else(cannot_manage)?;
    let kid = key["id"].clone();
    let profiles = &store.data["config"]["profiles"][svc];
    let index = crate::profiles::stored_index(profiles, id)?;
    if index.is_none() && !matches!(edit, ProfileWrite::Save { .. }) {
        return Err(crate::profiles::missing(svc, id));
    }
    if index.is_some() && !allowed(key, svc, id) {
        return Err(Error(
            "PERMISSION_DENIED",
            format!(
                "This token is not allowed to use {svc}/{id}\nSuggestion: Ask the hub owner to widen this key, or choose a name it already covers"
            ),
        ));
    }
    let response = match edit {
        ProfileWrite::Rename(_) | ProfileWrite::Delete => {
            let to = match &edit {
                ProfileWrite::Rename(name) => Some(name.as_str()),
                _ => None,
            };
            if crate::plugins::session(svc).is_some() {
                sessions.edit_profile(&mut store, id, to)?;
            } else {
                crate::profiles::commit_edit(&mut store, svc, id, to)?;
            }
            match to {
                Some(name) => (200, json!({"service":svc,"name":name})),
                None => (204, Value::Null),
            }
        }
        ProfileWrite::Save {
            credentials,
            read_only,
            replace_only,
        } => {
            if index.is_none() && replace_only {
                return Err(crate::profiles::gone(svc, id));
            }
            let ro = crate::profiles::put(&mut store.data, svc, id, credentials, read_only, None)?;
            for k in store.data["config"]
                .get_mut("apiKeys")
                .and_then(Value::as_array_mut)
                .into_iter()
                .flatten()
            {
                if k["id"] == kid
                    && let Some(scope) = k["allowedProfiles"].as_array_mut()
                {
                    let new_ref = json!(format!("{svc}/{id}"));
                    if !scope.contains(&new_ref) {
                        scope.push(new_ref);
                    }
                }
            }
            store.save()?;
            (201, json!({"service":svc,"name":id,"readOnly":ro}))
        }
    };
    Ok(response)
}

// Object spread splits a JS string into UTF-16 units. Rust strings cannot
// represent isolated surrogate halves, but JSON can escape them. Only visit
// indices remaining in the authorized, redacted response.
fn encode_indexed_string(body: &Value, original: &str) -> Option<String> {
    use serde_json::value::RawValue;
    let visible = body["credentials"].as_object()?;
    if !original.chars().any(|c| c.len_utf16() == 2) {
        return None;
    }
    let mut fields = std::collections::BTreeMap::new();
    for (index, unit) in original.encode_utf16().enumerate() {
        let Some(value) = visible.get(&index.to_string()) else {
            continue;
        };
        let raw = if char::from_u32(u32::from(unit)).is_none() {
            format!(r#""\u{unit:04x}""#)
        } else {
            value.to_string()
        };
        fields.insert(index, RawValue::from_string(raw).ok()?);
    }
    let mut envelope = std::collections::BTreeMap::new();
    for (key, value) in body.as_object()? {
        let raw = if key == "credentials" {
            serde_json::value::to_raw_value(&fields)
        } else {
            serde_json::value::to_raw_value(value)
        };
        envelope.insert(key, raw.ok()?);
    }
    serde_json::to_string(&envelope).ok()
}

fn public_credentials(extensions: &Value, svc: &str, credentials: &Value) -> Value {
    crate::plugins::lookup(svc)
        .map(|p| p.public_credentials(credentials))
        .unwrap_or_else(|| {
            let profile = &extensions["external"][svc]["spec"]["profile"];
            let mut result = if profile.is_object() && !profile["refresh"].is_array() {
                credentials.clone()
            } else {
                // Both MCP and refreshable SDK plugins filter enumerable fields.
                crate::lifecycle::credential_fields(credentials).into_owned()
            };
            if let Some(obj) = result.as_object_mut() {
                for field in crate::google::items(profile, "refresh")
                    .iter()
                    .filter_map(Value::as_str)
                {
                    obj.remove(field);
                }
                obj.remove("refreshToken");
                obj.remove("clientSecret");
            }
            result
        })
}
