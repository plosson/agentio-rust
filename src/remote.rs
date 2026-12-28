use crate::services::fields::Shape::{self, Display, Keep, Object, Rows};
use crate::services::{self, encode_component, fetch_text};
use crate::{cli::*, keys, plugins, vault};
use serde_json::{Value, json};
use std::{env, fs, path::Path, time::Duration};
use zeroize::Zeroizing;

/// Keep independent hub reads moving when an earlier request is slow.
/// Workers take one slot at a time and release the queue before doing I/O.
/// Callers still observe results in input order, as with Promise.all.
pub(crate) fn ordered_reads<T: Sync, R: Send>(
    inputs: &[T],
    read: impl Fn(&T) -> R + Sync,
) -> Vec<R> {
    if inputs.len() <= 1 {
        return inputs.iter().map(read).collect();
    }
    let mut results: Vec<_> = inputs.iter().map(|_| None).collect();
    let queue = std::sync::Mutex::new(inputs.iter().zip(&mut results));
    std::thread::scope(|scope| {
        for _ in 0..inputs.len().min(16) {
            scope.spawn(|| {
                loop {
                    let next = queue.lock().expect("hub read queue").next();
                    let Some((input, slot)) = next else { break };
                    *slot = Some(read(input));
                }
            });
        }
    });
    drop(queue);
    results
        .into_iter()
        .map(|r| r.expect("hub read result"))
        .collect()
}

fn invalid_envelope() -> Error {
    Error("UNKNOWN_ERROR", r#"null is not an object (evaluating '(await hubCall(hub().url, path, { method: "POST", token: required(remoteToken()), headers: usageHeaders() })).credentials')"#.into())
}
// Bun reads the listing differently for a service lookup, an inventory and
// the doctor's reachability check. Preserve their public error messages.
fn profile_rows<'a>(listing: &'a Value, path: &[&str]) -> Result<&'a [Value]> {
    if listing.is_null() {
        return Err(js_missing_object(Some(listing), "l.profiles"));
    }
    let profiles = listing.get("profiles");
    let inventory = matches!(path, ["profile" | "mcp", "list"] | ["status"]);
    let doctor = path == ["doctor"];
    if profiles.is_none_or(Value::is_null) {
        let expression = if doctor {
            "profiles.length"
        } else if inventory {
            "(await remoteProfiles()).map"
        } else {
            "(await remoteProfiles()).filter"
        };
        return Err(js_missing_object(profiles, expression));
    }
    // Doctor checks reachability separately from enumerating CLI tools.
    // A failed listProfileRefs leaves no probes, even for a partial list.
    if doctor {
        return Ok(listing["profiles"]
            .as_array()
            .filter(|rows| !rows.iter().any(Value::is_null))
            .map_or(&[][..], Vec::as_slice));
    }
    let rows = listing["profiles"]
        .as_array()
        .ok_or_else(|| {
            let (method, callback) = if inventory {
                ("map", "(profile) => profile.service")
            } else {
                ("filter", "(r) => r.service === service")
            };
            let expression = format!("(await remoteProfiles()).{method}");
            Error("UNKNOWN_ERROR",format!("{expression} is not a function. (In '{expression}({callback})', '{expression}' is undefined)"))
        })?;
    if let Some(row) = rows.iter().find(|row| row.is_null()) {
        return Err(js_missing_object(
            Some(row),
            if inventory {
                "profile.service"
            } else {
                "r.service"
            },
        ));
    }
    Ok(rows)
}

pub(crate) struct SdkGrant {
    pub read_only: bool,
    pub json: Box<serde_json::value::RawValue>,
}
/// Keep the credential selected before discovery, even when its URL
/// can't be used as an API base. Login can still compare its origin.
pub(crate) enum Token {
    Env(Zeroizing<String>),
    File(Zeroizing<String>),
}
impl Token {
    pub(crate) fn load(home: &Path) -> Option<Self> {
        if let Ok(token) = env::var("AGENTIO_TOKEN")
            && !token.trim_matches(js_space).is_empty()
        {
            return Some(Self::Env(Zeroizing::new(token)));
        }
        let bytes = Zeroizing::new(fs::read(home.join("token")).ok()?);
        let token = String::from_utf8_lossy(&bytes);
        let token = token.trim_matches(js_space);
        (!token.is_empty()).then(|| Self::File(Zeroizing::new(token.to_owned())))
    }

    pub(crate) fn hub(&self) -> Result<Hub> {
        match self {
            Self::Env(token) => Hub::parse(token, "env"),
            Self::File(token) => Hub::parse(token, "file"),
        }
    }
}

