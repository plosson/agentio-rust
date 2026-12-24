use crate::{
    cli::*,
    google::{enc, items, text},
    profiles,
    remote::Hub,
    services, vault,
};
use serde_json::{Value, json};
use std::{
    fs,
    io::IsTerminal,
    path::Path,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;
mod output;
pub use output::filename;
pub fn phone(v: &str) -> Result<String> {
    let raw = v.trim();
    let number = raw.strip_prefix('+').unwrap_or(raw);
    if !number
        .chars()
        .all(|c| c.is_ascii_digit() || c.is_whitespace() || "()-.".contains(c))
    {
        return Err(invalid(
            "--phone must be a number in international format\nSuggestion: For example: --phone +33612345678",
        ));
    }
    let s = number
        .chars()
        .filter(char::is_ascii_digit)
        .collect::<String>();
    if !(7..=15).contains(&s.len()) || s.starts_with('0') {
        return Err(invalid(format!(
            "\"{v}\" is not a phone number in international format\nSuggestion: Include the country code, for example +33612345678"
        )));
    }
    Ok(format!("+{s}"))
}
struct Client {
    base: String,
    token: Zeroizing<String>,
    remote: bool,
}
impl Client {
    fn new(home: &Path) -> Result<Self> {
        if let Some(h) = Hub::from_home(home)? {
            return Ok(Self {
                base: h.url,
                token: h.token,
                remote: true,
            });
        }
        let v: Value = fs::read(home.join("daemon.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .ok_or_else(|| {
                Error(
                    "NETWORK_ERROR",
                    "The agentio daemon is not running on this machine\nSuggestion: Run: agentio daemon start".into(),
                )
            })?;
        let base = crate::keys::origin(text(&v, "url"))?;
        if text(&v, "token").is_empty() {
            return Err(config("Restart the local daemon to enable sessions"));
        }
        Ok(Self {
            base,
            token: Zeroizing::new(text(&v, "token").to_string()),
            remote: false,
        })
    }
    fn request(
        &self,
        method: &str,
        path: &str,
        b: Value,
    ) -> Result<ureq::http::Response<ureq::Body>> {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(if path.ends_with("/media") {
                255
            } else {
                60
            })))
            .http_status_as_error(false)
            .build()
            .into();
        let url = format!("{}{path}", self.base);
        let auth = format!("Bearer {}", *self.token);
        let mut r = match method {
            "GET" => agent.get(url).header("Authorization", auth).call(),
            "POST" => agent.post(url).header("Authorization", auth).send_json(b),
            "PATCH" => agent.patch(url).header("Authorization", auth).send_json(b),
            "DELETE" => agent.delete(url).header("Authorization", auth).call(),
            _ => return Err(invalid("Invalid daemon request")),
        }
        .map_err(|_| Error("NETWORK_ERROR", "Cannot reach the session daemon".into()))?;
        let status = r.status().as_u16();
        if !(200..300).contains(&status) {
            let v = r.body_mut().read_json::<Value>().unwrap_or_default();
            return Err(Error(
                match status {
                    400 => "INVALID_PARAMS",
                    401 => "AUTH_FAILED",
                    403 => "PERMISSION_DENIED",
                    404 if v["code"] == "PROFILE_NOT_FOUND" => "PROFILE_NOT_FOUND",
                    404 => "NOT_FOUND",
                    423 => "VAULT_LOCKED",
                    503 if v["code"] == "VAULT_LOCKED" => "VAULT_LOCKED",
                    429 => "RATE_LIMITED",
                    _ => "API_ERROR",
                },
                v["error"]
                    .as_str()
                    .unwrap_or("Session request failed")
                    .to_owned(),
            ));
        }
        Ok(r)
    }
    fn call(&self, method: &str, path: &str, b: Value) -> Result<Value> {
        self.request(method, path, b)?
            .body_mut()
            .with_config()
            .limit(32 * 1024 * 1024)
            .read_json()
            .map_err(|_| config("Invalid session response"))
    }
    fn pair(&self, a: &Args, number: Option<String>) -> Result<()> {
        let id = if let Some(id) = a.get("profile") {
            profiles::validate(id)?;
            id.to_owned()
        } else {
            let listing = self.call("GET", "/v1/profiles", Value::Null)?;
            profiles::available_name(
                number.as_deref().unwrap_or("whatsapp"),
                a.has("read-only"),
                |name| {
                    items(&listing, "profiles")
                        .iter()
                        .any(|p| p["service"] == "whatsapp" && p["name"] == name)
                },
            )?
        };
        let p = format!("/v1/sessions/whatsapp/{}/pair", enc(&id));
        let mut b = json!({});
        if let Some(s) = &number {
            b["phone"] = json!(s)
        }
        if a.has("read-only") {
            b["readOnly"] = json!(true)
        }
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };
        let interrupted = Arc::new(AtomicBool::new(false));
        let registration =
            signal_hook::flag::register(signal_hook::consts::SIGINT, interrupted.clone())?;
        struct Guard(signal_hook::SigId);
        impl Drop for Guard {
            fn drop(&mut self) {
                signal_hook::low_level::unregister(self.0);
            }
        }
        let _guard = Guard(registration);
        self.request("POST", &p, b)?;
        if !a.has("json") {
            if number.is_some() {
                eprintln!(
                    "On the phone: WhatsApp > Settings > Linked devices > Link a device > Link with phone number instead."
                )
            } else {
                eprintln!(
                    "On the phone: WhatsApp > Settings > Linked devices > Link a device, then scan this code."
                )
            }
        }
        let mut code_shown = false;
        let start = Instant::now();
        let mut last = String::new();
        while start.elapsed() < Duration::from_secs(185) {
            if interrupted.load(Ordering::Relaxed) {
                let _ = self.request("DELETE", &p, Value::Null);
                std::process::exit(130)
            }
            let v = self.call("GET", &p, Value::Null)?;
            match text(&v, "state") {
                "paired" => {
                    if a.has("json") {
                        println!("{}", {
                            let mut event = json!({"v":1,"event":"paired","profile":id});
                            if let Some(account) = v["account"].as_str() {
                                event["number"] = account.into()
                            }
                            event
                        })
                    } else {
                        println!(
                            "Profile \"{id}\" paired with {}",
                            v["account"].as_str().unwrap_or("WhatsApp")
                        );
                        if a.has("read-only") {
                            println!("Access: read-only")
                        }
                    }
                    return Ok(());
                }
                "expired" => break,
                "error" => {
                    return Err(Error(
                        "API_ERROR",
                        format!(
                            "Pairing failed: {}\nSuggestion: Run the command again",
                            text(&v, "message")
                        ),
                    ));
                }
                _ => {}
            }
            for k in ["qr", "code"] {
                if k == "code" && code_shown {
                    continue;
                }
                if let Some(raw) = v[k].as_str().filter(|s| !s.is_empty() && *s != last) {
                    let val = if k == "code" && raw.is_ascii() && raw.len() == 8 {
                        format!("{}-{}", &raw[..4], &raw[4..])
                    } else {
                        raw.to_owned()
                    };
                    if a.has("json") {
                        println!("{}", json!({"v":1,"event":k,(k):val}))
                    } else if k == "qr" {
                        eprintln!(
                            "Scan this in WhatsApp under Linked devices\n{}",
                            v["art"].as_str().unwrap_or(raw)
                        )
                    } else {
                        eprintln!("Enter this code on the phone: {val}")
                    }
                    if k == "qr" {
                        last = raw.into()
                    } else {
                        code_shown = true
                    }
                }
            }
            for _ in 0..20 {
                if interrupted.load(Ordering::Relaxed) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50))
            }
        }
        let _ = self.request("DELETE", &p, Value::Null);
        let message = "The pairing expired before the phone linked";
        let suggestion = "Run the command again, and scan or type the code within two minutes";
        if a.has("json") {
            println!(
                "{}",
                json!({"v":1,"event":"expired","message":message,"suggestion":suggestion})
            );
            std::process::exit(2)
        }
        Err(Error(
            "AUTH_FAILED",
            format!("{message}\nSuggestion: {suggestion}"),
        ))
    }
}
pub fn edit_profile(home: &Path, id: &str, to: Option<&str>) -> Result<()> {
    let client = Client::new(home)?;
    let path = format!("/v1/profiles/whatsapp/{}", enc(id));
    if let Some(to) = to {
        client.request("PATCH", &path, json!({"name":to}))?;
        println!("Renamed profile \"{id}\" to \"{to}\"");
    } else {
        client.request("DELETE", &path, Value::Null)?;
        println!("Removed profile \"{id}\"");
    }
    Ok(())
}
pub fn run(home: &Path, a: &Args) -> Result<()> {
    if a.path.last().is_some_and(|s| s == "add") {
        let number = a.get("phone").map(phone).transpose()?;
        return Client::new(home)?.pair(a, number);
    }
    let op = a.path[1].as_str();
    let count = |key: &str| -> Result<usize> {
        let raw = a.get(key).unwrap_or("20").trim();
        raw.parse()
            .ok()
            .filter(|n| raw.bytes().all(|c| c.is_ascii_digit()) && (1..=500).contains(n))
            .ok_or_else(|| invalid(format!("--{key} must be a whole number from 1 to 500")))
    };
    let limit = match op {
        "conversations" => count("limit")?,
        "read" => count("last")?,
        _ => 20,
    };
    let msg = if op == "send" {
        let input = match a.pos.get(1) {
            Some(s) => s.clone(),
            None if std::io::stdin().is_terminal() => String::new(),
            None => services::input("-")?.trim().to_owned(),
        };
        if input.is_empty() {
            return Err(invalid(
                "Message is required. Provide it as an argument or pipe it via stdin.",
            ));
        }
        Some(input)
    } else {
        None
    };
    let client = match Client::new(home) {
        Ok(client) => client,
        Err(e @ Error("NETWORK_ERROR", _)) if home.join("vault.path").exists() => {
            let store = crate::store::Store::open(home.to_owned(), a)?;
            profiles::resolve(&store.data, "whatsapp", a)?;
            return Err(e);
        }
        Err(e) => return Err(e),
    };
    let listing = client.call("GET", "/v1/profiles", Value::Null)?;
    let profiles = items(&listing, "profiles")
        .iter()
        .filter(|v| v["service"] == "whatsapp")
        .collect::<Vec<_>>();
    let data = json!({"config":{"profiles":{"whatsapp":profiles}}});
    let entry = profiles::resolve(&data, "whatsapp", a)?;
    let id = vault::name(entry).ok_or_else(|| config("Malformed session profile"))?;
    let ro = entry["readOnly"] == true;
    let p = format!("/v1/sessions/whatsapp/{}", enc(id));
    let b = match op {
        "status" => {
            let v = client.call("GET", &p, Value::Null)?;
            println!(
                "Profile: {id}{}\nDaemon: {} ({})\nSession: {}",
                if v["readOnly"] == true {
                    " [read-only]"
                } else {
                    ""
                },
                client.base,
                if client.remote { "hub" } else { "this machine" },
                text(&v, "state")
            );
            for (k, label) in [("account", "Account"), ("detail", "Detail")] {
                if let Some(x) = v[k].as_str() {
                    println!("{label}: {x}")
                }
            }
            return Ok(());
        }
        "conversations" => json!({"limit":limit,"unreadOnly":a.has("unread-only")}),
        "contacts" => {
            if let Some(q) = a.pos.first() {
                json!({"query":q})
            } else {
                json!({})
            }
        }
        "send" => {
            if ro {
                let suggestion = if client.remote {
                    "The profile or the key is read-only on the vault hub; change it there".into()
                } else {
                    format!(
                        "To modify this profile's access: agentio whatsapp profile update --profile {id} --no-read-only"
                    )
                };
                return Err(Error(
                    "PERMISSION_DENIED",
                    format!(
                        "Cannot send message: profile \"{id}\" is read-only\nSuggestion: {suggestion}"
                    ),
                ));
            }
            json!({"to":a.arg(0)?,"text":msg})
        }
        "read" => {
            json!({"chat":a.arg(0)?,"last":limit,"receipts":!ro&&!a.has("no-read-receipts")})
        }
        "download" => {
            return output::download(&client, &p, a.arg(0)?, a.arg(1)?, a.get("out"), false);
        }
        _ => return Err(invalid("Unsupported WhatsApp operation")),
    };
    let v = client.call("POST", &format!("{p}/{op}"), b)?;
    output::render(&client, &p, op, a, &v)
}
pub fn health(home: &Path, id: &str) -> Result<String> {
    let c = Client::new(home)?;
    let v = c.call(
        "GET",
        &format!("/v1/sessions/whatsapp/{}", enc(id)),
        Value::Null,
    )?;
    if v["state"] == "open" {
        Ok(text(&v, "account").into())
    } else {
        Err(Error(
            "AUTH_FAILED",
            format!(
                "session {}{}",
                text(&v, "state"),
                v["detail"]
                    .as_str()
                    .map(|s| format!(": {s}"))
                    .unwrap_or_default()
            ),
        ))
    }
}
