mod notifications;
mod storage;
use super::*;
use crate::{
    google::{items, text},
    keys::random,
};
pub(super) use notifications::{TestPage, page_on_boot};
use serde_cbor_2::Value as Cbor;
pub(super) use storage::Writer;
use storage::{load, load_for, wrap};
use webauthn_rs_core::{
    WebauthnCore,
    proto::{
        AuthenticationState, COSEAlgorithm, COSEKey, Credential, CredentialV3, RegistrationState,
        UserVerificationPolicy,
    },
};
use zeroize::Zeroizing;

fn fail() -> Error {
    Error("AUTH_FAILED", "Passkey verification failed".into())
}
fn decode(s: &str) -> Result<Vec<u8>> {
    B64.decode(s).map_err(|_| fail())
}
fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}
fn public(k: &Value) -> Value {
    json!({"id":k["id"],"name":k["name"],"createdAt":k["createdAt"],"lastUsedAt":k["lastUsedAt"]})
}
fn no_prf() -> Error {
    invalid(
        "This passkey can't unlock the vault: its password manager does not support the PRF extension.",
    )
}
fn output(res: &Value) -> Result<Zeroizing<Vec<u8>>> {
    let first = text(&res["clientExtensionResults"]["prf"]["results"], "first");
    let v = Zeroizing::new(decode(first).map_err(|_| no_prf())?);
    if v.len() != 32 {
        return Err(no_prf());
    }
    Ok(v)
}
// The file format accepts integral JSON numbers. WebAuthn counters are
// 32-bit, so do not narrow an out-of-range value or offer it for sign-in.
fn counter_value(k: &Value) -> Option<u32> {
    let n = k["counter"].as_f64()?;
    (n.fract() == 0. && (0.0..=u32::MAX as f64).contains(&n)).then_some(n as u32)
}
fn credential(k: &Value) -> Result<Option<Credential>> {
    let Some(counter) = counter_value(k) else {
        return Ok(None);
    };
    let raw: Cbor = serde_cbor_2::from_slice(&decode(text(k, "publicKey"))?).map_err(|_| fail())?;
    // Keep unsupported Ed448 keys available for removal
    // without preventing use of the other credentials in the same store.
    if let Cbor::Map(fields) = &raw
        && fields.get(&Cbor::Integer(3)) == Some(&Cbor::Integer(-8))
        && fields.get(&Cbor::Integer(-1)) == Some(&Cbor::Integer(7))
    {
        return Ok(None);
    }
    let key = COSEKey::try_from(&raw).map_err(|_| fail())?;
    let mut c: Credential = CredentialV3 {
        cred_id: decode(text(k, "id"))?,
        cred: key,
        counter,
        verified: true,
        registration_policy: UserVerificationPolicy::Required,
    }
    .into();
    c.transports = serde_json::from_value(k["transports"].clone()).ok();
    c.backup_eligible = k["backupEligible"] == true;
    Ok(Some(c))
}
// Preserve the verified credential's COSE public key for the Bun vault format.
fn public_key(res: &Value, c: &Credential) -> Result<String> {
    let blob = decode(text(&res["response"], "attestationObject"))?;
    let Cbor::Map(map) = serde_cbor_2::from_slice(&blob).map_err(|_| fail())? else {
        return Err(fail());
    };
    let Some(Cbor::Bytes(data)) = map.get(&Cbor::Text("authData".into())) else {
        return Err(fail());
    };
    let key = data.get(55 + c.cred_id.len()..).ok_or_else(fail)?;
    let raw: Cbor = serde_cbor_2::from_reader(key).map_err(|_| fail())?;
    let parsed = COSEKey::try_from(&raw).map_err(|_| fail())?;
    if parsed != c.cred {
        return Err(fail());
    }
    Ok(B64.encode(serde_cbor_2::to_vec(&raw).map_err(|_| fail())?))
}
const MAX_CHALLENGES: usize = 1000;

