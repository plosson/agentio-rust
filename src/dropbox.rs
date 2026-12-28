use crate::services::{FETCH_REDIRECT_LIMIT, fetch_text, follow_redirects, http_code};
use crate::{cli::*, google::text, plugins::Context, profiles};
use serde_json::{Value, json};
use std::{
    io::{Read, Seek},
    path::Path,
    time::Duration,
};
const RPC: &str = "https://api.dropboxapi.com/2";
const CONTENT: &str = "https://content.dropboxapi.com/2";
fn agent() -> ureq::Agent {
    crate::services::http_agent(Duration::from_secs(120))
}
mod auth;
mod response;
pub use auth::{refresh, renew, setup};
#[cfg(test)]
mod comparison;

fn normalize(raw: &str) -> String {
    let name = raw.trim_matches(js_space);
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
// The reference CLI includes the failing expression in malformed response
// diagnostics. Keep these labels independent of any paths or search terms.
const SEARCH_MATCHES: &str = r#"(await this.rpc("files/search_v2", {
      query: options.query,
      options: {
        path: normalizeDropboxPath(options.path),
        max_results: Math.min(Math.max(limit, 1), 1000),
        filename_only: options.filenameOnly ?? !1
      }
    })).matches"#;
const SHARED_URL: &str = r#"(await this.rpc("sharing/create_shared_link_with_settings", {
        path: remotePath
      })).url"#;
const TAG: &str = r#"raw[".tag"]"#;

fn page_items(page: &Value, search: bool) -> Result<&[Value]> {
    let (key, expression, mapper, row) = if search {
        (
            "matches",
            SEARCH_MATCHES,
            "(match) => match.metadata?.metadata",
            "match.metadata",
        )
    } else {
        ("entries", "page.entries", "mapEntry", TAG)
    };
    let entries = page.get(key);
    let Some(rows) = entries.and_then(Value::as_array) else {
        let map = format!("{expression}.map");
        if entries.is_none_or(Value::is_null) {
            return Err(js_missing_object(entries, &map));
        }
        return Err(Error(
            "UNKNOWN_ERROR",
            format!("{map} is not a function. (In '{map}({mapper})', '{map}' is undefined)"),
        ));
    };
    if let Some(null) = rows.iter().find(|r| r.is_null()) {
        return Err(js_missing_object(Some(null), row));
    }
    Ok(rows)
}

