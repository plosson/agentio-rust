use crate::{
    cli::*,
    google::{items, opt, text},
    plugins::Context,
    profiles, services,
};
use serde_json::{Value, json};
use std::time::Duration;
mod canvases;
mod channels;
mod markdown;
mod messages;
const BASE: &str = "https://slack.com/api";
struct Api<'a> {
    base: &'a str,
    token: &'a str,
    agent: ureq::Agent,
}
impl<'a> Api<'a> {
    fn new(base: &'a str, token: &'a str) -> Self {
        Self {
            base,
            token,
            agent: ureq::Agent::config_builder()
                .max_redirects(0)
                .timeout_global(Some(Duration::from_secs(60)))
                .http_status_as_error(false)
                .build()
                .into(),
        }
    }
    fn call(&self, method: &str, params: Value) -> Result<Value> {
        let fields = params
            .as_object()
            .ok_or_else(|| invalid("Invalid Slack parameters"))?
            .iter()
            .filter(|(_, v)| !v.is_null())
            .map(|(k, v)| {
                (
                    k.to_owned(),
                    v.as_str()
                        .map(String::from)
                        .unwrap_or_else(|| v.to_string()),
                )
            })
            .collect::<Vec<_>>();
        let pairs = fields
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect::<Vec<_>>();
        for attempt in 0..=3 {
            let mut r = self
                .agent
                .post(format!("{}/{method}", self.base))
                .header("Authorization", format!("Bearer {}", self.token))
                .send_form(pairs.iter().copied())
                .map_err(|_| Error("NETWORK_ERROR", format!("Cannot reach Slack ({method})")))?;
            if r.status() == 429 {
                if attempt == 3 {
                    break;
                }
                let delay = r
                    .headers()
                    .get("retry-after")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.parse::<u64>().ok())
                    .unwrap_or(1)
                    .clamp(1, 30);
                std::thread::sleep(Duration::from_secs(delay));
                continue;
            }
            if !r.status().is_success() {
                return Err(Error(
                    "API_ERROR",
                    format!("Slack returned HTTP {}", r.status()),
                ));
            }
            let v: Value = r
                .body_mut()
                .with_config()
                .limit(32 * 1024 * 1024)
                .read_json()
                .map_err(|_| config("Invalid Slack response"))?;
            if v["ok"] == true {
                return Ok(v);
            }
            let msg = text(&v, "error");
            if matches!(
                method,
                "conversations.history" | "conversations.replies" | "search.messages"
            ) {
                match msg {
                    "thread_not_found" => {
                        return Err(Error(
                            "SLACK_GONE",
                            "The thread is gone, perhaps deleted".into(),
                        ));
                    }
                    "channel_not_found" => {
                        return Err(Error(
                            "SLACK_GONE",
                            "No channel with this id is visible to you".into(),
                        ));
                    }
                    "not_in_channel" => {
                        return Err(Error(
                            "SLACK_NOT_MEMBER",
                            "You must be a member of the channel to do this".into(),
                        ));
                    }
                    "missing_scope" => {
                        return Err(Error(
                            "SLACK_SCOPE",
                            format!(
                                "The Slack token lacks the {} scope for {method}",
                                v["needed"].as_str().unwrap_or("unknown")
                            ),
                        ));
                    }
                    _ => (),
                }
            }
            let code = match msg {
                "invalid_auth" | "not_authed" | "token_revoked" | "token_expired" => "AUTH_FAILED",
                "missing_scope" | "not_allowed_token_type" | "not_in_channel" => {
                    "PERMISSION_DENIED"
                }
                "user_not_found" | "users_not_found" | "channel_not_found" | "file_not_found" => {
                    "NOT_FOUND"
                }
                "ratelimited" => "RATE_LIMITED",
                _ => "API_ERROR",
            };
            return Err(Error(code, format!("Slack {method}: {msg}")));
        }
        Err(Error("RATE_LIMITED", "Slack rate limit reached".into()))
    }
    fn pages(&self, method: &str, key: &str, mut params: Value) -> Result<Vec<Value>> {
        let mut rows = vec![];
        let mut cursors = std::collections::HashSet::new();
        params["limit"] = 200.into();
        loop {
            let data = self.call(method, params.clone())?;
            rows.extend_from_slice(items(&data, key));
            let next = text(&data["response_metadata"], "next_cursor").trim();
            if next.is_empty() {
                return Ok(rows);
            }
            if !cursors.insert(next.to_owned()) {
                return Err(config("Repeated Slack cursor"));
            }
            params["cursor"] = next.into()
        }
    }
    fn download_response(&self, url: &str) -> Result<ureq::http::Response<ureq::Body>> {
        let uri = url
            .parse::<ureq::http::Uri>()
            .map_err(|_| invalid("Invalid file URL"))?;
        if uri.scheme_str() != Some("https")
            || !uri
                .host()
                .is_some_and(|s| s == "slack.com" || s.ends_with(".slack.com"))
        {
            return Err(invalid("Unexpected Slack file host"));
        }
        let r = self
            .agent
            .get(url)
            .header("Authorization", format!("Bearer {}", self.token))
            .call()
            .map_err(|_| Error("NETWORK_ERROR", "Slack download failed".into()))?;
        if !r.status().is_success() {
            return Err(Error(
                "API_ERROR",
                format!("Slack download failed ({})", r.status()),
            ));
        }
        Ok(r)
    }
    fn download(&self, url: &str) -> Result<Vec<u8>> {
        self.download_response(url)?
            .body_mut()
            .with_config()
            .limit(512 * 1024 * 1024)
            .read_to_vec()
            .map_err(|_| config("Cannot read Slack file"))
    }
}
fn ident(id: &str, prefixes: &str) -> bool {
    id.len() >= 2
        && prefixes.as_bytes().contains(&id.as_bytes()[0])
        && id
            .bytes()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
}
pub fn setup(store: &mut dyn crate::profiles::Target, a: &Args) -> Result<()> {
    let ask = |prompt: &str| -> Result<String> {
        let v = crate::cli::prompt(prompt, matches!(prompt, "Slack user token" | "Webhook URL"))?;
        Ok(v.trim().into())
    };
    let (cred, default) = if a.has("token") || ask("Profile type (token or webhook)")? == "token" {
        let token = ask("Slack user token")?;
        if !token.starts_with("xoxp-") {
            return Err(invalid("Expected a Slack user token"));
        }
        let auth = Api::new(BASE, &token).call("auth.test", json!({}))?;
        let name = text(&auth, "team")
            .to_ascii_lowercase()
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("-");
        (
            json!({"type":"token","token":token,"teamId":auth["team_id"],"teamName":auth["team"],"userName":auth["user"]}),
            name,
        )
    } else {
        let url = ask("Webhook URL")?;
        if !url.starts_with("https://hooks.slack.com/") {
            return Err(invalid("Invalid Slack webhook URL"));
        }
        let name = ask("Channel name")?;
        (
            json!({"type":"webhook","webhookUrl":url,"channelName":name}),
            if name.is_empty() {
                "webhook".into()
            } else {
                name
            },
        )
    };
    let info = if cred["type"] == "webhook" {
        String::from("Test with: agentio slack send \"Hello from agentio\"")
    } else {
        format!(
            "Signed in as {} in {}. Test with: agentio slack users list",
            text(&cred, "userName"),
            text(&cred, "teamName")
        )
    };
    profiles::add(store, a, "slack", &default, cred, Some(&info))?;
    Ok(())
}
fn send(ctx: &Context, api: &Api) -> Result<()> {
    let a = ctx.args;
    let mut payload = if let Some(source) = a.get("json") {
        if !a.pos.is_empty() {
            return Err(invalid("Pass a message or --json"));
        }
        serde_json::from_str::<Value>(&services::input(if source == "true" {
            "-"
        } else {
            source
        })?)
        .ok()
        .filter(Value::is_object)
        .ok_or_else(|| invalid("Invalid JSON payload"))?
    } else {
        let msg = if let Some(s) = a.pos.first() {
            s.clone()
        } else {
            services::input("-")?.trim().to_owned()
        };
        if msg.is_empty() {
            return Err(invalid("Missing message"));
        }
        json!({"text":msg.replace("\\!","!")})
    };
    if ctx.credentials["type"] == "webhook" {
        if a.has("channel") {
            return Err(invalid("A webhook takes no --channel"));
        }
        let url = text(ctx.credentials, "webhookUrl");
        if !url.starts_with("https://hooks.slack.com/") {
            return Err(config("Invalid webhook URL"));
        }
        services::request("POST", url, None, payload)?;
        println!("Message sent")
    } else {
        let key = a
            .get("channel")
            .ok_or_else(|| invalid("Missing --channel"))?
            .trim();
        let (id, label) = if ident(key, "CGD") {
            (key.to_owned(), String::new())
        } else if key.contains('@') || ident(key, "UW") {
            let user = api.member(key)?;
            let opened = api.call("conversations.open", json!({"users":user["id"]}))?;
            (
                text(&opened["channel"], "id").into(),
                format!(" (@{})", text(&user, "name")),
            )
        } else {
            let c = api.channel(key)?;
            (text(&c, "id").into(), format!(" (#{})", text(&c, "name")))
        };
        payload["channel"] = id.into();
        let res = api.call("chat.postMessage", payload)?;
        println!("Message sent\nChannel: {}{label}", text(&res, "channel"));
        opt(&res, "ts", "Timestamp")
    }
    if a.has("json") {
        println!("Type: Block Kit payload")
    }
    Ok(())
}
pub fn run(ctx: &Context) -> Result<()> {
    execute(ctx, &Api::new(BASE, text(ctx.credentials, "token")))
}
fn execute(ctx: &Context, api: &Api) -> Result<()> {
    let op = ctx.op();
    if op != "send" && api.token.is_empty() {
        return Err(invalid("Use a Slack user-token profile"));
    }
    if !matches!(
        op.as_str(),
        "users list"
            | "users get"
            | "channels list"
            | "channels get"
            | "channels members"
            | "canvases list"
            | "canvases get"
            | "messages"
            | "attachments"
            | "download"
    ) {
        ctx.writable(&op)?
    }
    match ctx.args.path[1].as_str() {
        "send" => send(ctx, api),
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
        execute(&ctx, &Api::new(&base, "fixture")).unwrap();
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
    if c["type"] == "webhook" {
        return Ok(c["channelName"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(|s| format!("#{s}"))
            .unwrap_or_else(|| "webhook".into()));
    }
    let v = Api::new(BASE, text(c, "token")).call("auth.test", json!({}))?;
    Ok(format!("{} @ {}", text(&v, "user"), text(&v, "team")))
}
