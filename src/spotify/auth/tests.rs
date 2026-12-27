use super::*;
use crate::lifecycle::Refresh;
use tiny_http::{Response, Server};

fn fixture(status: u16, response: Value) -> Result<Value> {
    let server = Server::http("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}/token", server.server_addr());
    let worker = std::thread::spawn(move || {
        let mut req = server
            .recv_timeout(std::time::Duration::from_secs(3))
            .unwrap()
            .unwrap();
        assert_eq!(req.url(), "/token");
        assert_eq!(req.method().as_str(), "POST");
        let mut form = String::new();
        req.as_reader().read_to_string(&mut form).unwrap();
        let fields = url::form_urlencoded::parse(form.as_bytes())
            .collect::<std::collections::HashMap<_, _>>();
        assert_eq!(fields["grant_type"], "refresh_token");
        assert_eq!(fields["refresh_token"], "old-refresh");
        assert_eq!(fields["client_id"], "demo");
        req.respond(Response::from_string(response.to_string()).with_status_code(status))
            .unwrap();
    });
    let signed_in = (Utc::now() - chrono::Duration::days(21)).to_rfc3339();
    let credentials = json!({"authorizedAt":signed_in,"clientId":"demo","refreshToken":"old-refresh","accessToken":"old-access","expiryDate":0,"scopes":["read"],"readOnly":true});
    let result = refresh_at(&credentials, Refresh::Local, &endpoint);
    worker.join().unwrap();
    let updated = result?.unwrap();
    assert_eq!(updated["authorizedAt"], signed_in);
    assert_eq!(updated["readOnly"], true);
    assert_eq!(updated["accessToken"], "new-access");
    let ms = updated["expiryDate"].as_i64().unwrap() - Utc::now().timestamp_millis();
    assert!((3_590_000..=3_600_000).contains(&ms));
    Ok(updated)
}

#[test]
fn refresh_rotation_preserves_authorization() {
    for scope in [Value::Null, json!("")] {
        let result = fixture(
            200,
            json!({"access_token":"new-access","expires_in":3600,"scope":scope}),
        )
        .unwrap();
        assert_eq!(result["refreshToken"], "old-refresh");
        assert_eq!(result["scopes"], json!(["read"]));
    }
    let rotated=fixture(200,json!({"access_token":"new-access","refresh_token":"new-refresh","expires_in":3600,"scope":"read library"})).unwrap();
    assert_eq!(rotated["refreshToken"], "new-refresh");
    assert_eq!(rotated["scopes"], json!(["read", "library"]));
}
#[test]
fn token_errors_and_expired_sign_in() {
    let expired_credentials = json!({"clientId":"demo","refreshToken":"old-refresh","authorizedAt":"2020-01-01T00:00:00.000Z"});
    let err = refresh_at(&expired_credentials, Refresh::Forced, "http://127.0.0.1:0").unwrap_err();
    assert_eq!(err.0, "AUTH_EXPIRED");
    assert_eq!(
        validate("spotify", &expired_credentials).unwrap_err().1,
        "Spotify sign-in expired on 2020-07-01T00:00:00.000Z — reauth required"
    );
    for status in [200, 400] {
        let err = fixture(status, json!({"error":"invalid_grant"})).unwrap_err();
        assert_eq!(err.0, "AUTH_EXPIRED");
        assert!(err.1.contains("agentio profile reauth spotify"));
    }
    for (status, code) in [
        (400, "API_ERROR"),
        (401, "AUTH_FAILED"),
        (403, "PERMISSION_DENIED"),
        (429, "RATE_LIMITED"),
        (500, "API_ERROR"),
    ] {
        let err = fixture(
            status,
            json!({"error":"failed","error_description":"rejected old-refresh"}),
        )
        .unwrap_err();
        assert_eq!(err.0, code);
        assert!(err.1.contains("rejected [redacted]"));
        assert!(!err.1.contains("old-refresh"));
    }
}

#[test]
fn imported_sign_in_dates_and_expiry_boundaries() {
    for date in [
        "2020-01-01",
        "2020-01-01T04:30:00+0430",
        "Wed, 01 Jan 2020 00:00:00 GMT",
        "01-Jan-2020 00:00 UTC",
        "2020/01/01 04:30:00+0430",
        "1/1/2020, 12:00 AM GMT",
    ] {
        let c = json!({"authorizedAt":date,"clientId":"demo","refreshToken":"fixture"});
        let end = expiry(&c).unwrap();
        assert_eq!(end.iso().unwrap(), "2020-07-01T00:00:00.000Z");
        assert_eq!(SignIn::at(end, end.0), SignIn::Expired);
        let warning = end.0 - 14 * DAY_MS;
        assert_eq!(SignIn::at(end, warning), SignIn::Warning);
        assert_eq!(SignIn::at(end, warning - 1), SignIn::Fresh);
        for policy in [Refresh::Forced, Refresh::Hub, Refresh::Local] {
            assert_eq!(
                refresh_at(&c, policy, "http://127.0.0.1:0").unwrap_err().0,
                "AUTH_EXPIRED"
            );
        }
    }
}

#[test]
#[ignore = "CLI subprocess for the offline Spotify sign-in comparison"]
fn cli() {
    let args: Vec<String> = serde_json::from_str(&std::env::var("SPOTIFY_ARGS").unwrap()).unwrap();
    println!("BEGIN OUTPUT");
    crate::cli_main(&args.iter().map(String::as_str).collect::<Vec<_>>());
    std::process::exit(0)
}

#[test]
#[ignore = "Docker with the pinned Bun reference"]
fn compare_bun_spotify_auth() {
    for suite in [
        "tests/spotify-auth.ts",
        "tests/spotify-playback.ts",
        "tests/spotify-hub.ts",
    ] {
        assert!(
            std::process::Command::new("bun")
                .arg(suite)
                .env("RUST_TEST_BIN", std::env::current_exe().unwrap())
                .status()
                .unwrap()
                .success(),
            "{suite}"
        );
    }
}