pub struct Hub {
    pub url: String,
    pub(crate) token: Zeroizing<String>,
    source: &'static str,
    agent: ureq::Agent,
    listing: std::sync::OnceLock<HubResult<Value>>,
    catalog: std::sync::OnceLock<Result<crate::mcp::RemoteCatalog>>,
}
/// The CLI pre-action hook uses the leaf and its immediate parent, including
/// nested plugin commands. Check before reading stdin or running setup code.
pub(crate) fn check_command(
    path: &[String],
    hub: std::result::Result<Option<&Hub>, &Error>,
) -> Result<()> {
    let Some(leaf) = path.last().map(String::as_str) else {
        return Ok(());
    };
    let parent = path.iter().rev().nth(1).map_or("", String::as_str);
    let managed = matches!(
        (parent, leaf),
        ("profile", "add" | "rename" | "remove" | "reauth") | ("mcp", "add" | "remove")
    );
    let owner = |name: &str| {
        matches!(
            name,
            "vault" | "key" | "daemon" | "reauth" | "usage" | "mcp"
        )
    };
    let report = matches!((parent, leaf), ("vault", "status") | ("mcp", "list"));
    let local_only =
        !report && (owner(leaf) || owner(parent) || (parent == "profile" && leaf != "list"));
    if !managed && !local_only {
        return Ok(());
    }
    let Some(hub) = hub.map_err(|e| Error(e.0, e.1.clone()))? else {
        return Ok(());
    };
    if managed {
        hub.require_management()
    } else {
        Err(hub.local_only(&path[path.len().saturating_sub(2)..].join(" ")))
    }
}

impl Hub {
    pub fn local_only(&self, command: &str) -> Error {
        self.remote_mode_error(&format!("`agentio {command}`"))
    }

    pub(crate) fn remote_mode_error(&self, action: &str) -> Error {
        config(format!(
            "{action} is not available in remote mode\nSuggestion: This machine uses the vault hub at {}. Manage profiles and keys there.",
            self.url
        ))
    }

