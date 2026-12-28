use super::*;
use crate::store::Store;

// Project the startup catalog once. MCP definitions and profile details
// still come from the current vault on each request.
pub(super) fn builtins(cat: &Value) -> Value {
    let mut brands = json!({});
    let mut out = json!({});
    for service in crate::plugins::REGISTRY {
        let id = service.id();
        brands[id] = cat["plugins"][id]["brandUrl"].clone();
        let mut metadata = cat["plugins"][id]["admin"].clone();
        metadata["addable"] = service.addable().into();
        metadata["session"] = matches!(service, crate::plugins::Service::Session(_)).into();
        metadata["reauth"] =
            matches!(service,crate::plugins::Service::Profile(p) if p.reauthenticate.is_some())
                .into();
        out[id] = metadata;
    }
    json!({"admin": out, "brands": brands})
}

// Shared by the initial page and the services endpoint. Do not include
// endpoints, tools or profile data in the inline script.
pub(super) fn metadata(definitions: &Value, extensions: &Value) -> Value {
    let mut out = extensions["builtins"]["admin"].clone();
    for (id, plugin) in extensions["external"].as_object().into_iter().flatten() {
        let spec = &plugin["spec"];
        out[id] = json!({"displayName":spec["displayName"],"addable":spec["profile"].is_object(),"session":false,"reauth":spec["profile"]["reauth"]==true});
        if let Some(color) = spec["brand"]["color"].as_str().filter(|s| {
            s.len() == 7 && s.starts_with('#') && s[1..].bytes().all(|b| b.is_ascii_hexdigit())
        }) {
            out[id]["color"] = color.into()
        }
    }
    for (id, def) in definitions.as_object().into_iter().flatten() {
        if !crate::mcp::registered(id, def, extensions) || out.get(id).is_some() {
            continue;
        }
        out[id] =
            json!({"displayName":def["displayName"],"addable":true,"session":false,"reauth":true});
    }
    out
}

// Only the authenticated services API includes stored server summaries.
// A plugin can have been installed after a definition was saved. Preserve
// its capabilities and name, while showing the owner's stored catalog.
pub(super) fn services(data: &Value, extensions: &Value) -> Result<Value> {
    let definitions = &data["config"]["mcp"];
    let mut services = metadata(definitions, extensions);
    for (id, def) in definitions.as_object().into_iter().flatten() {
        let Some(service) = services.get_mut(id) else {
            continue;
        };
        let malformed = |message: &str| Error("API_ERROR", message.into());
        if def.is_null() {
            return Err(malformed(
                "null is not an object (evaluating 'entry.catalog')",
            ));
        }
        let tools = match &def["catalog"]["tools"] {
            Value::Null => &[][..],
            Value::Array(tools) => tools.as_slice(),
            _ => {
                return Err(malformed(
                    r#"tools.filter is not a function. (In 'tools.filter((tool) => effectiveAccess(tool, void 0) === "write")', 'tools.filter' is undefined)"#,
                ));
            }
        };
        if tools.iter().any(Value::is_null) {
            return Err(malformed("null is not an object (evaluating 'tool.name')"));
        }
        let held = tools
            .iter()
            .filter(|t| crate::cli::js_truthy(&t["held"]))
            .map(|t| &t["slug"])
            .collect::<Vec<_>>();
        let write = tools
            .iter()
            .filter(|t| !crate::mcp::catalog_readable(t))
            .count();
        let fetched = &def["catalog"]["fetchedAt"];
        let mut summary = json!({"tools":tools.len(),"write":write,"held":held,"fetchedAt":""});
        if let Some(url) = def.get("url") {
            summary["url"] = url.clone();
        }
        if !fetched.is_null() {
            summary["fetchedAt"] = fetched.clone();
        }
        service["mcp"] = summary;
    }
    Ok(json!({"services":services}))
}

pub(super) enum Edit {
    Profile {
        service: String,
        name: String,
        change: Change,
    },
    Access(admin::Access),
    Passkey(Box<admin::PasskeyEdit>),
    Remote,
}

pub(super) enum Change {
    Delete,
    Rename(String),
    Update {
        read_only: Option<bool>,
        description: Option<String>,
        expected_description: Option<String>,
    },
}

