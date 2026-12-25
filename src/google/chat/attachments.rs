use super::*;
use crate::attachment::{safe, unique};
use std::{collections::HashSet, sync::Mutex};
const REAUTH: &str =
    "Drive attachments need the drive.readonly scope: run `agentio profile reauth gchat <profile>`";
type Reply = ureq::http::Response<ureq::Body>;

fn path(raw: &str) -> Result<String> {
    if raw.split('/').any(|s| matches!(s, "." | ".." | "")) {
        return Err(invalid("Invalid resource name"));
    }
    Ok(raw.split('/').map(enc).collect::<Vec<_>>().join("/"))
}
fn error(msg: impl Into<String>) -> Error {
    Error("API_ERROR", msg.into())
}
fn get(api: &Client, route: &str, drive: bool) -> Result<Reply> {
    let mut res = services::request_raw(
        "GET",
        &format!("{}{route}", api.base),
        Some(api.token()?),
        Value::Null,
    )?;
    let status = res.status().as_u16();
    if res.status().is_success() {
        return Ok(res);
    }
    let mut msg = format!("HTTP {status}");
    if let Ok(v) = res
        .body_mut()
        .with_config()
        .limit(1024 * 1024)
        .read_json::<Value>()
    {
        let detail = nonempty(&v["error"], "message")
            .map(str::to_owned)
            .unwrap_or_else(|| v.to_string().chars().take(200).collect());
        if !detail.contains(api.token()?) {
            msg.push_str(&format!(": {detail}"));
        }
    }
    if drive && matches!(status, 401 | 403) {
        msg.push_str(&format!(
            ". {REAUTH}, and check you can open the file in Drive"
        ));
    }
    Err(error(msg))
}
struct Downloads<'a> {
    chat: &'a Client<'a>,
    drive: &'a Client<'a>,
    allowed: bool,
}
impl<'a> Downloads<'a> {
    fn new(ctx: &Context, chat: &'a Client, drive: &'a Client) -> Self {
        let allowed = nonempty(ctx.credentials, "scope").is_none_or(|s| {
            s.split_whitespace().any(|scope| {
                matches!(
                    scope,
                    "https://www.googleapis.com/auth/drive.readonly"
                        | "https://www.googleapis.com/auth/drive"
                )
            })
        });
        Self {
            chat,
            drive,
            allowed,
        }
    }
    fn open(&self, f: &Value) -> Result<(Reply, &'static str)> {
        let Some(id) = nonempty(&f["driveDataRef"], "driveFileId") else {
            if f["source"] != "DRIVE_FILE"
                && let Some(resource) = nonempty(&f["attachmentDataRef"], "resourceName")
            {
                return Ok((
                    get(
                        self.chat,
                        &format!("/media/{}?alt=media", path(resource)?),
                        false,
                    )?,
                    "",
                ));
            }
            return Err(error(
                "Attachment has no downloadable reference (no attachmentDataRef or driveDataRef)",
            ));
        };
        if !self.allowed {
            return Err(error(format!(
                "This profile was signed in without Drive access. {REAUTH}"
            )));
        }
        let id = enc(id);
        const PREFIX: &str = "application/vnd.google-apps.";
        let mut mime = text(f, "contentType").to_owned();
        if !mime.starts_with(PREFIX) {
            let mut meta = get(
                self.drive,
                &format!("/files/{id}?fields=mimeType,name&supportsAllDrives=true"),
                true,
            )?;
            let info = meta
                .body_mut()
                .read_json::<Value>()
                .map_err(|_| error("Invalid Drive metadata"))?;
            mime = text(&info, "mimeType").to_owned();
        }
        if let Some(ty) = mime.strip_prefix(PREFIX) {
            let ext = match ty {
                "document" => "docx",
                "spreadsheet" => "xlsx",
                "presentation" => "pptx",
                "drawing" => "png",
                "script" => "json",
                _ => {
                    return Err(error(format!(
                        "Google {ty} files cannot be downloaded or exported"
                    )));
                }
            };
            let format = if ty == "script" {
                "application/vnd.google-apps.script+json"
            } else {
                files::mime(ext)?
            };
            let route = query(
                &format!("/files/{id}/export"),
                &[("mimeType", format.into())],
            );
            return Ok((get(self.drive, &route, true)?, ext));
        }
        Ok((
            get(
                self.drive,
                &format!("/files/{id}?alt=media&supportsAllDrives=true"),
                true,
            )?,
            "",
        ))
    }
}
pub(super) fn one(ctx: &Context, api: &Client, drive: &Client) -> Result<()> {
    let a = ctx.args;
    let raw = a.arg(0)?;
    let f = if matches!(
        raw.split('/').collect::<Vec<_>>().as_slice(),
        ["spaces", _, "messages", _, "attachments", _, ..]
    ) {
        api.request_with_status("GET", &format!("/{}", path(raw)?), Value::Null)
            .map_err(|e| {
                api_error(
                    e,
                    "get attachment",
                    "Use the attachment name from `agentio gchat get --format json`",
                )
            })?
    } else {
        json!({"attachmentDataRef":{"resourceName":raw}})
    };
    let (mut res, ext) = Downloads::new(ctx, api, drive)
        .open(&f)
        .map_err(|e| error(format!("Failed to download attachment: {}", e.1)))?;
    let explicit = a.get("out").filter(|s| !s.is_empty());
    let mut dest = explicit
        .map(String::from)
        .unwrap_or_else(|| safe(text(&f, "contentName"), false));
    if explicit.is_none() && !ext.is_empty() && !dest.to_lowercase().ends_with(&format!(".{ext}")) {
        dest.push_str(&format!(".{ext}"));
    }
    if let Some(parent) = Path::new(&dest).parent() {
        fs::create_dir_all(parent)?;
    }
    let n = files::save_download(&mut res.body_mut().as_reader(), &dest)?;
    println!("Saved: {dest}\nBytes: {n}");
    opt(&f, "contentType", "Type");
    Ok(())
}
const COLUMNS: [&str; 12] = [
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
fn sender(s: &Value) -> &str {
    if let Some(display) = nonempty(s, "displayName")
        && display != text(s, "name")
    {
        return display;
    }
    if let Some(email) = nonempty(s, "email") {
        return email.split('@').next().unwrap_or(email);
    }
    nonempty(s, "name")
        .map(|v| v.trim_start_matches("users/"))
        .unwrap_or("unknown")
}

pub(super) struct Export<'a> {
    downloads: Downloads<'a>,
    dir: &'a Path,
    dry: bool,
    used: Mutex<HashSet<String>>,
    entries: Vec<Value>,
    scanned: usize,
    with: usize,
}
impl<'a> Export<'a> {
    pub(super) fn new(ctx: &'a Context, api: &'a Client, drive: &'a Client) -> Result<Self> {
        let dir = Path::new(ctx.args.get("out").unwrap_or("gchat-attachments"));
        fs::create_dir_all(dir)?;
        Ok(Self {
            downloads: Downloads::new(ctx, api, drive),
            dir,
            dry: ctx.args.has("dry-run"),
            used: Mutex::default(),
            entries: vec![],
            scanned: 0,
            with: 0,
        })
    }
    fn save(&self, f: &Value, base: &str, entry: &mut Value) -> Result<()> {
        let (mut response, ext) = self.downloads.open(f)?;
        if !ext.is_empty() && !base.to_lowercase().ends_with(&format!(".{ext}")) {
            let mut used = self.used.lock().unwrap();
            used.remove(&base.to_lowercase());
            let name = unique(&format!("{base}.{ext}"), &mut used);
            entry["savedPath"] = json!(self.dir.join(name));
        }
        let bytes = files::save_download(
            &mut response.body_mut().as_reader(),
            text(entry, "savedPath"),
        )?;
        entry["bytes"] = bytes.into();
        entry["status"] = "saved".into();
        Ok(())
    }
    pub(super) fn page(&mut self, rows: &[Value], users: &Value) {
        self.scanned += rows.len();
        let mut tasks = vec![];
        for raw in rows {
            if items(raw, "attachment").is_empty() {
                continue;
            }
            self.with += 1;
            let m = map_message(raw, users);
            let who = sender(&m["sender"]);
            let time = text(&m, "createTime");
            let date = time
                .get(..10)
                .filter(|s| chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok())
                .unwrap_or("unknown-date");
            for f in items(&m, "attachment") {
                let name = nonempty(f, "contentName")
                    .or_else(|| text(f, "name").rsplit('/').next().filter(|s| !s.is_empty()))
                    .unwrap_or("attachment");
                let base = unique(
                    &format!("{date}_{}_{}", safe(who, true), safe(name, false)),
                    self.used.get_mut().unwrap(),
                );
                let mut entry = json!({"messageName":m["name"],"createTime":time,"sender":who});
                if let Some(email) = nonempty(&m["sender"], "email") {
                    entry["senderEmail"] = email.into();
                }
                entry["attachmentName"] = f["name"].clone();
                entry["contentName"] = name.into();
                entry["contentType"] = text(f, "contentType").into();
                entry["source"] = nonempty(f, "source")
                    .unwrap_or(if f["driveDataRef"].is_object() {
                        "DRIVE_FILE"
                    } else {
                        "UPLOADED_CONTENT"
                    })
                    .into();
                entry["savedPath"] = json!(self.dir.join(&base));
                entry["status"] = "planned".into();
                tasks.push((f.clone(), base, entry));
            }
        }
        let start = self.entries.len();
        let process = |index: usize, (f, base, mut entry): (Value, String, Value)| {
            if !self.dry
                && let Err(e) = self.save(&f, &base, &mut entry)
            {
                entry["status"] = "failed".into();
                entry["error"] = e.1.into();
            }
            let status = if entry["status"] == "failed" {
                format!("failed: {}", text(&entry, "error"))
            } else {
                text(&entry, "status").into()
            };
            eprintln!(
                "[{}] {} -> {} ({status})",
                start + index + 1,
                text(&entry, "contentName"),
                text(&entry, "savedPath")
            );
            (index, entry)
        };
        let count = tasks.len();
        let queue = Mutex::new(tasks.into_iter().enumerate());
        let mut done = std::thread::scope(|scope| {
            let mut workers = vec![];
            for _ in 0..count.min(if self.dry { 1 } else { 4 }) {
                workers.push(scope.spawn(|| {
                    let mut results = vec![];
                    loop {
                        let Some((index, task)) = queue.lock().unwrap().next() else {
                            break;
                        };
                        results.push(process(index, task));
                    }
                    results
                }));
            }
            workers
                .into_iter()
                .flat_map(|w| w.join().unwrap())
                .collect::<Vec<_>>()
        });
        done.sort_by_key(|(i, _)| *i);
        self.entries.extend(done.into_iter().map(|(_, e)| e));
    }
    pub(super) fn finish(self, as_json: bool) -> Result<()> {
        let dir = self.dir;
        let entries = self.entries;
        let mut body = format!("{}\n", COLUMNS.join(","));
        for entry in &entries {
            body.push_str(
                &COLUMNS
                    .iter()
                    .map(|k| csv(&entry[*k]))
                    .collect::<Vec<_>>()
                    .join(","),
            );
            body.push('\n');
        }
        let jsonfile = dir.join("manifest.json");
        let csvfile = dir.join("manifest.csv");
        crate::store::private(
            &jsonfile,
            format!("{:#}\n", json!(entries)).as_bytes(),
            false,
        )?;
        crate::store::private(&csvfile, body.as_bytes(), false)?;
        let saved = entries.iter().filter(|e| e["status"] == "saved").count();
        let failures = entries
            .iter()
            .filter(|e| e["status"] == "failed")
            .collect::<Vec<_>>();
        let failed = failures.len();
        if as_json {
            println!(
                "{:#}",
                json!({"outDir":dir,"messagesScanned":self.scanned,"messagesWithAttachments":self.with,"attachments":entries.len(),"saved":saved,"failed":failed,"manifestJson":jsonfile,"manifestCsv":csvfile})
            );
        } else {
            println!(
                "Messages scanned: {}\nMessages with attachments: {}\nAttachments: {}",
                self.scanned,
                self.with,
                entries.len()
            );
            if self.dry {
                println!("Dry run: nothing downloaded");
            } else {
                println!("Saved: {saved}\nFailed: {failed}");
            }
            println!(
                "Folder: {}\nManifest: {}, {}",
                dir.display(),
                jsonfile.display(),
                csvfile.display()
            );
            if failed > 0 {
                println!("\nFailures:");
                for entry in failures.iter().take(20) {
                    println!(
                        "  {} ({}): {}",
                        text(entry, "contentName"),
                        text(entry, "messageName"),
                        text(entry, "error")
                    );
                }
                if failed > 20 {
                    println!("  … {} more in the manifest", failed - 20);
                }
            }
        }
        if failed > 0 {
            return Err(Error("PARTIAL_FAILURE", String::new()));
        }
        Ok(())
    }
}

