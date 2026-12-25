#[test]
#[ignore = "subprocess entry point for tests/revolut-cli.ts"]
fn fixture() {
    let args: Vec<String> = serde_json::from_str(&std::env::var("REVOLUT_CASE").unwrap()).unwrap();
    assert!(
        args[0] == "revolut"
            || args.starts_with(&["profile".into(), "reauth".into(), "revolut".into()])
    );
    println!("BEGIN OUTPUT");
    crate::cli_main(&args.iter().map(String::as_str).collect::<Vec<_>>());
    std::process::exit(0)
}

#[test]
#[ignore = "requires the pinned Bun reference in Docker"]
fn compare_bun_revolut() {
    assert!(
        std::process::Command::new("bun")
            .arg("tests/revolut-cli.ts")
            .env("RUST_TEST_BIN", std::env::current_exe().unwrap())
            .status()
            .unwrap()
            .success()
    )
}