impl Change {
    pub fn patch(bytes: &[u8]) -> Result<Self> {
        let text = crate::services::fetch_text(bytes);
        let body = ObjectBody::parse(&text)?;
        if let Some(to) = body.string("name")? {
            crate::profiles::validate(&to)?;
            return Ok(Self::Rename(to));
        }
        let description = body.string("description")?;
        let read_only = body.flag("readOnly")?;
        if description.is_none() && read_only.is_none() {
            return Err(invalid("readOnly must be true or false"));
        }
        let description = description
            .as_deref()
            .map(crate::profiles::description)
            .transpose()?;
        Ok(Self::Update {
            read_only,
            description: description.map(str::to_owned),
            expected_description: if description.is_some() {
                body.string("expectedDescription")?
            } else {
                None
            },
        })
    }

    fn apply(
        self,
        sessions: &mut sessions::Sessions,
        store: &mut Store,
        svc: &str,
        id: &str,
    ) -> Result<(u16, Value)> {
        let (read_only, description, expected) = match &self {
            Self::Update {
                read_only,
                description,
                expected_description,
            } => (
                *read_only,
                description.as_deref(),
                expected_description.as_deref(),
            ),
            edit => {
                let to = if let Self::Rename(name) = edit {
                    Some(name.as_str())
                } else {
                    None
                };
                if crate::plugins::session(svc).is_some() {
                    sessions.edit_profile(store, id, to)?;
                } else {
                    crate::profiles::commit_edit(store, svc, id, to)?;
                }
                return Ok(match to {
                    Some(to) => (200, json!({"service":svc,"name":to})),
                    None => (204, Value::Null),
                });
            }
        };
        let p = crate::profiles::stored_entry_mut(&mut store.data, svc, id)?;
        // Compare with the vault we just locked, before applying either
        // field of a combined PATCH. Older clients omit the precondition.
        if let Some(expected) = expected {
            let current = p["description"].as_str().unwrap_or_default();
            if expected != current && description != Some(current) {
                return Ok((
                    409,
                    json!({
                        "code":"DESCRIPTION_CHANGED",
                        "error":"Description changed elsewhere.",
                        "currentDescription":current
                    }),
                ));
            }
        }
        crate::profiles::edit_entry(p, read_only, description)?;
        let mut response = json!({"service":svc,"name":id});
        if let Some(d) = description {
            response["description"] = d.into()
        }
        if let Some(flag) = read_only {
            response["readOnly"] = flag.into()
        }
        store.save()?;
        Ok((200, response))
    }
}

// The daemon commits one edit at a time. Waiting requests retain no
// vault snapshot or passphrase.
#[derive(Default)]
pub(super) struct Edits(std::collections::VecDeque<(Edit, Request)>);

impl Edits {
    pub fn active(&self) -> bool {
        !self.0.is_empty()
    }

    pub fn submit(&mut self, edit: Edit, req: Request) {
        if self.0.len() >= 128 {
            respond(
                req,
                error_response(Error("RATE_LIMITED", "Too many pending vault edits".into())),
            );
        } else {
            self.0.push_back((edit, req));
        }
    }

    pub fn poll(
        &mut self,
        vault: VaultRef<'_>,
        state: &mut State,
        keepalive: &keepalive::Keepalive,
    ) -> Option<(Request, Store)> {
        for i in (0..self.0.len()).rev() {
            let (edit, req) = &self.0[i];
            if req.cancelled() {
                self.0.remove(i);
                continue;
            }
            let error = match edit {
                Edit::Remote if state.data.is_none() => {
                    Error("VAULT_LOCKED", "Vault is locked on the hub".into())
                }
                Edit::Remote => continue,
                Edit::Passkey(edit) if edit.active(&state.admin, req) => continue,
                Edit::Passkey(_) => Error("AUTH_FAILED", "Unauthorized".into()),
                _ if state.admin.active(admin::session_id(req)) => continue,
                _ => Error("AUTH_FAILED", "Unauthorized".into()),
            };
            let (_, req) = self.0.remove(i).unwrap();
            respond(req, error_response(error));
        }
        let (edit, req) = self.0.front()?;
        // Sign-in must be able to update its counter while the vault is locked.
        if matches!(edit, Edit::Passkey(_)) {
            let writer = passkeys::Writer::try_new(vault).transpose()?;
            let (Edit::Passkey(edit), req) = self.0.pop_front().unwrap() else {
                unreachable!()
            };
            let reply = writer
                .and_then(|writer| edit.apply(vault, writer, &mut state.admin, &mut state.data));
            let (code, body) = reply.unwrap_or_else(error_response);
            respond_with_cookie(req, code, body.to_string(), state.admin.cookie.take());
            return None;
        }
        let password = state.admin.password()?;
        if matches!(edit, Edit::Remote)
            && (keepalive.conflicts(req)
                || state.refresh.conflicts(req)
                || state.checks.conflicts(req))
        {
            return None;
        }
        let result = vault.try_open(password).transpose()?;
        let (edit, req) = self.0.pop_front().unwrap();
        let reply = match result {
            Ok(mut store) => {
                let reply = match edit {
                    Edit::Remote => return Some((req, store)),
                    Edit::Passkey(_) => unreachable!(),
                    Edit::Profile {
                        service,
                        name,
                        change,
                    } => change.apply(&mut state.sessions, &mut store, &service, &name),
                    Edit::Access(access) => access.apply(&mut state.admin, &mut store),
                };
                if reply.is_ok() {
                    state.data = Some(store.data);
                }
                reply
            }
            Err(err) => Err(err),
        };
        state
            .sessions
            .reply_to_edit(req, reply.unwrap_or_else(error_response));
        None
    }
}

