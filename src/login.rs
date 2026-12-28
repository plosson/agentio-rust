use crate::{
    cli::*,
    keys,
    remote::{Hub, Token},
    store,
};
use serde_json::{Value, json};
use std::{path::Path, thread, time::Instant};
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
fn hub_origin(input: &str) -> Result<String> {
    // A redirect URL embedded in a path or query is not the hub's scheme.
    let explicit_scheme = input.split_once("://").is_some_and(|(scheme, _)| {
        scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
    });
    if explicit_scheme {
        keys::hub_url(input)
    } else {
        keys::hub_url(&format!("https://{input}"))
    }
}
pub fn run(home: &Path, a: &Args, cat: &Value, current: Option<&Token>) -> Result<()> {
    if matches!(current, Some(Token::Env(_))) {
        return Err(config(
            "AGENTIO_TOKEN is set, so a stored login would be ignored\nSuggestion: Unset AGENTIO_TOKEN first, or keep using it",
        ));
    }
    let requested = a.flags.get("scope").map(|v| scopes(v)).transpose()?;
    let url = hub_origin(a.arg(0)?)?;
    let name = a
        .get("name")
        .map(|s| s.trim_matches(js_space))
        .filter(|s| !s.is_empty());
    let host = hostname();
    let mut body = json!({"name":name.unwrap_or(host.trim()),"nameIsDefault":name.is_none()});
    if let Some(requested) = requested {
        body["scopes"] = json!(requested)
    }
    // Replacement only compares origins. The stored URL never supplies
    // a request path, so a query or fragment cannot hide the device route.
    if let Some(Token::File(token)) = current
        && let Some(current) = keys::decode_token(token)
        && hub_origin(&current.url).is_ok_and(|origin| origin == url)
    {
        body["replaces"] = token.as_str().into()
    }
    let post = crate::remote::device_requests(&url);
    let unsupported = || {
        config(format!(
            "{url} does not offer device login\nSuggestion: Is this the hub URL, and is the hub up to date?"
        ))
    };
    let start = match post("", &body) {
        Err(e) if matches!(e.code, "NOT_FOUND" | "AUTH_FAILED") => return Err(unsupported()),
        res => res.map_err(|e| e.command_error(a))?,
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
    // The hub expresses both values in seconds, including fractional
    // seconds. Bun's timer schedules each poll in whole milliseconds.
    // Keep the original value in the event. Only the timer and human
    // display coerce it to seconds. Missing or nonnumeric values never poll.
    let expires = start
        .get("expiresIn")
        .and_then(numeric_value)
        .unwrap_or(f64::NAN);
    let mut interval_ms = numeric_value(&start["interval"]).unwrap_or_default() * 1000.0;
    let verify = format!("{url}/ui#authorize={code}");
    if a.has("json") {
        let mut event = json!({"v":1,"event":"code","userCode":code,"verifyUrl":verify});
        if let Some(value) = start.get("expiresIn") {
            event["expiresIn"] = value.clone();
        }
        streams::progress(&event)?;
    } else {
        eprintln!("Your code: {code}");
        eprintln!(
            "Approve it at {verify} within {} minutes.",
            decimal_string((expires / 60.0 + 0.5).floor())
        );
        if !a.has("no-browser") && crate::oauth::launch_browser(&verify) {
            eprintln!("Opened it in your browser.")
        }
        eprintln!("Waiting for approval…")
    }
    let started = Instant::now();
    let poll = json!({"deviceCode":device});
    let mut denied = false;
    while started.elapsed().as_secs_f64() < expires {
        // The deadline governs starting another wait. Shortening a wait
        // would poll earlier than the hub requested, especially after a 429.
        thread::sleep(crate::services::timer_delay(interval_ms));
        let reply = match post("/token", &poll) {
            Err(e) if e.code == "NOT_FOUND" => break,
            Err(e) if e.code == "RATE_LIMITED" => {
                interval_ms *= 2.0;
                continue;
            }
            res => res.map_err(|e| e.command_error(a))?,
        };
        match reply["status"].as_str() {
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
                store::save_login(&path, format!("{token}\n").as_bytes())?;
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
                        keys::describe_scope(key),
                        path.display()
                    )
                }
                return Ok(());
            }
            _ if reply.is_null() => return Err(js_missing_object(Some(&reply), "answer.status")),
            _ => continue,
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
