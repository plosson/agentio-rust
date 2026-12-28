#[test]
#[ignore = "Status CLI subprocess with loopback APIs"]
fn probe_cli() {
    let args: Vec<String> = serde_json::from_str(&std::env::var("STATUS_ARGS").unwrap()).unwrap();
    println!("BEGIN OUTPUT");
    // The test runner bypasses main's single-threaded startup. Supply the
    // resident password directly without mutating its process environment.
    let password = std::env::var("STATUS_DAEMON_PASSWORD")
        .ok()
        .filter(|s| !s.is_empty())
        .map(zeroize::Zeroizing::new);
    crate::dispatch_cli(
        &args.iter().map(String::as_str).collect::<Vec<_>>(),
        password,
    );
    std::process::exit(0)
}

#[test]
#[ignore = "Docker with pinned Bun reference"]
fn compare_bun_local_dashboard() {
    for suite in ["tests/local-dashboard.ts", "tests/spotify-dashboard.ts"] {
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

#[test]
#[ignore = "Docker with pinned Bun reference"]
fn compare_bun_account_status() {
    assert!(
        std::process::Command::new("bun")
            .arg("tests/account-status.ts")
            .env("RUST_TEST_BIN", std::env::current_exe().unwrap())
            .status()
            .unwrap()
            .success()
    )
}
