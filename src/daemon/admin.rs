use super::*;
use crate::{keys, login};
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
    pub check: Option<checks::Report>,
    pub page: Option<passkeys::TestPage>,
    pub deliveries: Vec<(passkeys::TestPage, Option<Request>)>,
}
pub(super) fn header<'a>(req: &'a Request, k: &'static str) -> &'a str {
    req.headers()
        .iter()
        .find(|h| h.field.equiv(k))
        .map(|h| h.value.as_str())
        .unwrap_or("")
}
fn read(req: &mut Request) -> Result<Value> {
    read_object(req, 65536)
}
fn unknown_code() -> Error {
    Error(
        "NOT_FOUND",
        "Unknown or expired login code\nSuggestion: Run `agentio login` again to get a new one"
            .into(),
    )
}
fn normalize_code(code: &str) -> String {
    let mut raw = code
        .to_ascii_uppercase()
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect::<String>();
    if raw.len() == 8 {
        raw.insert(4, '-');
    }
    raw
}
fn session_cookie(token: &str, secure: bool) -> String {
    let tls = if secure { "Secure; " } else { "" };
    let expiry = if token.is_empty() { "; Max-Age=0" } else { "" };
    format!("agentio_session={token}; HttpOnly; {tls}SameSite=Strict; Path=/{expiry}")
}
impl Pending {
    fn describe(&self, data: &Value) -> Value {
        let mut view = self.view.clone();
        if let Some(old) = lookup(data, &self.proof) {
            if self.default_name {
                view["name"] = old["name"].clone();
            }
            view["replaces"] = old;
        }
        view
    }
}
fn lookup(data: &Value, proof: &Option<(String, String)>) -> Option<Value> {
    let (id, hash) = proof.as_ref()?;
    data["config"]["apiKeys"]
        .as_array()?
        .iter()
        .find(|k| {
            k["id"] == *id
                && k["secretHash"]
                    .as_str()
                    .is_some_and(|s| bool::from(s.as_bytes().ct_eq(hash.as_bytes())))
        })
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
impl Admin {
    pub fn new(resident: Option<Zeroizing<String>>) -> Self {
        Self {
            resident,
            ..Self::default()
        }
    }
    pub fn active(&self, sid: &str) -> bool {
        self.sessions
            .get(sid)
            .is_some_and(|t| t.elapsed() <= Duration::from_secs(30 * 60))
    }
    pub fn poll_deliveries(&mut self) {
        for i in (0..self.deliveries.len()).rev() {
            if self.deliveries[i].1.is_some() && !self.active(&self.deliveries[i].0.sid) {
                // A page already dispatched cannot be recalled. Keep its slot
                // until it finishes, even after the browser signs out.
                if let Some(req) = self.deliveries[i].1.take() {
                    respond(
                        req,
                        error_response(Error("AUTH_FAILED", "Unauthorized".into())),
                    );
                }
            }
            if self.deliveries[i].0.ready() {
                let (job, request) = self.deliveries.swap_remove(i);
                if let Some(req) = request {
                    respond(req, job.finish())
                }
            }
        }
    }

    fn check(
        &mut self,
        sid: String,
        data: &Value,
        cat: &Value,
        test: bool,
        only: Option<(&str, &str)>,
    ) -> Result<(u16, Value)> {
        let report = checks::Report::new(sid, data, cat, test, only)?;
        if report.done() {
            return Ok((200, report.finish(data, cat)));
        }
        self.check = Some(report);
        Ok((202, Value::Null))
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
        self.cookie = Some(session_cookie(&token, secure));
        self.sessions.insert(token, Instant::now());
    }
    pub fn lock(&mut self) {
        self.resident = None;
        self.passkeys = passkeys::Passkeys::default();
        self.sessions.clear();
    }
    pub fn switch_vault(&mut self) {
        self.lock();
        self.requests.clear();
    }
    fn device(&mut self, req: &mut Request, path: &str) -> Result<(u16, Value)> {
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
            let r = self.requests.get(code).ok_or_else(unknown_code)?;
            if r.answer["status"] == "pending" {
                return Ok((200, r.answer.clone()));
            }
            return Ok((200, self.requests.remove(code).unwrap().answer));
        }
        let machine = keys::validate_name(&input["name"])?;
        let scopes = input.get("scopes").map(login::device_scopes).transpose()?;
        let default_name = input
            .get("nameIsDefault")
            .map(|v| keys::flag("nameIsDefault", v))
            .transpose()?
            .unwrap_or(false);
        if self.requests.len() >= 100 {
            return Err(Error(
                "RATE_LIMITED",
                "Too many logins waiting for approval, try again in a few minutes".into(),
            ));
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
        let mut view = json!({"name":machine,"userCode":code,"from":super::limits::client(req),"createdAt":iso(now),"expiresAt":iso(now+chrono::Duration::minutes(10))});
        let mut out = json!({"userCode":code,"deviceCode":device,"expiresIn":600,"interval":3});
        if let Some(scopes) = scopes {
            out["scopes"] = json!(scopes);
            view["scopes"] = out["scopes"].clone();
        }
        let proof = input["replaces"].as_str().and_then(super::token_proof);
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
        Ok((201, out))
    }
    pub fn handle(
        &mut self,
        cat: &Value,
        vault: VaultRef<'_>,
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
            return self.device(req, path);
        }
        let method = req.method().as_str().to_string();
        let secure = header(req, "X-Forwarded-Proto") == "https";
        if !matches!(method.as_str(), "GET" | "HEAD") {
            if matches!(header(req, "Sec-Fetch-Site"), "same-site" | "cross-site") {
                return Err(Error(
                    "PERMISSION_DENIED",
                    "The hub accepts changes only from its own page".into(),
                ));
            }
            if method == "POST"
                && !header(req, "Content-Type")
                    .split(';')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .eq_ignore_ascii_case("application/json")
            {
                return Err(invalid(
                    "Send the body as JSON, with Content-Type: application/json",
                ));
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
                json!({"authenticated":auth,"locked":data.is_none(),"passkeys":passkeys::enabled(vault)}),
            ));
        }
        if path == "/ui/api/unlock" && method == "POST" {
            self.limit(req)?;
            let input = read(req)?;
            let pw = input["passphrase"]
                .as_str()
                .filter(|v| !v.is_empty())
                .ok_or_else(|| invalid("passphrase is required"))?;
            let store = self.failures.verify(|| vault.open(Some(pw)))?;
            *data = Some(store.data);
            self.resident = Some(Zeroizing::new(pw.into()));
            self.signed_in(secure);
            return Ok((200, json!({"ok":true})));
        }
        if let Some(op) = path.strip_prefix("/ui/api/passkeys") {
            let origin = web::origin(req);
            // Listing, removing or clearing settings needs no relying party.
            let relying_party = || {
                origin
                    .as_deref()
                    .ok_or_else(|| invalid("Passkeys need a plain host name"))
            };
            let public =
                method == "POST" && matches!(op, "/unlock/options" | "/unlock" | "/handoff");
            if !public && !auth {
                return Err(Error("AUTH_FAILED", "Unauthorized".into()));
            }
            let deleting = method == "DELETE"
                && op
                    .strip_prefix('/')
                    .is_some_and(|id| !id.is_empty() && !id.contains('/'));
            if !public
                && !deleting
                && !matches!(
                    (method.as_str(), op),
                    ("GET", "")
                        | ("PUT", "/notify")
                        | (
                            "POST",
                            "/notify/test"
                                | "/register/options"
                                | "/register/verify"
                                | "/register/finish"
                        )
                )
            {
                return Err(Error("NOT_FOUND", "Not found".into()));
            }
            if method == "POST" && op == "/unlock/options" {
                self.options
                    .check(req, 30, "Too many sign-in requests, try again in a minute")?;
            }
            if method == "POST" && op == "/register/options" {
                passkeys::core(relying_party()?)?;
            }
            if method == "POST" && matches!(op, "/unlock" | "/handoff" | "/register/options") {
                self.limit(req)?
            }
            let input = if matches!(method.as_str(), "POST" | "PUT") && op != "/notify/test" {
                read(req)?
            } else {
                Value::Null
            };
            if matches!(op, "/unlock" | "/register/verify" | "/register/finish")
                && !deleting
                && !input["response"].is_object()
            {
                return Err(invalid("response is required"));
            }
            if public {
                match op {
                    "/unlock/options" => {
                        return Ok((200, self.passkeys.options(vault, relying_party()?)?));
                    }
                    "/handoff" => {
                        self.passkeys.redeem(&input)?;
                        if data.is_none() {
                            return Err(Error("VAULT_LOCKED", "Vault is locked".into()));
                        }
                    }
                    _ => {
                        let challenge = if let Some(h) = input.get("handoff") {
                            Some(
                                B64.decode(h["challenge"].as_str().unwrap_or_default())
                                    .ok()
                                    .filter(|b| b.len() == 32)
                                    .ok_or_else(|| {
                                        invalid(
                                            "handoff.challenge must be 43 characters of base64url",
                                        )
                                    })?,
                            )
                        } else {
                            None
                        };
                        passkeys::core(relying_party()?)?;
                        let pw = self.passkeys.unlock(
                            vault,
                            relying_party()?,
                            &input["response"],
                            self.resident.as_deref().map(String::as_str),
                        )?;
                        let store = vault.open(Some(&pw))
                            .map_err(|error| match error {
                                Error("AUTH_FAILED", _) if self.resident.is_none() => Error("AUTH_FAILED",
                                    "This passkey was set up before the passphrase changed.\nSuggestion: Unlock with the passphrase once; the passkey refreshes the next time you use it.".into()),
                                other => other,
                            })?;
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
                .ok_or_else(|| Error("VAULT_LOCKED", "Vault is locked".into()))?;
            if method == "POST"
                && let Some(step) = op.strip_prefix("/register/")
            {
                if step == "options" {
                    let name = input["name"].as_str().unwrap_or("").trim_matches(js_space);
                    if name.is_empty() || name.encode_utf16().count() > 64 {
                        return Err(invalid("name must be 1 to 64 characters"));
                    }
                    let password = input["passphrase"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| invalid("passphrase is required"))?;
                    self.failures.verify(|| vault.open(Some(password)))?;
                }
                let pw = self
                    .resident
                    .as_ref()
                    .ok_or_else(|| config("Missing passphrase"))?;
                return Ok((
                    200,
                    self.passkeys
                        .register(vault, relying_party()?, &sid, step, &input, pw)?,
                ));
            }
            if method == "POST" && op == "/notify/test" {
                if self.deliveries.len() >= 16 {
                    return Err(Error("RATE_LIMITED", "Too many pending test pages".into()));
                }
                self.page = Some(passkeys::TestPage::start(vault, sid)?);
                return Ok((202, Value::Null));
            }
            return passkeys::manage(vault, origin.as_deref(), &method, op, current, &input);
        }
        if !auth {
            return Err(Error("AUTH_FAILED", "Unauthorized".into()));
        }
        if matches!(path, "/ui/api/logout" | "/ui/api/lock") && method == "POST" {
            self.sessions.remove(&sid);
            self.cookie = Some(session_cookie("", secure));
            if path.ends_with("/lock") {
                self.lock();
                *data = None
            }
            return Ok((204, Value::Null));
        }
        let current = data
            .as_ref()
            .ok_or_else(|| Error("VAULT_LOCKED", "Vault is locked".into()))?;
        if method == "GET" {
            match path {
                "/ui/api/authorize" => {
                    let mut pending = self
                        .requests
                        .values()
                        .filter(|r| r.answer["status"] == "pending")
                        .collect::<Vec<_>>();
                    pending.sort_by_key(|r| r.started);
                    return Ok((
                        200,
                        json!({"requests":pending.iter().map(|r|r.describe(current)).collect::<Vec<_>>()}),
                    ));
                }
                "/ui/api/keys" => {
                    return Ok((
                        200,
                        json!({"keys":current["config"]["apiKeys"].as_array().into_iter().flatten().map(keys::view).collect::<Vec<_>>()}),
                    ));
                }
                "/ui/api/profiles" => {
                    let mut profiles = list(
                        current,
                        &json!({"allowedProfiles":"*"}),
                        &cat["services"],
                    )["profiles"]
                        .take();
                    for entry in profiles.as_array_mut().unwrap() {
                        entry.as_object_mut().unwrap().remove("hasCredentials");
                    }
                    return Ok((200, json!({"profiles":profiles})));
                }
                "/ui/api/services" => return Ok((200, dashboard::services(current, cat))),
                "/ui/api/usage" => {
                    return Ok((200, crate::usage::dashboard(vault.path)?));
                }
                "/ui/api/status" => {
                    let test = enabled(req.url(), "test");
                    return self.check(sid, current, cat, test, None);
                }
                _ => (),
            }
        }
        if let Some(rest) = path.strip_prefix("/ui/api/profiles/") {
            let ProfilePath {
                service: svc,
                name: id,
                action,
            } = profile_path(rest)?;
            if method == "GET" && action == Some("status") {
                return self.check(sid, current, cat, true, Some((&svc, &id)));
            }
            let mut store = vault.open(self.password())?;
            return match (method.as_str(), action) {
                ("PATCH", None) => {
                    dashboard::profile(sessions, &mut store, &svc, &id, Some(read(req)?))
                }
                ("DELETE", None) => dashboard::profile(sessions, &mut store, &svc, &id, None),
                _ => Err(Error("NOT_FOUND", "Not found".into())),
            };
        }
        // Match the route and method before reading a body or opening the vault.
        let missing = || Error("NOT_FOUND", "Not found".into());
        let mut decision = None;
        let mut key_id = None;
        let mut body;
        if let Some(code) = path.strip_prefix("/ui/api/authorize/") {
            if code.is_empty() || code.contains('/') {
                return Err(missing());
            }
            let code = normalize_code(&decode_segment(code)?);
            body = match method.as_str() {
                "GET" => Value::Null,
                "POST" => read(req)?,
                _ => return Err(missing()),
            };
            let request = self
                .requests
                .values_mut()
                .find(|p| p.view["userCode"] == code && p.answer["status"] == "pending")
                .ok_or_else(unknown_code)?;
            if method == "GET" {
                return Ok((200, request.describe(current)));
            }
            decision = Some(request);
        } else if let Some(s) = path.strip_prefix("/ui/api/keys/") {
            let id = s.strip_suffix("/rotate").unwrap_or(s);
            if id.contains('/') || id.is_empty() {
                return Err(missing());
            }
            key_id = Some(decode_segment(id)?);
            body = match (method.as_str(), s != id) {
                ("DELETE", false) => Value::Null,
                ("PATCH", false) | ("POST", true) => read(req)?,
                _ => return Err(missing()),
            };
        } else if path == "/ui/api/keys" && method == "POST" {
            body = read(req)?;
        } else {
            return Err(missing());
        }
        if let Some(r) = &mut decision
            && body["approve"] != true
        {
            r.answer = json!({"status":"denied"});
            return Ok((204, Value::Null));
        }
        let mut store = vault.open(self.resident.as_ref().map(|pw| pw.as_str()))?;
        let mut replaced = Value::Null;
        if let Some(r) = &decision {
            let old = lookup(&store.data, &r.proof);
            if let Some(old) = &old {
                replaced = old["id"].clone();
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
        let (status, mut out) = match (key_id, method.as_str()) {
            (Some(id), "DELETE") => {
                keys::revoke(&mut store.data, &id)?;
                (204, Value::Null)
            }
            (Some(id), "PATCH") => (200, keys::update(&mut store.data, &id, &body)?),
            (Some(id), "POST") => (200, keys::rotate(&mut store.data, &id, &body)?),
            (None, "POST") => (
                201,
                keys::create(&mut store.data, &body, replaced.as_str())?,
            ),
            _ => return Err(missing()),
        };
        store.save()?;
        self.dirty = true;
        if let Some(r) = decision {
            r.answer = json!({"status":"approved","token":out["token"],"key":out["key"]});
            out = json!({"key":out["key"],"replaced":replaced})
        }
        Ok((status, out))
    }
}
