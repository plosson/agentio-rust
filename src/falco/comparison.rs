#[test]
#[ignore = "child process for Docker Falco tests"]
fn fixture() {
    let args: Vec<String> = serde_json::from_str(&std::env::var("FALCO_CASE").unwrap()).unwrap();
    assert_eq!(args[0], "falco");
    println!("BEGIN OUTPUT");
    crate::cli_main(&args.iter().map(String::as_str).collect::<Vec<_>>());
    std::process::exit(0)
}

#[test]
#[ignore = "uses the pinned Bun source in Docker"]
fn compare_bun_falco() {
    assert!(
        std::process::Command::new("bun")
            .arg("tests/falco-cli.ts")
            .env("RUST_TEST_BIN", std::env::current_exe().unwrap())
            .status()
            .unwrap()
            .success()
    )
}
