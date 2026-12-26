//! Host-owned commands. Only the host can export the complete local vault.
use super::{Backend, Context};
use crate::{
    cli::*,
    github::{API, Client},
    google::text,
    vault,
};
use aes_gcm::aead::OsRng;
use base64::{Engine, engine::general_purpose::STANDARD};
use crypto_box::PublicKey;
use serde_json::{Value, json};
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
    if key.is_null() {
        return Err(js_missing_object(Some(key), "publicKey.key"));
    }
    let invalid_key = |reason: &str| Error("UNKNOWN_ERROR", reason.into());
    let encoded = match &key["key"] {
        Value::String(value) => value,
        Value::Null => return Err(invalid_key("input cannot be null or undefined")),
        _ => return Err(invalid_key("unsupported input type for input")),
    };
    let raw = STANDARD.decode(encoded).map_err(|_| {
        // libsodium reports a complete base64 prefix followed by unused
        // input separately from an invalid or unfinished quartet.
        let end = encoded
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/'))
            .count();
        let padded = end.next_multiple_of(4);
        if padded < encoded.len() && STANDARD.decode(&encoded.as_bytes()[..padded]).is_ok() {
            invalid_key("incomplete input")
        } else {
            invalid_key("invalid input")
        }
    })?;
    let public =
        PublicKey::from_slice(&raw).map_err(|_| invalid_key("invalid publicKey length"))?;
    let key_id = key["key_id"]
        .as_str()
        .ok_or_else(|| config("Invalid GitHub Actions public key"))?;
    let ciphertext = public
        .seal(&mut OsRng, secret.as_bytes())
        .map_err(|_| config("Could not encrypt GitHub secret"))?;
    Ok(json!({"encrypted_value":STANDARD.encode(ciphertext),"key_id":key_id}))
}

pub(super) fn run(backend: Backend, ctx: &Context) -> Result<()> {
    let base = API;
    #[cfg(test)]
    let fixture = std::env::var("GH_FIXTURE").ok().map(|url| {
        assert!(url.starts_with("http://127.0.0.1:"));
        url
    });
    #[cfg(test)]
    let base = fixture.as_deref().unwrap_or(base);
    change(ctx, base, move || match backend {
        Backend::Local(store) => vault::github_export(&store.data),
        Backend::Remote(hub, _) => Err(hub.remote_mode_error("Reading the vault")),
    })
}

pub(crate) fn change(
    ctx: &Context,
    base: &str,
    export: impl FnOnce() -> Result<(zeroize::Zeroizing<String>, String)>,
) -> Result<()> {
    let repo = repository(ctx.args)?;
    let url = format!("{base}/repos/{repo}/actions/secrets");
    let install = match ctx.op().as_str() {
        "install" => true,
        "uninstall" => false,
        _ => return Err(invalid("Unknown GitHub command")),
    };
    ctx.writable(if install {
        "install secrets"
    } else {
        "uninstall secrets"
    })?;
    let client = Client::new(text(ctx.credentials, "accessToken"))?;
    eprintln!("Using GitHub profile: {}", ctx.profile);
    eprintln!(
        "{}: {repo}",
        if install {
            "Installing secrets to"
        } else {
            "Removing secrets from"
        }
    );
    // Consume the backend before making network requests, releasing the vault lock.
    let values = if install {
        Some(export()?)
    } else {
        drop(export);
        None
    };
    eprintln!();
    for (i, name) in ["AGENTIO_KEY", "AGENTIO_CONFIG"].iter().enumerate() {
        let path = format!("{url}/{name}");
        if let Some((key, config)) = &values {
            eprintln!("Setting {name}...");
            let public = client.request("GET", &format!("{url}/public-key"), Value::Null)?;
            client.request(
                "PUT",
                &path,
                sealed(&public, [key.as_str(), config.as_str()][i])?,
            )?;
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
        change(&ctx, &base, || panic!("unexpected export"))
            .unwrap_err()
            .0,
        "PERMISSION_DENIED"
    );
    ctx.read_only = false;
    change(&ctx, &base, || {
        Ok((
            zeroize::Zeroizing::new("fake key".into()),
            "synthetic config".into(),
        ))
    })
    .unwrap();
    let uninstall = Args::parse(
        &crate::catalog::load(),
        &["github", "uninstall", "owner/repo"],
    )
    .unwrap();
    ctx.args = &uninstall;
    change(&ctx, &base, || panic!("unexpected export")).unwrap();
    worker.join().unwrap()
}
