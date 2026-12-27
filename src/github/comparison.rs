use super::*;
use crate::plugins::{Context, github_vault};

fn invoke() -> Result<()> {
    let base = std::env::var("GH_FIXTURE").unwrap();
    assert!(base.starts_with("http://127.0.0.1:"));
    let op = std::env::var("GH_OPERATION").unwrap();
    if op == "signin" {
        let c = sign_in(
            &base,
            &format!("{base}/login/oauth/access_token"),
            "demo-id",
            "demo-secret",
            "fixture-code",
            "http://localhost:3000/callback",
        )?;
        println!("{c}");
        return Ok(());
    }
    let vault: Value = serde_json::from_str(&std::env::var("GH_DATA").unwrap()).unwrap();
    let repo = std::env::var("GH_REPO").unwrap();
    let args = Args::parse(&crate::catalog::load(), &["github", &op, &repo])?;
    let ctx = Context {
        remote: std::env::var_os("GH_REMOTE").is_some(),
        args: &args,
        service: "github",
        profile: "demo",
        credentials: &vault["credentials"]["github"]["demo"],
        read_only: std::env::var_os("GH_READ_ONLY").is_some(),
    };
    github_vault::change(&ctx, &base, || crate::vault::github_export(&vault))
}
#[test]
#[ignore = "Docker subprocess with loopback GitHub fixture"]
fn fixture() {
    println!("BEGIN OUTPUT");
    if let Err(Error(code, msg)) = invoke() {
        eprintln!("{code}: {msg}")
    }
    println!("END OUTPUT");
}
#[test]
#[ignore = "Docker with pinned Bun reference"]
fn compare_bun_github() {
    let status = std::process::Command::new("bun")
        .arg("tests/github.ts")
        .env("RUST_TEST_BIN", std::env::current_exe().unwrap())
        .status()
        .unwrap();
    assert!(status.success())
}

#[test]
#[ignore = "Docker with both vault daemons and loopback OAuth providers"]
fn compare_bun_hub_signin() {
    let _callback = crate::oauth::CALLBACK_TEST
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    assert!(
        std::process::Command::new("bun")
            .arg("tests/hub-signin.ts")
            .env("RUST_TEST_BIN", std::env::current_exe().unwrap())
            .status()
            .unwrap()
            .success()
    )
}

#[test]
#[ignore = "GitHub sign-in subprocess"]
fn signin_cli() {
    let args: Vec<String> = serde_json::from_str(&std::env::var("GH_ARGS").unwrap()).unwrap();
    println!("BEGIN OUTPUT");
    crate::cli_main(&args.iter().map(String::as_str).collect::<Vec<_>>());
    std::process::exit(0)
}

#[test]
#[ignore = "Docker with pinned Bun reference"]
fn compare_bun_github_signin() {
    let _callback = crate::oauth::CALLBACK_TEST
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    for suite in ["tests/github-signin.ts", "tests/github-bulk-renewal.ts"] {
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
fn compare_bun_github_vault() {
    assert!(
        std::process::Command::new("bun")
            .arg("tests/github-vault.ts")
            .env("RUST_TEST_BIN", std::env::current_exe().unwrap())
            .status()
            .unwrap()
            .success()
    )
}
