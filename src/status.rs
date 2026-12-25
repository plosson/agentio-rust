use crate::{
    cli::*,
    store::{Snapshot, Store},
    vault,
};
use serde_json::{Value, json};
use std::{io::IsTerminal, path::Path, sync::mpsc, thread, time::Duration};

pub fn doctor(home: &Path, path: Option<&str>) -> Result<()> {
    let path = path.filter(|p| Path::new(p).is_file());
    if let Some(p) = path {
        println!("✓ Vault              — at {p}");
    } else {
        println!("✗ Vault              — not configured\n    fix: agentio vault init");
    }
    crate::daemon::client::status(home, false);
    let Some(data) = path.and_then(|p| vault::read(home, p)) else {
        println!("✗ Profiles           — cannot read config");
        std::process::exit(1);
    };
    let n: usize = data["config"]["profiles"]
        .as_object()
        .unwrap()
        .values()
        .filter_map(Value::as_array)
        .map(Vec::len)
        .sum();
    if n == 0 {
        println!(
            "! Profiles           — no services configured\n    fix: agentio <service> profile add (e.g. gmail, slack, jira)"
        );
    } else {
        println!("✓ Profiles           — {n} configured");
    }
    let profiles = &data["config"]["profiles"];
    let mut errors = false;
    let refs = crate::google::items(profiles, "spotify");
    if !refs.is_empty() {
        let mut details = vec![];
        let now = chrono::Utc::now();
        for entry in refs {
            let Some(name) = vault::name(entry) else {
                continue;
            };
            let Ok(end) = crate::spotify::expiry(&data["credentials"]["spotify"][name]) else {
                details.push(format!("{name}: missing authorizedAt"));
                continue;
            };
            let remaining = end - now;
            if remaining <= chrono::Duration::days(14) {
                let status = if remaining <= chrono::Duration::zero() {
                    errors = true;
                    "expired"
                } else {
                    "expires"
                };
                details.push(format!(
                    "{name}: {status} {}",
                    end.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
                ));
            }
        }
        if details.is_empty() {
            println!(
                "✓ Spotify auth       — {} profile(s), sign-in fresh",
                refs.len()
            );
        } else {
            let (symbol, state) = if errors {
                ("✗", "expired")
            } else {
                ("!", "expiring soon")
            };
            println!("{symbol} Spotify auth       — sign-in {state}");
            for detail in details {
                println!("    {detail}")
            }
            println!("    fix: agentio profile reauth spotify");
        }
    }
    cli_checks(profiles);
    if errors {
        std::process::exit(1)
    }
    Ok(())
}

pub fn cli_checks(profiles: &Value) {
    for (service, command, install) in [
        (
            "claude",
            "claude",
            "curl -fsSL https://claude.ai/install.sh | bash",
        ),
        ("chatgpt", "codex", "npm i -g @openai/codex"),
    ] {
        if crate::google::items(profiles, service).is_empty() {
            continue;
        }
        let title = format!("{command} CLI");
        let mut process = std::process::Command::new(command);
        process
            .arg("--version")
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        for key in ["AGENTIO_TOKEN", "AGENTIO_PASSPHRASE", "AGENTIO_VAULT_KEY"] {
            process.env_remove(key);
        }
        match process.output() {
            Ok(output) => {
                let text = String::from_utf8_lossy(&output.stdout);
                let version = text
                    .trim()
                    .lines()
                    .next()
                    .map(|s| format!(", {s}"))
                    .unwrap_or_default();
                println!("✓ {title:18} — found{version}")
            }
            Err(_) => println!("! {title:18} — not installed\n    fix: {install}"),
        }
    }
}

