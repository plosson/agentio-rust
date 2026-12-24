use super::*;
use crate::{keys, login, store::Store};
use std::io::Read;
use zeroize::Zeroizing;
struct Pending {
    started: Instant,
    view: Value,
    answer: Value,
    proof: Option<(String, String)>,
    default_name: bool,
}
#[derive(Default)]
pub(super) struct Admin {
    passkeys: passkeys::Passkeys,
    resident: Option<Zeroizing<String>>,
    sessions: HashMap<String, Instant>,
    requests: HashMap<String, Pending>,
    attempts: super::limits::Limits,
    failures: super::limits::Limits,
    options: super::limits::Limits,
    devices: super::limits::Limits,
    pub cookie: Option<String>,
    pub dirty: bool,
}
pub(super) fn header<'a>(req: &'a Request, k: &'static str) -> &'a str {
    req.headers()
        .iter()
        .find(|h| h.field.equiv(k))
        .map(|h| h.value.as_str())
        .unwrap_or("")
}
fn read(req: &mut Request) -> Result<Value> {
    let mut bytes = Vec::new();
    req.as_reader().take(65537).read_to_end(&mut bytes)?;
    if bytes.len() > 65536 {
        return Err(invalid("Request too large"));
    }
    serde_json::from_slice::<Value>(&bytes)
        .ok()
        .filter(Value::is_object)
        .ok_or_else(|| invalid("Expected JSON object"))
}
fn name(v: &Value) -> Result<&str> {
    v.as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 128 && !s.chars().any(char::is_control))
        .ok_or_else(|| invalid("Invalid name"))
}
fn view(key: &Value) -> Value {
    let mut k = key.clone();
    if let Some(obj) = k.as_object_mut() {
        obj.remove("secretHash");
    }
    k["canManageProfiles"] = manages(key).into();
    k
}
fn proof(token: &str) -> Option<(String, String)> {
    let mut parts = token.split('.');
    if parts.next()? != "agio1" {
        return None;
    }
    let meta: Value = serde_json::from_slice(&B64.decode(parts.next()?).ok()?).ok()?;
    Some((
        meta["kid"].as_str()?.into(),
        format!("{:x}", Sha256::digest(parts.next()?.as_bytes())),
    ))
}
fn lookup(data: &Value, proof: &Option<(String, String)>) -> Option<Value> {
    let (id, hash) = proof.as_ref()?;
    data["config"]["apiKeys"]
        .as_array()?
        .iter()
        .find(|k| k["id"] == *id && k["secretHash"] == *hash)
        .map(|k| json!({"id":id,"name":k["name"],"createdAt":k["createdAt"]}))
}
fn user_code() -> String {
    use aes_gcm::aead::{OsRng, rand_core::RngCore};
    let alphabet = b"BCDFGHJKLMNPQRSTVWXZ23456789";
    let mut s = String::new();
    for i in 0..8 {
        if i == 4 {
            s.push('-')
        }
        s.push(alphabet[OsRng.next_u32() as usize % alphabet.len()] as char)
    }
    s
}
fn patch(k: &mut Value, body: &Value, data: &Value) -> Result<()> {
    if let Some(n) = body.get("name") {
        k["name"] = name(n)?.into()
    }
    if let Some(scope) = body.get("allowedProfiles") {
        if scope != "*" {
            let refs = scope
                .as_array()
                .filter(|a| !a.is_empty())
                .ok_or_else(|| invalid("Select profiles"))?;
            for r in refs {
                let (svc, id) = r
                    .as_str()
                    .and_then(|s| s.split_once('/'))
                    .ok_or_else(|| invalid("Invalid profile"))?;
                if !data["config"]["profiles"][svc]
                    .as_array()
                    .is_some_and(|a| a.iter().any(|e| vault::name(e) == Some(id)))
                {
                    return Err(invalid("Unknown profile"));
                }
            }
        }
        k["allowedProfiles"] = scope.clone();
    }
    for field in ["readOnly", "canManageProfiles"] {
        if let Some(v) = body.get(field) {
            k[field] = v
                .as_bool()
                .ok_or_else(|| invalid("Expected boolean"))?
                .into()
        }
    }
    if let Some(rate) = body.get("requestsPerMinute") {
        if !rate.is_null() && !rate.as_u64().is_some_and(|n| (1..=100000).contains(&n)) {
            return Err(invalid("Invalid rate limit"));
        }
        k["requestsPerMinute"] = rate.clone()
    }
    Ok(())
}
impl Admin {
    pub fn new(home: &Path, unlocked: bool) -> Self {
        Self {
            resident: if unlocked {
                vault::stored_password(home)
            } else {
                None
            },
            ..Self::default()
        }
    }
    pub fn password(&self) -> Option<&str> {
        self.resident.as_ref().map(|s| s.as_str())
    }
    fn limit(&mut self, req: &Request) -> Result<()> {
        self.attempts
            .check(req, 5, "Too many attempts, try again in a minute")
    }
    fn signed_in(&mut self, secure: bool) {
        let token = keys::random::<32>();
        self.cookie = Some(format!(
            "agentio_session={token}; HttpOnly; SameSite=Strict; Path=/ui{}",
            if secure { "; Secure" } else { "" }
        ));
        self.sessions.insert(token, Instant::now());
    }
    pub fn lock(&mut self) {
        self.resident = None;
        self.passkeys = passkeys::Passkeys::default();
        self.sessions.clear();
        self.requests.clear()
    }
    fn device(
        &mut self,
        req: &mut Request,
        path: &str,
        data: &Option<Value>,
    ) -> Result<(u16, Value)> {
        if req.method().as_str() != "POST" {
            return Ok((405, json!({})));
        }
        self.devices.check(
            req,
            40,
            "Too many login requests from this address, slow down",
        )?;
        let input = read(req)?;
        if path.ends_with("/token") {
            let code = input["deviceCode"].as_str().unwrap_or("");
            let r = self
                .requests
                .get(code)
                .ok_or_else(|| Error("NOT_FOUND", "Unknown device code".into()))?;
            if r.answer["status"] == "pending" {
                return Ok((200, r.answer.clone()));
            }
            return Ok((200, self.requests.remove(code).unwrap().answer));
        }
        if self.requests.len() >= 100 {
            return Err(Error("RATE_LIMITED", "Too many pending requests".into()));
        }
        let mut code = user_code();
        while self.requests.values().any(|r| r.view["userCode"] == code) {
            code = user_code()
        }
        let device = keys::random::<32>();
        let now = chrono::Utc::now();
        let iso = |t: chrono::DateTime<chrono::Utc>| {
            t.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
        };
        let mut view = json!({"name":name(&input["name"])?,"userCode":code,"from":super::limits::client(req),"createdAt":iso(now),"expiresAt":iso(now+chrono::Duration::minutes(10))});
        let mut out = json!({"userCode":code,"deviceCode":device,"expiresIn":600,"interval":3});
        if let Some(v) = input.get("scopes") {
            let scopes: Vec<String> =
                serde_json::from_value(v.clone()).map_err(|_| invalid("Invalid scopes"))?;
            out["scopes"] = json!(login::scopes(&scopes)?);
            view["scopes"] = out["scopes"].clone();
        }
        let proof = input["replaces"].as_str().and_then(proof);
        let default_name = input["nameIsDefault"] == true;
        if let Some(old) = data.as_ref().and_then(|d| lookup(d, &proof)) {
            if default_name {
                view["name"] = old["name"].clone()
            }
            view["replaces"] = old
        }
        self.requests.insert(
            device,
            Pending {
                started: Instant::now(),
                view,
                answer: json!({"status":"pending"}),
                proof,
                default_name,
            },
        );
        Ok((200, out))
    }
    pub fn handle(
        &mut self,
        cat: &Value,
        home: &Path,
        req: &mut Request,
        path: &str,
        data: &mut Option<Value>,
        sessions: &mut sessions::Sessions,
    ) -> Result<(u16, Value)> {
        self.sessions
            .retain(|_, t| t.elapsed() <= Duration::from_secs(30 * 60));
        self.requests
            .retain(|_, p| p.started.elapsed().as_secs() < 600);
        if path.starts_with("/v1/") {
            return self.device(req, path, data);
        }
        let method = req.method().as_str().to_string();
        let secure = header(req, "X-Forwarded-Proto") == "https";
        if method != "GET" {
            if matches!(header(req, "Sec-Fetch-Site"), "same-site" | "cross-site") {
                return Err(Error("PERMISSION_DENIED", "Cross-origin request".into()));
            }
            if method == "POST"
                && !header(req, "Content-Type")
                    .split(';')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .eq_ignore_ascii_case("application/json")
            {
                return Err(invalid("Send the body as JSON"));
            }
        }
        let sid = header(req, "Cookie")
            .split(';')
            .find_map(|p| p.trim().strip_prefix("agentio_session="))
            .unwrap_or("")
            .to_string();
        let auth = if let Some(last_seen) = self.sessions.get_mut(&sid) {
            *last_seen = Instant::now();
            true
        } else {
            false
        };
        if path == "/ui/api/session" && method == "GET" {
            return Ok((
                200,
                json!({"authenticated":auth,"locked":data.is_none(),"passkeys":passkeys::enabled(home)}),
            ));
        }
        if path == "/ui/api/unlock" && method == "POST" {
            self.limit(req)?;
            let input = read(req)?;
            let pw = input["passphrase"]
                .as_str()
                .filter(|v| !v.is_empty())
                .ok_or_else(|| invalid("passphrase is required"))?;
            let store = self
                .failures
                .verify(|| Store::open_with(home.to_owned(), &Args::default(), Some(pw)))?;
            *data = Some(store.data);
            self.resident = Some(Zeroizing::new(pw.into()));
            self.signed_in(secure);
            return Ok((200, json!({"ok":true})));
        }
        if let Some(op) = path.strip_prefix("/ui/api/passkeys") {
            let origin = keys::origin(&format!(
                "{}://{}",
                if secure { "https" } else { "http" },
                header(req, "Host")
            ))?;
            let public =
                method == "POST" && matches!(op, "/unlock/options" | "/unlock" | "/handoff");
            if !public && !auth {
                return Err(Error("AUTH_FAILED", "Unauthorized".into()));
            }
            if method == "POST" && op == "/unlock/options" {
                self.options
                    .check(req, 30, "Too many sign-in requests, try again in a minute")?;
            }
            if method == "POST" && op == "/register/options" {
                passkeys::core(&origin)?;
            }
            if method == "POST" && matches!(op, "/unlock" | "/handoff" | "/register/options") {
                self.limit(req)?
            }
            let input = if matches!(method.as_str(), "POST" | "PUT") {
                read(req)?
            } else {
                Value::Null
            };
            if public {
                match op {
                    "/unlock/options" => return Ok((200, self.passkeys.options(home, &origin)?)),
                    "/handoff" => {
                        self.passkeys.redeem(&input)?;
                        if data.is_none() {
                            return Err(Error("VAULT_LOCKED", "Vault locked".into()));
                        }
                    }
                    _ => {
                        let challenge = if let Some(h) = input.get("handoff") {
                            Some(
                                B64.decode(h["challenge"].as_str().unwrap_or_default())
                                    .ok()
                                    .filter(|b| b.len() == 32)
                                    .ok_or_else(|| invalid("Invalid handoff challenge"))?,
                            )
                        } else {
                            None
                        };
                        let pw = self.passkeys.unlock(
                            home,
                            &origin,
                            &input["response"],
                            self.resident.as_deref().map(String::as_str),
                        )?;
                        let store = Store::open_with(home.to_owned(), &Args::default(), Some(&pw))?;
                        *data = Some(store.data);
                        self.resident = Some(pw);
                        if let Some(challenge) = challenge {
                            return Ok((200, self.passkeys.mint(challenge)?));
                        }
                    }
                }
                self.signed_in(secure);
                return Ok((200, json!({"ok":true})));
            }
            let current = data
                .as_ref()
                .ok_or_else(|| Error("VAULT_LOCKED", "Vault locked".into()))?;
            if method == "POST"
                && let Some(step) = op.strip_prefix("/register/")
            {
                if step == "options" {
                    let name = input["name"].as_str().unwrap_or("").trim();
                    if name.is_empty() || name.encode_utf16().count() > 64 {
                        return Err(invalid("name must be 1 to 64 characters"));
                    }
                    let password = input["passphrase"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| invalid("passphrase is required"))?;
                    self.failures.verify(|| {
                        Store::open_with(home.to_owned(), &Args::default(), Some(password))
                    })?;
                }
                let pw = self
                    .resident
                    .as_ref()
                    .ok_or_else(|| config("Missing passphrase"))?;
                return Ok((
                    200,
                    self.passkeys
                        .register(home, &origin, &sid, step, &input, pw)?,
                ));
            }
            return passkeys::manage(home, &origin, &method, op, current, &input);
        }
        if !auth {
            return Err(Error("AUTH_FAILED", "Unauthorized".into()));
        }
        if matches!(path, "/ui/api/logout" | "/ui/api/lock") && method == "POST" {
            self.sessions.remove(&sid);
            self.cookie =
                Some("agentio_session=; Max-Age=0; Path=/ui; HttpOnly; SameSite=Strict".into());
            if path.ends_with("/lock") {
                self.lock();
                *data = None
            }
            return Ok((204, Value::Null));
        }
        let current = data
            .as_ref()
            .ok_or_else(|| Error("VAULT_LOCKED", "Vault locked".into()))?;
        if method == "GET" {
            match path {
                "/ui/api/authorize" => {
                    return Ok((
                        200,
                        json!({"requests":self.requests.values().filter(|r|r.answer["status"]=="pending").map(|r|&r.view).collect::<Vec<_>>()}),
                    ));
                }
                "/ui/api/keys" => {
                    return Ok((
                        200,
                        json!({"keys":current["config"]["apiKeys"].as_array().into_iter().flatten().map(view).collect::<Vec<_>>()}),
                    ));
                }
                "/ui/api/profiles" => {
                    let mut profiles =
                        list(current, &json!({"allowedProfiles":"*"}))["profiles"].take();
                    for entry in profiles.as_array_mut().unwrap() {
                        entry.as_object_mut().unwrap().remove("hasCredentials");
                    }
                    return Ok((200, json!({"profiles":profiles})));
                }
                "/ui/api/services" => return Ok((200, dashboard::services(current, cat))),
                "/ui/api/usage" => {
                    let path = fs::read_to_string(home.join("vault.path"))?;
                    return Ok((200, crate::usage::dashboard(Path::new(path.trim()))?));
                }
                "/ui/api/status" => {
                    let test = !req
                        .url()
                        .split_once('?')
                        .is_some_and(|(_, q)| q.split('&').any(|kv| kv == "test=false"));
                    let mut st =
                        Store::open_with(home.to_owned(), &Args::default(), self.password())?;
                    self.dirty |= test;
                    let mut report =
                        crate::status::dashboard(cat, &mut st, test, None, &mut |id| {
                            sessions.health(id)
                        })?;
                    dashboard::describe(&mut report, &st.data, cat);
                    return Ok((200, report));
                }
                _ => (),
            }
        }
        if let Some(rest) = path.strip_prefix("/ui/api/profiles/") {
            let fields = rest.split('/').collect::<Vec<_>>();
            if let [svc, id, tail @ ..] = fields.as_slice() {
                let svc = decode_name(svc)?;
                let id = decode_name(id)?;
                let mut store =
                    Store::open_with(home.to_owned(), &Args::default(), self.password())?;
                self.dirty |= method == "GET" && tail == ["status"];
                return match (method.as_str(), tail) {
                    ("GET", ["status"]) => Ok((
                        200,
                        crate::status::dashboard(
                            cat,
                            &mut store,
                            true,
                            Some((&svc, &id)),
                            &mut |name| sessions.health(name),
                        )?,
                    )),
                    ("PATCH", []) => {
                        dashboard::profile(sessions, &mut store, &svc, &id, Some(read(req)?))
                    }
                    ("DELETE", []) => dashboard::profile(sessions, &mut store, &svc, &id, None),
                    _ => Err(Error("NOT_FOUND", "Not found".into())),
                };
            }
        }
        let mut decision = None;
        if let Some(code) = path.strip_prefix("/ui/api/authorize/") {
            let request = self
                .requests
                .values_mut()
                .find(|p| {
                    p.view["userCode"] == code.to_ascii_uppercase()
                        && p.answer["status"] == "pending"
                })
                .ok_or_else(|| Error("NOT_FOUND", "Unknown code".into()))?;
            if method == "GET" {
                return Ok((200, request.view.clone()));
            }
            if method != "POST" {
                return Ok((405, json!({})));
            }
            decision = Some(request)
        } else if !(path == "/ui/api/keys" && method == "POST"
            || path.starts_with("/ui/api/keys/")
                && matches!(method.as_str(), "POST" | "PATCH" | "DELETE"))
        {
            return Ok((404, json!({"error":"Not found"})));
        }
        let mut body = if method == "DELETE" {
            json!({})
        } else {
            read(req)?
        };
        if let Some(r) = &mut decision
            && body["approve"] != true
        {
            r.answer = json!({"status":"denied"});
            return Ok((204, Value::Null));
        }
        let mut store = Store::open_with(
            home.to_owned(),
            &Args::default(),
            self.resident.as_ref().map(|s| s.as_str()),
        )?;
        let mut keys = store.data["config"]["apiKeys"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let mut replaced = Value::Null;
        if let Some(r) = &decision {
            let old = lookup(&store.data, &r.proof);
            if let Some(old) = &old {
                replaced = old["id"].clone();
                keys.retain(|k| k["id"] != replaced)
            }
            if let Some(scopes) = r.view["scopes"].as_array() {
                let name = if r.default_name && old.is_some() {
                    &old.as_ref().unwrap()["name"]
                } else {
                    &r.view["name"]
                };
                body = json!({"url":body["url"],"name":name,"allowedProfiles":"*","readOnly":!scopes.iter().any(|s|s=="profiles:write"),"canManageProfiles":scopes.iter().any(|s|s=="profiles:manage")});
            }
        }
        let mut status = 201;
        let mut out = json!({});
        if let Some(s) = path.strip_prefix("/ui/api/keys/") {
            let id = s.strip_suffix("/rotate").unwrap_or(s);
            let i = keys
                .iter()
                .position(|k| k["id"] == id)
                .ok_or_else(|| Error("NOT_FOUND", "Unknown key".into()))?;
            status = 200;
            match method.as_str() {
                "DELETE" if s == id => {
                    keys.remove(i);
                    status = 204
                }
                "PATCH" if s == id => {
                    patch(&mut keys[i], &body, &store.data)?;
                    out["key"] = view(&keys[i])
                }
                "POST" if s != id => {
                    out["token"] =
                        keys::issue(&mut keys[i], &keys::origin(name(&body["url"])?)?).into();
                    out["key"] = view(&keys[i])
                }
                _ => return Ok((405, json!({}))),
            }
        } else {
            let url = keys::origin(name(&body["url"])?)?;
            let mut k = json!({"id":keys::random::<6>(),"name":name(&body["name"])?,"readOnly":false,"canManageProfiles":false,"createdAt":chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis,true)});
            patch(&mut k, &body, &store.data)?;
            if k["allowedProfiles"].is_null() {
                return Err(invalid("Select profiles"));
            }
            let token = keys::issue(&mut k, &url);
            out = json!({"key":view(&k),"token":token});
            keys.push(k)
        }
        store.data["config"]["apiKeys"] = Value::Array(keys);
        store.save()?;
        self.dirty = true;
        if let Some(r) = decision {
            r.answer = json!({"status":"approved","token":out["token"],"key":out["key"]});
            out = json!({"key":out["key"],"replaced":replaced})
        }
        Ok((status, out))
    }
}
