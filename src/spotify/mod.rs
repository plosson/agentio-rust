mod auth;
pub(crate) use auth::{SignIn, expiry};
pub use auth::{refresh, renew, setup, validate};
mod collections;
mod cover;
mod errors;
mod output;
mod player;
use output::render;
fn fold(s: &str) -> String {
    use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};
    s.nfd()
        .filter(|c| !is_combining_mark(*c))
        .collect::<String>()
        .to_lowercase()
}
use crate::{
    cli::*,
    google::{enc, items, text},
    plugins::Context,
    profiles, services,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use chrono::{DateTime, Days, SecondsFormat, Utc};
use serde_json::{Value, json};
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
        &ureq::Agent,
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
            send(&services::http_agent(remaining), method, url, authorized).map_err(|e| {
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
    base: &'a str,
    token: &'a str,
}
impl Api<'_> {
    fn new(c: &Value) -> Api<'_> {
        Api {
            base: BASE,
            token: text(c, "accessToken"),
        }
    }
    fn get(&self, path: &str) -> Result<Value> {
        self.required("GET", path, Value::Null)
    }
    fn required(&self, method: &str, path: &str, payload: Value) -> Result<Value> {
        let data = self.call(method, path, payload)?;
        if data.is_null() {
            return Err(Error(
                "API_ERROR",
                format!("Spotify returned an empty response for {method} {path}"),
            ));
        }
        Ok(data)
    }
    fn call(&self, method: &str, path: &str, data: Value) -> Result<Value> {
        let url = format!("{}{path}", self.base);
        #[cfg(test)]
        let url = auth::fixture_url(&url);
        let auth = format!("Bearer {}", self.token);
        let cover = method == "COVER";
        let original = if cover { "PUT" } else { method };
        let mut attempts = 0;
        loop {
            let mut response = fetch(
                "Spotify",
                original,
                &url,
                |client, verb, url, authorized| {
                    macro_rules! req {
                        ($r:expr) => {{
                            let req =
                                $r.header("Accept", if cover { "*/*" } else { "application/json" });
                            let req = if authorized {
                                req.header("Authorization", &auth)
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
                    match verb {
                        "GET" => req!(client.get(url)).call(),
                        "POST" if data.is_null() => req!(client.post(url)).send_empty(),
                        "POST" => req!(client.post(url)).send_json(&data),
                        "PUT" if cover => {
                            req!(client.put(url)).send(data.as_str().unwrap_or_default())
                        }
                        "PUT" if data.is_null() => req!(client.put(url)).send_empty(),
                        "PUT" => req!(client.put(url)).send_json(&data),
                        "DELETE" if data.is_null() => req!(client.delete(url)).call(),
                        "DELETE" => req!(client.delete(url)).force_send_body().send_json(&data),
                        _ => unreachable!("unsupported Spotify method"),
                    }
                },
            )?;
            let status = response.status().as_u16();
            if matches!(status, 202 | 204) {
                return Ok(Value::Null);
            }
            if !(200..300).contains(&status) {
                let retry = response
                    .headers()
                    .get("Retry-After")
                    .and_then(|v| v.to_str().ok())
                    .and_then(numeric_option)
                    .filter(|x| x.is_finite())
                    .unwrap_or(1.);
                let reason = response
                    .body_mut()
                    .with_config()
                    .limit(32 * 1024 * 1024)
                    .read_to_vec()
                    .unwrap_or_default();
                let mut err = errors::api(status, original, path, &services::fetch_text(&reason));
                // Providers may JSON-escape a token in the diagnostic.
                if !self.token.is_empty() {
                    err.1 = err.1.replace(self.token, "[token]");
                }
                if err.0 == "RATE_LIMITED" && attempts < 3 {
                    let Ok(delay) = std::time::Duration::try_from_secs_f64(retry.max(0.)) else {
                        return Err(err);
                    };
                    std::thread::sleep(delay);
                    attempts += 1;
                    continue;
                }
                return Err(err);
            }
            let json_response = response
                .headers()
                .get("Content-Type")
                .and_then(|v| v.to_str().ok())
                .is_some_and(|s| s.contains("application/json"));
            let raw = response
                .body_mut()
                .with_config()
                .limit(32 * 1024 * 1024)
                .read_to_vec()
                .map_err(|_| config("Invalid Spotify response"))?;
            let raw = services::fetch_text(&raw);
            if raw.is_empty() {
                return Ok(Value::Null);
            }
            if !json_response {
                return Ok(
                    serde_json::from_str(&raw).unwrap_or_else(|_| Value::String(raw.into_owned()))
                );
            }
            return serde_json::from_str(&raw)
                .map_err(|err| errors::invalid_response(&raw, &err, self.token));
        }
    }
}
fn valid_type(t: &str) -> bool {
    matches!(
        t,
        "track" | "album" | "artist" | "playlist" | "show" | "episode" | "audiobook" | "chapter"
    )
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
            !k.is_empty() && k.bytes().all(|b| b.is_ascii_alphabetic()) && !id.is_empty()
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
        if !(14..=128).contains(&s.len()) || !valid_type(allowed[0]) {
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
    // Bare IDs must be base62. Structured IDs may also include unreserved
    // punctuation, but must remain a single non-traversing path segment.
    if matches!(id.as_str(), "." | "..")
        || !id.bytes().all(|b| {
            b.is_ascii_alphanumeric() || (source != "ID" && matches!(b, b'-' | b'_' | b'.' | b'~'))
        })
    {
        return Err(invalid(format!("Malformed Spotify ID: {s}")));
    }
    Ok((kind, id))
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
fn metadata(v: &Value) -> Value {
    let mut out = json!({});
    for k in ["id", "name", "uri"] {
        if let Some(x) = v.get(k) {
            out[k] = x.clone()
        }
    }
    out
}
// The reference get command passes chapter details through unchanged.
// The paginated audiobook chapter list uses normalized fields.
fn detail(raw: Value, k: &str) -> Value {
    if k == "chapter" { raw } else { map(&raw, k) }
}
fn map(v: &Value, k: &str) -> Value {
    if v.is_null() {
        return Value::Null;
    }
    let mut out = metadata(v);
    let keys = match k {
        "track" => "duration_ms artists album explicit track_number disc_number is_local",
        "artist" => "genres images",
        "album" => "artists release_date total_tracks images album_type",
        "playlist" => {
            "description public collaborative owner_id owner_name snapshot_id total_items images"
        }
        "show" => "publisher description total_episodes images",
        "episode" => "description duration_ms release_date show resume_point",
        "audiobook" => "authors narrators description total_chapters images",
        "chapter" => "chapter_number duration_ms description",
        _ => "",
    };
    for key in keys.split_whitespace() {
        let field = match key {
            "duration_ms" => Some(json!(v[key].as_u64().unwrap_or(0))),
            "artists" => Some(Value::Array(items(v, key).iter().map(metadata).collect())),
            "album" | "show" => v.get(key).filter(|v| v.is_object()).map(metadata),
            "owner_id" => v["owner"].get("id").cloned(),
            "owner_name" => v["owner"].get("display_name").cloned(),
            "total_items" => v["tracks"]
                .get("total")
                .filter(|v| !v.is_null())
                .or_else(|| v["items"].get("total"))
                .cloned(),
            "resume_point" => v.get(key).filter(|v| v.is_object()).map(|point| {
                let mut value = json!({});
                if let Some(full) = point.get("fully_played") {
                    value["fullyPlayed"] = full.clone()
                }
                if let Some(ms) = point.get("resume_position_ms") {
                    value["resumePositionMs"] = ms.clone()
                }
                value
            }),
            "description" if k == "playlist" && v[key].is_null() => None,
            _ => v.get(key).cloned(),
        };
        if let Some(val) = field {
            let mut parts = key.split('_');
            let mut camel = parts.next().unwrap().to_owned();
            for p in parts {
                camel.push_str(&p[..1].to_uppercase());
                camel.push_str(&p[1..])
            }
            out[camel] = val
        }
    }
    out
}
fn number(s: &str, zero: bool) -> Result<usize> {
    s.parse::<usize>()
        .ok()
        .filter(|n| zero || *n > 0)
        .ok_or_else(|| invalid(format!("Invalid number: {s}")))
}
fn page_number(value: &str, flag: &str, zero: bool) -> Result<usize> {
    let raw = value.trim_start_matches(js_space);
    let sign = usize::from(raw.starts_with(['+', '-']));
    let digits = raw[sign..].bytes().take_while(u8::is_ascii_digit).count();
    let prefix = &raw[..sign + digits];
    let prefix = if prefix.starts_with('-') && digits > 0 && prefix[1..].bytes().all(|b| b == b'0')
    {
        "0"
    } else {
        prefix
    };
    number(prefix, zero).map_err(|_| {
        invalid(format!(
            "{flag} must be a {} number",
            if zero { "non-negative" } else { "positive" }
        ))
    })
}
fn writable(ctx: &Context) -> Result<()> {
    if ctx.credentials["readOnly"] == true {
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
pub fn run(ctx: &Context) -> Result<()> {
    execute(ctx, &Api::new(ctx.credentials))
}
fn execute(ctx: &Context, api: &Api) -> Result<()> {
    let a = ctx.args;
    let c = ctx.credentials;
    let (kind, result) = match a.path[1].as_str() {
        "account" => {
            let v = api.get("/me")?;
            let mut out = json!({
                "id":v["id"],
                "displayName":v["display_name"].as_str().filter(|s|!s.is_empty()).unwrap_or(text(&v,"id")),
            });
            if let Some(uri) = v.get("uri") {
                out["uri"] = uri.clone()
            }
            if let Some(url) = v.pointer("/external_urls/spotify") {
                out["url"] = url.clone()
            }
            for key in ["scopes", "readOnly", "authorizedAt"] {
                if let Some(value) = c.get(key) {
                    out[key] = value.clone()
                }
            }
            out["signInExpiresAt"] = expiry(c)?
                .to_rfc3339_opts(SecondsFormat::Millis, true)
                .into();
            ("account".to_owned(), out)
        }
        "get" => {
            let (k, id) = reference(a.arg(0)?, &a.get("type").into_iter().collect::<Vec<_>>())?;
            if k == "local" {
                return Err(invalid(
                    "Local Spotify tracks cannot be fetched from the Web API",
                ));
            }
            let result = detail(api.get(&format!("/{k}s/{id}"))?, &k);
            (k, result)
        }
        "search" => return collections::search(api, a),
        "player" => return player::execute(ctx, api),
        "playlist" => return collections::playlist(ctx, api),
        "library" => return collections::library(ctx, api),
        "history" => return player::history(api, a),
        _ => return collections::catalog(api, a),
    };
    render(a, &kind, &result);
    Ok(())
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
        base: &base,
        token: "sample",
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
            token: text(&c, "accessToken"),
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
    fn compare_bun_spotify_commands() {
        let status = std::process::Command::new("bun")
            .arg("tests/spotify-commands.ts")
            .env("RUST_TEST_BIN", std::env::current_exe().unwrap())
            .status()
            .unwrap();
        assert!(status.success());
    }
}
