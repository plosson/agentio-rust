#[test]
#[ignore = "child process for Docker Falco tests"]
fn fixture() {
    let args: Vec<String> = serde_json::from_str(&std::env::var("FALCO_CASE").unwrap()).unwrap();
    assert!(
        args[0] == "falco"
            || args.starts_with(&["profile".into(), "reauth".into(), "falco".into()])
    );
    println!("BEGIN OUTPUT");
    crate::cli_main(&args.iter().map(String::as_str).collect::<Vec<_>>());
    std::process::exit(0)
}

fn compare(script: &str) {
    assert!(
        std::process::Command::new("bun")
            .arg(script)
            .env("RUST_TEST_BIN", std::env::current_exe().unwrap())
            .status()
            .unwrap()
            .success()
    )
}

#[test]
#[ignore = "uses the pinned Bun source in Docker"]
fn compare_bun_falco() {
    compare("tests/falco-cli.ts")
}

#[test]
#[ignore = "uses the pinned Bun source in Docker"]
fn compare_bun_falco_peppol() {
    compare("tests/falco-peppol.ts")
}

#[test]
#[ignore = "uses the pinned Bun source in Docker"]
fn compare_bun_falco_auth() {
    compare("tests/falco-auth.ts")
}

#[test]
#[ignore = "Loopback hub for Falco rotation comparisons"]
fn hub_fixture() {
    crate::cli_main(&[
        "daemon",
        "start",
        "--json",
        "--host",
        "127.0.0.1",
        "--port",
        "0",
    ]);
}

#[test]
#[ignore = "uses the pinned Bun source in Docker"]
fn compare_bun_falco_hub() {
    compare("tests/falco-hub.ts");
    compare("tests/falco-renewal.ts")
}
