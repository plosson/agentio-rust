use super::*;
use crate::attachment::{AttachmentNames, Download, filename, mkdir, safe};
use std::path::{Path, PathBuf};

pub(super) fn file(f: &Value) -> Value {
    let mut v = json!({});
    if let Some(id) = f.get("id") {
        v["id"] = id.clone()
    }
    if let Some(name) = ["name", "title"]
        .iter()
        .filter_map(|k| f.get(k))
        .find(|v| js_truthy(v))
        .or_else(|| f.get("id"))
    {
        v["name"] = name.clone();
    }
    for k in [
        "mimetype",
        "size",
        "url_private_download",
        "permalink",
        "mode",
    ] {
        let include = match k {
            "size" => f[k].is_number(),
            "mode" => js_truthy(&f[k]) && f[k] != "hosted",
            _ => js_truthy(&f[k]),
        };
        if include {
            v[if k == "url_private_download" {
                "urlPrivateDownload"
            } else {
                k
            }] = f[k].clone()
        }
    }
    v
}

fn file_info(api: &Api, id: &str) -> Result<Value> {
    let data = api.call("files.info", json!({"file":id}))?;
    match data.get("file") {
        Some(raw) if !raw.is_null() && raw["id"].is_null() => Err(Error::required("Slack file ID")),
        Some(raw) if !raw.is_null() => Ok(file(raw)),
        other => {
            let value = if other.is_some() { "null" } else { "undefined" };
            Err(Error(
                "UNKNOWN_ERROR",
                format!("{value} is not an object (evaluating 'raw.id')"),
            ))
        }
    }
}

