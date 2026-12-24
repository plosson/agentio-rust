use crate::{cli::*, google::text, plugins::Context, profiles, services};
use aes_gcm::aead::OsRng;
use base64::{Engine, engine::general_purpose::STANDARD};
use crypto_box::PublicKey;
use serde_json::{Value, json};
const API: &str = "https://api.github.com";
fn user(c: &Value) -> Result<Value> {
    let u = services::request(
        "GET",
        &format!("{API}/user"),
        c["accessToken"].as_str(),
        Value::Null,
    )?;
    if text(&u, "login").is_empty() {
        return Err(config("Missing GitHub login"));
    }
    Ok(u)
}
pub fn validate(_: &str, c: &Value) -> Result<String> {
    Ok(text(&user(c)?, "login").into())
}
pub fn renew(a: &Args, id: &str, _: &Value) -> Result<Value> {
    eprintln!("\nRe-authenticating github / {id}...");
    let next = profiles::renew_via_setup(a, id, &[])?;
    eprintln!("  Done ({})", text(&next, "username"));
    Ok(next)
}
pub fn setup(store: &mut dyn profiles::Target, a: &Args) -> Result<()> {
    let setting = |k: &str| {
        std::env::var(k)
            .ok()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| config(format!("Set {k} for GitHub OAuth")))
    };
    let id = setting("AGENTIO_GITHUB_CLIENT_ID")?;
    let secret = setting("AGENTIO_GITHUB_CLIENT_SECRET")?;
    let (code, redirect) = crate::oauth::authorize(
        "GitHub",
        a.has("no-browser"),
        0,
        "https://github.com/login/oauth/authorize",
        vec![("client_id", id.clone()), ("scope", "repo".into())],
    )?;
    let token = services::request(
        "POST",
        "https://github.com/login/oauth/access_token",
        None,
        json!({"client_id":id,"client_secret":secret,"code":code,"redirect_uri":redirect}),
    )?;
    let access = token["access_token"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| Error("AUTH_FAILED", "GitHub sign-in failed".into()))?;
    let u = user(&json!({"accessToken":access}))?;

    profiles::add(
        store,
        a,
        "github",
        text(&u, "login"),
        json!({"accessToken":access,"username":u["login"],"email":u["email"]}),
        Some(r#"Install secrets: agentio github install owner/repo"#),
    )?;
    Ok(())
}
fn endpoint(ctx: &Context, base: &str) -> Result<String> {
    let repo = ctx.args.arg(0)?;
    let parts = repo.split('/').collect::<Vec<_>>();
    if parts.len() != 2
        || parts.iter().any(|s| {
            matches!(*s, "" | "." | "..")
                || !s
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        })
    {
        return Err(invalid(format!("Invalid repository format: \"{repo}\"")));
    }
    Ok(format!("{base}/repos/{repo}/actions/secrets"))
}
fn sealed(key: &Value, secret: &str) -> Result<Value> {
    let bad = || config("Invalid GitHub Actions public key");
    let raw = STANDARD.decode(text(key, "key")).map_err(|_| bad())?;
    let public = PublicKey::from_slice(&raw).map_err(|_| bad())?;
    let ciphertext = public
        .seal(&mut OsRng, secret.as_bytes())
        .map_err(|_| config("Could not encrypt GitHub secret"))?;
    Ok(
        json!({"encrypted_value":STANDARD.encode(ciphertext),"key_id":key["key_id"].as_str().ok_or_else(bad)?}),
    )
}
fn change(ctx: &Context, base: &str, values: Option<[&str; 2]>) -> Result<()> {
    let url = endpoint(ctx, base)?;
    let repo = ctx.args.arg(0)?;
    let install = values.is_some();
    ctx.writable(if install {
        "install secrets"
    } else {
        "uninstall secrets"
    })?;
    let token = ctx.credentials["accessToken"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| config("Missing GitHub token"))?;
    eprintln!("Using GitHub profile: {}", ctx.profile);
    eprintln!(
        "{}: {repo}\n",
        if install {
            "Installing secrets to"
        } else {
            "Removing secrets from"
        }
    );
    for (i, name) in ["AGENTIO_KEY", "AGENTIO_CONFIG"].iter().enumerate() {
        let path = format!("{url}/{name}");
        if let Some(values) = values {
            eprintln!("Setting {name}...");
            let public = services::request(
                "GET",
                &format!("{url}/public-key"),
                Some(token),
                Value::Null,
            )?;
            services::request("PUT", &path, Some(token), sealed(&public, values[i])?)?;
        } else {
            eprintln!("Deleting {name}...");
            services::request("DELETE", &path, Some(token), Value::Null)?;
        }
    }
    if install {
        println!(
            "\nInstalled AGENTIO_KEY and AGENTIO_CONFIG to {repo}\n\nIn your GitHub Actions workflow, use:\n  env:"
        );
        for name in ["AGENTIO_KEY", "AGENTIO_CONFIG"] {
            println!("    {name}: {}{{{{ secrets.{name} }}}}", '$')
        }
    } else {
        println!("\nRemoved AGENTIO_KEY and AGENTIO_CONFIG from {repo}")
    }
    Ok(())
}
pub fn install(ctx: &Context, key: &str, config: &str) -> Result<()> {
    change(ctx, API, Some([key, config]))
}
pub fn uninstall(ctx: &Context) -> Result<()> {
    if ctx.op() != "uninstall" {
        return Err(invalid("Unknown GitHub command"));
    }
    change(ctx, API, None)
}

