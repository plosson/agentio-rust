use aes_gcm::{
    Aes256Gcm, AesGcm, KeyInit,
    aead::{Aead, OsRng, Payload, consts::U16, rand_core::RngCore},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use scrypt::{Params, scrypt};
use zeroize::Zeroizing;

const PREFIX: &str = "agentio-vault:2:";
const COST: [u8; 3] = [17, 8, 1];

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
    let key = derive(password, salt, log_n);
    let payload = Payload { msg, aad: header };
    let plain = if v2.is_some() {
        Aes256Gcm::new((&*key).into()).decrypt(iv.into(), payload)
    } else {
        AesGcm::<aes_gcm::aes::Aes256, U16>::new((&*key).into()).decrypt(iv.into(), payload)
    };
    plain
        .map(Zeroizing::new)
        .map_err(|_| OpenError::Authentication)
}

pub fn encrypt(msg: &[u8], password: &str) -> String {
    let mut bytes = vec![0; 47];
    bytes[..3].copy_from_slice(&COST);
    OsRng.fill_bytes(&mut bytes[3..]);
    let key = derive(password, &bytes[3..35], COST[0]);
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
    fn legacy_reader() {
        let salt = [1; 32];
        let iv = [2; 16];
        let key = derive("fixture", &salt, 14);
        let cipher = AesGcm::<aes_gcm::aes::Aes256, U16>::new((&*key).into());
        let sealed = cipher.encrypt((&iv).into(), b"payload".as_slice()).unwrap();
        let blob = STANDARD.encode([salt.as_slice(), iv.as_slice(), &sealed].concat());
        assert_eq!(decrypt(&blob, "fixture").unwrap().as_slice(), b"payload");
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
    let iv: &[u8; 16] = iv.try_into().ok()?;
    let key = derive(machine, b"agentio-salt", 14);
    AesGcm::<aes_gcm::aes::Aes256, U16>::new((&*key).into())
        .decrypt(iv.into(), ciphertext)
        .ok()
        .map(Zeroizing::new)
}
