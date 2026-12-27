use super::*;

pub(super) fn invalid_response(raw: &str, err: &serde_json::Error, token: &str) -> Error {
    let mut message = crate::services::json_parse_error(raw, err);
    if !token.is_empty() {
        message = message.replace(token, "[token]");
    }
    Error("UNKNOWN_ERROR", message)
}

// A 429 may include a large diagnostic, but only the literal marker matters.
// Consume the complete response before deciding whether to replay a write.
pub(super) fn check_quota(mut body: impl std::io::Read) -> Result<()> {
    const MARKER: &[u8] = b"QUOTA_EXCEEDED";
    let mut buffer = [0; 16384];
    let mut matched = 0;
    loop {
        let n = body
            .read(&mut buffer)
            .map_err(|e| services::response_read_error(e.into(), "Spotify"))?;
        if n == 0 {
            break;
        }
        if matched == MARKER.len() {
            continue;
        }
        for &byte in &buffer[..n] {
            let byte = byte.to_ascii_uppercase();
            // Q occurs only at the start, so no other prefix can overlap.
            if byte == MARKER[matched] {
                matched += 1;
                if matched == MARKER.len() {
                    break;
                }
            } else {
                matched = usize::from(byte == MARKER[0]);
            }
        }
    }
    if matched == MARKER.len() {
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
pub(super) const DIAGNOSTIC: Shape = Shape::Object(&[
    (
        "error",
        Shape::Object(&[("message", Shape::Display), ("reason", Shape::Display)]),
    ),
    ("error_description", Shape::Display),
]);

// The API sometimes sends an array or a numeric status in place of
// error.message. Follow the fallback order and string conversion in Bun.
pub(super) fn api(status: u16, method: &str, path: &str, body: &str) -> Error {
    // Diagnostics use String(value), including signed infinities. Fall back
    // to the provider's error fields if unrelated metadata is too deep.
    let raw = JsonDocument::for_display(body)
        .or_else(|_| DIAGNOSTIC.read(body.trim_start_matches([' ', '\t', '\r', '\n'])))
        .unwrap_or_default();
    let reason = [
        raw.pointer("/error/message"),
        raw.get("error_description"),
        raw.get("error"),
    ]
    .into_iter()
    .flatten()
    .find(|v| js_truthy(v))
    .map(js_label)
    .unwrap_or_else(|| body.to_owned());
    let lower = body.to_ascii_lowercase();
    // Decode escaped reason codes before deciding whether to suggest a
    // Premium upgrade or query the current list of playback devices.
    let provider_code = raw
        .pointer("/error/reason")
        .filter(|v| js_truthy(v))
        .or_else(|| raw.get("error"))
        .map(js_label)
        .unwrap_or_default()
        .to_ascii_lowercase();
    let suggestion =
        |code, message: &str, help: &str| Error(code, format!("{message}\nSuggestion: {help}"));
    let playlist_items = method == "GET"
        && path.starts_with("/playlists/")
        && path.split('?').next().unwrap_or("").ends_with("/items");
    let user_denied = ["not registered", "user may not be registered", "allowlist"]
        .iter()
        .any(|s| reason.to_ascii_lowercase().contains(s));
    match status {
        403 if lower.contains("premium_required") || provider_code.contains("premium_required") => {
            suggestion(
                "PREMIUM_REQUIRED",
                "Playback control requires Spotify Premium",
                "Upgrade the account to Premium, or use read-only commands",
            )
        }
        404 if lower.contains("no_active_device") || provider_code.contains("no_active_device") => {
            suggestion(
                "NO_ACTIVE_DEVICE",
                "No active Spotify device",
                "Open Spotify on a device, or pass --device",
            )
        }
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
        403 if path.to_ascii_lowercase().contains("playlist") => suggestion(
            "PERMISSION_DENIED",
            "Spotify only allows reading or changing playlists you own or collaborate on.",
            &reason,
        ),
        _ => {
            let code = crate::services::http_code(status);
            Error(
                code,
                format!("Spotify API error ({status} {method} {path}): {reason}"),
            )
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
        devices
            .iter()
            .map(|d| {
                format!(
                    "  {}{}",
                    data.display(&output::device(d)),
                    if js_truthy(&d["is_active"]) {
                        " [active]"
                    } else {
                        ""
                    }
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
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
        base: &base,
        token: "fake-access-token".into(),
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
