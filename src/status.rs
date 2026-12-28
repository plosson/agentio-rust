use crate::{
    cli::*,
    store::{Snapshot, Store},
    vault,
};
use serde_json::{Value, json};
use std::{io::IsTerminal, path::Path, sync::mpsc, thread, time::Duration};

mod doctor;
pub use doctor::{cli_checks, doctor};

pub fn run(
    home: std::path::PathBuf,
    a: &Args,
    cat: &Value,
    hub: Result<Option<crate::remote::Hub>>,
) -> Result<()> {
    // The status command streams its heading before opening the vault or
    // contacting the hub. Its action catches failures even in JSON mode.
    let human = !a.has("json");
    if human {
        println!("agentio v{}", env!("CARGO_PKG_VERSION"));
        streams::check_output()?;
    }
    let run = || -> Result<()> {
        if let Some(hub) = hub? {
            if human {
                println!("Hub: {}\n", hub.url);
                streams::check_output()?;
            }
            return hub.run(&home, cat, a);
        }
        if human {
            println!("Config: {}\n", home.display());
            streams::check_output()?;
        }
        let snapshot = Store::open(home.clone(), a)?.detach();
        let report = local(&home, &snapshot, a, cat, None)?;
        if !human {
            println!("{}", js_json(&report, true));
        }
        Ok(())
    };
    run().map_err(|e| {
        if matches!(e.0, "OUTPUT_FAILED" | "STATUS_FAILED") {
            return e;
        }
        Error(
            "STATUS_FAILED",
            e.1.split("\nSuggestion: ")
                .next()
                .unwrap_or_default()
                .into(),
        )
    })
}
#[derive(Clone, Copy)]
enum Source<'a> {
    Local(&'a Snapshot),
    Remote(&'a crate::remote::Hub, &'a Value),
}

// Keep the checked grant separate from the printable status report.
struct PendingRenewal {
    service: String,
    name: String,
    selected: Option<Value>,
    reason: String,
    credentials: Value,
    definition: Value,
}

fn local(
    home: &Path,
    snapshot: &Snapshot,
    a: &Args,
    cat: &Value,
    pending: Option<&mut Vec<PendingRenewal>>,
) -> Result<Value> {
    let report = json!({"version":env!("CARGO_PKG_VERSION"),"configDir":home,"services":{}});
    collect(report, home, a, cat, Source::Local(snapshot), pending)
}
pub fn remote(
    hub: &crate::remote::Hub,
    home: &Path,
    data: &Value,
    manage: Option<&Value>,
    a: &Args,
    cat: &Value,
) -> Result<()> {
    let mut report = json!({"version":env!("CARGO_PKG_VERSION"),"hub":hub.url});
    if let Some(flag) = manage {
        report["canManageProfiles"] = flag.clone();
    }
    report["services"] = json!({});
    let report = collect(report, home, a, cat, Source::Remote(hub, data), None)?;
    if a.has("json") {
        println!("{}", js_json(&report, true));
    }
    Ok(())
}
fn failure(err: Error) -> Value {
    failure_detail(err.0, err.message())
}
fn failure_detail(code: &str, detail: &str) -> Value {
    let message = if code == "TOKEN_EXPIRED" {
        "refresh token rejected, re-authenticate"
    } else {
        detail
    };
    json!({"valid":false,"error":message})
}
// Both the daemon's in-process probe and CLI session calls report one
// unhealthy row on failure. Other profiles still get their checks.
pub(crate) fn session_validation(result: crate::remote::HubResult<Value>) -> Value {
    let session = match result {
        Err(err) => return failure_detail(err.code, &err.detail),
        Ok(Value::Null) => {
            return json!({"valid":false,"error":"null is not an object (evaluating 'session.state')"});
        }
        Ok(session) => session,
    };
    if session["state"] == "open" {
        let mut row = json!({"valid":true});
        if js_truthy(&session["account"]) {
            row["info"] = session["account"].clone();
        }
        return row;
    }
    // A closed session formats its diagnostic during the check. A bad
    // diagnostic fails just this row, including in the dashboard.
    for key in ["state", "detail"] {
        if let Err(err) = check_interpolation(&session[key]) {
            return failure(err);
        }
    }
    let mut error = format!("session {}", js_field(&session, "state"));
    if js_truthy(&session["detail"]) {
        error.push_str(": ");
        error.push_str(&js_label(&session["detail"]));
    }
    json!({"valid":false,"error":error})
}

