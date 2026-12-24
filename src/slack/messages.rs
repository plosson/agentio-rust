use super::*;
use chrono::{DateTime, SecondsFormat, Utc};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
fn date(raw: &str, end: bool) -> Result<DateTime<Utc>> {
    let s = if raw.len() == 10 {
        format!("{raw}T{}Z", if end { "23:59:59.999" } else { "00:00:00" })
    } else {
        raw.into()
    };
    DateTime::parse_from_rfc3339(&s)
        .map(|d| d.to_utc())
        .map_err(|_| invalid("Expected YYYY-MM-DD or ISO timestamp"))
}
fn iso(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Millis, true)
}
fn file(f: &Value) -> Value {
    let mut v = json!({"id":f["id"],"name":f["name"].as_str().or(f["title"].as_str()).unwrap_or_else(||text(f,"id"))});
    for k in [
        "mimetype",
        "size",
        "permalink",
        "mode",
        "url_private_download",
    ] {
        if let Some(val) = f.get(k) {
            v[if k == "url_private_download" {
                "urlPrivateDownload"
            } else {
                k
            }] = val.clone()
        }
    }
    v
}
fn safe(s: &str) -> String {
    let name = s
        .chars()
        .take(128)
        .map(|c| {
            if c.is_control() || "/\\:*?\"<>|".contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect::<String>();
    let name = name.trim_matches('.');
    if name.is_empty() {
        "file".into()
    } else {
        name.into()
    }
}
fn save(api: &Api, f: &Value, path: &Path) -> Result<usize> {
    let url = f["urlPrivateDownload"]
        .as_str()
        .ok_or_else(|| Error("NOT_FOUND", "No file download available".into()))?;
    let data = api.download(url)?;
    crate::store::private(path, &data, false)?;
    Ok(data.len())
}
fn download(api: &Api, a: &Args) -> Result<()> {
    let id = canvases::file_id(a.arg(0)?)?;
    let f = file(&api.call("files.info", json!({"file":id}))?["file"]);
    let path = a
        .get("out")
        .map(str::to_owned)
        .unwrap_or_else(|| safe(text(&f, "name")));
    let n = save(api, &f, Path::new(&path))?;
    if a.has("json") {
        println!("{:#}", json!({"path":path,"bytes":n,"file":f}))
    } else {
        println!("Saved: {path}\nBytes: {n}");
        opt(&f, "mimetype", "Type")
    }
    Ok(())
}
fn collect(api: &Api, a: &Args) -> Result<Value> {
    let start = date(
        a.get("since")
            .ok_or_else(|| invalid("--since is required"))?,
        false,
    )?;
    let end = a
        .get("until")
        .map(|v| date(v, true))
        .transpose()?
        .unwrap_or_else(Utc::now);
    if end < start || start > Utc::now() {
        return Err(invalid("Invalid date range"));
    }
    let types = a
        .get("types")
        .unwrap_or("channel,private,dm,group")
        .split(',')
        .map(|s| match s.trim() {
            "channel" => Ok("public_channel"),
            "private" => Ok("private_channel"),
            "dm" => Ok("im"),
            "group" => Ok("mpim"),
            _ => Err(invalid("Invalid conversation type")),
        })
        .collect::<Result<Vec<_>>>()?;
    let mut all = api.pages(
        "users.conversations",
        "channels",
        json!({"types":types.join(","),"exclude_archived":true}),
    )?;
    for c in &mut all {
        c["is_member"] = true.into()
    }
    if types.contains(&"public_channel") && a.has("include-public") {
        for c in api.pages(
            "conversations.list",
            "channels",
            json!({"types":"public_channel","exclude_archived":true}),
        )? {
            if !all.iter().any(|v| v["id"] == c["id"]) {
                all.push(c)
            }
        }
    }
    if let Some(keys) = a.flags.get("channel") {
        let mut picked = vec![];
        for key in keys {
            let c = all
                .iter()
                .find(|c| c["id"] == *key || c["name"] == key.trim_start_matches('#'))
                .ok_or_else(|| Error("NOT_FOUND", format!("Unknown conversation {key}")))?;
            if !picked.contains(c) {
                picked.push(c.clone())
            }
        }
        all = picked
    }
    let mut users = HashMap::new();
    if !a.has("raw") {
        for u in api.pages("users.list", "members", json!({}))? {
            users.insert(text(&u, "id").to_owned(), u);
        }
    }
    let inside = |m: &Value| {
        text(m, "ts").parse::<f64>().is_ok_and(|ts| {
            ts * 1000. >= start.timestamp_millis() as f64
                && ts * 1000. <= end.timestamp_millis() as f64
        })
    };
    let mut search: HashMap<String, Vec<Value>> = HashMap::new();
    for page in 1..=100 {
        let q = format!(
            "after:{} before:{}",
            start.format("%Y-%m-%d"),
            end.date_naive()
                .succ_opt()
                .ok_or_else(|| invalid("Invalid date"))?
        );
        let res = match api.call(
            "search.messages",
            json!({"query":q,"sort":"timestamp","sort_dir":"asc","count":100,"page":page}),
        ) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("Warning: {}", e.1);
                break;
            }
        };
        let res = &res["messages"];
        for v in items(res, "matches").iter().filter(|v| inside(v)) {
            search
                .entry(text(&v["channel"], "id").into())
                .or_default()
                .push(v.clone())
        }
        if page >= res["paging"]["pages"].as_u64().unwrap_or(1) {
            break;
        }
    }
    let mut conversations = vec![];
    for c in all {
        let id = text(&c, "id");
        let kind = if c["is_im"] == true {
            "dm"
        } else if c["is_mpim"] == true {
            "group"
        } else if c["is_private"] == true {
            "private"
        } else {
            "channel"
        };
        let name = c["name"].as_str().or(c["user"].as_str()).unwrap_or(id);
        let mut row = json!({"id":id,"name":name,"type":kind,"isMember":c["is_member"]==true});
        if let Some(uid) = c["user"].as_str() {
            row["user"] = uid.into();
            if let Some(u) = users.get(uid) {
                row["name"] = u["name"].clone()
            }
        }
        let history=api.pages("conversations.history","messages",json!({"channel":id,"oldest":format!("{:.3}",start.timestamp_millis()as f64/1000.),"latest":format!("{:.3}",end.timestamp_millis()as f64/1000.),"inclusive":true}))?;
        let mut ordered = BTreeMap::new();
        for m in history.into_iter().filter(|m| inside(m)) {
            let ts = text(&m, "ts");
            if m["reply_count"].as_u64().unwrap_or(0) > 0 {
                for reply in api
                    .pages(
                        "conversations.replies",
                        "messages",
                        json!({"channel":id,"ts":ts}),
                    )?
                    .into_iter()
                    .filter(|m| inside(m))
                {
                    ordered.insert(text(&reply, "ts").to_string(), (reply, "history"));
                }
            }
            ordered.insert(ts.to_owned(), (m, "history"));
        }
        for m in search.remove(id).unwrap_or_default() {
            ordered
                .entry(text(&m, "ts").to_string())
                .or_insert((m, "search"));
        }
        let mut messages: Vec<Value> = vec![];
        for (ts, (m, source)) in ordered {
            let mut out = json!({"ts":ts,"text":text(&m,"text"),"replyCount":m["reply_count"].as_u64().unwrap_or(0),"files":items(&m,"files").iter().filter(|f|f["id"].is_string()).map(file).collect::<Vec<_>>(),"replies":[],"source":source});
            for k in ["user", "permalink"] {
                if let Some(v) = m.get(k) {
                    out[k] = v.clone()
                }
            }
            if let Some(name) = m["username"].as_str().or(m["bot_profile"]["name"].as_str()) {
                out["botName"] = name.into()
            }
            if let Some(u) = users.get(text(&m, "user")) {
                let p = &u["profile"];
                for (field, key) in [("display_name", "displayName"), ("real_name", "realName")] {
                    if let Some(s) = p[field].as_str().filter(|s| !s.is_empty()) {
                        out[key] = s.into()
                    }
                }
                out["userName"] = out["displayName"]
                    .as_str()
                    .or(out["realName"].as_str())
                    .unwrap_or_else(|| text(u, "name"))
                    .into()
            }
            if let Some(thread) = m["thread_ts"].as_str() {
                out["threadTs"] = thread.into();
                if thread != ts {
                    if let Some(parent) = messages.iter_mut().find(|v| v["ts"] == thread) {
                        parent["replies"].as_array_mut().unwrap().push(out);
                        continue;
                    }
                    out["parent"] = json!({"ts":thread});
                }
            }
            messages.push(out)
        }
        if !messages.is_empty() {
            row["messages"] = Value::Array(messages);
            conversations.push(row)
        }
    }
    Ok(json!({"since":iso(start),"until":iso(end),"conversations":conversations}))
}
fn export(api: &Api, a: &Args, data: &Value) -> Result<()> {
    let dir = Path::new(a.get("out").unwrap_or("slack-attachments"));
    std::fs::create_dir_all(dir)?;
    let (mut scan, mut with, mut saved, mut failed, mut skipped) = (0, 0, 0, 0, 0);
    let mut entries = vec![];
    let mut used = HashSet::new();
    for c in items(data, "conversations") {
        for m in items(c, "messages")
            .iter()
            .flat_map(|m| std::iter::once(m).chain(items(m, "replies")))
        {
            scan += 1;
            let files = items(m, "files");
            if !files.is_empty() {
                with += 1
            }
            let time = DateTime::from_timestamp_millis(
                (text(m, "ts").parse::<f64>().unwrap_or_default() * 1000.) as i64,
            )
            .map(iso)
            .unwrap_or_default();
            let sender = m["realName"]
                .as_str()
                .or(m["userName"].as_str())
                .or(m["user"].as_str())
                .unwrap_or("unknown");
            for f in files {
                let base = format!(
                    "{}_{}_{}",
                    time.get(..10).unwrap_or("unknown"),
                    safe(sender).replace(' ', "-"),
                    safe(text(f, "name"))
                );
                let mut name = base.clone();
                let mut n = 2;
                while !used.insert(name.clone()) {
                    name = if let Some((stem, ext)) = base.rsplit_once('.') {
                        format!("{stem} ({n}).{ext}")
                    } else {
                        format!("{base} ({n})")
                    };
                    n += 1
                }
                let path = dir.join(name);
                let mut e = json!({"conversationId":c["id"],"conversation":c["name"],"messageTs":m["ts"],"time":time,"fileId":f["id"],"name":f["name"],"savedPath":path,"status":"planned"});
                for k in ["user", "userName", "realName", "permalink"] {
                    if let Some(v) = m.get(k) {
                        e[k] = v.clone()
                    }
                }
                for k in ["size", "mimetype"] {
                    if let Some(v) = f.get(k) {
                        e[k] = v.clone()
                    }
                }
                if !f["urlPrivateDownload"].is_string() {
                    e["status"] = "skipped".into();
                    skipped += 1
                } else if !a.has("dry-run") {
                    match save(api, f, &path) {
                        Ok(n) => {
                            e["status"] = "saved".into();
                            e["bytes"] = n.into();
                            saved += 1
                        }
                        Err(err) => {
                            failed += 1;
                            e["status"] = "failed".into();
                            e["error"] = err.1.into()
                        }
                    }
                }
                entries.push(e)
            }
        }
    }
    let fields = [
        "conversationId",
        "conversation",
        "messageTs",
        "time",
        "user",
        "userName",
        "realName",
        "permalink",
        "fileId",
        "name",
        "mimetype",
        "size",
        "savedPath",
        "status",
        "bytes",
        "error",
    ];
    let mut csv = format!("{}\n", fields.join(","));
    for e in &entries {
        csv.push_str(
            &fields
                .iter()
                .map(|k| match &e[*k] {
                    Value::Null => String::new(),
                    Value::String(s) => format!("\"{}\"", s.replace('"', "\"\"")),
                    v => v.to_string(),
                })
                .collect::<Vec<_>>()
                .join(","),
        );
        csv.push('\n')
    }
    let j = dir.join("manifest.json");
    let f = dir.join("manifest.csv");
    crate::store::private(&j, format!("{:#}\n", json!(entries)).as_bytes(), false)?;
    crate::store::private(&f, csv.as_bytes(), false)?;
    if a.has("json") {
        println!(
            "{:#}",
            json!({"outDir":dir,"messagesScanned":scan,"messagesWithFiles":with,"files":entries.len(),"saved":saved,"failed":failed,"skipped":skipped,"manifestJson":j,"manifestCsv":f})
        )
    } else {
        println!(
            "{} {} of {} files from {with} messages into {}\nManifest: {}, {}",
            if a.has("dry-run") {
                "Would save"
            } else {
                "Saved"
            },
            if a.has("dry-run") {
                entries.len() - skipped
            } else {
                saved
            },
            entries.len(),
            dir.display(),
            j.display(),
            f.display()
        )
    }
    Ok(())
}
pub(super) fn run(ctx: &Context, api: &Api) -> Result<()> {
    let a = ctx.args;
    if ctx.op() == "download" {
        return download(api, a);
    }
    let data = collect(api, a)?;
    if ctx.op() == "attachments" {
        return export(api, a, &data);
    }
    if a.has("json") {
        println!("{data:#}");
        return Ok(());
    }
    println!(
        "Slack messages {} → {}",
        &text(&data, "since")[..10],
        &text(&data, "until")[..10]
    );
    for c in items(&data, "conversations") {
        println!("\n#{}", text(c, "name"));
        for m in items(c, "messages") {
            for msg in std::iter::once(m).chain(items(m, "replies")) {
                println!(
                    "{}  {}: {}",
                    text(msg, "ts"),
                    msg["userName"]
                        .as_str()
                        .or(msg["user"].as_str())
                        .unwrap_or("unknown"),
                    text(msg, "text")
                )
            }
        }
    }
    Ok(())
}
