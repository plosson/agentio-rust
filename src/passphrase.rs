//! Persist the same per-config-directory account and wire format as Bun.
use crate::{cli::*, store::private};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use zeroize::Zeroizing;

struct Keychain<'a> {
    program: &'a Path,
    account: String,
}
impl<'a> Keychain<'a> {
    fn new(home: &Path, program: &'a Path) -> Self {
        Self {
            program,
            account: format!("vault@{}", home.display()),
        }
    }

    fn get(&self) -> Result<Option<String>> {
        let out = Command::new(self.program)
            .args([
                "find-generic-password",
                "-s",
                "agentio-vault",
                "-a",
                &self.account,
                "-w",
            ])
            .stdin(Stdio::null())
            .output()?;
        if out.status.code() == Some(44) {
            return Ok(None);
        }
        if !out.status.success() {
            return Err(config("Keychain unavailable"));
        }
        let value = Zeroizing::new(out.stdout);
        let wrapped = value
            .strip_suffix(b"\n")
            .unwrap_or(&value)
            .strip_prefix(b"b64:")
            .ok_or_else(|| config("Unrecognized Keychain item"))?;
        let bytes = STANDARD
            .decode(wrapped)
            .map_err(|_| config("Invalid Keychain item"))?;
        Ok(Some(
            String::from_utf8(bytes).map_err(|_| config("Invalid Keychain encoding"))?,
        ))
    }
    fn set(&self, value: &str) -> Result<()> {
        if self.account.contains(['\n', '\r']) {
            return Err(config("Invalid Keychain account"));
        }
        let account = self.account.replace('\\', "\\\\").replace('"', "\\\"");
        let mut line = Zeroizing::new(format!(
            "add-generic-password -U -s \"agentio-vault\" -a \"{account}\" -w \"b64:"
        ));
        STANDARD.encode_string(value, &mut line);
        line.push_str("\"\n");
        let mut child = Command::new(self.program)
            .arg("-i")
            .stdin(Stdio::piped())
            .stderr(Stdio::null())
            .stdout(Stdio::null())
            .spawn()?;
        let write = child.stdin.take().unwrap().write_all(line.as_bytes());
        let status = child.wait()?;
        write?;
        if !status.success() {
            return Err(config("Keychain write failed"));
        }
        Ok(())
    }
    fn delete(&self) {
        let _ = Command::new(self.program)
            .args([
                "delete-generic-password",
                "-s",
                "agentio-vault",
                "-a",
                &self.account,
            ])
            .output();
    }
}
fn keychain(home: &Path) -> Option<Keychain<'static>> {
    (cfg!(target_os = "macos") && env::var("NODE_ENV").as_deref() != Ok("test"))
        .then(|| Keychain::new(home, Path::new("/usr/bin/security")))
}
fn memory() -> Option<PathBuf> {
    Some(
        env::var("AGENTIO_PASSPHRASE_STORE")
            .ok()?
            .strip_prefix("memory:")?
            .into(),
    )
}
fn memory_data(file: &Path) -> Result<Value> {
    match fs::read(file) {
        Ok(data) => serde_json::from_slice::<Value>(&data)
            .ok()
            .filter(Value::is_object)
            .ok_or_else(|| config("Invalid passphrase store")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(json!({})),
        Err(e) => Err(e.into()),
    }
}
fn read(file: &Path, key: Option<Keychain>) -> Option<String> {
    // An empty item doesn't unlock a vault. Only an explicitly missing
    // item (exit 44) permits migration of the fallback file.
    let missing = match key.as_ref().map(Keychain::get) {
        Some(Ok(Some(value))) if !value.is_empty() => return Some(value),
        Some(Ok(None)) => true,
        _ => false,
    };
    let mut pw = fs::read_to_string(file).ok()?;
    if pw.ends_with('\n') {
        pw.pop();
    }
    if !pw.is_empty()
        && missing
        && let Some(key) = key
        && key.set(&pw).is_ok()
    {
        let _ = fs::remove_file(file);
    }
    Some(pw)
}
pub fn get(home: &Path) -> Option<Zeroizing<String>> {
    let value = env::var("AGENTIO_PASSPHRASE")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| {
            if let Some(file) = memory() {
                return Some(memory_data(&file).ok()?["vault"].as_str()?.into());
            }
            read(&home.join("vault.passphrase"), keychain(home))
        })?;
    (!value.is_empty()).then(|| Zeroizing::new(value))
}
pub fn check_writable(home: &Path) -> Result<()> {
    let file = memory().unwrap_or_else(|| home.join("vault.passphrase"));
    paths::test_writable(&file, "passphrase file")
}
pub fn save(home: &Path, value: Option<&str>) -> Result<()> {
    check_writable(home)?;
    if let Some(file) = memory() {
        let mut data = memory_data(&file)?;
        if let Some(v) = value {
            data["vault"] = v.into()
        } else {
            data.as_object_mut().unwrap().remove("vault");
        }
        return private(&file, &Zeroizing::new(data.to_string()).as_bytes(), false);
    }
    save_local(&home.join("vault.passphrase"), keychain(home), value)
}