struct Pending<T> {
    id: String,
    expires: Instant,
    origin: String,
    value: T,
}
// Keep insertion order even when several prompts share a timestamp. Starting
// over in one session moves that session to the back of the eviction queue.
type Entries<T> = std::collections::VecDeque<Pending<T>>;
fn put<T>(map: &mut Entries<T>, id: String, origin: &str, value: T, seconds: u64) {
    let now = Instant::now();
    map.retain(|entry| entry.expires > now && entry.id != id);
    if map.len() >= MAX_CHALLENGES {
        map.pop_front();
    }
    map.push_back(Pending {
        id,
        expires: now + Duration::from_secs(seconds),
        origin: origin.into(),
        value,
    });
}
fn take<T>(map: &mut Entries<T>, id: &str, origin: &str) -> Result<T> {
    let index = map
        .iter()
        .position(|entry| entry.id == id)
        .ok_or_else(fail)?;
    map.remove(index)
        .filter(|e| e.expires > Instant::now() && e.origin == origin)
        .map(|e| e.value)
        .ok_or_else(fail)
}

#[test]
fn challenge_eviction_and_consumption() {
    let mut entries = Entries::new();
    for i in 0..MAX_CHALLENGES {
        put(&mut entries, i.to_string(), "origin", i, 60);
    }
    put(&mut entries, "0".into(), "origin", 42, 60);
    put(&mut entries, "new".into(), "origin", 43, 60);
    assert_eq!(entries.len(), MAX_CHALLENGES);
    assert!(take(&mut entries, "1", "origin").is_err());
    assert_eq!(take(&mut entries, "0", "origin").unwrap(), 42);
    assert!(take(&mut entries, "0", "origin").is_err());
    assert!(take(&mut entries, "2", "different").is_err());
    assert!(take(&mut entries, "2", "origin").is_err());
    put(&mut entries, "expired".into(), "origin", 0, 0);
    put(&mut entries, "next".into(), "origin", 1, 60);
    assert!(!entries.iter().any(|e| e.id == "expired"));
    assert_eq!(take(&mut entries, "new", "origin").unwrap(), 43);
}

#[derive(Default)]
pub(super) struct Passkeys {
    registration: Entries<(RegistrationState, Value)>,
    pending: Entries<(AuthenticationState, Value)>,
    authentication: Entries<AuthenticationState>,
    handoff: Entries<Vec<u8>>,
    lifetime: std::sync::Arc<()>,
}
pub(super) fn core(origin: &str) -> Result<WebauthnCore> {
    let url = url::Url::parse(origin).map_err(|_| invalid("Invalid host"))?;
    let Some(url::Host::Domain(host)) = url.host() else {
        return Err(invalid(
            "Passkeys do not work on an IP address\nSuggestion: Open the hub by its host name",
        ));
    };
    if url.origin().ascii_serialization() != origin || !matches!(url.scheme(), "http" | "https") {
        return Err(invalid("Passkeys need a plain host name"));
    }
    Ok(WebauthnCore::new_unsafe_experts_only(
        "agentio",
        host,
        vec![url.clone()],
        Duration::from_secs(60),
        Some(false),
        Some(false),
    ))
}
// Browser routing hints are independent of attestation trust. Keep the
// verifier's credential IDs and attach only the transports saved for each ID.
fn transport_hints(descriptors: &mut Value, keys: &[Value]) {
    if let Some(entries) = descriptors.as_array_mut() {
        for entry in entries {
            if let Some(k) = keys.iter().find(|k| k["id"] == entry["id"]) {
                entry["transports"] = k["transports"].clone();
            }
        }
    }
}

