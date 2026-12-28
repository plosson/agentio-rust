use aes_gcm::{
    Aes256Gcm, AesGcm, KeyInit,
    aead::{Aead, OsRng, Payload, consts::U16, rand_core::RngCore},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use scrypt::{Params, scrypt};
use std::cell::RefCell;
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

const PREFIX: &str = "agentio-vault:2:";
const COST: [u8; 3] = [17, 8, 1];

// One command on the dispatch thread owns the cache. For a daemon this
// lasts until lock or shutdown. Workers, including browser password checks,
// authenticate independently and never inherit the command's key.
struct ProvenKey {
    password: Zeroizing<String>,
    salt: [u8; 32],
    key: Zeroizing<[u8; 32]>,
}

thread_local! {
    static VAULT_KEY: RefCell<Option<ProvenKey>> = const { RefCell::new(None) };
    static CACHE_ACTIVE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(crate) fn clear_vault_key() {
    VAULT_KEY.with_borrow_mut(|slot| *slot = None);
}

pub(crate) fn with_vault_cache<T>(run: impl FnOnce() -> T) -> T {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            clear_vault_key();
            CACHE_ACTIVE.set(false);
        }
    }
    assert!(!CACHE_ACTIVE.replace(true));
    let _reset = Reset;
    run()
}

// Only cache the current v2 parameters. Opening an older vault must never
// let its derivation carry over to a new write with different parameters.
fn cached(password: &str, salt: Option<&[u8]>) -> Option<([u8; 32], Zeroizing<[u8; 32]>)> {
    VAULT_KEY.with_borrow(|slot| {
        let saved = slot.as_ref()?;
        if salt.is_some_and(|s| s != saved.salt)
            || !bool::from(saved.password.as_bytes().ct_eq(password.as_bytes()))
        {
            return None;
        }
        Some((saved.salt, saved.key.clone()))
    })
}

fn remember(password: &str, salt: &[u8], key: &Zeroizing<[u8; 32]>) {
    if CACHE_ACTIVE.get() {
        VAULT_KEY.with_borrow_mut(|slot| {
            *slot = Some(ProvenKey {
                password: Zeroizing::new(password.to_owned()),
                salt: salt.try_into().unwrap(),
                key: key.clone(),
            });
        });
    }
}

fn derive(password: &str, salt: &[u8], log_n: u8) -> Zeroizing<[u8; 32]> {
    let mut key = Zeroizing::new([0; 32]);
    let params = Params::new(log_n, 8, 1, 32).unwrap();
    scrypt(password.as_bytes(), salt, &params, &mut *key).unwrap();
    key
}

pub fn decrypt(encoded: &str, password: &str) -> Option<Zeroizing<Vec<u8>>> {
    open(encoded, password).ok()
}

pub enum OpenError {
    Malformed,
    Authentication,
}

pub fn open(encoded: &str, password: &str) -> Result<Zeroizing<Vec<u8>>, OpenError> {
    use OpenError::Malformed;
    let v2 = encoded.strip_prefix(PREFIX);
    let bytes = STANDARD
        .decode(v2.unwrap_or(encoded))
        .map_err(|_| Malformed)?;
    let (header, body) = bytes
        .split_at_checked(if v2.is_some() { 3 } else { 0 })
        .ok_or(Malformed)?;
    let (log_n, iv_len) = match header {
        [] => (14, 16),
        [n @ 14..=18, 8, 1] => (*n, 12),
        _ => return Err(Malformed),
    };
    let (salt, rest) = body.split_at_checked(32).ok_or(Malformed)?;
    let (iv, msg) = rest.split_at_checked(iv_len).ok_or(Malformed)?;
    if msg.len() <= 16 {
        return Err(Malformed);
    }
    let hit = if header == COST {
        cached(password, Some(salt))
    } else {
        None
    };
    let reuse = hit.is_some();
    let key = hit
        .map(|(_, key)| key)
        .unwrap_or_else(|| derive(password, salt, log_n));
    let payload = Payload { msg, aad: header };
    let plain = if v2.is_some() {
        Aes256Gcm::new((&*key).into()).decrypt(iv.into(), payload)
    } else {
        AesGcm::<aes_gcm::aes::Aes256, U16>::new((&*key).into()).decrypt(iv.into(), payload)
    };
    let plain = Zeroizing::new(plain.map_err(|_| OpenError::Authentication)?);
    if header != COST {
        // An external writer may replace the file at the same path.
        clear_vault_key();
    } else if !reuse {
        remember(password, salt, &key);
    }
    Ok(plain)
}

