use super::*;
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

pub fn normalize(jid: &str) -> Option<String> {
    let (user, server) = jid.split_once('@')?;
    let user = user.split(':').next()?;
    let server = if server == "c.us" {
        "s.whatsapp.net"
    } else {
        server
    };
    let jid = format!("{user}@{server}");
    archive_jid(&jid).then_some(jid)
}
pub fn fold(name: &str) -> String {
    name.nfd()
        .filter(|c| !is_combining_mark(*c))
        .collect::<String>()
        .to_lowercase()
        .split(js_space)
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}
/// Search ignores case, accents and spacing. Display order instead uses
/// locale collation on the original labels and then on the JIDs.
pub fn compare(a: &str, b: &str) -> std::cmp::Ordering {
    static COLLATOR: std::sync::LazyLock<icu_collator::CollatorBorrowed<'static>> =
        std::sync::LazyLock::new(|| {
            icu_collator::Collator::try_new(Default::default(), Default::default())
                .expect("compiled ICU collation data")
        });
    COLLATOR.compare(a, b)
}
pub fn contacts(mut rows: Vec<Value>, query: &str) -> Vec<Value> {
    let needle = fold(query);
    if !needle.is_empty() {
        rows.retain(|v| fold(s(v, "name")).contains(&needle));
    }
    rows
}

#[derive(Debug)]
pub struct RecipientError(pub &'static str, pub String);
impl std::fmt::Display for RecipientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.1)
    }
}
impl std::error::Error for RecipientError {}
pub struct Recipient {
    pub jid: String,
    pub name: Option<String>,
    pub number: bool,
}
fn describe(row: &Value) -> String {
    format!(
        "{} ({}, {})",
        s(row, "name"),
        row["phone"].as_str().unwrap_or(s(row, "jid")),
        s(row, "source")
    )
}
// Only a name needs the ordered contact list. Phone numbers and explicit
// addresses must not scan and sort every stored label on each operation.
pub fn resolve(db: &Db, input: &str) -> Result<Recipient, Failure> {
    if let Some(recipient) = direct(input)? {
        return Ok(recipient);
    }
    let contacts = db.lock().unwrap().contacts()?;
    Ok(resolve_name(input, &contacts)?)
}

fn invalid(message: String) -> RecipientError {
    RecipientError("INVALID_PARAMS", message)
}

fn direct(input: &str) -> Result<Option<Recipient>, RecipientError> {
    let text = input.trim_matches(js_space);
    if text.is_empty() {
        return Err(invalid("A recipient is required\nSuggestion: Use a phone number such as +33612345678, a JID, or a known name".into()));
    }
    if text.contains('@') {
        // Bun accepts fewer domains in typed destinations than in the
        // address book. A saved hosted account is selectable by name.
        let jid = normalize(text)
            .filter(|id| id.ends_with("@s.whatsapp.net") || id.ends_with("@g.us") || id.ends_with("@lid"))
            .ok_or_else(|| invalid(format!(
                "\"{input}\" is not a WhatsApp JID\nSuggestion: A JID ends in @s.whatsapp.net, @g.us or @lid"
            )))?;
        return Ok(Some(Recipient {
            jid,
            name: None,
            number: false,
        }));
    }
    let rest = text.strip_prefix('+').unwrap_or(text);
    if !rest.is_empty()
        && rest
            .chars()
            .all(|c| c.is_ascii_digit() || js_space(c) || "().-".contains(c))
    {
        let digits = rest
            .chars()
            .filter(char::is_ascii_digit)
            .collect::<String>();
        if digits.starts_with('0') || !(7..=15).contains(&digits.len()) {
            return Err(invalid(format!(
                "\"{input}\" is not a phone number in international format\nSuggestion: Include the country code, for example +33612345678"
            )));
        }
        return Ok(Some(Recipient {
            jid: format!("{digits}@s.whatsapp.net"),
            name: None,
            number: true,
        }));
    }
    Ok(None)
}