fn assertion_options(origin: &str, keys: &[Value]) -> Result<(Value, AuthenticationState)> {
    let rp = core(origin)?;
    if keys.is_empty() {
        return Err(Error("NOT_FOUND", "No passkey is registered".into()));
    }
    let creds = keys
        .iter()
        .filter_map(|k| credential(k).transpose())
        .collect::<Result<Vec<_>>>()?;
    if creds.is_empty() {
        return Err(invalid(
            "No registered passkey uses a supported algorithm. Unlock with the passphrase to register another passkey.",
        ));
    }
    let builder = rp
        .new_challenge_authenticate_builder(creds, Some(UserVerificationPolicy::Required))
        .map_err(|_| fail())?
        .allow_backup_eligible_upgrade(true);
    let (opts, state) = rp
        .generate_challenge_authenticate(builder)
        .map_err(|_| fail())?;
    let mut options = json!(opts)["publicKey"].take();
    transport_hints(&mut options["allowCredentials"], keys);
    Ok((options, state))
}
fn registration_failed() -> Error {
    Error(
        "AUTH_FAILED",
        "Passkey registration could not be verified".into(),
    )
}

fn client_data(res: &Value) -> Result<Value> {
    let raw = decode(text(&res["response"], "clientDataJSON"))?;
    serde_json::from_slice(&raw).map_err(|_| fail())
}

fn check_client(res: &Value, data: &Value, origin: &str) -> Result<()> {
    if res["type"] != "public-key" || res["id"] != res["rawId"] {
        return Err(fail());
    }
    if data["origin"] != origin || data["crossOrigin"] == true {
        return Err(fail());
    }
    Ok(())
}
fn verify(origin: &str, res: &Value, state: &AuthenticationState, item: &mut Value) -> Result<()> {
    let response = serde_json::from_value(res.clone()).map_err(|_| fail())?;
    let result = core(origin)?
        .authenticate_credential(&response, state)
        .map_err(|_| fail())?;
    let counter = result.counter();
    let old = counter_value(item).ok_or_else(fail)?;
    if !result.user_verified()
        || item["id"] != B64.encode(result.cred_id())
        || ((counter != 0 || old != 0) && counter <= old)
    {
        return Err(fail());
    }
    item["counter"] = counter.into();
    item["backupEligible"] = result.backup_eligible().into();
    Ok(())
}
// The public sign-in routes share this store with Settings. Only an
// authenticated owner should receive the path to the file needing repair.
pub(super) fn settings_error(vault: VaultRef<'_>, mut err: Error) -> Error {
    if err.0 == "CONFIG_ERROR" && err.1 == storage::UNREADABLE {
        err.1.push_str(&format!(
            "\nSuggestion: Fix or delete {}; the passphrase still unlocks the vault",
            vault.home.join("passkeys.json").display()
        ));
    }
    err
}

