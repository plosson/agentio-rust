use super::*;
use aes_gcm::{
    Aes256Gcm, KeyInit, Nonce,
    aead::{Aead, OsRng, rand_core::RngCore},
};
use hkdf::Hkdf;

pub(super) fn load(home: &Path) -> Result<Value> {
    let pointer = fs::read_to_string(home.join("vault.path"))?;
    let path = pointer.trim();
    match fs::read(home.join("passkeys.json")) {
        Ok(raw) => {
            let bad = || config("passkeys.json is unreadable");
            let v: Value = serde_json::from_slice(&raw).map_err(|_| bad())?;
            if v["version"] != 1
                || !v["vaultPath"].is_string()
                || !v["userHandle"].is_string()
                || !v["passkeys"].is_array()
                || items(&v, "passkeys").iter().any(|k| {
                    ["id", "name", "publicKey", "createdAt", "prfSalt", "wrapped"]
                        .iter()
                        .any(|f| !k[f].is_string())
                        || !k["transports"].is_array()
                        || k["counter"].as_u64().is_none_or(|n| n > u32::MAX as u64)
                        || !(k["lastUsedAt"].is_null() || k["lastUsedAt"].is_string())
                })
                || (!v["notify"].is_null()
                    && ["url", "profile", "hubUrl"]
                        .iter()
                        .any(|f| !v["notify"][f].is_string()))
            {
                return Err(bad());
            }
            if v["vaultPath"] == path {
                return Ok(v);
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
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
pub(super) fn save(home: &Path, file: &Value) -> Result<()> {
    let _lock = crate::store::writer_lock(home)?;
    if fs::read_to_string(home.join("vault.path"))?.trim() != text(file, "vaultPath") {
        return Err(config("Vault changed during passkey operation"));
    }
    crate::store::private(
        &home.join("passkeys.json"),
        &serde_json::to_vec_pretty(file).map_err(|_| config("Unable to serialize passkeys"))?,
        false,
    )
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
