mod adf;
mod client;
mod confluence;
mod jira;
use crate::{
    cli::*,
    google::{enc, items, text},
    plugins::Context,
    profiles, services,
};
use client::Client;

use serde_json::{Value, json};

mod auth;
pub use auth::{refresh, renew, setup};
#[cfg(test)]
mod comparison;

#[cfg(test)]
fn fixture_base() -> Option<String> {
    let port = std::env::var("ATL_PORT").ok()?.parse::<u16>().unwrap();
    Some(format!("http://127.0.0.1:{port}"))
}

pub fn run(ctx: &Context) -> Result<()> {
    #[cfg(test)]
    if let Some(base) = fixture_base() {
        return run_at(ctx, &base);
    }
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

fn map_error(source: &str, callback: &str) -> Error {
    Error(
        "UNKNOWN_ERROR",
        format!(
            "{source}.map is not a function. (In '{source}.map({callback})', '{source}.map' is undefined)"
        ),
    )
}

fn optional(v: &Value, key: &str, label: &str) -> Result<()> {
    if js_truthy(&v[key]) {
        println!("{label}: {}", interpolate_field(v, key)?);
    }
    Ok(())
}

fn piped(missing: &str) -> Result<String> {
    read_stdin()?
        .filter(|text| !text.is_empty())
        .ok_or_else(|| invalid(missing))
}

// Preserve the distinction between an absent property and JSON null when
// the Bun client dereferences a required part of an API response.
fn required<'a>(value: Option<&'a Value>, expression: &str) -> Result<&'a Value> {
    value.filter(|v| !v.is_null()).ok_or_else(|| {
        let kind = if value.is_some() { "null" } else { "undefined" };
        Error(
            "UNKNOWN_ERROR",
            format!("{kind} is not an object (evaluating '{expression}')"),
        )
    })
}

// URLSearchParams encodes query values differently from path segments.
fn query(path: &str, pairs: &[(&str, String)]) -> String {
    let encoded = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(pairs.iter().map(|(k, v)| (*k, v)))
        .finish();
    format!("{path}?{encoded}")
}

fn filter(a: &Args, raw: &str, fields: &[(&str, &str)], default: &str) -> String {
    let mut clauses = Vec::new();
    if let Some(q) = a.get(raw).filter(|s| !s.is_empty()) {
        clauses.push(q.to_owned())
    }
    for (flag, expr) in fields {
        if let Some(v) = a.get(flag).filter(|s| !s.is_empty()) {
            let value = if *flag == "text" {
                v.replace('"', "\\\"")
            } else {
                v.to_owned()
            };
            clauses.push(format!("{expr} \"{value}\""))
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
                    json!({"transitions":[{"id":"12","name":"Close","to":{"name":"Done","statusCategory":{"key":"done"}}}]}),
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

pub fn validate(id: &str, c: &Value) -> Result<Option<Value>> {
    #[cfg(test)]
    if let Some(base) = crate::status::fixture("") {
        return validate_at(&base, id, c);
    }
    validate_at("https://api.atlassian.com", id, c)
}

fn validate_at(base: &str, id: &str, c: &Value) -> Result<Option<Value>> {
    let root = format!("{base}/ex/{id}/{}", enc(&js_field(c, "cloudId")));
    let agent = client::agent();
    let token = js_field(c, "accessToken");
    let get = |path: &str| {
        client::request(
            &agent,
            "GET",
            &format!("{root}{path}"),
            Some(&token),
            &Value::Null,
        )
    };
    let response = if id == "jira" {
        let me = get("/rest/api/3/myself")?;
        if me.status().is_success() {
            let v = client::decode_with(
                me,
                client::Payload::Object(&["displayName", "emailAddress"]),
                &[&token],
                |raw| {
                    use services::fields::Shape::{Keep, Object};
                    // Jira uses the email only when the display name is falsy.
                    // Validate the entire reply without decoding unused metadata.
                    let input = raw.trim_start_matches([' ', '\r', '\n', '\t']);
                    Object(&[("displayName", Keep)])
                        .read(input)
                        .and_then(|user| {
                            if user.is_object() && !js_truthy(&user["displayName"]) {
                                Object(&[("emailAddress", Keep)]).read(input)
                            } else {
                                Ok(user)
                            }
                        })
                        .or_else(|_| parse_bounded(raw.as_bytes()))
                },
            )?;
            if v.is_null() {
                return Err(Error(
                    "UNKNOWN_ERROR",
                    "null is not an object (evaluating 'user.displayName')".into(),
                ));
            }
            return Ok([&v["displayName"], &v["emailAddress"]]
                .into_iter()
                .find(|value| js_truthy(value))
                .or_else(|| c.get("siteUrl"))
                .cloned());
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
    Ok(c.get("siteUrl").cloned())
}
