use crate::{cli::*, store::Store, vault};
use serde_json::{Value, json};
use std::path::Path;

pub fn doctor(home: &Path, path: Option<&str>) -> Result<()> {
    let path = path.filter(|p| Path::new(p).is_file());
    if let Some(p) = path {
        println!("✓ Vault              — at {p}");
    } else {
        println!("✗ Vault              — not configured\n    fix: agentio vault init");
    }
    crate::daemon::run(
        home,
        path,
        &Args {
            path: vec!["daemon".into(), "status".into()],
            ..Args::default()
        },
    )?;
    let Some(data) = path.and_then(|p| vault::read(home, p)) else {
        println!("✗ Profiles           — cannot read config");
        std::process::exit(1);
    };
    let n: usize = data["config"]["profiles"]
        .as_object()
        .unwrap()
        .values()
        .filter_map(Value::as_array)
        .map(Vec::len)
        .sum();
    if n == 0 {
        println!(
            "! Profiles           — no services configured\n    fix: agentio <service> profile add (e.g. gmail, slack, jira)"
        );
    } else {
        println!("✓ Profiles           — {n} configured");
    }
    Ok(())
}

pub fn run(store: &mut Store, a: &Args, cat: &Value) -> Result<()> {
    let mut report =
        json!({"version":env!("CARGO_PKG_VERSION"),"configDir":store.home,"services":{}});
    let data = store.data["config"]["profiles"].clone();
    let profiles = data
        .as_object()
        .ok_or_else(|| config("Malformed profiles"))?;
    let order = cat["services"].as_array().unwrap();
    let mut ids = profiles.keys().collect::<Vec<_>>();
    ids.sort_by_key(|s| {
        (
            order.iter().position(|v| v == *s).unwrap_or(usize::MAX),
            s.as_str(),
        )
    });
    let mut sw = 0;
    let mut pw = 0;
    for id in ids {
        for entry in profiles[id].as_array().into_iter().flatten() {
            let name = vault::name(entry).ok_or_else(|| config("Malformed profile"))?;
            sw = sw.max(id.chars().count());
            pw = pw.max(name.chars().count());
            let mut row = json!({"profile":name});
            for k in ["readOnly", "description"] {
                if let Some(v) = entry.get(k) {
                    row[k] = v.clone();
                }
            }
            let c = &store.data["credentials"][id][name];
            if c.is_null() {
                row["status"] = "no-creds".into();
            } else if a.has("no-test") {
                row["status"] = "skipped".into();
            } else if id == "secrets" {
                let n = c["values"]
                    .as_object()
                    .map_or(0, |m| m.values().filter(|v| v.is_string()).count());
                row["status"] = "ok".into();
                row["info"] = format!("{n} secret{}", if n == 1 { "" } else { "s" }).into();
            } else if let Some(plugin) = crate::plugins::lookup(id) {
                let mut check = || -> Result<String> {
                    if let Some(refresh) = plugin.refresh
                        && let Some(updated) =
                            refresh(&store.data["credentials"][id][name], 300_000)?
                    {
                        store.data["credentials"][id][name] = updated;
                        store.save()?;
                    }
                    (plugin.validate)(id, &store.data["credentials"][id][name])
                };
                match check() {
                    Ok(info) => {
                        row["status"] = "ok".into();
                        if !info.is_empty() {
                            row["info"] = info.into()
                        }
                    }
                    Err(e) => {
                        row["status"] = "invalid".into();
                        row["error"] = e.1.into();
                    }
                }
            } else {
                row["status"] = "skipped".into();
            }
            report["services"]
                .as_object_mut()
                .unwrap()
                .entry(id)
                .or_insert(json!([]))
                .as_array_mut()
                .unwrap()
                .push(row);
        }
    }
    if a.has("json") {
        println!("{report:#}");
        return Ok(());
    }
    println!(
        "agentio v{}\nConfig: {}\n",
        env!("CARGO_PKG_VERSION"),
        store.home.display()
    );
    if sw == 0 {
        println!("No profiles configured.\nRun: agentio <service> profile add");
    }
    let pw = pw + 5;
    for (id, rows) in report["services"].as_object().unwrap() {
        for row in rows.as_array().unwrap() {
            let label = format!(
                "{}{}",
                row["profile"].as_str().unwrap(),
                if row["readOnly"] == true { " [RO]" } else { "" }
            );
            let (mark, info) = match row["status"].as_str() {
                Some("ok") => ("ok", row["info"].as_str().unwrap_or("")),
                Some("invalid") => ("ERR", row["error"].as_str().unwrap_or("")),
                Some("no-creds") => ("ERR", "no credentials"),
                _ => ("-", ""),
            };
            let desc = row["description"]
                .as_str()
                .map(|d| format!(" — {d}"))
                .unwrap_or_default();
            println!(
                "{}",
                format!("{id:sw$}  {label:pw$}  {mark:3}  {info}{desc}").trim_end()
            );
        }
    }
    Ok(())
}
