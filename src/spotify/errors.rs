use super::*;

pub(super) fn invalid_response(raw: &str, err: &serde_json::Error, token: &str) -> Error {
    let mut message = crate::services::json_parse_error(raw, err);
    if !token.is_empty() {
        message = message.replace(token, "[token]");
    }
    Error("UNKNOWN_ERROR", message)
}

// Bun checks the entire response text, even when the code is outside
// error.reason. Match across reads before unneeded metadata is discarded.
struct DiagnosticReader<R> {
    inner: R,
    marker: &'static [u8],
    matched: usize,
}

impl<R> DiagnosticReader<R> {
    fn new(inner: R, status: u16) -> Self {
        let marker: &[u8] = match status {
            403 => b"PREMIUM_REQUIRED",
            404 => b"NO_ACTIVE_DEVICE",
            429 => b"QUOTA_EXCEEDED",
            _ => b"",
        };
        Self {
            inner,
            marker,
            matched: 0,
        }
    }

    fn found(&self) -> bool {
        !self.marker.is_empty() && self.matched == self.marker.len()
    }
}

impl<R: std::io::Read> std::io::Read for DiagnosticReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        if self.matched < self.marker.len() {
            for byte in &buf[..n] {
                let byte = byte.to_ascii_uppercase();
                if byte == self.marker[self.matched] {
                    self.matched += 1;
                    if self.found() {
                        break;
                    }
                } else {
                    // In all three markers the first letter occurs only once.
                    self.matched = usize::from(byte == self.marker[0]);
                }
            }
        }
        Ok(n)
    }
}

// Consume the complete response before deciding whether to replay a write.
pub(super) fn check_quota(body: impl std::io::Read) -> Result<()> {
    let mut reader = DiagnosticReader::new(body, 429);
    std::io::copy(&mut reader, &mut std::io::sink())
        .map_err(|e| services::response_read_error(e.into(), "Spotify"))?;
    if reader.found() {
        return Err(Error(
            "QUOTA_EXCEEDED",
            "Spotify API quota exceeded for this app\nSuggestion: Wait for the quota window to reset, or reduce request volume".into(),
        ));
    }
    Ok(())
}

#[test]
fn quota_across_reads_requires_a_complete_response() {
    use std::io::{ErrorKind, Read};
    let prefix = &b"QQuota_exc"[..];
    let suffix = &b"EEDED"[..];
    let split = prefix.chain(suffix);
    assert_eq!(check_quota(split).unwrap_err().0, "QUOTA_EXCEEDED");
    check_quota(prefix).unwrap();
    struct Cut;
    impl Read for Cut {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(ErrorKind::UnexpectedEof.into())
        }
    }
    let cut = prefix.chain(suffix).chain(Cut);
    assert_eq!(check_quota(cut).unwrap_err().0, "UNKNOWN_ERROR");
}

// Use the same error envelope for oversized and deeply nested replies.
const DIAGNOSTIC: services::fields::Fields = &[
    (
        "error",
        Shape::Object(&[
            ("message", Shape::Display),
            ("reason", Shape::Display),
            // The error object itself can be the fallback code or message.
            ("toString", Shape::Acknowledgement),
        ]),
    ),
    ("error_description", Shape::Display),
];

pub(super) const PROVIDER_EVENT: &str = "SPOTIFY_PROVIDER_EVENT";
const PLAYLIST_MESSAGE: &str =
    "Spotify only allows reading or changing playlists you own or collaborate on.";

// The upstream CLI puts the provider value itself in the JSON suggestion.
// Redact before serializing so a token containing quotes cannot break JSON.
fn provider_event(
    body: &str,
    field: Option<&str>,
    fallback: &str,
    token: &str,
    api_error: Option<(&str, &str)>,
) -> Error {
    let (code, message) = api_error.unwrap_or(("PERMISSION_DENIED", PLAYLIST_MESSAGE));
    let mut event = Error::event(code, "");
    let doc = field
        .and_then(|path| {
            JsonDocument::project(body, |safe| {
                let fields = Shape::Object(&[
                    ("error", Shape::Output),
                    ("error_description", Shape::Output),
                ]);
                let raw = fields.read(safe.trim_start_matches([' ', '\t', '\r', '\n']))?;
                Ok(raw.pointer(path).cloned().unwrap_or_default())
            })
            .ok()
        })
        .unwrap_or_else(|| Value::from(fallback).into());
    let redact = !token.is_empty() && {
        let quoted = js_json(&Value::from(token), false);
        fallback.contains(token) || doc.render(false).contains(&quoted[1..quoted.len() - 1])
    };
    let event = doc.map(|value| {
        let reason = if redact { "[token]".into() } else { value };
        // Provider text may contain a literal newline followed by "Suggestion: ".
        // Keep it in the message instead of parsing it as CLI formatting.
        if api_error.is_some() {
            let detail = format!("{message}{}", js_label(&reason));
            event["message"] = if token.is_empty() {
                detail
            } else {
                detail.replace(token, "[token]")
            }
            .into();
        } else {
            event["message"] = message.into();
            event["suggestion"] = reason;
        }
        event
    });
    Error(PROVIDER_EVENT, format!("{code}\n{}", event.render(false)))
}

