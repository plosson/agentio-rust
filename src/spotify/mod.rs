mod auth;
pub(crate) use auth::{SignIn, expiry};
pub use auth::{refresh, renew, setup, validate};
mod collections;
mod cover;
mod decode;
mod errors;
pub(crate) use errors::API_ERROR_PREFIX;
mod output;
mod player;
use crate::services::{fields::Shape, response};
fn fold(s: &str) -> String {
    use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};
    s.nfd()
        .filter(|c| !is_combining_mark(*c))
        .collect::<String>()
        .to_lowercase()
}
use crate::{
    cli::*,
    google::{items, text},
    plugins::Context,
    profiles, services,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use chrono::{SecondsFormat, Utc};
use serde_json::{Value, json};
use std::borrow::Cow;
use std::collections::HashSet;
const BASE: &str = "https://api.spotify.com/v1";
// Spotify uses URLSearchParams, including in the path shown in API errors.
fn query(path: &str, pairs: &[(&str, String)]) -> String {
    if pairs.is_empty() {
        return path.to_owned();
    }
    let encoded = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(pairs.iter().map(|(key, value)| (*key, value)))
        .finish();
    format!("{path}?{encoded}")
}
fn fetch(
    target: &str,
    method: &str,
    url: &str,
    send: impl Fn(
        std::time::Duration,
        &str,
        &str,
        bool,
    ) -> std::result::Result<ureq::http::Response<ureq::Body>, ureq::Error>,
) -> Result<ureq::http::Response<ureq::Body>> {
    services::follow_redirects(
        method,
        url,
        std::time::Duration::from_secs(60),
        services::FETCH_REDIRECT_LIMIT,
        |method, url, authorized, remaining| {
            send(remaining, method, url, authorized).map_err(|e| {
                Error(
                    "NETWORK_ERROR",
                    services::fetch_reason(url, e).unwrap_or_default(),
                )
            })
        },
    )
    .map_err(|Error(code, detail)| {
        let suffix = if detail.is_empty() {
            String::new()
        } else {
            format!(": {detail}")
        };
        Error(code, format!("Could not reach {target}{suffix}"))
    })
}
struct Api<'a> {
    // Share sockets only for the lifetime of this command. Redirects
    // still build fresh requests with their own deadline and headers.
    agent: ureq::Agent,
    base: &'a str,
    token: Cow<'a, str>,
    json_errors: bool,
}
impl Api<'_> {
    fn new(c: &Value) -> Api<'_> {
        Api {
            agent: services::http_agent(None),
            base: BASE,
            token: js_field_ref(c, "accessToken"),
            json_errors: false,
        }
    }
    // Keep the provider's UTF-16 identity until we know whether a field will
    // be compared, printed, included in a query or sent back in JSON.
    fn document(&self, path: &str) -> Result<JsonDocument> {
        self.projected("GET", path, None)
    }

    fn projected(&self, method: &str, path: &str, body: Option<&str>) -> Result<JsonDocument> {
        self.projected_as(method, path, body, decode::selection(method, path))
    }

    fn owner(&self) -> Result<JsonDocument> {
        // Keep the ID in the lossless JSON representation for comparison
        // with playlist owners, even if a name or link is unusable.
        self.projected_as(
            "GET",
            "/me",
            None,
            Some(Shape::Object(&[("id", Shape::Keep)])),
        )
    }

    fn projected_as(
        &self,
        method: &str,
        path: &str,
        body: Option<&str>,
        shape: Option<Shape>,
    ) -> Result<JsonDocument> {
        let doc = self.send_as(method, path, body, shape, |shape, raw| {
            JsonDocument::project(raw, |safe| decode::response(shape, safe))
        })?;
        if doc.value.is_null() && !(method == "GET" && path == "/me/player") {
            return Err(Error(
                "API_ERROR",
                format!("Spotify returned an empty response for {method} {path}"),
            ));
        }
        Ok(doc)
    }

    #[cfg(test)]
    fn get(&self, path: &str) -> Result<Value> {
        Self::nonempty("GET", path, self.call("GET", path, Value::Null)?)
    }
    fn nonempty(method: &str, path: &str, data: Value) -> Result<Value> {
        if data.is_null() {
            return Err(Error(
                "API_ERROR",
                format!("Spotify returned an empty response for {method} {path}"),
            ));
        }
        Ok(data)
    }
    fn call(&self, method: &str, path: &str, data: Value) -> Result<Value> {
        // Serialize once and reuse the exact bytes for redirects and retries.
        let json = (method != "COVER" && !data.is_null()).then(|| js_json(&data, false));
        let body = if method == "COVER" {
            data.as_str()
        } else {
            json.as_deref()
        };
        self.send(method, path, body, decode::response)
    }
    fn send<T: From<Value>>(
        &self,
        method: &str,
        path: &str,
        body: Option<&str>,
        decode: impl FnOnce(Option<services::fields::Shape>, &str) -> serde_json::Result<T>,
    ) -> Result<T> {
        self.send_as(method, path, body, decode::selection(method, path), decode)
    }
    fn send_as<T: From<Value>>(
        &self,
        method: &str,
        path: &str,
        body: Option<&str>,
        selection: Option<Shape>,
        decode: impl FnOnce(Option<Shape>, &str) -> serde_json::Result<T>,
    ) -> Result<T> {
        let url = format!("{}{path}", self.base);
        #[cfg(test)]
        let url = auth::fixture_url(&url);
        let auth = format!("Bearer {}", self.token);
        let auth = services::fetch_header(&auth).ok_or_else(|| {
            Error(
                "NETWORK_ERROR",
                "Could not reach Spotify: Header 'Authorization' has invalid value".into(),
            )
        })?;
        let cover = method == "COVER";
        let original = if cover { "PUT" } else { method };
        let mut attempts = 0;
        loop {
            let mut response = fetch(
                "Spotify",
                original,
                &url,
                |remaining, verb, url, authorized| {
                    macro_rules! req {
                        ($r:expr) => {{
                            let req =
                                $r.header("Accept", if cover { "*/*" } else { "application/json" });
                            let req = if authorized {
                                req.header("Authorization", auth.as_ref())
                            } else {
                                req
                            };
                            // A POST converted to GET drops its entity headers.
                            if verb == original {
                                req.header(
                                    "Content-Type",
                                    if cover {
                                        "image/jpeg"
                                    } else {
                                        "application/json"
                                    },
                                )
                            } else {
                                req
                            }
                        }};
                    }
                    // ureq requires ASCII authorization. Preserve Fetch's header bytes
                    // while keeping redirects and the remaining timeout under fetch().
                    if authorized && !auth.is_ascii() {
                        let request = req!(hyper::Request::builder().method(verb).uri(url));
                        return services::byte_auth::send(
                            request,
                            body.filter(|_| verb == original),
                            Some(remaining),
                        );
                    }
                    macro_rules! api_request {
                        ($method:ident) => {
                            req!(self
                                .agent
                                .$method(url)
                                .config()
                                .timeout_global(Some(remaining))
                                .build())
                        };
                    }
                    match (verb, body) {
                        ("GET", _) => api_request!(get).call(),
                        ("POST", None) => api_request!(post).send_empty(),
                        ("POST", Some(json)) => api_request!(post).send(json),
                        ("PUT", None) => api_request!(put).send_empty(),
                        ("PUT", Some(json)) => api_request!(put).send(json),
                        ("DELETE", None) => api_request!(delete).call(),
                        ("DELETE", Some(json)) => {
                            api_request!(delete).force_send_body().send(json)
                        }
                        _ => unreachable!("unsupported Spotify method"),
                    }
                },
            )?;
            let status = response.status().as_u16();
            if matches!(status, 202 | 204) {
                return Ok(Value::Null.into());
            }
            if status == 429 {
                errors::check_quota(response.body_mut().as_reader())?;
                if attempts >= 3 {
                    return Err(Error(
                        "RATE_LIMITED",
                        "Spotify rate limit exceeded after 3 retries".into(),
                    ));
                }
                let retry = services::retry_after(response.headers())
                    .as_deref()
                    .and_then(numeric_option)
                    .filter(|x| x.is_finite())
                    .unwrap_or(1.);
                std::thread::sleep(services::timer_delay(retry * 1000.));
                attempts += 1;
                continue;
            }
            const LIMIT: u64 = 32 * 1024 * 1024;
            if !(200..300).contains(&status) {
                let mut err = errors::api(
                    status,
                    original,
                    path,
                    response.body_mut(),
                    LIMIT,
                    self.json_errors.then_some(self.token.as_ref()),
                );
                if err.0 == errors::PROVIDER_EVENT {
                    return Err(err);
                }
                // Providers may JSON-escape a token in the diagnostic.
                if !self.token.is_empty() {
                    err.1 = err.1.replace(self.token.as_ref(), "[token]");
                }
                return Err(err);
            }
            let bytes = match selection.as_ref() {
                Some(Shape::Object(fields)) => {
                    response::read_fields(response.body_mut(), LIMIT, "Spotify", fields)?
                }
                Some(Shape::Rows(fields)) => {
                    response::read_rows(response.body_mut(), LIMIT, "Spotify", fields)?
                }
                Some(Shape::Acknowledgement) => {
                    response::read_object(response.body_mut(), LIMIT, "Spotify", &[])?
                }
                _ => services::response_bytes(response.body_mut(), LIMIT, "Spotify")?,
            };
            let raw = services::fetch_text(&bytes);
            let json_response = services::response_header(response.headers(), "Content-Type")
                .is_some_and(|s| s.contains("application/json"));
            if status == 205 && json_response {
                return Err(Error("UNKNOWN_ERROR", "Unexpected end of JSON input".into()));
            }
            // Bun's response.json() returns null for zero bytes. A BOM alone
            // still enters the JSON parser, even on write acknowledgements.
            if bytes.is_empty() || (!json_response && raw.is_empty()) {
                return Ok(Value::Null.into());
            }
            // A provider can include an overflowing number in metadata
            // alongside a usable result, even in a text/plain response.
            return match decode(selection, &raw) {
                Ok(value) => Ok(value),
                Err(_) if !json_response => Ok(Value::String(raw.into_owned()).into()),
                Err(err) => Err(errors::invalid_response(&raw, &err, &self.token)),
            };
        }
    }
}
fn valid_type(t: &str) -> bool {
    matches!(
        t,
        "track" | "album" | "artist" | "playlist" | "show" | "episode" | "audiobook" | "chapter"
    )
}
fn bare_id(s: &str) -> bool {
    (14..=128).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn reference(raw: &str, allowed: &[&str]) -> Result<(String, String)> {
    let s = raw.trim_matches(js_space);
    if s.is_empty() {
        return Err(invalid("Spotify identifier is empty"));
    }
    let (kind, id, source) = if let Some((k, id)) = s
        .get(..8)
        .filter(|prefix| prefix.eq_ignore_ascii_case("spotify:"))
        .and_then(|_| s[8..].split_once(':'))
        .filter(|(k, id)| {
            !k.is_empty()
                && k.bytes().all(|b| b.is_ascii_alphabetic())
                && !id.is_empty()
                && !id.contains(['\n', '\r', '\u{2028}', '\u{2029}'])
        }) {
        let k = k.to_ascii_lowercase();
        if k == "local" {
            return Ok((k, id.into()));
        }
        if !valid_type(&k) {
            return Err(invalid(format!("Unsupported Spotify URI type: {k}")));
        }
        (k, id.to_owned(), "URI")
    } else if s.starts_with("https://") || s.starts_with("http://") {
        let bad = || invalid(format!("Could not parse Spotify URL: {s}"));
        let url = url::Url::parse(s).map_err(|_| bad())?;
        if !matches!(
            url.host_str(),
            Some("open.spotify.com" | "spotify.com" | "spotify.link")
        ) {
            return Err(invalid(format!("Not a Spotify URL: {s}")));
        }
        let mut parts = url.path().split('/').filter(|s| !s.is_empty());
        let mut k = parts.next().ok_or_else(bad)?.to_ascii_lowercase();
        if k.starts_with("intl-") {
            k = parts.next().ok_or_else(bad)?.to_ascii_lowercase()
        }
        if !valid_type(&k) {
            return Err(bad());
        }
        (k, parts.next().ok_or_else(bad)?.to_owned(), "URL")
    } else {
        if allowed.len() != 1 {
            return Err(invalid(format!(
                "Bare Spotify ID requires a known type: {s}\nSuggestion: Pass a URI (spotify:track:…) or an open.spotify.com URL, or use a command that implies the type"
            )));
        }
        if !bare_id(s) {
            return Err(invalid(format!("Malformed Spotify ID: {s}")));
        }
        (allowed[0].to_owned(), s.to_owned(), "ID")
    };
    if !allowed.is_empty() && !allowed.contains(&kind.as_str()) {
        return Err(invalid(format!(
            "Expected a {} but got {kind} {source}",
            allowed.join(" or ")
        )));
    }
    Ok((kind, id))
}

// A URI sent as data can contain punctuation that would change the endpoint
// in a path. Keep existing percent escapes intact when constructing a URL.
fn path_id(id: &str) -> Result<&str> {
    let dots = id.replace("%2e", ".").replace("%2E", ".");
    if id.is_empty()
        || matches!(dots.trim_end_matches(' '), "." | "..")
        || id.contains(['/', '\\', '?', '#'])
        || id.chars().any(|c| c.is_ascii_control())
    {
        return Err(invalid(format!("Malformed Spotify ID: {id}")));
    }
    Ok(id)
}

fn catalog_path(kind: &str, id: &str) -> Result<String> {
    // The type supplied for a bare ID must stay within one resource segment.
    if kind.is_empty()
        || !kind
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(invalid(format!("Malformed Spotify type: {kind}")));
    }
    let suffix = if kind.ends_with('s') { "" } else { "s" };
    Ok(format!("/{kind}{suffix}/{id}"))
}