pub(super) fn enabled(vault: VaultRef<'_>, json: bool) -> bool {
    match load_for(vault) {
        Ok(file) => !items(&file, "passkeys").is_empty(),
        Err(err) => {
            let reason = if err.1 == storage::UNREADABLE {
                storage::UNREADABLE
            } else {
                "unreadable"
            };
            log(
                json,
                &format!("{} passkeys stage=probe reason={reason}", now()),
            );
            false
        }
    }
}
impl Passkeys {
    pub fn options(&mut self, vault: VaultRef<'_>, origin: &str) -> Result<Value> {
        let file = load_for(vault)?;
        let keys = items(&file, "passkeys");
        let (mut opts, state) = assertion_options(origin, keys)?;
        let mut salts = json!({});
        for descriptor in items(&opts, "allowCredentials") {
            let id = text(descriptor, "id");
            let k = keys.iter().find(|k| k["id"] == id).ok_or_else(fail)?;
            salts[id] = json!({"first":k["prfSalt"]})
        }
        opts["extensions"] = json!({"prf":{"evalByCredential":salts}});
        put(
            &mut self.authentication,
            text(&opts, "challenge").into(),
            origin,
            state,
            120,
        );
        Ok(opts)
    }
    pub fn assertion(
        &mut self,
        vault: VaultRef<'_>,
        origin: &str,
        res: &Value,
    ) -> Result<Assertion> {
        // A parseable challenge is single-use, even if client validation
        // or the subsequent WebAuthn verification fails.
        let malformed = || Error("AUTH_FAILED", "Passkey response is malformed".into());
        let client = client_data(res).map_err(|_| malformed())?;
        let challenge = client["challenge"].as_str().ok_or_else(malformed)?;
        let state = take(&mut self.authentication, challenge, origin)
            .map_err(|_| Error("AUTH_FAILED", "Passkey challenge expired or unknown".into()))?;
        let file = load_for(vault)?;
        let mut item = items(&file, "passkeys")
            .iter()
            .find(|k| k["id"] == res["id"])
            .cloned()
            .ok_or_else(unregistered)?;
        check_client(res, &client, origin)
            .and_then(|_| verify(origin, res, &state, &mut item))
            .map_err(|_| sign_in_failed())?;
        Ok(Assertion {
            lifetime: std::sync::Arc::downgrade(&self.lifetime),
            id: item["id"].take(),
            public_key: item["publicKey"].take(),
            salt: item["prfSalt"].take(),
            counter: counter_value(&item).ok_or_else(sign_in_failed)?,
            backup: item["backupEligible"].take(),
            prf: output(res)?,
        })
    }
    pub fn mint(&mut self, challenge: Vec<u8>) -> Value {
        let code = random::<32>();
        put(&mut self.handoff, code.clone(), "", challenge, 60);
        json!({"code":code})
    }
    pub fn redeem(&mut self, body: &Value) -> Result<()> {
        let missing = || invalid("code and verifier are required");
        let bad = || Error("AUTH_FAILED", "This sign-in code is not valid".into());
        let code = body["code"].as_str().ok_or_else(missing)?;
        let challenge = take(&mut self.handoff, code, "").map_err(|_| bad())?;
        let verifier = body["verifier"].as_str().ok_or_else(missing)?;
        if !bool::from(challenge.ct_eq(&Sha256::digest(verifier))) {
            return Err(bad());
        }
        Ok(())
    }
}
fn unregistered() -> Error {
    Error("AUTH_FAILED", "Passkey is not registered".into())
}
fn sign_in_failed() -> Error {
    Error(
        "AUTH_FAILED",
        "Passkey sign-in could not be verified".into(),
    )
}

// Only the verified result waits for the writer. Explicit lock and vault
// switch replace Passkeys, invalidating all outstanding sign-in claims.
pub(super) struct Assertion {
    lifetime: std::sync::Weak<()>,
    id: Value,
    public_key: Value,
    salt: Value,
    counter: u32,
    backup: Value,
    prf: Zeroizing<Vec<u8>>,
}
impl Assertion {
    pub fn active(&self) -> bool {
        self.lifetime.upgrade().is_some()
    }
    pub fn commit(self, writer: Writer<'_>, resident: Option<&str>) -> Result<Zeroizing<String>> {
        writer.update(|file| {
            let item = file["passkeys"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|k| k["id"] == self.id)
                .ok_or_else(unregistered)?;
            let old = counter_value(item).ok_or_else(sign_in_failed)?;
            if item["publicKey"] != self.public_key
                || item["prfSalt"] != self.salt
                || ((old != 0 || self.counter != 0) && self.counter <= old)
            {
                return Err(sign_in_failed());
            }
            let mut pw = storage::unwrap(item, &self.prf)?;
            if let Some(current) = resident
                && current != pw.as_str()
            {
                item["wrapped"] = wrap(current, &self.prf, text(item, "prfSalt"))?.into();
                pw = Zeroizing::new(current.into());
            }
            item["counter"] = self.counter.into();
            item["backupEligible"] = self.backup;
            item["lastUsedAt"] = now().into();
            Ok(pw)
        })
    }
}

pub(super) enum Registration {
    Options(Value),
    Save(Change),
}
pub(super) enum Change {
    Register {
        key: Value,
        prf: Zeroizing<Vec<u8>>,
    },
    Notify {
        profile: Value,
        origin: Option<String>,
    },
    Delete(String),
}

