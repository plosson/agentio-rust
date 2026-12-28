mod passwords;
use super::*;
use crate::{keys, login};
use std::sync::{Arc, Weak};
use zeroize::Zeroizing;
struct Pending {
    started: Instant,
    view: Value,
    answer: Value,
    proof: Option<(String, String)>,
    default_name: bool,
    // The queued approval owns the only strong reference. A failed write,
    // cancelled browser or full queue releases the claim automatically.
    deciding: Weak<()>,
}
#[derive(Default)]
pub(super) struct Admin {
    pub runtime: crate::external::Runtime,
    json: bool,
    passkeys: passkeys::Passkeys,
    resident: Option<Zeroizing<String>>,
    sessions: HashMap<String, Instant>,
    requests: HashMap<String, Pending>,
    attempts: super::limits::Limits,
    passwords: passwords::Passwords,
    options: super::limits::Limits,
    devices: super::limits::Limits,
    pub cookie: Option<String>,
    pub dirty: bool,
    pub check: Option<checks::Task>,
    pub edit: Option<dashboard::Edit>,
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
pub(super) fn session_id(req: &Request) -> &str {
    // Fetch joins Cookie fields with "; " in wire order. Stop at the
    // first matching name, including an empty value from an expired cookie.
    req.headers()
        .iter()
        .filter(|h| h.field.equiv("Cookie"))
        .flat_map(|h| h.value.as_str().split(';'))
        .find_map(|part| {
            let part = part.trim();
            let (name, value) = part.split_once('=').unwrap_or((part, ""));
            (name == "agentio_session").then_some(value)
        })
        .unwrap_or("")
}
fn read(req: &mut Request) -> Result<Value> {
    parse_object(req.body(), false)
}

const KEY_FIELDS: [&str; 5] = [
    "name",
    "allowedProfiles",
    "readOnly",
    "canManageProfiles",
    "requestsPerMinute",
];

// Device and key inputs accept scalars and flat string lists only. Parse the
// complete envelope before any state change, including an explicit denial.
// Keep invalid fields present so validators can report them in route order.
fn access_body(req: &Request, fields: impl IntoIterator<Item = &'static str>) -> Result<Value> {
    let text = crate::services::fetch_text(req.body());
    let body = ObjectBody::parse(&text)?;
    let mut input = json!({});
    for field in fields {
        let Some(value) = body.0.get(field) else {
            continue;
        };
        let raw = value.get();
        input[field] = match raw.as_bytes()[0] {
            b'{' => json!({}),
            // The previous scope may legitimately be empty after a profile
            // was deleted. Never turn malformed input into an empty match.
            b'[' if field == "expectedAllowedProfiles" => {
                let refs = serde_json::from_str::<Vec<String>>(raw)
                    .map_err(|_| invalid("Expected a list of profile names"))?;
                Value::from(refs)
            }
            // Both list validators reject an empty or mixed list identically.
            b'[' => Value::from(serde_json::from_str::<Vec<String>>(raw).unwrap_or_default()),
            b'"' => serde_json::from_str(raw).map_err(|_| invalid("Body must be JSON"))?,
            // Out-of-range numbers are invalid for every field. Never turn
            // them into null, which would disable a key's request limit.
            _ => serde_json::from_str(raw).unwrap_or_else(|_| json!({})),
        };
    }
    Ok(input)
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
        .to_uppercase()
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
    fn available(&self) -> bool {
        self.answer["status"] == "pending" && self.deciding.strong_count() == 0
    }

    fn prepare(&self, data: &Value, body: &Value) -> Result<keys::NewKey> {
        let Some(scopes) = self.view["scopes"].as_array() else {
            return keys::NewKey::for_hub(data, body);
        };
        // Scoped requests use the access requested by the device, ignoring
        // browser overrides. The replacement's name is resolved at commit.
        keys::NewKey::for_hub(
            data,
            &json!({
                "url":body["url"], "name":self.view["name"], "allowedProfiles":"*",
                "readOnly":!scopes.iter().any(|s|s=="profiles:write"),
                "canManageProfiles":scopes.iter().any(|s|s=="profiles:manage")
            }),
        )
    }

    fn approve(&mut self, store: &mut crate::store::Store, mut new: keys::NewKey) -> Result<Value> {
        // A rotation or revocation may have invalidated the proof while we waited.
        let old = lookup(&store.data, &self.proof);
        let replaced = old.as_ref().and_then(|k| k["id"].as_str());
        if self.default_name
            && self.view["scopes"].is_array()
            && let Some(key) = &old
        {
            new.set_name(&key["name"])?;
        }
        let mut issued = keys::insert(&mut store.data, new, replaced)?;
        store.save()?;
        let response = json!({"key":issued["key"],"replaced":replaced});
        issued["status"] = "approved".into();
        self.answer = issued;
        Ok(response)
    }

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
    pub fn new(
        resident: Option<Zeroizing<String>>,
        json: bool,
        runtime: crate::external::Runtime,
    ) -> Self {
        Self {
            runtime,
            json,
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
        self.check = Some(checks::Task::Profiles(Box::new(report)));
        Ok((202, Value::Null))
    }
    pub fn password(&self) -> Option<&str> {
        self.resident.as_ref().map(|s| s.as_str())
    }
    fn limit(&mut self, req: &Request) -> Result<()> {
        self.attempts
            .check(req, 5, "Too many attempts, try again in a minute")
    }
    fn queue_passkey(&mut self, edit: PasskeyEdit) -> Result<(u16, Value)> {
        self.edit = Some(dashboard::Edit::Passkey(Box::new(edit)));
        Ok((202, Value::Null))
    }
    fn signed_in(&mut self, secure: bool) {
        let token = keys::random::<32>();
        self.cookie = Some(session_cookie(&token, secure));
        self.sessions.insert(token, Instant::now());
    }
    pub fn lock(&mut self) {
        crate::crypto::clear_vault_key();
        self.passwords.cancel();
        // A vault file change while already locked must not discard the
        // startup registry. Retire a host whenever it could have seen grants.
        if self.resident.take().is_some() {
            self.runtime = self.runtime.fresh();
        }
        self.passkeys = passkeys::Passkeys::default();
        self.sessions.clear();
    }
    pub fn switch_vault(&mut self) {
        if self.resident.is_none() {
            self.runtime = self.runtime.fresh();
        }
        self.lock();
        self.requests.clear();
    }
    fn device(&mut self, req: &mut Request, path: &str) -> Result<(u16, Value)> {
        self.devices.check(
            req,
            40,
            "Too many login requests from this address, slow down",
        )?;
        if path.ends_with("/token") {
            let input = access_body(req, ["deviceCode"])?;
            let code = input["deviceCode"].as_str().unwrap_or("");
            let r = self.requests.get(code).ok_or_else(unknown_code)?;
            if r.answer["status"] == "pending" {
                return Ok((200, r.answer.clone()));
            }
            return Ok((200, self.requests.remove(code).unwrap().answer));
        }
        let input = access_body(req, ["name", "scopes", "nameIsDefault", "replaces"])?;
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
                deciding: Weak::new(),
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
        let sid = session_id(req).to_owned();
        let auth = if let Some(last_seen) = self.sessions.get_mut(&sid) {
            *last_seen = Instant::now();
            true
        } else {
            false
        };
        if path == "/ui/api/session" && method == "GET" {
            return Ok((
                200,
                json!({"authenticated":auth,"locked":data.is_none(),"passkeys":passkeys::enabled(vault,self.json)}),
            ));
        }
        if path == "/ui/api/unlock" && method == "POST" {
            self.limit(req)?;
            return self
                .passwords
                .schedule(&mut read(req)?, passwords::Purpose::Unlock { secure });
        }
        if let Some(op) = path.strip_prefix("/ui/api/passkeys") {
            let origin = web::browser_origin(req);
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
            let mut input = if matches!(method.as_str(), "POST" | "PUT") && op != "/notify/test" {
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
                        let assertion =
                            self.passkeys
                                .assertion(vault, relying_party()?, &input["response"])?;
                        return self.queue_passkey(PasskeyEdit::Unlock {
                            assertion,
                            challenge,
                            secure,
                        });
                    }
                }
                self.signed_in(secure);
                return Ok((200, json!({"ok":true})));
            }
            let current = data
                .as_ref()
                .ok_or_else(|| Error("VAULT_LOCKED", "Vault is locked".into()))?;
            let settings_error = |err| passkeys::settings_error(vault, err);
            if method == "POST"
                && let Some(step) = op.strip_prefix("/register/")
            {
                if step == "options" {
                    let name = input["name"].as_str().unwrap_or("").trim_matches(js_space);
                    if name.is_empty() || name.encode_utf16().count() > 64 {
                        return Err(invalid("name must be 1 to 64 characters"));
                    }
                    let purpose = passwords::Purpose::Register {
                        sid,
                        origin: relying_party()?.into(),
                        name: name.into(),
                    };
                    return self.passwords.schedule(&mut input, purpose);
                }
                let registration = self
                    .passkeys
                    .register(vault, relying_party()?, &sid, step, &input)
                    .map_err(settings_error)?;
                return match registration {
                    passkeys::Registration::Options(options) => Ok((200, options)),
                    passkeys::Registration::Save(change) => {
                        self.queue_passkey(PasskeyEdit::Settings(change))
                    }
                };
            }
            if method == "POST" && op == "/notify/test" {
                if self.deliveries.len() >= 16 {
                    return Err(Error("RATE_LIMITED", "Too many pending test pages".into()));
                }
                self.page = Some(passkeys::TestPage::start(vault, sid).map_err(settings_error)?);
                return Ok((202, Value::Null));
            }
            if method == "GET" {
                return passkeys::list(vault).map_err(settings_error);
            }
            let change = passkeys::settings(web::origin(req), &method, op, current, &input)
                .map_err(settings_error)?;
            return self.queue_passkey(PasskeyEdit::Settings(change));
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
                        .filter(|r| r.available())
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
                    let profiles = profile_rows(current, &cat["services"], None)?;
                    return Ok((200, json!({"profiles":profiles})));
                }
                "/ui/api/services" => return Ok((200, dashboard::services(current, cat)?)),
                "/ui/api/usage" => {
                    self.check = Some(checks::Task::Usage(sid));
                    return Ok((202, Value::Null));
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
            let change = match (method.as_str(), action) {
                ("PATCH", None) => dashboard::Change::patch(req.body())?,
                ("DELETE", None) => dashboard::Change::Delete,
                _ => return Err(Error("NOT_FOUND", "Not found".into())),
            };
            self.edit = Some(dashboard::Edit::Profile {
                service: svc.into_owned(),
                name: id.into_owned(),
                change,
            });
            return Ok((202, Value::Null));
        }
        // Match the route and method before reading a body or opening the vault.
        let missing = || Error("NOT_FOUND", "Not found".into());
        let access = if let Some(code) = path.strip_prefix("/ui/api/authorize/") {
            if code.is_empty() || code.contains('/') {
                return Err(missing());
            }
            let code = normalize_code(&decode_segment(code)?);
            let body = match method.as_str() {
                "GET" => Value::Null,
                "POST" => access_body(req, KEY_FIELDS.into_iter().chain(["approve", "url"]))?,
                _ => return Err(missing()),
            };
            let request = self
                .requests
                .values_mut()
                .find(|p| p.view["userCode"] == code && p.available())
                .ok_or_else(unknown_code)?;
            if method == "GET" {
                return Ok((200, request.describe(current)));
            }
            if body["approve"] != true {
                request.answer = json!({"status":"denied"});
                return Ok((204, Value::Null));
            }
            let new = request.prepare(current, &body)?;
            let claim = Arc::new(());
            request.deciding = Arc::downgrade(&claim);
            Access::Approve(claim, new)
        } else if let Some(s) = path.strip_prefix("/ui/api/keys/") {
            let id = s.strip_suffix("/rotate").unwrap_or(s);
            if id.contains('/') || id.is_empty() {
                return Err(missing());
            }
            let key = decode_segment(id)?.into_owned();
            match (method.as_str(), s != id) {
                ("DELETE", false) => Access::Revoke(key),
                ("PATCH", false) => Access::Update(
                    key,
                    access_body(req, KEY_FIELDS.into_iter().chain(["expectedAllowedProfiles"]))?,
                ),
                ("POST", true) => {
                    let body = access_body(req, ["url"])?;
                    Access::Rotate(
                        key,
                        keys::hub_url(body["url"].as_str().unwrap_or_default())?,
                    )
                }
                _ => return Err(missing()),
            }
        } else if path == "/ui/api/keys" && method == "POST" {
            Access::Create(keys::NewKey::for_hub(
                current,
                &access_body(req, KEY_FIELDS.into_iter().chain(["url"]))?,
            )?)
        } else {
            return Err(missing());
        };
        self.edit = Some(dashboard::Edit::Access(access));
        Ok((202, Value::Null))
    }
}

