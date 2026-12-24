mod admin;
mod audit;
use audit::Audit;
mod dashboard;
mod definitions;
mod keepalive;
mod limits;
mod passkeys;
mod sessions;
mod web;
use crate::{cli::*, vault};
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
use tiny_http::{Header, Request, Response, Server};

fn token_proof(token: &str) -> Option<(String, String)> {
    let mut parts = token.trim().split('.');
    if parts.next()? != "agio1" {
        return None;
    }
    let meta: Value = serde_json::from_slice(&B64.decode(parts.next()?).ok()?).ok()?;
    let secret = parts.next()?;
    if parts.next().is_some() || secret.is_empty() || meta["v"] != 1 || !meta["url"].is_string() {
        return None;
    }
    Some((
        meta["kid"].as_str()?.to_owned(),
        format!("{:x}", Sha256::digest(secret.as_bytes())),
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
fn touch_due(key: &Value, now: chrono::DateTime<chrono::Utc>) -> bool {
    key["lastUsedAt"]
        .as_str()
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .is_none_or(|last| now.signed_duration_since(last) >= chrono::Duration::minutes(1))
}

// The request may have raced a key rotation, revocation or a scope change.
// Reauthenticate under the writer lock and use the fresh vault for dispatch.
fn touch_key(
    home: &Path,
    request: &Request,
    pw: Option<&str>,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<Value> {
    let mut store = crate::store::Store::open_with(home.to_owned(), &Args::default(), pw)?;
    let revoked = || Error("AUTH_FAILED", "Unauthorized".into());
    let key = authenticate(request, &store.data).ok_or_else(revoked)?;
    if touch_due(key, now) {
        let id = key["id"].clone();
        let entry = store.data["config"]["apiKeys"]
            .as_array_mut()
            .and_then(|keys| keys.iter_mut().find(|k| k["id"] == id))
            .ok_or_else(revoked)?;
        crate::keys::normalize(entry);
        entry["lastUsedAt"] = now
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
            .into();
        store.save()?;
    }
    Ok(store.data)
}

fn allowed(key: &Value, svc: &str, id: &str) -> bool {
    key["allowedProfiles"] == "*"
        || key["allowedProfiles"]
            .as_array()
            .is_some_and(|s| s.iter().any(|r| r == &format!("{svc}/{id}")))
}
fn list(data: &Value, key: &Value, order: &Value) -> Value {
    let mut profiles = vec![];
    let services = data["config"]["profiles"]
        .as_object()
        .map(|p| vault::service_order(p, order))
        .unwrap_or_default();
    for svc in services {
        let entries = &data["config"]["profiles"][svc];
        for e in entries.as_array().into_iter().flatten() {
            let Some(id) = vault::name(e) else { continue };
            if !allowed(key, svc, id) {
                continue;
            }
            let mut item = json!({"service":svc,"name":id,"readOnly":key["readOnly"]==true||e["readOnly"]==true,"hasCredentials":!data["credentials"][svc][id].is_null()});
            if e["description"].is_string() {
                item["description"] = e["description"].clone();
            }
            profiles.push(item);
        }
    }
    let services = definitions::visible(data, &profiles);
    json!({"profiles":profiles,"services":services,"canManageProfiles":manages(key)})
}
fn error_response(Error(code, detail): Error) -> (u16, Value) {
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
struct State {
    json: bool,
    extensions: Value,
    admin: admin::Admin,
    sessions: sessions::Sessions,
    started: Instant,
    data: Option<Value>,
    limits: limits::Limits,
    bad_tokens: limits::Limits,
}
impl State {
    fn respond(&mut self, home: &Path, req: &mut Request) -> (u16, Value) {
        let raw = req.url().to_owned();
        let path = raw.split('?').next().unwrap_or("");
        let method = req.method().as_str();
        if path.starts_with("/ui/api/") || path == "/v1/device" || path == "/v1/device/token" {
            return match self.admin.handle(
                &self.extensions,
                home,
                req,
                path,
                &mut self.data,
                &mut self.sessions,
            ) {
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
        let Some(data) = &self.data else {
            return error_response(Error("VAULT_LOCKED", "Vault is locked on the hub".into()));
        };
        let local = json!({"id":"local","name":"local owner","allowedProfiles":"*","canManageProfiles":true,"requestsPerMinute":120});
        let owner = (path.starts_with("/v1/sessions/")
            || path == "/v1/profiles"
            || (matches!(method, "PATCH" | "DELETE")
                && path.starts_with("/v1/profiles/whatsapp/")))
            && self.sessions.local(req);
        let Some(key) = (if owner {
            Some(&local)
        } else {
            authenticate(req, data)
        }) else {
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
        let limit = key
            .get("requestsPerMinute")
            .map_or(120, |v| v.as_u64().unwrap_or_default());
        if !self
            .limits
            .allow(key["id"].as_str().unwrap_or_default(), limit)
        {
            return (
                429,
                json!({"code":"RATE_LIMITED","error":format!("More than {limit} requests a minute for this key, try again in a minute")}),
            );
        }
        let now = chrono::Utc::now();
        let (data, key) = if !owner && touch_due(key, now) {
            let updated = match touch_key(home, req, self.admin.password(), now) {
                Ok(updated) => updated,
                Err(Error("AUTH_FAILED", _)) => return (401, json!({"error":"Unauthorized"})),
                Err(_) => return (503, json!({"error":"Vault unavailable"})),
            };
            let current = self.data.insert(updated);
            let Some(fresh) = authenticate(req, current) else {
                return (401, json!({"error":"Unauthorized"}));
            };
            (&*current, fresh)
        } else {
            (data, key)
        };
        if path.starts_with("/v1/sessions/") {
            return match self.sessions.route(home, req, path, data, key, self.json) {
                Ok(result) => result,
                Err(Error(code, msg)) => (
                    match code {
                        "PERMISSION_DENIED" => 403,
                        "PROFILE_NOT_FOUND" | "NOT_FOUND" => 404,
                        "INVALID_PARAMS" => 400,
                        _ => 502,
                    },
                    json!({"error":msg,"code":code}),
                ),
            };
        }
        if let Some(id) = path.strip_prefix("/v1/services/") {
            return definitions::route(home, req, id, data, key, self.admin.password(), self.json);
        }
        if path == "/v1/profiles" && method == "GET" {
            return (200, list(data, key, &self.extensions["services"]));
        }
        if let ["", "v1", "profiles", svc, id] = path.split('/').collect::<Vec<_>>().as_slice()
            && matches!(method, "PUT" | "PATCH" | "DELETE")
        {
            if !manages(key) {
                return error_response(Error("PERMISSION_DENIED","This token may not manage profiles\nSuggestion: Ask the hub owner to allow this key to manage profiles".into()));
            }
            let action = match method {
                "PUT" => "save",
                "PATCH" => "rename",
                _ => "delete",
            };
            let result = write_profile(
                home,
                req,
                svc,
                id,
                self.admin.password(),
                &self.extensions,
                &mut self.sessions,
            );
            if let (Ok(service), Ok(name)) = (decode_name(svc), decode_name(id)) {
                Audit::new(self.json, key, action, &service, &name).finish(&result);
            }
            return match result {
                Ok(result) => result,
                Err(e) => error_response(e),
            };
        }
        let segments = path.split('/').collect::<Vec<_>>();
        let query = match (method, segments.as_slice()) {
            ("GET", ["", "v1", "profiles", svc, id]) => Some((*svc, *id, true)),
            ("POST", ["", "v1", "profiles", svc, id, "credentials"]) => Some((*svc, *id, false)),
            _ => None,
        };
        if let Some((svc, id, status_only)) = query {
            let svc = percent_encoding::percent_decode_str(svc).decode_utf8_lossy();
            let id = percent_encoding::percent_decode_str(id).decode_utf8_lossy();
            let Some(e) = crate::google::items(&data["config"]["profiles"], &svc)
                .iter()
                .find(|e| vault::name(e) == Some(id.as_ref()))
            else {
                return (
                    404,
                    json!({"code":"PROFILE_NOT_FOUND","error":format!("No {svc} profile \"{id}\""),"suggestion":format!("Run: agentio {svc} profile list")}),
                );
            };
            if !allowed(key, &svc, &id) {
                return (
                    403,
                    json!({"code":"PERMISSION_DENIED","error":format!("This token is not allowed to use {svc}/{id}")}),
                );
            }
            let ro = key["readOnly"] == true || e["readOnly"] == true;
            let status =
                |value: &str, read_only: bool| (200, json!({"status":value,"readOnly":read_only}));
            let credentials = &data["credentials"][svc.as_ref()][id.as_ref()];
            let external = self.extensions["external"][svc.as_ref()]["spec"]["profile"].is_object();
            if status_only && !credentials.is_object() {
                return status("no_creds", ro);
            }
            if svc == "whatsapp" {
                if status_only {
                    return status("ok", ro);
                }
                return (
                    404,
                    json!({"error":"whatsapp credentials never leave the daemon","code":"NOT_FOUND","suggestion":"Use agentio whatsapp commands, which run through the daemon"}),
                );
            }
            if !status_only
                && svc != "secrets"
                && crate::plugins::lookup(&svc).is_none()
                && !external
                && !data["config"]["mcp"][svc.as_ref()].is_object()
            {
                return (
                    404,
                    json!({"code":"NOT_FOUND","error":format!("Plugin \"{svc}\" is not installed on this hub")}),
                );
            }
            if !credentials.is_object() {
                return (
                    404,
                    json!({"code":"NOT_FOUND","error":format!("No credentials stored for {svc}/{id}"),"suggestion":"Add them on the hub host"}),
                );
            }
            let refresh = status_only
                || !raw
                    .split_once('?')
                    .is_some_and(|(_, q)| q.split('&').any(|kv| kv == "refresh=false"));
            if refresh {
                let result = crate::lifecycle::exchange(
                    &svc,
                    &id,
                    credentials,
                    data["config"]["mcp"][svc.as_ref()].is_object(),
                    &self.extensions,
                    crate::lifecycle::Refresh::Hub,
                );
                match result {
                    Ok(Some(updated)) => {
                        // The exchange happens outside the vault lock. Check the key and
                        // original credentials again before committing the new token.
                        let Ok(mut store) = crate::store::Store::open_with(
                            home.to_owned(),
                            &Args::default(),
                            self.admin.password(),
                        ) else {
                            return (503, json!({"error":"Vault unavailable"}));
                        };
                        let Some(fresh) =
                            authenticate(req, &store.data).filter(|k| allowed(k, &svc, &id))
                        else {
                            return (403, json!({"error":"Access denied"}));
                        };
                        let entry = store.data["config"]["profiles"][svc.as_ref()]
                            .as_array()
                            .and_then(|v| v.iter().find(|p| vault::name(p) == Some(id.as_ref())));
                        let Some(profile) = entry else {
                            return (404, json!({"error":"Profile no longer exists"}));
                        };
                        let ro = fresh["readOnly"] == true || profile["readOnly"] == true;
                        if store.data["credentials"][svc.as_ref()][id.as_ref()] != *credentials {
                            return (409, json!({"error":"Credentials changed during refresh"}));
                        }
                        store.data["credentials"][svc.as_ref()][id.as_ref()] = updated;
                        if store.save().is_err() {
                            return (
                                503,
                                json!({"error":"Could not persist refreshed credentials"}),
                            );
                        }
                        if status_only {
                            self.admin.dirty = true;
                            return status("ok", ro);
                        }
                        let public = public_credentials(
                            &self.extensions,
                            &svc,
                            &store.data["credentials"][svc.as_ref()][id.as_ref()],
                        );
                        return (
                            200,
                            json!({"service":svc,"name":id,"readOnly":ro,"refreshed":true,"credentials":public}),
                        );
                    }
                    Err(Error("TOKEN_EXPIRED" | "AUTH_EXPIRED", _)) if status_only => {
                        return status("needs_reauth", ro);
                    }
                    Err(Error(code, _)) => {
                        return (
                            502,
                            json!({"code":code,"error":"Credential refresh failed"}),
                        );
                    }
                    Ok(None) => (),
                }
            }
            if status_only {
                return status("ok", ro);
            }
            let credentials = public_credentials(&self.extensions, &svc, credentials);
            return (
                200,
                json!({"service":svc,"name":id,"readOnly":key["readOnly"]==true||e["readOnly"]==true,"refreshed":false,"credentials":credentials}),
            );
        }
        (404, json!({"error":"Not found"}))
    }
}
pub fn run(home: &Path, path: Option<&str>, a: &Args, cat: &Value) -> Result<()> {
    let record = home.join("daemon.json");
    if a.path[1] == "status" {
        let rec = fs::read(&record)
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .unwrap_or_default();
        let url = rec["url"].as_str().unwrap_or("http://127.0.0.1:7890");
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_millis(1500)))
            .max_redirects(0)
            .build()
            .into();
        let response = agent
            .get(format!("{url}/health"))
            .call()
            .ok()
            .and_then(|mut r| r.body_mut().read_json::<Value>().ok());
        let mut out = json!({"v":1,"event":"daemon","running":response.is_some(),"url":url});
        if let Some(v) = response {
            out["locked"] = v["locked"].clone();
            out["uptime"] = v["uptime"].clone();
        }
        if a.has("json") {
            println!("{out}");
        } else {
            if out["running"] != true {
                println!("! Daemon             — not running\n    fix: agentio daemon start");
            } else if out["locked"] == true {
                println!("! Daemon             — running, vault locked");
            } else {
                println!("✓ Daemon             — running");
            }
        }
        return Ok(());
    }
    let path = path.ok_or_else(|| Error("VAULT_NOT_CONFIGURED", "No vault configured".into()))?;
    let host = a
        .get("host")
        .map(str::to_owned)
        .or_else(|| env::var("AGENTIO_DAEMON_HOST").ok())
        .unwrap_or("127.0.0.1".into());
    let port = a
        .get("port")
        .map(str::to_owned)
        .or_else(|| env::var("AGENTIO_DAEMON_PORT").ok())
        .unwrap_or("7890".into())
        .parse::<u16>()
        .map_err(|_| invalid("Invalid port"))?;
    let server = Server::http((host.as_str(), port)).map_err(|e| config(e.to_string()))?;
    let addr = server
        .server_addr()
        .to_ip()
        .ok_or_else(|| config("Missing listen address"))?;
    let url = format!(
        "http://{}",
        if addr.ip().is_unspecified() {
            format!("127.0.0.1:{}", addr.port())
        } else {
            addr.to_string()
        }
    );
    let unlocked = env::var("AGENTIO_PASSPHRASE").is_ok_and(|s| !s.is_empty());
    let load = || {
        if unlocked {
            vault::read(home, path)
        } else {
            None
        }
    };
    let mut state = State {
        json: a.has("json"),
        extensions: json!({"services":cat["services"],"external":cat["external"]}),
        started: Instant::now(),
        data: load(),
        admin: admin::Admin::new(home, unlocked),
        sessions: sessions::Sessions::new(),
        limits: Default::default(),
        bad_tokens: Default::default(),
    };
    if unlocked && state.data.is_none() {
        return Err(Error("AUTH_FAILED", "Cannot unlock vault".into()));
    }
    if !unlocked && home.join("passkeys.json").exists() {
        let dir = home.to_owned();
        std::thread::spawn(move || {
            let _ = passkeys::page(&dir, false);
        });
    }
    let stopping = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    for signal in [signal_hook::consts::SIGINT, signal_hook::consts::SIGTERM] {
        signal_hook::flag::register(signal, stopping.clone())?;
    }
    let stamp = || fs::metadata(path).and_then(|m| m.modified()).ok();
    let mut modified = stamp();
    crate::store::private(
        &record,
        json!({"pid":std::process::id(),"url":url,"token":state.sessions.token})
            .to_string()
            .as_bytes(),
        false,
    )?;
    if a.has("json") {
        println!(
            "{}",
            json!({"v":1,"event":"listening","url":url,"locked":state.data.is_none()})
        );
    } else {
        println!("Daemon API listening on {addr}");
    }
    state.sessions.reconcile(home, state.data.as_ref());
    let mut pending = std::collections::VecDeque::new();
    let mut keepalive = keepalive::Keepalive::default();
    keepalive.poll(&mut state, home, Path::new(path), None);
    while !stopping.load(std::sync::atomic::Ordering::Relaxed) {
        let request = if pending.front().is_some_and(|r| !keepalive.conflicts(r)) {
            pending.pop_front()
        } else {
            server
                .recv_timeout(
                    keepalive
                        .interval(state.sessions.interval())
                        .min(Duration::from_millis(200)),
                )
                .map_err(|e| config(e.to_string()))?
        };
        if stopping.load(std::sync::atomic::Ordering::Relaxed) {
            break;
        }
        let current = stamp();
        if current != modified || current.is_none() {
            state.data = state.admin.password().and_then(|pw| {
                crate::store::Store::open_with(home.to_owned(), &Args::default(), Some(pw))
                    .ok()
                    .map(|s| s.data)
            });
            if state.data.is_none() {
                state.admin.lock()
            }
            modified = current;
        }
        if keepalive.poll(&mut state, home, Path::new(path), request.as_ref()) {
            modified = None;
        }
        state.sessions.reconcile(home, state.data.as_ref());
        if let Some(data) = state.data.as_mut()
            && state
                .sessions
                .advance_pairings(home, data, state.admin.password())
        {
            modified = None;
        }
        state.sessions.poll(state.data.as_ref());
        let Some(mut req) = request else { continue };

        // Defer only consumers of the in-flight profile. Waiting requests
        // authenticate against current grants when they actually run.
        if keepalive.conflicts(&req) {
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
        if let Some(page) = web::route(&mut req, &state.extensions) {
            let _ = req.respond(page);
            continue;
        }
        let was_locked = state.data.is_none();
        let (code, body) = state.respond(home, &mut req);
        if was_locked != state.data.is_none() {
            keepalive.poll(&mut state, home, Path::new(path), None);
        }
        if state.sessions.deferred() {
            state.sessions.submit(req);
            continue;
        }
        if state.data.is_none() {
            state.sessions.reconcile(home, None)
        }
        if req.method().as_str() == "POST"
            && code != 429
            && let Some(route) = req
                .url()
                .split('?')
                .next()
                .and_then(|p| p.strip_prefix("/v1/profiles/"))
                .and_then(|p| p.strip_suffix("/credentials"))
            && let Some((svc, id)) = route.split_once('/')
            && !id.contains('/')
            && !svc.is_empty()
            && let Ok(profile) = decode_name(id)
            && let Some(data) = &state.data
            && let Some(key) = authenticate(&req, data)
        {
            let svc = percent_encoding::percent_decode_str(svc).decode_utf8_lossy();
            let outcome = if code == 200 {
                "ok".to_owned()
            } else {
                body["code"]
                    .as_str()
                    .unwrap_or("error")
                    .to_ascii_lowercase()
            };
            let header = |name: &'static str| {
                req.headers()
                    .iter()
                    .find(|h| h.field.equiv(name))
                    .map(|h| h.value.as_str())
                    .unwrap_or("")
            };
            if code == 200 || code == 502 {
                Audit::new(state.json, key, "credentials", &svc, &profile)
                    .log(&outcome, body["refreshed"].as_bool());
            }
            crate::usage::record(
                Path::new(path),
                crate::usage::Event {
                    svc: &svc,
                    profile: &profile,
                    command: header("X-Agentio-Command"),
                    host: header("X-Agentio-Host"),
                    id: key["id"].as_str().unwrap_or(""),
                    name: key["name"].as_str().unwrap_or(""),
                    version: header("X-Agentio-Version"),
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
        let mut response = Response::from_string(if code == 204 {
            String::new()
        } else {
            body.to_string()
        })
        .with_status_code(code)
        .with_header(Header::from_bytes("Content-Type", "application/json").unwrap())
        .with_header(Header::from_bytes("Cache-Control", "no-store").unwrap());
        if let Some(cookie) = state.admin.cookie.take() {
            response.add_header(Header::from_bytes("Set-Cookie", cookie).unwrap())
        }
        let _ = req.respond(response);
    }
    drop(server);
    drop(keepalive);
    drop(pending);
    state.sessions.shutdown(home);
    state.admin.lock();
    if fs::read(&record)
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .is_some_and(|v| v["pid"] == std::process::id())
    {
        let _ = fs::remove_file(record);
    }
    if a.has("json") {
        println!("{}", json!({"v":1,"event":"stopped"}))
    } else {
        println!("Daemon stopped")
    }
    Ok(())
}

fn manages(k: &Value) -> bool {
    k.get("canManageProfiles").unwrap_or(&k["canAddProfiles"]) == true
}
fn decode_name(segment: &str) -> Result<String> {
    let id = percent_encoding::percent_decode_str(segment)
        .decode_utf8()
        .map_err(|_| invalid("Invalid profile encoding"))?
        .into_owned();
    crate::profiles::validate(&id)?;
    Ok(id)
}
fn write_profile(
    home: &Path,
    req: &mut Request,
    svc: &str,
    id: &str,
    pw: Option<&str>,
    extensions: &Value,
    sessions: &mut sessions::Sessions,
) -> Result<(u16, Value)> {
    use std::io::Read;
    let method = req.method().as_str().to_owned();
    let body = if method == "DELETE" {
        Value::Null
    } else {
        let mut bytes = Vec::new();
        req.as_reader().take(1_048_577).read_to_end(&mut bytes)?;
        if bytes.len() > 1_048_576 {
            return Err(invalid("Request too large"));
        }
        serde_json::from_slice(&bytes).map_err(|_| invalid("Expected JSON"))?
    };
    let id = decode_name(id)?;
    let svc = decode_name(svc)?;
    // Open under the write lock and authenticate again against the current
    // key. A cached grant cannot survive revocation or a concurrent rename.
    let mut store = crate::store::Store::open_with(home.to_owned(), &Args::default(), pw)?;
    if svc == "whatsapp" && method == "PUT" {
        return Err(invalid(format!(
            "whatsapp profiles are added by pairing\nSuggestion: Run: agentio whatsapp profile add --profile {id}"
        )));
    }
    if !(method == "DELETE"
        && !crate::google::items(&store.data["config"]["profiles"], &svc).is_empty())
        && svc != "secrets"
        && !(svc == "whatsapp" && method != "PUT")
        && !extensions["external"][&svc]["spec"]["profile"].is_object()
        && !store.data["config"]["mcp"][&svc].is_object()
        && crate::plugins::lookup(&svc).is_none()
    {
        return Err(invalid("Unknown service"));
    }
    let owner = json!({"id":"local","allowedProfiles":"*","canManageProfiles":true});
    let key = if svc == "whatsapp"
        && matches!(method.as_str(), "PATCH" | "DELETE")
        && sessions.local(req)
    {
        &owner
    } else {
        authenticate(req, &store.data)
            .filter(|k| manages(k))
            .ok_or_else(|| {
                Error(
                    "PERMISSION_DENIED",
                    "Managing profiles is not permitted".into(),
                )
            })?
    };
    let kid = key["id"].clone();
    let profiles = &store.data["config"]["profiles"][&svc];
    let index = profiles
        .as_array()
        .and_then(|v| v.iter().position(|e| vault::name(e) == Some(&id)));
    if index.is_some() && !allowed(key, &svc, &id) {
        return Err(Error(
            "PERMISSION_DENIED",
            format!(
                "This token is not allowed to use {svc}/{id}\nSuggestion: Ask the hub owner to widen this key, or choose a name it already covers"
            ),
        ));
    }
    if svc == "whatsapp" {
        let to = if method == "PATCH" {
            Some(
                body["name"]
                    .as_str()
                    .ok_or_else(|| invalid("name must be a string"))?,
            )
        } else {
            None
        };
        sessions.edit_profile(&mut store, &id, to)?;
        return Ok(match to {
            Some(name) => (200, json!({"service":svc,"name":name})),
            None => (204, Value::Null),
        });
    }
    let response = match method.as_str() {
        "DELETE" => {
            crate::profiles::mutate_name(&mut store.data, &svc, &id, None)?;
            (204, Value::Null)
        }
        "PATCH" => {
            let to = body["name"]
                .as_str()
                .ok_or_else(|| invalid("name must be a string"))?;
            crate::profiles::mutate_name(&mut store.data, &svc, &id, Some(to))?;
            (200, json!({"service":svc,"name":to}))
        }
        "PUT" => {
            if body["credentials"].as_object().is_none_or(|m| m.is_empty()) {
                return Err(invalid("credentials must be a non-empty object"));
            }
            for k in ["readOnly", "replaceOnly"] {
                if body.get(k).is_some_and(|v| !v.is_boolean()) {
                    return Err(invalid(format!("{k} must be true or false")));
                }
            }
            if index.is_none() && body["replaceOnly"] == true {
                return Err(Error(
                    "PROFILE_NOT_FOUND",
                    format!(
                        "Profile \"{id}\" no longer exists for {svc}\nSuggestion: Add it again with: agentio {svc} profile add"
                    ),
                ));
            }
            let list = &mut store.data["config"]["profiles"][&svc];
            if list.is_null() {
                *list = json!([]);
            }
            let entries = list
                .as_array_mut()
                .ok_or_else(|| config("Invalid profiles"))?;
            let index = index.unwrap_or_else(|| {
                entries.push(json!({"name":id}));
                entries.len() - 1
            });
            let p = &mut entries[index];
            if p.is_string() {
                *p = json!({"name":id});
            }
            if let Some(flag) = body["readOnly"].as_bool() {
                if flag {
                    p["readOnly"] = true.into();
                } else {
                    p.as_object_mut()
                        .ok_or_else(|| config("Invalid profile"))?
                        .remove("readOnly");
                }
            }
            let ro = p["readOnly"] == true;
            store.data["credentials"][&svc][&id] = body["credentials"].clone();
            for k in store.data["config"]["apiKeys"]
                .as_array_mut()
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
            (201, json!({"service":svc,"name":id,"readOnly":ro}))
        }
        _ => return Err(invalid("Unknown profile method")),
    };
    store.save()?;
    if method == "PATCH"
        && let Some(to) = body["name"].as_str()
    {
        crate::usage::rename(&store.path, &svc, &id, to)
    }
    Ok(response)
}

fn public_credentials(extensions: &Value, svc: &str, credentials: &Value) -> Value {
    crate::plugins::lookup(svc)
        .map(|p| p.public_credentials(credentials))
        .unwrap_or_else(|| {
            let mut result = credentials.clone();
            if svc != "secrets"
                && let Some(obj) = result.as_object_mut()
            {
                for field in
                    crate::google::items(&extensions["external"][svc]["spec"]["profile"], "refresh")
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