    pub fn parse(token: &str, source: &'static str) -> Result<Self> {
        let token = Zeroizing::new(token.trim_matches(js_space).to_owned());
        let malformed = || {
            config(
                "Malformed AGENTIO_TOKEN\nSuggestion: Paste the token exactly as the hub showed it",
            )
        };
        let url = keys::decode_token(&token).ok_or_else(malformed)?.url;
        keys::origin(&url)?;
        // A reverse proxy can mount the API under a path in the token.
        // Query strings and fragments would swallow the appended route.
        if url.contains(['?', '#', '\\']) {
            return Err(invalid("Invalid hub URL"));
        }
        Ok(Self {
            url,
            token,
            source,
            agent: hub_agent(),
            listing: Default::default(),
            catalog: Default::default(),
        })
    }
    // A Hub belongs to one CLI invocation. Dynamic registration, command
    // validation and dispatch all see the same listing or the same failure.
    pub(crate) fn listing(&self) -> Result<&Value> {
        self.listing_report().map_err(Into::into)
    }
    fn listing_report(&self) -> HubResult<&Value> {
        self.listing
            .get_or_init(|| {
                self.fields_report(
                    "/v1/profiles",
                    Object(&[
                        (
                            "profiles",
                            Rows(&[
                                ("service", Keep),
                                ("name", Keep),
                                ("description", Keep),
                                ("readOnly", Keep),
                                ("hasCredentials", Keep),
                            ]),
                        ),
                        (
                            "services",
                            Rows(&[("id", Keep), ("kind", Keep), ("hash", Keep)]),
                        ),
                        ("canManageProfiles", Keep),
                    ]),
                )
            })
            .as_ref()
            .map_err(Clone::clone)
    }
    /// Unlike best-effort command discovery, an explicit MCP inventory
    /// must distinguish an unreadable hub response from an empty catalog.
    pub(crate) fn mcp_listing(&self) -> Result<(&[Value], &[Value])> {
        let listing = self.listing()?;
        if listing.is_null() {
            return Err(js_missing_object(
                Some(listing),
                "(await remoteListing()).services",
            ));
        }
        let services = match &listing["services"] {
            Value::Null => &[][..],
            Value::Array(rows) => rows.as_slice(),
            _ => return Err(Error("UNKNOWN_ERROR", r#"((await remoteListing()).services ?? []).filter is not a function. (In '((await remoteListing()).services ?? []).filter((s) => s.kind === "mcp" && MCP_CMD_PATTERN.test(s.id))', '((await remoteListing()).services ?? []).filter' is undefined)"#.into())),
        };
        if let Some(row) = services.iter().find(|row| row.is_null()) {
            return Err(js_missing_object(Some(row), "s.kind"));
        }
        Ok((services, profile_rows(listing, &["mcp", "list"])?))
    }

    pub(crate) fn discover(&self, home: &Path, cat: &Value) -> Result<&crate::mcp::RemoteCatalog> {
        self.catalog
            .get_or_init(|| crate::mcp::RemoteCatalog::fetch(self, home, cat))
            .as_ref()
            .map_err(|e| Error(e.0, e.1.clone()))
    }
    pub(crate) fn require_management(&self) -> Result<()> {
        let listing = self.listing()?;
        if listing.is_null() {
            return Err(js_missing_object(Some(listing), "l.canManageProfiles"));
        }
        if listing.get("canManageProfiles").is_none() {
            return Err(config(format!(
                "The vault hub at {} does not support managing profiles from an agent\nSuggestion: Update the hub to agentio 2.5 or later",
                self.url
            )));
        }
        if listing["canManageProfiles"] != true {
            return Err(Error(
                "PERMISSION_DENIED",
                format!(
                    "This token may not manage profiles on the vault hub at {}\nSuggestion: Ask the hub owner to allow this key to manage profiles",
                    self.url
                ),
            ));
        }
        Ok(())
    }
    pub(crate) fn request(&self, method: &str, path: &str, body: Value) -> Result<Value> {
        let mut res = self
            .http()
            .fetch(method, path, Some(&body), None, HUB_TIMEOUT)?;
        hub_json(res.body_mut())
    }
    pub(crate) fn get_fields(&self, path: &str, shape: Shape) -> Result<Value> {
        Ok(self.fields_report(path, shape)?)
    }
    fn fields_report(&self, path: &str, shape: Shape) -> HubResult<Value> {
        let mut res = self
            .http()
            .fetch_report("GET", path, None, None, HUB_TIMEOUT)?;
        Ok(hub_fields(res.body_mut(), shape)?)
    }
    fn http(&self) -> HubHttp<'_> {
        HubHttp {
            agent: &self.agent,
            base: &self.url,
            token: Some(&self.token),
        }
    }
    // Credential reads have an empty POST body. Usage metadata travels
    // exclusively in headers, including when reauth skips refresh.
    fn credential_response(
        &self,
        path: &str,
        a: &Args,
    ) -> HubResult<ureq::http::Response<ureq::Body>> {
        self.http()
            .fetch_report("POST", path, None, Some(a), HUB_TIMEOUT)
    }
    fn request_credentials(&self, path: &str, a: &Args) -> HubResult<Value> {
        let mut res = self.credential_response(path, a)?;
        let answer = hub_fields(
            res.body_mut(),
            Object(&[("credentials", Keep), ("readOnly", Keep)]),
        )?;
        // A null or unparseable response is a protocol failure. Only an
        // envelope can report that no grant is stored. Preserve the CLI
        // diagnostic emitted by Bun when accessing the missing envelope.
        if answer.is_null() {
            return Err(invalid_envelope().into());
        }
        Ok(answer)
    }
    pub fn credentials(&self, svc: &str, id: &str, a: &Args) -> HubResult<Value> {
        self.request_credentials(&format!("{}/credentials", route(svc, id)), a)
    }
    pub fn strict_credentials(&self, svc: &str, id: &str, a: &Args) -> HubResult<Value> {
        let response = self.credentials(svc, id, a);
        self.strict_read(svc, id, response)?
            .filter(|reply| vault::credential_present(&reply["credentials"]))
            .ok_or_else(|| crate::plugins::no_credentials(svc, id).into())
    }
    pub(crate) fn sdk_credentials(
        &self,
        svc: &str,
        id: &str,
        a: &Args,
    ) -> Result<Option<SdkGrant>> {
        let path = format!("{}/credentials", route(svc, id));
        let Some(mut response) = self.strict_read(svc, id, self.credential_response(&path, a))?
        else {
            return Ok(None);
        };
        Ok(sdk_grant(response.body_mut())?.filter(|grant| {
            // The grant is already valid JSON. Check JS truthiness without
            // decoding strings, which may contain lone UTF-16 code units.
            match grant.json.get() {
                "null" | "false" | "\"\"" => false,
                raw if matches!(raw.as_bytes()[0], b'-' | b'0'..=b'9') => {
                    raw.parse::<f64>().is_ok_and(|n| n != 0.0)
                }
                _ => true,
            }
        }))
    }
    // A profile may exist before its first sign-in. Only an explicit
    // "No credentials stored" response can turn a 404 into an empty grant.
    fn strict_read<T>(&self, svc: &str, id: &str, response: HubResult<T>) -> HubResult<Option<T>> {
        match response {
            Err(mut e) if e.code == "NOT_FOUND" => {
                if e.detail.starts_with("No credentials stored") {
                    return Ok(None);
                }
                e.detail = format!(
                    "The vault hub at {} cannot hand out {svc}/{id}: {}",
                    self.url, e.detail
                );
                Err(e)
            }
            Err(error) => Err(error),
            Ok(value) => Ok(Some(value)),
        }
    }
    pub fn save_profile(
        &self,
        svc: &str,
        id: &str,
        credentials: &Value,
        read_only: bool,
    ) -> Result<()> {
        let mut body = json!({});
        // Omit an unset flag to preserve restrictions on an existing profile.
        if read_only {
            body["readOnly"] = true.into();
        }
        body["credentials"] = credentials.clone();
        self.request("PUT", &route(svc, id), body)?;
        eprintln!("Stored on the vault hub at {}", self.url);
        Ok(())
    }
    fn edit_profile(&self, svc: &str, id: &str, to: Option<&str>) -> Result<()> {
        let path = route(svc, id);
        let failure = |e: Error| {
            if e.0 == "PROFILE_NOT_FOUND" {
                crate::profiles::missing(svc, id)
            } else {
                e
            }
        };
        if let Some(to) = to {
            crate::profiles::validate(to)?;
            self.request("PATCH", &path, json!({"name":to}))
                .map_err(failure)?;
            println!("Renamed profile \"{id}\" to \"{to}\"");
        } else {
            self.request("DELETE", &path, Value::Null)
                .map_err(failure)?;
            println!("Removed profile \"{id}\"");
        }
        Ok(())
    }
    fn renew(
        &self,
        home: &Path,
        cat: &Value,
        data: &Value,
        listing: &Value,
        a: &Args,
        ids: &[&str],
    ) -> Result<()> {
        let svc = a.arg(0)?;
        let services = crate::google::items(listing, "services");
        let id = crate::profiles::renewal_name(data, a)?
            .map(js_label)
            .unwrap_or_else(|| "undefined".into());
        let Some(hook) = crate::profiles::RenewalHook::select(cat, svc, &id, ids) else {
            return Ok(());
        };
        let path = route(svc, &id);
        let definition = services
            .iter()
            .find(|d| d["kind"] == "mcp" && d["id"] == svc && ids.contains(&svc));
        let load_definition = |expected: &Value| -> Result<Value> {
            let current = self.request("GET", &format!("/v1/services/{svc}"), Value::Null)?;
            if current["kind"] != "mcp"
                || !current["hash"].is_string()
                || current["hash"] != expected["hash"]
            {
                return Err(config("Service changed while signing in, try again"));
            }
            crate::mcp::parse_definition(svc, &current["definition"])
        };
        let def = definition.map(load_definition).transpose()?;
        // Never attempt a refresh before renewal. The rejected refresh token
        // may be precisely why the user is signing in again.
        let renewed = if matches!(hook, crate::profiles::RenewalHook::External) {
            let response =
                self.credential_response(&format!("{path}/credentials?refresh=false"), a);
            let mut response = self.strict_read(svc, &id, response)?;
            // A missing stored grant returns null. A successful response without
            // a credentials property passes undefined to the renewal hook.
            let grant;
            let raw = if let Some(res) = response.as_mut() {
                grant = sdk_grant(res.body_mut())?;
                grant.as_ref().map(|v| v.json.get())
            } else {
                Some("null")
            };
            crate::profiles::RenewedProfile {
                credentials: crate::external::reauth(cat, svc, &id, raw, a.has("no-browser"))?,
                definition: None,
            }
        } else {
            let response =
                self.request_credentials(&format!("{path}/credentials?refresh=false"), a);
            let mut context = self
                .strict_read(svc, &id, response)?
                .map(|mut row| row["credentials"].take())
                .unwrap_or_default();
            // A redacted dynamic registration may require a new client secret.
            if def.is_some()
                && context["clientRegistration"] == "dcr"
                && context["clientSecret"].is_null()
            {
                context.as_object_mut().unwrap().remove("clientId");
            }
            hook.run(cat, a, &id, &context, def.as_ref().unwrap_or(&Value::Null))?
        };
        if let Some(expected) = definition {
            load_definition(expected)?;
            if let Some(entry) = renewed.definition {
                crate::mcp::save_remote_definition(self, home, svc, &expected["hash"], &entry)?;
            }
        }
        self.request(
            "PUT",
            &path,
            json!({"replaceOnly":true,"credentials":renewed.credentials}),
        )?;
        eprintln!("Stored on the vault hub at {}", self.url);
        Ok(())
    }
    pub fn run(self, home: &Path, cat: &Value, a: &Args) -> Result<()> {
        let path = a.path.iter().map(String::as_str).collect::<Vec<_>>();
        if matches!(path.as_slice(), ["vault", "status"]) {
            let listing = self.listing().ok();
            let manage = listing.and_then(|v| v.get("canManageProfiles"));
            if a.has("json") {
                let mut out = json!({"v":1,"event":"vault","mode":"remote","hub":self.url,"tokenSource":self.source});
                if let Some(flag) = manage {
                    out["canManageProfiles"] = flag.clone();
                }
                println!("{out}");
            } else {
                println!(
                    "Hub: {}\nToken: {}",
                    self.url,
                    if self.source == "env" {
                        "AGENTIO_TOKEN".into()
                    } else {
                        home.join("token").display().to_string()
                    }
                );
                if let Some(flag) = manage {
                    println!(
                        "Can manage profiles: {}",
                        if js_truthy(flag) { "yes" } else { "no" }
                    );
                }
            }
            return Ok(());
        }
        let (listing, rows) = match self
            .listing_report()
            .and_then(|listing| Ok((listing, profile_rows(listing, &path)?)))
        {
            Err(e) if path == ["doctor"] => {
                let mut line = "✗ Hub".to_owned();
                if !e.detail.is_empty() {
                    line.push_str("                — ");
                    line.push_str(&e.detail);
                }
                println!("{}", line.trim_end_matches(js_space));
                if let Some(fix) = e.fix.filter(js_truthy) {
                    println!("    fix: {}", js_label(&fix));
                }
                std::process::exit(1)
            }
            Err(e) if path == ["status"] => return Err(Error("STATUS_FAILED", e.detail)),
            result => result.map_err(|e| e.command_error(a))?,
        };
        let mut data = json!({"config":{"profiles":{}},"credentials":{}});
        for p in rows {
            let Some(svc) = p["service"].as_str() else {
                // A service filter ignores unrelated rows. Doctor counts
                // all entries and only needs service IDs for CLI checks.
                if !matches!(path.as_slice(), ["doctor"] | [_, "profile", "list"]) {
                    return Err(config("Missing service"));
                }
                continue;
            };
            // Match profilesOf when importing the hub listing for this
            // invocation. Older hubs can return non-text descriptions.
            let mut entry = p.clone();
            if let Some(fields) = entry.as_object_mut() {
                fields.retain(|k, v| match k.as_str() {
                    "readOnly" => js_truthy(v),
                    "description" => v.as_str().is_some_and(|s| !s.is_empty()),
                    _ => true,
                });
            }
            data["config"]["profiles"]
                .as_object_mut()
                .unwrap()
                .entry(svc)
                .or_insert(json!([]))
                .as_array_mut()
                .unwrap()
                .push(entry);
        }
        let manage = listing["canManageProfiles"] == true;
        let ids: Vec<_> = if crate::plugins::safe_mode() {
            Vec::new()
        } else {
            self.discover(home, cat)
                .into_iter()
                .flat_map(|catalog| catalog.ids())
                .collect()
        };
        crate::profiles::check_service(cat, &data, a, &ids)?;
        if matches!(path.as_slice(), ["profile", "add"] | [_, "profile", "add"])
            && a.has("description")
        {
            return Err(self.remote_mode_error("Setting a profile description"));
        }
        match path.as_slice() {
            ["profile", "add"] if ids.contains(&a.arg(0)?) => {
                let cmd = a.arg(0)?;
                return crate::mcp::add_profile(
                    &mut crate::mcp::Backend::remote(self, home, Some(cmd), cat)?,
                    a,
                    cmd,
                );
            }

            ["doctor"] => {
                let n = match &listing["profiles"] {
                    Value::Array(rows) => rows.len().to_string(),
                    Value::String(s) => s.encode_utf16().count().to_string(),
                    value => js_field(value, "length"),
                };
                // Diagnostic display only. Management still requires true.
                let rights = if js_truthy(&listing["canManageProfiles"]) {
                    ", can manage profiles"
                } else {
                    ""
                };
                let tools = crate::status::cli_checks(&data["config"]["profiles"])?;
                println!(
                    "✓ Hub                — {}, {n} profile(s) allowed for this token{rights}",
                    self.url
                );
                for line in tools {
                    println!("{line}");
                }
                return Ok(());
            }
            ["status"] => {
                if !crate::plugins::safe_mode()
                    && let Ok(catalog) = self.discover(home, cat)
                {
                    // Validation sends credentials to the server, so skip
                    // cached fallback definitions from a previous revision.
                    for (id, def) in catalog.current() {
                        data["config"]["mcp"][id] = def.clone();
                    }
                }
                return crate::status::remote(
                    &self,
                    home,
                    &data,
                    listing.get("canManageProfiles"),
                    a,
                    cat,
                );
            }
            ["profile", "list"] => println!(
                "{}",
                vault::profiles(&data, &cat["services"], a.pos.first().map(String::as_str))?
            ),
            [svc, "profile", "list"] => crate::profiles::list(
                svc,
                a,
                crate::google::items(&data["config"]["profiles"], svc),
                crate::profiles::Listing::Remote(&self),
            )?,
            [_, "profile", "add"] | ["profile", "add"] if manage => {
                let svc = if a.path.len() == 2 {
                    a.arg(0)?
                } else {
                    &a.path[0]
                };
                let result = crate::profiles::setup(cat, svc, a)?;
                result.save(
                    &mut RemoteTarget {
                        hub: &self,
                        data: &mut data,
                    },
                    svc,
                    a,
                )?;
            }
            ["profile", "reauth"] if manage => {
                return self.renew(home, cat, &data, listing, a, &ids);
            }
            ["profile", op @ ("remove" | "rename")] if manage => {
                self.edit_profile(
                    a.arg(0)?,
                    a.arg(1)?,
                    if *op == "rename" {
                        Some(a.arg(2)?)
                    } else {
                        None
                    },
                )?;
            }
            [svc, "profile", op @ ("rename" | "remove")] if manage => {
                let id = a
                    .get("profile")
                    .ok_or_else(|| invalid("Missing --profile"))?;
                self.edit_profile(
                    svc,
                    id,
                    if *op == "rename" {
                        Some(a.get("to").ok_or_else(|| invalid("Missing --to"))?)
                    } else {
                        None
                    },
                )?;
            }
            [svc, ..] if cat["external"][svc].is_object() => {
                let command = crate::external::prepare(cat, a)?;
                let entry = crate::profiles::resolve(&data, svc, a)?;
                let profile = vault::name(entry).ok_or_else(|| config("Malformed profile"))?;
                command.authorize(profile, entry["readOnly"] == true, true)?;
                let grant = self
                    .sdk_credentials(svc, profile, a)?
                    .ok_or_else(|| plugins::no_credentials(svc, profile))?;
                command.authorize(profile, grant.read_only, true)?;
                return command.execute_json(profile, grant.json.get());
            }
            _ => return plugins::dispatch(plugins::Backend::Remote(self, data), a),
        }
        Ok(())
    }
}
fn route(svc: &str, id: &str) -> String {
    format!(
        "/v1/profiles/{}/{}",
        encode_component(svc),
        encode_component(id)
    )
}

struct RemoteTarget<'a> {
    hub: &'a Hub,
    data: &'a mut Value,
}
impl crate::profiles::Target for RemoteTarget<'_> {
    fn data_mut(&mut self) -> &mut Value {
        self.data
    }
    fn persist(&mut self, svc: &str, id: &str, ro: bool) -> Result<()> {
        self.hub
            .save_profile(svc, id, &self.data["credentials"][svc][id], ro)
    }
}