pub fn encrypt(msg: &[u8], password: &str) -> String {
    let mut bytes = vec![0; 47];
    bytes[..3].copy_from_slice(&COST);
    let (salt, key) = cached(password, None).unwrap_or_else(|| {
        let mut salt = [0; 32];
        OsRng.fill_bytes(&mut salt);
        let key = derive(password, &salt, COST[0]);
        remember(password, &salt, &key);
        (salt, key)
    });
    bytes[3..35].copy_from_slice(&salt);
    OsRng.fill_bytes(&mut bytes[35..]);
    let sealed = Aes256Gcm::new((&*key).into())
        .encrypt((&bytes[35..]).into(), Payload { msg, aad: &COST })
        .unwrap();
    bytes.extend(sealed);
    format!("{PREFIX}{}", STANDARD.encode(bytes))
}

pub fn random_key() -> String {
    let mut bytes = [0; 32];
    OsRng.fill_bytes(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn vault_key_is_scoped_to_the_owner_and_authenticated_vault() {
        let first = encrypt(b"original", "fixture");
        let raw = STANDARD
            .decode(first.strip_prefix(PREFIX).unwrap())
            .unwrap();
        let salt = &raw[3..35];
        assert!(cached("fixture", None).is_none());
        with_vault_cache(|| {
            assert!(decrypt(&first, "wrong").is_none());
            assert!(cached("wrong", None).is_none());
            assert_eq!(decrypt(&first, "fixture").unwrap().as_slice(), b"original");
            assert!(cached("fixture", Some(salt)).is_some());
            assert!(cached("fixture", Some(&[0; 32])).is_none());
            assert!(cached("different", None).is_none());
            std::thread::spawn(|| assert!(cached("fixture", None).is_none()))
                .join()
                .unwrap();
            let mut damaged = raw.clone();
            *damaged.last_mut().unwrap() ^= 1;
            assert!(decrypt(&format!("{PREFIX}{}", STANDARD.encode(damaged)), "fixture").is_none());
            assert!(cached("fixture", Some(salt)).is_some());
            let next = encrypt(b"edited", "fixture");
            let bytes = STANDARD.decode(next.strip_prefix(PREFIX).unwrap()).unwrap();
            assert_eq!(&bytes[..35], &raw[..35]);
            assert_ne!(&bytes[35..47], &raw[35..47]);
            clear_vault_key();
            assert!(cached("fixture", None).is_none());
            assert_eq!(decrypt(&next, "fixture").unwrap().as_slice(), b"edited");
            let changed = encrypt(b"rotated", "new fixture");
            assert!(cached("fixture", None).is_none());
            assert!(cached("new fixture", None).is_some());
            assert_eq!(
                decrypt(&changed, "new fixture").unwrap().as_slice(),
                b"rotated"
            );
        });
        assert!(cached("new fixture", None).is_none());
    }

    #[test]
    fn legacy_reader() {
        let salt = [1; 32];
        let iv = [2; 16];
        let key = derive("fixture", &salt, 14);
        let cipher = AesGcm::<aes_gcm::aes::Aes256, U16>::new((&*key).into());
        let sealed = cipher.encrypt((&iv).into(), b"payload".as_slice()).unwrap();
        let blob = STANDARD.encode([salt.as_slice(), iv.as_slice(), &sealed].concat());
        with_vault_cache(|| {
            remember("fixture", &[2; 32], &key);
            assert_eq!(decrypt(&blob, "fixture").unwrap().as_slice(), b"payload");
            assert!(cached("fixture", None).is_none());
        });
    }
    #[test]
    fn reject_invalid_cost_and_short_payload() {
        let mut bytes = [0; 64];
        for cost in [[19, 8, 1], [13, 8, 1], [17, 9, 1], [17, 8, 2]] {
            bytes[..3].copy_from_slice(&cost);
            assert!(decrypt(&format!("{PREFIX}{}", STANDARD.encode(bytes)), "fixture").is_none());
        }
        assert!(decrypt("AA==", "fixture").is_none());
    }
    #[test]
    fn authenticated_round_trip() {
        let encrypted = encrypt(b"hello", "fixture");
        assert_eq!(decrypt(&encrypted, "fixture").unwrap().as_slice(), b"hello");
        let mut bytes = STANDARD
            .decode(encrypted.strip_prefix(PREFIX).unwrap())
            .unwrap();
        *bytes.last_mut().unwrap() ^= 1;
        assert!(decrypt(&format!("{PREFIX}{}", STANDARD.encode(bytes)), "fixture").is_none());
    }
}

pub(crate) fn legacy(machine: &str, iv: &[u8], ciphertext: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
    // The pre-vault JSON envelope carries the full IV separately. Accept
    // both the original 16-byte IV and the standard 12-byte GCM nonce.
    if !matches!(iv.len(), 12 | 16) {
        return None;
    }
    let key = derive(machine, b"agentio-salt", 14);
    let plain = if iv.len() == 12 {
        Aes256Gcm::new((&*key).into()).decrypt(iv.into(), ciphertext)
    } else {
        AesGcm::<aes_gcm::aes::Aes256, U16>::new((&*key).into()).decrypt(iv.into(), ciphertext)
    };
    plain.ok().map(Zeroizing::new)
}
