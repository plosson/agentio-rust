use super::*;
fn safe(raw: &str) -> String {
    let s = raw
        .chars()
        .map(|c| {
            if c.is_control() || "/\\:*?\"<>|".contains(c) {
                '_'
            } else {
                c
            }
        })
        .take(130)
        .collect::<String>();
    let s = s.trim().trim_matches('.');
    if s.is_empty() {
        "attachment".into()
    } else {
        s.into()
    }
}
fn path(raw: &str) -> Result<String> {
    if raw.split('/').any(|s| matches!(s, "." | ".." | "")) {
        return Err(invalid("Invalid resource name"));
    }
    Ok(raw.split('/').map(enc).collect::<Vec<_>>().join("/"))
}
fn fetch(api: &Client, f: &Value, dest: &mut String, auto: bool) -> Result<u64> {
    if let Some(id) = f["driveDataRef"]["driveFileId"].as_str() {
        let drive = Client {
            base: "https://www.googleapis.com/drive/v3",
            token: api.token,
        };
        let id = enc(id);
        let meta = drive.get(&format!(
            "/files/{id}?fields=mimeType,name&supportsAllDrives=true"
        ))?;
        let route = if let Some(ty) =
            text(&meta, "mimeType").strip_prefix("application/vnd.google-apps.")
        {
            let ext = match ty {
                "document" => "docx",
                "spreadsheet" => "xlsx",
                "presentation" => "pptx",
                "drawing" => "png",
                "script" => "json",
                _ => return Err(invalid("Unsupported Google file type")),
            };
            if auto && !dest.to_ascii_lowercase().ends_with(&format!(".{ext}")) {
                dest.push_str(&format!(".{ext}"))
            }
            let mime = if ty == "script" {
                "application/vnd.google-apps.script+json"
            } else {
                files::mime(ext)?
            };
            query(&format!("/files/{id}/export"), &[("mimeType", mime.into())])
        } else {
            format!("/files/{id}?alt=media&supportsAllDrives=true")
        };
        files::download(&drive, &route, Some(dest))
    } else {
        let resource = path(text(&f["attachmentDataRef"], "resourceName"))?;
        files::download(api, &format!("/media/{resource}?alt=media"), Some(dest))
    }
}
pub(super) fn one(api: &Client, a: &Args) -> Result<()> {
    let raw = a.arg(0)?;
    let f = if raw.starts_with("spaces/") && raw.contains("/attachments/") {
        api.get(&format!("/{}", path(raw)?))?
    } else {
        json!({"attachmentDataRef":{"resourceName":raw}})
    };
    let mut dest = a
        .get("out")
        .map(String::from)
        .unwrap_or_else(|| safe(text(&f, "contentName")));
    let n = fetch(api, &f, &mut dest, !a.has("out"))?;
    println!("Saved: {dest}\nBytes: {n}");
    opt(&f, "contentType", "Type");
    Ok(())
}
fn csv(v: &Value) -> String {
    let s = match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        _ => v.to_string(),
    };
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s
    }
}
pub(super) fn export(api: &Client, a: &Args, rows: &[Value], as_json: bool) -> Result<()> {
    let dir = Path::new(a.get("out").unwrap_or("gchat-attachments"));
    fs::create_dir_all(dir)?;
    let mut used = std::collections::HashSet::new();
    let mut entries = vec![];
    let mut with = 0;
    let mut saved = 0;
    let mut failed = 0;
    for m in rows {
        if !items(m, "attachment").is_empty() {
            with += 1
        }
        for f in items(m, "attachment") {
            let who = m["sender"]["displayName"]
                .as_str()
                .or(m["sender"]["email"].as_str())
                .unwrap_or("unknown");
            let name = f["contentName"]
                .as_str()
                .or_else(|| text(f, "name").rsplit('/').next())
                .unwrap_or("attachment");
            let date = text(m, "createTime").get(..10).unwrap_or("unknown-date");
            let base = format!(
                "{}_{}_{}",
                safe(date),
                safe(who)
                    .chars()
                    .take(60)
                    .collect::<String>()
                    .replace(' ', "-"),
                safe(name)
            );
            let mut filename = base.clone();
            let mut i = 2;
            while !used.insert(filename.clone()) {
                filename = if let Some((stem, ext)) = base.rsplit_once('.') {
                    format!("{stem} ({i}).{ext}")
                } else {
                    format!("{base} ({i})")
                };
                i += 1
            }
            let mut target = dir.join(filename).to_string_lossy().to_string();
            let mut entry = json!({"messageName":m["name"],"createTime":m["createTime"],"sender":who,"attachmentName":f["name"],"contentName":name,"contentType":text(f,"contentType"),"source":f["source"].as_str().unwrap_or(if f["driveDataRef"].is_object(){"DRIVE_FILE"}else{"UPLOADED_CONTENT"}),"status":"planned"});
            if let Some(email) = m["sender"]["email"].as_str() {
                entry["senderEmail"] = email.into()
            }
            if !a.has("dry-run") {
                match fetch(api, f, &mut target, true) {
                    Ok(n) => {
                        saved += 1;
                        entry["bytes"] = n.into();
                        entry["status"] = "saved".into()
                    }
                    Err(e) => {
                        failed += 1;
                        entry["error"] = e.1.into();
                        entry["status"] = "failed".into()
                    }
                }
            }
            entry["savedPath"] = target.into();
            entries.push(entry)
        }
    }
    let columns = [
        "messageName",
        "createTime",
        "sender",
        "senderEmail",
        "attachmentName",
        "contentName",
        "contentType",
        "source",
        "savedPath",
        "status",
        "bytes",
        "error",
    ];
    let mut body = format!("{}\n", columns.join(","));
    for e in &entries {
        body.push_str(
            &columns
                .iter()
                .map(|k| csv(&e[*k]))
                .collect::<Vec<_>>()
                .join(","),
        );
        body.push('\n')
    }
    let jsonfile = dir.join("manifest.json");
    let csvfile = dir.join("manifest.csv");
    crate::store::private(
        &jsonfile,
        format!("{:#}\n", json!(entries)).as_bytes(),
        false,
    )?;
    crate::store::private(&csvfile, body.as_bytes(), false)?;
    if as_json {
        println!(
            "{:#}",
            json!({"outDir":dir,"messagesScanned":rows.len(),"messagesWithAttachments":with,"attachments":entries.len(),"saved":saved,"failed":failed,"manifestJson":jsonfile,"manifestCsv":csvfile,"entries":entries})
        )
    } else {
        println!(
            "Messages scanned: {}\nMessages with attachments: {with}\nAttachments: {}",
            rows.len(),
            entries.len()
        );
        if a.has("dry-run") {
            println!("Dry run: nothing downloaded")
        } else {
            println!("Saved: {saved}\nFailed: {failed}")
        }
        println!(
            "Folder: {}\nManifest: {}, {}",
            dir.display(),
            jsonfile.display(),
            csvfile.display()
        )
    }
    Ok(())
}
