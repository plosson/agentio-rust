use crate::{
    cli::*,
    google::{enc, items, opt, text},
    plugins::Context,
    profiles,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    time::Duration,
};
struct Api<'a>(&'a Value);
impl Api<'_> {
    fn send(&self, path: &str, data: Value) -> Result<ureq::Body> {
        let url = format!("{}/{path}", text(self.0, "url"));
        let timeout = if path == "add" { 600 } else { 30 };
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .max_redirects(0)
            .timeout_recv_response(Some(Duration::from_secs(timeout)))
            .http_status_as_error(false)
            .build()
            .into();
        let auth = self.0["username"].as_str().map(|user| {
            format!(
                "Basic {}",
                STANDARD.encode(format!("{user}:{}", text(self.0, "password")))
            )
        });
        let res = if data.is_null() {
            let req = agent.get(&url);
            if let Some(h) = auth {
                req.header("Authorization", h)
            } else {
                req
            }
            .call()
        } else {
            let req = agent.post(&url);
            if let Some(h) = auth {
                req.header("Authorization", h)
            } else {
                req
            }
            .send_json(data)
        }
        .map_err(|_| Error("NETWORK_ERROR", "Cannot reach MeTube".into()))?;
        match res.status().as_u16() {
            200..=299 => Ok(res.into_body()),
            401 | 403 => Err(Error(
                "AUTH_FAILED",
                "MeTube refused the credentials".into(),
            )),
            404 => Err(Error("NOT_FOUND", format!("MeTube has nothing at {path}"))),
            code => Err(Error(
                if code == 400 {
                    "INVALID_PARAMS"
                } else {
                    "API_ERROR"
                },
                format!("MeTube answered {code} to {path}"),
            )),
        }
    }
    fn json(&self, path: &str, data: Value) -> Result<Value> {
        let write = !data.is_null();
        let v: Value = self
            .send(path, data)?
            .with_config()
            .limit(32 * 1024 * 1024)
            .read_json()
            .map_err(|_| config("Invalid JSON from MeTube"))?;
        if write && v["status"] != "ok" {
            return Err(Error(
                "API_ERROR",
                format!(
                    "MeTube could not {path}: {}",
                    v["msg"].as_str().unwrap_or("unknown error")
                ),
            ));
        }
        Ok(v)
    }
    fn history(&self) -> Result<Vec<Value>> {
        let v = self.json("history", Value::Null)?;
        let mut rows = vec![];
        for group in ["queue", "pending", "done"] {
            for item in items(&v, group) {
                let mut x = item.clone();
                if !x.is_object() {
                    return Err(config("Invalid MeTube history"));
                }
                x["state"] = if group != "done" {
                    "queued"
                } else if item["status"] == "finished" {
                    "finished"
                } else {
                    "failed"
                }
                .into();
                rows.push(x)
            }
        }
        Ok(rows)
    }
    fn delete(&self, rows: &[Value]) -> Result<()> {
        for group in ["done", "queue"] {
            let ids = rows
                .iter()
                .filter(|x| (x["state"] == "queued") == (group == "queue"))
                .map(|x| text(x, "url"))
                .collect::<Vec<_>>();
            if !ids.is_empty() {
                self.json(
                    "delete",
                    json!({"ids":ids,"where":group,"delete_files":true}),
                )?;
            }
        }
        Ok(())
    }
    fn fetch(&self, x: &Value, dir: &Path) -> Result<PathBuf> {
        let file = text(x, "filename");
        if file.is_empty() || file.split('/').any(|p| matches!(p, "" | "." | "..")) {
            return Err(Error(
                "NOT_FOUND",
                "Invalid or missing MeTube filename".into(),
            ));
        }
        let kind = if x["download_type"] == "audio" {
            "audio_download"
        } else {
            "download"
        };
        let path = file.split('/').map(enc).collect::<Vec<_>>().join("/");
        let mut body = self.send(&format!("{kind}/{path}"), Value::Null)?;
        std::fs::create_dir_all(dir)?;
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        std::io::copy(&mut body.as_reader(), &mut tmp)?;
        tmp.as_file().sync_all()?;
        let name = Path::new(file);
        let stem = name.file_stem().unwrap().to_string_lossy();
        let ext = name
            .extension()
            .map(|e| format!(".{}", e.to_string_lossy()))
            .unwrap_or_default();
        for n in 0.. {
            let dest = dir.join(if n == 0 {
                format!("{stem}{ext}")
            } else {
                format!("{stem} ({n}){ext}")
            });
            match tmp.persist_noclobber(&dest) {
                Ok(_) => return Ok(dest),
                Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => tmp = e.file,
                Err(e) => return Err(e.error.into()),
            }
        }
        unreachable!()
    }
    fn queue(&self, a: &Args) -> Result<Vec<String>> {
        let mut keys = vec![];
        let audio = a.has("audio");
        let mut request = json!({"download_type":if audio{"audio"}else{"video"},"format":a.get("format").unwrap_or(if audio{"mp3"}else{"any"}),"quality":a.get("quality").unwrap_or("best"),"auto_start":true});
        if let Some(folder) = a.get("folder") {
            if folder.trim().is_empty() {
                return Err(invalid("--folder cannot be empty"));
            }
            request["folder"] = folder.trim().into()
        }
        let stamp = |x: &Value| format!("{}\n{}", text(x, "url"), x["timestamp"]);
        for url in &a.pos {
            let before = self.history()?.iter().map(stamp).collect::<HashSet<_>>();
            request["url"] = url.as_str().into();
            self.json("add", request.clone())?;
            let mut found = false;
            for x in self.history()? {
                if before.contains(&stamp(&x)) {
                    continue;
                }
                found = true;
                let key = text(&x, "url").to_owned();
                if !keys.contains(&key) {
                    keys.push(key)
                }
            }
            if !found {
                return Err(Error(
                    "API_ERROR",
                    format!("MeTube accepted {url} but queued nothing"),
                ));
            }
        }
        Ok(keys)
    }
}
pub fn setup(store: &mut dyn profiles::Target, a: &Args) -> Result<()> {
    let url = url::Url::parse(a.get("url").ok_or_else(|| invalid("Missing --url"))?.trim())
        .map_err(|_| invalid("Invalid MeTube URL"))?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(invalid(
            "The MeTube URL must be a plain http(s) address, without credentials",
        ));
    }
    let mut c = json!({"url":url.as_str().trim_end_matches('/')});
    if let Some(user) = a.get("username").map(str::trim).filter(|s| !s.is_empty()) {
        c["username"] = user.into();
        c["password"] = a
            .get("password")
            .ok_or_else(|| invalid("Missing --password"))?
            .into();
    } else if a.has("password") {
        return Err(invalid("--password needs --username"));
    }
    let version = Api(&c).json("version", Value::Null)?;
    Api(&c).history()?;
    let info = format!(
        "Connected to MeTube {} (yt-dlp {}) at {}",
        text(&version, "version"),
        text(&version, "yt-dlp"),
        &url[url::Position::BeforeHost..url::Position::AfterPort]
    );
    profiles::add(
        store,
        a,
        "metube",
        url.host_str()
            .unwrap_or("default")
            .split('.')
            .next()
            .unwrap(),
        c,
        Some(&info),
    )?;
    Ok(())
}
fn resolve(rows: &[Value], key: &str) -> Result<Value> {
    if let Some(x) = rows.iter().find(|r| r["url"] == key) {
        return Ok(x.clone());
    }
    let mut matches = rows.iter().filter(|x| x["id"] == key);
    let x = matches
        .next()
        .ok_or_else(|| Error("NOT_FOUND", format!("No download {key} on the server")))?;
    if matches.next().is_some() {
        return Err(invalid(format!("Several downloads have the id {key}")));
    }
    Ok(x.clone())
}
fn size(mut n: f64) -> String {
    for unit in ["B", "KB", "MB", "GB", "TB"] {
        if n < 1024. || unit == "TB" {
            return if unit == "B" {
                format!("{n} B")
            } else {
                format!("{n:.1} {unit}")
            };
        }
        n /= 1024.;
    }
    unreachable!()
}
fn view(x: &Value) -> Value {
    let mut v = json!({"id":x["id"],"key":x["url"],"title":x["title"],"state":x["state"],"status":x["status"],"type":x["download_type"]});
    for k in ["format", "quality", "folder", "filename"] {
        if !text(x, k).is_empty() {
            v[k] = x[k].clone()
        }
    }
    if x["size"].is_number() {
        v["size"] = x["size"].clone()
    }
    if let Some(n) = x["percent"].as_f64() {
        let p = (n * 10.).round() / 10.;
        v["percent"] = if p.fract() == 0. {
            (p as i64).into()
        } else {
            p.into()
        }
    }
    if x["error"].is_null() && x["state"] == "failed" && x["msg"].is_string() {
        v["error"] = x["msg"].clone()
    } else if !text(x, "error").is_empty() {
        v["error"] = x["error"].clone()
    }
    if x["path"].is_string() {
        v["path"] = x["path"].clone()
    }
    v
}
fn display(rows: &[Value], op: &str, json: bool) {
    let removed = matches!(op, "delete" | "clear");
    if json {
        println!(
            "{}",
            if op == "status" {
                serde_json::to_string_pretty(&rows[0])
            } else {
                serde_json::to_string_pretty(rows)
            }
            .unwrap()
        );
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
    for x in rows {
        let t = |k| text(x, k);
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
                    .map(t)
                    .filter(|s| !s.is_empty())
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
pub fn run(ctx: &Context) -> Result<()> {
    let op = ctx.op();
    let a = ctx.args;
    let api = Api(ctx.credentials);
    match op.as_str() {
        "get" => ctx.writable("queue downloads")?,
        "delete" => ctx.writable("delete downloads")?,
        "clear" => {
            if !a.has("done") && !a.has("failed") {
                return Err(invalid("Say what to clear: --done, --failed or both"));
            }
            ctx.writable("clear downloads")?
        }
        "fetch" if !a.has("keep") => ctx.writable("remove downloads from the server")?,
        "list" | "status" | "fetch" => (),
        _ => return Err(invalid("Unknown MeTube command")),
    }
    let waiting = op == "get" && !a.has("no-wait");
    let mut keys = if op == "get" {
        api.queue(a)?
    } else {
        a.pos.clone()
    };
    let mut progress = HashMap::new();
    let mut selected = loop {
        let history = api.history()?;
        if matches!(op.as_str(), "list" | "clear") {
            let all = !(a.has("done") || a.has("failed") || a.has("queue"));
            break history
                .into_iter()
                .filter(|x| {
                    all || match text(x, "state") {
                        "queued" => a.has("queue"),
                        "finished" => a.has("done"),
                        _ => a.has("failed"),
                    }
                })
                .collect();
        }
        let chosen = keys
            .iter()
            .map(|k| resolve(&history, k))
            .collect::<Result<Vec<_>>>()?;
        if !waiting && !a.has("follow") {
            break chosen;
        }
        let complete = chosen.iter().all(|x| x["state"] != "queued");
        if op == "status" && complete && progress.is_empty() {
            break chosen;
        }
        keys.clear();
        for x in &chosen {
            let key = text(x, "url").to_owned();
            let mut line = format!("{}: ", text(x, "title"));
            let mut bucket = String::new();
            if x["state"] == "queued" {
                line.push_str(text(x, "status"));
                if let Some(n) = x["percent"].as_f64() {
                    bucket = format!("{} {}", line, (n / 10.).floor());
                    line.push_str(&format!(" {}%", n.floor()))
                }
                if let Some(n) = x["speed"].as_f64() {
                    line.push_str(&format!(" {}/s", size(n)))
                }
                if let Some(n) = x["eta"].as_f64() {
                    line.push_str(&format!(" eta {}s", n.round()))
                }
            } else {
                line.push_str(text(x, "state"))
            }
            if bucket.is_empty() {
                bucket = line.clone()
            }
            if progress.get(&key) != Some(&bucket) {
                eprintln!("{line}");
                progress.insert(key.clone(), bucket);
            }
            keys.push(key)
        }
        if complete {
            break chosen;
        }
        std::thread::sleep(Duration::from_secs(1))
    };
    if matches!(op.as_str(), "clear" | "delete") {
        api.delete(&selected)?
    }
    if waiting || op == "fetch" {
        if op == "fetch"
            && let Some(x) = selected.iter().find(|x| x["state"] != "finished")
        {
            return Err(invalid(format!(
                "\"{}\" is {}, not finished",
                text(x, "title"),
                text(x, "state")
            )));
        }
        let dir = if let Some(path) = a.get("output") {
            std::path::absolute(path)?
        } else {
            PathBuf::from(std::env::var_os("HOME").ok_or_else(|| config("Missing HOME"))?)
                .join("Downloads")
        };
        selected.sort_by_key(|x| x["state"] == "failed");
        for x in selected.iter_mut().filter(|x| x["state"] == "finished") {
            let path = api.fetch(x, &dir)?;
            if !a.has("keep") {
                api.delete(std::slice::from_ref(x))?
            }
            x["path"] = path.to_string_lossy().as_ref().into()
        }
    }
    let views = selected.iter().map(view).collect::<Vec<_>>();
    display(&views, &op, a.has("json"));
    if waiting || a.has("follow") {
        let errors = views
            .iter()
            .filter(|v| v["state"] == "failed")
            .map(|v| {
                format!(
                    "{}: {}",
                    text(v, "title"),
                    v["error"].as_str().unwrap_or("unknown error")
                )
            })
            .collect::<Vec<_>>();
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
    }
    Ok(())
}

pub fn validate(_: &str, c: &Value) -> Result<String> {
    let url = url::Url::parse(text(c, "url")).map_err(|_| invalid("Invalid MeTube URL"))?;
    let v = Api(c).json("version", Value::Null)?;
    Ok(format!(
        "{} (MeTube {}, yt-dlp {})",
        &url[url::Position::BeforeHost..url::Position::AfterPort],
        text(&v, "version"),
        text(&v, "yt-dlp")
    ))
}
