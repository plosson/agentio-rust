//! Collect diagnostics before printing so failures never leave a partial report.
use super::*;
use crate::{ask::external::Tool, spotify::SignIn};

pub fn doctor(home: &Path, path: Option<&str>, a: &Args) -> Result<()> {
    let path = path.filter(|p| Path::new(p).exists());
    let data = path
        .filter(|p| Path::new(p).is_file())
        .and_then(|p| vault::read(home, p));
    let profiles = data
        .as_ref()
        .filter(|d| vault::check_profile_refs(d).is_ok())
        .map(|d| &d["config"]["profiles"])
        .unwrap_or(&Value::Null);
    let (daemon, tools, spotify) = thread::scope(|scope| {
        let daemon = scope.spawn(|| crate::daemon::client::diagnostic(home));
        let tools = scope.spawn(|| tools(profiles));
        let spotify = spotify_check(
            path.map(Path::new),
            a,
            profiles,
            data.as_ref()
                .map(|d| &d["credentials"]["spotify"])
                .unwrap_or(&Value::Null),
        );
        (daemon.join().unwrap(), tools.join().unwrap(), spotify)
    });
    let (failed, lines) = spotify?;
    if let Some(p) = path {
        println!("✓ Vault              — at {p}");
    } else {
        println!("✗ Vault              — not configured\n    fix: agentio vault init");
    }
    println!("{daemon}");
    let Some(data) = data.as_ref() else {
        println!("✗ Profiles           — cannot read config");
        std::process::exit(1);
    };
    let n = vault::profile_count(data);
    if matches!(n, vault::ProfileCount::Number(0.)) {
        println!(
            "! Profiles           — no services configured\n    fix: agentio <service> profile add (e.g. gmail, slack, jira)"
        );
    } else {
        println!("✓ Profiles           — {n} configured");
    }
    for line in lines.into_iter().chain(tools) {
        println!("{line}");
    }
    if failed {
        std::process::exit(1)
    }
    Ok(())
}

fn spotify_check(
    path: Option<&Path>,
    a: &Args,
    profiles: &Value,
    credentials: &Value,
) -> Result<(bool, Vec<String>)> {
    let refs = crate::google::items(profiles, "spotify");
    if refs.is_empty() {
        return Ok((false, vec![]));
    }
    let mut details = vec![];
    let mut failed = false;
    let now = chrono::Utc::now();
    for entry in refs {
        let name = js_field(&row(entry), "profile");
        let name = name.as_str();
        let c = &credentials[name];
        if let Some(path) = path {
            crate::usage::local_read(path, "spotify", name, a, c);
        }
        if !js_truthy(&c["authorizedAt"]) {
            details.push(format!("    {name}: missing authorizedAt"));
            // Bun resets the summary to a warning here even if an earlier
            // profile expired. Keep every individual finding in the report.
            failed = false;
            continue;
        }
        let end = crate::spotify::expiry(c)?;
        let status = match SignIn::at(end, now) {
            SignIn::Fresh => continue,
            SignIn::Warning => "expires",
            SignIn::Expired => {
                failed = true;
                "expired"
            }
        };
        details.push(format!(
            "    {name}: {status} {}",
            end.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
        ));
    }
    if details.is_empty() {
        return Ok((
            false,
            vec![format!(
                "✓ Spotify auth       — {} profile(s), sign-in fresh",
                refs.len()
            )],
        ));
    }
    let (symbol, state) = if failed {
        ("✗", "expired")
    } else {
        ("!", "expiring soon")
    };
    details.insert(0, format!("{symbol} Spotify auth       — sign-in {state}"));
    details.push("    fix: agentio profile reauth spotify".into());
    Ok((failed, details))
}

pub fn cli_checks(profiles: &Value) {
    for line in tools(profiles) {
        println!("{line}");
    }
}

fn tools(profiles: &Value) -> Vec<String> {
    thread::scope(|scope| {
        let mut checks = Vec::new();
        for (service, tool) in [("claude", Tool::Claude), ("chatgpt", Tool::Codex)] {
            if crate::google::items(profiles, service).is_empty() {
                continue;
            }
            checks.push(scope.spawn(move || {
                let (command, _, install) = tool.info();
                let title = format!("{command} CLI");
                let missing = || format!("! {title:18} — not installed\n    fix: {install}");
                let Ok(mut process) = tool.command() else {
                    return missing();
                };
                process
                    .arg("--version")
                    .stdin(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null());
                for key in [
                    "AGENTIO_TOKEN",
                    "AGENTIO_PASSPHRASE",
                    "AGENTIO_VAULT_KEY",
                    "AGENTIO_CONFIG",
                    "AGENTIO_KEY",
                ] {
                    process.env_remove(key);
                }
                match process.output() {
                    Ok(output) => {
                        let text = String::from_utf8_lossy(&output.stdout);
                        let version = text
                            .trim_matches(js_space)
                            .split('\n')
                            .next()
                            .unwrap_or_default()
                            .trim_end_matches(js_space);
                        if version.is_empty() {
                            format!("✓ {title:18} — found")
                        } else {
                            format!("✓ {title:18} — found, {version}")
                        }
                    }
                    Err(_) => missing(),
                }
            }));
        }
        checks.into_iter().map(|job| job.join().unwrap()).collect()
    })
}