pub(crate) fn validation(result: Result<String>) -> Value {
    validation_info(result.map(|s| (!s.is_empty()).then(|| Value::String(s))))
}
pub(crate) fn validation_info(result: Result<Option<Value>>) -> Value {
    match result {
        Ok(None) => json!({"valid":true}),
        Ok(Some(info)) => json!({"valid":true,"info":info}),
        Err(err) => failure(err),
    }
}
fn check_profile(
    id: &str,
    name: &str,
    selected: Option<&Value>,
    a: &Args,
    cat: &Value,
    source: Source<'_>,
    credentials: &mut Value,
) -> Result<Value> {
    use crate::lifecycle::{Refresh, ensure_selected, update_selected};
    let plugin = crate::plugins::lookup(id);
    let external = cat["external"][id]["spec"]["profile"].is_object();
    let mcp = if plugin.is_none()
        && !external
        && crate::mcp::available(id, cat)
        && !crate::plugins::safe_mode()
    {
        match source {
            Source::Local(st) => &st.data["config"]["mcp"][id],
            Source::Remote(_, data) => &data["config"]["mcp"][id],
        }
    } else {
        &Value::Null
    };
    if !mcp.is_object() && !external && plugin.is_none() {
        return Ok(json!({"valid":false,"error":"plugin is not installed in this agentio build"}));
    }
    let validate =
        |c: &Value, initial_local| validate_profile(id, name, cat, mcp, c, initial_local);
    let snapshot = match source {
        Source::Remote(hub, _) => {
            if external {
                let grant = hub
                    .sdk_credentials(id, name, a)?
                    .ok_or_else(|| crate::plugins::no_credentials(id, name))?;
                return crate::external::check(cat, id, name, grant.json.get(), false);
            }
            return match hub.strict_credentials(id, name, a) {
                Ok(grant) => validate(&grant["credentials"], false),
                Err(e) if session_failure(e.code) => Err(Error("STATUS_FAILED", e.detail)),
                Err(e) => Ok(failure_detail(e.code, &e.detail)),
            };
        }
        Source::Local(snapshot) => snapshot,
    };
    let definition = &snapshot.data["config"]["mcp"][id];
    if !crate::lifecycle::supported(id, &snapshot.data, cat) {
        return validate(credentials, true);
    }
    let refresh = |policy, credentials: &mut Value| -> Result<bool> {
        let mut current = snapshot.reopen()?;
        ensure_selected(&current.data, id, name, selected, credentials, definition)?;
        if !update_selected(&mut current, id, name, selected, cat, policy)? {
            return Ok(false);
        }
        *credentials = current.data["credentials"][id][name].clone();
        Ok(true)
    };
    refresh(Refresh::Local, credentials)?;
    let result = validate(credentials, true)?;
    if retry(&result) && refresh(Refresh::Forced, credentials)? {
        return validate(credentials, false);
    }
    Ok(result)
}