const HUB_TIMEOUT: Duration = Duration::from_secs(15);
fn hub_agent() -> ureq::Agent {
    services::http_agent(HUB_TIMEOUT)
}

pub(crate) struct HubHttp<'a> {
    pub agent: &'a ureq::Agent,
    pub base: &'a str,
    pub token: Option<&'a str>,
}
impl HubHttp<'_> {
    // All hub routes share fetch semantics and typed errors. Even a GET
    // must stay on the hub origin: its response can supply credentials,
    // service definitions or device login instructions.
    pub fn fetch(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        usage: Option<&Args>,
        timeout: Duration,
    ) -> Result<ureq::http::Response<ureq::Body>> {
        Ok(self.fetch_report(method, path, body, usage, timeout)?)
    }
    fn fetch_report(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        usage: Option<&Args>,
        timeout: Duration,
    ) -> HubResult<ureq::http::Response<ureq::Body>> {
        let base = self.base;
        let offline = |reason: &str| {
            Error(
                "NETWORK_ERROR",
                format!(
                    "Cannot reach the vault hub at {base}{reason}\nSuggestion: Check the network, and that the hub daemon is running"
                ),
            )
        };
        let data = body
            .filter(|_| matches!(method, "POST" | "PATCH" | "PUT"))
            .map(|v| Zeroizing::new(js_json(v, false)));
        let usage = usage.map(|args| (hostname(), args.path.join(" ")));
        let mut res = services::redirect_chain(
            method,
            &format!("{base}{path}"),
            Some(timeout),
            services::FETCH_REDIRECT_LIMIT,
            |cause| match cause {
                services::RedirectFailure::Limit => {
                    offline(&format!(": {}", services::TOO_MANY_REDIRECTS))
                }
                services::RedirectFailure::Timeout => offline(": The operation timed out."),
                services::RedirectFailure::Invalid => offline(": Invalid redirect"),
            },
            |verb, url, authorized, remaining| {
                if !authorized {
                    return Err(offline(": Cross-origin hub redirect refused"));
                }
                let agent = self.agent;
                macro_rules! headers {
                    ($builder:expr) => {{
                        let mut req = $builder.config().timeout_global(remaining).build();
                        if let Some(token) = self.token {
                            req = req.header("Authorization", format!("Bearer {token}"));
                        }
                        if let Some((host, command)) = &usage {
                            req = req.header("X-Agentio-Version", env!("CARGO_PKG_VERSION"));
                            if crate::usage::header(host, "host") {
                                req = req.header("X-Agentio-Host", host.as_str());
                            }
                            if crate::usage::header(command, "command") {
                                req = req.header("X-Agentio-Command", command.as_str());
                            }
                        }
                        req
                    }};
                }
                match verb {
                    "GET" => headers!(agent.get(url)).call(),
                    "DELETE" => headers!(agent.delete(url)).call(),
                    "POST" if data.is_none() => headers!(agent.post(url)).send_empty(),
                    "POST" | "PATCH" | "PUT" => {
                        let req = match verb {
                            "POST" => agent.post(url),
                            "PATCH" => agent.patch(url),
                            _ => agent.put(url),
                        };
                        let data = data
                            .as_ref()
                            .ok_or_else(|| invalid("Missing hub request body"))?;
                        headers!(req)
                            .header("Content-Type", "application/json")
                            .send(data.as_bytes())
                    }
                    _ => return Err(invalid("Invalid hub method")),
                }
                .map_err(|e| match services::fetch_reason(url, e) {
                    Some(reason) => offline(&format!(": {reason}")),
                    None => offline(""),
                })
            },
        )?;
        check_response(base, method, path, &mut res, self.token, body)?;
        Ok(res)
    }
}