fn save_local(file: &Path, key: Option<Keychain>, value: Option<&str>) -> Result<()> {
    if let Some(v) = value {
        if !key.is_some_and(|k| k.set(v).is_ok()) {
            return private(file, v.as_bytes(), false);
        }
    } else if let Some(k) = key {
        k.delete()
    }
    match fs::remove_file(file) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    #[ignore = "Docker with the Bun reference and simulated macOS security tool"]
    fn compare_bun_keychain() {
        assert!(Path::new("/.dockerenv").exists());
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let home = dir.path().join(r#"dev "vault" \ café"#);
        fs::create_dir(&home).unwrap();
        let file = home.join("vault.passphrase");
        let program = dir.path().join("security");
        fs::write(
            &program,
            r#"#!/bin/sh
set -eu
printf '%s\n' "$@" >> "$0.argv"
case "$1" in
  -i) cat > "$0.input"; exit "$(cat "$0.writeStatus")";;
  *) cat "$0.item"; exit "$(cat "$0.status")";;
esac
"#,
        )
        .unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
        let reference = Command::new("bun")
            .arg("tests/keychain.ts")
            .env("AGENTIO_HOME", &home)
            .output()
            .unwrap();
        assert!(
            reference.status.success(),
            "{}",
            String::from_utf8_lossy(&reference.stderr)
        );
        let rows = String::from_utf8(reference.stdout).unwrap();
        assert_eq!(rows.lines().count(), 10);
        for line in rows.lines() {
            let case: Value = serde_json::from_str(line).unwrap();
            for name in ["status", "writeStatus"] {
                fs::write(program.with_extension(name), case[name].to_string()).unwrap();
            }
            fs::write(
                program.with_extension("item"),
                case["item"].as_str().unwrap(),
            )
            .unwrap();
            for name in ["argv", "input"] {
                fs::write(program.with_extension(name), "").unwrap();
            }
            private(&file, b"fallback phrase\n", false).unwrap();
            let key = Some(Keychain::new(&home, &program));
            match case["action"].as_str().unwrap() {
                "get" => assert_eq!(json!(read(&file, key)), case["result"]),
                "set" => save_local(&file, key, case["phrase"].as_str()).unwrap(),
                "delete" => save_local(&file, key, None).unwrap(),
                _ => unreachable!(),
            }
            for name in ["argv", "input"] {
                let recorded = fs::read_to_string(program.with_extension(name)).unwrap();
                assert_eq!(recorded, case[name]);
            }
            assert_eq!(json!(fs::read_to_string(&file).ok()), case["file"]);
        }
    }

    #[test]
    fn fallback_and_migration() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("vault.passphrase");
        let program = dir.path().join("mock-security");
        let key = || {
            Some(Keychain {
                program: &program,
                account: "vault@test".into(),
            })
        };
        fs::write(&file, "fixture é\n").unwrap();
        assert_eq!(read(&file, key()).unwrap(), "fixture é");
        assert!(file.exists());
        fs::write(
            &program,
            r#"#!/bin/sh
case "$1" in
 find-generic-password) if [ -f "$0.data" ]; then cat "$0.data"; else exit 44; fi;;
 -i) [ "$#" = 1 ] || exit 1; cut -d '"' -f6 > "$0.data";;
 delete-generic-password) rm "$0.data";;
esac
"#,
        )
        .unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(read(&file, key()).unwrap(), "fixture é");
        assert!(!file.exists());
        assert_eq!(read(&file, key()).unwrap(), "fixture é");
        key().unwrap().delete();
        assert!(read(&file, key()).is_none());
    }
}
