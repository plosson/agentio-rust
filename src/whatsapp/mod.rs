use crate::{
    cli::*,
    google::{items, text},
    profiles,
    remote::{Hub, HubFailure, HubResult},
    services::{encode_component as enc, fields::Shape},
    vault,
};
use serde_json::{Value, json};
use std::{io::IsTerminal, path::Path, time::Duration};
use zeroize::Zeroizing;
mod output;
pub use output::filename;

// qrcode-terminal uses a single byte segment at level L. Keeping the same
// segment avoids changing the dimensions when a code contains long digit runs.
fn pairing_qr(payload: &str) -> Result<String> {
    use qrcode::{Color, EcLevel, QrCode, Version, bits::Bits, types::Mode};

    let invalid = || Error("API_ERROR", "Invalid pairing QR code".into());
    let mut bits = (1..=40)
        .map(|n| Bits::new(Version::Normal(n)))
        .find(|bits| {
            let version = bits.version();
            let header = version.mode_bits_count() + Mode::Byte.length_bits_count(version);
            bits.max_len(EcLevel::L)
                .is_ok_and(|capacity| payload.len() <= (capacity - header) / 8)
        })
        .ok_or_else(invalid)?;
    bits.push_byte_data(payload.as_bytes())
        .map_err(|_| invalid())?;
    bits.push_terminator(EcLevel::L).map_err(|_| invalid())?;
    let code = QrCode::with_bits(bits, EcLevel::L).map_err(|_| invalid())?;
    let width = code.width();
    // Two modules per character, with the terminal foreground representing
    // white. The last row is odd, so its lower half completes the border.
    let mut art = "▄".repeat(width + 2);
    art.push('\n');
    for y in (0..width).step_by(2) {
        art.push('█');
        for x in 0..width {
            let top = code[(x, y)] == Color::Light;
            let bottom = y + 1 == width || code[(x, y + 1)] == Color::Light;
            art.push(match (top, bottom) {
                (true, true) => '█',
                (true, false) => '▀',
                (false, true) => '▄',
                (false, false) => ' ',
            });
        }
        art.push_str("█\n");
    }
    Ok(art)
}

#[test]
fn pairing_qr_byte_capacity() {
    // At level L, versions 1 and 9 fit 17 and 230 bytes respectively.
    // The byte-count field grows by eight bits starting at version 10.
    for (length, width) in [(17, 21usize), (18, 25), (230, 53), (231, 57), (271, 57), (272, 61)] {
        let art = pairing_qr(&"1".repeat(length)).unwrap();
        assert_eq!(art.lines().count(), 1 + width.div_ceil(2));
        assert!(art.lines().all(|line| line.chars().count() == width + 2));
    }
    assert!(pairing_qr(&"x".repeat(2954)).is_err());
}

