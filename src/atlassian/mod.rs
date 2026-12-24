mod client;
mod confluence;
mod jira;
use crate::{
    cli::*,
    google::{enc, items, opt, query, text},
    plugins::Context,
    profiles, services,
};
use client::Client;

use serde_json::{Value, json};
use std::io::IsTerminal;

mod auth;
pub use auth::{refresh, renew, setup};
#[cfg(test)]
mod comparison;

pub fn run(ctx: &Context) -> Result<()> {
    run_at(ctx, "https://api.atlassian.com")
}
fn run_at(ctx: &Context, base: &str) -> Result<()> {
    let cloud = text(ctx.credentials, "cloudId");
    if matches!(cloud, "" | "." | "..") {
        return Err(config("Invalid Atlassian cloudId"));
    }
    let root = format!("{base}/ex/{}/{}", ctx.service, enc(cloud));
    if ctx.service == "jira" {
        jira::execute(ctx, &Client::new(ctx, &format!("{root}/rest/api/3"))?)
    } else {
        confluence::execute(
            ctx,
            &Client::new(ctx, &format!("{root}/wiki/api/v2"))?,
            &Client::new(ctx, &format!("{root}/wiki/rest/api"))?,
        )
    }
}
// These commands read stdin and reject invalid arguments before profile lookup.
pub fn prepare(a: &mut Args) -> Result<()> {
    if a.path[1..] == ["comment"] {
        if a.pos.get(1).is_none_or(String::is_empty) {
            let body = piped("Comment body is required. Provide as argument or pipe via stdin.")?;
            a.pos.truncate(1);
            a.pos.push(body);
        }
    } else if a.path[0] == "jira" {
        jira::prepare(a)?;
    } else {
        confluence::prepare(a)?;
    }
    Ok(())
}

fn piped(missing: &str) -> Result<String> {
    if !std::io::stdin().is_terminal() {
        let body = services::input("-")?;
        if !body.trim().is_empty() {
            return Ok(body.trim().to_owned());
        }
    }
    Err(invalid(missing))
}

