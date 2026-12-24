use crate::{
    cli::*,
    google::{items, opt, query, text},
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
fn tokens(mut c: Value, fields: &[(&str, &str)]) -> Result<Value> {
    let mut res = agent()
        .post("https://api.dropboxapi.com/oauth2/token")
        .send_form(fields.iter().copied())
        .map_err(|_| Error("NETWORK_ERROR", "Cannot connect to Dropbox".into()))?;
    if !res.status().is_success() {
        return Err(Error(
            "AUTH_EXPIRED",
            "Dropbox rejected authorization".into(),
        ));
    }
    let v: Value = res
        .body_mut()
        .read_json()
        .map_err(|_| config("Invalid token response"))?;
    if !v["access_token"].is_string() {
        return Err(config("Missing access token"));
    }
    for (k, field) in [
        ("access_token", "accessToken"),
        ("refresh_token", "refreshToken"),
        ("account_id", "accountId"),
    ] {
        if let Some(value) = v.get(k) {
            c[field] = value.clone()
        }
    }
    c["expiryDate"] = (chrono::Utc::now().timestamp_millis()
        + v["expires_in"].as_i64().unwrap_or(14400) * 1000)
        .into();
    Ok(c)
}
pub fn refresh(c: &Value, policy: crate::lifecycle::Refresh) -> Result<Option<Value>> {
    if !policy.due(c["expiryDate"].as_i64(), true) || text(c, "refreshToken").is_empty() {
        return Ok(None);
    }
    tokens(
        c.clone(),
        &[
            ("grant_type", "refresh_token"),
            ("refresh_token", text(c, "refreshToken")),
            ("client_id", text(c, "appKey")),
        ],
    )
    .map(Some)
}
pub fn renew(a: &Args, id: &str, c: &Value) -> Result<Value> {
    let key = text(c, "appKey");
    if key.is_empty() {
        return Err(Error("AUTH_FAILED", "Dropbox app key is missing".into()));
    }
    eprintln!("\nRe-authenticating dropbox / {id}...");
    let next = profiles::renew_via_setup(a, id, &[("app-key", key)])?;
    eprintln!("  Done ({})", text(&next, "email"));
    Ok(profiles::merge_renewal(c, next))
}
pub fn setup(store: &mut dyn profiles::Target, a: &Args) -> Result<()> {
    let ask = |label: &str| -> Result<String> {
        let v = crate::cli::prompt(label, true)?;
        if v.trim().is_empty() {
            return Err(invalid(format!("{label} required")));
        }
        Ok(v.trim().into())
    };
    let app = match a.get("app-key") {
        Some(s) => s.to_owned(),
        None => ask("App key")?,
    };
    let verifier = crate::keys::random::<48>();
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let url=query("https://www.dropbox.com/oauth2/authorize",&[("client_id",app.clone()),("response_type","code".into()),("token_access_type","offline".into()),("code_challenge",challenge),("code_challenge_method","S256".into()),("scope","account_info.read files.metadata.read files.content.read files.content.write sharing.read sharing.write".into())]);
    eprintln!("Authorize Dropbox at {url}");
    if !a.has("no-browser") {
        crate::oauth::launch_browser(&url);
    }
    let code = ask("Authorization code")?;
    let mut c = tokens(
        json!({"appKey":app}),
        &[
            ("client_id", &app),
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("code_verifier", &verifier),
        ],
    )?;
    let info = Api::new(&c)?.rpc("users/get_current_account", Value::Null)?;
    c["accountId"] = info["account_id"].clone();
    c["email"] = info["email"].clone();
    c["name"] = info["name"]["display_name"].clone();
    let summary = format!(
        "Account: {} <{}>\nTest with: agentio dropbox list",
        text(&c, "name"),
        text(&c, "email")
    );
    profiles::add(store, a, "dropbox", text(&info, "email"), c, Some(&summary))?;
    Ok(())
}
fn normalize(raw: &str) -> String {
    let name = raw.trim().trim_end_matches('/');
    if name.is_empty() || name == "." {
        return String::new();
    }
    if name.starts_with('/')
        || name.starts_with("id:")
        || name.starts_with("rev:")
        || name.starts_with("ns:")
    {
        name.into()
    } else {
        format!("/{name}")
    }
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
        data: Option<&[u8]>,
    ) -> Result<ureq::http::Response<ureq::Body>> {
        let base = if data.is_some() {
            self.content
        } else {
            self.rpc
        };
        let req = self
            .agent
            .post(format!("{base}/{op}"))
            .header("Authorization", format!("Bearer {}", self.token));
        let mut res = if let Some(bytes) = data {
            let req = req.header("Dropbox-API-Arg", header(&args));
            if op.starts_with("files/download") {
                req.send_empty()
            } else {
                req.header("Content-Type", "application/octet-stream")
                    .send(bytes)
            }
        } else {
            req.send_json(args)
        }
        .map_err(|_| Error("NETWORK_ERROR", "Cannot reach Dropbox".into()))?;
        if !res.status().is_success() {
            let status = res.status().as_u16();
            let err: Value = res.body_mut().read_json().unwrap_or_default();
            let summary = text(&err, "error_summary");
            let code = match status {
                401 => "AUTH_EXPIRED",
                403 => "PERMISSION_DENIED",
                429 => "RATE_LIMITED",
                409 if summary.contains("not_found") => "NOT_FOUND",
                _ => "API_ERROR",
            };
            return Err(Error(code, format!("Dropbox {op}: {status} {summary}")));
        }
        Ok(res)
    }
    fn json(&self, op: &str, args: Value, data: Option<&[u8]>) -> Result<Value> {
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
        self.json(op, args, None)
    }
    fn upload(&self, path: &Path, commit: Value) -> Result<Value> {
        let mut file = std::fs::File::open(path)?;
        let size = file.metadata()?.len();
        let mut buf = vec![0; 8 * 1024 * 1024];
        if size <= buf.len() as u64 {
            buf.resize(size as usize, 0);
            file.read_exact(&mut buf)?;
            return self.json("files/upload", commit, Some(&buf));
        }
        file.read_exact(&mut buf)?;
        let v = self.json(
            "files/upload_session/start",
            json!({"close":false}),
            Some(&buf),
        )?;
        let sid = v["session_id"]
            .as_str()
            .ok_or_else(|| config("Missing upload session"))?;
        let mut offset = buf.len() as u64;
        loop {
            let n = (size - offset).min(buf.len() as u64) as usize;
            let chunk = &mut buf[..n];
            file.read_exact(chunk)?;
            let cursor = json!({"session_id":sid,"offset":offset});
            offset += n as u64;
            if offset >= size {
                return self.json(
                    "files/upload_session/finish",
                    json!({"cursor":cursor,"commit":commit}),
                    Some(chunk),
                );
            }
            self.json(
                "files/upload_session/append_v2",
                json!({"cursor":cursor,"close":false}),
                Some(chunk),
            )?;
        }
    }
}
fn remote(v: &Value) -> &str {
    v["path_display"]
        .as_str()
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
    let limit = a
        .get("limit")
        .unwrap_or(if search { "20" } else { "100" })
        .parse::<usize>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| invalid("Invalid limit"))?;
    let mut rows = vec![];
    if search {
        let result=api.rpc("files/search_v2",json!({"query":a.get("query"),"options":{"path":normalize(a.get("path").unwrap_or("")),"max_results":limit.min(1000),"filename_only":a.has("filename-only")}}))?;
        rows.extend(
            items(&result, "matches")
                .iter()
                .filter_map(|m| m["metadata"].get("metadata").cloned()),
        );
    } else {
        let mut page=api.rpc("files/list_folder",json!({"path":normalize(a.pos.first().map_or("",String::as_str)),"recursive":a.has("recursive"),"limit":limit.min(2000),"include_deleted":false,"include_non_downloadable_files":true}))?;
        let mut seen = std::collections::HashSet::new();
        loop {
            rows.extend(
                items(&page, "entries")
                    .iter()
                    .filter(|e| !a.has("folders") || e[".tag"] == "folder")
                    .cloned(),
            );
            if rows.len() >= limit || page["has_more"] != true {
                break;
            }
            if !seen.insert(page["cursor"].clone()) {
                return Err(config("Repeated Dropbox cursor"));
            }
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
    } else if let Some(p) = a.pos.first() {
        format!("Entries in {p}")
    } else {
        "Entries".into()
    };
    println!("{title} ({})\n", rows.len());
    for r in rows {
        let ty = text(&r, ".tag");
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
    if matches!(op.as_str(), "put" | "mkdir" | "copy" | "move" | "delete")
        || op == "link" && !a.has("temporary")
    {
        ctx.writable(&op)?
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
            text(&v["account_type"], ".tag")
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
    if path.is_empty() {
        return Err(invalid("Provide a non-root path"));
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
                    text(&v, ".tag")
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
                    .map(String::from)
                    .unwrap_or_else(|| format!("{name}{}", if folder { ".zip" } else { "" }));
                let mut response = api.send(
                    if folder {
                        "files/download_zip"
                    } else {
                        "files/download"
                    },
                    body,
                    Some(&[]),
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
                return Err(invalid("Pass --force to confirm deletion"));
            }
            let v = api.rpc("files/delete_v2", body)?;
            println!("Deleted: {}", remote(&v["metadata"]))
        }
        "link" => {
            let temporary = a.has("temporary");
            let url = if temporary {
                api.rpc("files/get_temporary_link", body)?["link"].clone()
            } else {
                match api.rpc("sharing/create_shared_link_with_settings", body) {
                    Ok(v) => v["url"].clone(),
                    Err(e) if e.1.contains("shared_link_already_exists") => api.rpc(
                        "sharing/list_shared_links",
                        json!({"path":path,"direct_only":true}),
                    )?["links"][0]["url"]
                        .clone(),
                    Err(e) => return Err(e),
                }
            };
            println!(
                "{}\n  Path: {path}\n  Expires: {}",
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
    Ok(format!(
        "{} ({})",
        text(&v, "email"),
        text(&v["account_type"], ".tag")
    ))
}