fn collect(
    mut report: Value,
    home: &Path,
    a: &Args,
    cat: &Value,
    source: Source<'_>,
    mut pending: Option<&mut Vec<PendingRenewal>>,
) -> Result<Value> {
    let data = match source {
        Source::Local(st) => &st.data,
        Source::Remote(_, data) => data,
    };
    vault::check_profile_refs(data)?;
    let profiles = data["config"]["profiles"]
        .as_object()
        .ok_or_else(|| config("Malformed profiles"))?;
    let ids = vault::service_order(profiles, &cat["services"]);
    let output = (a.path == ["status"] && !a.has("json"))
        .then(|| TextOutput::new(profiles, !a.has("no-test")))
        .transpose()?;
    let mut index = 0;
    let mut latest = None;
    for id in ids {
        // The hub advertises stored credentials by service/name. Imported
        // duplicate entries share the grant but retain their own labels.
        let entries = profiles[id].as_array().into_iter().flatten().enumerate();
        let stored = matches!(source, Source::Remote(..)).then(|| {
            entries
                .clone()
                .filter(|(_, entry)| js_truthy(&entry["hasCredentials"]))
                .map(vault::profile_identity)
                .collect::<std::collections::HashSet<_>>()
        });
        for (position, entry) in entries {
            let mut row = row(entry);
            let name = js_field(&row, "profile");
            let name = name.as_str();
            index += 1;
            let progress = output.as_ref().and_then(|o| {
                o.spinner
                    .as_ref()
                    .map(|spinner| spinner.start(format!("{id} {name} ({index}/{})", o.total)))
            });
            // The profile list and its labels stay fixed for this report.
            // Even --no-test records credential presence for each row.
            // Keep reads current without locking the vault across calls.
            let source = match source {
                Source::Local(initial) if index > 1 => {
                    if let Some(updated) = latest.as_ref().unwrap_or(initial).updated()? {
                        latest = Some(updated);
                    }
                    Source::Local(latest.as_ref().unwrap_or(initial))
                }
                other => other,
            };
            let mut credentials = Value::Null;
            let missing = match source {
                Source::Remote(..) => !stored
                    .as_ref()
                    .unwrap()
                    .contains(&vault::profile_identity((position, entry))),
                Source::Local(st) => {
                    let stored = &st.data["credentials"][id][name];
                    crate::usage::local_read(&st.path, id, name, a, stored);
                    if !a.has("no-test") {
                        credentials = stored.clone();
                    }
                    !vault::has_stored(&st.data, id, name)
                }
            };
            if missing {
                row["status"] = "no-creds".into()
            } else if a.has("no-test") {
                row["status"] = "skipped".into()
            } else {
                let result = if let Some(session) = crate::plugins::session(id) {
                    let hub = match source {
                        Source::Remote(hub, _) => Some(hub),
                        Source::Local(_) => None,
                    };
                    session_validation((session.health)(home, name, hub))
                } else {
                    checked(check_profile(
                        id,
                        name,
                        row.get("profile"),
                        a,
                        cat,
                        source,
                        &mut credentials,
                    ))?
                };
                apply(&mut row, &result);
            }
            if let Some(queue) = pending.as_deref_mut()
                && let Source::Local(st) = source
                && matches!(row["status"].as_str(), Some("invalid" | "no-creds"))
            {
                // A refresh during validation can rotate the grant. Remember
                // the one actually checked, including an empty profile.
                queue.push(PendingRenewal {
                    service: id.to_owned(),
                    name: name.to_owned(),
                    selected: row.get("profile").cloned(),
                    reason: row["error"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .unwrap_or("no credentials")
                        .to_owned(),
                    credentials,
                    definition: st.data["config"]["mcp"][id].clone(),
                });
            }
            drop(progress);
            if let Some(output) = &output {
                output.print(id, &row)?;
                // A later check may fetch credentials or rotate a token.
                // Stop as soon as the reader stops accepting rows.
                streams::check_output()?;
            }
            report["services"]
                .as_object_mut()
                .unwrap()
                .entry(id)
                .or_insert(json!([]))
                .as_array_mut()
                .unwrap()
                .push(row);
        }
    }
    Ok(report)
}
// Reuse one timer for the entire terminal report. The initial frame is
// synchronous so it appears even when validation returns immediately.
struct Spinner(mpsc::SyncSender<Option<String>>);
impl Spinner {
    fn new() -> Self {
        let (sender, receiver) = mpsc::sync_channel::<Option<String>>(0);
        // If a timer thread is unavailable, the static progress line still works.
        let _ = thread::Builder::new()
            .name("status-progress".into())
            .spawn(move || {
                while let Ok(Some(label)) = receiver.recv() {
                    for frame in "⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏".chars().cycle().skip(1) {
                        match receiver.recv_timeout(Duration::from_millis(80)) {
                            Err(mpsc::RecvTimeoutError::Timeout) => {
                                eprint!("\r\x1b[K  {frame} checking {label}")
                            }
                            _ => break,
                        }
                    }
                }
            });
        Self(sender)
    }
    fn start(&self, label: String) -> Progress<'_> {
        eprint!("\r\x1b[K  ⠋ checking {label}");
        let _ = self.0.send(Some(label));
        Progress(&self.0)
    }
}

