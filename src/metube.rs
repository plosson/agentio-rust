use crate::{
    cli::*,
    google::{items, opt, text},
    plugins::Context,
    profiles,
};

use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    time::Duration,
};
mod client;
use client::{Api, History};
fn field(v: &Value, key: &str) -> String {
    v[key]
        .as_f64()
        .map(decimal_string)
        .unwrap_or_else(|| js_field(v, key))
}
pub fn setup(a: &Args) -> Result<profiles::SetupResult> {
    let base = setup::answer_or_ask(
        &json!({"label":"MeTube server URL","kind":"url","help":"For example https://metube.example.com"}),
        a.get("url"),
    )?;
    let url = url::Url::parse(&base).map_err(|_| invalid("Invalid MeTube URL"))?;
    let user = setup::answer_or_ask(
        &json!({"label":"Username","kind":"text","required":false,"help":"For a server behind HTTP basic auth; leave empty when it has none"}),
        a.get("username"),
    )?;
    let mut c = json!({"url":base});
    if !user.is_empty() {
        let password = setup::answer_or_ask(
            &json!({"label":"Password","kind":"secret"}),
            a.get("password"),
        )?;
        c["username"] = user.into();
        c["password"] = password.into();
    } else if a.has("password") {
        return Err(invalid("--password needs --username"));
    }
    let api = Api::new(&c)?;
    let v = api.version(true)?;
    let info = format!(
        "Connected to MeTube {} (yt-dlp {}) at {}",
        field(&v, "version"),
        field(&v, "yt-dlp"),
        api.host
    );
    let default = url
        .host_str()
        .and_then(|s| s.split('.').next())
        .filter(|s| !s.is_empty())
        .unwrap_or("default");
    Ok(profiles::SetupResult::new(default, c, Some(&info)))
}
pub fn validate(_: &str, c: &Value) -> Result<String> {
    let api = Api::new(c)?;
    let v = api.version(false)?;
    Ok(format!(
        "{} (MeTube {}, yt-dlp {})",
        api.host,
        field(&v, "version"),
        field(&v, "yt-dlp")
    ))
}
pub fn prepare(a: &Args) -> Result<()> {
    if a.path == ["metube", "clear"] && !a.has("done") && !a.has("failed") {
        return Err(invalid("Say what to clear: --done, --failed or both"));
    }
    Ok(())
}
fn resolve(rows: &[Value], key: &str) -> Result<Value> {
    if let Some(x) = rows.iter().find(|r| r["url"] == key) {
        return Ok(x.clone());
    }
    let mut matches = rows.iter().filter(|x| x["id"] == key);
    let x = matches.next().ok_or_else(|| {
        Error(
            "NOT_FOUND",
            format!("No download {key} on the server\nSuggestion: agentio metube list"),
        )
    })?;
    if matches.next().is_some() {
        return Err(invalid(format!(
            "Several downloads have the id {key}\nSuggestion: Use its key instead (agentio metube list)"
        )));
    }
    Ok(x.clone())
}
fn size(mut n: f64) -> String {
    for unit in ["B", "KB", "MB", "GB", "TB"] {
        if n < 1024. || unit == "TB" {
            return if unit == "B" {
                format!("{} B", decimal_string(n))
            } else {
                // Exact half-tenths are odd multiples of 1/4.
                if n >= 1e21 {
                    format!("{} {unit}", decimal_string(n))
                } else if (n * 2.).fract() == 0.5 {
                    format!("{:.1} {unit}", (n * 10.).round() / 10.)
                } else {
                    format!("{n:.1} {unit}")
                }
            };
        }
        n /= 1024.;
    }
    unreachable!()
}
fn view(x: &Value) -> Value {
    let mut v = json!({});
    for (source, name) in [
        ("id", "id"),
        ("url", "key"),
        ("title", "title"),
        ("state", "state"),
        ("status", "status"),
        ("download_type", "type"),
    ] {
        if let Some(value) = x.get(source) {
            v[name] = value.clone();
        }
    }
    for k in ["format", "quality", "folder", "filename"] {
        if js_truthy(&x[k]) {
            v[k] = x[k].clone()
        }
    }
    if x["size"].is_number() {
        v["size"] = x["size"].clone()
    }
    if let Some(n) = x["percent"].as_f64() {
        let p = (n * 10. + 0.5).floor() / 10.;
        v["percent"] = if p.fract() == 0. {
            (p as i64).into()
        } else {
            p.into()
        }
    }
    if x["error"].is_null() && x["state"] == "failed" && !text(x, "msg").is_empty() {
        v["error"] = x["msg"].clone()
    } else if !text(x, "error").is_empty() {
        v["error"] = x["error"].clone()
    }

    v
}
fn display(rows: Vec<Value>, op: &str, json: bool) {
    let removed = matches!(op, "delete" | "clear");
    if json {
        let data = if op == "status" {
            &rows[0]
        } else {
            &Value::Array(rows)
        };
        println!("{}", js_json(data, true));
        return;
    }
    if rows.is_empty() {
        println!(
            "{}",
            if removed {
                "Nothing to remove"
            } else {
                "No downloads"
            }
        )
    }
    for x in &rows {
        let t = |k| field(x, k);
        let bytes = x["size"].as_f64().map(size);
        let percent = x["percent"].as_f64().filter(|_| x["state"] == "queued");
        if removed {
            println!("Removed: {} ({})", t("title"), t("id"));
            continue;
        }
        if op == "status" {
            println!(
                "{}\n  ID: {}\n  Key: {}\n  State: {} ({})\n  Type: {}",
                t("title"),
                t("id"),
                t("key"),
                t("state"),
                t("status"),
                ["type", "format", "quality"]
                    .into_iter()
                    .filter(|k| *k == "type" || js_truthy(&x[*k]))
                    .map(t)
                    .collect::<Vec<_>>()
                    .join(" ")
            );
            if let Some(n) = percent {
                println!("  Progress: {n}%")
            }
            if x["filename"].is_string() {
                println!(
                    "  File: {}{}",
                    t("filename"),
                    bytes.map(|s| format!(" ({s})")).unwrap_or_default()
                )
            }
            opt(x, "folder", "  Folder");
        } else {
            let mut line = format!("[{}] {} ({})", t("state"), t("title"), t("id"));
            if x["state"] == "queued" {
                line.push_str(&format!(" {}", t("status")));
                if let Some(n) = percent {
                    line.push_str(&format!(" {n}%"))
                }
            }
            if let Some(s) = bytes {
                line.push_str(&format!(" {s}"))
            }
            println!("{line}");
            if x["path"].is_string() {
                opt(x, "path", "  Saved")
            } else if x["state"] == "finished" {
                opt(x, "filename", "  File")
            }
        }
        opt(x, "error", "  Error");
        if op != "status" && x["key"] != x["id"] {
            opt(x, "key", "  Key")
        }
    }
}
fn wait_for(api: &Api, keys: &[String]) -> Result<Vec<Value>> {
    let mut progress = HashMap::new();
    loop {
        let history = api.history(History::ByKey)?;
        // After resolving a short ID, follow the server key only. An unrelated
        // download may have the old key as its short ID.
        let rows=keys.iter().map(|key|{
            history.iter().find(|row|row["url"]==*key).cloned().ok_or_else(||
                Error("NOT_FOUND",format!("The download {key} is no longer on the server\nSuggestion: Someone may have deleted it")))
        }).collect::<Result<Vec<_>>>()?;
        for x in &rows {
            let key = text(x, "url").to_owned();
            let mut line = format!("{}: ", text(x, "title"));
            let mut bucket = None;
            if x["state"] == "queued" {
                line.push_str(text(x, "status"));
                if let Some(n) = x["percent"].as_f64() {
                    bucket = Some(format!("{line} {}%", (n / 10.).floor() * 10.));
                    line.push_str(&format!(" {}%", n.floor()))
                }
                if let Some(n) = x["speed"].as_f64() {
                    line.push_str(&format!(" {}/s", size(n)))
                }
                if let Some(n) = x["eta"].as_f64() {
                    line.push_str(&format!(" eta {}s", (n + 0.5).floor()))
                }
            } else {
                line.push_str(text(x, "state"))
            }
            let bucket = bucket.unwrap_or_else(|| line.clone());
            if progress.get(&key) != Some(&bucket) {
                eprintln!("{line}");
                progress.insert(key, bucket);
            }
        }
        if rows.iter().all(|x| x["state"] != "queued") {
            return Ok(rows);
        }
        std::thread::sleep(Duration::from_secs(1))
    }
}
fn output_dir(a: &Args) -> Result<PathBuf> {
    if let Some(path) = a.get("output").filter(|p| !p.is_empty()) {
        let mut dir = PathBuf::new();
        for part in std::path::absolute(path)?.components() {
            match part {
                std::path::Component::ParentDir => {
                    dir.pop();
                }
                _ => dir.push(part),
            }
        }
        Ok(dir)
    } else {
        Ok(
            PathBuf::from(std::env::var_os("HOME").ok_or_else(|| config("Missing HOME"))?)
                .join("Downloads"),
        )
    }
}
pub fn run(ctx: &Context) -> Result<()> {
    let op = ctx.op();
    let a = ctx.args;
    let api = Api::new(ctx.credentials)?;
    match op.as_str() {
        "get" => ctx.writable("queue downloads")?,
        "delete" => ctx.writable("delete downloads")?,
        "clear" => ctx.writable("clear downloads")?,
        "fetch" if !a.has("keep") => ctx.writable("remove downloads from the server")?,
        "list" | "status" | "fetch" => (),
        _ => return Err(invalid("Unknown MeTube command")),
    }
    let waiting = op == "get" && !a.has("no-wait");
    let keys = if op == "get" {
        api.queue(a)?
    } else {
        a.pos.clone()
    };
    let selected = if waiting {
        wait_for(&api, &keys)?
    } else {
        let history = api.history(match op.as_str() {
            "list" => History::List,
            "clear" => History::Done,
            _ => History::ByKey,
        })?;
        if matches!(op.as_str(), "list" | "clear") {
            let all = !(a.has("done") || a.has("failed") || a.has("queue"));
            history
                .into_iter()
                .filter(|x| {
                    all || match text(x, "state") {
                        "queued" => a.has("queue"),
                        "finished" => a.has("done"),
                        _ => a.has("failed"),
                    }
                })
                .collect()
        } else {
            let rows = keys
                .iter()
                .map(|k| resolve(&history, k))
                .collect::<Result<Vec<_>>>()?;
            if op == "status" && a.has("follow") && rows[0]["state"] == "queued" {
                wait_for(&api, &[text(&rows[0], "url").into()])?
            } else {
                rows
            }
        }
    };
    if matches!(op.as_str(), "clear" | "delete") {
        api.delete(&selected)?
    }
    let mut views = Vec::new();
    if waiting || op == "fetch" {
        if op == "fetch"
            && let Some(x) = selected.iter().find(|x| x["state"] != "finished")
        {
            return Err(invalid(format!(
                "\"{}\" is {}, not finished\nSuggestion: agentio metube status {}",
                text(x, "title"),
                text(x, "state"),
                text(x, "id")
            )));
        }
        let dir = output_dir(a)?;
        for x in selected.iter().filter(|x| x["state"] == "finished") {
            let path = api.fetch(x, &dir)?;
            if !a.has("keep") {
                api.delete(std::slice::from_ref(x))?
            }
            let mut saved = view(x);
            saved["path"] = path.to_string_lossy().as_ref().into();
            views.push(saved)
        }
        views.extend(selected.iter().filter(|x| x["state"] == "failed").map(view));
    } else {
        views.extend(selected.iter().map(view))
    }
    let errors = if waiting || a.has("follow") {
        views
            .iter()
            .filter(|v| v["state"] == "failed")
            .map(|v| {
                format!(
                    "{}: {}",
                    text(v, "title"),
                    v["error"].as_str().unwrap_or("unknown error")
                )
            })
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    display(views, &op, a.has("json"));
    if !errors.is_empty() {
        return Err(Error(
            "API_ERROR",
            format!(
                "{} download{} failed: {}",
                errors.len(),
                if errors.len() > 1 { "s" } else { "" },
                errors.join("; ")
            ),
        ));
    }
    Ok(())
}
