use crate::crypto;
use serde_json::{Value, json};
use std::{env, fs, io::IsTerminal, path::Path};
use zeroize::Zeroizing;

pub use crate::passphrase::get as stored_password;
pub fn read(home: &Path, path: &str) -> Option<Value> {
    let pw = stored_password(home)?;
    let plain = crypto::decrypt(fs::read_to_string(path).ok()?.trim(), &pw)?;
    let data: Value = serde_json::from_slice(&plain).ok()?;
    (data["version"] == 1 && data["config"]["profiles"].is_object()).then_some(data)
}

pub fn name(entry: &Value) -> Option<&str> {
    entry.as_str().or_else(|| entry["name"].as_str())
}

pub fn status(path: Option<&str>, data: Option<&Value>, json: bool) -> Option<i32> {
    let mut report = json!({"v":1,"event":"vault","mode":"local","configured":path.is_some()});
    if let Some(path) = path {
        let exists = Path::new(path).exists();
        report["path"] = path.into();
        report["exists"] = exists.into();
        if exists && data.is_none() {
            report["locked"] = true.into();
        } else if exists {
            let count: usize = data?["config"]["profiles"]
                .as_object()?
                .values()
                .filter_map(Value::as_array)
                .map(Vec::len)
                .sum();
            report["locked"] = false.into();
            report["profiles"] = count.into();
        }
        if !json {
            println!("Path: {path}");
            if exists && data.is_none() {
                println!("Exists: yes\nProfiles: unreadable (wrong or missing passphrase)");
            } else if exists {
                println!("Exists: yes\nProfiles: {}", report["profiles"]);
            } else {
                println!("Exists: no (file is missing)");
            }
        }
    } else if !json {
        eprintln!(
            "Error [VAULT_NOT_CONFIGURED]: No vault configured\nSuggestion: Run: agentio vault init"
        );
        return Some(2);
    }
    if json {
        println!("{report}");
    }
    Some(0)
}

pub fn service_order<'a>(
    profiles: &'a serde_json::Map<String, Value>,
    order: &Value,
) -> Vec<&'a String> {
    let mut ids: Vec<_> = profiles.keys().collect();
    ids.sort_by_key(|id| {
        (
            order
                .as_array()
                .unwrap()
                .iter()
                .position(|v| v == *id)
                .unwrap_or(usize::MAX),
            id.as_str(),
        )
    });
    ids
}
pub fn profiles(data: &Value, order: &Value, filter: Option<&str>) -> Option<String> {
    let profiles = data["config"]["profiles"].as_object()?;
    let ids = service_order(profiles, order);
    let mut lines = vec![];
    for id in ids {
        if filter.is_some_and(|s| s != id) {
            continue;
        }
        let mut entries = profiles[id].as_array()?.iter().collect::<Vec<_>>();
        if entries.is_empty() {
            continue;
        }
        lines.push(format!("{id}:"));
        entries.sort_by_key(|e| name(e).unwrap_or_default().to_lowercase());
        for e in entries {
            let mut line = format!("  {}", name(e)?);
            if e["readOnly"] == true {
                line.push_str(" [read-only]");
            }
            if let Some(desc) = e["description"].as_str().filter(|s| !s.is_empty()) {
                line.push_str(&format!(" — {desc}"));
            }
            lines.push(line);
        }
    }
    if lines.is_empty() {
        return Some("No profiles configured.\nAdd one with: agentio profile add <service>".into());
    }
    Some(lines.join("\n"))
}