#[test]
fn playlist_json_redacts_reflected_tokens() {
    let err = provider_event(
        r#"{"error":{"details":["quote\u0022secret"]}}"#,
        Some("/error"),
        "",
        "quote\"secret",
        None,
    );
    let event: Value = serde_json::from_str(err.1.split_once('\n').unwrap().1).unwrap();
    assert_eq!(event["suggestion"], "[token]");
}

// The API sometimes sends an array or a numeric status in place of
// error.message. Follow the fallback order and string conversion in Bun.
pub(super) fn api(
    status: u16,
    method: &str,
    path: &str,
    body: &mut ureq::Body,
    limit: u64,
    json_token: Option<&str>,
) -> Error {
    let mut reader = DiagnosticReader::new(body.with_config().limit(limit * 4).reader(), status);
    let bytes = match response::read_fields_from(&mut reader, limit, "Spotify", DIAGNOSTIC) {
        Ok(bytes) => bytes,
        Err(error) => return error,
    };
    let body = services::fetch_text(&bytes);
    let body = body.as_ref();
    // Diagnostics use String(value), including signed infinities. Fall back
    // to the provider's error fields if unrelated metadata is too deep.
    let raw = JsonDocument::for_display(body)
        .or_else(|_| {
            Shape::Object(DIAGNOSTIC).read(body.trim_start_matches([' ', '\t', '\r', '\n']))
        })
        .unwrap_or_default();
    let reason_field = ["/error/message", "/error_description", "/error"]
        .into_iter()
        .find(|path| raw.pointer(path).is_some_and(js_truthy));
    let suggestion =
        |code, message: &str, help: &str| Error(code, format!("{message}\nSuggestion: {help}"));
    // Bun converts the code even if the raw body contains the marker, but
    // only for these two statuses. A recognized code bypasses the message.
    if matches!(status, 403 | 404) {
        let code = raw
            .pointer("/error/reason")
            .filter(|v| js_truthy(v))
            .unwrap_or(&raw["error"]);
        if let Err(err) = check_interpolation(code) {
            return err;
        }
        if reader.found()
            || js_label(code)
                .as_bytes()
                .windows(reader.marker.len())
                .any(|part| part.eq_ignore_ascii_case(reader.marker))
        {
            return if status == 403 {
                suggestion(
                    "PREMIUM_REQUIRED",
                    "Playback control requires Spotify Premium",
                    "Upgrade the account to Premium, or use read-only commands",
                )
            } else {
                suggestion(
                    "NO_ACTIVE_DEVICE",
                    "No active Spotify device",
                    "Open Spotify on a device, or pass --device",
                )
            };
        }
    }
    let reason = match reason_field.and_then(|path| raw.pointer(path)) {
        Some(value) => {
            if let Err(err) = check_interpolation(value) {
                return err;
            }
            js_label(value)
        }
        None => body.to_owned(),
    };
    let playlist_items = method == "GET"
        && path.starts_with("/playlists/")
        && path.split('?').next().unwrap_or("").ends_with("/items");
    let user_denied = ["not registered", "user may not be registered", "allowlist"]
        .iter()
        .any(|s| reason.to_ascii_lowercase().contains(s));
    match status {
        403 if playlist_items => suggestion(
            "PERMISSION_DENIED",
            "Spotify only returns items for playlists you own or collaborate on.",
            "Use a playlist you own, or ask the owner to add you as a collaborator",
        ),
        403 if user_denied => suggestion(
            "PERMISSION_DENIED",
            "This Spotify user is not allowlisted for the app",
            "Add their email under User Management in the Spotify Developer Dashboard (max 5 users)",
        ),
        403 if path.to_ascii_lowercase().contains("playlist") => match json_token {
            Some(token) => provider_event(body, reason_field, &reason, token, None),
            // An empty array is truthy in JS, even though String([]) is empty.
            None if reason_field.is_some() && reason.is_empty() => Error(
                PROVIDER_EVENT,
                format!("PERMISSION_DENIED\nError [PERMISSION_DENIED]: {PLAYLIST_MESSAGE}\nSuggestion: "),
            ),
            None => suggestion("PERMISSION_DENIED", PLAYLIST_MESSAGE, &reason),
        },
        _ => {
            let code = crate::services::http_code(status);
            let prefix = format!("Spotify API error ({status} {method} {path}): ");
            if let Some(token) = json_token
                && (reason.contains("\nSuggestion: ") || reason.contains(char::REPLACEMENT_CHARACTER))
            {
                return provider_event(body, reason_field, &reason, token, Some((code, &prefix)));
            }
            Error(code, format!("{prefix}{reason}"))
        }
    }
}
pub(super) fn enrich(api: &Api, err: Error) -> Error {
    if err.0 != "NO_ACTIVE_DEVICE" {
        return err;
    }
    let Ok(data) = api.document("/me/player/devices") else {
        return err;
    };
    let Ok(devices) = decode::devices(&data.value) else {
        return err;
    };
    let list = if devices.is_empty() {
        "  (no devices — open Spotify on a phone, desktop, or web player)".to_owned()
    } else {
        let mut lines = Vec::with_capacity(devices.len());
        for d in devices {
            let Ok(device) = output::device(d) else {
                return err;
            };
            let active = if js_truthy(&d["is_active"]) {
                " [active]"
            } else {
                ""
            };
            lines.push(format!("  {}{active}", data.display(&device)));
        }
        lines.join("\n")
    };
    Error(
        "NO_ACTIVE_DEVICE",
        format!(
            "No active Spotify device.\nAvailable devices:\n{list}\nSuggestion: Pass --device <name|id>, or open Spotify on a phone/desktop/web player"
        ),
    )
}