fn destination(out: Option<&str>, name: &str) -> Result<Download> {
    let dir = Path::new(out.unwrap_or("."));
    if let Some(s) = out {
        if s.ends_with(['/', '\\']) {
            mkdir(dir)?
        } else if !dir.is_dir() {
            return Ok(Download::Explicit(dir.into()));
        }
    }
    Ok(Download::Named(
        paths::resolve(dir)?.join(safe(name, false)),
    ))
}
fn save(api: &Api, f: &Value, path: &Download) -> Result<(u64, Value)> {
    let full = if js_truthy(&f["urlPrivateDownload"]) {
        f.clone()
    } else {
        file_info(api, &js_field(f, "id"))?
    };
    let name = js_field(&full, "name");
    if !js_truthy(&full["urlPrivateDownload"]) {
        check_interpolation(&full["mode"])?;
        let mode = full
            .get("mode")
            .filter(|m| js_truthy(m))
            .map(|m| format!(" ({} file)", js_label(m)))
            .unwrap_or_default();
        return Err(Error(
            "NOT_FOUND",
            format!("Slack offers no download for {name}{mode}"),
        ));
    }
    check_interpolation(&full["urlPrivateDownload"])?;
    let url = js_field(&full, "urlPrivateDownload");
    let response = api.download_response(&url, &name)?;
    let bytes = store_response(&full, path, response)?;
    Ok((bytes, full))
}
fn store_response(
    full: &Value,
    path: &Download,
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
            format!(
                "Slack answered with its sign-in page instead of {name}\nSuggestion: Add files:read under User Token Scopes in your Slack app, reinstall it, then run: agentio slack profile add"
            ),
        ));
    }
    path.write(response.body_mut().as_reader())
}
pub(super) fn download(api: &Api, a: &Args) -> Result<()> {
    let id = canvases::file_id(a.arg(0)?.trim_matches(js_space))?;
    let info = file_info(api, &id)?;
    let target = destination(a.get("out"), filename(&info["name"])?)?;
    let (n, f) = save(api, &info, &target)?;
    let path = target.path();
    if a.has("json") {
        println!(
            "{}",
            js_json(&json!({"path":path,"bytes":n,"file":f}), true)
        )
    } else {
        println!("Saved: {}\nBytes: {n}", path.display());
        if js_truthy(&f["mimetype"]) {
            // The download is complete even if the MIME type cannot be
            // displayed. JSON output preserves the original field instead.
            check_interpolation(&f["mimetype"])?;
            println!("Type: {}", js_label(&f["mimetype"]));
        }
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
fn visit_files<'a>(
    data: &'a Value,
    absolute: &Path,
    mut visit: impl FnMut(&'a Value, PathBuf, Value),
) -> Result<(usize, usize)> {
    let (mut scan, mut with) = (0, 0);
    let mut used = AttachmentNames::default();
    for c in items(data, "conversations") {
        for m in items(c, "messages")
            .iter()
            .flat_map(|m| std::iter::once(m).chain(items(m, "replies")))
        {
            scan += 1;
            let files = items(m, "files");
            if files.is_empty() {
                continue;
            }
            with += 1;
            let time = decode::timestamp_iso(
                m.get("ts")
                    .ok_or_else(|| Error("UNKNOWN_ERROR", "Invalid Date".into()))?,
            )?;
            let sender = ["realName", "userName", "user"]
                .into_iter()
                .map(|key| &m[key])
                .find(|v| js_truthy(v))
                .map(filename)
                .transpose()?
                .unwrap_or("unknown");
            for f in files {
                let base =
                    crate::attachment::message_filename(&time, sender, filename(&f["name"])?);
                let name = used.reserve(&base);
                let path = absolute.join(name);
                let mut e = json!({"conversationId":c["id"],"conversation":c["name"],"messageTs":m["ts"],"time":time});
                for k in ["user", "userName", "realName", "permalink"] {
                    if let Some(v) = m.get(k) {
                        e[k] = v.clone()
                    }
                }
                e["fileId"] = f["id"].clone();
                e["name"] = f["name"].clone();
                for k in ["mimetype", "size"] {
                    if let Some(v) = f.get(k) {
                        e[k] = v.clone()
                    }
                }
                e["savedPath"] = json!(path);
                e["status"] = "planned".into();
                visit(f, path, e);
            }
        }
    }
    Ok((scan, with))
}

fn completed(entries: &mut [Value], (i, result): (usize, Result<u64>)) {
    let e = &mut entries[i];
    match result {
        Ok(n) => {
            e["status"] = "saved".into();
            e["bytes"] = n.into();
        }
        Err(err) => {
            e["status"] = "failed".into();
            e["error"] = err.message().into();
        }
    }
    progress(i, e);
}

pub(super) fn export(api: &Api, a: &Args, data: &Value) -> Result<bool> {
    use std::sync::{Mutex, mpsc};
    const LIMIT: usize = 4;
    let dir = Path::new(a.get("out").unwrap_or("slack-attachments"));
    mkdir(dir)?;
    let absolute = paths::resolve(dir)?;
    let dry = a.has("dry-run");
    let mut entries = vec![];
    let (submit, jobs) = mpsc::channel::<(usize, &Value, PathBuf)>();
    let jobs = Mutex::new(jobs);
    let (scan, with) = std::thread::scope(|scope| {
        let (done, results) = mpsc::channel();
        if !dry {
            for _ in 0..LIMIT {
                let done = done.clone();
                let jobs = &jobs;
                scope.spawn(move || {
                    loop {
                        let Ok((i, file, path)) = jobs.lock().unwrap().recv() else {
                            break;
                        };
                        let result = save(api, file, &Download::Named(path)).map(|p| p.0);
                        if done.send((i, result)).is_err() {
                            break;
                        }
                    }
                });
            }
        }
        drop(done);
        // Keep only four downloads outstanding. A slot opens on any
        // completion, while each manifest row retains its original index.
        let mut pending = 0;
        let stats = visit_files(data, &absolute, |f, path, mut entry| {
            let i = entries.len();
            if let Some(reason) = skip_reason(f) {
                entry["status"] = "skipped".into();
                entry["error"] = reason.into();
            }
            entries.push(entry);
            if dry || entries[i]["status"] == "skipped" {
                progress(i, &entries[i]);
                return;
            }
            submit.send((i, f, path)).unwrap();
            pending += 1;
            if pending == LIMIT {
                completed(&mut entries, results.recv().unwrap());
                pending -= 1;
            }
        });
        drop(submit);
        for result in results {
            completed(&mut entries, result);
        }
        stats
    })?;
    let count_status = |status: &str| entries.iter().filter(|e| e["status"] == status).count();
    let (saved, failed, skipped) = (
        count_status("saved"),
        count_status("failed"),
        count_status("skipped"),
    );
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
    let total = entries.len();
    let (j, f) = crate::attachment::manifests(dir, &fields, entries)?;
    if a.has("json") {
        println!(
            "{:#}",
            json!({"outDir":dir,"messagesScanned":scan,"messagesWithFiles":with,"files":total,"saved":saved,"failed":failed,"skipped":skipped,"manifestJson":j,"manifestCsv":f})
        )
    } else {
        let (verb, n) = if a.has("dry-run") {
            ("Would save", total - skipped)
        } else {
            ("Saved", saved)
        };
        println!(
            "{verb} {n} of {} from {} into {}",
            plural(total, "file"),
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
        assert_eq!(target.path(), dir.path().join("sub/_bad_report.pdf"));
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
        assert_eq!(std::fs::read_to_string(target.path()).unwrap(), "fixture");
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
        let api = Api::new(&base, Auth::User("fixture".into()));
        assert!(export(&api, &args, &data).unwrap());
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
        assert_eq!(
            rows[2]["error"],
            "Refusing to send the Slack token to files.slack.com.invalid"
        );
    }
}
