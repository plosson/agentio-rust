use super::*;

pub(super) fn network(target: &str, error: ureq::Error) -> Error {
    let detail = crate::services::transport_detail(error);
    Error("NETWORK_ERROR", format!("Could not reach {target}{detail}"))
}

pub(super) fn invalid_response(raw: &str, err: &serde_json::Error, token: &str) -> Error {
    let mut message = if raw.trim_start().starts_with('<') {
        "JSON Parse error: Unrecognized token '<'".to_owned()
    } else {
        format!("JSON Parse error: {}", json_error(raw, err))
    };
    if !token.is_empty() {
        message = message.replace(token, "[token]");
    }
    Error("UNKNOWN_ERROR", message)
}

// The API sometimes sends an array or a numeric status in place of
// error.message. Follow the fallback order and string conversion in Bun.
fn present(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(false) => false,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

fn describe(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        Value::Object(_) => "[object Object]".into(),
        Value::Array(values) => values.iter().map(describe).collect::<Vec<_>>().join(","),
        _ => value.to_string(),
    }
}

pub(super) fn api(status: u16, method: &str, path: &str, body: &str) -> Error {
    let raw: Value = serde_json::from_str(body).unwrap_or_default();
    let reason = [
        raw.pointer("/error/message"),
        raw.get("error_description"),
        raw.get("error"),
    ]
    .into_iter()
    .flatten()
    .find(|v| present(v))
    .map(describe)
    .unwrap_or_else(|| body.to_owned());
    let lower = body.to_ascii_lowercase();
    // Decode escaped reason codes before deciding whether to suggest a
    // Premium upgrade or query the current list of playback devices.
    let provider_code = raw
        .pointer("/error/reason")
        .filter(|v| present(v))
        .or_else(|| raw.get("error"))
        .map(describe)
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
        429 if lower.contains("quota_exceeded") => suggestion(
            "QUOTA_EXCEEDED",
            "Spotify API quota exceeded for this app",
            "Wait for the quota window to reset, or reduce request volume",
        ),
        429 => Error(
            "RATE_LIMITED",
            "Spotify rate limit exceeded after 3 retries".into(),
        ),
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
    let Ok(data) = api.get("/me/player/devices") else {
        return err;
    };
    let devices = items(&data, "devices");
    let list = if devices.is_empty() {
        "  (no devices — open Spotify on a phone, desktop, or web player)".to_owned()
    } else {
        devices
            .iter()
            .map(|d| {
                format!(
                    "  {}{}",
                    output::device(d),
                    if d["is_active"] == true {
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
        token: "fake-access-token",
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
