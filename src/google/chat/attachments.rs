use super::*;
use crate::attachment::{filename, safe, unique};
use std::{
    collections::HashSet,
    sync::{Arc, Mutex, mpsc},
};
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
    let mut res = api.media(&format!("{}{route}", api.base))?;
    let status = res.status().as_u16();
    if res.status().is_success() {
        return Ok(res);
    }
    let mut msg = format!("HTTP {status}");
    if let Ok(bytes) = res
        .body_mut()
        .with_config()
        .limit(1024 * 1024)
        .read_to_vec()
    {
        let raw = api_text(&bytes);
        let token = api.token()?;
        if let Ok(v) = serde_json::from_str::<Value>(&raw)
            && !v.is_null()
            && safe_message(&raw, token)
            && safe_message(&v.to_string(), token)
        {
            let message = &v["error"]["message"];
            let detail = if js_truthy(message) {
                js_label(message)
            } else {
                String::from_utf16_lossy(&raw.encode_utf16().take(200).collect::<Vec<_>>())
            };
            if safe_message(&detail, token) {
                msg.push_str(&format!(": {detail}"));
            }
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
            s.split(js_space).any(|scope| {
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
        // A Drive reference takes precedence over an uploaded resource,
        // even when a provider returns a numeric identifier.
        let id = &f["driveDataRef"]["driveFileId"];
        if !js_truthy(id) {
            let resource = &f["attachmentDataRef"]["resourceName"];
            if f["source"] != "DRIVE_FILE" && js_truthy(resource) {
                let resource=resource.as_str().ok_or_else(||error(r#"resourceName.split is not a function. (In 'resourceName.split("/")', 'resourceName.split' is undefined)"#))?;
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
        let id = enc(&js_label(id));
        const PREFIX: &str = "application/vnd.google-apps.";
        let mime_type = |value: &Value| -> Result<String> {
            if !js_truthy(value) {
                return Ok(String::new());
            }
            value.as_str().map(str::to_owned).ok_or_else(||error(r#"mimeType?.startsWith is not a function. (In 'mimeType?.startsWith("application/vnd.google-apps.")', 'mimeType?.startsWith' is undefined)"#))
        };
        let mut mime = mime_type(&f["contentType"])?;
        if !mime.starts_with(PREFIX) {
            let mut meta = get(
                self.drive,
                &format!("/files/{id}?fields=mimeType,name&supportsAllDrives=true"),
                true,
            )?;
            let bytes = meta
                .body_mut()
                .with_config()
                .limit(1024 * 1024)
                .read_to_vec()
                .map_err(|_| error("Invalid Drive metadata"))?;
            let raw = api_text(&bytes);
            let token = self.drive.token()?;
            let info: Value = serde_json::from_str(&raw).map_err(|e| {
                error(crate::oauth::redact(
                    services::json_parse_error(&raw, &e),
                    [token],
                ))
            })?;
            if info.is_null() {
                return Err(error(
                    "null is not an object (evaluating '(await meta.json()).mimeType')",
                ));
            }
            if js_truthy(&info["mimeType"]) {
                mime = mime_type(&info["mimeType"])?;
            }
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
    let mut dest = match explicit {
        Some(path) => path.to_owned(),
        None if js_truthy(&f["contentName"]) => safe(filename(&f["contentName"])?, false),
        None => "attachment".into(),
    };
    if explicit.is_none() && !ext.is_empty() && !dest.to_lowercase().ends_with(&format!(".{ext}")) {
        dest.push_str(&format!(".{ext}"));
    }
    let n = crate::attachment::save(Path::new(&dest), res.body_mut().as_reader())?;
    println!("Saved: {dest}\nBytes: {n}");
    if js_truthy(&f["contentType"]) {
        println!("Type: {}", js_label(&f["contentType"]));
    }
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
fn sender(s: &Value) -> &str {
    if let Some(display) = nonempty(s, "displayName")
        && display != text(s, "name")
    {
        return display;
    }
    if let Some(email) = nonempty(s, "email") {
        return email.split('@').next().unwrap_or(email);
    }
    let name = text(s, "name");
    let id = name.strip_prefix("users/").unwrap_or(name);
    if id.is_empty() { "unknown" } else { id }
}

const DOWNLOADS: usize = 4;
struct Transfer {
    index: usize,
    file: Value,
    base: String,
    entry: Value,
}
pub(super) struct Files<'a> {
    downloads: Downloads<'a>,
    dir: &'a Path,
    used: Mutex<HashSet<String>>,
    dry: bool,
}
pub(super) struct Export<'a> {
    files: &'a Files<'a>,
    tasks: mpsc::Sender<Transfer>,
    completed: mpsc::Receiver<(usize, Value)>,
    pending: usize,
    entries: Vec<Value>,
    scanned: usize,
    with: usize,
}
impl<'a> Files<'a> {
    pub(super) fn new(ctx: &'a Context, api: &'a Client, drive: &'a Client) -> Result<Self> {
        let dir = Path::new(ctx.args.get("out").unwrap_or("gchat-attachments"));
        crate::attachment::mkdir(dir)?;
        Ok(Self {
            downloads: Downloads::new(ctx, api, drive),
            dir,
            dry: ctx.args.has("dry-run"),
            used: Mutex::default(),
        })
    }

    // One pool for the whole export. A page boundary does not drain the queue.
    pub(super) fn start<'s, 'env>(
        &'env self,
        scope: &'s std::thread::Scope<'s, 'env>,
    ) -> Result<Export<'env>> {
        let (tasks, queue) = mpsc::channel::<Transfer>();
        let (done, completed) = mpsc::channel();
        if !self.dry {
            let queue = Arc::new(Mutex::new(queue));
            for _ in 0..DOWNLOADS {
                let queue = queue.clone();
                let done = done.clone();
                std::thread::Builder::new().spawn_scoped(scope, move || {
                    loop {
                        let Ok(job) = queue.lock().unwrap().recv() else {
                            break;
                        };
                        let Transfer {
                            index,
                            file,
                            base,
                            mut entry,
                        } = job;
                        if let Err(e) = self.save(&file, &base, &mut entry) {
                            entry["status"] = "failed".into();
                            entry["error"] = e.1.into();
                        }
                        progress(index, &entry);
                        if done.send((index, entry)).is_err() {
                            break;
                        }
                    }
                })?;
            }
        }
        Ok(Export {
            files: self,
            tasks,
            completed,
            pending: 0,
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
            entry["savedPath"] = json!(crate::cli::paths::normalized(self.dir.join(name)));
        }
        let bytes = crate::attachment::save(
            Path::new(text(entry, "savedPath")),
            response.body_mut().as_reader(),
        )?;
        entry["bytes"] = bytes.into();
        entry["status"] = "saved".into();
        Ok(())
    }
}

fn progress(index: usize, entry: &Value) {
    let status = if entry["status"] == "failed" {
        format!("failed: {}", text(entry, "error"))
    } else {
        text(entry, "status").into()
    };
    eprintln!(
        "[{}] {} -> {} ({status})",
        index + 1,
        text(entry, "contentName"),
        text(entry, "savedPath")
    );
}

impl Export<'_> {
    fn receive(&mut self) -> Result<()> {
        let (index, entry) = self
            .completed
            .recv()
            .map_err(|_| error("Attachment download stopped"))?;
        self.entries[index] = entry;
        self.pending -= 1;
        Ok(())
    }
    pub(super) fn page(&mut self, rows: &[Value], users: &Value) -> Result<()> {
        self.scanned += rows.len();
        for raw in rows {
            if !has_attachments(raw) {
                continue;
            }
            self.with += 1;
            let m = map_message(raw, users)?;
            let who = sender(&m["sender"]);
            let time = text(&m, "createTime");
            for f in items(&m, "attachment") {
                let name = if let Some(value) = f.get("contentName") {
                    filename(value)?
                } else {
                    attachment_tail(f)?.unwrap_or("attachment")
                };
                let base = unique(
                    &crate::attachment::message_filename(time, who, name),
                    &mut self.files.used.lock().unwrap(),
                );
                let mut entry = json!({"messageName":m["name"],"createTime":time,"sender":who});
                if let Some(email) = nonempty(&m["sender"], "email") {
                    entry["senderEmail"] = email.into();
                }
                entry["attachmentName"] = f["name"].clone();
                entry["contentName"] = name.into();
                entry["contentType"] = f.get("contentType").cloned().unwrap_or_else(|| "".into());
                entry["source"] = f.get("source").cloned().unwrap_or_else(|| {
                    if f["driveDataRef"].is_object() {
                        "DRIVE_FILE".into()
                    } else {
                        "UPLOADED_CONTENT".into()
                    }
                });
                entry["savedPath"] =
                    json!(crate::cli::paths::normalized(self.files.dir.join(&base)));
                entry["status"] = "planned".into();
                let index = self.entries.len();
                if self.files.dry {
                    progress(index, &entry);
                    self.entries.push(entry);
                    continue;
                }
                self.entries.push(Value::Null);
                self.tasks
                    .send(Transfer {
                        index,
                        file: f.clone(),
                        base,
                        entry,
                    })
                    .map_err(|_| error("Attachment download stopped"))?;
                self.pending += 1;
                // Apply backpressure before reading another message or page.
                if self.pending == DOWNLOADS {
                    self.receive()?;
                }
            }
        }
        Ok(())
    }
    pub(super) fn finish(mut self, as_json: bool) -> Result<()> {
        while self.pending > 0 {
            self.receive()?;
        }
        let dir = self.files.dir;
        let entries = self.entries;
        let total = entries.len();
        let saved = entries.iter().filter(|e| e["status"] == "saved").count();
        let failed = entries.iter().filter(|e| e["status"] == "failed").count();
        let failures = entries
            .iter()
            .filter(|e| e["status"] == "failed")
            .take(20)
            .map(|entry| {
                format!(
                    "  {} ({}): {}",
                    text(entry, "contentName"),
                    text(entry, "messageName"),
                    text(entry, "error")
                )
            })
            .collect::<Vec<_>>();
        let (jsonfile, csvfile) = crate::attachment::manifests(dir, &COLUMNS, entries)?;
        if as_json {
            println!(
                "{:#}",
                json!({"outDir":dir,"messagesScanned":self.scanned,"messagesWithAttachments":self.with,"attachments":total,"saved":saved,"failed":failed,"manifestJson":jsonfile,"manifestCsv":csvfile})
            );
        } else {
            println!(
                "Messages scanned: {}\nMessages with attachments: {}\nAttachments: {}",
                self.scanned, self.with, total
            );
            if self.files.dry {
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
                for line in failures {
                    println!("{line}");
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
    let agent: ureq::Agent = crate::services::http_agent(Duration::from_secs(300));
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
            .filter(|s| !api.token.as_deref().is_some_and(|t| s.contains(t)))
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
    if paths.len() < 2 {
        return paths.iter().map(|name| upload(api, sid, name)).collect();
    }
    // Return the first failure without waiting for a stalled sibling. Workers
    // can only upload media. The caller alone can publish the final message.
    let jobs = paths
        .iter()
        .cloned()
        .enumerate()
        .collect::<std::collections::VecDeque<_>>();
    let queue = Arc::new(Mutex::new(jobs));
    let (tx, rx) = mpsc::channel();
    for _ in 0..paths.len().min(8) {
        let tx = tx.clone();
        let queue = queue.clone();
        let base = api.base.to_owned();
        let sid = sid.to_owned();
        let token = zeroize::Zeroizing::new(api.token()?.to_owned());
        std::thread::Builder::new().spawn(move || {
            let api = Client {
                base: &base,
                token: Some(Cow::Borrowed(&token)),
            };
            loop {
                let Some((index, name)) = queue.lock().unwrap().pop_front() else {
                    break;
                };
                let result = upload(&api, &sid, &name);
                if result.is_err() {
                    queue.lock().unwrap().clear();
                    let _ = tx.send((index, result));
                    break;
                }
                if tx.send((index, result)).is_err() {
                    break;
                }
            }
        })?;
    }
    drop(tx);
    let mut refs = vec![Value::Null; paths.len()];
    for _ in paths {
        let (index, result) = rx.recv().map_err(|_| error("Attachment upload stopped"))?;
        refs[index] = result?;
    }
    Ok(refs)
}
