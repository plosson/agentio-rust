use crate::{cli::*, store::Store, vault::name};
use aes_gcm::aead::{OsRng, rand_core::RngCore};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub(crate) fn random<const N: usize>() -> String {
    let mut b = [0; N];
    OsRng.fill_bytes(&mut b);
    B64.encode(b)
}
pub fn origin(url: &str) -> Result<String> {
    let uri = url
        .parse::<ureq::http::Uri>()
        .map_err(|_| invalid("Invalid hub URL"))?;
    let scheme = uri
        .scheme_str()
        .filter(|s| matches!(*s, "http" | "https"))
        .ok_or_else(|| invalid("The hub URL must use http or https"))?;
    let host = uri
        .authority()
        .filter(|a| !a.as_str().contains('@'))
        .ok_or_else(|| invalid("Invalid hub host"))?;
    Ok(format!("{scheme}://{host}"))
}
pub fn scope(key: &Value) -> String {
    let mut s = if key["allowedProfiles"] == "*" {
        "all profiles".to_owned()
    } else {
        key["allowedProfiles"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(", ")
    };
    if s.is_empty() {
        s = "no profiles".into();
    }
    if key["readOnly"] == true {
        s.push_str(", read-only");
    }
    if key
        .get("canManageProfiles")
        .unwrap_or(&key["canAddProfiles"])
        == true
    {
        s.push_str(", can manage profiles");
    }
    if let Some(rate) = key.get("requestsPerMinute")
        && rate != 120
    {
        let limit = match rate.as_u64() {
            None | Some(0) => "unlimited".to_owned(),
            Some(n) => format!("{n}/min"),
        };
        s.push_str(&format!(", {limit} requests"));
    }
    s
}
fn allowed(data: &Value, a: &Args) -> Result<Option<Value>> {
    if a.has("all") && a.has("profiles") {
        return Err(invalid("--all and --profiles are mutually exclusive"));
    }
    if a.has("all") {
        return Ok(Some(json!("*")));
    }
    let Some(list) = a.get("profiles") else {
        return Ok(None);
    };
    let mut refs = vec![];
    for pair in list.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let (svc, p) = pair
            .split_once('/')
            .ok_or_else(|| invalid("Expected service/name"))?;
        if !data["config"]["profiles"][svc]
            .as_array()
            .is_some_and(|ps| ps.iter().any(|e| name(e) == Some(p)))
        {
            return Err(invalid(format!("Unknown profile: {pair}")));
        }
        if !refs.contains(&pair) {
            refs.push(pair);
        }
    }
    if refs.is_empty() {
        return Err(invalid("Choose a scope"));
    }
    Ok(Some(json!(refs)))
}
pub fn run(store: &mut Store, a: &Args, op: &str) -> Result<()> {
    let selected = allowed(&store.data, a)?;
    let config = &mut store.data["config"];
    if config["apiKeys"].is_null() {
        config["apiKeys"] = json!([]);
    }
    let keys = config["apiKeys"]
        .as_array_mut()
        .ok_or_else(|| invalid("Invalid API key store"))?;
    if op == "list" {
        if keys.is_empty() {
            println!(
                "No API keys. Create one with: agentio key create <name> --url <hub-url> --all"
            );
        }
        for key in keys {
            let used = key["lastUsedAt"]
                .as_str()
                .map(|t| format!("last used {t}"))
                .unwrap_or("never used".into());
            println!(
                "{}  {}  agio1.…{}  {}  created {}  {used}",
                key["id"].as_str().unwrap_or(""),
                key["name"].as_str().unwrap_or(""),
                key["hint"].as_str().unwrap_or(""),
                scope(key),
                key["createdAt"].as_str().unwrap_or("")
            );
        }
        return Ok(());
    }
    let arg = a.arg(0)?;
    let index = if op == "create" {
        if selected.is_none() {
            return Err(invalid("Choose a scope"));
        }
        let id = loop {
            let k = random::<6>();
            if !k.starts_with('-') && !keys.iter().any(|v| v["id"] == k) {
                break k;
            }
        };
        keys.push(json!({"id":id,"name":arg.trim(),"readOnly":false,"canManageProfiles":false,"createdAt":chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis,true)}));
        keys.len() - 1
    } else {
        keys.iter()
            .position(|k| k["id"] == arg)
            .ok_or_else(|| Error("NOT_FOUND", format!("Unknown key: {arg}")))?
    };
    if op == "revoke" {
        keys.remove(index);
        store.save()?;
        println!("Revoked {arg}");
        return Ok(());
    }
    let k = &mut keys[index];
    if let Some(scope) = selected {
        k["allowedProfiles"] = scope;
    }
    if let Some(name) = a.get("name") {
        k["name"] = name.trim().into();
    }
    if k["name"] == "" {
        return Err(invalid("Name is required"));
    }
    for (flag, field) in [
        ("read-only", "readOnly"),
        ("can-manage-profiles", "canManageProfiles"),
    ] {
        if a.has(flag) {
            k[field] = true.into();
        }
        if a.has(&format!("no-{flag}")) {
            k[field] = false.into();
        }
    }
    if let Some(rate) = a.get("requests-per-minute") {
        k["requestsPerMinute"] = match rate.trim().to_ascii_lowercase().as_str() {
            "unlimited" | "none" | "0" => Value::Null,
            s => json!(
                s.parse::<u32>()
                    .ok()
                    .filter(|n| (1..=100000).contains(n))
                    .ok_or_else(|| invalid("Invalid --requests-per-minute"))?
            ),
        };
    }
    let label = format!(
        "\"{}\" ({})",
        k["name"].as_str().unwrap_or(""),
        k["id"].as_str().unwrap_or("")
    );
    let access = scope(k);
    if op == "update" {
        store.save()?;
        println!("Updated {label}: {access}");
        return Ok(());
    }
    let url = origin(a.get("url").ok_or_else(|| invalid("Missing --url"))?)?;
    let token = issue(k, &url);
    store.save()?;
    eprintln!(
        "Key {label}, {access}\nThis token is shown once. Set it on the agent machine as AGENTIO_TOKEN."
    );
    println!("{token}");
    Ok(())
}

pub fn issue(k: &mut Value, url: &str) -> String {
    let secret = random::<32>();
    k["secretHash"] = format!("{:x}", Sha256::digest(secret.as_bytes())).into();
    k["hint"] = secret[secret.len() - 4..].into();
    let meta = B64.encode(json!({"v":1,"url":url,"kid":k["id"]}).to_string());
    format!("agio1.{meta}.{secret}")
}
