//! Read a pre-vault installation on the machine that originally wrote it.
//! Archiving is deferred until the encrypted vault and pointer are durable.
use crate::{cli::*, crypto};
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};

fn output(program: &str, args: &[&str]) -> Option<String> {
    let output = Command::new(program).args(args).env_clear().output().ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8(output.stdout).ok()?.trim().into())
}
fn tokens(raw: &[u8]) -> Option<Value> {
    let host = hostname();
    let user = output("/usr/bin/id", &["-un"])?;
    let payload: Value = serde_json::from_slice(raw).ok()?;
    let bytes = |field: &str| -> Option<Vec<u8>> {
        let hex = payload[field].as_str()?;
        if !hex.len().is_multiple_of(2) || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).ok())
            .collect()
    };
    let iv = bytes("iv")?;
    let tag = bytes("tag")?;
    if iv.len() != 16 || tag.len() != 16 {
        return None;
    }
    let mut ciphertext = bytes("data")?;
    ciphertext.extend_from_slice(&tag);
    let plain = crypto::legacy(&format!("{host}-{user}-agentio-v1"), &iv, &ciphertext)?;
    serde_json::from_slice::<Value>(&plain)
        .ok()
        .filter(Value::is_object)
}
pub fn read(home: &Path) -> Result<(Value, bool)> {
    eprintln!("Found legacy config — importing it into the new vault.");
    let cfg = serde_json::from_slice::<Value>(&fs::read(home.join("config.json"))?)
        .map_err(|e| config(format!("Failed to read legacy config.json: {e}")))?;
    if !cfg["profiles"].is_object() {
        return Err(config("Invalid legacy profiles"));
    }
    let creds = match fs::read(home.join("tokens.enc")) {
        Ok(raw) => tokens(&raw),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    let recovered = creds.is_some();
    Ok((
        json!({"version":1,"config":cfg,"credentials":creds.unwrap_or_else(||json!({}))}),
        recovered,
    ))
}
pub fn archive(home: &Path, recovered: bool) -> Result<()> {
    let mut files = vec![];
    for name in ["config.json", "tokens.enc"] {
        let src = home.join(name);
        if !src.try_exists()? {
            continue;
        }
        let backup = home.join(format!("{name}.bak"));
        // Never overwrite an older backup.
        if backup.try_exists()? {
            files.push(src.display().to_string());
            continue;
        }
        paths::test_writable(
            &src,
            if name == "config.json" {
                "legacy config"
            } else {
                "legacy token store"
            },
        )?;
        fs::rename(src, &backup)?;
        files.push(backup.display().to_string());
    }
    println!(
        "Legacy files preserved at {}\nDelete them once you have confirmed the vault works.",
        files.join(" and ")
    );
    if !recovered {
        eprintln!(
            "Warning: legacy credentials could not be recovered. Re-authenticate each service."
        )
    }
    Ok(())
}