// Baileys emits lid-mapping.update for a standalone pnForLidChat action.
// whatsapp-rust 0.9 saves it in the device store as LearningSource::Other
// without emitting ContactUpdate. Consult only local SDK data, never usync.
pub async fn reconcile(client: &Client, db: &Db, target: Option<&str>) -> Result<(), Failure> {
    use whatsapp_rust::wacore::types::lid_pn::LearningSource;

    // Direct lookups stay indexed even for a large address book. A listing
    // or name lookup can involve every unresolved chat and contact.
    let recipient = match target {
        Some(input) => match direct(input) {
            Ok(recipient) => recipient,
            Err(_) => return Ok(()), // Let the operation report validation errors.
        },
        None => None,
    };
    let backend = client.persistence_manager().backend();
    let mut by_number = false;
    let pairs = if let Some(recipient) = recipient {
        let entry = if let Some(user) = recipient.jid.strip_suffix("@lid") {
            backend.get_lid_mapping(user).await?
        } else if let Some(number) = recipient.jid.strip_suffix("@s.whatsapp.net") {
            by_number = true;
            backend.get_pn_mapping(number).await?
        } else {
            return Ok(());
        };
        entry.into_iter().collect::<Vec<_>>()
    } else {
        // Skip a device-store round trip per unmapped contact. Only check
        // ownership for pairs that could actually join archive rows.
        let pending = db.lock().unwrap().unlinked_ids()?;
        if pending.is_empty() {
            return Ok(());
        }
        backend
            .get_all_lid_mappings()
            .await?
            .into_iter()
            .filter(|pair| pending.contains(&format!("{}@lid", pair.lid)))
            .collect()
    };
    for entry in pairs {
        if entry.learning_source != LearningSource::Other.as_str()
            || ![&entry.lid, &entry.phone_number]
                .iter()
                .all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        {
            continue;
        }
        // Historical rows can outlive a phone-number change. Read both
        // directions from storage because an SDK cache hit can reflect the
        // same single row that populated it during the forward lookup.
        let reverse = if by_number {
            backend.get_lid_mapping(&entry.lid).await?
        } else {
            backend.get_pn_mapping(&entry.phone_number).await?
        };
        if !reverse.is_some_and(|other| {
            other.lid == entry.lid && other.phone_number == entry.phone_number
        }) {
            continue;
        }
        let lid = format!("{}@lid", entry.lid);
        let phone = format!("{}@s.whatsapp.net", entry.phone_number);
        // Never hold the SQLCipher archive lock across SDK calls. A newer
        // explicit mapping may have arrived while those calls were pending.
        let mut archive = db.lock().unwrap();
        if archive.canonical(&lid)? == lid {
            archive.associate(&lid, &phone)?;
        }
    }
    Ok(())
}

pub fn resolve_name(input: &str, rows: &[Value]) -> Result<Recipient, RecipientError> {
    let text = input.trim_matches(js_space);
    let needle = fold(text);
    let exact: Vec<_> = rows
        .iter()
        .filter(|v| fold(s(v, "name")) == needle)
        .collect();
    if let Some(first) = exact.first() {
        let jid = s(first, "jid");
        if exact.iter().any(|r| s(r, "jid") != jid) {
            let found = exact
                .into_iter()
                .map(describe)
                .collect::<Vec<_>>()
                .join("; ");
            return Err(invalid(format!(
                "\"{text}\" matches several chats: {found}\nSuggestion: Use the phone number or the JID of the one you mean"
            )));
        }
        return Ok(Recipient {
            jid: jid.into(),
            name: Some(s(first, "name").into()),
            number: false,
        });
    }
    let partial = rows
        .iter()
        .filter(|v| fold(s(v, "name")).contains(&needle))
        .take(5)
        .map(describe)
        .collect::<Vec<_>>()
        .join("; ");
    let hint = if partial.is_empty() {
        String::new()
    } else {
        format!(". Close ones: {partial}")
    };
    Err(RecipientError(
        "NOT_FOUND",
        format!(
            "No known WhatsApp name is \"{text}\"{hint}\nSuggestion: Use the phone number, for example +33612345678, or run `agentio whatsapp contacts` to see the names known"
        ),
    ))
}

/// Only use the single phone lookup's confirmed address, which can differ
/// from the number as typed. The archive and send result use this ID too.
pub fn registered(
    input: &str,
    answer: Option<(bool, &Jid)>,
) -> Result<(String, Jid), RecipientError> {
    let Some((true, address)) = answer else {
        let number = phone(input).unwrap_or_else(|| input.to_owned());
        return Err(RecipientError(
            "NOT_FOUND",
            format!(
                "{number} is not on WhatsApp\nSuggestion: Check the number, including its country code"
            ),
        ));
    };
    let address = address.to_non_ad();
    Ok((address.to_non_ad_string(), address))
}

#[test]
fn registered_phone_target() {
    let supplied = "33611111111@s.whatsapp.net";
    let confirmed = "33622222222:4@s.whatsapp.net".parse::<Jid>().unwrap();
    let (to, jid) = registered(supplied, Some((true, &confirmed))).unwrap();
    assert_eq!(to, "33622222222@s.whatsapp.net");
    assert_eq!(jid.to_string(), to);
    for unavailable in [None, Some((false, &confirmed))] {
        assert!(
            matches!(registered(supplied,unavailable),Err(RecipientError("NOT_FOUND",message)) if message.starts_with("+33611111111 is not on WhatsApp"))
        );
    }
}

#[test]
fn direct_recipients() {
    let phone = direct("+12 345 678").unwrap().unwrap();
    assert_eq!(phone.jid, "12345678@s.whatsapp.net");
    assert!(phone.number);
    let jid = direct("12345678:3@c.us").unwrap().unwrap();
    assert_eq!(jid.jid, phone.jid);
    assert!(!jid.number);
    assert!(direct("012345678").is_err());
    assert!(direct("no@invalid").is_err());
    assert!(direct("Saved name").unwrap().is_none());
}