pub(super) enum Access {
    Create(keys::NewKey),
    Update(String, Value),
    Rotate(String, String),
    Revoke(String),
    Approve(Arc<()>, keys::NewKey),
}

impl Access {
    pub fn apply(self, admin: &mut Admin, store: &mut crate::store::Store) -> Result<(u16, Value)> {
        let reply = match self {
            Self::Create(new) => (201, keys::insert(&mut store.data, new, None)?),
            Self::Update(id, body) => (200, keys::update(&mut store.data, &id, &body)?),
            Self::Rotate(id, url) => (200, keys::rotate_at(&mut store.data, &id, &url)?),
            Self::Revoke(id) => {
                keys::revoke(&mut store.data, &id)?;
                (204, Value::Null)
            }
            Self::Approve(claim, new) => {
                let ticket = Arc::downgrade(&claim);
                let request = admin
                    .requests
                    .values_mut()
                    .find(|r| {
                        r.deciding.ptr_eq(&ticket) && r.started.elapsed() < Duration::from_secs(600)
                    })
                    .ok_or_else(unknown_code)?;
                return Ok((201, request.approve(store, new)?));
            }
        };
        store.save()?;
        Ok(reply)
    }
}

pub(super) enum PasskeyEdit {
    Unlock {
        assertion: passkeys::Assertion,
        challenge: Option<Vec<u8>>,
        secure: bool,
    },
    Settings(passkeys::Change),
}

