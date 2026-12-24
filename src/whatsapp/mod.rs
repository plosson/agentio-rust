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
    path::Path,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;
mod output;
pub use output::filename;
pub fn phone(v: &str) -> Result<String> {
    let s = v
        .trim()
        .trim_start_matches('+')
        .chars()
        .filter(|c| !" ()-.".contains(*c))
        .collect::<String>();
    if !(7..=15).contains(&s.len()) || s.starts_with('0') || !s.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(invalid("Expected an international phone number"));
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
                    "The agentio daemon is not running on this machine".into(),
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
                    404 => "NOT_FOUND",
                    423 => "VAULT_LOCKED",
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
    fn pair(&self, a: &Args) -> Result<()> {
        let number = a.get("phone").map(phone).transpose()?;
        let id = a.get("profile").or(number.as_deref()).unwrap_or("whatsapp");
        profiles::validate(id)?;
        let p = format!("/v1/sessions/whatsapp/{}/pair", enc(id));
        let mut b = json!({});
        if let Some(s) = &number {
            b["phone"] = json!(s)
        }
        if a.has("read-only") {
            b["readOnly"] = json!(true)
        }
        self.request("POST", &p, b)?;
        let start = Instant::now();
        let mut last = String::new();
        while start.elapsed() < Duration::from_secs(130) {
            let v = self.call("GET", &p, Value::Null)?;
            match text(&v, "state") {
                "paired" => {
                    if a.has("json") {
                        println!(
                            "{}",
                            json!({"event":"paired","profile":id,"number":v["account"]})
                        )
                    } else {
                        println!("Profile \"{id}\" paired with {}", text(&v, "account"));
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
                        format!("Pairing failed: {}", text(&v, "message")),
                    ));
                }
                _ => {}
            }
            for k in ["qr", "code"] {
                if let Some(raw) = v[k].as_str().filter(|s| !s.is_empty() && *s != last) {
                    let val = if k == "code" && raw.is_ascii() && raw.len() == 8 {
                        format!("{}-{}", &raw[..4], &raw[4..])
                    } else {
                        raw.to_owned()
                    };
                    if a.has("json") {
                        println!("{}", json!({"event":k,(k):val}))
                    } else if k == "qr" {
                        eprintln!(
                            "Scan this in WhatsApp under Linked devices\n{}",
                            v["art"].as_str().unwrap_or(raw)
                        )
                    } else {
                        eprintln!("Enter this code on the phone: {val}")
                    }
                    last = raw.into()
                }
            }
            std::thread::sleep(Duration::from_millis(1000))
        }
        let _ = self.request("DELETE", &p, Value::Null);
        Err(Error(
            "AUTH_FAILED",
            "Pairing expired before the phone linked".into(),
        ))
    }
}
pub fn run(home: &Path, a: &Args) -> Result<()> {
    let client = Client::new(home)?;
    if a.path.last().is_some_and(|s| s == "add") {
        return client.pair(a);
    }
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
    let op = a.path[1].as_str();
    let count = |k: &str| {
        a.get(k)
            .unwrap_or("20")
            .parse::<usize>()
            .ok()
            .filter(|n| (1..=500).contains(n))
            .ok_or_else(|| invalid(format!("--{k} must be a whole number from 1 to 500")))
    };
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
        "conversations" => json!({"limit":count("limit")?,"unreadOnly":a.has("unread-only")}),
        "contacts" => {
            if let Some(q) = a.pos.first() {
                json!({"query":q})
            } else {
                json!({})
            }
        }
        "send" => {
            if ro {
                return Err(Error(
                    "PERMISSION_DENIED",
                    "Cannot send from a read-only profile".into(),
                ));
            }
            let msg = match a.pos.get(1) {
                Some(s) => s.clone(),
                None => services::input("-")?.trim_end().to_owned(),
            };
            if msg.is_empty() {
                return Err(invalid("Message is required"));
            }
            json!({"to":a.arg(0)?,"text":msg})
        }
        "read" => {
            json!({"chat":a.arg(0)?,"last":count("last")?,"receipts":!ro&&!a.has("no-read-receipts")})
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
