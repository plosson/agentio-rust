mod confluence;
mod jira;
use crate::{
    cli::*,
    google::{Client, enc, items, opt, query, text},
    plugins::Context,
    profiles, services,
};
use serde_json::{Value, json};
use std::io::IsTerminal;

fn setting(k: &str) -> Result<String> {
    std::env::var(k)
        .ok()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| config(format!("Set {k} for Atlassian OAuth")))
}
fn exchange(mut c: Value, mut grant: Value) -> Result<Value> {
    grant["client_id"] = setting("AGENTIO_ATLASSIAN_CLIENT_ID")?.into();
    grant["client_secret"] = setting("AGENTIO_ATLASSIAN_CLIENT_SECRET")?.into();
    let v = services::request(
        "POST",
        "https://auth.atlassian.com/oauth/token",
        None,
        grant,
    )?;
    if text(&v, "access_token").is_empty() {
        return Err(Error("AUTH_FAILED", "Missing Atlassian token".into()));
    }
    c["accessToken"] = v["access_token"].clone();
    if !text(&v, "refresh_token").is_empty() {
        c["refreshToken"] = v["refresh_token"].clone()
    }
    c["expiryDate"] = (chrono::Utc::now().timestamp_millis()
        + v["expires_in"].as_i64().unwrap_or(3600) * 1000)
        .into();
    Ok(c)
}
pub fn refresh(c: &Value, buffer: i64) -> Result<Option<Value>> {
    if c["expiryDate"]
        .as_i64()
        .is_some_and(|t| t > chrono::Utc::now().timestamp_millis() + buffer)
        || text(c, "refreshToken").is_empty()
    {
        return Ok(None);
    }
    exchange(
        c.clone(),
        json!({"grant_type":"refresh_token","refresh_token":c["refreshToken"]}),
    )
    .map(Some)
}
pub fn setup(store: &mut dyn profiles::Target, a: &Args) -> Result<()> {
    let svc = if a.path[0] == "profile" {
        a.arg(0)?
    } else {
        &a.path[0]
    };
    let scopes = if svc == "jira" {
        "read:jira-work write:jira-work read:me offline_access"
    } else {
        "read:page:confluence write:page:confluence read:space:confluence read:comment:confluence write:comment:confluence search:confluence read:me offline_access"
    };
    let id = setting("AGENTIO_ATLASSIAN_CLIENT_ID")?;
    setting("AGENTIO_ATLASSIAN_CLIENT_SECRET")?;
    let redirect = "http://localhost:9999/callback";
    let listener = tiny_http::Server::http("127.0.0.1:9999").map_err(|e| config(e.to_string()))?;
    let state = crate::crypto::random_key();
    let auth = query(
        "https://auth.atlassian.com/authorize",
        &[
            ("audience", "api.atlassian.com".into()),
            ("client_id", id),
            ("scope", scopes.into()),
            ("redirect_uri", redirect.into()),
            ("state", state.clone()),
            ("response_type", "code".into()),
            ("prompt", "consent".into()),
        ],
    );
    eprintln!("Open this URL to authorize {svc}:\n{auth}");
    let req = listener
        .recv_timeout(std::time::Duration::from_secs(300))?
        .ok_or_else(|| Error("AUTH_FAILED", "Sign-in timed out".into()))?;
    let (path, params) = req.url().split_once('?').unwrap_or_default();
    let p = url::form_urlencoded::parse(params.as_bytes())
        .into_owned()
        .collect::<std::collections::HashMap<_, _>>();
    if path != "/callback" || p.get("state") != Some(&state) || !p.contains_key("code") {
        req.respond(tiny_http::Response::from_string("Sign-in failed").with_status_code(400))?;
        return Err(Error("AUTH_FAILED", "Invalid Atlassian callback".into()));
    }
    req.respond(tiny_http::Response::from_string(
        "Return to Agentio to finish signing in.",
    ))?;
    let mut c = exchange(
        json!({}),
        json!({"grant_type":"authorization_code","code":p["code"],"redirect_uri":redirect}),
    )?;
    let sites = services::request(
        "GET",
        "https://api.atlassian.com/oauth/token/accessible-resources",
        c["accessToken"].as_str(),
        Value::Null,
    )?;
    let sites = sites
        .as_array()
        .filter(|v| !v.is_empty())
        .ok_or_else(|| config(format!("No accessible {svc} sites found")))?;
    let site = if sites.len() == 1 {
        &sites[0]
    } else {
        for (i, s) in sites.iter().enumerate() {
            eprintln!("{}. {} ({})", i + 1, text(s, "name"), text(s, "url"))
        }
        eprintln!("Choose a site by number");
        let mut line = String::new();
        std::io::stdin().read_line(&mut line)?;
        line.trim()
            .parse::<usize>()
            .ok()
            .and_then(|i| i.checked_sub(1))
            .and_then(|i| sites.get(i))
            .ok_or_else(|| invalid("Invalid site selection"))?
    };
    c["cloudId"] = site["id"].clone();
    c["siteUrl"] = site["url"].clone();
    let url = url::Url::parse(text(site, "url")).map_err(|_| config("Invalid site URL"))?;
    profiles::add(
        store,
        a,
        svc,
        url.host_str()
            .ok_or_else(|| config("Invalid site hostname"))?,
        c,
    )?;
    Ok(())
}
pub fn run(ctx: &Context) -> Result<()> {
    let cloud = text(ctx.credentials, "cloudId");
    if matches!(cloud, "" | "." | "..") {
        return Err(config("Invalid Atlassian cloudId"));
    }
    let root = format!(
        "https://api.atlassian.com/ex/{}/{}",
        ctx.service,
        enc(cloud)
    );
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
fn content(arg: Option<&str>) -> Result<String> {
    let body = match arg {
        Some(s) => s.to_owned(),
        None if !std::io::stdin().is_terminal() => services::input("-")?.trim().to_owned(),
        _ => String::new(),
    };
    if body.is_empty() {
        return Err(invalid("Body is required. Provide text or pipe via stdin."));
    }
    Ok(body)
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
        if let Some(v) = a.get(flag) {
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
    let root = format!(
        "https://api.atlassian.com/ex/{id}/{}",
        enc(text(c, "cloudId"))
    );
    let get = |path: &str| {
        services::request(
            "GET",
            &format!("{root}{path}"),
            c["accessToken"].as_str(),
            Value::Null,
        )
    };
    if id == "jira" {
        match get("/rest/api/3/myself") {
            Ok(v) => {
                if let Some(s) = ["displayName", "emailAddress"]
                    .iter()
                    .find_map(|k| v[*k].as_str().filter(|s| !s.is_empty()))
                {
                    return Ok(s.into());
                }
            }
            Err(_) => {
                get("/rest/api/3/project/search?maxResults=1")?;
            }
        }
    } else {
        get("/wiki/api/v2/spaces?limit=1")?;
    }
    Ok(text(c, "siteUrl").into())
}
