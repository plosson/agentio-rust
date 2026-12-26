use super::*;
use aes_gcm::{
    Aes256Gcm, KeyInit, Nonce,
    aead::{Aead, OsRng, rand_core::RngCore},
};
use hkdf::Hkdf;

// Null is an explicit value for lastUsedAt and notify. A missing field
// means an incomplete file, which must never be repaired by an unrelated edit.
fn valid_key(k: &Value) -> bool {
    ["id", "name", "publicKey", "createdAt", "prfSalt", "wrapped"]
        .iter()
        .all(|f| k[f].is_string())
        && k["transports"]
            .as_array()
            .is_some_and(|values| values.iter().all(Value::is_string))
        && k["counter"]
            .as_f64()
            .is_some_and(|n| n >= 0. && n.fract() == 0.)
        && matches!(k.get("lastUsedAt"), Some(Value::Null | Value::String(_)))
}

fn valid_file(file: &Value) -> bool {
    file["version"].as_f64() == Some(1.)
        && file["vaultPath"].is_string()
        && file["userHandle"].is_string()
        && file["passkeys"]
            .as_array()
            .is_some_and(|keys| keys.iter().all(valid_key))
        && match file.get("notify") {
            Some(Value::Null) => true,
            Some(notify) => ["url", "profile", "hubUrl"]
                .iter()
                .all(|f| notify[f].is_string()),
            None => false,
        }
}

pub(super) const UNREADABLE: &str = "passkeys.json is unreadable";

pub(super) fn load(home: &Path) -> Result<Value> {
    let path = vault::read_pointer(home)?;
    let store = home.join("passkeys.json");
    let bad = || config(UNREADABLE);
    match fs::read(&store) {
        Ok(raw) => {
            let v: Value = serde_json::from_slice(&raw).map_err(|_| bad())?;
            if !valid_file(&v) {
                return Err(bad());
            }
            if v["vaultPath"] == path {
                return Ok(v);
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(_) => return Err(bad()),
    }
    Ok(
        json!({"version":1,"vaultPath":path,"userHandle":random::<32>(),"passkeys":[],"notify":null}),
    )
}
pub(super) fn load_for(vault: VaultRef<'_>) -> Result<Value> {
    let file = load(vault.home)?;
    if Path::new(text(&file, "vaultPath")) != vault.path {
        return Err(config("Vault changed during passkey operation"));
    }
    Ok(file)
}
// Two daemons may share the same home. Read inside the writer lock so a
// notification edit cannot revive a deleted key or roll back its counter.
pub(in crate::daemon) struct Writer<'a> {
    vault: VaultRef<'a>,
    _guard: fs::File,
}
impl<'a> Writer<'a> {
    pub fn try_new(vault: VaultRef<'a>) -> Result<Option<Self>> {
        Ok(crate::store::try_writer_lock(vault.home)?.map(|_guard| Self { vault, _guard }))
    }
    pub(super) fn update<T>(self, edit: impl FnOnce(&mut Value) -> Result<T>) -> Result<T> {
        let vault = self.vault;
        let mut file = load_for(vault)?;
        let result = edit(&mut file)?;
        crate::cli::paths::test_writable(&vault.home.join("passkeys.json"), "passkey store")?;
        let mut bytes =
            serde_json::to_vec_pretty(&file).map_err(|_| config("Unable to serialize passkeys"))?;
        bytes.push(b'\n');
        crate::store::private(&vault.home.join("passkeys.json"), &bytes, false)?;
        Ok(result)
    }
}

#[cfg(test)]
fn update<T>(vault: VaultRef<'_>, edit: impl FnOnce(&mut Value) -> Result<T>) -> Result<T> {
    Writer {
        vault,
        _guard: crate::store::writer_lock(vault.home)?,
    }
    .update(edit)
}

fn cipher(prf: &[u8], salt: &str) -> Result<Aes256Gcm> {
    let salt = decode(salt)?;
    if salt.len() != 32 || prf.len() != 32 {
        return Err(fail());
    }
    let mut key = Zeroizing::new([0u8; 32]);
    Hkdf::<Sha256>::new(Some(&salt), prf)
        .expand(b"agentio passkey unlock v1", key.as_mut())
        .map_err(|_| fail())?;
    Ok(Aes256Gcm::new((&*key).into()))
}
pub(super) fn wrap(pw: &str, prf: &[u8], salt: &str) -> Result<String> {
    let mut iv = [0u8; 12];
    OsRng.fill_bytes(&mut iv);
    let encrypted = cipher(prf, salt)?
        .encrypt(Nonce::from_slice(&iv), pw.as_bytes())
        .map_err(|_| fail())?;
    Ok(B64.encode([iv.as_slice(), &encrypted].concat()))
}
pub(super) fn unwrap(item: &Value, prf: &[u8]) -> Result<Zeroizing<String>> {
    let blob = decode(text(item, "wrapped"))?;
    if blob.len() < 29 {
        return Err(fail());
    }
    let (nonce, data) = blob.split_at(12);
    let pw = cipher(prf, text(item, "prfSalt"))?
        .decrypt(Nonce::from_slice(nonce), data)
        .map_err(|_| fail())?;
    Ok(Zeroizing::new(String::from_utf8(pw).map_err(|_| fail())?))
}

#[test]
fn shared_passkey_edits_are_serialized() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let path = home.join("test.vault");
    fs::write(
        home.join("vault.path"),
        format!("\u{feff} {}\r\n", path.display()),
    )
    .unwrap();
    let vault = VaultRef { home, path: &path };
    let barrier = std::sync::Barrier::new(8);
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                barrier.wait();
                update(vault, |file| {
                    let changes = file["changes"].as_u64().unwrap_or_default();
                    std::thread::yield_now();
                    file["changes"] = (changes + 1).into();
                    Ok(())
                })
                .unwrap();
            });
        }
    });
    let saved = load_for(vault).unwrap();
    assert_eq!(saved["changes"], 8);
    let rejected: Result<()> = update(vault, |file| {
        file["changes"] = 0.into();
        Err(invalid("cancelled"))
    });
    assert!(rejected.is_err());
    assert_eq!(load_for(vault).unwrap(), saved);
    fs::write(home.join("vault.path"), "different.vault").unwrap();
    assert!(update(vault, |_| Ok(())).is_err());
}
