use crate::{cli::*, google::text, plugins::Context, profiles};
use aes_gcm::aead::OsRng;
use base64::{Engine, engine::general_purpose::STANDARD};
use crypto_box::PublicKey;
use serde_json::{Value, json};
const API: &str = "https://api.github.com";
mod client;
use client::Client;

pub fn validate(_: &str, c: &Value) -> Result<String> {
    let user = Client::with_token(&js_field(c, "accessToken")).user(API)?;
    Ok(text(&user, "login").into())
}
fn sign_in(
    api: &str,
    endpoint: &str,
    id: &str,
    secret: &str,
    code: &str,
    redirect: &str,
) -> Result<Value> {
    let access = client::exchange(endpoint, id, secret, code, redirect)?;
    let user = Client::new(&access)?.user(api)?;
    let mut credentials = json!({"accessToken":access,"username":user["login"]});
    if let Some(email) = user.get("email") {
        credentials["email"] = email.clone();
    }
    Ok(credentials)
}
pub fn renew(a: &Args, id: &str, _: &Value) -> Result<Value> {
    eprintln!("\nRe-authenticating github / {id}...");
    let next = profiles::renew_via_setup(a, id, &[])?;
    eprintln!("  Done ({})", text(&next, "username"));
    Ok(next)
}
pub fn setup(a: &Args) -> Result<profiles::SetupResult> {
    if !a.has("renewal") {
        eprintln!("\nGitHub Setup\n");
        eprintln!("This will open your browser to authorize agentio with GitHub.");
        eprintln!("You will need to grant access to repositories where you want to set secrets.\n");
    }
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
    let endpoints = (API, "https://github.com/login/oauth/access_token");
    #[cfg(test)]
    let fixture = std::env::var("GH_FIXTURE").ok().map(|base| {
        assert!(base.starts_with("http://127.0.0.1:"));
        let url = format!("{base}/login/oauth/access_token");
        (base, url)
    });
    #[cfg(test)]
    let endpoints = fixture
        .as_ref()
        .map(|(api, token)| (api.as_str(), token.as_str()))
        .unwrap_or(endpoints);
    let credentials = sign_in(endpoints.0, endpoints.1, &id, &secret, &code, &redirect)?;
    let login = text(&credentials, "username").to_owned();
    if !a.has("renewal") {
        let email = text(&credentials, "email");
        let extra = if email.is_empty() {
            String::new()
        } else {
            format!(" ({email})")
        };
        eprintln!("\nAuthenticated as: {login}{extra}");
    }
    Ok(profiles::SetupResult::new(
        &login,
        credentials,
        Some(r#"Install secrets: agentio github install owner/repo"#),
    ))
}
pub fn repository(a: &Args) -> Result<&str> {
    let repo = a.arg(0)?;
    let parts = repo.split('/').collect::<Vec<_>>();
    if parts.len() != 2
        || parts.iter().any(|s| {
            matches!(*s, "" | "." | "..")
                || !s
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        })
    {
        return Err(invalid(format!(
            "Invalid repository format: \"{repo}\"\nSuggestion: Use the format: owner/repo (e.g., octocat/hello-world)"
        )));
    }
    Ok(repo)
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
    let repo = repository(ctx.args)?;
    let url = format!("{base}/repos/{repo}/actions/secrets");
    let install = values.is_some();
    ctx.writable(if install {
        "install secrets"
    } else {
        "uninstall secrets"
    })?;
    let client = Client::new(text(ctx.credentials, "accessToken"))?;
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
            let public = client.request("GET", &format!("{url}/public-key"), Value::Null)?;
            client.request("PUT", &path, sealed(&public, values[i])?)?;
        } else {
            eprintln!("Deleting {name}...");
            client.request("DELETE", &path, Value::Null)?;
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

#[cfg(test)]
mod comparison;