// A device login can poll for ten minutes. Keep one connection pool for
// the whole exchange, separate from the authenticated discovery client.
pub(crate) fn device_requests(base: &str) -> impl Fn(&str, &Value) -> Result<Value> + '_ {
    let agent = hub_agent();
    move |suffix, body| {
        let http = HubHttp {
            agent: &agent,
            base,
            token: None,
        };
        device_request(&http, suffix, body)
    }
}

fn device_request(http: &HubHttp<'_>, suffix: &str, body: &Value) -> Result<Value> {
    let path = format!("/v1/device{suffix}");
    let mut res = http.fetch("POST", &path, Some(body), None, HUB_TIMEOUT)?;
    let fields = if suffix.is_empty() {
        Object(&[
            ("userCode", Keep),
            ("deviceCode", Keep),
            ("expiresIn", Keep),
            ("interval", Keep),
            ("scopes", Keep),
        ])
    } else {
        Object(&[
            ("status", Keep),
            ("token", Keep),
            (
                "key",
                Object(&[
                    ("id", Keep),
                    ("name", Keep),
                    ("allowedProfiles", Keep),
                    ("readOnly", Keep),
                    ("canManageProfiles", Keep),
                    ("requestsPerMinute", Keep),
                ]),
            ),
        ])
    };
    hub_fields(res.body_mut(), fields)
}
// Keep credential JSON intact for the SDK, including individual escaped
// UTF-16 units. Like JavaScript property access, only null or invalid JSON
// fails here. Arrays and primitives have no credentials property.
fn sdk_grant(body: &mut ureq::Body) -> Result<Option<SdkGrant>> {
    use serde_json::value::RawValue;
    let bytes = hub_bytes(body)?;
    let text = fetch_text(&bytes);
    if !text.trim_start().starts_with('{') {
        return match serde_json::from_str::<&RawValue>(&text) {
            Ok(raw) if raw.get() != "null" => Ok(None),
            _ => Err(invalid_envelope()),
        };
    }
    let mut envelope: std::collections::HashMap<String, Box<RawValue>> =
        serde_json::from_str(&text).map_err(|_| invalid_envelope())?;
    let read_only = envelope.get("readOnly").is_none_or(|v| v.get() != "false");
    Ok(envelope
        .remove("credentials")
        .map(|json| SdkGrant { read_only, json }))
}