#[test]
fn actions_secret_lifecycle() {
    use crypto_box::SecretKey;
    use tiny_http::{Response, Server};
    let server = Server::http("127.0.0.1:0").unwrap();
    let base = format!("http://{}", server.server_addr());
    let worker = std::thread::spawn(move || {
        let sk = SecretKey::generate(&mut OsRng);
        let pk = json!({"key_id":"fixture","key":STANDARD.encode(sk.public_key().as_bytes())});
        let root = "/repos/owner/repo/actions/secrets";
        for (method, path, expected) in [
            ("GET", "public-key", ""),
            ("PUT", "AGENTIO_KEY", "fake key"),
            ("GET", "public-key", ""),
            ("PUT", "AGENTIO_CONFIG", "synthetic config"),
            ("DELETE", "AGENTIO_KEY", ""),
            ("DELETE", "AGENTIO_CONFIG", ""),
        ] {
            let mut req = server
                .recv_timeout(std::time::Duration::from_secs(3))
                .unwrap()
                .unwrap();
            assert_eq!(req.url(), format!("{root}/{path}"));
            assert_eq!(req.method().as_str(), method);
            assert!(
                req.headers()
                    .iter()
                    .any(|h| h.field.equiv("Authorization") && h.value.as_str() == "Bearer sample")
            );
            if method == "PUT" {
                let body = serde_json::from_reader::<_, Value>(req.as_reader()).unwrap();
                assert_eq!(body["key_id"], "fixture");
                let ciphertext = STANDARD.decode(text(&body, "encrypted_value")).unwrap();
                assert_eq!(sk.unseal(&ciphertext).unwrap(), expected.as_bytes());
            }
            if method == "GET" {
                req.respond(Response::from_string(pk.to_string())).unwrap()
            } else {
                req.respond(Response::empty(204)).unwrap()
            }
        }
    });
    let args = Args::parse(
        &crate::catalog::load(),
        &["github", "install", "owner/repo"],
    )
    .unwrap();
    let mut ctx = Context {
        remote: false,
        args: &args,
        service: "github",
        profile: "local",
        read_only: true,
        credentials: &json!({"accessToken":"sample"}),
    };
    assert_eq!(
        change(&ctx, &base, None).unwrap_err().0,
        "PERMISSION_DENIED"
    );
    ctx.read_only = false;
    change(&ctx, &base, Some(["fake key", "synthetic config"])).unwrap();
    change(&ctx, &base, None).unwrap();
    worker.join().unwrap()
}
