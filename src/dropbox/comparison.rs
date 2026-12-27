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
                let stored = argv.get(1).map(|raw| serde_json::from_str(raw).unwrap());
                auth::refresh_at(&endpoint, stored.as_ref().unwrap_or(&credentials))
            };
            result.map(|v| println!("{v}"))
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

#[test]
#[ignore = "Dropbox sign-in subprocess"]
fn signin_cli() {
    let args: Vec<String> = serde_json::from_str(&std::env::var("DROPBOX_ARGS").unwrap()).unwrap();
    println!("BEGIN OUTPUT");
    crate::cli_main(&args.iter().map(String::as_str).collect::<Vec<_>>());
    std::process::exit(0)
}

#[test]
#[ignore = "Docker with pinned Bun reference"]
fn compare_bun_dropbox_signin() {
    assert!(
        std::process::Command::new("bun")
            .arg("tests/dropbox-signin.ts")
            .env("RUST_TEST_BIN", std::env::current_exe().unwrap())
            .status()
            .unwrap()
            .success()
    )
}

#[test]
#[ignore = "Docker with pinned Bun reference"]
fn compare_bun_dropbox_transfers() {
    assert!(
        std::process::Command::new("bun")
            .arg("tests/dropbox-transfers.ts")
            .env("RUST_TEST_BIN", std::env::current_exe().unwrap())
            .status()
            .unwrap()
            .success()
    )
}