#[test]
fn retry_quota_and_player_errors() {
    use tiny_http::{Header, Response, Server};
    let server = Server::http("127.0.0.1:0").unwrap();
    let base = format!("http://{}", server.server_addr());
    let worker = std::thread::spawn(move || {
        for i in 0..11 {
            let req = server
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap()
                .unwrap();
            let (path, status, body) = match i {
                0 => ("/me", 429, "wait"),
                1 => ("/me", 200, r#"{"id":"demo"}"#),
                2..=5 => ("/limited", 429, "wait"),
                6 => ("/quota", 429, "QUOTA_EXCEEDED"),
                7 => ("/me", 401, "expired fake-access-token"),
                8 => (
                    "/me",
                    401,
                    r#"{"error":{"message":"expired fake\u002daccess-token"}}"#,
                ),
                9 => ("/me/player/pause", 404, "NO_ACTIVE_DEVICE"),
                _ => (
                    "/me/player/devices",
                    200,
                    r#"{"devices":[{"id":"room","name":"Bureau","type":"Speaker","is_active":true}]}"#,
                ),
            };
            assert_eq!(req.url(), path);
            req.respond(
                Response::from_string(body)
                    .with_status_code(status)
                    .with_header(Header::from_bytes("Retry-After", "0").unwrap()),
            )
            .unwrap();
        }
    });
    let client = Api {
        agent: services::http_agent(None),
        base: &base,
        token: "fake-access-token".into(),
        json_errors: false,
    };
    assert_eq!(client.get("/me").unwrap()["id"], "demo");
    assert_eq!(client.get("/limited").unwrap_err().0, "RATE_LIMITED");
    assert_eq!(client.get("/quota").unwrap_err().0, "QUOTA_EXCEEDED");
    for _ in 0..2 {
        let err = client.get("/me").unwrap_err();
        assert_eq!(err.0, "AUTH_FAILED");
        assert_eq!(err.1, "Spotify API error (401 GET /me): expired [token]");
    }
    let err = client
        .call("PUT", "/me/player/pause", Value::Null)
        .unwrap_err();
    let err = enrich(&client, err);
    assert_eq!(err.0, "NO_ACTIVE_DEVICE");
    assert!(err.1.contains("Bureau (Speaker) id=room [active]"));
    worker.join().unwrap()
}
