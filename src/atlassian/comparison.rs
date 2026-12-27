use super::*;
use crate::lifecycle::Refresh;
struct Target(Value);
impl profiles::Target for Target {
    fn data_mut(&mut self) -> &mut Value {
        &mut self.0
    }
    fn persist(&mut self, _: &str, _: &str, _: bool) -> Result<()> {
        Ok(())
    }
}

fn invoke() -> Result<Value> {
    let base = std::env::var("ATL_BASE").unwrap();
    assert!(base.starts_with("http://127.0.0.1:"));
    let svc = std::env::var("ATL_SERVICE").unwrap();
    let op = std::env::var("ATL_OP").unwrap();
    let c: Value = serde_json::from_str(&std::env::var("ATL_INPUT").unwrap()).unwrap();
    let token = format!("{base}/oauth/token");
    match op.as_str() {
        "setup" | "renew" => {
            let mut store = Target(json!({}));
            let mut args = Args::parse(
                &crate::catalog::load(),
                &["profile", "add", &svc, "--no-browser"],
            )?;
            if op == "renew" {
                args.flags.insert("renewal".into(), vec!["true".into()]);
            }
            let setup = auth::setup_at(
                &args,
                &token,
                &format!("{base}/oauth/token/accessible-resources"),
            )?;
            if op == "renew" {
                return Ok(auth::replace_grant(&c, setup.credentials));
            }
            setup.save(&mut store, &svc, &args)?;
            let profile = text(&store.0["config"]["profiles"][&svc][0], "name").to_owned();
            Ok(store.0["credentials"][&svc][profile].take())
        }
        "validate" => Ok(crate::status::validation_info(validate_at(&base, &svc, &c))),
        _ => {
            let policy = match op.as_str() {
                "local" => Refresh::Local,
                "hub" => Refresh::Hub,
                _ => Refresh::Forced,
            };
            Ok(auth::refresh_at(&token, &c, policy)?.unwrap_or(Value::Null))
        }
    }
}
#[test]
#[ignore = "Docker subprocess with loopback Atlassian API"]
fn fixture() {
    let result = match invoke() {
        Ok(mut data) => {
            if let Some(expiry) = data["expiryDate"].as_i64() {
                data["expiryDate"] =
                    ((expiry - chrono::Utc::now().timestamp_millis() + 500) / 1000).into();
            }
            data
        }
        Err(Error(code, detail)) => json!({"error":code,"detail":detail}),
    };
    println!("RESULT {result}");
}
#[test]
#[ignore = "Docker with pinned Bun reference"]
fn compare_bun_atlassian_auth() {
    let _callback = crate::oauth::CALLBACK_TEST
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let status = std::process::Command::new("bun")
        .arg("tests/atlassian-auth.ts")
        .env("RUST_TEST_BIN", std::env::current_exe().unwrap())
        .status()
        .unwrap();
    assert!(status.success())
}

fn command() -> Result<()> {
    let base = std::env::var("ATL_BASE").unwrap();
    assert!(base.starts_with("http://127.0.0.1:"));
    let argv: Vec<String> = serde_json::from_str(&std::env::var("ATL_ARGS").unwrap()).unwrap();
    let mut args = Args::parse(
        &crate::catalog::load(),
        &argv.iter().map(String::as_str).collect::<Vec<_>>(),
    )?;
    prepare(&mut args)?;
    let ctx = Context {
        remote: std::env::var_os("ATL_REMOTE").is_some(),
        args: &args,
        service: &argv[0],
        profile: "demo",
        credentials: &json!({"accessToken":"fixture-bearer","cloudId":"team","siteUrl":"https://team.example.org"}),
        read_only: std::env::var_os("ATL_READ_ONLY").is_some(),
    };
    run_at(&ctx, &base)
}
#[test]
#[ignore = "Docker subprocess with loopback Atlassian API"]
fn command_fixture() {
    println!("BEGIN OUTPUT");
    if let Err(Error(code, msg)) = command() {
        eprintln!("{code}: {msg}")
    }
    println!("END OUTPUT");
}
#[test]
#[ignore = "Docker with pinned Bun reference"]
fn compare_bun_jira() {
    let status = std::process::Command::new("bun")
        .arg("tests/jira.ts")
        .env("RUST_TEST_BIN", std::env::current_exe().unwrap())
        .status()
        .unwrap();
    assert!(status.success())
}
#[test]
#[ignore = "Docker with pinned Bun reference"]
fn compare_bun_confluence() {
    let status = std::process::Command::new("bun")
        .arg("tests/confluence.ts")
        .env("RUST_TEST_BIN", std::env::current_exe().unwrap())
        .status()
        .unwrap();
    assert!(status.success())
}

#[test]
#[ignore = "Subprocess for the Atlassian sign-in comparison"]
fn signin_cli() {
    let args: Vec<String> = serde_json::from_str(&std::env::var("ATL_ARGS").unwrap()).unwrap();
    println!("BEGIN OUTPUT");
    crate::cli_main(&args.iter().map(String::as_str).collect::<Vec<_>>());
    std::process::exit(0)
}
