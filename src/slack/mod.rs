use crate::{
    cli::*,
    google::{items, text},
    plugins::Context,
    profiles,
};
use serde_json::{Value, json};
use std::time::Duration;
mod decode;
mod errors;
mod send;
mod setup;
pub(crate) fn prepare(a: &mut Args) -> Result<()> {
    match a.path.get(1).map(String::as_str) {
        Some("send") => send::prepare(a),
        Some("canvases") => canvases::prepare(a),
        _ => Ok(()),
    }
}
pub use setup::setup;
mod canvases;
mod channels;
mod markdown;
mod messages;
// Only the test binary can redirect fixture requests to loopback.
pub(crate) fn endpoint(url: &str) -> String {
    #[cfg(test)]
    if let Ok(origin) = std::env::var("SLACK_FIXTURE") {
        assert!(origin.starts_with("http://127.0.0.1:"));
        if let Some(tail) = url.strip_prefix("https://slack.com/") {
            return format!("{origin}/{tail}");
        }
        if let Some(tail) = url.strip_prefix("https://files.slack.com/") {
            if let Ok(files) = std::env::var("SLACK_FILES_FIXTURE") {
                assert!(files.starts_with("http://127.0.0.1:"));
                return format!("{files}/{tail}");
            }
            return format!("{origin}/storage/{tail}");
        }
        if let Some(tail) = url.strip_prefix("https://cdn.example.test/") {
            let cdn = std::env::var("SLACK_CDN_FIXTURE").unwrap();
            assert!(cdn.starts_with("http://127.0.0.1:"));
            return format!("{cdn}/{tail}");
        }
        if url.starts_with("https://hooks.slack.com/") {
            return format!("{origin}/webhook");
        }
    }
    url.to_string()
}
const BASE: &str = "https://slack.com/api";
enum Auth<'a> {
    User(std::borrow::Cow<'a, str>),
    Webhook(&'a str),
    Unknown,
}
impl<'a> Auth<'a> {
    fn from_profile(c: &'a Value) -> Self {
        if c["type"] == "token" {
            Self::User(js_field_ref(c, "token"))
        } else if c["type"] == "webhook" {
            Self::Webhook(text(c, "webhookUrl"))
        } else {
            Self::Unknown
        }
    }
}

struct Api<'a> {
    base: &'a str,
    auth: Auth<'a>,
    agent: ureq::Agent,
}
impl<'a> Api<'a> {
    fn new(base: &'a str, auth: Auth<'a>) -> Self {
        Self {
            base,
            auth,
            agent: crate::services::http_agent(Duration::from_secs(30)),
        }
    }
    // Resolve the credential at the boundary with Slack, after local input
    // validation. A webhook URL must never become a bearer credential.
    fn token(&self) -> Result<&str> {
        match &self.auth {
            Auth::User(token) => Ok(token),
            Auth::Webhook(_) | Auth::Unknown => Err(invalid(
                "This Slack profile is a webhook, which can only send messages\nSuggestion: Add a profile with a user token: agentio slack profile add",
            )),
        }
    }

    // POSTs carry form data. A redirect can switch to a GET and strip
    // authorization, so resolve both per hop for files and Web API calls.
    fn request(
        &self,
        target: &str,
        token: Option<&str>,
        form: Option<&str>,
        timeout: Duration,
    ) -> std::result::Result<ureq::http::Response<ureq::Body>, ureq::Error> {
        const FORM: &str = "application/x-www-form-urlencoded";
        let url = endpoint(target);
        let auth = token.map(|t| format!("Bearer {t}"));
        if let Some(value) = auth.as_deref().filter(|s| !s.is_ascii()) {
            let bytes = crate::services::fetch_header(value)
                .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
            let mut request = hyper::Request::builder()
                .uri(url)
                .header("Authorization", bytes.as_ref());
            if form.is_some() {
                request = request.method("POST").header("Content-Type", FORM);
            }
            return crate::services::byte_auth::send(request, form, Some(timeout));
        }
        if let Some(body) = form {
            let mut request = self.agent.post(url).header("Content-Type", FORM);
            if let Some(auth) = auth {
                request = request.header("Authorization", auth);
            }
            request
                .config()
                .timeout_global(Some(timeout))
                .build()
                .send(body.as_bytes())
        } else {
            let mut request = self.agent.get(url);
            if let Some(auth) = auth {
                request = request.header("Authorization", auth);
            }
            request.config().timeout_global(Some(timeout)).build().call()
        }
    }

