use crate::{cli::*, google::text, plugins::Context, profiles};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    io::Write,
    path::Path,
    time::{Duration, Instant},
};
const BASE: &str = "https://www.picsi.ai";
struct Client<'a> {
    token: &'a str,
    base: &'a str,
    http: ureq::Agent,
    poll: Duration,
}
fn bad() -> Error {
    Error("API_ERROR", "Unexpected Picsi response".into())
}
fn numeric(v: &Value) -> Option<Value> {
    let n = v
        .as_f64()
        .or_else(|| v.as_str()?.parse().ok())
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
            return Err(invalid("Invalid Picsi session token"));
        }
        Ok(Self {
            token,
            base: BASE,
            http: ureq::Agent::config_builder()
                .max_redirects(0)
                .http_status_as_error(false)
                .timeout_global(Some(Duration::from_secs(180)))
                .build()
                .into(),
            poll: Duration::from_secs(10),
        })
    }
    fn request(&self, path: &str, payload: Option<(&str, &[u8])>) -> Result<Value> {
        let url = format!("{}{path}", self.base);
        let mut res = match payload {
            Some((mime, data)) => self
                .http
                .post(url)
                .header("uk", self.token)
                .header("Content-Type", mime)
                .send(data),
            None => self.http.get(url).header("uk", self.token).call(),
        }
        .map_err(|_| {
            Error(
                "NETWORK_ERROR",
                if path.ends_with("image") {
                    "Check your Picsi account before submitting again"
                } else {
                    "Picsi request failed"
                }
                .into(),
            )
        })?;
        let status = res.status().as_u16();
        let v: Value = res
            .body_mut()
            .with_config()
            .limit(96 * 1024 * 1024)
            .read_json()
            .map_err(|_| bad())?;
        if status == 401 || v["code"] == 90401 {
            return Err(Error("AUTH_FAILED", "Picsi session rejected".into()));
        }
        if !(200..300).contains(&status) || !matches!(v["code"].as_i64(), Some(0 | 9031)) {
            return Err(bad());
        }
        Ok(v)
    }
    fn account(&self) -> Result<Value> {
        let v = self.request("/user/info", None)?;
        let d = &v["data"];
        let id = match &d["uid"] {
            Value::String(s) if !s.is_empty() => s.clone(),
            Value::Number(n) => n.to_string(),
            _ => {
                return Err(Error(
                    "AUTH_FAILED",
                    "Picsi did not recognise the session".into(),
                ));
            }
        };
        let mut out = json!({"id":id,"name":d["name"].as_str().unwrap_or(&id),"plan":d["role"].as_str().unwrap_or("Unknown")});
        if let Some(email) = d["email"].as_str() {
            out["email"] = json!(email)
        }
        credits(d, &mut out, true);
        Ok(out)
    }
    fn submit(&self, a: &Args) -> Result<Value> {
        let mut fields = settings(a)?;
        let dest = std::path::absolute(
            a.get("output")
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| invalid("Missing --output"))?,
        )?;
        if !std::fs::symlink_metadata(&dest)
            .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        {
            return Err(invalid("Output already exists or is inaccessible"));
        }
        let mut file = tempfile::NamedTempFile::new_in(
            dest.parent()
                .ok_or_else(|| invalid("Invalid destination"))?,
        )
        .map_err(|_| invalid("Output folder is missing or not writable"))?;
        let boundary = crate::memory::uuid();
        let mut form = Vec::new();
        for (k, field) in [("source", "source_0"), ("target", "target")] {
            let path = Path::new(a.get(k).ok_or_else(|| invalid(format!("Missing --{k}")))?);
            let mime = match path
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase()
                .as_str()
            {
                "jpg" | "jpeg" => "image/jpeg",
                "png" => "image/png",
                "webp" => "image/webp",
                _ => return Err(invalid("Use JPG, PNG or WebP images")),
            };
            let name = path
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or_else(|| invalid("Invalid image file"))?
                .replace(['"', '\r', '\n', '\\'], "_");
            let meta = path.metadata().map_err(|_| invalid("Cannot read image"))?;
            if !meta.is_file() || !(1..=30 * 1024 * 1024).contains(&meta.len()) {
                return Err(invalid("Use a non-empty image of at most 30 MB"));
            }
            write!(
                form,
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{field}\"; filename=\"{name}\"\r\nContent-Type: {mime}\r\n\r\n"
            )?;
            form.extend(std::fs::read(path)?);
            form.extend(b"\r\n")
        }
        let start = Instant::now();
        let time = chrono::Utc::now().timestamp_millis();
        let mut count = 0;
        let limit = Duration::from_secs(180);
        let ticket = loop {
            if start.elapsed() >= limit {
                return Err(Error(
                    "RATE_LIMITED",
                    "Timed out waiting for a processing slot".into(),
                ));
            }
            count += 1;
            let v = self.request(
                "/api/morph/token",
                Some((
                    "application/json",
                    json!({"time":time,"count":count}).to_string().as_bytes(),
                )),
            )?;
            if v["code"] == 0 {
                break v["data"].clone();
            }
            eprintln!("Waiting for a Picsi processing slot…");
            std::thread::sleep(self.poll.min(limit.saturating_sub(start.elapsed())))
        };
        let token = text(&ticket, "token");
        if token.is_empty() {
            return Err(bad());
        }
        fields["token"] = json!(token);
        fields["d_ts"] = numeric(&ticket["time"]).ok_or_else(bad)?;
        fields["d_tc"] = numeric(&ticket["count"]).ok_or_else(bad)?;
        fields["d_te"] = json!(chrono::Utc::now().timestamp_millis());
        for (k, v) in fields.as_object().unwrap() {
            let s = v
                .as_str()
                .map(String::from)
                .unwrap_or_else(|| v.to_string());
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
        )?;
        if v["code"] != 0 {
            return Err(bad());
        }
        let d = &v["data"];
        let output = text(d, "output");
        let saved = (|| -> Result<()> {
            let bytes = self.download(output)?;
            if bytes.is_empty() {
                return Err(bad());
            }
            file.write_all(&bytes)?;
            file.persist_noclobber(&dest).map_err(|_| {
                config("Could not save result without overwriting an existing file")
            })?;
            Ok(())
        })();
        if saved.is_err() {
            eprintln!("The swap completed. Check Picsi before submitting again.")
        }
        saved?;
        let mut out = json!({"saved":dest});
        if numeric(&d["userInfo"]["creditsRemain"]).is_some() {
            credits(&d["userInfo"], &mut out, false)
        }
        Ok(out)
    }
    fn download(&self, s: &str) -> Result<Vec<u8>> {
        let allowed =
            |s: &str| matches!(s, "image/jpeg" | "image/jpg" | "image/png" | "image/webp");
        if let Some((mime, data)) = s
            .strip_prefix("data:")
            .and_then(|s| s.split_once(";base64,"))
        {
            if !allowed(mime) {
                return Err(bad());
            }
            return STANDARD.decode(data).map_err(|_| bad());
        }
        let url = url::Url::parse(s).map_err(|_| bad())?;
        if (!matches!(url.scheme(), "https")
            && !(url.scheme() == "http"
                && matches!(url.host_str(), Some("127.0.0.1" | "[::1]" | "localhost"))))
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(bad());
        }
        let mut r = self
            .http
            .get(url.as_str())
            .call()
            .map_err(|_| Error("NETWORK_ERROR", "Result download failed".into()))?;
        if !r.status().is_success()
            || !r
                .headers()
                .get("content-type")
                .and_then(|h| h.to_str().ok())
                .and_then(|s| s.split(';').next())
                .is_some_and(allowed)
        {
            return Err(bad());
        }
        r.body_mut()
            .with_config()
            .limit(64 * 1024 * 1024)
            .read_to_vec()
            .map_err(|_| bad())
    }
}
fn settings(a: &Args) -> Result<Value> {
    let (x, y) = a
        .get("at")
        .unwrap_or("50,50")
        .split_once(',')
        .ok_or_else(|| invalid("Expected --at x,y"))?;
    let pct = |s: &str| {
        s.trim()
            .parse::<f64>()
            .ok()
            .filter(|v| (0.0..=100.0).contains(v))
            .map(|n| (n * 100.).round() as u64)
            .ok_or_else(|| invalid("--at must contain two percentages"))
    };
    let intensity = a
        .get("shapify")
        .unwrap_or("600")
        .parse::<u16>()
        .ok()
        .filter(|n| (1..=1000).contains(n))
        .ok_or_else(|| invalid("Invalid --shapify"))?;
    Ok(
        json!({"active":1,"apisource":8,"cx":pct(x)?,"cy":pct(y)?,"dax":!a.has("no-dax"),"opt":!a.has("no-optimize"),"hl":a.has("fix-hairline"),"eyes":a.has("fix-eyes"),"ears":a.has("fix-ears"),"m":a.has("retain-mouth"),"fo":a.has("fix-occlusion"),"ch":a.has("fix-jawline"),"shapify":a.has("shapify"),"shapifyVal":intensity}),
    )
}
fn authenticate(a: &Args) -> Result<(Value, String)> {
    let token = match a.get("token") {
        Some(s) if s != "true" => s.trim().to_owned(),
        _ => prompt("Picsi session token", true)?,
    };
    let v = Client::new(&token)?.account()?;
    let mut c = json!({"name":v["name"],"token":token});
    if !text(&v, "email").is_empty() {
        c["email"] = v["email"].clone()
    }
    Ok((c, account_info(&v)))
}
pub fn signin(a: &Args) -> Result<Value> {
    Ok(authenticate(a)?.0)
}
pub fn setup(t: &mut dyn profiles::Target, a: &Args) -> Result<()> {
    let (c, info) = authenticate(a)?;
    profiles::add(t, a, "picsi", "default", c, Some(&info))?;
    Ok(())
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
        v["creditsRemaining"],
        v["creditsTotal"]
    )
}
pub fn run(ctx: &Context) -> Result<()> {
    let client = Client::new(text(ctx.credentials, "token"))?;
    let a = ctx.args;
    match ctx.op().as_str() {
        "account" => {
            let v = client.account()?;
            if a.has("json") {
                println!("{v:#}")
            } else {
                println!(
                    "{}{}\n  Plan: {}\n  Credits: {}/{}",
                    text(&v, "name"),
                    v["email"]
                        .as_str()
                        .map(|s| format!(" <{s}>"))
                        .unwrap_or_default(),
                    text(&v, "plan"),
                    v["creditsRemaining"],
                    v["creditsTotal"]
                )
            }
        }
        "swap" => {
            ctx.writable("submit face swaps")?;
            let v = client.submit(a)?;
            if a.has("json") {
                println!("{v:#}")
            } else {
                println!("{}", text(&v, "saved"));
                if let Some(n) = v.get("creditsRemaining") {
                    eprintln!("Credits remaining: {n}")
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
    assert_eq!(std::fs::read_to_string(dest).unwrap(), "fixture");
    assert!(client.download("http://invalid.test").is_err());
    worker.join().unwrap()
}
