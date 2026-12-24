use crate::crypto;
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{IsTerminal, Write},
    path::Path,
};
use zeroize::Zeroizing;

pub fn stored_password(home: &Path) -> Option<Zeroizing<String>> {
    let pw = env::var("AGENTIO_PASSPHRASE")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| {
            if let Ok(store) = env::var("AGENTIO_PASSPHRASE_STORE")
                && let Some(file) = store.strip_prefix("memory:")
            {
                return Some(
                    serde_json::from_slice::<Value>(&fs::read(file).ok()?).ok()?["vault"]
                        .as_str()?
                        .into(),
                );
            }
            let s = fs::read_to_string(home.join("vault.passphrase")).ok()?;
            Some(s.strip_suffix('\n').unwrap_or(&s).to_string())
        })?;
    let pw = Zeroizing::new(pw);
    if pw.is_empty() {
        return None;
    }
    Some(pw)
}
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

pub fn profiles(data: &Value, order: &Value, filter: Option<&str>) -> Option<String> {
    let profiles = data["config"]["profiles"].as_object()?;
    if let Some(id) = filter
        && !profiles.contains_key(id)
    {
        return None;
    }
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

pub fn export(data: &Value, mut args: &[&str]) -> Option<i32> {
    let (mut all, mut key, mut file) = (false, None, None);
    while !args.is_empty() {
        match args {
            ["--all", tail @ ..] => {
                all = true;
                args = tail;
            }
            ["--key", v, tail @ ..]
                if v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit()) =>
            {
                key = Some(v.to_string());
                args = tail;
            }
            ["--file", v, tail @ ..] if !v.is_empty() => {
                file = Some(*v);
                args = tail;
            }
            _ => return None,
        }
    }
    if !all && std::io::stdin().is_terminal() {
        return None;
    }
    let mut out = json!({"version":1,"config":{"profiles":{}},"credentials":{}});
    let mut count = 0;
    for (id, entries) in data["config"]["profiles"].as_object()? {
        let profiles = entries.as_array()?;
        if profiles.is_empty() {
            continue;
        }
        count += profiles.len();
        out["config"]["profiles"][id] = entries.clone();
        for entry in profiles {
            let profile = name(entry)?;
            let cred = &data["credentials"][id][profile];
            if !cred.is_null() {
                out["credentials"][id][profile] = cred.clone();
            }
        }
    }
    if count == 0 {
        return None;
    }
    let key = Zeroizing::new(key.unwrap_or_else(crypto::random_key));
    let plain = Zeroizing::new(serde_json::to_vec(&out).ok()?);
    let encrypted = crypto::encrypt(&plain, &key);
    let noun = if count == 1 { "profile" } else { "profiles" };
    if let Some(file) = file {
        let dest = env::current_dir().ok()?.join(file);
        let mut tmp = tempfile::NamedTempFile::new_in(dest.parent()?).ok()?;
        tmp.write_all(encrypted.as_bytes()).ok()?;
        tmp.persist(&dest).ok()?;
        eprintln!("Exported {count} {noun} to {}", dest.display());
    } else {
        eprintln!("Exported {count} {noun}");
    }
    println!("AGENTIO_KEY={}", *key);
    if file.is_none() {
        println!("AGENTIO_CONFIG={encrypted}");
    }
    Some(0)
}

/// Only the host can read the entire vault. GitHub receives the portable
/// configuration, excluding hub API keys and administrative state.
pub fn github_export(data: &Value) -> crate::cli::Result<(Zeroizing<String>, String)> {
    let export = json!({"version":1,"config":data["config"],"credentials":data["credentials"]});
    let key = Zeroizing::new(crypto::random_key());
    let plain = Zeroizing::new(
        serde_json::to_vec(&export).map_err(|_| crate::cli::config("Cannot serialize vault"))?,
    );
    let encrypted = crypto::encrypt(&plain, &key);
    Ok((key, encrypted))
}
