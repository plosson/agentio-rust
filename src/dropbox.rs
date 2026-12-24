use crate::{
    cli::*,
    google::{items, opt, text},
    plugins::Context,
    profiles,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{io::Read, path::Path, time::Duration};
const RPC: &str = "https://api.dropboxapi.com/2";
const CONTENT: &str = "https://content.dropboxapi.com/2";
fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(120)))
        .http_status_as_error(false)
        .build()
        .into()
}
mod auth;
pub use auth::{refresh, renew, setup};
#[cfg(test)]
mod comparison;

fn normalize(raw: &str) -> String {
    let name = raw.trim();
    if ["id:", "rev:", "ns:"]
        .iter()
        .any(|prefix| name.starts_with(prefix))
    {
        return name.into();
    }
    let path = name.trim_end_matches('/');
    if path.is_empty() || path.starts_with('/') {
        path.into()
    } else {
        format!("/{path}")
    }
}
fn entry_type(v: &Value) -> &'static str {
    match text(v, ".tag") {
        "folder" => "folder",
        "deleted" => "deleted",
        _ => "file",
    }
}
fn account_type(v: &Value) -> &str {
    v["account_type"][".tag"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or("unknown")
}
fn http_code(status: u16) -> &'static str {
    match status {
        401 => "AUTH_FAILED",
        403 => "PERMISSION_DENIED",
        404 => "NOT_FOUND",
        429 => "RATE_LIMITED",
        _ => "API_ERROR",
    }
}
fn api_error(status: u16, op: &str, raw: &str) -> Error {
    let parsed = serde_json::from_str::<Value>(raw).unwrap_or_default();
    let summary = parsed["error_summary"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or(raw)
        .trim();
    let code = match status {
        409 if summary.contains("not_found") => "NOT_FOUND",
        409 if summary.contains("conflict") || summary.contains("malformed_path") => {
            "INVALID_PARAMS"
        }
        409 if summary.contains("no_write_permission") => "PERMISSION_DENIED",
        _ => http_code(status),
    };
    let hint = match status {
        401 => Some("Run: agentio dropbox profile add to re-authorise"),
        429 => Some("Dropbox is rate limiting this app - wait a moment and retry"),
        _ if summary.contains("conflict") => {
            Some("A file already exists at that path - pass --overwrite to replace it")
        }
        _ if summary.contains("missing_scope") => Some(
            "Enable the missing permission in the Dropbox App Console, then run: agentio dropbox profile add",
        ),
        _ => None,
    };
    let mut msg = format!("Dropbox {op} failed ({status}): {summary}");
    if let Some(hint) = hint {
        msg.push_str(&format!("\nSuggestion: {hint}"))
    }
    Error(code, msg)
}
fn header(v: &Value) -> String {
    v.to_string()
        .encode_utf16()
        .map(|u| {
            if u >= 127 {
                format!("\\u{u:04x}")
            } else {
                (u as u8 as char).to_string()
            }
        })
        .collect()
}
enum Body<'a> {
    Rpc,
    Download,
    File(&'a std::fs::File),
    Chunk(&'a [u8]),
}
struct Api<'a> {
    token: &'a str,
    rpc: &'a str,
    content: &'a str,
    agent: ureq::Agent,
}
impl<'a> Api<'a> {
    fn new(c: &'a Value) -> Result<Self> {
        Ok(Self {
            token: c["accessToken"]
                .as_str()
                .ok_or_else(|| config("Missing Dropbox access token"))?,
            rpc: RPC,
            content: CONTENT,
            agent: agent(),
        })
    }
    fn send(
        &self,
        op: &str,
        args: Value,
        data: Body<'_>,
    ) -> Result<ureq::http::Response<ureq::Body>> {
        let base = if !matches!(data, Body::Rpc) {
            self.content
        } else {
            self.rpc
        };
        let req = self
            .agent
            .post(format!("{base}/{op}"))
            .header("Authorization", format!("Bearer {}", self.token));
        let mut res = match data {
            Body::Rpc => req.send_json(args),
            Body::Download => req.header("Dropbox-API-Arg", header(&args)).send_empty(),
            Body::File(file) => req
                .header("Dropbox-API-Arg", header(&args))
                .header("Content-Type", "application/octet-stream")
                .send(file),
            Body::Chunk(chunk) => req
                .header("Dropbox-API-Arg", header(&args))
                .header("Content-Type", "application/octet-stream")
                .send(chunk),
        }
        .map_err(|_| Error("NETWORK_ERROR", "Cannot reach Dropbox".into()))?;
        if !res.status().is_success() {
            let status = res.status().as_u16();
            let raw = res
                .body_mut()
                .with_config()
                .limit(1024 * 1024)
                .read_to_string()
                .unwrap_or_default();
            let raw = if self.token.is_empty() {
                raw
            } else {
                raw.replace(self.token, "[redacted]")
            };
            return Err(api_error(status, op, &raw));
        }
        Ok(res)
    }
    fn json(&self, op: &str, args: Value, data: Body<'_>) -> Result<Value> {
        let mut res = self.send(op, args, data)?;
        let s = res
            .body_mut()
            .with_config()
            .limit(32 * 1024 * 1024)
            .read_to_string()
            .map_err(|_| config("Invalid Dropbox response"))?;
        if s.is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(&s).map_err(|_| config("Invalid Dropbox JSON"))
    }
    fn rpc(&self, op: &str, args: Value) -> Result<Value> {
        self.json(op, args, Body::Rpc)
    }
    fn upload(&self, path: &Path, commit: Value) -> Result<Value> {
        let metadata = std::fs::metadata(path).map_err(|_| {
            Error(
                "NOT_FOUND",
                format!("Local file not found: {}", path.display()),
            )
        })?;
        if metadata.is_dir() {
            return Err(invalid(format!(
                "\"{}\" is a directory\nSuggestion: Upload files one at a time; the API has no recursive upload",
                path.display()
            )));
        }
        let mut file = std::fs::File::open(path)?;
        let size = file.metadata()?.len();
        let mut response = if size <= 150 * 1024 * 1024 {
            self.json("files/upload", commit.clone(), Body::File(&file))?
        } else {
            self.upload_session(&mut file, size, &commit)?
        };
        if !response.is_object() {
            return Err(config("Invalid Dropbox upload response"));
        }
        if text(&response, "path_display").is_empty() {
            response["path_display"] = commit["path"].clone()
        }
        if response["size"].is_null() {
            response["size"] = size.into()
        }
        Ok(response)
    }
    fn upload_session(&self, file: &mut std::fs::File, size: u64, commit: &Value) -> Result<Value> {
        let mut buf = vec![0; 8 * 1024 * 1024];
        file.read_exact(&mut buf)?;
        let start = self.json(
            "files/upload_session/start",
            json!({"close":false}),
            Body::Chunk(&buf),
        )?;
        let sid = start["session_id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| config("Missing upload session"))?;
        let mut offset = buf.len() as u64;
        while offset < size {
            let n = (size - offset).min(buf.len() as u64) as usize;
            file.read_exact(&mut buf[..n])?;
            self.json(
                "files/upload_session/append_v2",
                json!({"cursor":{"session_id":sid,"offset":offset},"close":false}),
                Body::Chunk(&buf[..n]),
            )?;
            offset += n as u64;
        }
        self.json(
            "files/upload_session/finish",
            json!({"cursor":{"session_id":sid,"offset":offset},"commit":commit}),
            Body::Chunk(&[]),
        )
    }
}
fn remote(v: &Value) -> &str {
    v["path_display"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| text(v, "path_lower"))
}
fn bytes(n: u64) -> String {
    let mut size = n as f64;
    let mut level = 0;
    while size >= 1024. && level < 3 {
        size /= 1024.;
        level += 1
    }
    format!(
        "{} {}",
        format!("{size:.1}").trim_end_matches(".0"),
        ["B", "KB", "MB", "GB"][level]
    )
}
fn list(api: &Api, a: &Args, search: bool) -> Result<()> {
    let raw = a
        .get("limit")
        .unwrap_or(if search { "20" } else { "100" })
        .trim_start();
    let raw = raw.strip_prefix('+').unwrap_or(raw);
    let len = raw.bytes().take_while(u8::is_ascii_digit).count();
    let limit = raw[..len]
        .parse::<usize>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| invalid("--limit must be a positive number"))?;
    let mut rows = vec![];
    if search {
        let result=api.rpc("files/search_v2",json!({"query":a.get("query"),"options":{"path":normalize(a.get("path").unwrap_or("")),"max_results":limit.min(1000),"filename_only":a.has("filename-only")}}))?;
        rows.extend(items(&result, "matches").iter().filter_map(|m| {
            m["metadata"]
                .get("metadata")
                .filter(|v| v.is_object())
                .cloned()
        }));
    } else {
        let mut page=api.rpc("files/list_folder",json!({"path":normalize(a.pos.first().map_or("",String::as_str)),"recursive":a.has("recursive"),"limit":limit.min(2000),"include_deleted":false,"include_non_downloadable_files":true}))?;
        let mut continuations = 0;
        loop {
            rows.extend(
                items(&page, "entries")
                    .iter()
                    .filter(|e| !a.has("folders") || e[".tag"] == "folder")
                    .cloned(),
            );
            if rows.len() >= limit || page["has_more"] != true || continuations >= 50 {
                break;
            }
            continuations += 1;
            page = api.rpc(
                "files/list_folder/continue",
                json!({"cursor":page["cursor"]}),
            )?
        }
        rows.truncate(limit)
    }
    if rows.is_empty() {
        println!("No entries found");
        return Ok(());
    }
    let title = if search {
        "Search Results".into()
    } else if let Some(p) = a.pos.first().filter(|s| !s.is_empty()) {
        format!("Entries in {p}")
    } else {
        "Entries".into()
    };
    println!("{title} ({})\n", rows.len());
    for r in rows {
        let ty = entry_type(&r);
        let n = r["size"].as_u64().map(bytes).unwrap_or_else(|| "-".into());
        println!(
            "{ty:<6} {n:>9}  {:<10}  {}{}",
            text(&r, "server_modified").get(..10).unwrap_or(""),
            remote(&r),
            if ty == "folder" { "/" } else { "" }
        )
    }
    Ok(())
}
pub fn run(ctx: &Context) -> Result<()> {
    execute(ctx, &Api::new(ctx.credentials)?)
}
fn execute(ctx: &Context, api: &Api) -> Result<()> {
    let a = ctx.args;
    let op = ctx.op();
    match op.as_str() {
        "put" => ctx.writable("upload a file")?,
        "mkdir" => ctx.writable("create a folder")?,
        "move" => ctx.writable("move a file")?,
        "copy" => ctx.writable("copy a file")?,
        "delete" => ctx.writable("delete a file")?,
        "link" if !a.has("temporary") => ctx.writable("create a shared link")?,
        _ => (),
    }
    if op == "account" {
        let v = api.rpc("users/get_current_account", Value::Null)?;
        println!(
            "Account: {}\n  Email: {}{}\n  Type: {}",
            text(&v["name"], "display_name"),
            text(&v, "email"),
            if v["email_verified"] == true {
                ""
            } else {
                " (unverified)"
            },
            account_type(&v)
        );
        opt(&v, "country", "  Country");
        opt(&v, "account_id", "  ID");
        return Ok(());
    }
    if op == "list" || op == "search" {
        return list(api, a, op == "search");
    }
    if op == "put" {
        let file = Path::new(a.arg(0)?);
        let raw = a.get("path").unwrap_or("");
        let mut dest = normalize(raw);
        if dest.is_empty() || raw.trim().ends_with('/') {
            dest.push('/');
            dest.push_str(
                file.file_name()
                    .and_then(|n| n.to_str())
                    .ok_or_else(|| invalid("Invalid filename"))?,
            )
        }
        let v=api.upload(file,json!({"path":dest,"mode":if a.has("overwrite"){"overwrite"}else{"add"},"autorename":false,"mute":false}))?;
        println!(
            "Uploaded: {}\n  Size: {}",
            remote(&v),
            bytes(v["size"].as_u64().unwrap_or(0))
        );
        opt(&v, "id", "  ID");
        opt(&v, "rev", "  Rev");
        return Ok(());
    }
    let path = normalize(a.arg(0)?);
    if path.is_empty() && op == "download" {
        return Err(invalid(
            "Cannot download the account root\nSuggestion: Give a path, e.g. agentio dropbox download /Documents",
        ));
    }
    let body = json!({"path":path});
    match op.as_str() {
        "get" | "download" => {
            let v = api.rpc("files/get_metadata", body.clone())?;
            if op == "get" {
                println!(
                    "Path: {}\nName: {}\nType: {}",
                    remote(&v),
                    text(&v, "name"),
                    entry_type(&v)
                );
                opt(&v, "id", "ID");
                if let Some(n) = v["size"].as_u64() {
                    println!("Size: {}", bytes(n))
                }
                opt(&v, "server_modified", "Modified");
                opt(&v, "rev", "Rev");
                opt(&v, "content_hash", "Content hash");
            } else {
                let folder = v[".tag"] == "folder";
                let name = Path::new(text(&v, "name"))
                    .file_name()
                    .and_then(|n| n.to_str())
                    .ok_or_else(|| invalid("Invalid remote filename"))?;
                let dest = a
                    .get("output")
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .unwrap_or_else(|| format!("{name}{}", if folder { ".zip" } else { "" }));
                let mut response = api.send(
                    if folder {
                        "files/download_zip"
                    } else {
                        "files/download"
                    },
                    body,
                    Body::Download,
                )?;
                let mut tmp = tempfile::NamedTempFile::new_in(
                    Path::new(&dest)
                        .parent()
                        .filter(|p| !p.as_os_str().is_empty())
                        .unwrap_or(".".as_ref()),
                )?;
                let size = std::io::copy(&mut response.body_mut().as_reader(), &mut tmp)?;
                tmp.persist(&dest).map_err(|e| config(e.to_string()))?;
                println!(
                    "Downloaded: {}\n  Path: {dest}\n  Size: {}",
                    remote(&v),
                    bytes(size)
                );
                if folder {
                    println!("  Format: zip archive")
                }
            }
        }
        "move" | "copy" => {
            let v = api.rpc(
                &format!("files/{op}_v2"),
                json!({"from_path":path,"to_path":normalize(a.arg(1)?),"autorename":false}),
            )?;
            println!(
                "{} to: {}",
                if op == "move" { "Moved" } else { "Copied" },
                remote(&v["metadata"])
            )
        }
        "mkdir" => {
            let v = api.rpc(
                "files/create_folder_v2",
                json!({"path":path,"autorename":false}),
            )?;
            println!("Created folder: {}", remote(&v["metadata"]))
        }
        "delete" => {
            if !a.has("force") {
                let entry = api.rpc("files/get_metadata", body.clone())?;
                let kind = if entry_type(&entry) == "folder" {
                    "folder (and everything in it)"
                } else {
                    "file"
                };
                let reply = prompt(
                    &format!("Delete {kind} \"{}\"? (y/n)", remote(&entry)),
                    false,
                )?;
                if !matches!(reply.to_ascii_lowercase().as_str(), "y" | "yes") {
                    eprintln!("Cancelled");
                    return Ok(());
                }
            }
            let v = api.rpc("files/delete_v2", body)?;
            println!("Deleted: {}", remote(&v["metadata"]))
        }
        "link" => {
            let temporary = a.has("temporary");
            let mut display = path.as_str();
            let response;
            let url = if temporary {
                response = api.rpc("files/get_temporary_link", body)?;
                if let Some(name) = response["metadata"]["path_display"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                {
                    display = name
                }
                response["link"].clone()
            } else {
                match api.rpc("sharing/create_shared_link_with_settings", body) {
                    Ok(v) => v["url"].clone(),
                    Err(e) if e.1.contains("shared_link_already_exists") => {
                        let v = api.rpc(
                            "sharing/list_shared_links",
                            json!({"path":path,"direct_only":true}),
                        )?;
                        if items(&v, "links").is_empty() {
                            return Err(e);
                        }
                        v["links"][0]["url"].clone()
                    }
                    Err(e) => return Err(e),
                }
            };
            println!(
                "{}\n  Path: {display}\n  Expires: {}",
                url.as_str().ok_or_else(|| config("Missing Dropbox link"))?,
                if temporary { "in 4 hours" } else { "never" }
            )
        }
        _ => return Err(invalid("Unknown Dropbox operation")),
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    #[test]
    fn headers() {
        let v = serde_json::json!({"path":"/café🐶"});
        let wire = super::header(&v);
        assert!(wire.is_ascii());
        assert_eq!(serde_json::from_str::<serde_json::Value>(&wire).unwrap(), v)
    }
}

pub fn validate(_: &str, c: &Value) -> Result<String> {
    let v = Api::new(c)?.rpc("users/get_current_account", Value::Null)?;
    Ok(format!("{} ({})", text(&v, "email"), account_type(&v)))
}
