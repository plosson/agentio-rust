use super::*;
use std::path::{Path, PathBuf};
use unicode_normalization::UnicodeNormalization;

pub(super) fn file(f: &Value) -> Value {
    let name = [text(f, "name"), text(f, "title")]
        .into_iter()
        .find(|s| !s.is_empty())
        .unwrap_or_else(|| text(f, "id"));
    let mut v = json!({"id":f["id"],"name":name});
    if f["size"].is_number() {
        v["size"] = f["size"].clone()
    }
    for k in ["mimetype", "permalink", "mode", "url_private_download"] {
        if let Some(s) = f[k]
            .as_str()
            .filter(|s| !s.is_empty() && (k != "mode" || *s != "hosted"))
        {
            v[if k == "url_private_download" {
                "urlPrivateDownload"
            } else {
                k
            }] = s.into()
        }
    }
    v
}

fn safe(raw: &str, sender: bool) -> String {
    let cleaned = raw
        .nfc()
        .filter(|c| !c.is_ascii_control())
        .map(|c| if "/\\:*?\"<>|".contains(c) { '_' } else { c })
        .collect::<String>();
    let cleaned = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let name = cleaned.trim_start_matches('.').trim_end_matches([' ', '.']);
    if name.is_empty() {
        return if sender { "unknown" } else { "attachment" }.into();
    }
    let limit = if sender { 60 } else { 120 };
    let mut name = if name.encode_utf16().count() > limit {
        let ext = name
            .rfind('.')
            .map(|i| &name[i..])
            .filter(|s| s.encode_utf16().count() <= 10)
            .unwrap_or("");
        let mut budget = limit - ext.encode_utf16().count();
        let stem = name
            .chars()
            .take_while(|c| {
                if let Some(left) = budget.checked_sub(c.len_utf16()) {
                    budget = left;
                    true
                } else {
                    false
                }
            })
            .collect::<String>();
        format!("{}{ext}", stem.trim_end())
    } else {
        name.to_owned()
    };
    if sender {
        name = name.replace(' ', "-")
    }
    name
}
fn destination(out: Option<&str>, name: &str) -> Result<PathBuf> {
    let dir = Path::new(out.unwrap_or("."));
    if let Some(s) = out {
        if s.ends_with(['/', '\\']) {
            std::fs::create_dir_all(dir)?
        } else if !dir.is_dir() {
            return Ok(dir.into());
        }
    }
    Ok(std::path::absolute(dir)?.join(safe(name, false)))
}
fn save(api: &Api, f: &Value, path: &Path) -> Result<(u64, Value)> {
    let full = if f["urlPrivateDownload"].is_string() {
        f.clone()
    } else {
        file(&api.call("files.info", json!({"file":f["id"]}))?["file"])
    };
    let url = full["urlPrivateDownload"].as_str().ok_or_else(|| {
        let mode = full["mode"]
            .as_str()
            .map(|m| format!(" ({m} file)"))
            .unwrap_or_default();
        Error(
            "NOT_FOUND",
            format!("Slack offers no download for {}{mode}", text(&full, "name")),
        )
    })?;
    let response = api.download_response(url)?;
    let bytes = store_response(&full, path, response)?;
    Ok((bytes, full))
}
fn store_response(
    full: &Value,
    path: &Path,
    mut response: ureq::http::Response<ureq::Body>,
) -> Result<u64> {
    let name = text(full, "name");
    if response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|s| s.starts_with("text/html"))
        && full["mimetype"] != "text/html"
    {
        return Err(Error(
            "PERMISSION_DENIED",
            format!("Slack answered with its sign-in page instead of {name}"),
        ));
    }
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    let n = std::io::copy(&mut response.body_mut().as_reader(), &mut tmp)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(n)
}
pub(super) fn download(api: &Api, a: &Args) -> Result<()> {
    let id = canvases::file_id(a.arg(0)?.trim())?;
    let info = file(&api.call("files.info", json!({"file":id}))?["file"]);
    let path = destination(a.get("out"), text(&info, "name"))?;
    let (n, f) = save(api, &info, &path)?;
    if a.has("json") {
        println!("{:#}", json!({"path":path,"bytes":n,"file":f}))
    } else {
        println!("Saved: {}\nBytes: {n}", path.display());
        opt(&f, "mimetype", "Type")
    }
    Ok(())
}
fn skip_reason(f: &Value) -> Option<&'static str> {
    match text(f, "mode") {
        "tombstone" => Some("The file was deleted"),
        "hidden_by_limit" => Some("Hidden by the workspace's message history limit"),
        "external" => Some("A link to a file stored outside Slack"),
        _ => None,
    }
}
fn progress(i: usize, e: &Value) {
    let error = e["error"]
        .as_str()
        .map(|s| format!(": {s}"))
        .unwrap_or_default();
    eprintln!(
        "[{}] {} -> {} ({}{error})",
        i + 1,
        text(e, "name"),
        text(e, "savedPath"),
        text(e, "status")
    )
}
pub(super) fn export(api: &Api, a: &Args, data: &Value) -> Result<bool> {
    let dir = Path::new(a.get("out").unwrap_or("slack-attachments"));
    std::fs::create_dir_all(dir)?;
    let (mut scan, mut with, mut saved, mut failed, mut skipped) = (0, 0, 0, 0, 0);
    let mut entries = vec![];
    let mut jobs = vec![];
    let absolute = std::path::absolute(dir)?;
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
                    safe(sender, true),
                    safe(text(f, "name"), false)
                );
                let mut name = base.clone();
                let mut n = 2;
                while !used.insert(name.to_lowercase()) {
                    name = if let Some((stem, ext)) = base.rsplit_once('.') {
                        format!("{stem} ({n}).{ext}")
                    } else {
                        format!("{base} ({n})")
                    };
                    n += 1
                }
                let path = absolute.join(name);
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
                let i = entries.len();
                if let Some(reason) = skip_reason(f) {
                    e["status"] = "skipped".into();
                    e["error"] = reason.into();
                    skipped += 1;
                    progress(i, &e);
                } else if a.has("dry-run") {
                    progress(i, &e)
                } else {
                    jobs.push((i, f, path))
                }
                entries.push(e)
            }
        }
    }
    // Workers download in parallel. The main thread writes entries in message order.
    let pending = std::sync::Mutex::new(jobs.into_iter());
    std::thread::scope(|scope| {
        let (tx, rx) = std::sync::mpsc::channel();
        let workers = pending.lock().unwrap().len().min(4);
        for _ in 0..workers {
            let tx = tx.clone();
            let pending = &pending;
            scope.spawn(move || {
                loop {
                    let Some((i, f, path)) = pending.lock().unwrap().next() else {
                        break;
                    };
                    if tx.send((i, save(api, f, &path).map(|p| p.0))).is_err() {
                        break;
                    }
                }
            });
        }
        drop(tx);
        for (i, result) in rx {
            let e = &mut entries[i];
            match result {
                Ok(n) => {
                    e["status"] = "saved".into();
                    e["bytes"] = n.into();
                    saved += 1
                }
                Err(err) => {
                    e["status"] = "failed".into();
                    e["error"] = err.1.into();
                    failed += 1
                }
            }
            progress(i, e);
        }
    });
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
                    Value::String(s) if !s.contains([',', '"', '\r', '\n']) => s.clone(),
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
        let (verb, n) = if a.has("dry-run") {
            ("Would save", entries.len() - skipped)
        } else {
            ("Saved", saved)
        };
        println!(
            "{verb} {n} of {} from {} into {}",
            plural(entries.len(), "file"),
            plural(with, "message"),
            dir.display()
        );
        if skipped > 0 {
            println!("Skipped: {skipped} (deleted, hidden or stored outside Slack)")
        }
        if failed > 0 {
            println!("Failed: {failed} (see the error column in the manifest)")
        }
        println!("Manifest: {}, {}", j.display(), f.display())
    }
    Ok(failed > 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn download_directory_and_sign_in_page() {
        let dir = tempfile::tempdir().unwrap();
        let folder = format!("{}/sub/", dir.path().display());
        let target = destination(Some(&folder), "../bad:report.pdf").unwrap();
        assert_eq!(target, dir.path().join("sub/_bad_report.pdf"));
        let response = |mime: &str, data: &'static str| {
            ureq::http::Response::builder()
                .header("Content-Type", mime)
                .body(ureq::Body::builder().data(data))
                .unwrap()
        };
        let file = json!({"name":"report.pdf","mimetype":"application/pdf"});
        assert_eq!(
            store_response(&file, &target, response("application/pdf", "fixture")).unwrap(),
            7
        );
        let err = store_response(
            &file,
            &target,
            response("text/html; charset=utf-8", "login"),
        )
        .unwrap_err();
        assert_eq!(err.0, "PERMISSION_DENIED");
        assert_eq!(std::fs::read_to_string(target).unwrap(), "fixture");
    }

    #[test]
    fn export_fetches_missing_details_and_reports_failures() {
        let tmp = tempfile::tempdir().unwrap();
        let args = Args::parse(
            &crate::catalog::load(),
            &[
                "slack",
                "attachments",
                "--since",
                "2024-01-01",
                "--out",
                tmp.path().to_str().unwrap(),
            ],
        )
        .unwrap();
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.server_addr());
        let worker = std::thread::spawn(move || {
            let mut r = server
                .recv_timeout(Duration::from_secs(3))
                .unwrap()
                .unwrap();
            assert_eq!(r.url(), "/files.info");
            let mut body = String::new();
            r.as_reader().read_to_string(&mut body).unwrap();
            assert_eq!(body, "file=F000001");
            let data =
                json!({"ok":true,"file":{"id":"F000001","name":"report.pdf","mode":"snippet"}});
            r.respond(tiny_http::Response::from_string(data.to_string()))
                .unwrap()
        });
        let data = json!({"conversations":[{"id":"C01","name":"team","messages":[{"ts":"1704067201.100000","files":[
        {"id":"F000001","name":"report.pdf"},{"id":"F000002","name":"external","mode":"external"},{"id":"F000003","name":"unsafe","urlPrivateDownload":"https://files.slack.com.invalid/x"}]}]}]});
        assert!(export(&Api::new(&base, "fixture"), &args, &data).unwrap());
        worker.join().unwrap();
        let rows: Value =
            serde_json::from_slice(&std::fs::read(tmp.path().join("manifest.json")).unwrap())
                .unwrap();
        assert_eq!(
            rows[0]["error"],
            "Slack offers no download for report.pdf (snippet file)"
        );
        assert_eq!(rows[0]["status"], "failed");
        assert_eq!(rows[1]["status"], "skipped");
        assert_eq!(rows[2]["error"], "Unexpected Slack file host");
    }
}
