mod api;
mod body;
mod errors;
use crate::{
    cli::*,
    google::{items, opt, text},
    plugins::Context,
    profiles,
    services::encode_component as enc,
};
use api::Api;
pub(crate) use body::validate_args;
use body::{body, limit, prepare};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

pub fn validate(_: &str, c: &Value) -> Result<String> {
    match Api::new(c).status("00000000-0000-0000-0000-000000000000", false) {
        Ok(_) | Err(Error("NOT_FOUND", _)) => Ok("API key accepted".into()),
        Err(e) => Err(e),
    }
}
pub fn setup(store: &mut dyn profiles::Target, a: &Args) -> Result<()> {
    let key = match a.get("key") {
        Some(v) => v.trim().to_owned(),
        None => prompt("? API key", true)?,
    };
    if key.is_empty() {
        return Err(invalid("API key is required"));
    }
    if key.contains(char::is_whitespace)
        || !key
            .split_once(':')
            .is_some_and(|(k, v)| !k.is_empty() && !v.is_empty())
    {
        return Err(invalid(
            "A Higgsfield API key is \"<key id>:<key secret>\"\nSuggestion: Create one at https://console.higgsfield.ai",
        ));
    }
    let c = json!({"key":key});
    validate("higgsfield", &c)?;

    profiles::add(
        store,
        a,
        "higgsfield",
        "default",
        c,
        Some(r#"Higgsfield accepted the API key"#),
    )?;
    Ok(())
}
fn outputs(v: &Value) -> Vec<String> {
    let mut urls = Vec::new();
    for (k, x) in v.as_object().into_iter().flatten() {
        if matches!(k.as_str(), "status_url" | "cancel_url") {
            continue;
        }
        for item in x
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(std::slice::from_ref(x))
        {
            if let Some(u) = item["url"].as_str().filter(|u| !u.is_empty())
                && !urls.iter().any(|s| s == u)
            {
                urls.push(u.into())
            }
        }
    }
    urls
}
struct History(PathBuf);
impl History {
    fn read(&self) -> Vec<Value> {
        std::fs::read(&self.0)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }
    fn update(&self, record: Value) -> Result<()> {
        let mut rows = self.read();
        if let Some(old) = rows
            .iter_mut()
            .find(|r| r["requestId"] == record["requestId"])
        {
            for (k, v) in record.as_object().unwrap() {
                old[k] = v.clone()
            }
        } else if ["model", "createdAt", "status"]
            .iter()
            .all(|k| !text(&record, k).is_empty())
        {
            rows.insert(0, record)
        } else {
            return Ok(());
        }
        rows.truncate(500);
        crate::store::private(&self.0, &serde_json::to_vec(&rows).unwrap(), false)
    }
}
pub fn run(ctx: &Context) -> Result<()> {
    let digest = format!("{:x}", Sha256::digest(ctx.profile.as_bytes()));
    let file = crate::config_dir()
        .ok_or_else(|| config("Missing config directory"))?
        .join("cache/higgsfield")
        .join(&digest[..24])
        .join("requests.json");
    execute(ctx, &Api::new(ctx.credentials), &History(file))
}
fn execute(ctx: &Context, api: &Api, history: &History) -> Result<()> {
    let a = ctx.args;
    let op = ctx.op();
    let json = a.has("json");
    match op.as_str() {
        "list" => {
            let n = limit(a)?;
            let mut rows = history.read();
            rows.truncate(n);
            if json {
                println!("{:#}", Value::Array(rows))
            } else {
                if rows.is_empty() {
                    println!("No requests")
                }
                for r in rows {
                    println!(
                        "[{}] {} {} {}",
                        text(&r, "status"),
                        text(&r, "requestId"),
                        text(&r, "model"),
                        text(&r, "createdAt")
                    );
                    opt(&r, "error", "  Error");
                    for path in items(&r, "outputs") {
                        println!("  Saved: {}", path.as_str().unwrap_or_default())
                    }
                }
            }
            return Ok(());
        }
        "delete" | "cancel" => {
            ctx.writable(&format!("{op} requests"))?;
            let id = a.arg(0)?;
            let status = if op == "delete" {
                api.delete(id)?;
                "deleted"
            } else {
                api.cancel(id)?;
                history.update(json!({"requestId":id,"status":"canceled"}))?;
                "canceled"
            };
            if json {
                println!("{:#}", json!({"requestId":id,"status":status}))
            } else if op == "delete" {
                println!("Deleted {id} at Higgsfield")
            } else {
                println!("Canceled {id}")
            }
            return Ok(());
        }
        "upload" => {
            ctx.writable("upload files")?;
            let mut uploaded = vec![];
            prepare(&mut json!(a.pos), api, &mut uploaded)?;
            if json {
                println!("{:#}", Value::Array(uploaded))
            } else {
                for x in uploaded {
                    println!("{}", text(&x, "url"))
                }
            }
            return Ok(());
        }
        "status" | "fetch" | "run" | "estimate" => (),
        _ => return Err(invalid("Unknown Higgsfield command")),
    }
    let id = if matches!(op.as_str(), "run" | "estimate") {
        let model = a.arg(0)?.trim().trim_matches('/');
        if op == "run" {
            ctx.writable("submit generations")?
        }
        let mut data = body(a)?;
        let mut uploads = vec![];
        prepare(&mut data, api, &mut uploads)?;
        for x in uploads {
            eprintln!("Uploaded {} → {}", text(&x, "path"), text(&x, "url"))
        }
        if op == "estimate" {
            let result = api.estimate(model, &data)?;
            if !json && (result["usd"].is_number() || result["usd"].is_string()) {
                let price = result["usd"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| result["usd"].to_string());
                println!("{}{}", '$', price)
            } else if !json && result["pricing_description"].is_string() {
                println!("{}", text(&result, "pricing_description"))
            } else {
                println!("{result:#}")
            }
            return Ok(());
        }
        let result = api.submit(model, &data)?;
        let id = text(&result, "request_id");
        let mut accepted = json!({"requestId":id});
        if let Some(state) = result.get("status") {
            accepted["status"] = state.clone()
        }
        history.update(json!({"requestId":id,"model":model,"createdAt":chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis,true),"status":result["status"]}))?;
        if a.has("no-wait") {
            if json {
                println!("{accepted:#}")
            } else {
                println!("{id}")
            }
            return Ok(());
        }
        eprintln!("Submitted {id}, waiting (Ctrl-C leaves it running; fetch it later)");
        id.to_owned()
    } else {
        a.arg(0)?.to_owned()
    };
    let wait = op == "run" || a.has("follow") || a.has("wait");
    let v = api.status(&id, wait)?;
    let state = text(&v, "status");
    if op == "fetch" && matches!(state, "queued" | "in_progress") {
        return Err(invalid(format!(
            "Request {id} is {state}\nSuggestion: Wait for it: agentio higgsfield fetch {id} --wait"
        )));
    }
    let id = v["request_id"].as_str().unwrap_or(&id);
    let urls = outputs(&v);
    let mut update = json!({"requestId":id,"status":state});
    let mut view = json!({"requestId":id,"status":state,"outputs":urls});
    if !text(&v, "error").is_empty() {
        view["error"] = v["error"].clone();
        update["error"] = v["error"].clone()
    }
    if op != "status" && state == "completed" {
        let paths = api::save(&urls, &id, a.get("output"))?;
        view["saved"] = json!(paths);
        update["outputs"] = json!(paths)
    }
    if v["expires_at"].is_string() {
        view["expiresAt"] = v["expires_at"].clone()
    }
    history.update(update)?;
    let failed = matches!(state, "failed" | "canceled" | "nsfw");
    if json {
        println!("{view:#}")
    } else if !failed || op == "status" {
        println!("Request: {id}\n  Status: {state}");
        opt(&view, "error", "  Error");
        if let Some(paths) = view["saved"].as_array() {
            for p in paths {
                println!("  Saved: {}", p.as_str().unwrap_or_default())
            }
        } else {
            for u in urls {
                println!("  Output: {u}")
            }
        }
        opt(&view, "expiresAt", "  Expires")
    }
    if failed && (op != "status" || wait) {
        let why = if text(&v, "error").is_empty() {
            String::new()
        } else {
            format!(": {}", text(&v, "error"))
        };
        let msg = match state {
            "failed" => {
                format!("Request {id} failed{why}\nSuggestion: Failed requests are not charged")
            }
            "nsfw" => format!(
                "Request {id} was rejected by content moderation (nsfw){why}\nSuggestion: Rejected requests are not charged"
            ),
            _ => format!("Request {id} was canceled"),
        };
        return Err(Error("API_ERROR", msg));
    }
    Ok(())
}
#[test]
fn retry_and_history() {
    use tiny_http::{Header, Response, Server};
    let s = Server::http("127.0.0.1:0").unwrap();
    let base = format!("http://{}", s.server_addr());
    let worker = std::thread::spawn(move || {
        let mut key = String::new();
        for i in 0..3 {
            let mut req = s.recv_timeout(Duration::from_secs(3)).unwrap().unwrap();
            if i == 2 {
                assert_eq!(req.url(), "/requests/fixture/status");
                req.respond(Response::from_string(
                    r#"{"request_id":"fixture","status":"completed"}"#,
                ))
                .unwrap();
                break;
            }
            assert_eq!(req.url(), "/fixture/test");
            let id = req
                .headers()
                .iter()
                .find(|h| h.field.equiv("Idempotency-Key"))
                .unwrap()
                .value
                .as_str()
                .to_owned();
            assert_eq!(
                serde_json::from_reader::<_, Value>(req.as_reader()).unwrap(),
                json!({"n":3,"multi":[true,"text"],"list":[null]})
            );
            if i == 0 {
                key = id;
                req.respond(
                    Response::empty(429)
                        .with_header(Header::from_bytes("Retry-After", "0").unwrap()),
                )
                .unwrap()
            } else {
                assert_eq!(id, key);
                assert!(!id.is_empty());
                req.respond(Response::from_string(
                    r#"{"request_id":"fixture","status":"queued"}"#,
                ))
                .unwrap()
            }
        }
    });
    let tmp = tempfile::tempdir().unwrap();
    let history = History(tmp.path().join("requests.json"));
    let api = Api {
        base,
        key: "fixture",
    };
    for argv in [
        vec![
            "higgsfield",
            "run",
            "fixture/test",
            "--arg",
            "n=3",
            "--arg",
            "multi=true",
            "--arg",
            "multi=text",
            "--arg",
            "list[]=null",
            "--no-wait",
        ],
        vec!["higgsfield", "status", "fixture"],
    ] {
        let args = Args::parse(&crate::catalog::load(), &argv).unwrap();
        let ctx = Context {
            remote: false,
            args: &args,
            service: "higgsfield",
            profile: "demo",
            read_only: false,
            credentials: &Value::Null,
        };
        execute(&ctx, &api, &history).unwrap();
    }
    worker.join().unwrap();
    let rows = history.read();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["model"], "fixture/test");
    assert_eq!(rows[0]["status"], "completed");
    assert_eq!(
        outputs(
            &json!({"images":[{"url":"a"},{"url":"b"}],"video":{"url":"a"},"cancel_url":{"url":"ignored"}})
        ),
        ["a", "b"]
    );
}

#[test]
#[ignore = "Docker subprocess for tests/higgsfield.ts"]
fn fixture() {
    let args: Vec<String> = serde_json::from_str(&std::env::var("HF_CASE").unwrap()).unwrap();
    assert_eq!(args[0], "higgsfield");
    println!("BEGIN OUTPUT");
    crate::cli_main(&args.iter().map(String::as_str).collect::<Vec<_>>());
    std::process::exit(0)
}

#[test]
#[ignore = "requires the pinned Bun reference in Docker"]
fn compare_bun_higgsfield() {
    assert!(
        std::process::Command::new("bun")
            .arg("tests/higgsfield.ts")
            .env("RUST_TEST_BIN", std::env::current_exe().unwrap())
            .status()
            .unwrap()
            .success()
    )
}
