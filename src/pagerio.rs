use crate::{cli::*, plugins::Context, profiles, services};
use serde_json::{Value, json};
use std::time::Duration;

const ADD: &str = "Copy it with the Copy button on the dashboard (https://pagerio.chuut.com), then run: agentio pagerio profile add";

// The URL itself grants send access. Never put it in a diagnostic.
pub(crate) fn parse_url(input: &str) -> Result<url::Url> {
    let bad = || {
        invalid(format!(
            "That is not a pager URL. It looks like https://pagerio.chuut.com/p/ followed by 16 letters and digits\nSuggestion: {ADD}"
        ))
    };
    let mut url = url::Url::parse(input.trim_matches(js_space)).map_err(|_| bad())?;
    if !safe_endpoint(&url)
        || url.query().is_some_and(|s| !s.is_empty())
        || url.fragment().is_some_and(|s| !s.is_empty())
        || !url
            .path()
            .strip_prefix("/p/")
            .is_some_and(|s| s.len() == 16 && s.bytes().all(|b| b.is_ascii_alphanumeric()))
    {
        return Err(bad());
    }
    url.set_query(None);
    url.set_fragment(None);
    Ok(url)
}
fn safe_endpoint(url: &url::Url) -> bool {
    let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    (url.scheme() == "https" || url.scheme() == "http" && local)
        && url.username().is_empty()
        && url.password().is_none()
}
fn host(url: &url::Url) -> &str {
    &url[url::Position::BeforeHost..url::Position::AfterPort]
}

fn failure(status: u16, data: &Value, url: &url::Url) -> Error {
    let token = url
        .path()
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or_default();
    let detail = data["error"]["message"]
        .as_str()
        .map(|s| s.trim_matches(js_space))
        .filter(|s| !s.is_empty())
        .map(|s| {
            // Relays sometimes echo the request URL (without its fragment)
            // or just a credential from its query string.
            let clean = crate::oauth::redact_with(
                s.to_owned(),
                [url.as_str(), &url[..url::Position::AfterQuery]],
                "[pager url]",
            );
            let query = url.query_pairs().map(|(_, v)| v).collect::<Vec<_>>();
            crate::oauth::redact_with(
                clean,
                std::iter::once(token).chain(query.iter().map(|v| v.as_ref())),
                "[token]",
            )
        });
    match status {
        400 | 413 => invalid(format!(
            "Pocket Pager refused the page: {}",
            detail.as_deref().unwrap_or("invalid request")
        )),
        404 => Error(
            "NOT_FOUND",
            format!("Pocket Pager does not know this pager URL\nSuggestion: {ADD}"),
        ),
        429 => Error(
            "RATE_LIMITED",
            format!(
                "Pocket Pager: {}\nSuggestion: Wait a minute, then send again",
                detail.as_deref().unwrap_or("too many pages")
            ),
        ),
        _ => Error(
            "API_ERROR",
            match detail {
                Some(msg) => format!("Pocket Pager error: {msg}"),
                None => format!("Pocket Pager answered {status}"),
            },
        ),
    }
}
// A stored profile or restart target can predate the dashboard URL
// format. Use the same transport restrictions for probes and real pages.
fn stored_url(raw: &str) -> Result<url::Url> {
    url::Url::parse(raw)
        .ok()
        .filter(safe_endpoint)
        .ok_or_else(|| Error("UNKNOWN_ERROR", "Invalid URL".into()))
}

