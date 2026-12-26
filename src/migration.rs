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
// Do not treat a valid but overly nested credential store as a failed
// decryption. That would commit an empty vault and archive the originals.
fn legacy_json(
    raw: &[u8],
    malformed: impl FnOnce(serde_json::Error) -> Result<Value>,
) -> Result<Value> {
    match parse_bounded(raw) {
        Ok(value) => Ok(value),
        Err(e) if e.to_string().starts_with("recursion limit exceeded") => {
            Err(invalid("Vault JSON exceeds the nesting limit"))
        }
        Err(e) => malformed(e),
    }
}
fn decrypt_tokens(payload: Value) -> Option<zeroize::Zeroizing<Vec<u8>>> {
    let host = hostname();
    let user = output("/usr/bin/id", &["-un"])?;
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
    crypto::legacy(&format!("{host}-{user}-agentio-v1"), &iv, &ciphertext)
}
fn tokens(raw: &[u8]) -> Result<Option<Value>> {
    let Some(plain) = decrypt_tokens(legacy_json(raw, |_| Ok(Value::Null))?) else {
        return Ok(None);
    };
    let creds = legacy_json(&plain, |_| Ok(Value::Null))?;
    Ok(creds.is_object().then_some(creds))
}
pub fn read(home: &Path) -> Result<(Value, bool)> {
    eprintln!("Found legacy config — importing it into the new vault.");
    let failed = |reason: String| {
        config(format!(
            "Failed to read legacy config.json: {reason}\nSuggestion: Fix or remove the file, then run setup again"
        ))
    };
    let raw = paths::input_file(home.join("config.json")).map_err(|e| failed(e.1))?;
    let cfg = legacy_json(raw.as_bytes(), |e| {
        Err(failed(format!(
            "JSON Parse error: {}",
            json_error(&raw, &e)
        )))
    })?;
    if !cfg["profiles"].is_object() {
        return Err(config("Invalid legacy profiles"));
    }
    let path = home.join("tokens.enc");
    let creds = if path.try_exists()? {
        tokens(paths::input_file(path)?.as_bytes())?
    } else {
        None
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
