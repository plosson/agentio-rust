mod drive;
use super::*;
use std::{
    fs,
    io::{self, IsTerminal, Read},
};
mod docs;
mod script;
mod sheets;
mod slides;

fn input(a: &Args, key: &str, file: &str) -> Result<String> {
    match (a.get(key), a.get(file)) {
        (Some(_), Some(_)) => Err(invalid(format!("Specify only one of --{key} and --{file}"))),
        (Some(s), None) => Ok(s.into()),
        (_, Some(p)) if p != "-" => Ok(fs::read_to_string(p)?),
        _ if !io::stdin().is_terminal() => {
            let mut s = String::new();
            io::stdin().read_to_string(&mut s)?;
            Ok(s)
        }
        _ => Err(invalid(format!("Provide --{key}, --{file} or stdin"))),
    }
}
fn parse(s: &str) -> Result<Value> {
    serde_json::from_str(s).map_err(|e| invalid(format!("Invalid JSON: {e}")))
}
fn id(raw: &str) -> Result<&str> {
    let s = raw
        .split_once("/d/")
        .or_else(|| raw.split_once("/folders/"))
        .or_else(|| raw.split_once("id="))
        .map(|(_, v)| v.split(['/', '?', '#', '&']).next().unwrap_or(""))
        .unwrap_or(raw);
    if s.is_empty()
        || !s
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(invalid("Invalid Google file ID or URL"));
    }
    Ok(s)
}
fn list(ctx: &Context, drive: &Client) -> Result<()> {
    let a = ctx.args;
    let (kind, label) = match ctx.service {
        "gsheets" => ("spreadsheet", "Spreadsheets"),
        "gdocs" => ("document", "Documents"),
        "gslides" => ("presentation", "Presentations"),
        _ => ("script", "Script projects"),
    };
    let mut q = format!("mimeType='application/vnd.google-apps.{kind}' and trashed=false");
    if let Some(s) = a.get("query") {
        q.push_str(&format!(" and {s}"))
    }
    if let Some(parent) = a.get("parent") {
        q.push_str(&format!(" and '{}' in parents", id(parent)?))
    }
    let limit = a
        .get("limit")
        .unwrap_or(if kind == "script" { "25" } else { "10" })
        .parse::<usize>()
        .map_err(|_| invalid("Invalid limit"))?
        .clamp(1, 100);
    let response = drive.get(&query(
        "/files",
        &[
            ("q", q),
            ("pageSize", limit.to_string()),
            (
                "fields",
                "files(id,name,parents,owners,modifiedTime,webViewLink)".into(),
            ),
            ("orderBy", "modifiedTime desc".into()),
        ],
    ))?;
    let rows = items(&response, "files");
    if rows.is_empty() {
        println!("No {} found", label.to_lowercase());
        return Ok(());
    }
    println!("{label} ({})\n", rows.len());
    for (i, f) in rows.iter().enumerate() {
        print!("[{}] {}", i + 1, text(f, "name"));
        if kind == "script"
            && let Some(p) = f["parents"][0].as_str()
        {
            print!("  [bound to {p}]")
        }
        println!("\n    ID: {}", text(f, "id"));
        if kind != "script" {
            opt(&f["owners"][0], "displayName", "    Owner")
        }
        opt(f, "modifiedTime", "    Modified");
        if kind != "script" {
            opt(f, "webViewLink", "    Link")
        }
        println!();
    }
    Ok(())
}
pub(super) fn mime(fmt: &str) -> Result<&'static str> {
    Ok(match fmt {
        "jpeg" | "jpg" => "image/jpeg",
        "png" => "image/png",
        "svg" => "image/svg+xml",
        "odt" => "application/vnd.oasis.opendocument.text",
        "rtf" => "application/rtf",
        "html" => "text/html",
        "json" => "application/json",
        "zip" => "application/zip",
        "pdf" => "application/pdf",
        "csv" => "text/csv",
        "tsv" => "text/tab-separated-values",
        "markdown" | "md" => "text/markdown",
        "txt" => "text/plain",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "ods" => "application/vnd.oasis.opendocument.spreadsheet",
        "odp" => "application/vnd.oasis.opendocument.presentation",
        _ => return Err(invalid(format!("Unknown format: {fmt}"))),
    })
}
fn transfer() -> ureq::Agent {
    ureq::Agent::config_builder()
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(120)))
        .build()
        .into()
}
fn export(ctx: &Context, drive: &Client, file: &str) -> Result<()> {
    let a = ctx.args;
    let default = match ctx.service {
        "gslides" => "pptx",
        "gsheets" => "xlsx",
        _ => "markdown",
    };
    let fmt = a.get("format").unwrap_or(default).to_lowercase();
    let output = a.get("output");
    if output.is_none() && fmt != "markdown" {
        return Err(invalid("Output file required"));
    }
    let path = query(
        &format!("/files/{file}/export"),
        &[("mimeType", mime(&fmt)?.into())],
    );
    let size = download(drive, &path, output)?;
    if let Some(path) = output {
        println!("Exported to {path}");
        if ctx.service != "gdocs" {
            println!("  Format: {fmt}\n  Size: {size} bytes")
        }
    }
    Ok(())
}
pub(super) fn download(drive: &Client, path: &str, output: Option<&str>) -> Result<u64> {
    let mut res = transfer()
        .get(format!("{}{path}", drive.base))
        .header("Authorization", format!("Bearer {}", drive.token))
        .call()
        .map_err(|_| Error("API_ERROR", "Export failed".into()))?;
    let mut reader = res.body_mut().as_reader();
    if let Some(path) = output {
        let mut tmp = tempfile::NamedTempFile::new_in(
            std::path::Path::new(path)
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(".".as_ref()),
        )?;
        let size = io::copy(&mut reader, &mut tmp)?;
        tmp.persist(path).map_err(|e| config(e.to_string()))?;
        Ok(size)
    } else {
        Ok(io::copy(&mut reader, &mut io::stdout())?)
    }
}
pub fn run(ctx: &Context) -> Result<()> {
    let base = match ctx.service {
        "gdocs" => "https://docs.googleapis.com/v1/documents",
        "gsheets" => "https://sheets.googleapis.com/v4/spreadsheets",
        "gslides" => "https://slides.googleapis.com/v1/presentations",
        _ => "https://script.googleapis.com/v1/projects",
    };
    execute(
        ctx,
        &Client::new(ctx, base)?,
        &Client::new(ctx, "https://www.googleapis.com/drive/v3")?,
    )
}
pub(super) fn execute(ctx: &Context, api: &Client, drive: &Client) -> Result<()> {
    let a = ctx.args;
    let op = ctx.op();
    if ctx.service == "gdrive" {
        return drive::execute(ctx, drive);
    }
    if !matches!(
        op.as_str(),
        "get" | "list" | "metadata" | "structure" | "tabs" | "export" | "pull"
    ) {
        ctx.writable(&op)?
    }
    if op == "list" {
        return list(ctx, drive);
    }
    if ctx.service == "gscript" {
        return script::execute(ctx, api, drive);
    }
    let file = if op == "create" { "" } else { id(a.arg(0)?)? };
    let path = format!("/{file}");
    match op.as_str() {
        "batch" => {
            let requests = parse(&input(a, "requests-json", "file")?)?;
            if requests.as_array().is_none_or(Vec::is_empty) {
                return Err(invalid("Expected a non-empty array of requests"));
            }
            let v = api.call(
                "POST",
                &format!("{path}:batchUpdate"),
                json!({"requests":requests}),
            )?;
            let replies = items(&v, "replies");
            if ctx.service == "gdocs" {
                eprintln!("Batch update applied to {file} ({} replies)", replies.len());
                println!("{:#}", json!({"documentId":file,"replies":replies}));
            } else {
                println!(
                    "Batch update applied to {file}\n  Replies: {}",
                    replies.len()
                )
            }
        }
        "copy" => {
            let mut fields = json!({"name":a.arg(1)?});
            if let Some(p) = a.get("parent") {
                fields["parents"] = json!([id(p)?])
            }
            let res = drive.call(
                "POST",
                &format!("/files/{file}/copy?fields=id,name,webViewLink"),
                fields,
            )?;
            created(ctx.service, text(&res, "id"), text(&res, "name"));
        }
        "export" => return export(ctx, drive, file),
        _ if ctx.service == "gdocs" => return docs::execute(ctx, api, drive, file),
        _ if ctx.service == "gsheets" => return sheets::execute(ctx, api, &path),
        _ => return slides::execute(ctx, api, &path),
    }
    Ok(())
}
fn created(svc: &str, id: &str, title: &str) {
    let (label, path) = if svc == "gsheets" {
        ("Spreadsheet", "spreadsheets")
    } else {
        ("Presentation", "presentation")
    };
    println!(
        "{label} created\nID: {id}\nTitle: {title}\nURL: https://docs.google.com/{path}/d/{id}/edit"
    );
}
fn upload(drive: &Client, file: &str, metadata: Value, kind: &str, data: &[u8]) -> Result<Value> {
    let base = drive.base.replace("/drive/v3", "/upload/drive/v3");
    let path = if file.is_empty() {
        "/files".into()
    } else {
        format!("/files/{file}")
    };
    let url = format!("{base}{path}?uploadType=multipart&fields=id,name,mimeType,webViewLink,size");
    multipart(drive, &url, file.is_empty(), metadata, kind, data)
}
pub(super) fn multipart(
    drive: &Client,
    url: &str,
    create: bool,
    metadata: Value,
    kind: &str,
    data: &[u8],
) -> Result<Value> {
    use io::Write;
    let boundary = format!("agentio-{}", crate::crypto::random_key());
    let mut body = Vec::new();
    write!(
        body,
        "--{boundary}\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n{metadata}\r\n--{boundary}\r\nContent-Type: {kind}\r\n\r\n"
    )?;
    body.extend_from_slice(data);
    write!(body, "\r\n--{boundary}--\r\n")?;
    let agent = transfer();
    let req = if create {
        agent.post(url)
    } else {
        agent.patch(url)
    };
    req.header("Authorization", format!("Bearer {}", drive.token))
        .header(
            "Content-Type",
            format!("multipart/related; boundary={boundary}"),
        )
        .send(body.as_slice())
        .map_err(|_| Error("API_ERROR", "Google upload failed".into()))?
        .body_mut()
        .read_json()
        .map_err(|_| config("Invalid Google response"))
}
