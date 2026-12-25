use crate::{cli::*, keys, remote::Hub, store};
use serde_json::{Value, json};
use std::{
    io::Write,
    path::Path,
    thread,
    time::{Duration, Instant},
};
fn scope_error(message: impl std::fmt::Display) -> Error {
    invalid(format!(
        "{message}\nSuggestion: Known scopes: profiles:read, profiles:write, profiles:manage"
    ))
}
pub fn device_scopes(value: &Value) -> Result<Vec<&'static str>> {
    let values: Vec<String> = serde_json::from_value(value.clone())
        .map_err(|_| scope_error("scopes must be a non-empty list of scope names"))?;
    scopes(&values)
}
pub fn scopes(input: &[String]) -> Result<Vec<&'static str>> {
    let known = ["profiles:read", "profiles:write", "profiles:manage"];
    if input.is_empty() {
        return Err(scope_error(
            "scopes must be a non-empty list of scope names",
        ));
    }
    if input.len() > 16 {
        return Err(scope_error("scopes may list at most 16 entries"));
    }
    let mut unknown = vec![];
    for s in input {
        if !known.contains(&s.as_str()) && !unknown.contains(&s.as_str()) {
            unknown.push(s.as_str());
        }
    }
    if !unknown.is_empty() {
        let suffix = if unknown.len() > 1 { "s" } else { "" };
        return Err(scope_error(format!(
            "Unknown scope{suffix}: {}",
            unknown.join(", ")
        )));
    }
    Ok(known
        .into_iter()
        .filter(|s| input.iter().any(|v| v == s))
        .collect())
}
pub fn run(home: &Path, a: &Args, cat: &Value, current: Option<&Hub>) -> Result<()> {
    if crate::present("AGENTIO_TOKEN") {
        return Err(config(
            "AGENTIO_TOKEN is set, so a stored login would be ignored\nSuggestion: Unset AGENTIO_TOKEN first, or keep using it",
        ));
    }
    let requested = a.flags.get("scope").map(|v| scopes(v)).transpose()?;
    let input = a.arg(0)?;
    let url = if input.contains("://") {
        keys::hub_url(input)?
    } else {
        keys::hub_url(&format!("https://{input}"))?
    };
    let name = a
        .get("name")
        .map(|s| s.trim_matches(js_space))
        .filter(|s| !s.is_empty());
    let host = hostname();
    let mut body = json!({"name":name.unwrap_or(host.trim()),"nameIsDefault":name.is_none()});
    if let Some(requested) = requested {
        body["scopes"] = json!(requested)
    }
    if let Some(current) = current
        && keys::hub_url(&current.url).is_ok_and(|origin| origin == url)
    {
        body["replaces"] = current.token.as_str().into()
    }
    let post = |path: &str, body| crate::remote::device_request(&url, path, body);
    let unsupported = || {
        config(format!(
            "{url} does not offer device login\nSuggestion: Is this the hub URL, and is the hub up to date?"
        ))
    };
    let start = match post("", body.clone()) {
        Err(Error("NOT_FOUND" | "AUTH_FAILED", _)) => return Err(unsupported()),
        res => res?,
    };
    if !start["userCode"].is_string() || !start["deviceCode"].is_string() {
        return Err(unsupported());
    }
    if body["scopes"].is_array() && start["scopes"] != body["scopes"] {
        return Err(config(format!(
            "The hub at {url} does not support access requests\nSuggestion: Update the hub to agentio 3.14 or later"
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
        if !a.has("no-browser") && crate::oauth::launch_browser(&verify) {
            eprintln!("Opened it in your browser.")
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
                if keys::hub_url(&Hub::parse(token, "file")?.url)? != url {
                    return Err(config("Returned token belongs to a different hub"));
                }
                let path = home.join("token");
                crate::cli::paths::test_writable(&path, "token")?;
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
