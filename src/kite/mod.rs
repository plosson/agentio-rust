use crate::{
    cli::*,
    google::{items, text},
    plugins::Context,
    profiles, services,
    services::encode_component as enc,
};
use serde_json::{Value, json};
use std::time::{Duration, Instant};
mod canvas;
mod display;
mod http;
mod input;
pub use input::prepare;
mod social;
const DOC: &str = "/api/artifacts";
const WS: &str = "/api/workspaces";
fn query(path: &str, pairs: &[(&str, String)]) -> String {
    if pairs.is_empty() {
        return path.to_owned();
    }
    let query = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(pairs.iter().map(|(k, v)| (*k, v)))
        .finish();
    format!("{path}?{query}")
}
struct Api<'a> {
    base: &'a str,
    // Only device sign-in is anonymous. A stored empty token is still a bearer request.
    token: Option<std::borrow::Cow<'a, str>>,
}
impl<'a> Api<'a> {
    fn from(c: &'a Value) -> Result<Self> {
        let base = services::profile_base(c, "kite")?;
        crate::keys::origin(base)?;
        Ok(Self {
            base,
            token: Some(js_field_ref(c, "token")),
        })
    }
    fn token(&self) -> &str {
        self.token.as_deref().unwrap_or_default()
    }
    fn call(&self, m: &str, p: &str, b: Value) -> Result<Value> {
        Ok(self.checked(m, p, b)?.data)
    }
    fn get(&self, p: &str) -> Result<Value> {
        self.call("GET", p, Value::Null)
    }
    fn id(&self, s: &str) -> Result<String> {
        if s.trim_matches(js_space).starts_with("art_") {
            return id(s);
        }
        let raw = self.get(&reference(s)?)?;
        require_record(
            &raw,
            r#"(await this.request("GET", `/api/artifacts/by-slug/${enc(ref.slug)}`)).id"#,
        )?;
        id(text(&raw, "id"))
    }
}
pub fn validate(_: &str, c: &Value) -> Result<Option<Value>> {
    let base = services::profile_base(c, "kite")?;
    crate::keys::origin(base).map_err(|_| Error("UNKNOWN_ERROR", "Invalid URL".into()))?;
    let me = Api {
        base,
        token: Some(js_field_ref(c, "token")),
    }
    .get("/api/auth/me")
    .map_err(|e| {
        if e.0 == "AUTH_EXPIRED" {
            Error(e.0, e.1.replace("\nSuggestion: ", ". "))
        } else {
            e
        }
    })?;
    require_record(&me, "(await this.me()).email")?;
    Ok(me.get("email").cloned())
}
pub fn renew(a: &Args, id: &str, c: &Value) -> Result<Value> {
    let url = text(c, "baseUrl");
    if url.is_empty() {
        return Err(config(format!(
            "Kite profile \"{id}\" has no URL\nSuggestion: Run: agentio kite profile add --profile {id} --url <url>"
        )));
    }
    eprintln!("\nRe-authenticating kite / {id}...");
    let next = signin(a, url)?;
    eprintln!("  Done ({})", interpolate_field(&next, "email")?);
    Ok(next)
}
pub fn setup(a: &Args) -> Result<profiles::SetupResult> {
    let url = match a.get("url") {
        Some(input) => server_url(input, "Kite", "https://kite.example.com")?,
        None => setup::ask(
            &json!({"label":"Kite server URL","kind":"url","help":"For example https://kite.example.com"}),
        )?,
    };
    let c = signin(a, &url)?;
    let parsed = url::Url::parse(text(&c, "baseUrl")).map_err(|_| invalid("Invalid Kite URL"))?;
    let host = &parsed[url::Position::BeforeHost..url::Position::AfterPort];
    let info = format!("Signed in to {host} as {}", interpolate_field(&c, "email")?);
    Ok(profiles::SetupResult::from_suggestion(
        c.get("email").cloned(),
        c,
        Some(&info),
    ))
}
fn signin(a: &Args, url: &str) -> Result<Value> {
    // Setup has normalized the URL. Renewal keeps the owner's stored URL
    // intact while the client strips trailing slashes for requests.
    let base = url.trim_end_matches('/');
    let origin = url::Url::parse(base)
        .map_err(|_| invalid("Invalid Kite URL"))?
        .origin();
    let api = Api { base, token: None };
    let host = crate::cli::hostname();
    let label = format!("agentio on {host}")
        .chars()
        .take(80)
        .collect::<String>();
    let challenge = api.raw("POST", "/api/auth/device", json!({"label":label}))?;
    if challenge.status != 200 {
        return Err(api.error(&challenge));
    }
    let start = challenge.data;
    let verify = text(&start, "verificationUrl");
    if text(&start, "deviceCode").is_empty()
        || text(&start, "userCode").is_empty()
        || !start["expiresInSeconds"].is_number()
        || !start["verificationUrl"].is_string()
    {
        return Err(Error("API_ERROR","Kite answered the sign-in request with something unexpected\nSuggestion: Check that the profile URL points at a Kite server".into()));
    }
    if !url::Url::parse(verify)
        .is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.origin() == origin)
    {
        return Err(Error(
            "API_ERROR",
            format!(
                "Kite sent a sign-in page on another site ({verify}); refusing to open it\nSuggestion: Check the profile URL"
            ),
        ));
    }
    if a.has("json") {
        streams::progress(
            &json!({"v":1,"event":"code","userCode":start["userCode"],"verificationUrl":verify,"expiresIn":start["expiresInSeconds"]}),
        )?;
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
    let seconds = |value: f64| Duration::try_from_secs_f64(value).unwrap_or(Duration::MAX);
    let limit = seconds(
        start["expiresInSeconds"]
            .as_f64()
            .unwrap_or_default()
            .max(0.0),
    );
    check_interpolation(&start["intervalSeconds"])?;
    let interval = start
        .get("intervalSeconds")
        .filter(|value| !value.is_null())
        .map(|value| numeric_value(value).unwrap_or(f64::NAN))
        .unwrap_or(2.0);
    // Math.max propagates NaN. Convert to a timer delay only after applying
    // any rate-limit backoff, as Bun does on each call to setTimeout.
    let mut delay_ms = if interval < 1.0 { 1.0 } else { interval } * 1000.0;
    let mut failures = 0;
    let expired = || {
        Error("AUTH_FAILED","The sign-in code expired before it was approved.\nSuggestion: Run agentio kite profile add again.".into())
    };
    loop {
        std::thread::sleep(services::timer_delay(delay_ms));
        if start_time.elapsed() > limit {
            return Err(expired());
        }
        let res = match api.raw(
            "POST",
            "/api/auth/device/token",
            json!({"deviceCode":start["deviceCode"]}),
        ) {
            Err(_) if failures < 3 => {
                failures += 1;
                continue;
            }
            Err(e) => return Err(e),
            Ok(r) if r.status >= 500 && failures < 3 => {
                failures += 1;
                continue;
            }
            Ok(r) => r,
        };
        failures = 0;
        let v = &res.data;
        match (res.status, text(v, "state")) {
            (202, "pending") => continue,
            (429, _) => delay_ms *= 2.0,
            (200, "approved") => {
                if text(v, "token").is_empty() {
                    return Err(Error(
                        "API_ERROR",
                        "Kite approved the sign-in but sent no token\nSuggestion: Run agentio kite profile add again.".into(),
                    ));
                }
                let mut credentials = json!({
                    "baseUrl":url, "token":v["token"], "expiresAt":text(v,"expiresAt")
                });
                let me = Api::from(&credentials)?.get("/api/auth/me")?;
                require_record(&me, "me.email")?;
                if let Some(email) = me.get("email") {
                    credentials["email"] = email.clone();
                }
                return Ok(credentials);
            }
            (403, "denied") => return Err(Error(
                "AUTH_FAILED", "Sign-in was refused in the browser.".into(),
            )),
            (410, "expired") => return Err(expired()),
            (401, _) => return Err(Error(
                "AUTH_FAILED",
                "Kite no longer knows this sign-in code; it may have been used already.\nSuggestion: Run agentio kite profile add again.".into(),
            )),
            _ => return Err(api.error(&res)),
        }
    }
}
fn id(input: &str) -> Result<String> {
    let s = input.trim_matches(js_space);
    if s.len() > 4
        && s.starts_with("art_")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
    {
        Ok(s.into())
    } else {
        Err(invalid(format!(
            "Expected a document id (art_…), got: {input}\nSuggestion: Run: agentio kite get <link> --json to learn its id"
        )))
    }
}
fn reference(input: &str) -> Result<String> {
    let s = input.trim_matches(js_space);
    if s.starts_with("art_") {
        return Ok(format!("{DOC}/{}", enc(s)));
    }
    let slug = match s.rsplit_once("/a/") {
        Some((_, tail)) => tail.split(['?', '#']).next().unwrap_or_default(),
        None if !s.contains([':', '?', '#']) => s,
        _ => "",
    }
    .trim_end_matches('/');
    if matches!(slug, "" | "." | "..") || slug.contains('/') {
        return Err(invalid(format!(
            "Not a Kite document id or link: {input}\nSuggestion: Pass an id (art_…) or a link like https://kite.example.com/a/<slug>"
        )));
    }
    Ok(format!("{DOC}/by-slug/{}", enc(slug)))
}
fn pick(v: &Value, keys: &str) -> Value {
    let mut out = json!({});
    fields(&mut out, v, keys);
    out
}
// Keep the plugin's field order and omit absent properties in JSON.
// A source:target pair renames a response field for the CLI.
fn fields(out: &mut Value, v: &Value, keys: &str) {
    for k in keys.split_whitespace() {
        let (source, name) = k.split_once(':').unwrap_or((k, k));
        if let Some(value) = v.get(source) {
            out[name] = value.clone();
        }
    }
}
// Kite treats non-JSON responses as null. Lists allow this, but a
// successful command that promises a record must not fabricate one.
fn require_record(v: &Value, field: &str) -> Result<()> {
    if v.is_null() {
        return Err(Error(
            "UNKNOWN_ERROR",
            format!("null is not an object (evaluating '{field}')"),
        ));
    }
    Ok(())
}
fn doc(v: &Value) -> Result<Value> {
    require_record(v, "raw.id")?;
    let mut d = pick(v, "id url title");
    for k in ["description", "summary", "summaryVersion"] {
        d[k] = v[k].clone()
    }
    for (field, key) in [
        ("type", "type"),
        ("version", "version"),
        ("updatedAt", "updated"),
    ] {
        if let Some(value) = v.get(field) {
            d[key] = value.clone()
        }
    }
    Ok(d)
}
fn description(a: &Args) -> Result<Value> {
    let mut b = json!({});
    for k in ["description", "summary", "title"] {
        if let Some(s) = a.get(k) {
            if k == "title" && s.trim_matches(js_space).is_empty() {
                return Err(invalid(
                    "The title is empty\nSuggestion: Leave out --title to keep the current one",
                ));
            }
            b[k] = json!(s)
        }
    }
    Ok(b)
}
fn number(s: &str) -> Result<u64> {
    let value = s.trim_matches(js_space);
    value.parse::<u64>()
        .ok()
        .filter(|v| value.bytes().all(|b|b.is_ascii_digit())&&(1..=9007199254740991).contains(v))
        .ok_or_else(|| invalid(format!("Not a version number: \"{s}\"\nSuggestion: Use a whole number from 1 up; see: agentio kite versions <id>")))
}
// A missing collection defaults to an empty list. A present non-array
// is a provider error, even when the response had a successful status.
fn collection<'a>(value: &'a Value, source: &str, callback: &str) -> Result<&'a [Value]> {
    match value {
        Value::Array(rows) => Ok(rows),
        Value::Null => Ok(&[]),
        _ => Err(Error(
            "UNKNOWN_ERROR",
            format!(
                "{source}.map is not a function. (In '{source}.map({callback})', '{source}.map' is undefined)"
            ),
        )),
    }
}