fn uris(args: &[String], allowed: &[&str]) -> Result<Vec<String>> {
    let lines = if args == ["-"] {
        read_stdin()?
            .unwrap_or_default()
            .lines()
            .map(|s| s.trim_matches(js_space))
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect()
    } else {
        args.to_vec()
    };
    if lines.is_empty() {
        return Err(invalid(
            "No items on stdin\nSuggestion: Pipe URIs, one per line",
        ));
    }
    lines
        .iter()
        .map(|s| {
            let (k, id) = reference(s, allowed)?;
            Ok(format!("spotify:{k}:{id}"))
        })
        .collect()
}
// The reference get command passes chapter details through unchanged.
// The paginated audiobook chapter list uses normalized fields.
fn detail(raw: Value, k: &str) -> Result<Value> {
    if k == "chapter" {
        Ok(raw)
    } else {
        decode::catalog(Some(&raw), k)
    }
}
// Keep the decimal prefix in the same range as parseInt until each
// endpoint has applied its own bounds or converted it to a wire value.
fn page_number(value: &str, flag: &str, zero: bool) -> Result<f64> {
    let n = decimal_number(value);
    let min = if zero { 0. } else { 1. };
    if n.is_nan() || n < min {
        return Err(invalid(format!(
            "{flag} must be a {} number",
            if zero { "non-negative" } else { "positive" }
        )));
    }
    Ok(n)
}