pub fn run(home: std::path::PathBuf, a: &Args, cat: &Value) -> Result<()> {
    // The status command streams its heading before opening the vault or
    // contacting the hub. Its action catches failures even in JSON mode.
    let human = !a.has("json");
    if human {
        println!("agentio v{}", env!("CARGO_PKG_VERSION"));
    }
    let run = || -> Result<()> {
        if let Some(hub) = crate::remote::Hub::from_home(&home)? {
            if human {
                println!("Hub: {}\n", hub.url);
            }
            return hub.run(&home, cat, a);
        }
        if human {
            println!("Config: {}\n", home.display());
        }
        let report = local(Store::open(home, a)?, a, cat)?;
        if !human {
            println!("{report:#}");
        }
        Ok(())
    };
    run().map_err(|e| {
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

fn local(store: Store, a: &Args, cat: &Value) -> Result<Value> {
    let home = store.home.clone();
    let snapshot = store.detach();
    let report = json!({"version":env!("CARGO_PKG_VERSION"),"configDir":home,"services":{}});
    collect(report, &home, a, cat, Source::Local(&snapshot))
}
pub fn remote(
    hub: &crate::remote::Hub,
    home: &Path,
    data: &Value,
    manage: Option<bool>,
    a: &Args,
    cat: &Value,
) -> Result<()> {
    let mut report = json!({"version":env!("CARGO_PKG_VERSION"),"hub":hub.url});
    if let Some(flag) = manage {
        report["canManageProfiles"] = flag.into();
    }
    report["services"] = json!({});
    let report = collect(report, home, a, cat, Source::Remote(hub, data))?;
    if a.has("json") {
        println!("{report:#}");
    }
    Ok(())
}
fn failure(err: Error) -> Value {
    let message = if err.0 == "TOKEN_EXPIRED" {
        "refresh token rejected, re-authenticate"
    } else {
        err.1.split("\nSuggestion: ").next().unwrap_or_default()
    };
    json!({"valid":false,"error":message})
}
pub(crate) fn validation(result: Result<String>) -> Value {
    match result {
        Ok(info) if info.is_empty() => json!({"valid":true}),
        Ok(info) => json!({"valid":true,"info":info}),
        Err(err) => failure(err),
    }
}
fn check_profile(id: &str, name: &str, a: &Args, cat: &Value, source: Source<'_>) -> Result<Value> {
    use crate::lifecycle::{Refresh, ensure_current, exchange};
    let plugin = crate::plugins::lookup(id);
    let external = cat["external"][id]["spec"]["profile"].is_object();
    let mcp = if plugin.is_none()
        && !external
        && crate::mcp::command_name(id)
        && std::env::var("AGENTIO_SAFE_MODE").as_deref() != Ok("1")
        && cat["help"].get(id).is_none()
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
    let validate = |c: &Value| validate_profile(id, name, cat, mcp, c);
    let snapshot = match source {
        Source::Remote(hub, _) => {
            return validate(&hub.strict_credentials(id, name, a)?["credentials"]);
        }
        Source::Local(snapshot) => snapshot,
    };
    let mut credentials = snapshot.data["credentials"][id][name].clone();
    let definition = &snapshot.data["config"]["mcp"][id];
    if !crate::lifecycle::supported(id, &snapshot.data, cat) {
        return validate(&credentials);
    }
    let refresh = |policy, credentials: &mut Value| -> Result<bool> {
        if policy == Refresh::Forced {
            // A long validation must not trigger a retry with a credential
            // that has since been replaced or removed.
            ensure_current(&snapshot.reopen()?.data, id, name, credentials, definition)?;
        }
        let Some(next) = exchange(id, name, credentials, mcp.is_object(), cat, policy)? else {
            return Ok(false);
        };
        let mut current = snapshot.reopen()?;
        ensure_current(&current.data, id, name, credentials, definition)?;
        current.data["credentials"][id][name] = next.clone();
        current.save()?;
        *credentials = next;
        Ok(true)
    };
    refresh(Refresh::Local, &mut credentials)?;
    let result = validate(&credentials)?;
    if retry(&result) && refresh(Refresh::Forced, &mut credentials)? {
        return validate(&credentials);
    }
    Ok(result)
}

fn collect(
    mut report: Value,
    home: &Path,
    a: &Args,
    cat: &Value,
    source: Source<'_>,
) -> Result<Value> {
    let data = match source {
        Source::Local(st) => &st.data,
        Source::Remote(_, data) => data,
    };
    let profiles = data["config"]["profiles"]
        .as_object()
        .ok_or_else(|| config("Malformed profiles"))?;
    let ids = vault::service_order(profiles, &cat["services"]);
    let output = (a.path == ["status"] && !a.has("json"))
        .then(|| TextOutput::new(profiles, !a.has("no-test")));
    let mut index = 0;
    for id in ids {
        for entry in profiles[id].as_array().into_iter().flatten() {
            let name = vault::name(entry).ok_or_else(|| config("Malformed profile"))?;
            index += 1;
            let progress = output
                .as_ref()
                .filter(|o| o.progress)
                .map(|o| Spinner::start(format!("{id} {name} ({index}/{})", o.total)));
            let mut row = row(entry, name);
            if matches!(source, Source::Remote(..)) {
                let fields = row.as_object_mut().unwrap();
                fields.retain(|k, v| match k.as_str() {
                    "readOnly" => v == true,
                    "description" => v.as_str().is_some_and(|s| !s.is_empty()),
                    _ => true,
                });
            }
            let missing = match source {
                Source::Remote(..) => entry["hasCredentials"] != true,
                Source::Local(st) => st.data["credentials"][id][name].is_null(),
            };
            if missing {
                row["status"] = "no-creds".into()
            } else if a.has("no-test") {
                row["status"] = "skipped".into()
            } else {
                let result = if id == "whatsapp" {
                    validation(crate::whatsapp::health(home, name))
                } else {
                    checked(check_profile(id, name, a, cat, source))?
                };
                apply(&mut row, &result);
            }
            drop(progress);
            if let Some(output) = &output {
                output.print(id, &row);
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
// Dropping the guard also clears the progress line on early validation errors.
struct Spinner(mpsc::Sender<()>, Option<thread::JoinHandle<()>>);
impl Spinner {
    fn start(label: String) -> Self {
        let (stop, receiver) = mpsc::channel();
        let worker = thread::spawn(move || {
            for frame in "⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏".chars().cycle() {
                eprint!("\r\x1b[K  {frame} checking {label}");
                if !matches!(
                    receiver.recv_timeout(Duration::from_millis(80)),
                    Err(mpsc::RecvTimeoutError::Timeout)
                ) {
                    break;
                }
            }
            eprint!("\r\x1b[K");
        });
        Self(stop, Some(worker))
    }
}
impl Drop for Spinner {
    fn drop(&mut self) {
        let _ = self.0.send(());
        if let Some(worker) = self.1.take() {
            let _ = worker.join();
        }
    }
}

struct TextOutput {
    service_width: usize,
    profile_width: usize,
    total: usize,
    progress: bool,
}
impl TextOutput {
    fn new(profiles: &serde_json::Map<String, Value>, test: bool) -> Self {
        let mut output = Self {
            service_width: 0,
            profile_width: 0,
            total: 0,
            progress: test && std::io::stderr().is_terminal(),
        };
        for (service, entries) in profiles {
            for name in entries
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(vault::name)
            {
                output.total += 1;
                output.service_width = output.service_width.max(service.encode_utf16().count());
                output.profile_width = output.profile_width.max(name.encode_utf16().count() + 5);
            }
        }
        if output.total == 0 {
            println!("No profiles configured.\nRun: agentio <service> profile add");
        }
        output
    }
    fn print(&self, id: &str, row: &Value) {
        let label = format!(
            "{}{}",
            row["profile"].as_str().unwrap(),
            if row["readOnly"] == true { " [RO]" } else { "" }
        );
        let (mark, info) = match row["status"].as_str() {
            Some("ok") => ("ok", row["info"].as_str().unwrap_or("")),
            Some("invalid") => ("ERR", row["error"].as_str().unwrap_or("")),
            Some("no-creds") => ("ERR", "no credentials"),
            _ => ("-", ""),
        };
        let desc = row["description"]
            .as_str()
            .map(|d| format!(" — {d}"))
            .unwrap_or_default();
        let sw = self.service_width.saturating_sub(id.encode_utf16().count()) + 2;
        let pw = self
            .profile_width
            .saturating_sub(label.encode_utf16().count())
            + 2;
        println!(
            "{}",
            format!("{id}{:sw$}{label}{:pw$}{mark:3}  {info}{desc}", "", "").trim_end()
        );
    }
}

pub fn reauth(home: std::path::PathBuf, all: bool, cat: &Value) -> Result<()> {
    let a = Args::default();
    let report = local(Store::open(home.clone(), &a)?, &a, cat)?;
    renew_invalid(&report, all, |args| {
        crate::profiles::renew_local(Store::open(home.clone(), args)?, args, cat)
    })
}
fn renew_invalid(
    report: &Value,
    all: bool,
    mut renew: impl FnMut(&Args) -> Result<()>,
) -> Result<()> {
    let mut invalid = Vec::new();
    for (svc, rows) in report["services"].as_object().unwrap() {
        for row in rows.as_array().unwrap() {
            if matches!(row["status"].as_str(), Some("invalid" | "no-creds")) {
                let reason = row["error"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("no credentials");
                invalid.push((svc, crate::google::text(row, "profile"), reason));
            }
        }
    }
    if invalid.is_empty() {
        println!("All profiles are valid.");
        return Ok(());
    }
    let selected = if all || !std::io::stdin().is_terminal() {
        (0..invalid.len()).collect()
    } else {
        let options = invalid
            .iter()
            .map(|(svc, name, reason)| format!("{svc} / {name} ({reason})"))
            .collect::<Vec<_>>();
        checkbox("Select profiles to re-authenticate:", &options, true)?
    };
    for index in selected {
        let (svc, name, _) = invalid[index];
        let args = Args {
            path: vec!["reauth".into()],
            pos: vec![svc.to_owned(), name.to_owned()],
            ..Args::default()
        };
        if let Err(e) = renew(&args) {
            eprintln!(
                "\n  Failed to reauth {svc} / {name}: {}",
                e.1.split("\nSuggestion: ").next().unwrap_or_default()
            )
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
) -> Result<Value> {
    if cat["external"][id]["spec"]["profile"].is_object() {
        return crate::external::check(cat, id, name, c);
    }
    if let Some(plugin) = crate::plugins::lookup(id) {
        return Ok(validation((plugin.validate)(id, c)));
    }
    if mcp.is_object() && crate::mcp::command_name(id) {
        return Ok(validation(crate::mcp::validate(id, name, mcp, c)));
    }
    Ok(json!({"valid":false,"error":"plugin is not installed in this agentio build"}))
}
pub(crate) fn retry(result: &Value) -> bool {
    result["valid"] != true && !crate::google::text(result, "error").contains("re-authenticate")
}
pub(crate) fn checked(result: Result<Value>) -> Result<Value> {
    Ok(match result {
        Ok(result) => result,
        Err(err)
            if matches!(
                err.0,
                "AUTH_FAILED"
                    | "NETWORK_ERROR"
                    | "CONFIG_ERROR"
                    | "RATE_LIMITED"
                    | "VAULT_LOCKED"
                    | "VAULT_NOT_CONFIGURED"
                    | "VAULT_CORRUPT"
            ) =>
        {
            return Err(err);
        }
        Err(err) => failure(err),
    })
}
pub(crate) fn row(entry: &Value, name: &str) -> Value {
    let mut row = json!({"profile":name});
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