fn workspaces(api: &Api) -> Result<Vec<Value>> {
    let raw = api.get(WS)?;
    collection(
        &raw["workspaces"],
        r#"((await this.request("GET", "/api/workspaces"))?.workspaces ?? [])"#,
        "toWorkspace",
    )?
    .iter()
    .map(|w| {
        require_record(w, "raw.id")?;
        Ok(pick(w, "id name description count"))
    })
    .collect()
}

fn resolve_workspace<'a>(spaces: &'a [Value], wanted: &str) -> Result<&'a Value> {
    let name = wanted.trim_matches(js_space);
    if name.is_empty() {
        return Err(invalid(
            "A workspace is required\nSuggestion: Pass a workspace name or id, or inbox",
        ));
    }
    if let Some(w) = spaces.iter().find(|w| w["id"] == name) {
        return Ok(w);
    }
    let key = name.to_lowercase();
    for w in spaces {
        let Some(label) = w["name"].as_str() else {
            let msg = if w["name"].is_null() {
                format!(
                    "{} is not an object (evaluating 'w.name.trim')",
                    js_field(w, "name")
                )
            } else {
                "w.name.trim is not a function. (In 'w.name.trim()', 'w.name.trim' is undefined)"
                    .into()
            };
            return Err(Error("UNKNOWN_ERROR", msg));
        };
        if label.trim_matches(js_space).to_lowercase() == key {
            return Ok(w);
        }
    }
    let names = spaces
        .iter()
        .map(|w| text(w, "name"))
        .collect::<Vec<_>>()
        .join(", ");
    let hint = if names.is_empty() {
        "Run: agentio kite workspaces list".to_owned()
    } else {
        format!("Choose one of: {names}")
    };
    Err(Error(
        "NOT_FOUND",
        format!("No workspace called \"{wanted}\"\nSuggestion: {hint}"),
    ))
}