fn entry_type(v: &Value) -> &'static str {
    match text(v, ".tag") {
        "folder" => "folder",
        "deleted" => "deleted",
        _ => "file",
    }
}
fn api_error(status: u16, op: &str, raw: &str) -> Error {
    let parsed = response::error(raw).unwrap_or_default();
    let summary = parsed["error_summary"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or(raw)
        .trim_matches(js_space);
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
// All Dropbox requests begin as POSTs. Keep arguments and upload sources
// alive for same-origin 307/308 retries without buffering files in memory.
#[derive(Clone, Copy)]
enum Body<'a> {
    Token(&'a [(&'a str, &'a str)]),
    Rpc,
    Download,
    File(&'a std::fs::File),
    Chunk(&'a [u8]),
}
fn post(
    agent: &ureq::Agent,
    endpoint: &str,
    token: Option<&str>,
    args: &Value,
    data: Body<'_>,
) -> Result<ureq::http::Response<ureq::Body>> {
    let arg = matches!(data, Body::Download | Body::File(_) | Body::Chunk(_)).then(|| header(args));
    let target = if matches!(data, Body::Token(_)) {
        "token endpoint"
    } else {
        "API"
    };
    follow_redirects(
        "POST",
        endpoint,
        Duration::from_secs(120),
        FETCH_REDIRECT_LIMIT,
        |method, url, authorized, remaining| {
            macro_rules! request {
                ($builder:expr) => {{
                    let mut req = $builder.config().timeout_global(Some(remaining)).build();
                    if matches!(data, Body::Token(_)) {
                        req = req.header("Accept", "application/json");
                    }
                    if authorized {
                        if let Some(token) = token {
                            req = req.header("Authorization", format!("Bearer {token}"));
                        }
                        if let Some(arg) = &arg {
                            req = req.header("Dropbox-API-Arg", arg.as_str());
                        }
                    }
                    req
                }};
            }
            if method == "GET" {
                request!(agent.get(url)).call()
            } else {
                let req = request!(agent.post(url));
                match data {
                    Body::Token(fields) => req.send_form(fields.iter().copied()),
                    Body::Rpc => req
                        .header("Content-Type", "application/json")
                        .send(args.to_string().as_str()),
                    Body::Download => req.send_empty(),
                    Body::File(mut file) => {
                        file.rewind()?;
                        req.header("Content-Type", "application/octet-stream")
                            .send(file)
                    }
                    Body::Chunk(chunk) => req
                        .header("Content-Type", "application/octet-stream")
                        .send(chunk),
                }
            }
            .map_err(|e| {
                Error(
                    "NETWORK_ERROR",
                    crate::services::fetch_reason(url, e)
                        .unwrap_or_else(|| "Request failed".into()),
                )
            })
        },
    )
    .map_err(|Error(code, msg)| Error(code, format!("Could not reach the Dropbox {target}: {msg}")))
}

struct Api<'a> {
    token: &'a str,
    rpc: &'a str,
    content: &'a str,
    agent: ureq::Agent,
}
impl<'a> Api<'a> {
    fn new(c: &'a Value) -> Result<Self> {
        let token = c["accessToken"]
            .as_str()
            .ok_or_else(|| config("Missing Dropbox access token"))?;
        Ok(Self::with_token(token))
    }
    fn with_token(token: &'a str) -> Self {
        Self {
            token,
            rpc: RPC,
            content: CONTENT,
            agent: agent(),
        }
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
        let mut res = post(
            &self.agent,
            &format!("{base}/{op}"),
            Some(self.token),
            &args,
            data,
        )?;
        if !res.status().is_success() {
            let status = res.status().as_u16();
            let raw = crate::services::response_bytes(res.body_mut(), 1024 * 1024, "Dropbox")?;
            let Error(code, detail) = api_error(status, op, &fetch_text(&raw));
            return Err(Error(code, crate::oauth::redact(detail, [self.token])));
        }
        Ok(res)
    }
    fn json(&self, op: &str, args: Value, data: Body<'_>) -> Result<Value> {
        let mut res = self.send(op, args, data)?;
        let s = crate::services::response_bytes(res.body_mut(), 32 * 1024 * 1024, "Dropbox")?;
        let s = fetch_text(&s);
        let value = if s.is_empty() {
            None
        } else {
            Some(response::decode(op, &s).map_err(|e| {
                let reason = crate::services::json_parse_error(&s, &e);
                Error("UNKNOWN_ERROR", crate::oauth::redact(reason, [self.token]))
            })?)
        };
        if value.as_ref().is_none_or(Value::is_null) {
            let expression = match op {
                "files/get_metadata" => TAG,
                "files/create_folder_v2"
                | "files/move_v2"
                | "files/copy_v2"
                | "files/delete_v2" => "response.metadata",
                "files/upload" | "files/upload_session/finish" => "raw.id",
                "files/list_folder" | "files/list_folder/continue" => "page.entries",
                "files/search_v2" => SEARCH_MATCHES,
                "users/get_current_account" => "raw.account_id",
                "files/get_temporary_link" => "response.link",
                "sharing/create_shared_link_with_settings" => SHARED_URL,
                "sharing/list_shared_links" => "existing.links",
                _ => return Ok(Value::Null),
            };
            return Err(js_missing_object(value.as_ref(), expression));
        }
        Ok(value.unwrap())
    }
    fn rpc(&self, op: &str, args: Value) -> Result<Value> {
        self.json(op, args, Body::Rpc)
    }
    // A successful HTTP status alone does not confirm the mutation. The
    // entry mapper needs the returned metadata before printing a receipt.
    fn change_entry(&self, op: &str, args: Value) -> Result<Value> {
        let mut reply = self.rpc(op, args)?;
        let metadata = reply.get_mut("metadata");
        match metadata {
            Some(value) if !value.is_null() => Ok(value.take()),
            missing => Err(js_missing_object(missing.as_deref(), TAG)),
        }
    }
    // Keep absent fields distinct from explicit nulls in the stored grant.
    fn account(&self) -> Result<Value> {
        let raw = self.rpc("users/get_current_account", Value::Null)?;
        let mut account = json!({"name":"","accountType":"unknown","emailVerified":false});
        for (src, dst) in [
            ("account_id", "accountId"),
            ("email", "email"),
            ("country", "country"),
        ] {
            if let Some(value) = raw.get(src) {
                account[dst] = value.clone();
            }
        }
        for (value, key) in [
            (&raw["name"]["display_name"], "name"),
            (&raw["account_type"][".tag"], "accountType"),
            (&raw["email_verified"], "emailVerified"),
        ] {
            if js_truthy(value) {
                account[key] = value.clone();
            }
        }
        Ok(account)
    }
    fn shared_link(&self, path: &str, body: Value) -> Result<String> {
        let conflict = match self.rpc("sharing/create_shared_link_with_settings", body) {
            Ok(reply) => return Ok(link_url(&reply, "url")),
            Err(e) if e.1.contains("shared_link_already_exists") => e,
            Err(e) => return Err(e),
        };
        let reply = self.rpc(
            "sharing/list_shared_links",
            json!({"path":path,"direct_only":true}),
        )?;
        let links = reply.get("links");
        let Some(list) = links.filter(|value| !value.is_null()) else {
            return Err(js_missing_object(links, "existing.links.length"));
        };
        // Re-raise the original conflict only for an empty list. A missing
        // list or null entry is a separate error in the lookup response.
        if list.as_array().is_some_and(Vec::is_empty)
            || list.as_str() == Some("")
            || list["length"].as_f64() == Some(0.)
        {
            return Err(conflict);
        }
        let first = list.get(0).or_else(|| list.get("0"));
        let Some(entry) = first.filter(|v| !v.is_null()) else {
            return Err(js_missing_object(first, "existing.links[0].url"));
        };
        Ok(link_url(entry, "url"))
    }
    fn upload(&self, path: &Path, raw: &str, overwrite: bool) -> Result<Value> {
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
        let mut dest = normalize(raw);
        if dest.is_empty() || raw.trim_matches(js_space).ends_with('/') {
            dest.push('/');
            dest.push_str(
                path.file_name()
                    .and_then(|n| n.to_str())
                    .ok_or_else(|| invalid("Invalid filename"))?,
            )
        }
        let commit = json!({
            "path":dest, "mode":if overwrite {"overwrite"} else {"add"},
            "autorename":false, "mute":false
        });
        let mut file = std::fs::File::open(path).map_err(|e| paths::file_error(path, "open", e))?;
        let size = file.metadata()?.len();
        let mut response = if size <= 150 * 1024 * 1024 {
            self.json("files/upload", commit.clone(), Body::File(&file))?
        } else {
            self.upload_session(&mut file, size, &commit)?
        };
        if !response.is_object() {
            response = json!({});
        }
        if !js_truthy(&response["path_display"]) {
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
fn link_url(response: &Value, key: &str) -> String {
    response
        .get(key)
        .map(inspect::console)
        .unwrap_or_else(|| "undefined".into())
}
fn label(v: &Value, key: &str) -> Result<Option<String>> {
    v.get(key)
        .filter(|field| js_truthy(field))
        .map(|field| {
            check_interpolation(field)?;
            Ok(js_label(field))
        })
        .transpose()
}
fn opt(v: &Value, key: &str, title: &str) -> Result<()> {
    if let Some(value) = label(v, key)? {
        println!("{title}: {value}");
    }
    Ok(())
}
fn remote(v: &Value) -> Result<String> {
    let key = if js_truthy(&v["path_display"]) {
        "path_display"
    } else {
        "path_lower"
    };
    Ok(label(v, key)?.unwrap_or_default())
}
fn bytes(value: &Value) -> Result<String> {
    check_interpolation(value)?;
    let n = provider_number(value);
    // formatBytes tests for numeric zero before coercing the argument.
    if n == 0. && !value.is_number() {
        return Ok("NaN undefined".into());
    }
    Ok(format_bytes(n))
}
fn modified(value: &Value) -> Result<String> {
    match value {
        v if !js_truthy(v) => Ok("          ".into()),
        Value::String(s) => Ok(String::from_utf16_lossy(&s.encode_utf16().take(10).collect::<Vec<_>>())),
        Value::Array(values) => {
            let shown = &values[..values.len().min(10)];
            for value in shown {
                check_interpolation(value)?;
            }
            Ok(js_join(shown, ","))
        },
        _ => Err(Error("UNKNOWN_ERROR", "entry.modified.slice is not a function. (In 'entry.modified.slice(0, 10)', 'entry.modified.slice' is undefined)".into())),
    }
}
fn list(api: &Api, a: &Args, search: bool) -> Result<()> {
    let limit =
        decimal_number(a.get("limit").unwrap_or(if search { "20" } else { "100" })) as usize;
    if limit == 0 {
        return Err(invalid("--limit must be a positive number"));
    }
    let mut rows = vec![];
    if search {
        let result=api.rpc("files/search_v2",json!({"query":a.get("query"),"options":{"path":normalize(a.get("path").unwrap_or("")),"max_results":limit.min(1000),"filename_only":a.has("filename-only")}}))?;
        rows.extend(page_items(&result, true)?.iter().filter_map(|m| {
            m["metadata"]
                .get("metadata")
                .filter(|v| js_truthy(v))
                .cloned()
        }));
    } else {
        let mut page=api.rpc("files/list_folder",json!({"path":normalize(a.pos.first().map_or("",String::as_str)),"recursive":a.has("recursive"),"limit":limit.min(2000),"include_deleted":false,"include_non_downloadable_files":true}))?;
        let mut continuations = 0;
        loop {
            rows.extend(
                page_items(&page, false)?
                    .iter()
                    .filter(|e| !a.has("folders") || e[".tag"] == "folder")
                    .cloned(),
            );
            if rows.len() >= limit || !js_truthy(&page["has_more"]) || continuations >= 50 {
                break;
            }
            continuations += 1;
            page = api.rpc(
                "files/list_folder/continue",
                page.get("cursor")
                    .map_or_else(|| json!({}), |cursor| json!({"cursor":cursor})),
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
        let n = r
            .get("size")
            .map(bytes)
            .transpose()?
            .unwrap_or_else(|| "-".into());
        let date = modified(&r["server_modified"])?;
        println!(
            "{ty:<6} {n:>9}  {date}  {}{}",
            remote(&r)?,
            if ty == "folder" { "/" } else { "" }
        )
    }
    Ok(())
}
pub fn run(ctx: &Context) -> Result<()> {
    #[cfg(test)]
    if let Ok(base) = std::env::var("DROPBOX_FIXTURE") {
        assert!(base.starts_with("http://127.0.0.1:"));
        let mut api = Api::new(ctx.credentials)?;
        let content = format!("{base}/content/2");
        let rpc = format!("{base}/2");
        api.content = &content;
        api.rpc = &rpc;
        return execute(ctx, &api);
    }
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
        let v = api.account()?;
        println!("Account: {}", interpolate_field(&v, "name")?);
        let suffix = if js_truthy(&v["emailVerified"]) {
            ""
        } else {
            " (unverified)"
        };
        println!("  Email: {}{suffix}", interpolate_field(&v, "email")?);
        println!("  Type: {}", interpolate_field(&v, "accountType")?);
        if js_truthy(&v["country"]) {
            println!("  Country: {}", interpolate_field(&v, "country")?);
        }
        println!("  ID: {}", interpolate_field(&v, "accountId")?);
        return Ok(());
    }
    if op == "list" || op == "search" {
        return list(api, a, op == "search");
    }
    if op == "put" {
        let file = Path::new(a.arg(0)?);
        let v = api.upload(file, a.get("path").unwrap_or(""), a.has("overwrite"))?;
        println!("Uploaded: {}", remote(&v)?);
        println!("  Size: {}", bytes(&v["size"])?);
        opt(&v, "id", "  ID")?;
        opt(&v, "rev", "  Rev")?;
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
                println!("Path: {}", remote(&v)?);
                println!("Name: {}", label(&v, "name")?.unwrap_or_default());
                println!("Type: {}", entry_type(&v));
                opt(&v, "id", "ID")?;
                if let Some(n) = v.get("size") {
                    println!("Size: {}", bytes(n)?)
                }
                opt(&v, "server_modified", "Modified")?;
                opt(&v, "rev", "Rev")?;
                opt(&v, "content_hash", "Content hash")?;
            } else {
                let folder = v[".tag"] == "folder";
                let output = a.get("output").filter(|s| !s.is_empty());
                let dest = if let Some(output) = output {
                    output.to_owned()
                } else {
                    let name = Path::new(text(&v, "name"))
                        .file_name()
                        .and_then(|n| n.to_str())
                        .ok_or_else(|| invalid("Invalid remote filename"))?;
                    format!("{name}{}", if folder { ".zip" } else { "" })
                };
                let mut response = api.send(
                    if folder {
                        "files/download_zip"
                    } else {
                        "files/download"
                    },
                    body,
                    Body::Download,
                )?;
                let source = response.body_mut().as_reader();
                let size = if output.is_some() {
                    crate::attachment::write_download(Path::new(&dest), source)?
                } else {
                    // A server-selected name must never redirect writes via
                    // an existing symlink or hard link.
                    crate::attachment::save_in_existing_dir(Path::new(&dest), source)?
                };
                println!(
                    "Downloaded: {}\n  Path: {dest}\n  Size: {}",
                    remote(&v)?,
                    format_bytes(size as f64)
                );
                if folder {
                    println!("  Format: zip archive")
                }
            }
        }
        "move" | "copy" => {
            let v = api.change_entry(
                &format!("files/{op}_v2"),
                json!({"from_path":path,"to_path":normalize(a.arg(1)?),"autorename":false}),
            )?;
            println!(
                "{} to: {}",
                if op == "move" { "Moved" } else { "Copied" },
                remote(&v)?
            )
        }
        "mkdir" => {
            let v = api.rpc(
                "files/create_folder_v2",
                json!({"path":path,"autorename":false}),
            )?;
            println!("Created folder: {}", remote(&v["metadata"])?)
        }
        "delete" => {
            if !a.has("force") {
                let entry = api.rpc("files/get_metadata", body.clone())?;
                let kind = if entry_type(&entry) == "folder" {
                    "folder (and everything in it)"
                } else {
                    "file"
                };
                if !crate::cli::confirm(&format!("Delete {kind} \"{}\"?", remote(&entry)?))? {
                    eprintln!("Cancelled");
                    return Ok(());
                }
            }
            let v = api.change_entry("files/delete_v2", body)?;
            println!("Deleted: {}", remote(&v)?)
        }
        "link" => {
            let temporary = a.has("temporary");
            let display = if temporary {
                let response = api.rpc("files/get_temporary_link", body)?;
                let metadata = response.get("metadata");
                let Some(entry) = metadata.filter(|v| !v.is_null()) else {
                    return Err(js_missing_object(
                        metadata,
                        "response.metadata.path_display",
                    ));
                };
                println!("{}", link_url(&response, "link"));
                label(entry, "path_display")?.unwrap_or(path)
            } else {
                println!("{}", api.shared_link(&path, body)?);
                path
            };
            println!(
                "  Path: {display}\n  Expires: {}",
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
    let token = js_field(c, "accessToken");
    let api = Api::with_token(&token);
    #[cfg(test)]
    let fixture = crate::status::fixture("/2");
    #[cfg(test)]
    let api = Api {
        rpc: fixture.as_deref().unwrap_or(RPC),
        ..api
    };
    let v = api.account()?;
    Ok(format!(
        "{} ({})",
        interpolate_field(&v, "email")?,
        interpolate_field(&v, "accountType")?
    ))
}