struct Progress<'a>(&'a mpsc::SyncSender<Option<String>>);
impl Drop for Progress<'_> {
    fn drop(&mut self) {
        // A zero-capacity channel waits for the timer to finish writing
        // before clearing the line, including on early validation errors.
        let _ = self.0.send(None);
        eprint!("\r\x1b[K");
    }
}

struct TextOutput {
    service_width: usize,
    profile_width: usize,
    total: usize,
    spinner: Option<Spinner>,
}
impl TextOutput {
    fn new(profiles: &serde_json::Map<String, Value>, test: bool) -> Result<Self> {
        let mut output = Self {
            service_width: 0,
            profile_width: 0,
            total: 0,
            spinner: None,
        };
        let mut unpadded = false;
        for (service, entries) in profiles {
            for entry in entries.as_array().into_iter().flatten() {
                let name = vault::name_value(entry);
                let width = match name {
                    Some(Value::String(s)) => s.encode_utf16().count(),
                    Some(Value::Array(items)) => items.len(),
                    None | Some(Value::Null) => {
                        return Err(js_missing_object(name, "r.profile.length"));
                    }
                    // Imported object names can have an explicit length.
                    // Bound synthetic padding independently of real names.
                    Some(Value::Object(obj)) if obj.contains_key("length") => {
                        match numeric_value(&obj["length"]) {
                            Some(n) if n.is_finite() => (n as usize).min(4096),
                            _ => {
                                unpadded = true;
                                0
                            }
                        }
                    }
                    // Math.max with an undefined length produces NaN.
                    // String.padEnd treats that as zero for the whole table.
                    _ => {
                        unpadded = true;
                        0
                    }
                };
                output.total += 1;
                output.service_width = output.service_width.max(service.encode_utf16().count());
                output.profile_width = output.profile_width.max(width + 5);
            }
        }
        if unpadded {
            output.profile_width = 0;
        }
        if output.total > 0 && test && std::io::stderr().is_terminal() {
            output.spinner = Some(Spinner::new());
        }
        if output.total == 0 {
            println!("No profiles configured.\nRun: agentio <service> profile add");
        }
        Ok(output)
    }
    fn print(&self, id: &str, row: &Value) -> Result<()> {
        let label = format!(
            "{}{}",
            js_field(row, "profile"),
            if js_truthy(&row["readOnly"]) {
                " [RO]"
            } else {
                ""
            }
        );
        let detail = |key: &str| -> Result<String> {
            if js_truthy(&row[key]) {
                check_interpolation(&row[key])?;
                Ok(js_label(&row[key]))
            } else {
                Ok(String::new())
            }
        };
        let (mark, info) = match row["status"].as_str() {
            Some("ok") => ("ok", detail("info")?),
            Some("invalid") => ("ERR", detail("error")?),
            Some("no-creds") => ("ERR", "no credentials".to_owned()),
            _ => ("-", String::new()),
        };
        let desc = crate::profiles::description_suffix(row)?;
        let sw = self.service_width.saturating_sub(id.encode_utf16().count()) + 2;
        let pw = self
            .profile_width
            .saturating_sub(label.encode_utf16().count())
            + 2;
        println!(
            "{}",
            format!("{id}{:sw$}{label}{:pw$}{mark:3}  {info}{desc}", "", "")
                .trim_end_matches(js_space)
        );
        Ok(())
    }
}