fn wire_integer(n: f64) -> Value {
    if n < 9_007_199_254_740_992. {
        (n as u64).into()
    } else {
        // JSON.stringify maps non-finite numbers to null.
        serde_json::from_str(&decimal_string(n)).unwrap_or(Value::Null)
    }
}

fn writable(ctx: &Context) -> Result<()> {
    if js_truthy(&ctx.credentials["readOnly"]) {
        let op = match ctx.op().as_str() {
            "playlist create" => "create a playlist",
            "playlist update" => "update a playlist",
            "playlist add" => "add playlist items",
            "playlist remove" => "remove playlist items",
            "playlist reorder" => "reorder playlist items",
            "playlist replace" => "replace playlist items",
            "playlist dedupe" => "dedupe a playlist",
            "playlist cover" => "set playlist cover",
            "playlist delete" => "delete (unfollow) a playlist",
            "library save" => "save library items",
            "library remove" => "remove library items",
            _ => "control playback",
        };
        return Err(Error(
            "READ_ONLY_PROFILE",
            format!(
                "Cannot {op}: this Spotify profile is read-only\nSuggestion: Re-add the profile without --read-only to grant write and playback scopes"
            ),
        ));
    }
    ctx.writable(&ctx.op())
}
fn folded_name(row: &Value) -> Result<String> {
    fold_field(decode::required(row.get("name"), "value.normalize")?)
}