fn documents(raw: &Value, organize: bool) -> Result<Vec<Value>> {
    let (source, callback) = if organize {
        (
            "(listing?.artifacts ?? [])",
            r#"(raw) => ({ ...toDocument(raw), workspace: raw.workspaceId ?? "inbox" })"#,
        )
    } else {
        (
            r#"((await this.request("GET", "/api/artifacts"))?.artifacts ?? [])"#,
            "toDocument",
        )
    };
    collection(&raw["artifacts"], source, callback)?
        .iter()
        .map(|v| {
            let mut d = doc(v)?;
            if organize {
                d["workspace"] = if v["workspaceId"].is_null() {
                    "inbox".into()
                } else {
                    v["workspaceId"].clone()
                };
            }
            Ok(d)
        })
        .collect()
}

fn organize(api: &Api) -> Result<Value> {
    enum Part {
        Listing(Value),
        Workspaces(Vec<Value>),
    }
    // Like Promise.all, return the first failure without joining a stalled
    // sibling. Both requests are read-only and use the normal Kite deadline.
    let (tx, rx) = std::sync::mpsc::channel();
    for path in [DOC, WS] {
        let tx = tx.clone();
        let base = api.base.to_owned();
        let token = zeroize::Zeroizing::new(api.token().to_owned());
        std::thread::Builder::new().spawn(move || {
            let api = Api {
                base: &base,
                token: Some(token.as_str().into()),
            };
            let result = if path == DOC {
                api.get(DOC).map(Part::Listing)
            } else {
                workspaces(&api).map(Part::Workspaces)
            };
            let _ = tx.send(result);
        })?;
    }
    drop(tx);
    let mut listing = None;
    let mut spaces = None;
    for part in rx {
        match part? {
            Part::Listing(v) => listing = Some(v),
            Part::Workspaces(v) => spaces = Some(v),
        }
    }
    let (Some(raw), Some(spaces)) = (listing, spaces) else {
        return Err(config("Kite library request stopped"));
    };
    let documents = documents(&raw, true)?;
    Ok(
        json!({"workspaces":spaces,"documents":documents,"instructions":include_str!("organize.txt").trim()}),
    )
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
        let operation = match op {
            "publish" if a.has("id") => "update a document",
            "publish" => "publish a document",
            "delete" => "delete a document",
            "describe" => "describe a document",
            "move" => "move a document",
            "workspaces create" => "create a workspace",
            "canvas create" => "create a canvas",
            "canvas restore" => "restore a canvas",
            "share add" => "share a document",
            "share remove" => "unshare a document",
            "share public" => "make a document public",
            "share private" => "make a document private",
            "share expiry" => "change when sharing ends",
            "comments add" => "comment",
            "comments reply" => "reply to a comment",
            "comments resolve" => "resolve a comment thread",
            "comments reopen" => "reopen a comment thread",
            _ if op.starts_with("canvas ") => "change a canvas",
            _ => op,
        };
        ctx.writable(operation)?
    }
    match op {
        "describe" => {
            let key = id(a.arg(0)?)?;
            let body = description(a)?;
            if body == json!({}) {
                return Err(invalid(
                    "Nothing to change\nSuggestion: Pass --title, --description, --summary or --summary-file",
                ));
            }
            doc(&api.call("PATCH", &format!("{DOC}/{key}"), body)?)
        }
        "publish" => {
            let key = a.get("id").map(id).transpose()?;
            let mut b = description(a)?;
            b["type"] = a.prepared["type"].clone();
            b["content"] = a.prepared["content"].clone();
            if let Some(key) = key {
                let p = format!("{DOC}/{key}");
                let v = api.get(&p)?;
                require_record(&v, "current.version")?;
                fields(&mut b, &v, "version:baseVersion");
                doc(&api.call("PUT", &p, b)?)
            } else {
                if b["description"].is_null() || b["summary"].is_null() {
                    return Err(invalid(
                        "A new document needs a description and a summary\nSuggestion: Pass --description \"<one line>\" and --summary \"<up to 10 lines>\" (or --summary-file <file>)",
                    ));
                }
                doc(&api.call("POST", DOC, b)?)
            }
        }
        "get" | "versions get" => {
            let v = if op == "get" {
                api.get(&reference(a.arg(0)?)?)?
            } else {
                let n = number(a.arg(1)?)?;
                api.version(&api.id(a.arg(0)?)?, n)?
            };
            let mut d = doc(&v)?;
            let empty = json!("");
            let content = v.get("content").filter(|c| !c.is_null()).unwrap_or(&empty);
            if !a.has("out") {
                d["content"] = content.clone();
            }
            if op != "get" {
                fields(&mut d, &v, "currentVersion isCurrent:current")
            }
            if let Some(f) = a.get("out") {
                let path = paths::resolve(f)?;
                let cannot_write = || invalid(format!("Cannot write {f}"));
                std::fs::write(&path, content.as_str().ok_or_else(cannot_write)?)
                    .map_err(|_| cannot_write())?;
                d["file"] = json!(path)
            }
            Ok(d)
        }
        "list" => Ok(json!({"documents":documents(&api.get(DOC)?,false)?})),
        "organize" => organize(api),
        "workspaces list" => Ok(json!({"workspaces":workspaces(api)?})),
        "workspaces create" => {
            let v=api.call("POST",WS,json!({"name":a.arg(0)?,"description":a.get("description").ok_or_else(||invalid("Missing description"))?}))?;
            let mut w = pick(&v, "id name description");
            require_record(&v, "raw.count")?;
            w["count"] = if v["count"].is_null() {
                0.into()
            } else {
                v["count"].clone()
            };
            Ok(w)
        }
        "move" => {
            let key = id(a.arg(0)?)?;
            let ws = workspaces(api)?;
            let wanted = a.arg(1)?;
            let w = resolve_workspace(&ws, wanted)?;
            api.call(
                "PUT",
                &format!("{DOC}/{key}/workspace"),
                pick(w, "id:workspaceId"),
            )?;
            let mut moved = json!({"id":key});
            let field = if a.has("json") {
                "id:workspace"
            } else {
                "name:workspace"
            };
            fields(&mut moved, w, field);
            Ok(moved)
        }
        "delete" => {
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
    if ctx.args.has("json") {
        println!("{}", js_json(&v, true))
    } else {
        for line in display::render(&ctx.op(), &v) {
            println!("{line}")
        }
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
                    json!({"artifactId":"art_A","versions":[{"version":4,"isCurrent":true,"views":{"views":0,"ownerViews":0,"otherViews":0}}]}),
                    Value::Null,
                ),
                (
                    "GET",
                    "/api/artifacts/art_A/versions/2?record=false",
                    200,
                    json!({"id":"art_A","version":2,"content":"before","currentVersion":4,"isCurrent":false}),
                    Value::Null,
                ),
                (
                    "GET",
                    "/api/artifacts/art_A/versions/3?record=false",
                    200,
                    json!({"id":"art_A","type":"canvas","version":3,"content":"{\"nodes\":[],\"edges\":[]}","currentVersion":4,"isCurrent":false}),
                    Value::Null,
                ),
                (
                    "POST",
                    "/api/artifacts/art_A/sharing/people",
                    201,
                    json!({"artifactId":"art_A","people":[],"domains":[],"isPublic":false}),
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
                    json!({"version":4,"tree":[]}),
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
            token: Some("synthetic".into()),
        };
        let run = |s: &str, ro: bool| {
            let mut a = Args::parse(&catalog, &s.split_whitespace().collect::<Vec<_>>())?;
            prepare(&mut a)?;
            execute(
                &Context {
                    remote: false,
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
            run("kite versions get art_A 2", true).unwrap()["content"],
            "before"
        );
        assert_eq!(
            run("kite canvas versions get art_A 3", true).unwrap()["nodes"],
            json!([])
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
                remote: false,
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