fn export_key(s: &str) -> crate::cli::Result<Zeroizing<String>> {
    if s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(crate::cli::invalid(
            "Invalid encryption key format\nSuggestion: Key must be exactly 64 hexadecimal characters",
        ));
    }
    Ok(Zeroizing::new(s.to_owned()))
}
pub fn incoming(a: &crate::cli::Args) -> crate::cli::Result<Value> {
    use crate::cli::*;
    let key=a.get("key").filter(|s|!s.is_empty()).map(str::to_owned).or_else(||env::var("AGENTIO_KEY").ok().filter(|s|!s.is_empty())).ok_or_else(||invalid("No encryption key provided\nSuggestion: Provide --key option or set AGENTIO_KEY environment variable"))?;
    let key = export_key(&key)?;
    let blob = if let Some(file) = a.pos.first() {
        let path = env::current_dir()?.join(file);
        if !path.try_exists()? {
            return Err(Error(
                "NOT_FOUND",
                format!(
                    "File not found: {}\nSuggestion: Provide a valid path to the exported configuration file",
                    path.display()
                ),
            ));
        }
        fs::read_to_string(path)?
    } else {
        env::var("AGENTIO_CONFIG").ok().filter(|s|!s.is_empty()).ok_or_else(||invalid("No configuration source provided\nSuggestion: Provide a file path or set AGENTIO_CONFIG environment variable"))?
    };
    let value:Value=crypto::decrypt(blob.trim(),&key).and_then(|plain|serde_json::from_slice(&plain).ok()).ok_or_else(||Error("AUTH_FAILED","Failed to decrypt configuration\nSuggestion: Check that you are using the correct encryption key".into()))?;
    if value["version"] != 1 {
        return Err(invalid(format!(
            "Unsupported export version: {}\nSuggestion: This version of agentio may not support this export format",
            value["version"]
        )));
    }
    if !value["config"]["profiles"].as_object().is_some_and(|p| {
        p.values().all(|a| {
            a.as_array()
                .is_some_and(|v| v.iter().all(|entry| name(entry).is_some()))
        })
    }) || !value["credentials"]
        .as_object()
        .is_some_and(|o| o.values().all(Value::is_object))
    {
        return Err(invalid("Invalid exported profiles or credentials"));
    }
    Ok(value)
}
fn selected_indices(raw: &str, n: usize) -> crate::cli::Result<std::collections::BTreeSet<usize>> {
    let bad = || crate::cli::invalid("Select profiles by number, separated by commas");
    if raw.eq_ignore_ascii_case("all") {
        return Ok((0..n).collect());
    }
    raw.split(',')
        .map(|part| {
            part.trim()
                .parse::<usize>()
                .ok()
                .filter(|i| (1..=n).contains(i))
                .map(|i| i - 1)
                .ok_or_else(bad)
        })
        .collect()
}
pub fn export(data: &Value, a: &crate::cli::Args) -> crate::cli::Result<()> {
    use crate::cli::*;
    let key = match a.get("key") {
        Some(s) => export_key(s)?,
        None => Zeroizing::new(crypto::random_key()),
    };
    let mut entries = vec![];
    for (svc, profiles) in data["config"]["profiles"]
        .as_object()
        .ok_or_else(|| config("Malformed profiles"))?
    {
        for entry in profiles
            .as_array()
            .ok_or_else(|| config("Malformed profile list"))?
        {
            entries.push((
                svc,
                name(entry).ok_or_else(|| config("Malformed profile"))?,
                entry,
            ))
        }
    }
    if entries.is_empty() {
        return Err(Error("NOT_FOUND","No profiles configured\nSuggestion: Add profiles first with: agentio <service> profile add".into()));
    }
    let choice = if !a.has("all") && std::io::stdin().is_terminal() {
        for (i, (svc, profile, _)) in entries.iter().enumerate() {
            eprintln!("  {}. {svc}: {profile}", i + 1)
        }
        let answer = prompt(
            "Profiles to export (all or comma-separated numbers) [all]",
            false,
        )?;
        if answer.is_empty() {
            "all".to_owned()
        } else {
            answer
        }
    } else {
        "all".to_owned()
    };
    let selected = selected_indices(&choice, entries.len())?;
    let count = selected.len();
    let mut out = json!({"version":1,"config":{"profiles":{}},"credentials":{}});
    for i in selected {
        let (svc, profile, entry) = entries[i];
        out["config"]["profiles"]
            .as_object_mut()
            .unwrap()
            .entry(svc)
            .or_insert(json!([]))
            .as_array_mut()
            .unwrap()
            .push(entry.clone());
        if let Some(c) = data["credentials"][svc]
            .get(profile)
            .filter(|c| !c.is_null())
        {
            out["credentials"][svc][profile] = c.clone()
        }
    }
    let plain =
        Zeroizing::new(serde_json::to_vec(&out).map_err(|_| config("Unable to serialize export"))?);
    let encrypted = crypto::encrypt(&plain, &key);
    let noun = if count == 1 { "profile" } else { "profiles" };
    if let Some(file) = a.get("file") {
        let dest = env::current_dir()?.join(file);
        crate::store::private(&dest, encrypted.as_bytes(), false)?;
        eprintln!("Exported {count} {noun} to {}", dest.display());
    } else {
        eprintln!("Exported {count} {noun}")
    }
    println!("AGENTIO_KEY={}", *key);
    if !a.has("file") {
        println!("AGENTIO_CONFIG={encrypted}")
    }
    Ok(())
}
#[test]
fn export_selection() {
    assert_eq!(
        selected_indices("2,1,2", 3)
            .unwrap()
            .into_iter()
            .collect::<Vec<_>>(),
        [0, 1]
    );
    assert_eq!(selected_indices("all", 3).unwrap().len(), 3);
    for invalid in ["4", "0", "2,", "bad", ""] {
        assert!(selected_indices(invalid, 3).is_err())
    }
}

/// Only the host can read the entire vault. GitHub receives the portable
/// configuration and credentials, as in the Bun export helper.
pub fn github_export(data: &Value) -> crate::cli::Result<(Zeroizing<String>, String)> {
    let export = json!({"version":1,"config":data["config"],"credentials":data["credentials"]});
    let key = Zeroizing::new(crypto::random_key());
    let plain = Zeroizing::new(
        serde_json::to_vec(&export).map_err(|_| crate::cli::config("Cannot serialize vault"))?,
    );
    let encrypted = crypto::encrypt(&plain, &key);
    Ok((key, encrypted))
}
