use crate::{cli::*, keys, remote::Hub, services, store};
use serde_json::{Value, json};
use std::{
    env,
    io::Write,
    path::Path,
    thread,
    time::{Duration, Instant},
};
pub fn scopes(input: &[String]) -> Result<Vec<&'static str>> {
    let known = ["profiles:read", "profiles:write", "profiles:manage"];
    if input.is_empty() || input.len() > 16 || input.iter().any(|s| !known.contains(&s.as_str())) {
        return Err(invalid(
            "Expected 1 to 16 scopes: profiles:read, profiles:write, profiles:manage",
        ));
    }
    Ok(known
        .into_iter()
        .filter(|s| input.iter().any(|v| v == s))
        .collect())
}
pub fn run(home: &Path, a: &Args, cat: &Value) -> Result<()> {
    if crate::present("AGENTIO_TOKEN") {
        return Err(config(
            "AGENTIO_TOKEN is set, so a stored login would be ignored\nSuggestion: Unset AGENTIO_TOKEN first, or keep using it",
        ));
    }
    let input = a.arg(0)?;
    let url = if input.contains("://") {
        keys::origin(input)?
    } else {
        keys::origin(&format!("https://{input}"))?
    };
    let name = a.get("name").map(str::trim).filter(|s| !s.is_empty());
    let host = env::var("HOSTNAME")
        .or_else(|_| std::fs::read_to_string("/etc/hostname"))
        .unwrap_or_else(|_| "agentio".into());
    let mut body = json!({"name":name.unwrap_or(host.trim()),"nameIsDefault":name.is_none()});
    if let Some(requested) = a.flags.get("scope") {
        body["scopes"] = json!(scopes(requested)?)
    }
    if let Ok(Some(current)) = Hub::from_home(home)
        && current.url == url
    {
        body["replaces"] = current.token.as_str().into()
    }
    let post =
        |path: &str, body| services::request("POST", &format!("{url}/v1/device{path}"), None, body);
    let unsupported = || config(format!("{url} does not offer device login"));
    let start = match post("", body.clone()) {
        Err(Error("NOT_FOUND" | "AUTH_FAILED", _)) => return Err(unsupported()),
        res => res?,
    };
    if body["scopes"].is_array() && start["scopes"] != body["scopes"] {
        return Err(config(format!(
            "The hub at {url} does not support access requests"
        )));
    }
    let code = start["userCode"]
        .as_str()
        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
        .ok_or_else(unsupported)?;
    let device = start["deviceCode"].as_str().ok_or_else(unsupported)?;
    let expires = start["expiresIn"]
        .as_u64()
        .filter(|s| *s <= 86400)
        .ok_or_else(unsupported)?;
    let mut interval = Duration::from_secs(start["interval"].as_u64().unwrap_or(5).clamp(1, 60));
    let verify = format!("{url}/ui#authorize={code}");
    if a.has("json") {
        println!(
            "{}",
            json!({"v":1,"event":"code","userCode":code,"verifyUrl":verify,"expiresIn":expires})
        );
        std::io::stdout().flush()?;
    } else {
        eprintln!(
            "Your code: {code}\nApprove it at {verify} within {} minutes.",
            (expires + 30) / 60
        );
        if !a.has("no-browser") {
            use std::process::{Command, Stdio};
            let open = if cfg!(target_os = "macos") {
                "open"
            } else {
                "xdg-open"
            };
            if Command::new(open)
                .arg(&verify)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
            {
                eprintln!("Opened it in your browser.")
            }
        }
        eprintln!("Waiting for approval…")
    }
    let deadline = Instant::now() + Duration::from_secs(expires);
    let mut denied = false;
    while Instant::now() < deadline {
        thread::sleep(interval.min(deadline.saturating_duration_since(Instant::now())));
        let reply = match post("/token", json!({"deviceCode":device})) {
            Err(Error("NOT_FOUND", _)) => break,
            Err(Error("RATE_LIMITED", _)) => {
                interval = (interval * 2).min(Duration::from_secs(60));
                continue;
            }
            res => res?,
        };
        match reply["status"].as_str() {
            Some("pending") => continue,
            Some("denied") => {
                denied = true;
                break;
            }
            Some("approved") => {
                let token = reply["token"].as_str().ok_or_else(unsupported)?;
                let key = &reply["key"];
                let id = key["id"].as_str().ok_or_else(unsupported)?;
                let label = key["name"].as_str().ok_or_else(unsupported)?;
                if Hub::parse(token, "file")?.url != url {
                    return Err(config("Returned token belongs to a different hub"));
                }
                let path = home.join("token");
                store::private(&path, format!("{token}\n").as_bytes(), false)?;
                if a.has("json") {
                    let mut view = json!({});
                    for k in [
                        "id",
                        "name",
                        "allowedProfiles",
                        "readOnly",
                        "canManageProfiles",
                    ] {
                        if let Some(v) = key.get(k) {
                            view[k] = v.clone()
                        }
                    }
                    println!(
                        "{}",
                        json!({"v":1,"event":"approved","url":url,"key":view,"tokenPath":path})
                    );
                } else {
                    println!(
                        "Signed in to {url} as key \"{label}\" ({id}): {}\nToken stored in {}. Every agentio command on this machine now uses the hub.",
                        keys::scope(key),
                        path.display()
                    )
                }
                return Ok(());
            }
            _ => return Err(unsupported()),
        }
    }
    let (event, msg) = if denied {
        ("denied", "The hub owner denied this login")
    } else {
        ("expired", "The login code expired before it was approved")
    };
    let suggestion = "Run `agentio login` again and approve within ten minutes";
    if a.has("json") {
        let mut v = json!({"v":1,"event":event,"message":msg});
        if !denied {
            v["suggestion"] = suggestion.into()
        }
        println!("{v}");
        std::process::exit(cat["docs"]["errors"]["AUTH_FAILED"].as_i64().unwrap_or(2) as i32)
    }
    Err(Error(
        "AUTH_FAILED",
        if denied {
            msg.into()
        } else {
            format!("{msg}\nSuggestion: {suggestion}")
        },
    ))
}
