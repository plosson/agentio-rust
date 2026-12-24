use super::*;

#[test]
#[ignore = "Docker subprocess with loopback Dropbox API"]
fn fixture() {
    let base = std::env::var("DROPBOX_FIXTURE").unwrap();
    assert!(base.starts_with("http://127.0.0.1:"));
    let argv: Vec<String> = serde_json::from_str(&std::env::var("DROPBOX_ARGS").unwrap()).unwrap();
    let credentials = json!({"accessToken":"fixture-bearer","refreshToken":"fixture-refresh","appKey":"demo","accountId":"owner","email":"user@example.org"});
    println!("BEGIN OUTPUT");
    let result = match argv[0].as_str() {
        "authorize" => {
            println!("{}", auth::authorize_url("demo key", "challenge"));
            Ok(())
        }
        "initial" | "refresh" => {
            let endpoint = format!("{base}/oauth2/token");
            let result = if argv[0] == "initial" {
                auth::initial_at(&endpoint, "demo", "fixture-code", "fixture-verifier")
            } else {
                auth::refresh_at(&endpoint, &credentials)
            };
            result.map(|mut v| {
                let ms = v["expiryDate"].as_i64().unwrap() - chrono::Utc::now().timestamp_millis();
                v["expiryDate"] = ((ms + 500) / 1000).into();
                println!("{v}");
            })
        }
        _ => {
            let args = Args::parse(
                &crate::catalog::load(),
                &argv.iter().map(String::as_str).collect::<Vec<_>>(),
            )
            .unwrap();
            let ctx = Context {
                remote: std::env::var_os("DROPBOX_REMOTE").is_some(),
                args: &args,
                service: "dropbox",
                profile: "demo",
                read_only: std::env::var_os("DROPBOX_READ_ONLY").is_some(),
                credentials: &credentials,
            };
            let mut api = Api::new(&credentials).unwrap();
            let rpc = format!("{base}/rpc/2");
            let content = format!("{base}/content/2");
            api.rpc = &rpc;
            api.content = &content;
            execute(&ctx, &api)
        }
    };
    if let Err(Error(code, msg)) = result {
        eprintln!("{code}: {msg}")
    }
    println!("END OUTPUT");
}
#[test]
#[ignore = "Docker with pinned Bun reference"]
fn compare_bun_dropbox() {
    let status = std::process::Command::new("bun")
        .arg("tests/dropbox.ts")
        .env("RUST_TEST_BIN", std::env::current_exe().unwrap())
        .status()
        .unwrap();
    assert!(status.success())
}
