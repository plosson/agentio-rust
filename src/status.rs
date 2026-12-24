use crate::{cli::*, store::Store, vault};
use serde_json::{Value, json};
use std::path::Path;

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
    render(&report, a)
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
    render(&report, a)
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
    for id in ids {
        for entry in profiles[id].as_array().into_iter().flatten() {
            let name = vault::name(entry).ok_or_else(|| config("Malformed profile"))?;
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
                let check = (|| -> Result<String> {
                    if id == "whatsapp" {
                        if let Some(check) = session.as_mut() {
                            return check(name);
                        }
                        return crate::whatsapp::health(home, name);
                    }
                    let plugin = crate::plugins::lookup(id);
                    let c = if let Some(hub) = hub {
                        hub.credentials(id, name, a)?["credentials"].clone()
                    } else {
                        let st = store.as_deref_mut().unwrap();
                        if cat["external"][id].is_object()
                            && let Some(fresh) = crate::external::refresh(
                                cat,
                                id,
                                &st.data["credentials"][id][name],
                                300000,
                            )?
                        {
                            st.data["credentials"][id][name] = fresh;
                            st.save()?;
                        }
                        let mut lifecycle = plugin.and_then(|p| p.refresh);
                        if plugin.is_none() && st.data["config"]["mcp"][id].is_object() {
                            lifecycle = Some(crate::mcp::refresh)
                        }
                        if let Some(refresh) = lifecycle
                            && let Some(updated) =
                                refresh(&st.data["credentials"][id][name], 300_000)?
                        {
                            st.data["credentials"][id][name] = updated;
                            st.save()?;
                        }
                        st.data["credentials"][id][name].clone()
                    };
                    if id == "secrets" {
                        let n = c["values"]
                            .as_object()
                            .map_or(0, |m| m.values().filter(|v| v.is_string()).count());
                        return Ok(format!("{n} secret{}", if n == 1 { "" } else { "s" }));
                    }
                    if cat["external"].get(id).is_some() {
                        return crate::external::check(cat, id, name, &c);
                    }
                    if plugin.is_none() && crate::mcp::command_name(id) {
                        let def = if let Some(hub) = hub {
                            hub.request("GET",&format!("/v1/services/{id}"),Value::Null)?["definition"].clone()
                        } else {
                            store.as_ref().unwrap().data["config"]["mcp"][id].clone()
                        };
                        if def.is_object() {
                            return crate::mcp::validate(id, name, &def, &c);
                        }
                    }
                    let plugin = plugin
                        .ok_or_else(|| config("plugin is not installed in this agentio build"))?;
                    (plugin.validate)(id, &c)
                })();
                match check {
                    Ok(info) => {
                        row["status"] = "ok".into();
                        if !info.is_empty() {
                            row["info"] = info.into()
                        }
                    }
                    Err(e) => {
                        row["status"] = "invalid".into();
                        row["error"] = e.1.into()
                    }
                }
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
fn render(report: &Value, a: &Args) -> Result<()> {
    let services = report["services"].as_object().unwrap();
    let sw = services
        .keys()
        .map(|s| s.chars().count())
        .max()
        .unwrap_or(0);
    let pw = services
        .values()
        .filter_map(Value::as_array)
        .flatten()
        .filter_map(|v| v["profile"].as_str())
        .map(|s| s.chars().count())
        .max()
        .unwrap_or(0);
    if a.has("json") {
        println!("{report:#}");
        return Ok(());
    }
    println!("agentio v{}", env!("CARGO_PKG_VERSION"));
    if let Some(url) = report["hub"].as_str() {
        println!("Hub: {url}\n")
    } else {
        println!("Config: {}\n", crate::google::text(report, "configDir"))
    }
    if sw == 0 {
        println!("No profiles configured.\nRun: agentio <service> profile add");
    }
    let pw = pw + 5;
    for (id, rows) in report["services"].as_object().unwrap() {
        for row in rows.as_array().unwrap() {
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
            println!(
                "{}",
                format!("{id:sw$}  {label:pw$}  {mark:3}  {info}{desc}").trim_end()
            );
        }
    }
    Ok(())
}

pub fn reauth(home: std::path::PathBuf, all: bool, cat: &Value) -> Result<()> {
    eprintln!("Checking profile credentials...\n");
    let a = Args::default();
    let report = local(&mut Store::open(home.clone(), &a)?, &a, cat)?;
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
            if let Err(e) =
                crate::profiles::renew_local(Store::open(home.clone(), &args)?, &args, cat)
            {
                eprintln!("  Failed to reauth {svc} / {name}: {}", e.1)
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
        &crate::catalog::load(),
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