    fn auth_test(&self, fields: crate::services::fields::Fields) -> Result<Value> {
        self.call_selected("auth.test", json!({}), Some(fields))
    }

    fn call(&self, method: &str, params: Value) -> Result<Value> {
        self.call_selected(method, params, decode::read_fields(method))
    }

    fn call_selected(
        &self,
        method: &str,
        params: Value,
        selection: Option<crate::services::fields::Fields>,
    ) -> Result<Value> {
        let token = self.token()?;
        let mut form = url::form_urlencoded::Serializer::new(String::new());
        let mut fields: Vec<_> = params
            .as_object()
            .ok_or_else(|| invalid("Invalid Slack parameters"))?
            .iter()
            .collect();
        // URLSearchParams enumerates indexed keys before ordinary fields.
        fields.sort_by_key(|(key, _)| js_index(key));
        for (k, v) in fields {
            if !v.is_null() {
                form.append_pair(
                    k,
                    &v.as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| v.to_string()),
                );
            }
        }
        let body = form.finish();
        let url = format!("{}/{method}", self.base);
        let offline = || {
            Error(
                "NETWORK_ERROR",
                format!("Cannot reach Slack ({method})\nSuggestion: Check your network connection"),
            )
        };
        for attempt in 0..=3 {
            let mut r = crate::services::follow_redirects(
                "POST",
                &url,
                Duration::from_secs(30),
                crate::services::FETCH_REDIRECT_LIMIT,
                |verb, target, authorized, remaining| {
                    self.request(
                        target,
                        authorized.then_some(token),
                        (verb == "POST").then_some(body.as_str()),
                        remaining,
                    )
                    .map_err(|_| offline())
                },
            )
            .map_err(|_| offline())?;
            let status = r.status().as_u16();
            if status == 429 {
                if attempt == 3 {
                    break;
                }
                let delay = r
                    .headers()
                    .get("retry-after")
                    .and_then(|v| numeric_option(v.to_str().ok()?))
                    .filter(|v| v.is_finite() && *v > 0.)
                    .unwrap_or(1.)
                    .min(60.);
                std::thread::sleep(Duration::from_secs_f64(delay));
                continue;
            }
            let not_json = || {
                Error(
                    crate::services::http_code(status),
                    format!("Slack answered {method} with HTTP {status}, not JSON"),
                )
            };
            let data =
                decode::response(r.body_mut(), method, status, selection).ok_or_else(not_json)?;
            if data["ok"] == true {
                return Ok(data);
            }
            let mut error = errors::response(method, &data);
            if !token.is_empty() {
                error.1 = error.1.replace(token, "[token]")
            }
            return Err(error);
        }
        Err(Error(
            "RATE_LIMITED",
            format!(
                "Slack rate limit reached on {method}\nSuggestion: Wait a minute and try again"
            ),
        ))
    }
    fn pages(&self, method: &str, key: &str, params: Value) -> Result<Vec<Value>> {
        self.collect_pages(method, params, |data, rows| {
            let page =
                match method {
                    "users.list" => decode::List::Users.read(&data[key])?,
                    "users.conversations" => decode::List::Conversations.read(&data[key])?,
                    // Membership is spread into a list before invites and removals.
                    // Treating an invalid page as empty can trigger a wrong invite.
                    "conversations.members" => match &data[key] {
                        Value::Null => &[],
                        Value::Array(values) => values.as_slice(),
                        Value::String(s) => {
                            rows.extend(s.chars().map(|c| Value::String(c.to_string())));
                            return Ok(());
                        }
                        _ => return Err(Error(
                            "UNKNOWN_ERROR",
                            "Spread syntax requires ...iterable[Symbol.iterator] to be a function"
                                .into(),
                        )),
                    },
                    _ => items(data, key),
                };
            rows.extend_from_slice(page);
            Ok(())
        })
    }
    // Decode before following the cursor so an invalid page cannot be
    // silently skipped or trigger further provider requests.
    fn collect_pages(
        &self,
        method: &str,
        mut params: Value,
        mut decode: impl FnMut(&Value, &mut Vec<Value>) -> Result<()>,
    ) -> Result<Vec<Value>> {
        let mut rows = vec![];
        let mut pages = std::collections::HashMap::new();
        params["limit"] = 200.into();
        loop {
            let data = self.call(method, params.clone())?;
            let start = rows.len();
            decode(&data, &mut rows)?;
            let next = &data["response_metadata"]["next_cursor"];
            if !js_truthy(next) {
                return Ok(rows);
            }
            // Slack can advance the result set without changing its cursor.
            // Compare slices already kept for the caller so a stuck provider
            // cannot loop indefinitely on an identical page.
            let cursor = js_label(next);
            if let Some(previous) = pages.insert(cursor.clone(), start..rows.len())
                && rows[previous] == rows[start..]
            {
                return Err(config("Repeated Slack cursor"));
            }
            params["cursor"] = cursor.into()
        }
    }
}
mod download;
fn ident(id: &str, prefixes: &str) -> bool {
    id.len() >= 3
        && prefixes.as_bytes().contains(&id.as_bytes()[0])
        && id
            .bytes()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
}
pub fn run(ctx: &Context) -> Result<()> {
    execute(ctx, &Api::new(BASE, Auth::from_profile(ctx.credentials)))
}
fn execute(ctx: &Context, api: &Api) -> Result<()> {
    let op = ctx.op();
    let operation = match op.as_str() {
        "send" => Some("send message".to_string()),
        "channels invite" => Some("invite to a channel".into()),
        "channels uninvite" => Some("uninvite from a channel".into()),
        "channels set" => Some("change a channel".into()),
        "canvases set" => Some("change a canvas".into()),
        "channels create" | "channels archive" | "channels unarchive" | "channels leave" => {
            Some(format!("{} a channel", ctx.args.path[2]))
        }
        "canvases create" | "canvases rename" | "canvases share" | "canvases unshare"
        | "canvases delete" => Some(format!("{} a canvas", ctx.args.path[2])),
        _ => None,
    };
    if let Some(action) = operation {
        ctx.writable(&action)?
    }
    match ctx.args.path[1].as_str() {
        "send" => send::run(ctx, api),
        "users" | "channels" => channels::run(ctx, api),
        "canvases" => canvases::run(ctx, api),
        _ => messages::run(ctx, api),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::HashMap, thread};
    use tiny_http::{Response, Server};
    fn exercise(argv: &[&str], steps: Vec<(&'static str, Value, Value)>) {
        let s = Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", s.server_addr());
        let worker = thread::spawn(move || {
            for (method, params, reply) in steps {
                let mut req = s.recv_timeout(Duration::from_secs(3)).unwrap().unwrap();
                assert_eq!(req.url(), format!("/{method}"));
                assert!(req.headers().iter().any(
                    |h| h.field.equiv("Authorization") && h.value.as_str() == "Bearer fixture"
                ));
                let mut raw = String::new();
                req.as_reader().read_to_string(&mut raw).unwrap();
                let fields = url::form_urlencoded::parse(raw.as_bytes())
                    .into_owned()
                    .collect::<HashMap<_, _>>();
                for (k, v) in params.as_object().unwrap() {
                    assert_eq!(fields.get(k).map(String::as_str), v.as_str())
                }
                req.respond(Response::from_string(reply.to_string()))
                    .unwrap()
            }
        });
        let args = Args::parse(&crate::catalog::load(), argv).unwrap();
        let ctx = Context {
            remote: false,
            args: &args,
            service: "slack",
            profile: "demo",
            credentials: &json!({"type":"token","token":"fixture"}),
            read_only: false,
        };
        execute(&ctx, &Api::new(&base, Auth::User("fixture".into()))).unwrap();
        worker.join().unwrap();
    }
    #[test]
    fn cursor_and_dm() {
        exercise(
            &["slack", "users", "list", "--json"],
            vec![
                (
                    "users.list",
                    json!({"limit":"200"}),
                    json!({"ok":true,"members":[],"response_metadata":{"next_cursor":"page2"}}),
                ),
                (
                    "users.list",
                    json!({"cursor":"page2"}),
                    json!({"ok":true,"members":[{"id":"U01","name":"me"}]}),
                ),
            ],
        );
        exercise(
            &["slack", "send", "test", "--channel", "U01"],
            vec![
                (
                    "users.info",
                    json!({"user":"U01"}),
                    json!({"ok":true,"user":{"id":"U01","name":"demo"}}),
                ),
                (
                    "conversations.open",
                    json!({"users":"U01"}),
                    json!({"ok":true,"channel":{"id":"D01"}}),
                ),
                (
                    "chat.postMessage",
                    json!({"channel":"D01","text":"test"}),
                    json!({"ok":true,"channel":"D01","ts":"123.45"}),
                ),
            ],
        );
    }
    #[test]
    fn canvas_bulk_owners() {
        exercise(
            &["slack", "canvases", "list", "--json"],
            vec![
                (
                    "files.list",
                    json!({"types":"canvas","page":"1"}),
                    json!({"ok":true,"paging":{"pages":2},"files":[{"filetype":"quip","user":"U01","updated":1},{"filetype":"quip","user":"U02","updated":5}]}),
                ),
                (
                    "files.list",
                    json!({"types":"canvas","page":"2"}),
                    json!({"ok":true,"files":[{"filetype":"quip","user":"U03","updated":3}]}),
                ),
                (
                    "users.list",
                    json!({}),
                    json!({"ok":true,"members":[{"id":"U01","name":"one","deleted":true},{"id":"U02","profile":{"display_name":"Two"}}]}),
                ),
            ],
        );
    }
    #[test]
    fn channel_and_canvas() {
        exercise(
            &[
                "slack",
                "channels",
                "create",
                "eng",
                "--private",
                "--topic",
                "Builds",
            ],
            vec![
                (
                    "conversations.create",
                    json!({"name":"eng","is_private":"true"}),
                    json!({"ok":true,"channel":{"name":"eng","id":"C01","is_private":true}}),
                ),
                (
                    "conversations.setTopic",
                    json!({"channel":"C01","topic":"Builds"}),
                    json!({"ok":true}),
                ),
            ],
        );
        exercise(
            &["slack", "canvases", "rename", "F000001", "Runbook"],
            vec![
                (
                    "canvases.edit",
                    json!({"canvas_id":"F000001","changes":r#"[{"operation":"rename","title_content":{"type":"markdown","markdown":"Runbook"}}]"#}),
                    json!({"ok":true}),
                ),
                (
                    "files.info",
                    json!({"file":"F000001"}),
                    json!({"ok":true,"file":{"id":"F000001","title":"Runbook","filetype":"quip"}}),
                ),
            ],
        );
    }
}

pub fn validate(_: &str, c: &Value) -> Result<String> {
    if c["type"] != "token" {
        return Ok(if js_truthy(&c["channelName"]) {
            format!("#{}", js_label(&c["channelName"]))
        } else {
            "webhook".into()
        });
    }
    let v = Api::new(BASE, Auth::from_profile(c)).auth_test(decode::STATUS)?;
    Ok(format!(
        "{} @ {}",
        js_field(&v, "user"),
        js_field(&v, "team")
    ))
}

#[test]
#[ignore = "subprocess entry point for tests/slack.ts"]
fn fixture() {
    let args: Vec<String> = serde_json::from_str(&std::env::var("SLACK_CASE").unwrap()).unwrap();
    assert_eq!(args[0], "slack");
    println!("BEGIN OUTPUT");
    crate::cli_main(&args.iter().map(String::as_str).collect::<Vec<_>>());
    std::process::exit(0)
}

#[test]
#[ignore = "requires the pinned Bun reference in Docker"]
fn compare_bun_workspace_hubs() {
    assert!(
        std::process::Command::new("bun")
            .args(["tests/slack.ts", "--hubs"])
            .env("RUST_TEST_BIN", std::env::current_exe().unwrap())
            .status()
            .unwrap()
            .success()
    )
}

#[test]
#[ignore = "requires the pinned Bun reference in Docker"]
fn compare_bun_slack() {
    assert!(
        std::process::Command::new("bun")
            .arg("tests/slack.ts")
            .env("RUST_TEST_BIN", std::env::current_exe().unwrap())
            .status()
            .unwrap()
            .success()
    )
}