// A returned grant includes metadata outside the uploaded credentials.
// Read the whole body before acknowledging any operation, even when the
// caller only needs the status. Never turn a truncated reply into success.
fn hub_bytes(body: &mut ureq::Body) -> Result<Zeroizing<Vec<u8>>> {
    services::response_bytes(
        body,
        (crate::daemon::MAX_REQUEST_BYTES + 1024 * 1024) as u64,
        "vault hub",
    )
}

// hubCall maps complete empty or malformed JSON to null. A failed transfer
// is an error before JSON parsing, including for profile writes.
pub(crate) fn hub_json(body: &mut ureq::Body) -> Result<Value> {
    hub_fields(body, Keep)
}

// Newer hubs may include metadata outside the local JSON value range.
// Validate the whole reply before using any field. Never coerce grant data.
pub(crate) fn hub_fields(body: &mut ureq::Body, shape: Shape) -> Result<Value> {
    let bytes = hub_bytes(body)?;
    let raw = fetch_text(&bytes);
    Ok(shape
        .read(raw.trim_start_matches([' ', '\t', '\r', '\n']))
        .unwrap_or(Value::Null))
}

/// A proxy or hub may quote a rejected request in either error field. Scrub
/// only those fields, leaving the error code and local instructions intact.
fn reflects_secret(message: &str, token: Option<&str>, body: Option<&Value>) -> bool {
    let body = body.unwrap_or(&Value::Null);
    let credentials = &body["credentials"];
    let grants = [
        "accessToken",
        "access_token",
        "refreshToken",
        "refresh_token",
        "token",
        "apiKey",
        "password",
        "privateKey",
        "clientSecret",
    ]
    .into_iter()
    .filter_map(|key| credentials[key].as_str());
    let values = credentials["values"]
        .as_object()
        .into_iter()
        .flat_map(|map| map.values())
        .filter_map(Value::as_str);
    let secrets = token
        .into_iter()
        .chain(body["replaces"].as_str())
        .chain(body["deviceCode"].as_str())
        .chain(grants)
        .chain(values)
        .filter(|s| !s.is_empty() && s.len() <= message.len());
    // Bound repeated scans for a large import. Suppress the whole field on
    // a match so overlapping values cannot leave fragments of one another.
    let mut budget = 32 * 1024 * 1024usize;
    for secret in secrets {
        let Some(left) = budget.checked_sub(message.len()) else {
            return true;
        };
        budget = left;
        if crate::oauth::secret_forms(secret)
            .iter()
            .any(|form| message.contains(form))
        {
            return true;
        }
    }
    false
}