impl Passkeys {
    pub fn register(
        &mut self,
        vault: VaultRef<'_>,
        origin: &str,
        sid: &str,
        step: &str,
        body: &Value,
    ) -> Result<Registration> {
        let rp = core(origin)?;
        let res = &body["response"];
        let expired = |_| {
            Error(
                "AUTH_FAILED",
                "Passkey registration expired or unknown".into(),
            )
        };
        let k = match step {
            "options" => {
                let file = load_for(vault)?;
                let name = text(body, "name").trim_matches(js_space);
                let user = decode(text(&file, "userHandle"))?;
                let exclude = items(&file, "passkeys")
                    .iter()
                    .map(|p| decode(text(p, "id")))
                    .collect::<Result<Vec<_>>>()?;
                let builder = rp
                    .new_challenge_register_builder(&user, "owner", "agentio owner")
                    .map_err(|_| fail())?
                    .user_verification_policy(UserVerificationPolicy::Required)
                    .credential_algorithms(vec![
                        COSEAlgorithm::ML_DSA_44,
                        COSEAlgorithm::EDDSA,
                        COSEAlgorithm::ES256,
                        COSEAlgorithm::RS256,
                    ])
                    .require_resident_key(true)
                    .exclude_credentials(Some(exclude));
                let (opts, state) = rp
                    .generate_challenge_register(builder)
                    .map_err(|_| fail())?;
                let mut opts = json!(opts)["publicKey"].take();
                let salt = random::<32>();
                transport_hints(&mut opts["excludeCredentials"], items(&file, "passkeys"));
                opts["hints"] = json!([]);
                opts["extensions"] = json!({"prf":{"eval":{"first":salt}}, "credProps":true});
                let init = json!({"name":name,"prfSalt":salt,"userHandle":file["userHandle"],"vaultPath":file["vaultPath"]});
                put(
                    &mut self.registration,
                    sid.into(),
                    origin,
                    (state, init),
                    300,
                );
                return Ok(Registration::Options(opts));
            }
            "verify" => {
                let (state, mut k) = take(&mut self.registration, sid, origin).map_err(expired)?;
                if res["clientExtensionResults"]["prf"]["enabled"] == false {
                    return Err(no_prf());
                }
                client_data(res)
                    .and_then(|data| check_client(res, &data, origin))
                    .map_err(|_| registration_failed())?;
                let response =
                    serde_json::from_value(res.clone()).map_err(|_| registration_failed())?;
                let c = rp
                    .register_credential(&response, &state, None)
                    .map_err(|_| registration_failed())?;
                if !c.user_verified || res["id"] != B64.encode(&c.cred_id) {
                    return Err(registration_failed());
                }
                k["id"] = res["id"].clone();
                k["publicKey"] = public_key(res, &c)
                    .map_err(|_| registration_failed())?
                    .into();
                // With attestation "none", the verifier drops untrusted hints.
                // These are only used by the browser to locate an authenticator.
                k["transports"] = items(&res["response"], "transports")
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|s| {
                        matches!(
                            *s,
                            "ble" | "hybrid" | "internal" | "nfc" | "smart-card" | "usb" | "cable"
                        )
                    })
                    .map(Value::from)
                    .collect::<Vec<_>>()
                    .into();
                k["counter"] = c.counter.into();
                k["backupEligible"] = c.backup_eligible.into();
                let results = &res["clientExtensionResults"]["prf"];
                if results
                    .get("results")
                    .is_none_or(|v| v.is_object() && v.get("first").is_none())
                {
                    let (mut opts, state) = assertion_options(origin, std::slice::from_ref(&k))?;
                    opts["extensions"] = json!({"prf":{"eval":{"first":k["prfSalt"]}}});
                    put(&mut self.pending, sid.into(), origin, (state, k), 300);
                    return Ok(Registration::Options(json!({"options":opts})));
                }
                k
            }
            "finish" => {
                let (state, mut k) = take(&mut self.pending, sid, origin).map_err(expired)?;
                client_data(res)
                    .and_then(|data| check_client(res, &data, origin))
                    .and_then(|_| verify(origin, res, &state, &mut k))
                    .map_err(|_| registration_failed())?;
                k
            }
            _ => return Err(Error("NOT_FOUND", "Unknown passkey operation".into())),
        };
        Ok(Registration::Save(Change::Register {
            key: k,
            prf: output(res)?,
        }))
    }
}