// Stream file bytes between the metadata and the closing multipart boundary.
fn upload(api: &Client, sid: &str, name: &str) -> Result<Value> {
    use std::io::{Cursor, Read};
    let p = Path::new(name);
    let ext = p
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let mime = match ext.as_str() {
        "gif" => "image/gif",
        "webp" => "image/webp",
        "mp4" => "video/mp4",
        "mov" => "video/quicktime",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "png" | "jpg" | "jpeg" | "svg" | "pdf" | "txt" | "md" | "csv" | "json" | "zip" | "docx"
        | "xlsx" | "pptx" => files::mime(&ext)?,
        _ => "application/octet-stream",
    };
    let unreadable = || {
        invalid(format!(
            "Failed to read attachment: {name}\nSuggestion: Check that the file exists and is readable"
        ))
    };
    let file = fs::File::open(p).map_err(|_| unreadable())?;
    if !file.metadata()?.is_file() {
        return Err(unreadable());
    }
    let filename = p
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(unreadable)?;
    let boundary = crate::crypto::random_key();
    let metadata = json!({"filename":filename});
    let prefix = format!(
        "--{boundary}\r\nContent-Type: application/json\r\n\r\n{metadata}\r\n--{boundary}\r\nContent-Type: {mime}\r\n\r\n"
    );
    let end = format!("\r\n--{boundary}--\r\n");
    let mut body = Cursor::new(prefix).chain(file).chain(Cursor::new(end));
    let url = format!(
        "{}/upload/v1/spaces/{}/attachments:upload?uploadType=multipart",
        api.base.trim_end_matches("/v1"),
        enc(sid)
    );
    let op = format!("upload attachment \"{filename}\"");
    let hint = "Check that the space ID is valid, OAuth scope includes chat.messages.create, and the file is under 200MB";
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(300)))
        .http_status_as_error(false)
        .build()
        .into();
    let mut response = agent
        .post(url)
        .header("Authorization", format!("Bearer {}", api.token()?))
        .header(
            "Content-Type",
            format!("multipart/related; boundary={boundary}"),
        )
        .send(ureq::SendBody::from_reader(&mut body))
        .map_err(|_| api_error((0, error("Upload failed")), &op, hint))?;
    let status = response.status();
    let mut data = response.body_mut().read_json::<Value>().unwrap_or_default();
    if !status.is_success() {
        let reason = nonempty(&data["error"], "message")
            .filter(|s| !api.token.is_some_and(|t| s.contains(t)))
            .unwrap_or("Upload failed");
        return Err(api_error((status.as_u16(), error(reason)), &op, hint));
    }
    if !data["attachmentDataRef"].is_object() {
        return Err(error(format!(
            "Upload of \"{filename}\" returned no attachmentDataRef\nSuggestion: Retry, or check that the file size is under the Chat API limit (200MB)"
        )));
    }
    Ok(json!({"attachmentDataRef":data["attachmentDataRef"].take()}))
}

pub(super) fn upload_all(api: &Client, sid: &str, paths: &[String]) -> Result<Vec<Value>> {
    let mut refs = vec![];
    for group in paths.chunks(4) {
        let batch = std::thread::scope(|scope| {
            let workers = group
                .iter()
                .map(|name| scope.spawn(|| upload(api, sid, name)))
                .collect::<Vec<_>>();
            workers
                .into_iter()
                .map(|worker| worker.join().unwrap())
                .collect::<Result<Vec<_>>>()
        })?;
        refs.extend(batch);
    }
    Ok(refs)
}
