mod collections;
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
    google::{enc, items, query, text},
    plugins::Context,
    profiles,
};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use chrono::{DateTime, Days, SecondsFormat, Utc};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
const BASE: &str = "https://api.spotify.com/v1";
const READ: &str = "user-read-private user-library-read user-follow-read playlist-read-private playlist-read-collaborative user-top-read user-read-recently-played user-read-playback-state user-read-currently-playing user-read-playback-position";
const WRITE: &str = "user-library-modify user-follow-modify playlist-modify-public playlist-modify-private ugc-image-upload user-modify-playback-state";
fn http() -> ureq::Agent {
    ureq::Agent::config_builder()
        .max_redirects(0)
        .timeout_global(Some(std::time::Duration::from_secs(60)))
        .http_status_as_error(false)
        .build()
        .into()
}
fn tokens(mut c: Value, fields: &[(&str, &str)]) -> Result<Value> {
    let mut res = http()
        .post("https://accounts.spotify.com/api/token")
        .send_form(fields.iter().copied())
        .map_err(|_| Error("NETWORK_ERROR", "Cannot connect to Spotify".into()))?;
    if !res.status().is_success() {
        return Err(Error(
            "AUTH_EXPIRED",
            "Spotify sign-in expired. Sign in again.".into(),
        ));
    }
    let v: Value = res
        .body_mut()
        .read_json()
        .map_err(|_| config("Invalid Spotify token response"))?;
    if text(&v, "access_token").is_empty() {
        return Err(config("Missing Spotify access token"));
    }
    c["accessToken"] = v["access_token"].clone();
    if v["refresh_token"].is_string() {
        c["refreshToken"] = v["refresh_token"].clone()
    }
    if text(&c, "refreshToken").is_empty() {
        return Err(config("Missing Spotify refresh token"));
    }
    c["expiryDate"] =
        (Utc::now().timestamp_millis() + v["expires_in"].as_i64().unwrap_or(3600) * 1000).into();
    if let Some(s) = v["scope"].as_str() {
        c["scopes"] = json!(s.split_whitespace().collect::<Vec<_>>())
    }
    Ok(c)
}
pub fn refresh(c: &Value, policy: crate::lifecycle::Refresh) -> Result<Option<Value>> {
    if text(c, "clientId").is_empty()
        || text(c, "refreshToken").is_empty()
        || !policy.due(c["expiryDate"].as_i64(), true)
    {
        return Ok(None);
    }
    tokens(
        c.clone(),
        &[
            ("grant_type", "refresh_token"),
            ("client_id", text(c, "clientId")),
            ("refresh_token", text(c, "refreshToken")),
        ],
    )
    .map(Some)
}
pub fn signin(client: &str, ro: bool, manual: bool) -> Result<Value> {
    let scope = if ro {
        READ.into()
    } else {
        format!("{READ} {WRITE}")
    };
    let verifier = crate::keys::random::<48>();
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let (code, redirect) = crate::oauth::authorize(
        "Spotify",
        manual,
        3010,
        "https://accounts.spotify.com/authorize",
        vec![
            ("client_id", client.into()),
            ("response_type", "code".into()),
            ("scope", scope),
            ("code_challenge", challenge),
            ("code_challenge_method", "S256".into()),
        ],
    )?;
    let mut c = tokens(
        json!({"clientId":client,"readOnly":ro,"scopes":[],"authorizedAt":Utc::now().to_rfc3339_opts(SecondsFormat::Millis,true)}),
        &[
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("client_id", client),
            ("code_verifier", &verifier),
            ("redirect_uri", &redirect),
        ],
    )?;
    let user = Api::new(&c).get("/me")?;
    c["userId"] = user["id"].clone();
    c["displayName"] = user["display_name"]
        .as_str()
        .unwrap_or(text(&user, "id"))
        .into();
    Ok(c)
}
pub fn renew(a: &Args, id: &str, c: &Value) -> Result<Value> {
    let client = text(c, "clientId");
    if client.is_empty() {
        return Err(Error("AUTH_FAILED","Spotify client ID is missing\nSuggestion: Re-add the profile: agentio spotify profile add".into()));
    }
    eprintln!("\nRe-authenticating spotify / {id}...");
    let mut next = signin(client, c["readOnly"] == true, a.has("no-browser"))?;
    if next["scopes"].as_array().is_some_and(Vec::is_empty) && c["scopes"].is_array() {
        next["scopes"] = c["scopes"].clone();
    }
    eprintln!("  Done ({})", text(&next, "displayName"));
    Ok(profiles::merge_renewal(c, next))
}
pub fn setup(store: &mut dyn profiles::Target, a: &Args) -> Result<()> {
    let id = answer(a, "client-id", "Spotify client ID", false)?;
    let c = signin(&id, a.has("read-only"), a.has("no-browser"))?;
    let name = text(&c, "userId").to_owned();
    let info = format!(
        "Account: {} ({name})\nSign-in expires: {}\nTest with: agentio spotify account",
        text(&c, "displayName"),
        expiry(&c)?.to_rfc3339_opts(SecondsFormat::Millis, true)
    );
    profiles::add(store, a, "spotify", &name, c, Some(&info))?;
    Ok(())
}
pub(crate) fn expiry(c: &Value) -> Result<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text(c, "authorizedAt"))
        .ok()
        .and_then(|d| d.with_timezone(&Utc).checked_add_days(Days::new(182)))
        .ok_or_else(|| config("Invalid Spotify sign-in date"))
}
pub fn validate(_: &str, c: &Value) -> Result<String> {
    let expires = expiry(c)?;
    let days = expires.signed_duration_since(Utc::now());
    if days.num_seconds() <= 0 {
        return Err(Error("AUTH_EXPIRED", "Spotify sign-in expired".into()));
    }
    let v = Api::new(c).get("/me")?;
    let mut name = v["display_name"]
        .as_str()
        .unwrap_or(text(&v, "id"))
        .to_owned();
    if days.num_days() < 14 {
        name.push_str(&format!(
            " ⚠ sign-in expires {}",
            expires.to_rfc3339_opts(SecondsFormat::Millis, true)
        ))
    }
    Ok(name)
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
        let data = self.call("GET", path, Value::Null)?;
        if data.is_null() && path != "/me/player" {
            return Err(Error(
                "API_ERROR",
                format!("Spotify returned an empty response for GET {path}"),
            ));
        }
        Ok(data)
    }
    fn call(&self, method: &str, path: &str, data: Value) -> Result<Value> {
        let url = format!("{}{path}", self.base);
        let client = http();
        let auth = format!("Bearer {}", self.token);
        macro_rules! req {
            ($r:expr) => {
                $r.header("Authorization", &auth)
            };
        }
        let mut attempts = 0;
        loop {
            let mut response = match method {
                "GET" => req!(client.get(&url)).call(),
                "POST" if data.is_null() => req!(client.post(&url)).send_empty(),
                "POST" => req!(client.post(&url)).send_json(&data),
                "PUT" if data.is_null() => req!(client.put(&url)).send_empty(),
                "PUT" => req!(client.put(&url)).send_json(&data),
                "COVER" => req!(client.put(&url))
                    .header("Content-Type", "image/jpeg")
                    .send(data.as_str().unwrap_or_default()),
                "DELETE" if data.is_null() => req!(client.delete(&url)).call(),
                "DELETE" => req!(client.delete(&url)).force_send_body().send_json(&data),
                _ => return Err(invalid("Unknown Spotify method")),
            }
            .map_err(|_| Error("NETWORK_ERROR", "Cannot reach Spotify".into()))?;
            let status = response.status().as_u16();
            if matches!(status, 202 | 204) {
                return Ok(Value::Null);
            }
            if !(200..300).contains(&status) {
                let retry = response
                    .headers()
                    .get("Retry-After")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| s.parse::<f64>().ok())
                    .filter(|x| x.is_finite())
                    .unwrap_or(1.);
                let mut reason = response
                    .body_mut()
                    .with_config()
                    .limit(64 * 1024)
                    .read_to_string()
                    .unwrap_or_default();
                if !self.token.is_empty() {
                    reason = reason.replace(self.token, "[token]")
                }
                let err = errors::api(
                    status,
                    if method == "COVER" { "PUT" } else { method },
                    path,
                    &reason,
                );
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
            let raw = response
                .body_mut()
                .with_config()
                .limit(32 * 1024 * 1024)
                .read_to_string()
                .map_err(|_| config("Invalid Spotify response"))?;
            if raw.is_empty() {
                return Ok(Value::Null);
            }
            return serde_json::from_str(&raw).map_err(|_| config("Invalid Spotify JSON"));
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
    let s = raw.trim();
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
    if !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(invalid(format!("Malformed Spotify ID: {s}")));
    }
    Ok((kind, id))
}
fn uris(args: &[String], allowed: &[&str]) -> Result<Vec<String>> {
    let lines = if args == ["-"] {
        crate::services::input("-")?
            .lines()
            .map(str::trim)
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
        "track" => "explicit track_number disc_number is_local",
        "artist" => "genres images",
        "album" => "release_date total_tracks images album_type",
        "playlist" => "description public collaborative snapshot_id images",
        "show" => "publisher description total_episodes images",
        "episode" => "description release_date",
        "audiobook" => "authors narrators description total_chapters images",
        "chapter" => "chapter_number description",
        _ => "",
    };
    for key in keys.split_whitespace() {
        if let Some(val) = v
            .get(key)
            .filter(|v| !(k == "playlist" && key == "description" && v.is_null()))
        {
            let mut parts = key.split('_');
            let mut camel = parts.next().unwrap().to_owned();
            for p in parts {
                camel.push_str(&p[..1].to_uppercase());
                camel.push_str(&p[1..])
            }
            out[camel] = val.clone()
        }
    }
    if matches!(k, "track" | "episode" | "chapter") {
        out["durationMs"] = v["duration_ms"].as_u64().unwrap_or(0).into()
    }
    if matches!(k, "track" | "album") {
        out["artists"] = Value::Array(items(v, "artists").iter().map(metadata).collect())
    }
    for key in ["album", "show"] {
        if v[key].is_object() {
            out[key] = metadata(&v[key])
        }
    }
    if k == "episode" && v["resume_point"].is_object() {
        out["resumePoint"] = json!({"fullyPlayed":v["resume_point"]["fully_played"],"resumePositionMs":v["resume_point"]["resume_position_ms"]})
    }
    if k == "playlist" {
        for (key, ptr) in [
            ("ownerId", "/owner/id"),
            ("ownerName", "/owner/display_name"),
            ("totalItems", "/items/total"),
            ("totalItems", "/tracks/total"),
        ] {
            if let Some(x) = v
                .pointer(ptr)
                .filter(|x| key != "totalItems" || !x.is_null())
            {
                out[key] = x.clone()
            }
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
    number(value.trim(), zero).map_err(|_| {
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
            let mut out = json!({"id":v["id"],"displayName":v["display_name"].as_str().filter(|s|!s.is_empty()).unwrap_or(text(&v,"id")),"uri":v["uri"],"scopes":c["scopes"],"readOnly":c["readOnly"],"authorizedAt":c["authorizedAt"],"signInExpiresAt":expiry(c)?.to_rfc3339_opts(SecondsFormat::Millis,true)});
            if let Some(url) = v.pointer("/external_urls/spotify") {
                out["url"] = url.clone()
            }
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