// Browser-visible details are an allowlist, independent of validation and of
// the credentials returned to an authenticated machine.
fn link(raw: &str) -> Option<&str> {
    let raw = raw.trim_matches(crate::cli::js_space);
    if raw.encode_utf16().count() > 400 {
        return None;
    }
    let parsed = url::Url::parse(raw).ok()?;
    (matches!(parsed.scheme(), "http" | "https")
        && parsed.username().is_empty()
        && parsed.password().is_none())
    .then_some(raw)
}
fn details(id: &str, c: &Value, brand: &str) -> Value {
    let description = crate::plugins::lookup(id)
        .and_then(|plugin| plugin.describe)
        .filter(|_| crate::cli::js_truthy(c))
        .map(|describe| describe(c))
        .unwrap_or_default();
    let mut out = json!({});
    let account = description.account.trim_matches(crate::cli::js_space);
    if !account.is_empty()
        && account.encode_utf16().count() <= crate::plugins::Description::MAX_ACCOUNT
    {
        out["account"] = account.into()
    }
    if let Some(url) = link(&description.url) {
        out["url"] = url.into()
    } else if let Some(url) = link(brand) {
        out["url"] = url.into();
        out["serviceUrl"] = true.into()
    }
    out
}

pub(super) fn describe(report: &mut Value, data: &Value, extensions: &Value) {
    for (id, rows) in report["services"].as_object_mut().unwrap() {
        let brand = extensions["builtins"]["brands"][id]
            .as_str()
            .or_else(|| extensions["external"][id]["spec"]["brand"]["url"].as_str())
            .unwrap_or_default();
        for row in rows.as_array_mut().unwrap() {
            let name = js_field(row, "profile");
            let display = details(id, &data["credentials"][id][name], brand);
            row.as_object_mut()
                .unwrap()
                .extend(display.as_object().unwrap().clone());
        }
    }
}

#[test]
#[ignore = "uses the pinned Bun source in the Docker development image"]
fn compare_bun_profile_details() {
    let result = std::process::Command::new("bun")
        .arg("tests/admin-details.ts")
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let fixtures: Vec<Value> = serde_json::from_slice(&result.stdout).unwrap();
    let services = fixtures
        .iter()
        .map(|row| row["service"].as_str().unwrap())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        services,
        crate::plugins::REGISTRY
            .iter()
            .map(crate::plugins::Service::id)
            .collect()
    );
    assert!(fixtures.len() >= 163);
    let cat = crate::catalog::load();
    for row in fixtures {
        let id = row["service"].as_str().unwrap();
        assert_eq!(
            crate::plugins::lookup(id)
                .and_then(|plugin| plugin.describe)
                .is_some(),
            row["hasDescription"] == true,
            "description registration for {id}"
        );
        let actual = details(
            id,
            &row["credentials"],
            crate::google::text(&cat["plugins"][id], "brandUrl"),
        );
        assert!(!actual.to_string().contains("PRIVATE"));
        assert_eq!(actual, row["expected"], "{id}");
    }
}
