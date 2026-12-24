mod drive;
use super::*;
use std::{
    fs,
    io::{self, IsTerminal, Read},
};
mod docs;
mod workspace;
pub use workspace::prepare;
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
fn list_scripts(a: &Args, drive: &Client) -> Result<()> {
    let label = "Script projects";
    let kind = "script";
    let mut q = format!("mimeType='application/vnd.google-apps.{kind}' and trashed=false");
    if let Some(s) = a.get("query") {
        q.push_str(&format!(" and {s}"))
    }
    if let Some(parent) = a.get("parent") {
        q.push_str(&format!(" and '{}' in parents", id(parent)?))
    }
    let limit = a
        .get("limit")
        .unwrap_or("25")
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
        if let Some(p) = f["parents"][0].as_str() {
            print!("  [bound to {p}]")
        }
        println!("\n    ID: {}", text(f, "id"));
        opt(f, "modifiedTime", "    Modified");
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
pub(super) fn download(drive: &Client, path: &str, output: Option<&str>) -> Result<u64> {
    let mut res = transfer()
        .get(format!("{}{path}", drive.base))
        .header("Authorization", format!("Bearer {}", drive.token))
        .call()
        .map_err(|_| Error("API_ERROR", "Export failed".into()))?;
    let mut reader = res.body_mut().as_reader();
    if let Some(path) = output {
        save_download(&mut reader, path)
    } else {
        Ok(io::copy(&mut reader, &mut io::stdout())?)
    }
}
fn save_download(reader: &mut impl Read, path: &str) -> Result<u64> {
    let mut tmp = tempfile::NamedTempFile::new_in(
        std::path::Path::new(path)
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(".".as_ref()),
    )?;
    let size = io::copy(reader, &mut tmp)?;
    tmp.persist(path).map_err(|e| config(e.to_string()))?;
    Ok(size)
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
    use workspace::Kind;
    let kind = match ctx.service {
        "gdrive" => return drive::execute(ctx, drive),
        "gscript" => {
            if op == "list" {
                return list_scripts(a, drive);
            }
            if !matches!(op.as_str(), "get" | "metadata" | "pull") {
                ctx.writable(&op)?;
            }
            return script::execute(ctx, api, drive);
        }
        "gdocs" => Kind::Document,
        "gslides" => Kind::Presentation,
        "gsheets" => Kind::Spreadsheet,
        _ => return Err(invalid("Unknown Google service")),
    };
    if op == "list" {
        return kind.list(a, drive);
    }
    let file = if op == "create" { "" } else { id(a.arg(0)?)? };
    match op.as_str() {
        "batch" => kind.batch(ctx, api, file),
        "copy" => kind.copy(ctx, drive, file),
        "export" => kind.export(a, drive, file),
        _ => match kind {
            Kind::Document => docs::execute(ctx, api, drive),
            Kind::Presentation => slides::execute(ctx, api, &format!("/{file}")),
            Kind::Spreadsheet => sheets::execute(ctx, api, &format!("/{file}")),
        },
    }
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
    let (content_type, body) = multipart_body(&metadata, kind, data)?;
    let agent = transfer();
    let req = if create {
        agent.post(url)
    } else {
        agent.patch(url)
    };
    req.header("Authorization", format!("Bearer {}", drive.token))
        .header("Content-Type", content_type)
        .send(body.as_slice())
        .map_err(|_| Error("API_ERROR", "Google upload failed".into()))?
        .body_mut()
        .read_json()
        .map_err(|_| config("Invalid Google response"))
}
fn multipart_body(metadata: &Value, kind: &str, data: &[u8]) -> Result<(String, Vec<u8>)> {
    use io::Write;
    let boundary = format!("agentio-{}", crate::crypto::random_key());
    let mut body = Vec::new();
    write!(
        body,
        "--{boundary}\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n{metadata}\r\n--{boundary}\r\nContent-Type: {kind}\r\n\r\n"
    )?;
    body.extend_from_slice(data);
    write!(body, "\r\n--{boundary}--\r\n")?;
    Ok((format!("multipart/related; boundary={boundary}"), body))
}
