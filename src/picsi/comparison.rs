#[test]
#[ignore = "child process for Docker Picsi tests"]
fn fixture() {
    let args: Vec<String> = serde_json::from_str(&std::env::var("PICSI_CASE").unwrap()).unwrap();
    assert_eq!(args[0], "picsi");
    run(args)
}

#[test]
#[ignore = "Picsi sign-in subprocess"]
fn signin_cli() {
    let args: Vec<String> = serde_json::from_str(&std::env::var("PICSI_ARGS").unwrap()).unwrap();
    assert_eq!(args[..3], ["profile", "reauth", "picsi"]);
    run(args)
}

fn run(args: Vec<String>) {
    println!("BEGIN OUTPUT");
    crate::cli_main(&args.iter().map(String::as_str).collect::<Vec<_>>());
    std::process::exit(0)
}

#[test]
#[ignore = "uses the pinned Bun source in Docker"]
fn compare_bun_picsi() {
    assert!(
        std::process::Command::new("bun")
            .arg("tests/picsi.ts")
            .env("RUST_TEST_BIN", std::env::current_exe().unwrap())
            .status()
            .unwrap()
            .success()
    )
}