// Keep the two hub fields separate until the caller chooses how to render
// them. Either can contain a literal line beginning with "Suggestion:".
pub(crate) type HubResult<T> = std::result::Result<T, HubFailure>;

#[derive(Clone)]
pub(crate) struct HubFailure {
    pub code: &'static str,
    pub detail: String,
    fix: Option<Value>,
}

impl From<Error> for HubFailure {
    fn from(error: Error) -> Self {
        let (detail, fix) = Error::split_suggestion(&error.1)
            .map_or((error.1.as_str(), None), |(m, s)| (m, Some(Value::from(s))));
        Self {
            code: error.0,
            detail: detail.to_owned(),
            fix,
        }
    }
}

impl HubFailure {
    // At a command boundary the hub has already supplied the event fields.
    // Avoid parsing a suggestion out of arbitrary text a second time.
    pub fn command_error(self, args: &Args) -> Error {
        if !args.json_errors {
            return self.into();
        }
        let mut event = json!({"v":1,"event":"error","code":self.code,"message":self.detail});
        if let Some(fix) = self.fix {
            event["suggestion"] = fix;
        }
        println!("{}", js_json(&event, false));
        Error("REPORTED_ERROR", self.code.into())
    }
}

impl From<HubFailure> for Error {
    fn from(e: HubFailure) -> Self {
        let mut detail = e.detail;
        if let Some(fix) = e.fix.filter(|s| s.is_string() || js_truthy(s)) {
            detail.push_str("\nSuggestion: ");
            detail.push_str(&js_label(&fix));
        }
        Error(e.code, detail)
    }
}