pub fn phone(v: &str) -> Result<String> {
    let raw = v.trim_matches(js_space);
    if raw.is_empty() {
        return Err(invalid(
            "A recipient is required\nSuggestion: Use a phone number such as +33612345678, a JID, or a known name",
        ));
    }
    if let Some((user, server)) = raw.split_once('@') {
        let user = user.split(':').next().unwrap_or_default();
        if user.is_empty()
            || !user
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
            || !matches!(server, "c.us" | "s.whatsapp.net" | "g.us" | "lid")
        {
            return Err(invalid(format!(
                "\"{v}\" is not a WhatsApp JID\nSuggestion: A JID ends in @s.whatsapp.net, @g.us or @lid"
            )));
        }
    }
    let number = raw.strip_prefix('+').unwrap_or(raw);
    if number.is_empty()
        || !number
            .chars()
            .all(|c| c.is_ascii_digit() || js_space(c) || "()-.".contains(c))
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
// A newer session worker can include additional message and account data.
// Decode only the fields needed for display and subsequent media requests.
fn reply_shape(op: &str) -> Shape {
    use Shape::{Keep, Object, Rows};
    const CHAT: crate::services::fields::Fields = &[
        ("name", Keep),
        ("phone", Keep),
        ("id", Keep),
        ("isGroup", Keep),
        ("unread", Keep),
        ("lastMessage", Keep),
        ("lastMessageAt", Keep),
    ];
    match op {
        "status" => Object(&[
            ("readOnly", Keep),
            ("state", Keep),
            ("account", Keep),
            ("detail", Keep),
        ]),
        "pair" => Object(&[
            ("state", Keep),
            ("account", Keep),
            ("message", Keep),
            ("code", Keep),
            ("qr", Keep),
        ]),
        "send" => Object(&[
            ("id", Keep),
            ("to", Keep),
            ("toName", Keep),
            ("timestamp", Keep),
        ]),
        "contacts" => Rows(&[
            ("name", Keep),
            ("jid", Keep),
            ("phone", Keep),
            ("source", Keep),
        ]),
        "conversations" => Rows(CHAT),
        "read" => Object(&[
            ("chat", Object(CHAT)),
            ("receiptsSent", Keep),
            (
                "messages",
                Rows(&[
                    ("id", Keep),
                    ("at", Keep),
                    ("fromMe", Keep),
                    ("sender", Keep),
                    ("senderName", Keep),
                    ("text", Keep),
                    (
                        "media",
                        Object(&[
                            ("type", Keep),
                            ("fileName", Keep),
                            ("mimetype", Keep),
                            ("size", Keep),
                        ]),
                    ),
                ]),
            ),
        ]),
        _ => Keep,
    }
}

struct Client {
    base: String,
    token: Zeroizing<String>,
    remote: bool,
}
impl Client {
    fn target(home: &Path, hub: Option<Hub>) -> Result<Self> {
        if let Some(h) = hub {
            return Ok(Self {
                base: h.url,
                token: h.token,
                remote: true,
            });
        }
        let v = crate::daemon::client::running(home)
            .filter(|v| !text(v,"token").is_empty())
            .ok_or_else(|| {
                Error(
                    "NETWORK_ERROR",
                    "The agentio daemon is not running on this machine\nSuggestion: Run: agentio daemon start".into(),
                )
            })?;
        let base = crate::keys::origin(text(&v, "url"))?;
        Ok(Self {
            base,
            token: Zeroizing::new(text(&v, "token").to_string()),
            remote: false,
        })
    }
    fn error(&self, e: HubFailure) -> HubFailure {
        if self.remote {
            return e;
        }
        match e.code {
            "NETWORK_ERROR" => Error(
                "NETWORK_ERROR",
                format!("The agentio daemon is not running at {}\nSuggestion: Run: agentio daemon start", self.base),
            ),
            "AUTH_FAILED" => Error(
                "AUTH_FAILED",
                "The daemon did not accept its own local token\nSuggestion: Restart it: agentio daemon start".into(),
            ),
            "CONFIG_ERROR" if e.detail.starts_with("The vault is locked") => Error(
                "VAULT_LOCKED",
                format!("The daemon's vault is locked\nSuggestion: Unlock it at {}/ui", self.base),
            ),
            _ => return e,
        }.into()
    }
    fn request(
        &self,
        method: &str,
        path: &str,
        b: Value,
    ) -> HubResult<ureq::http::Response<ureq::Body>> {
        let timeout = Duration::from_secs(if path.ends_with("/media") { 255 } else { 15 });
        crate::remote::HubHttp {
            agent: &crate::services::http_agent(timeout),
            base: &self.base,
            token: Some(&self.token),
        }
        .fetch(method, path, Some(&b), None, timeout)
        .map_err(|e| self.error(e))
    }
    fn status(&self, path: &str) -> HubResult<Value> {
        self.call("GET", path, Value::Null, reply_shape("status"))
    }
    fn call(&self, method: &str, path: &str, b: Value, shape: Shape) -> HubResult<Value> {
        let mut response = self.request(method, path, b)?;
        Ok(crate::remote::hub_fields(response.body_mut(), shape)?)
    }
    fn pair(&self, a: &Args, number: Option<String>, id: &str) -> Result<()> {
        let p = format!("/v1/sessions/whatsapp/{}/pair", enc(id));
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
        self.call("POST", &p, b, Shape::Acknowledgement)
            .map_err(|e| e.command_error(a))?;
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
        let mut last = String::new();
        let mut qr_lines = 0;
        let check_interrupt = || {
            if interrupted.load(Ordering::Relaxed) {
                let _ = self.call("DELETE", &p, Value::Null, Shape::Acknowledgement);
                std::process::exit(130)
            }
        };
        // The daemon owns expiry. After the phone connects it may need
        // longer than the scan window to acquire the vault writer.
        loop {
            check_interrupt();
            // A stalled GET must not delay DELETE or let a late response
            // announce a successful link after the user cancelled.
            let v = std::thread::scope(|scope| {
                use std::sync::mpsc::{RecvTimeoutError, channel};
                let (send, receive) = channel();
                let path = &p;
                std::thread::Builder::new()
                    .spawn_scoped(scope, move || {
                        let _ = send.send(self.call("GET", path, Value::Null, reply_shape("pair")));
                    })
                    .map_err(Error::from)?;
                loop {
                    match receive.recv_timeout(Duration::from_millis(50)) {
                        Ok(result) => return result,
                        Err(RecvTimeoutError::Timeout) => check_interrupt(),
                        Err(RecvTimeoutError::Disconnected) => {
                            return Err(config("Pairing poll stopped").into());
                        }
                    }
                }
            });
            check_interrupt();
            let v = v.map_err(|e| e.command_error(a))?;
            if v.is_null() {
                return Err(js_missing_object(Some(&v), "state.state"));
            }
            match text(&v, "state") {
                "paired" => {
                    if a.has("json") {
                        println!("{}", {
                            let mut event = json!({"v":1,"event":"paired","profile":id});
                            if let Some(account) = v.get("account") {
                                event["number"] = account.clone()
                            }
                            event
                        })
                    } else {
                        println!(
                            "Profile \"{id}\" paired with {}",
                            v.get("account")
                                .filter(|account| !account.is_null())
                                .map(js_label)
                                .unwrap_or_else(|| "WhatsApp".into())
                        );
                        if a.has("read-only") {
                            println!("Access: read-only")
                        }
                    }
                    return Ok(());
                }
                "expired" => return expired(a),
                "error" => {
                    return Err(Error(
                        "API_ERROR",
                        format!(
                            "Pairing failed: {}\nSuggestion: Run the command again",
                            js_field(&v, "message")
                        ),
                    ));
                }
                _ => {}
            }
            for k in ["qr", "code"] {
                if k == "code" && code_shown {
                    continue;
                }
                if let Some(raw) = v[k]
                    .as_str()
                    .filter(|s| !s.is_empty() && (k != "qr" || *s != last))
                {
                    let val = if k == "code" && raw.is_ascii() && raw.len() == 8 {
                        format!("{}-{}", &raw[..4], &raw[4..])
                    } else {
                        raw.to_owned()
                    };
                    if a.has("json") {
                        streams::progress(&json!({"v":1,"event":k,(k):val}))?
                    } else if k == "qr" {
                        let art = pairing_qr(raw)?;
                        if qr_lines > 0 && std::io::stderr().is_terminal() {
                            eprint!("\x1b[{qr_lines}A\x1b[0J")
                        }
                        raw_stderr_line!(
                            "{art}\nWaiting for the scan… (the code refreshes; Ctrl-C to stop)"
                        );
                        // The drawing ends with a newline before the blank line and prompt.
                        qr_lines = art.lines().count() + 2;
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
            // The first local poll can precede the worker’s first response.
            // Check again before its next probe can replace the initial code.
            let ticks = if !self.remote && !code_shown && last.is_empty() {
                20
            } else {
                40
            };
            for _ in 0..ticks {
                if interrupted.load(Ordering::Relaxed) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50))
            }
        }
    }
}
fn expired(a: &Args) -> Result<()> {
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
pub fn edit_profile(home: &Path, id: &str, to: Option<&str>) -> Result<()> {
    // Remote edits were already dispatched by Hub::run. A concurrent
    // login must not redirect this local edit to a different vault.
    let client = Client::target(home, None)?;
    let path = format!("/v1/profiles/whatsapp/{}", enc(id));
    let failure = |e: HubFailure| {
        if e.code == "PROFILE_NOT_FOUND" {
            profiles::missing("whatsapp", id)
        } else {
            e.into()
        }
    };
    if let Some(to) = to {
        client
            .call("PATCH", &path, json!({"name":to}), Shape::Acknowledgement)
            .map_err(failure)?;
        println!("Renamed profile \"{id}\" to \"{to}\"");
    } else {
        client
            .call("DELETE", &path, Value::Null, Shape::Acknowledgement)
            .map_err(failure)?;
        println!("Removed profile \"{id}\"");
    }
    Ok(())
}
// Local profile resolution reads only the vault. Drop its lock before
// contacting the daemon, which may need to update the same vault.
fn profile_data(home: &Path, a: &Args, hub: Option<&Hub>) -> Result<Value> {
    let entries = if let Some(hub) = hub {
        let listing = hub.listing()?;
        items(listing, "profiles")
            .iter()
            .filter(|v| v["service"] == "whatsapp")
            .cloned()
            .collect::<Vec<_>>()
    } else {
        let store = crate::store::Store::open(home.to_owned(), a)?;
        items(&store.data["config"]["profiles"], "whatsapp").to_owned()
    };
    Ok(json!({"config":{"profiles":{"whatsapp":entries}}}))
}
pub fn run(home: &Path, a: &Args, hub: Option<Hub>) -> Result<()> {
    if a.path.last().is_some_and(|op| op == "add")
        && let Some(hub) = &hub
    {
        hub.require_management()?;
    }
    let listing = hub
        .as_ref()
        .map(|h| profile_data(home, a, Some(h)))
        .transpose()?;
    let profiles = || listing.map_or_else(|| profile_data(home, a, None), Ok);

    if a.path.last().is_some_and(|s| s == "add") {
        let number = a.get("phone").map(phone).transpose()?;
        let id = if let Some(id) = a.get("profile").filter(|s| !s.is_empty()) {
            profiles::validate(id)?;
            id.to_owned()
        } else {
            let data = profiles()?;
            let entries = items(&data["config"]["profiles"], "whatsapp");
            profiles::available_name(
                number.as_deref().unwrap_or("whatsapp"),
                a.has("read-only"),
                |name| entries.iter().any(|e| vault::name(e) == Some(name)),
            )?
        };
        return Client::target(home, hub)?.pair(a, number, &id);
    }
    let op = a.path[1].as_str();
    let count = |key: &str| -> Result<usize> {
        let raw = a.get(key).unwrap_or("20").trim_matches(js_space);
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
            None => read_stdin()?.unwrap_or_default(),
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
    let data = profiles()?;
    let entry = profiles::resolve(&data, "whatsapp", a)?;
    let id = vault::name(entry).ok_or_else(|| config("Malformed session profile"))?;
    let ro = entry["readOnly"] == true;
    if ro && op == "send" {
        let suggestion = if hub.is_some() {
            "The profile or the key is read-only on the vault hub; change it there".into()
        } else {
            format!(
                "To modify this profile's access: agentio whatsapp profile update --profile {id} --no-read-only"
            )
        };
        return Err(Error(
            "PERMISSION_DENIED",
            format!("Cannot send message: profile \"{id}\" is read-only\nSuggestion: {suggestion}"),
        ));
    }
    let client = Client::target(home, hub)?;
    let p = format!("/v1/sessions/whatsapp/{}", enc(id));
    let b = match op {
        "status" => {
            let v = client.status(&p)?;
            if v.is_null() {
                return Err(js_missing_object(Some(&v), "status.readOnly"));
            }
            println!(
                "Profile: {id}{}\nDaemon: {} ({})",
                if js_truthy(&v["readOnly"]) {
                    " [read-only]"
                } else {
                    ""
                },
                client.base,
                if client.remote { "hub" } else { "this machine" },
            );
            check_interpolation(&v["state"])?;
            println!("Session: {}", js_field(&v, "state"));
            for (k, label) in [("account", "Account"), ("detail", "Detail")] {
                if js_truthy(&v[k]) {
                    check_interpolation(&v[k])?;
                    println!("{label}: {}", js_label(&v[k]))
                }
            }
            return Ok(());
        }
        "conversations" => json!({"limit":limit,"unreadOnly":a.has("unread-only")}),
        "contacts" => {
            if let Some(q) = a.pos.first().filter(|s| !s.is_empty()) {
                json!({"query":q})
            } else {
                json!({})
            }
        }
        "send" => {
            json!({"to":a.arg(0)?,"text":msg})
        }
        "read" => {
            json!({"chat":a.arg(0)?,"last":limit,"receipts":!ro&&!a.has("no-read-receipts")})
        }
        "download" => {
            return output::download(&client, &p, a.arg(0)?, a.arg(1)?, a.get("out"));
        }
        _ => return Err(invalid("Unsupported WhatsApp operation")),
    };
    let v = client.call("POST", &format!("{p}/{op}"), b, reply_shape(op))?;
    output::render(&client, &p, op, a, &v)
}
pub fn health(home: &Path, id: &str, hub: Option<&Hub>) -> HubResult<Value> {
    let path = format!("/v1/sessions/whatsapp/{}", enc(id));
    // Stay on the target selected for this report, even if a concurrent
    // login or logout changes the token file after profile discovery.
    match hub {
        Some(hub) => hub.get_fields(&path, reply_shape("status")),
        None => Client::target(home, None)?.status(&path),
    }
}
