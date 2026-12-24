mod admin;
mod dashboard;
mod definitions;
mod passkeys;
mod sessions;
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

fn authenticate<'a>(request: &Request, data: &'a Value) -> Option<&'a Value> {
    let auth = request
        .headers()
        .iter()
        .find(|h| h.field.equiv("Authorization"))?
        .value
        .as_str();
    let parts = auth
        .strip_prefix("Bearer agio1.")?
        .split('.')
        .collect::<Vec<_>>();
    let [meta, secret] = parts.as_slice() else {
        return None;
    };
    let meta: Value = serde_json::from_slice(&B64.decode(meta).ok()?).ok()?;
    if meta["v"] != 1 || !meta["url"].is_string() || !meta["kid"].is_string() || secret.is_empty() {
        return None;
    }
    let k = data["config"]["apiKeys"]
        .as_array()?
        .iter()
        .find(|v| v["id"] == meta["kid"])?;
    let hash = format!("{:x}", Sha256::digest(secret.as_bytes()));
    bool::from(hash.as_bytes().ct_eq(k["secretHash"].as_str()?.as_bytes())).then_some(k)
}
fn allowed(key: &Value, svc: &str, id: &str) -> bool {
    key["allowedProfiles"] == "*"
        || key["allowedProfiles"]
            .as_array()
            .is_some_and(|s| s.iter().any(|r| r == &format!("{svc}/{id}")))
}
fn list(data: &Value, key: &Value) -> Value {
    let mut profiles = vec![];
    for (svc, entries) in data["config"]["profiles"].as_object().into_iter().flatten() {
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
struct State {
    extensions: Value,
    admin: admin::Admin,
    sessions: sessions::Sessions,
    started: Instant,
    data: Option<Value>,
    limits: HashMap<String, (Instant, u64)>,
}
impl State {
    fn respond(&mut self, home: &Path, req: &mut Request) -> (u16, Value) {
        let raw = req.url().to_owned();
        let path = raw.split('?').next().unwrap_or("");
        let method = req.method().as_str();
        if path.starts_with("/ui/api/") || path == "/v1/device" || path == "/v1/device/token" {
            return match self
                .admin
                .handle(home, req, path, &mut self.data, &mut self.sessions)
            {
                Ok(result) => result,
                Err(Error(code, msg)) => (
                    match code {
                        "AUTH_FAILED" => 401,
                        "PERMISSION_DENIED" => 403,
                        "NOT_FOUND" | "PROFILE_NOT_FOUND" => 404,
                        "RATE_LIMITED" => 429,
                        "VAULT_LOCKED" => 423,
                        "INVALID_PARAMS" => 400,
                        _ => 500,
                    },
                    json!({"error":msg,"code":code}),
                ),
            };
        }
        if path == "/health" && method == "GET" {
            return (
                200,
                json!({"status":"ok","version":env!("CARGO_PKG_VERSION"),"timestamp":chrono::Utc::now().timestamp_millis(),"uptime":self.started.elapsed().as_millis(),"locked":self.data.is_none()}),
            );
        }
        let Some(data) = &self.data else {
            return (423, json!({"error":"Vault locked"}));
        };
        let local = json!({"id":"local","allowedProfiles":"*","canManageProfiles":true,"requestsPerMinute":null});
        let owner = (path.starts_with("/v1/sessions/") || path == "/v1/profiles")
            && self.sessions.local(req);
        let Some(key) = (if owner {
            Some(&local)
        } else {
            authenticate(req, data)
        }) else {
            return (401, json!({"error":"Unauthorized"}));
        };
        let limit = key
            .get("requestsPerMinute")
            .map_or(120, |v| v.as_u64().unwrap_or_default());
        let counter = self
            .limits
            .entry(key["id"].as_str().unwrap_or_default().into())
            .or_insert((Instant::now(), 0));
        if counter.0.elapsed() >= Duration::from_secs(60) {
            *counter = (Instant::now(), 0);
        }
        if limit > 0 && counter.1 >= limit {
            return (429, json!({"error":"Rate limited"}));
        }
        counter.1 += 1;
        if path.starts_with("/v1/sessions/") {
            return match self
                .sessions
                .route(home, req, path, data, key, self.admin.password())
            {
                Ok((status, v)) => {
                    if v["state"] == "paired" {
                        self.admin.dirty = true
                    }
                    (status, v)
                }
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
            return definitions::route(home, req, id, data, key, self.admin.password());
        }
        if path == "/v1/profiles" && method == "GET" {
            return (200, list(data, key));
        }
        if let ["", "v1", "profiles", svc, id] = path.split('/').collect::<Vec<_>>().as_slice()
            && matches!(method, "PUT" | "PATCH" | "DELETE")
        {
            if !manages(key) {
                return (403, json!({"error":"Managing profiles is not permitted"}));
            }
            return match write_profile(home, req, svc, id, self.admin.password(), &self.extensions)
            {
                Ok(result) => result,
                Err(Error(code, message)) => (
                    match code {
                        "PERMISSION_DENIED" => 403,
                        "PROFILE_NOT_FOUND" => 404,
                        "INVALID_PARAMS" => 400,
                        _ => 500,
                    },
                    json!({"code":code,"error":message}),
                ),
            };
        }
        if let ["", "v1", "profiles", svc, id, "credentials"] =
            path.split('/').collect::<Vec<_>>().as_slice()
            && method == "POST"
        {
            let svc = percent_encoding::percent_decode_str(svc).decode_utf8_lossy();
            let id = percent_encoding::percent_decode_str(id).decode_utf8_lossy();
            let external = self.extensions["external"][svc.as_ref()]["spec"]["profile"].is_object();
            // OAuth refresh tokens and daemon sessions must never leave the vault.
            if (svc != "secrets"
                && (svc == "whatsapp"
                    || (crate::plugins::lookup(&svc).is_none()
                        && !external
                        && !data["config"]["mcp"][svc.as_ref()].is_object())))
                || !allowed(key, &svc, &id)
            {
                return (403, json!({"error":"Access denied"}));
            }
            let entry = data["config"]["profiles"][svc.as_ref()]
                .as_array()
                .into_iter()
                .flatten()
                .find(|e| vault::name(e) == Some(id.as_ref()));
            let credentials = &data["credentials"][svc.as_ref()][id.as_ref()];
            if let Some(e) = entry
                && credentials.is_object()
            {
                let refresh = !raw
                    .split_once('?')
                    .is_some_and(|(_, q)| q.split('&').any(|kv| kv == "refresh=false"));
                let mut lifecycle = crate::plugins::lookup(&svc).and_then(|p| p.refresh);
                if lifecycle.is_none() && data["config"]["mcp"][svc.as_ref()].is_object() {
                    lifecycle = Some(crate::mcp::refresh)
                }
                if refresh {
                    let result = if external {
                        crate::external::refresh(&self.extensions, &svc, credentials, 600000)
                    } else if let Some(update) = lifecycle {
                        update(credentials, 600000)
                    } else {
                        Ok(None)
                    };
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
                                .and_then(|v| {
                                    v.iter().find(|p| vault::name(p) == Some(id.as_ref()))
                                });
                            let Some(profile) = entry else {
                                return (404, json!({"error":"Profile no longer exists"}));
                            };
                            let ro = fresh["readOnly"] == true || profile["readOnly"] == true;
                            if store.data["credentials"][svc.as_ref()][id.as_ref()] != *credentials
                            {
                                return (
                                    409,
                                    json!({"error":"Credentials changed during refresh"}),
                                );
                            }
                            let public = public_credentials(&self.extensions, &svc, &updated);
                            store.data["credentials"][svc.as_ref()][id.as_ref()] = updated;
                            if store.save().is_err() {
                                return (
                                    503,
                                    json!({"error":"Could not persist refreshed credentials"}),
                                );
                            }
                            return (
                                200,
                                json!({"service":svc,"name":id,"readOnly":ro,"refreshed":true,"credentials":public}),
                            );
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
                let credentials = public_credentials(&self.extensions, &svc, credentials);
                return (
                    200,
                    json!({"service":svc,"name":id,"readOnly":key["readOnly"]==true||e["readOnly"]==true,"refreshed":false,"credentials":credentials}),
                );
            }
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
        extensions: json!({"external":cat["external"]}),
        started: Instant::now(),
        data: load(),
        admin: admin::Admin::new(home, unlocked),
        sessions: sessions::Sessions::new(),
        limits: HashMap::new(),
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
    loop {
        let request = server
            .recv_timeout(Duration::from_secs(2))
            .map_err(|e| config(e.to_string()))?;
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
        state.sessions.reconcile(home, state.data.as_ref());
        let Some(mut req) = request else { continue };

        if req.method().as_str() == "GET"
            && matches!(req.url().split('?').next(), Some("/ui" | "/ui/"))
        {
            let page=Response::from_string(include_str!("daemon/index.html"))
                .with_header(Header::from_bytes("Content-Type","text/html; charset=utf-8").unwrap())
                .with_header(Header::from_bytes("Content-Security-Policy","default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'").unwrap());
            let _ = req.respond(page);
            continue;
        }
        let (code, body) = state.respond(home, &mut req);
        if state.data.is_none() {
            state.sessions.reconcile(home, None)
        }
        if code == 200
            && req.url().starts_with("/v1/sessions/whatsapp/")
            && req.url().ends_with("/media")
            && let Some(encoded) = body["bytes"].as_str()
        {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(encoded)
                .map_err(|_| config("Invalid media"))?;
            let name = crate::whatsapp::filename(&body);
            let mime = body["media"]["mimetype"]
                .as_str()
                .unwrap_or("application/octet-stream");
            let mut r = Response::from_data(bytes)
                .with_header(Header::from_bytes("Cache-Control", "no-store").unwrap());
            if !mime.contains(['\r', '\n'])
                && let Ok(h) = Header::from_bytes("Content-Type", mime)
            {
                r.add_header(h)
            }
            if let Ok(h) = Header::from_bytes(
                "Content-Disposition",
                format!("attachment; filename*=UTF-8''{}", crate::google::enc(&name)),
            ) {
                r.add_header(h)
            }
            let _ = req.respond(r);
            continue;
        }
        if req.method().as_str() == "POST"
            && req
                .url()
                .split('?')
                .next()
                .is_some_and(|s| s.ends_with("/credentials"))
            && let Some(data) = &state.data
            && let Some(key) = authenticate(&req, data)
            && let (Some(svc), Some(profile)) = (body["service"].as_str(), body["name"].as_str())
        {
            let header = |name: &'static str| {
                req.headers()
                    .iter()
                    .find(|h| h.field.equiv(name))
                    .map(|h| h.value.as_str())
                    .unwrap_or("")
            };
            crate::usage::record(
                Path::new(path),
                crate::usage::Event {
                    svc,
                    profile,
                    command: header("X-Agentio-Command"),
                    host: header("X-Agentio-Host"),
                    id: key["id"].as_str().unwrap_or(""),
                    name: key["name"].as_str().unwrap_or(""),
                    version: header("X-Agentio-Version"),
                    outcome: if code == 200 { "ok" } else { "error" },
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
    if svc != "secrets"
        && !(svc == "whatsapp" && method != "PUT")
        && !extensions["external"][&svc]["spec"]["profile"].is_object()
        && !store.data["config"]["mcp"][&svc].is_object()
        && crate::plugins::lookup(&svc).is_none()
    {
        return Err(invalid("Unknown service"));
    }
    let key = authenticate(req, &store.data)
        .filter(|k| manages(k))
        .ok_or_else(|| {
            Error(
                "PERMISSION_DENIED",
                "Managing profiles is not permitted".into(),
            )
        })?;
    let kid = key["id"].clone();
    let profiles = &store.data["config"]["profiles"][&svc];
    let index = profiles
        .as_array()
        .and_then(|v| v.iter().position(|e| vault::name(e) == Some(&id)));
    if index.is_some() && !allowed(key, &svc, &id) {
        return Err(Error("PERMISSION_DENIED", "Access denied".into()));
    }
    let response = match method.as_str() {
        "DELETE" => {
            crate::profiles::mutate_name(&mut store.data, &svc, &id, None)?;
            (204, Value::Null)
        }
        "PATCH" => {
            let to = body["name"]
                .as_str()
                .ok_or_else(|| invalid("Missing name"))?;
            crate::profiles::mutate_name(&mut store.data, &svc, &id, Some(to))?;
            (200, json!({"service":svc,"name":to}))
        }
        "PUT" => {
            if body["credentials"].as_object().is_none_or(|m| m.is_empty()) {
                return Err(invalid("Credentials must be a non-empty object"));
            }
            for k in ["readOnly", "replaceOnly"] {
                if body.get(k).is_some_and(|v| !v.is_boolean()) {
                    return Err(invalid(format!("{k} must be a boolean")));
                }
            }
            if index.is_none() && body["replaceOnly"] == true {
                return Err(Error(
                    "PROFILE_NOT_FOUND",
                    "Profile no longer exists".into(),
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