pub(crate) fn send(raw: &str, input: Value, key: Option<&str>) -> Result<Value> {
    deliver(&stored_url(raw)?, Some(input), key)
}
fn deliver(url: &url::Url, input: Option<Value>, key: Option<&str>) -> Result<Value> {
    // A known pager rejects malformed JSON after checking the token. Never send
    // a valid page during profile setup or a status check.
    let check = input.is_none();
    let body = input.map(|v| v.to_string()).unwrap_or_else(|| "{".into());
    let offline = || {
        Error(
            "NETWORK_ERROR",
            format!(
                "Cannot reach Pocket Pager at {}\nSuggestion: Check your network and retry",
                host(url)
            ),
        )
    };
    // Fetch converts each header character to one byte. Re-encoding
    // the key in UTF-8 would give the same page a different identity.
    let key = key
        .map(|value| {
            value
                .chars()
                .map(u8::try_from)
                .collect::<std::result::Result<Vec<_>, _>>()
        })
        .transpose()
        .map_err(|_| offline())?;
    let mut res = services::follow_redirects(
        "POST",
        url.as_str(),
        Duration::from_secs(30),
        services::FETCH_REDIRECT_LIMIT,
        |method, target, authorized, remaining| {
            let agent = services::http_agent(remaining);
            macro_rules! headers {
                ($req:expr) => {{
                    let req = $req.header("Accept", "application/json");
                    if let Some(key) = key.as_deref().filter(|_| authorized) {
                        req.header_raw("Idempotency-Key", key)
                    } else {
                        req
                    }
                }};
            }
            if method == "GET" {
                headers!(agent.get(target)).call()
            } else {
                headers!(agent.post(target))
                    .header("Content-Type", "application/json")
                    .send(body.as_bytes())
            }
            .map_err(|_| offline())
        },
    )
    .map_err(|_| offline())?;
    let status = res.status();
    if check && status.as_u16() == 400 {
        return Ok(Value::Null);
    }
    // Only string fields determine success or the server error. Preserve
    // those fields when a number in optional delivery metadata overflows.
    let data = res
        .body_mut()
        .with_config()
        .limit(10 * 1024 * 1024)
        .read_to_vec()
        .ok()
        .and_then(|bytes| json_for_output(&services::fetch_text(&bytes)).ok())
        .unwrap_or_default();
    if check || !status.is_success() {
        return Err(failure(status.as_u16(), &data, url));
    }
    if !data["id"].is_string() || !data["view_url"].is_string() {
        return Err(Error(
            "API_ERROR",
            "Pocket Pager accepted the page but its answer could not be read".into(),
        ));
    }
    Ok(data)
}
pub fn setup(a: &Args) -> Result<profiles::SetupResult> {
    let raw = setup::answer_or_ask(&json!({"label":"Pager URL","kind":"secret"}), a.get("url"))?;
    let url = parse_url(&raw)?;
    deliver(&url, None, None)?;
    Ok(profiles::SetupResult::new(
        "default",
        json!({"url":url.as_str()}),
        Some(&format!("Connected to Pocket Pager at {}", host(&url))),
    ))
}
pub fn prepare(a: &Args) -> Result<()> {
    if a.path != ["pagerio", "send"] {
        return Ok(());
    }
    if a.pos
        .first()
        .is_some_and(|s| s.trim_matches(js_space).is_empty())
    {
        return Err(invalid("The message cannot be empty"));
    }
    for key in ["title", "details", "link", "group", "idempotency-key"] {
        if a.get(key)
            .is_some_and(|s| s.trim_matches(js_space).is_empty())
        {
            return Err(invalid(format!("--{key} cannot be empty")));
        }
    }
    Ok(())
}
pub fn run(ctx: &Context) -> Result<()> {
    let a = ctx.args;
    ctx.writable("send a page")?;
    let mut body = json!({});
    if let Some(msg) = a.pos.first() {
        body["message"] = msg.trim_matches(js_space).into()
    }
    for (flag, k) in [
        ("title", "title"),
        ("details", "details"),
        ("link", "url"),
        ("group", "group"),
    ] {
        if let Some(s) = a.get(flag) {
            body[k] = s.trim_matches(js_space).into()
        }
    }
    let v = send(
        crate::google::text(ctx.credentials, "url"),
        body,
        a.get("idempotency-key").map(|s| s.trim_matches(js_space)),
    )?;
    if a.has("json") {
        println!("{}", js_json(&v, true))
    } else {
        println!(
            "Page sent\n  ID: {}\n  View: {}",
            crate::google::text(&v, "id"),
            crate::google::text(&v, "view_url")
        )
    }
    Ok(())
}
pub fn validate(_: &str, c: &Value) -> Result<String> {
    let url = stored_url(crate::google::text(c, "url"))?;
    deliver(&url, None, None)?;
    Ok(host(&url).into())
}