impl PasskeyEdit {
    pub fn active(&self, admin: &Admin, req: &Request) -> bool {
        match self {
            Self::Unlock { assertion, .. } => assertion.active(),
            Self::Settings(_) => admin.active(session_id(req)),
        }
    }
    pub fn apply(
        self,
        vault: VaultRef<'_>,
        writer: passkeys::Writer<'_>,
        admin: &mut Admin,
        data: &mut Option<Value>,
    ) -> Result<(u16, Value)> {
        match self {
            Self::Settings(change) => {
                let (Some(current), Some(pw)) = (data.as_ref(), admin.password()) else {
                    return Err(Error("VAULT_LOCKED", "Vault is locked".into()));
                };
                change
                    .apply(writer, current, pw)
                    .map_err(|e| passkeys::settings_error(vault, e))
            }
            Self::Unlock {
                assertion,
                challenge,
                secure,
            } => {
                let pw = assertion.commit(writer, admin.password())?;
                let snapshot=Store::read_snapshot(vault.home,vault.path,&pw)
                    .map_err(|error|match error{
                        Error("AUTH_FAILED",_) if admin.resident.is_none()=>Error("AUTH_FAILED",
                            "This passkey was set up before the passphrase changed.\nSuggestion: Unlock with the passphrase once; the passkey refreshes the next time you use it.".into()),
                        other=>other,
                    })?;
                *data = Some(snapshot);
                admin.resident = Some(pw);
                if let Some(challenge) = challenge {
                    return Ok((200, admin.passkeys.mint(challenge)));
                }
                admin.signed_in(secure);
                Ok((200, json!({"ok":true})))
            }
        }
    }
}