pub fn reauth(home: std::path::PathBuf, command: &Args, cat: &Value) -> Result<()> {
    // Keep the checked vault identity across the selection prompt and every hook.
    let snapshot = Store::open(home.clone(), command)?.detach();
    let mut invalid = Vec::new();
    local(&home, &snapshot, command, cat, Some(&mut invalid))?;
    if invalid.is_empty() {
        println!("All profiles are valid.");
        return Ok(());
    }
    let selected = if command.has("all") || !std::io::stdin().is_terminal() {
        (0..invalid.len()).collect()
    } else {
        let options = invalid
            .iter()
            .map(|p| format!("{} / {} ({})", p.service, p.name, p.reason))
            .collect::<Vec<_>>();
        checkbox("Select profiles to re-authenticate:", &options, true)?
    };
    for index in selected {
        let pending = &invalid[index];
        let svc = &pending.service;
        let name = &pending.name;
        let args = Args {
            path: command.path.clone(),
            reads: command.reads.clone(),
            pos: vec![svc.to_owned(), name.to_owned()],
            ..Args::default()
        };
        let result = snapshot.reopen().and_then(|store| {
            crate::profiles::renew_selected(
                store,
                &args,
                cat,
                pending.selected.as_ref(),
                Some((&pending.credentials, &pending.definition)),
            )
        });
        if let Err(e) = result {
            if e.0 == "PROMPT_CLOSED" {
                return Err(e);
            }
            eprintln!("\n  Failed to reauth {svc} / {name}: {}", e.message())
        }
    }
    println!("\nDone.");
    Ok(())
}

pub(crate) fn validate_profile(
    id: &str,
    name: &str,
    cat: &Value,
    mcp: &Value,
    c: &Value,
    initial_local: bool,
) -> Result<Value> {
    if cat["external"][id]["spec"]["profile"].is_object() {
        return crate::external::check(cat, id, name, &c.to_string(), initial_local);
    }
    if let Some(plugin) = crate::plugins::lookup(id) {
        return Ok(validation_info(plugin.validate.check(id, c)));
    }
    if crate::mcp::registered(id, mcp, cat) {
        return Ok(validation(crate::mcp::validate(mcp, c)));
    }
    Ok(json!({"valid":false,"error":"plugin is not installed in this agentio build"}))
}
pub(crate) fn retry(result: &Value) -> bool {
    result["retry"].as_bool().unwrap_or_else(|| {
        result["valid"] != true && !crate::google::text(result, "error").contains("re-authenticate")
    })
}
fn session_failure(code: &str) -> bool {
    matches!(
        code,
        "AUTH_FAILED"
            | "NETWORK_ERROR"
            | "CONFIG_ERROR"
            | "RATE_LIMITED"
            | "VAULT_LOCKED"
            | "VAULT_NOT_CONFIGURED"
            | "VAULT_CORRUPT"
    )
}
pub(crate) fn checked(result: Result<Value>) -> Result<Value> {
    match result {
        Err(err) if err.0 != "STATUS_FAILED" && !session_failure(err.0) => Ok(failure(err)),
        other => other,
    }
}
pub(crate) fn row(entry: &Value) -> Value {
    let mut row = json!({});
    if let Some(name) = vault::name_value(entry) {
        row["profile"] = name.clone();
    }
    for k in ["readOnly", "description"] {
        if let Some(v) = entry.get(k) {
            row[k] = v.clone();
        }
    }

    row
}
pub(crate) fn apply(row: &mut Value, result: &Value) {
    row["status"] = if result["valid"] == true {
        "ok"
    } else {
        "invalid"
    }
    .into();
    for field in ["info", "error"] {
        if let Some(value) = result.get(field) {
            row[field] = value.clone()
        }
    }
}

#[cfg(test)]
mod comparison;

#[cfg(test)]
pub(crate) fn fixture(path: &str) -> Option<String> {
    let port = std::env::var("STATUS_PORT").ok()?.parse::<u16>().unwrap();
    Some(format!("http://127.0.0.1:{port}{path}"))
}
