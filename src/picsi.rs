use crate::{cli::*, google::text, plugins::Context, profiles};
use base64::Engine;
#[cfg(test)]
mod comparison;
mod files;
mod signin;
use serde_json::{Value, json};
use std::{
    io::Write,
    path::Path,
    time::{Duration, Instant},
};
const SIGN_IN: &str =
    "\nSuggestion: Run: agentio picsi profile add (or agentio profile reauth picsi)";
const BASE: &str = "https://www.picsi.ai";
struct Client<'a> {
    token: &'a str,
    base: &'a str,
    http: ureq::Agent,
    poll: Duration,
    wait: Duration,
}
fn endpoint() -> &'static str {
    #[cfg(test)]
    if let Ok(origin) = std::env::var("PICSI_FIXTURE") {
        assert!(origin.starts_with("http://127.0.0.1:"));
        static URL: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        return URL.get_or_init(|| origin);
    }
    BASE
}
fn numeric(v: &Value) -> Option<Value> {
    let n = v
        .as_f64()
        .or_else(|| {
            let raw = v.as_str()?;
            if raw.is_empty() {
                None
            } else if raw.trim().is_empty() {
                Some(0.)
            } else {
                numeric_option(raw)
            }
        })
        .filter(|n: &f64| n.is_finite() && *n >= 0.)?;
    Some(if n.fract() == 0. && n < u64::MAX as f64 {
        json!(n as u64)
    } else {
        json!(n)
    })
}
fn credits(v: &Value, d: &mut Value, required: bool) {
    for (k, f) in [
        ("creditsRemain", "creditsRemaining"),
        ("creditsAll", "creditsTotal"),
    ] {
        if let Some(n) = numeric(&v[k]) {
            d[f] = n
        } else if required {
            d[f] = json!(0)
        }
    }
}
impl<'a> Client<'a> {
    fn new(token: &'a str) -> Result<Self> {
        let token = token.trim();
        if !(1..=8192).contains(&token.len()) || !token.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(invalid(
                "A Picsi session token must be non-empty text without spaces or line breaks\nSuggestion: Use your Picsi session token, not your Discord token",
            ));
        }
        Ok(Self {
            token,
            base: endpoint(),
            http: ureq::Agent::config_builder()
                .max_redirects(0)
                .http_status_as_error(false)
                .timeout_global(Some(Duration::from_secs(180)))
                .build()
                .into(),
            poll: Duration::from_secs(10),
            wait: Duration::from_secs(180),
        })
    }
    fn request(
        &self,
        path: &str,
        payload: Option<(&str, &[u8])>,
        ticket: Option<&str>,
    ) -> Result<Value> {
        let url = format!("{}{path}", self.base);
        let network = || {
            let hint = if ticket.is_some() {
                "The swap may have reached Picsi. Check your account before submitting again"
            } else {
                "Check your connection and try again"
            };
            Error(
                "NETWORK_ERROR",
                format!("Could not complete the request to Picsi\nSuggestion: {hint}"),
            )
        };
        let mut res = match payload {
            Some((mime, data)) => self
                .http
                .post(url)
                .header("uk", self.token)
                .header("Content-Type", mime)
                .send(data),
            None => self.http.get(url).header("uk", self.token).call(),
        }
        .map_err(|_| network())?;
        let status = res.status().as_u16();
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            return Err(network());
        }
        let unreadable = || {
            Error(
                "API_ERROR",
                format!("Picsi returned an unreadable response (HTTP {status})"),
            )
        };
        let bytes = res
            .body_mut()
            .with_config()
            .limit(96 * 1024 * 1024)
            .read_to_vec()
            .map_err(|_| unreadable())?;
        let body = crate::services::fetch_text(&bytes);
        let v: Value = if body.is_empty() && !matches!(status, 204 | 205) {
            Value::Null
        } else {
            serde_json::from_str(&body).map_err(|_| unreadable())?
        };
        let code = v["code"]
            .as_f64()
            .ok_or_else(|| Error("API_ERROR", "Picsi returned an unexpected response".into()))?;
        if !(200..300).contains(&status) || !(code == 0. || code == 9031.) {
            let kind = match status {
                _ if status == 401 || code == 90401. => "AUTH_FAILED",
                403 => "PERMISSION_DENIED",
                404 => "NOT_FOUND",
                429 => "RATE_LIMITED",
                _ => "API_ERROR",
            };
            let mut msg = v["message"].as_str().map(str::to_owned).unwrap_or_else(|| {
                format!(
                    "Request failed (HTTP {status}, code {})",
                    decimal_string(code)
                )
            });
            msg = msg.replace(self.token, "[redacted]");
            if let Some(token) = ticket {
                msg = msg.replace(token, "[redacted]")
            }
            let hint = if kind == "AUTH_FAILED" { SIGN_IN } else { "" };
            return Err(Error(kind, format!("Picsi: {msg}{hint}")));
        }
        Ok(v)
    }
    fn account(&self) -> Result<Value> {
        let v = self.request("/user/info", None, None)?;
        let d = &v["data"];
        let id = match &d["uid"] {
            Value::String(s) if !s.is_empty() => s.clone(),
            Value::Number(_) => js_json(&d["uid"], false),
            _ => {
                return Err(Error(
                    "AUTH_FAILED",
                    format!("Picsi did not recognise the session{SIGN_IN}"),
                ));
            }
        };
        let mut out = json!({"id":id,"name":d["name"].as_str().unwrap_or(&id)});
        if let Some(email) = d["email"].as_str() {
            out["email"] = json!(email)
        }
        out["plan"] = d["role"].as_str().unwrap_or("Unknown").into();
        credits(d, &mut out, true);
        Ok(out)
    }
    fn submit(&self, a: &Args) -> Result<Value> {
        let fields = settings(a)?;
        let dest = files::destination(a)?;
        let file = files::reserve(&dest)?;
        let boundary = crate::memory::uuid();
        let mut form = Vec::new();
        for (k, v) in fields.as_object().unwrap() {
            write!(
                form,
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{k}\"\r\n\r\n{v}\r\n"
            )?
        }
        for (k, field) in [("source", "source_0"), ("target", "target")] {
            files::append_image(
                &mut form,
                &boundary,
                field,
                a.get(k).ok_or_else(|| invalid(format!("Missing --{k}")))?,
            )?;
        }
        let start = Instant::now();
        let time = chrono::Utc::now().timestamp_millis();
        let mut count = 0;
        let limit = self.wait;
        let busy = || {
            Error("RATE_LIMITED","Picsi did not provide a processing slot in time\nSuggestion: Try the swap again later".into())
        };
        let ticket = loop {
            if start.elapsed() >= limit {
                return Err(busy());
            }
            count += 1;
            let v = self.request(
                "/api/morph/token",
                Some((
                    "application/json",
                    json!({"count":count,"time":time}).to_string().as_bytes(),
                )),
                None,
            )?;
            if v["code"].as_f64() == Some(0.) {
                break v["data"].clone();
            }
            eprintln!("Waiting for a Picsi processing slot…");
            std::thread::sleep(self.poll.min(limit.saturating_sub(start.elapsed())))
        };
        if ticket.is_null() {
            return Err(busy());
        }
        let token = text(&ticket, "token");
        if token.is_empty()
            || numeric(&ticket["time"]).is_none()
            || numeric(&ticket["count"]).is_none()
        {
            return Err(Error(
                "API_ERROR",
                "Picsi returned an incomplete processing token".into(),
            ));
        }
        let string = |v: &Value| {
            v.as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| v.to_string())
        };
        for (k, s) in [
            ("token", token.to_owned()),
            ("d_ts", string(&ticket["time"])),
            ("d_te", chrono::Utc::now().timestamp_millis().to_string()),
            ("d_tc", string(&ticket["count"])),
        ] {
            write!(
                form,
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{k}\"\r\n\r\n{s}\r\n"
            )?
        }
        write!(form, "--{boundary}--\r\n")?;
        eprintln!("Swapping the selected face…");
        let v = self.request(
            "/api/morph/image",
            Some((&format!("multipart/form-data; boundary={boundary}"), &form)),
            Some(token),
        )?;
        let d = &v["data"];
        let output = text(d, "output");
        if v["code"].as_f64() != Some(0.) || output.is_empty() {
            return Err(Error(
                "API_ERROR",
                "Picsi did not return a swapped image".into(),
            ));
        }
        let dest = self.save(a, output, file).inspect_err(|_| {
            if output.starts_with("https://")
                && url::Url::parse(output)
                    .is_ok_and(|u| u.username().is_empty() && u.password().is_none())
            {
                let address = output
                    .replace(self.token, "[redacted]")
                    .replace(token, "[redacted]");
                eprintln!("The swap completed. Recover the image without another swap: {address}");
            }
        })?;
        let mut out = json!({"saved":dest});
        if numeric(&d["userInfo"]["creditsRemain"]).is_some() {
            credits(&d["userInfo"], &mut out, false)
        }
        Ok(out)
    }
}
pub(crate) fn prepare(a: &Args) -> Result<()> {
    if a.path == ["picsi", "swap"] {
        settings(a)?;
        files::reserve(&files::destination(a)?)?;
    }
    Ok(())
}
fn settings(a: &Args) -> Result<Value> {
    let coords = || {
        invalid(
            "--at must be x,y percentages between 0 and 100\nSuggestion: For example: --at 25,50",
        )
    };
    let (x, y) = a
        .get("at")
        .unwrap_or("50,50")
        .split_once(',')
        .ok_or_else(coords)?;
    let pct = |s: &str| {
        numeric_option(s)
            .filter(|v| (0.0..=100.0).contains(v))
            .map(|n| (n * 100.).round() as u64)
            .ok_or_else(coords)
    };
    let (cx, cy) = (pct(x)?, pct(y)?);
    let intensity = numeric_option(a.get("shapify").unwrap_or("600"))
        .filter(|v| v.fract() == 0. && (1.0..=1000.0).contains(v))
        .ok_or_else(|| invalid("--shapify must be a whole number from 1 to 1000"))?
        as u16;
    Ok(
        json!({"active":1,"apisource":8,"cx":cx,"cy":cy,"dax":!a.has("no-dax"),"opt":!a.has("no-optimize"),"hl":a.has("fix-hairline"),"eyes":a.has("fix-eyes"),"ears":a.has("fix-ears"),"m":a.has("retain-mouth"),"fo":a.has("fix-occlusion"),"ch":a.has("fix-jawline"),"shapify":a.has("shapify"),"shapifyVal":intensity}),
    )
}
fn authenticate(a: &Args) -> Result<(Value, String)> {
    let token = signin::session(a)?;
    if token.is_empty() {
        return Err(invalid("Picsi session token is required"));
    }
    let client = Client::new(&token)?;
    eprintln!("Checking your Picsi account…");
    let v = client.account()?;
    let mut c = json!({"name":v["name"],"token":token});
    if !text(&v, "email").is_empty() {
        c["email"] = v["email"].clone()
    }
    Ok((c, account_info(&v)))
}
pub fn signin(a: &Args) -> Result<Value> {
    Ok(authenticate(a)?.0)
}
pub fn setup(a: &Args) -> Result<profiles::SetupResult> {
    let (c, info) = authenticate(a)?;
    Ok(profiles::SetupResult::new("default", c, Some(&info)))
}
pub fn validate(_: &str, c: &Value) -> Result<String> {
    let v = Client::new(text(c, "token"))?.account()?;
    Ok(account_info(&v))
}
fn account_info(v: &Value) -> String {
    format!(
        "{} ({}), {}/{} credits",
        text(v, "name"),
        text(v, "plan"),
        js_json(&v["creditsRemaining"], false),
        js_json(&v["creditsTotal"], false)
    )
}
pub fn run(ctx: &Context) -> Result<()> {
    let client = Client::new(text(ctx.credentials, "token"))?;
    let a = ctx.args;
    match ctx.op().as_str() {
        "account" => {
            let v = client.account()?;
            if a.has("json") {
                println!("{}", js_json(&v, true))
            } else {
                println!(
                    "{}{}\n  Plan: {}\n  Credits: {}/{}",
                    text(&v, "name"),
                    v["email"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .map(|s| format!(" <{s}>"))
                        .unwrap_or_default(),
                    text(&v, "plan"),
                    js_json(&v["creditsRemaining"], false),
                    js_json(&v["creditsTotal"], false)
                )
            }
        }
        "swap" => {
            ctx.writable("submit face swaps")?;
            let v = client.submit(a)?;
            if a.has("json") {
                println!("{}", js_json(&v, true))
            } else {
                println!("{}", text(&v, "saved"));
                if let Some(n) = v.get("creditsRemaining") {
                    eprintln!("Credits remaining: {}", js_json(n, false))
                }
            }
        }
        _ => return Err(invalid("Unknown Picsi command")),
    }
    Ok(())
}
#[test]
fn synthetic_submission() {
    use tiny_http::{Response, Server};
    let server = Server::http("127.0.0.1:0").unwrap();
    let base = format!("http://{}", server.server_addr());
    let url = format!("{base}/result");
    let worker = std::thread::spawn(move || {
        for (i, p) in [
            "/user/info",
            "/api/morph/token",
            "/api/morph/token",
            "/api/morph/image",
            "/result",
        ]
        .iter()
        .enumerate()
        {
            let mut req = server
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .unwrap();
            assert_eq!(req.url(), *p);
            assert_eq!(req.headers().iter().any(|h| h.field.equiv("uk")), i != 4);
            let mut data = String::new();
            req.as_reader().read_to_string(&mut data).unwrap();
            let v = match i {
                0 => {
                    json!({"code":0,"data":{"uid":15,"token":"never-print","creditsRemain":"3","creditsAll":4}})
                }
                1 => json!({"code":9031}),
                2 => {
                    assert_eq!(serde_json::from_str::<Value>(&data).unwrap()["count"], 2);
                    json!({"code":0,"data":{"token":"slot","time":1,"count":2}})
                }
                3 => {
                    for s in [
                        "name=\"source_0\"",
                        "name=\"target\"",
                        "name=\"cx\"\r\n\r\n2500",
                        "name=\"dax\"\r\n\r\nfalse",
                        "name=\"token\"\r\n\r\nslot",
                    ] {
                        assert!(data.contains(s))
                    }
                    json!({"code":0,"data":{"output":url,"userInfo":{"creditsRemain":2}}})
                }
                _ => {
                    req.respond(Response::from_data(b"fixture".to_vec()).with_header(
                        tiny_http::Header::from_bytes("Content-Type", "image/png").unwrap(),
                    ))
                    .unwrap();
                    continue;
                }
            };
            req.respond(Response::from_string(v.to_string())).unwrap()
        }
    });
    let mut client = Client::new("synthetic").unwrap();
    client.base = &base;
    client.poll = Duration::ZERO;
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("input.png");
    let dest = d.path().join("result.png");
    std::fs::write(&src, "input").unwrap();
    let a = Args::parse(
        &crate::catalog::load(),
        &[
            "picsi",
            "swap",
            "--source",
            src.to_str().unwrap(),
            "--target",
            src.to_str().unwrap(),
            "-o",
            dest.to_str().unwrap(),
            "--at",
            "25,50",
            "--no-dax",
        ],
    )
    .unwrap();
    assert_eq!(
        client.account().unwrap(),
        json!({"id":"15","name":"15","plan":"Unknown","creditsRemaining":3,"creditsTotal":4})
    );
    assert_eq!(client.submit(&a).unwrap()["creditsRemaining"], 2);
    assert_eq!(client.submit(&a).unwrap_err().0, "INVALID_PARAMS");
    assert_eq!(std::fs::read_to_string(&dest).unwrap(), "fixture");
    assert!(client.download("http://invalid.test").is_err());
    std::fs::remove_file(dest).unwrap();
    client.wait = Duration::ZERO;
    assert_eq!(client.submit(&a).unwrap_err().0, "RATE_LIMITED");
    worker.join().unwrap()
}