fn fold_field(value: &Value) -> Result<String> {
    if let Some(name) = value.as_str() {
        return Ok(fold(name));
    }
    let actual = match value.get("normalize") {
        None => "undefined".into(),
        Some(Value::Array(_)) => "an instance of Array".into(),
        Some(Value::Object(_)) => "an instance of Object".into(),
        Some(Value::String(s)) => format!("\"{s}\""),
        Some(other) => js_label(other),
    };
    Err(Error("UNKNOWN_ERROR", format!(r#"value.normalize is not a function. (In 'value.normalize("NFD")', 'value.normalize' is {actual})"#)))
}
fn matching_names<'a>(rows: &'a [Value], name: &str) -> Result<Vec<&'a Value>> {
    let needle = fold(name);
    let mut found = Vec::new();
    for row in rows {
        if folded_name(row)? == needle {
            found.push(row)
        }
    }
    Ok(found)
}
fn display_name(v: &Value) -> Option<&Value> {
    v.get("display_name")
        .filter(|s| js_truthy(s))
        .or_else(|| v.get("id"))
}
pub fn run(ctx: &Context) -> Result<()> {
    let api = Api {
        json_errors: ctx.args.has("json"),
        ..Api::new(ctx.credentials)
    };
    // A playlist lookup can fail and then fall back to a name search.
    // Only report a provider error if it reaches the command boundary.
    match execute(ctx, &api) {
        Err(Error(errors::PROVIDER_EVENT, event)) => {
            let (code, output) = event.split_once('\n').expect("provider event has a code");
            if api.json_errors {
                println!("{output}");
            } else {
                eprintln!("{output}");
            }
            Err(Error("REPORTED_ERROR", code.into()))
        }
        result => result,
    }
}
fn execute(ctx: &Context, api: &Api) -> Result<()> {
    let a = ctx.args;
    let c = ctx.credentials;
    match a.path[1].as_str() {
        "account" => {
            let doc = api.document("/me")?;
            let v = &doc.value;
            let mut out = json!({});
            for (key, value) in [
                ("id", v.get("id")),
                ("displayName", display_name(v)),
                ("uri", v.get("uri")),
                ("url", v.pointer("/external_urls/spotify")),
            ] {
                if let Some(value) = value {
                    out[key] = value.clone()
                }
            }
            for key in ["scopes", "readOnly", "authorizedAt"] {
                if let Some(value) = c.get(key) {
                    out[key] = doc.literal(value)
                }
            }
            out["signInExpiresAt"] = expiry(c)?.iso()?.into();
            if !a.has("json") {
                if a.has("uris-only") {
                    return Ok(());
                }
                return output::account(&out, |line| println!("{}", doc.display(&line)));
            }
            println!("{}", doc.render_part(&out, true));
            Ok(())
        }
        "get" => {
            let (k, id) = reference(
                a.arg(0)?,
                &a.get("type")
                    .filter(|s| !s.is_empty())
                    .into_iter()
                    .collect::<Vec<_>>(),
            )?;
            if k == "local" {
                return Err(invalid(
                    "Local Spotify tracks cannot be fetched from the Web API",
                ));
            }
            let id = path_id(&id)?;
            let path = catalog_path(&k, id)?;
            if !valid_type(&k) {
                // A bare ID can name a resource without a catalog formatter.
                // Keep all provider fields, including for plural types.
                let doc = api.projected_as("GET", &path, None, None)?;
                if a.has("json") || !a.has("uris-only") {
                    println!("{}", doc.render_part(&doc.value, true));
                } else if js_truthy(&doc.value["uri"]) {
                    println!("{}", doc.display(&js_field(&doc.value, "uri")));
                }
                return Ok(());
            }
            let mut doc = api.document(&path)?;
            let result = detail(doc.value.take(), &k)?;
            output::document(a, &doc, &k, &result)
        }
        "search" => collections::search(api, a),
        "player" => player::execute(ctx, api),
        "playlist" => collections::playlist(ctx, api),
        "library" => collections::library(ctx, api),
        "history" => player::history(api, a),
        _ => collections::catalog(api, a),
    }
}
#[test]
fn identifiers_in_paths_and_request_data() {
    for value in [
        ".", "..", "%2e.", ".%2E", "%2e%2E", "../x", "x\\y", "x?y", "x#z", "x\tz",
    ] {
        let uri = format!("spotify:track:{value}");
        let (_, id) = reference(&uri, &["track"]).unwrap();
        assert_eq!(id, value);
        assert!(path_id(&id).is_err());
    }
    for value in ["a+b", "épisode", "a%2Fb", "cover.v2", "%2Ecover"] {
        assert_eq!(path_id(value).unwrap(), value);
    }
    assert!(reference("invalid-bare-id-1234", &["track"]).is_err());
    for kind in ["", "me/player", "users?query", "tracks#extra", "a%2Fb"] {
        assert!(catalog_path(kind, "0123456789abcd").is_err());
    }
}

#[test]
fn catalog_and_batches() {
    use tiny_http::{Response, Server};
    assert_eq!(
        reference("https://open.spotify.com/intl-fr/track/demo?si=123", &[]).unwrap(),
        ("track".into(), "demo".into())
    );
    assert!(reference("spotify:album:123", &["track"]).is_err());
    let server = Server::http("127.0.0.1:0").unwrap();
    let base = format!("http://{}", server.server_addr());
    let worker = std::thread::spawn(move || {
        for i in 0..5 {
            let mut req = server
                .recv_timeout(std::time::Duration::from_secs(3))
                .unwrap()
                .unwrap();
            assert!(
                req.headers()
                    .iter()
                    .any(|h| h.field.equiv("Authorization") && h.value.as_str() == "Bearer sample")
            );
            let v = if i < 2 {
                assert_eq!(
                    req.url(),
                    if i == 0 {
                        "/search?q=fixture&type=track&limit=10&offset=0"
                    } else {
                        "/search?q=fixture&type=track&limit=2&offset=10"
                    }
                );
                json!({"tracks":{"items":vec![json!({"id":"demo","uri":"spotify:track:demo","name":"Fixture"});if i==0{10}else{2}]}})
            } else if i == 2 {
                assert_eq!(req.url(), "/playlists/test");
                json!({"id":"test","name":"Fixture","uri":"spotify:playlist:test"})
            } else {
                assert_eq!(req.url(), "/playlists/test/items");
                assert_eq!(req.method().as_str(), "POST");
                let body = serde_json::from_reader::<_, Value>(req.as_reader()).unwrap();
                assert_eq!(body["position"], if i == 3 { 1 } else { 101 });
                assert_eq!(items(&body, "uris").len(), if i == 3 { 100 } else { 1 });
                json!({"snapshot_id":"fixture"})
            };
            req.respond(Response::from_string(v.to_string())).unwrap();
        }
    });
    let api = Api {
        agent: services::http_agent(None),
        base: &base,
        token: "sample".into(),
        json_errors: false,
    };
    let mut argv = vec![
        "spotify",
        "playlist",
        "add",
        "spotify:playlist:test",
        "--position",
        "2",
    ];
    argv.extend(std::iter::repeat_n("spotify:track:demo", 101));
    for args in [
        vec!["spotify", "search", "fixture", "--limit", "12", "--json"],
        argv,
    ] {
        let a = Args::parse(&crate::catalog::load(), &args).unwrap();
        let mut ctx = Context {
            remote: false,
            args: &a,
            service: "spotify",
            profile: "demo",
            read_only: false,
            credentials: &Value::Null,
        };
        execute(&ctx, &api).unwrap();
        if args[1] == "playlist" {
            ctx.read_only = true;
            assert_eq!(execute(&ctx, &api).unwrap_err().0, "PERMISSION_DENIED")
        }
    }
    worker.join().unwrap()
}

#[cfg(test)]
mod comparison {
    use super::*;
    #[test]
    #[ignore = "Docker fixture subprocess with loopback Spotify API"]
    fn fixture() {
        let argv: Vec<String> =
            serde_json::from_str(&std::env::var("SPOTIFY_CASE").unwrap()).unwrap();
        let args = Args::parse(
            &crate::catalog::load(),
            &argv.iter().map(String::as_str).collect::<Vec<_>>(),
        )
        .unwrap();
        let base = std::env::var("SPOTIFY_FIXTURE").unwrap();
        assert!(base.starts_with("http://127.0.0.1:"));
        let c = json!({"accessToken":"fixture-bearer","userId":"owner","readOnly":std::env::var_os("SPOTIFY_READ_ONLY").is_some(),"authorizedAt":"2026-01-01T00:00:00.000Z","scopes":[]});
        let api = Api {
            base: &base,
            ..Api::new(&c)
        };
        if let Ok(date) = std::env::var("SPOTIFY_SIGNED_IN") {
            let mut profile = c.clone();
            profile["authorizedAt"] = date.into();
            let result = crate::status::validation(auth::validate_with(&api, &profile));
            println!("VALIDATION {result}");
            return;
        }
        let ctx = Context {
            remote: false,
            args: &args,
            service: "spotify",
            profile: "demo",
            read_only: false,
            credentials: &c,
        };
        println!("BEGIN OUTPUT");
        if let Err(Error(code, msg)) = execute(&ctx, &api) {
            eprintln!("{code}: {msg}");
        }
        println!("END OUTPUT");
    }
    #[test]
    #[ignore = "Docker with the Bun reference"]
    fn compare_bun_spotify_profiles() {
        let status = std::process::Command::new("bun")
            .args(["tests/spotify-commands.ts", "--profiles"])
            .env("RUST_TEST_BIN", std::env::current_exe().unwrap())
            .status()
            .unwrap();
        assert!(status.success());
    }
    #[test]
    #[ignore = "Docker with the Bun reference"]
    fn compare_bun_spotify_commands() {
        let status = std::process::Command::new("bun")
            .arg("tests/spotify-commands.ts")
            .env("RUST_TEST_BIN", std::env::current_exe().unwrap())
            .status()
            .unwrap();
        assert!(status.success());
    }
}
