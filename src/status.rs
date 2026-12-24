use crate::{cli::*, store::Store, vault};
use serde_json::{Value, json};
use std::{io::IsTerminal, path::Path, sync::mpsc, thread, time::Duration};

pub fn doctor(home: &Path, path: Option<&str>) -> Result<()> {
    let path = path.filter(|p| Path::new(p).is_file());
    if let Some(p) = path {
        println!("✓ Vault              — at {p}");
    } else {
        println!("✗ Vault              — not configured\n    fix: agentio vault init");
    }
    crate::daemon::run(
        home,
        path,
        &Args {
            path: vec!["daemon".into(), "status".into()],
            ..Args::default()
        },
        &Value::Null,
    )?;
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

pub fn run(store: &mut Store, a: &Args, cat: &Value) -> Result<()> {
    let report = local(store, a, cat)?;
    if a.has("json") {
        println!("{report:#}");
    }
    Ok(())
}
fn local(store: &mut Store, a: &Args, cat: &Value) -> Result<Value> {
    let home = store.home.clone();
    let data = store.data["config"]["profiles"].clone();
    let report = json!({"version":env!("CARGO_PKG_VERSION"),"configDir":home,"services":{}});
    collect(report, &data, &home, a, cat, Some(store), None, None)
}
pub fn remote(
    hub: &crate::remote::Hub,
    home: &Path,
    data: &Value,
    manage: bool,
    a: &Args,
    cat: &Value,
) -> Result<()> {
    let report = remote_report(hub, home, data, manage, a, cat)?;
    if a.has("json") {
        println!("{report:#}");
    }
    Ok(())
}
pub fn remote_report(
    hub: &crate::remote::Hub,
    home: &Path,
    data: &Value,
    manage: bool,
    a: &Args,
    cat: &Value,
) -> Result<Value> {
    let report = json!({"version":env!("CARGO_PKG_VERSION"),"hub":hub.url,"canManageProfiles":manage,"services":{}});
    let report = collect(
        report,
        &data["config"]["profiles"],
        home,
        a,
        cat,
        None,
        Some(hub),
        None,
    )?;
    Ok(report)
}
fn failure(err: Error) -> Value {
    let message = if err.0 == "TOKEN_EXPIRED" {
        "refresh token rejected, re-authenticate"
    } else {
        err.1.split("\nSuggestion: ").next().unwrap_or_default()
    };
    json!({"valid":false,"error":message})
}
fn validation(result: Result<String>) -> Value {
    match result {
        Ok(info) if info.is_empty() => json!({"valid":true}),
        Ok(info) => json!({"valid":true,"info":info}),
        Err(err) => failure(err),
    }
}
fn check_profile(
    id: &str,
    name: &str,
    a: &Args,
    cat: &Value,
    store: Option<&mut Store>,
    hub: Option<&crate::remote::Hub>,
) -> Result<Value> {
    use crate::lifecycle::{Refresh, update};
    let plugin = crate::plugins::lookup(id);
    let external = cat["external"][id]["spec"]["profile"].is_object();
    let mcp = if id != "secrets" && plugin.is_none() && !external && crate::mcp::command_name(id) {
        if let Some(hub) = hub {
            match hub.request("GET", &format!("/v1/services/{id}"), Value::Null) {
                Ok(response) => response["definition"].clone(),
                Err(Error("NOT_FOUND", _)) => Value::Null,
                Err(e) => return Err(e),
            }
        } else {
            store.as_ref().unwrap().data["config"]["mcp"][id].clone()
        }
    } else {
        Value::Null
    };
    if id != "secrets" && !mcp.is_object() && !external && plugin.is_none() {
        return Ok(json!({"valid":false,"error":"plugin is not installed in this agentio build"}));
    }
    let validate = |c: &Value| -> Result<Value> {
        if external {
            return crate::external::check(cat, id, name, c);
        }
        let result = if id == "secrets" {
            let n = c["values"]
                .as_object()
                .map_or(0, |m| m.values().filter(|v| v.is_string()).count());
            Ok(format!("{n} secret{}", if n == 1 { "" } else { "s" }))
        } else if mcp.is_object() {
            crate::mcp::validate(id, name, &mcp, c)
        } else {
            (plugin.unwrap().validate)(id, c)
        };
        Ok(validation(result))
    };
    if let Some(hub) = hub {
        return validate(&hub.credentials(id, name, a)?["credentials"]);
    }
    let st = store.unwrap();
    update(st, id, name, cat, Refresh::Local)?;
    let result = validate(&st.data["credentials"][id][name])?;
    // Only retry a failed validation, never a failed exchange. A server may
    // reject a token early, or explicitly require a new interactive sign-in.
    if result["valid"] != true
        && !crate::google::text(&result, "error").contains("re-authenticate")
        && update(st, id, name, cat, Refresh::Forced)?
    {
        return validate(&st.data["credentials"][id][name]);
    }
    Ok(result)
}

fn collect(
    mut report: Value,
    data: &Value,
    home: &Path,
    a: &Args,
    cat: &Value,
    mut store: Option<&mut Store>,
    hub: Option<&crate::remote::Hub>,
    mut session: Option<&mut dyn FnMut(&str) -> Result<String>>,
) -> Result<Value> {
    let profiles = data
        .as_object()
        .ok_or_else(|| config("Malformed profiles"))?;
    let order = cat["services"].as_array().unwrap();
    let mut ids = profiles.keys().collect::<Vec<_>>();
    ids.sort_by_key(|s| {
        (
            order.iter().position(|v| v == *s).unwrap_or(usize::MAX),
            s.as_str(),
        )
    });
    let output = (a.path == ["status"] && !a.has("json"))
        .then(|| TextOutput::new(&report, profiles, !a.has("no-test")));
    let mut index = 0;
    for id in ids {
        for entry in profiles[id].as_array().into_iter().flatten() {
            let name = vault::name(entry).ok_or_else(|| config("Malformed profile"))?;
            index += 1;
            let progress = output
                .as_ref()
                .filter(|o| o.progress)
                .map(|o| Spinner::start(format!("{id} {name} ({index}/{})", o.total)));
            let mut row = json!({"profile":name});
            for k in ["readOnly", "description"] {
                if let Some(v) = entry.get(k) {
                    row[k] = v.clone();
                }
            }
            let missing = store.as_ref().map_or_else(
                || entry["hasCredentials"] == false,
                |st| st.data["credentials"][id][name].is_null(),
            );
            if missing {
                row["status"] = "no-creds".into()
            } else if a.has("no-test") {
                row["status"] = "skipped".into()
            } else {
                let result = if id == "whatsapp" {
                    validation(if let Some(check) = session.as_mut() {
                        check(name)
                    } else {
                        crate::whatsapp::health(home, name)
                    })
                } else {
                    match check_profile(id, name, a, cat, store.as_deref_mut(), hub) {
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
                    }
                };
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
    fn new(report: &Value, profiles: &serde_json::Map<String, Value>, test: bool) -> Self {
        println!("agentio v{}", env!("CARGO_PKG_VERSION"));
        if let Some(url) = report["hub"].as_str() {
            println!("Hub: {url}\n")
        } else {
            println!("Config: {}\n", crate::google::text(report, "configDir"))
        }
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
    let report = local(&mut Store::open(home.clone(), &a)?, &a, cat)?;
    renew_invalid(&report, all, |args| {
        crate::profiles::renew_local(Store::open(home.clone(), args)?, args, cat)
    })
}
pub fn renew_invalid(
    report: &Value,
    all: bool,
    mut renew: impl FnMut(&Args) -> Result<()>,
) -> Result<()> {
    let mut found = false;
    for (svc, rows) in report["services"].as_object().unwrap() {
        for row in rows
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| matches!(r["status"].as_str(), Some("invalid" | "no-creds")))
        {
            found = true;
            let name = crate::google::text(row, "profile");
            if !all
                && std::io::IsTerminal::is_terminal(&std::io::stdin())
                && matches!(
                    prompt(&format!("Re-authenticate {svc} / {name}? [Y/n]"), false)?
                        .to_lowercase()
                        .as_str(),
                    "n" | "no"
                )
            {
                continue;
            }
            let args = Args {
                path: vec!["profile".into(), "reauth".into()],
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
    }
    println!(
        "{}",
        if found {
            "\nDone."
        } else {
            "All profiles are valid."
        }
    );
    Ok(())
}

pub fn dashboard(
    cat: &Value,
    store: &mut Store,
    test: bool,
    only: Option<(&str, &str)>,
    session: &mut dyn FnMut(&str) -> Result<String>,
) -> Result<Value> {
    let mut a = Args::default();
    if !test {
        a.flags.insert("no-test".into(), vec![]);
    }
    let home = store.home.clone();
    let data = if let Some((id, name)) = only {
        let p = crate::google::items(&store.data["config"]["profiles"], id)
            .iter()
            .find(|p| vault::name(p) == Some(name))
            .ok_or_else(|| Error("NOT_FOUND", "No such profile".into()))?;
        json!({(id):[p]})
    } else {
        store.data["config"]["profiles"].clone()
    };
    let report = collect(
        json!({"version":env!("CARGO_PKG_VERSION"),"services":{}}),
        &data,
        &home,
        &a,
        cat,
        Some(store),
        None,
        Some(session),
    )?;
    Ok(if let Some((id, _)) = only {
        report["services"][id][0].clone()
    } else {
        report
    })
}