/// Leave successful bodies untouched so session media can stream directly to disk.
fn check_response(
    base: &str,
    method: &str,
    path: &str,
    res: &mut ureq::http::Response<ureq::Body>,
    token: Option<&str>,
    body: Option<&Value>,
) -> HubResult<()> {
    if !res.status().is_success() {
        let status = res.status().as_u16();
        // A truncated or malformed diagnostic falls back to HTTP status.
        // Discard unrelated metadata without repeating the failed request.
        let answer = services::response::receipt(
            res.body_mut(),
            10 * 1024 * 1024,
            "vault hub",
            &[("code", Keep), ("error", Display), ("suggestion", Display)],
        )
        .unwrap_or_default();
        const CODES: &[&str] = &[
            "AUTH_FAILED",
            "AUTH_EXPIRED",
            "TOKEN_EXPIRED",
            "PROFILE_NOT_FOUND",
            "INVALID_PARAMS",
            "API_ERROR",
            "NETWORK_ERROR",
            "PERMISSION_DENIED",
            "READ_ONLY_PROFILE",
            "PREMIUM_REQUIRED",
            "NO_ACTIVE_DEVICE",
            "RATE_LIMITED",
            "QUOTA_EXCEEDED",
            "NOT_FOUND",
            "CONFIG_ERROR",
            "VAULT_NOT_CONFIGURED",
            "VAULT_LOCKED",
            "VAULT_CORRUPT",
        ];
        let code = CODES
            .iter()
            .copied()
            .find(|s| answer["code"] == *s)
            .unwrap_or(match status {
                401 => "AUTH_FAILED",
                403 => "PERMISSION_DENIED",
                404 => "NOT_FOUND",
                429 => "RATE_LIMITED",
                _ => "API_ERROR",
            });
        let detail = if answer["error"].is_null() {
            format!("HTTP {status}")
        } else {
            let text = js_label(&answer["error"]);
            if reflects_secret(&text, token, body) {
                "[redacted]".into()
            } else {
                text
            }
        };
        if code == "NOT_FOUND"
            && path.starts_with("/v1/services/")
            && (method == "PUT" || (method == "DELETE" && answer["error"] == "Not found"))
        {
            return Err(config(format!(
                "The vault hub at {base} cannot change MCP servers from another machine\nSuggestion: Update the hub, or run the command on the hub host"
            )).into());
        }
        if code == "NOT_FOUND"
            && method == "PUT"
            && let Some((service, name)) = path
                .strip_prefix("/v1/profiles/")
                .and_then(|v| v.split_once('/'))
            && !name.contains('/')
        {
            let service = percent_encoding::percent_decode_str(service).decode_utf8_lossy();
            return Err(config(format!(
                "The vault hub at {base} does not know the service \"{service}\"\nSuggestion: The hub is running an older agentio. Update it, or unset the hub token to store this profile in the local vault."
            )).into());
        }
        let (code, detail, fix) = match code {
            "AUTH_FAILED" => (
                code,
                format!("The vault hub rejected this token: {detail}"),
                Some("Get a new token from the hub admin UI, or `agentio key create` on the hub host".into()),
            ),
            "TOKEN_EXPIRED" => (
                code,
                format!("Re-authentication is needed on the vault host: {detail}"),
                Some("Reauth the profile on the hub host, then retry".into()),
            ),
            "VAULT_LOCKED" => (
                "CONFIG_ERROR",
                "The vault is locked on the hub".into(),
                Some(format!("Unlock it at {base}/ui").into()),
            ),
            _ => (
                code,
                detail,
                answer.get("suggestion").map(|fix| {
                    // Check both the text representation and the entire JSON
                    // value, including object keys and nested values.
                    if reflects_secret(&js_label(fix), token, body)
                        || ((fix.is_array() || fix.is_object())
                            && reflects_secret(&js_json(fix, false), token, body))
                    {
                        Value::from("[redacted]")
                    } else {
                        fix.clone()
                    }
                }),
            ),
        };
        return Err(HubFailure { code, detail, fix });
    }
    Ok(())
}