// Confluence lists and Jira projects pass the base-ten parseInt result to the API.
fn list_limit(input: &str) -> String {
    let s = input.trim_start();
    let digits = s.strip_prefix(['+', '-']).unwrap_or(s);
    let len = digits.bytes().take_while(u8::is_ascii_digit).count();
    if len == 0 {
        return "NaN".into();
    }
    let n = digits[..len].trim_start_matches('0');
    if n.is_empty() {
        return "0".into();
    }
    let sign = if s.starts_with('-') { "-" } else { "" };
    format!("{sign}{n}")
}
fn adf(v: &Value) -> String {
    fn inner(n: &Value) -> String {
        match text(n, "type") {
            "text" => text(n, "text").into(),
            "hardBreak" => "\n".into(),
            _ => items(n, "content").iter().map(inner).collect(),
        }
    }
    items(v, "content")
        .iter()
        .map(inner)
        .collect::<Vec<_>>()
        .join("\n\n")
}
fn filter(a: &Args, raw: &str, fields: &[(&str, &str)], default: &str) -> String {
    let mut clauses = Vec::new();
    if let Some(q) = a.get(raw).filter(|s| !s.is_empty()) {
        clauses.push(q.to_owned())
    }
    for (flag, expr) in fields {
        if let Some(v) = a.get(flag).filter(|s| !s.is_empty()) {
            clauses.push(format!("{expr} \"{}\"", v.replace('"', "\\\"")))
        }
    }
    if clauses.is_empty() {
        default.into()
    } else {
        clauses.join(" AND ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn exercise(argv: &[&str], steps: Vec<(&'static str, &'static str, Value, Value)>) {
        let s = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", s.server_addr());
        let worker = std::thread::spawn(move || {
            for (method, path, expected, reply) in steps {
                let mut req = s
                    .recv_timeout(std::time::Duration::from_secs(3))
                    .unwrap()
                    .unwrap();
                assert_eq!(req.method().as_str(), method);
                assert!(req.url().starts_with(path), "{}", req.url());
                assert!(req.headers().iter().any(
                    |h| h.field.equiv("Authorization") && h.value.as_str() == "Bearer fixture"
                ));
                if !expected.is_null() {
                    assert_eq!(
                        serde_json::from_reader::<_, Value>(req.as_reader()).unwrap(),
                        expected
                    )
                }
                req.respond(tiny_http::Response::from_string(reply.to_string()))
                    .unwrap()
            }
        });
        let args = Args::parse(&crate::catalog::load(), argv).unwrap();
        let ctx = Context {
            remote: false,
            args: &args,
            service: argv[0],
            credentials: &json!({"accessToken":"fixture"}),
            profile: "test",
            read_only: false,
        };
        let api = Client::new(&ctx, &base).unwrap();
        if argv[0] == "jira" {
            jira::execute(&ctx, &api)
        } else {
            confluence::execute(&ctx, &api, &api)
        }
        .unwrap();
        worker.join().unwrap()
    }
    #[test]
    fn transition_and_comment() {
        exercise(
            &["jira", "transition", "A-1", "12"],
            vec![
                (
                    "GET",
                    "/issue/A-1/transitions",
                    Value::Null,
                    json!({"transitions":[{"id":"12","name":"Close","to":{"name":"Done"}}]}),
                ),
                (
                    "POST",
                    "/issue/A-1/transitions",
                    json!({"transition":{"id":"12"}}),
                    json!({}),
                ),
            ],
        );
        exercise(
            &["jira", "comment", "A-1", "hello\nworld"],
            vec![(
                "POST",
                "/issue/A-1/comment",
                json!({"body":{"type":"doc","version":1,"content":[{"type":"paragraph","content":[{"type":"text","text":"hello"},{"type":"hardBreak"},{"type":"text","text":"world"}]}]}}),
                json!({"id":"1"}),
            )],
        );
    }
    #[test]
    fn versioned_update_and_space() {
        exercise(
            &["confluence", "update", "13", "--content", "a & b"],
            vec![
                (
                    "GET",
                    "/pages/13?body-format=storage",
                    Value::Null,
                    json!({"title":"Existing","status":"current","version":{"number":4}}),
                ),
                (
                    "PUT",
                    "/pages/13",
                    json!({"id":"13","status":"current","title":"Existing","version":{"number":5},"body":{"representation":"storage","value":"<p>a &amp; b</p>"}}),
                    json!({"id":"13","version":{"number":5}}),
                ),
            ],
        );
        exercise(
            &["confluence", "pages", "--space", "ENG", "--parent", "2"],
            vec![
                (
                    "GET",
                    "/spaces?keys=ENG&limit=1",
                    Value::Null,
                    json!({"results":[{"id":"123"}]}),
                ),
                (
                    "GET",
                    "/spaces/123/pages?limit=25&parent-id=2",
                    Value::Null,
                    json!({"results":[]}),
                ),
            ],
        );
    }
}

pub fn validate(id: &str, c: &Value) -> Result<String> {
    validate_at("https://api.atlassian.com", id, c)
}

fn validate_at(base: &str, id: &str, c: &Value) -> Result<String> {
    let root = format!("{base}/ex/{id}/{}", enc(text(c, "cloudId")));
    let get = |path: &str| {
        services::request_raw(
            "GET",
            &format!("{root}{path}"),
            c["accessToken"].as_str(),
            Value::Null,
        )
    };
    let response = if id == "jira" {
        let mut me = get("/rest/api/3/myself")?;
        if me.status().is_success() {
            let v: Value = me
                .body_mut()
                .with_config()
                .limit(4 * 1024 * 1024)
                .read_json()
                .map_err(|_| Error("API_ERROR", "Invalid Jira user response".into()))?;
            return Ok(["displayName", "emailAddress"]
                .iter()
                .map(|k| text(&v, k))
                .find(|v| !v.is_empty())
                .unwrap_or_else(|| text(c, "siteUrl"))
                .to_owned());
        }
        // Older tokens lack read:me. Only an HTTP failure triggers this fallback.
        get("/rest/api/3/project/search?maxResults=1")?
    } else {
        get("/wiki/api/v2/spaces?limit=1")?
    };
    if !response.status().is_success() {
        return Err(Error(
            "API_ERROR",
            format!("API returned {}", response.status().as_u16()),
        ));
    }
    Ok(text(c, "siteUrl").into())
}
