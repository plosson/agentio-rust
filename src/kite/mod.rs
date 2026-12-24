use crate::{
    cli::*,
    google::{enc, items, query, text},
    plugins::Context,
    profiles, services,
};
use serde_json::{Value, json};
use std::time::{Duration, Instant};
mod canvas;
mod social;
const DOC: &str = "/api/artifacts";
const WS: &str = "/api/workspaces";
struct Api<'a> {
    base: &'a str,
    token: &'a str,
}
impl<'a> Api<'a> {
    fn from(c: &'a Value) -> Result<Self> {
        let base = text(c, "baseUrl").trim_end_matches('/');
        crate::keys::origin(base)?;
        let token = text(c, "token");
        if token.is_empty() {
            return Err(config("Missing Kite token"));
        }
        Ok(Self { base, token })
    }
    fn call(&self, m: &str, p: &str, b: Value) -> Result<Value> {
        services::request(m, &format!("{}{p}", self.base), Some(self.token), b)
    }
    fn get(&self, p: &str) -> Result<Value> {
        self.call("GET", p, Value::Null)
    }
    fn id(&self, s: &str) -> Result<String> {
        if s.trim().starts_with("art_") {
            return id(s);
        }
        id(text(&self.get(&reference(s)?)?, "id"))
    }
}
pub fn validate(_: &str, c: &Value) -> Result<String> {
    let me = Api::from(c)?.get("/api/auth/me")?;
    me["email"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(String::from)
        .ok_or_else(|| config("Missing Kite account email"))
}
pub fn setup(t: &mut dyn profiles::Target, a: &Args) -> Result<()> {
    let url = answer(a, "url", "Kite URL", false)?;
    let c = signin(a, &url)?;
    profiles::add(t, a, "kite", text(&c, "email"), c.clone())?;
    Ok(())
}
pub fn signin(a: &Args, url: &str) -> Result<Value> {
    let u = url.trim().trim_end_matches('/');
    let base = if u.contains("://") {
        u.into()
    } else {
        format!("https://{u}")
    };
    let origin = crate::keys::origin(&base)?;
    let path = format!("{base}/api/auth/device");
    let start = services::request("POST", &path, None, json!({"label":"agentio"}))?;
    let verify = text(&start, "verificationUrl");
    if crate::keys::origin(verify)? != origin
        || text(&start, "deviceCode").is_empty()
        || text(&start, "userCode").is_empty()
    {
        return Err(config(
            "Invalid Kite sign-in challenge or verification origin",
        ));
    }
    if a.has("json") {
        println!(
            "{}",
            json!({"event":"code","verificationUrl":verify,"userCode":start["userCode"],"expiresIn":start["expiresInSeconds"]})
        )
    } else {
        eprintln!(
            "\nTo sign in to Kite, open:\n  {verify}\nand check that it shows the code {}.\n",
            text(&start, "userCode")
        )
    }
    if !a.has("no-browser") {
        crate::oauth::launch_browser(verify);
    }
    eprintln!("Waiting for approval…");
    let start_time = Instant::now();
    let limit = Duration::from_secs(start["expiresInSeconds"].as_u64().unwrap_or(0));
    let mut delay = Duration::from_secs(start["intervalSeconds"].as_u64().unwrap_or(2).max(1));
    let mut failures = 0;
    while start_time.elapsed().saturating_add(delay) < limit {
        std::thread::sleep(delay);
        match services::request(
            "POST",
            &format!("{path}/token"),
            None,
            json!({"deviceCode":start["deviceCode"]}),
        ) {
            Err(Error("RATE_LIMITED", _)) => delay = delay.saturating_mul(2),
            Err(Error("NETWORK_ERROR", _)) if failures < 3 => failures += 1,
            Err(e) => return Err(e),
            Ok(v) if v["state"] == "pending" => failures = 0,
            Ok(v) => {
                let mut c =
                    json!({"baseUrl":base,"token":v["token"],"expiresAt":text(&v,"expiresAt")});
                c["email"] = json!(validate("kite", &c)?);
                return Ok(c);
            }
        }
    }
    Err(Error("AUTH_FAILED", "Kite sign-in expired".into()))
}
fn id(s: &str) -> Result<String> {
    let s = s.trim();
    if s.len() > 4
        && s.starts_with("art_")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
    {
        Ok(s.into())
    } else {
        Err(invalid("Expected a document id (art_…)"))
    }
}
fn reference(s: &str) -> Result<String> {
    let s = s.trim();
    if s.starts_with("art_") {
        return Ok(format!("{DOC}/{}", id(s)?));
    }
    let slug = match s.rsplit_once("/a/") {
        Some((_, tail)) => tail.split(['?', '#']).next().unwrap_or_default(),
        None if !s.contains([':', '?', '#']) => s,
        _ => "",
    }
    .trim_end_matches('/');
    if matches!(slug, "" | "." | "..") || slug.contains('/') {
        return Err(invalid("Invalid Kite link"));
    }
    Ok(format!("{DOC}/by-slug/{}", enc(slug)))
}
fn pick(v: &Value, keys: &str) -> Value {
    let mut out = json!({});
    for k in keys.split_whitespace() {
        if let Some(x) = v.get(k) {
            out[k] = x.clone()
        }
    }
    out
}
fn doc(v: &Value) -> Value {
    let mut d = pick(v, "id url title type version");
    for k in ["description", "summary", "summaryVersion"] {
        d[k] = v[k].clone()
    }
    d["updated"] = v["updatedAt"].clone();
    d
}
fn description(a: &Args) -> Result<Value> {
    let mut b = json!({});
    for k in ["description", "summary", "title"] {
        if let Some(s) = a.get(k) {
            if k == "title" && s.trim().is_empty() {
                return Err(invalid("The title is empty"));
            }
            b[k] = json!(s)
        }
    }
    if let Some(f) = a.get("summary-file") {
        if a.has("summary") {
            return Err(invalid("Pass --summary or --summary-file, not both"));
        }
        b["summary"] = json!(std::fs::read_to_string(f)?)
    }
    Ok(b)
}
fn number(s: &str) -> Result<u64> {
    s.parse::<u64>()
        .ok()
        .filter(|v| (1..=9007199254740991).contains(v))
        .ok_or_else(|| invalid("Invalid version number"))
}
fn workspaces(api: &Api) -> Result<Vec<Value>> {
    Ok(items(&api.get(WS)?, "workspaces")
        .iter()
        .map(|w| pick(w, "id name description count"))
        .collect())
}
fn execute(ctx: &Context, api: &Api) -> Result<Value> {
    let a = ctx.args;
    let action = ctx.op();
    let op = action.as_str();
    if !matches!(
        op,
        "get"
            | "list"
            | "organize"
            | "views"
            | "versions"
            | "versions list"
            | "versions get"
            | "workspaces list"
            | "share show"
            | "comments list"
            | "canvas get"
            | "canvas outline"
            | "canvas image"
            | "canvas versions"
            | "canvas versions list"
            | "canvas versions get"
    ) {
        ctx.writable(op)?
    }
    match op {
        "publish" | "describe" => {
            let mut b = description(a)?;
            if op == "describe" {
                if b == json!({}) {
                    return Err(invalid("No description changes supplied"));
                }
                return Ok(doc(&api.call(
                    "PATCH",
                    &format!("{DOC}/{}", id(a.arg(0)?)?),
                    b,
                )?));
            }
            let file = a.arg(0)?;
            b["type"] = json!(match file
                .rsplit('.')
                .next()
                .unwrap_or("")
                .to_ascii_lowercase()
                .as_str()
            {
                "md" | "markdown" => "markdown",
                "htm" | "html" => "html",
                _ => return Err(invalid("Kite publishes Markdown and HTML only")),
            });
            b["content"] = json!(std::fs::read_to_string(file)?);
            if let Some(key) = a.get("id") {
                let p = format!("{DOC}/{}", id(key)?);
                let v = api.get(&p)?;
                b["baseVersion"] = json!(
                    v["version"]
                        .as_u64()
                        .ok_or_else(|| config("Missing version"))?
                );
                Ok(doc(&api.call("PUT", &p, b)?))
            } else {
                if b["description"].is_null() || b["summary"].is_null() {
                    return Err(invalid("A new document needs a description and a summary"));
                }
                Ok(doc(&api.call("POST", DOC, b)?))
            }
        }
        "get" | "versions get" => {
            let v = if op == "get" {
                api.get(&reference(a.arg(0)?)?)?
            } else {
                let n = number(a.arg(1)?)?;
                api.get(&format!("{DOC}/{}/versions/{n}", api.id(a.arg(0)?)?))?
            };
            let mut d = doc(&v);
            if op != "get" {
                d["currentVersion"] = v["currentVersion"].clone();
                d["current"] = v["isCurrent"].clone()
            }
            if let Some(f) = a.get("out") {
                std::fs::write(f, text(&v, "content"))?;
                d["file"] = json!(std::path::absolute(f)?)
            } else {
                d["content"] = json!(text(&v, "content"))
            }
            Ok(d)
        }
        "list" | "organize" => {
            let raw = api.get(DOC)?;
            let mut list = vec![];
            for v in items(&raw, "artifacts") {
                let mut d = doc(v);
                if op == "organize" {
                    d["workspace"] = json!(v["workspaceId"].as_str().unwrap_or("inbox"))
                }
                list.push(d)
            }
            let mut out = json!({"documents":list});
            if op == "organize" {
                out["workspaces"] = json!(workspaces(api)?);
                out["instructions"] = json!(include_str!("organize.txt").trim())
            }
            Ok(out)
        }
        "workspaces list" => Ok(json!({"workspaces":workspaces(api)?})),
        "workspaces create" => {
            let v=api.call("POST",WS,json!({"name":a.arg(0)?,"description":a.get("description").ok_or_else(||invalid("Missing description"))?}))?;
            let mut w = pick(&v, "id name description");
            w["count"] = json!(v["count"].as_u64().unwrap_or(0));
            Ok(w)
        }
        "move" => {
            let key = id(a.arg(0)?)?;
            let name = a.arg(1)?.trim();
            if name.is_empty() {
                return Err(invalid("A workspace is required"));
            }
            let ws = workspaces(api)?;
            let w = ws
                .iter()
                .find(|w| w["id"] == name)
                .or_else(|| {
                    ws.iter()
                        .find(|w| text(w, "name").trim().to_lowercase() == name.to_lowercase())
                })
                .ok_or_else(|| Error("NOT_FOUND", format!("No workspace called {name}")))?;
            api.call(
                "PUT",
                &format!("{DOC}/{key}/workspace"),
                json!({"workspaceId":w["id"]}),
            )?;
            Ok(json!({"id":key,"workspace":w["id"]}))
        }
        "delete" => {
            if !a.has("confirm") {
                return Err(invalid("Deleting a document requires --confirm"));
            }
            let key = id(a.arg(0)?)?;
            api.call("DELETE", &format!("{DOC}/{key}?confirm=true"), Value::Null)?;
            Ok(json!({"id":key,"deleted":true}))
        }
        "versions" | "versions list" | "canvas versions" | "canvas versions list" | "views" => {
            social::history(api, a, op)
        }
        _ if op.starts_with("canvas ") => canvas::execute(api, a, &op[7..]),
        _ => social::execute(api, a, op),
    }
}
pub fn run(ctx: &Context) -> Result<()> {
    let v = execute(ctx, &Api::from(ctx.credentials)?)?;
    if !ctx.args.has("json") && v.get("updated").is_some() && v.get("title").is_some() {
        println!(
            "{} ({}, version {})",
            text(&v, "title"),
            text(&v, "type"),
            v["version"]
        );
        if !text(&v, "description").is_empty() {
            println!("  {}", text(&v, "description"))
        }
        println!(
            "  ID: {}\n  URL: {}\n  Updated: {}",
            text(&v, "id"),
            text(&v, "url"),
            text(&v, "updated")
        );
        if v.get("file").is_some() {
            println!("  Written to: {}", text(&v, "file"))
        } else if v.get("content").is_some() {
            println!("---\n{}", text(&v, "content"))
        }
    } else {
        println!("{v:#}")
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use tiny_http::{Response, Server};
    #[test]
    fn kite_versioned_writes() {
        let server = Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.server_addr());
        let worker = std::thread::spawn(move || {
            for (method, path, status, response, expected) in [
                (
                    "GET",
                    "/api/artifacts/by-slug/link",
                    200,
                    json!({"id":"art_A","content":"fixture","updatedAt":"now"}),
                    Value::Null,
                ),
                (
                    "GET",
                    "/api/artifacts/art_A/versions",
                    200,
                    json!({"versions":[{"version":4,"isCurrent":true}]}),
                    Value::Null,
                ),
                (
                    "POST",
                    "/api/artifacts/art_A/sharing/people",
                    201,
                    json!({"artifactId":"art_A"}),
                    json!({"email":"a@example.test"}),
                ),
                (
                    "POST",
                    "/api/artifacts/art_A/comments",
                    201,
                    json!({"comments":[]}),
                    json!({"body":"hello","position":{"headingId":"test","snippet":"a passage"}}),
                ),
                (
                    "GET",
                    "/api/artifacts/art_A/canvas/outline?depth=1",
                    200,
                    json!({"version":4}),
                    Value::Null,
                ),
                (
                    "POST",
                    "/api/artifacts/art_A/canvas/ops",
                    200,
                    json!({"version":4}),
                    json!({"baseVersion":4,"ops":[{"op":"move","id":"n","x":-1,"y":2}],"dryRun":true}),
                ),
                (
                    "POST",
                    "/api/artifacts/art_A/canvas/ops",
                    409,
                    json!({}),
                    json!({"baseVersion":3,"ops":[{"op":"delete","id":"n"}]}),
                ),
                (
                    "GET",
                    "/api/artifacts/art_A",
                    200,
                    json!({"version":5}),
                    Value::Null,
                ),
                (
                    "PUT",
                    "/api/artifacts/art_A",
                    409,
                    json!({}),
                    json!({"baseVersion":5,"type":"markdown","content":"content"}),
                ),
            ] {
                let mut req = server
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap()
                    .unwrap();
                assert_eq!(req.url(), path);
                assert_eq!(req.method().as_str(), method);
                assert!(
                    req.headers().iter().any(|h| h.field.equiv("Authorization")
                        && h.value.as_str() == "Bearer synthetic")
                );
                if !expected.is_null() {
                    assert_eq!(
                        serde_json::from_reader::<_, Value>(req.as_reader()).unwrap(),
                        expected
                    )
                }
                req.respond(Response::from_string(response.to_string()).with_status_code(status))
                    .unwrap();
            }
            assert!(
                server
                    .recv_timeout(Duration::from_millis(100))
                    .unwrap()
                    .is_none()
            )
        });
        let catalog = crate::catalog::load();
        let api = Api {
            base: &base,
            token: "synthetic",
        };
        let run = |s: &str, ro: bool| {
            let a = Args::parse(&catalog, &s.split_whitespace().collect::<Vec<_>>())?;
            execute(
                &Context {
                    args: &a,
                    service: "kite",
                    profile: "demo",
                    read_only: ro,
                    credentials: &Value::Null,
                },
                &api,
            )
        };
        assert_eq!(
            run("kite get https://host/a/link?foo=1", true).unwrap()["content"],
            "fixture"
        );
        assert_eq!(
            run("kite versions art_A", true).unwrap()["versions"][0]["current"],
            true
        );
        assert_eq!(
            run("kite share add art_A a@example.test", false).unwrap()["notified"],
            true
        );
        let a = Args::parse(
            &catalog,
            &[
                "kite",
                "comments",
                "add",
                "art_A",
                "--body",
                "hello",
                "--heading",
                "test",
                "--snippet",
                "a passage",
            ],
        )
        .unwrap();
        execute(
            &Context {
                args: &a,
                service: "kite",
                profile: "demo",
                read_only: false,
                credentials: &Value::Null,
            },
            &api,
        )
        .unwrap();
        assert_eq!(
            run("kite canvas move art_A n -1 2 --dry-run", false).unwrap()["dryRun"],
            true
        );
        assert_eq!(
            run("kite canvas delete art_A n --base-version 3", false)
                .unwrap_err()
                .0,
            "API_ERROR"
        );
        std::fs::write("/tmp/fixture-kite.md", "content").unwrap();
        assert_eq!(
            run("kite publish /tmp/fixture-kite.md --id art_A", false)
                .unwrap_err()
                .0,
            "API_ERROR"
        );
        assert_eq!(
            run("kite delete art_A --confirm", true).unwrap_err().0,
            "PERMISSION_DENIED"
        );
        assert_eq!(
            run("kite delete art_A", false).unwrap_err().0,
            "INVALID_PARAMS"
        );
        assert!(run("kite canvas ops art_A --ops []", false).is_err());
        worker.join().unwrap()
    }
}