impl Change {
    pub fn apply(self, writer: Writer<'_>, data: &Value, pw: &str) -> Result<(u16, Value)> {
        match self {
            Self::Register { key: mut k, prf } => writer.update(|file| {
                if k["vaultPath"] != file["vaultPath"]
                    || items(&file, "passkeys").iter().any(|v| v["id"] == k["id"])
                {
                    return Err(invalid("Vault changed or passkey already registered"));
                }
                if items(&file, "passkeys").is_empty() {
                    file["userHandle"] = k["userHandle"].clone()
                } else if k["userHandle"] != file["userHandle"] {
                    return Err(fail());
                }
                k.as_object_mut().unwrap().remove("userHandle");
                k.as_object_mut().unwrap().remove("vaultPath");
                k["createdAt"] = now().into();
                k["lastUsedAt"] = Value::Null;
                k["wrapped"] = wrap(pw, &prf, text(&k, "prfSalt"))?.into();
                let response = json!({"passkey":public(&k)});
                file["passkeys"].as_array_mut().unwrap().push(k);
                Ok((200, response))
            }),
            Self::Notify { profile, origin } => {
                let notify = notification(data, &profile, origin.as_deref())?;
                writer.update(|file| {
                    file["notify"] = notify;
                    Ok((204, Value::Null))
                })
            }
            Self::Delete(id) => writer.update(|file| {
                let keys = file["passkeys"].as_array_mut().unwrap();
                let index = keys
                    .iter()
                    .position(|k| k["id"] == id)
                    .ok_or_else(|| Error("NOT_FOUND", "Passkey not found".into()))?;
                keys.remove(index);
                Ok((204, Value::Null))
            }),
        }
    }
}

pub(super) fn list(vault: VaultRef<'_>) -> Result<(u16, Value)> {
    let file = load_for(vault)?;
    let keys = items(&file, "passkeys")
        .iter()
        .map(public)
        .collect::<Vec<_>>();
    let notify = if file["notify"].is_object() {
        json!({"profile":file["notify"]["profile"]})
    } else {
        Value::Null
    };
    Ok((200, json!({"passkeys":keys,"notify":notify})))
}

fn notification(data: &Value, profile: &Value, origin: Option<&str>) -> Result<Value> {
    if profile.is_null() {
        return Ok(Value::Null);
    }
    let id = profile
        .as_str()
        .ok_or_else(|| invalid("profile must be a string or null"))?;
    let url = data["credentials"]["pagerio"][id]["url"]
        .as_str()
        .ok_or_else(|| Error("NOT_FOUND", "No pagerio profile with that name".into()))?;
    let url = crate::pagerio::parse_url(url)?.to_string();
    let origin = origin.ok_or_else(|| invalid("The hub address could not be determined"))?;
    Ok(json!({"url":url,"profile":id,"hubUrl":origin}))
}

pub(super) fn settings(
    origin: Option<String>,
    method: &str,
    op: &str,
    data: &Value,
    body: &Value,
) -> Result<Change> {
    match (method, op) {
        ("PUT", "/notify") => {
            let profile = body
                .get("profile")
                .ok_or_else(|| invalid("profile must be a string or null"))?;
            notification(data, profile, origin.as_deref())?;
            Ok(Change::Notify {
                profile: profile.clone(),
                origin,
            })
        }
        ("DELETE", path) => Ok(Change::Delete(
            decode_segment(path.strip_prefix('/').ok_or_else(fail)?)?.into_owned(),
        )),
        _ => Err(Error("NOT_FOUND", "Unknown passkey action".into())),
    }
}
