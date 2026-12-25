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

fn parse(s: &str) -> Result<Value> {
    parse_input(s, "JSON")
}
fn parse_input(raw: &str, label: &str) -> Result<Value> {
    serde_json::from_str(raw).map_err(|err| {
        invalid(format!(
            "Invalid {label}: {}",
            services::json_parse_error(raw, &err)
        ))
    })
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
fn save_download(reader: impl Read, path: &str) -> Result<u64> {
    crate::attachment::save_in_existing_dir(std::path::Path::new(path), reader)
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
        &Client::new(ctx, base),
        &Client::new(ctx, "https://www.googleapis.com/drive/v3"),
    )
}
pub(super) fn execute(ctx: &Context, api: &Client, drive: &Client) -> Result<()> {
    let a = ctx.args;
    let op = ctx.op();
    use workspace::Kind;
    let kind = match ctx.service {
        "gdrive" => return drive::execute(ctx, drive),
        "gscript" => Kind::Script,
        "gdocs" => Kind::Document,
        "gslides" => Kind::Presentation,
        "gsheets" => Kind::Spreadsheet,
        _ => return Err(invalid("Unknown Google service")),
    };
    let file = if kind == Kind::Script || matches!(op.as_str(), "create" | "list") {
        ""
    } else {
        id(a.arg(0)?)?
    };
    match kind {
        Kind::Script => script::execute(ctx, api, drive),
        _ if op == "list" => kind.list(a, drive),
        _ if op == "batch" => kind.batch(ctx, api, file),
        _ if op == "copy" => kind.copy(ctx, drive, file),
        _ if op == "export" => kind.export(a, drive, file),
        Kind::Document => docs::execute(ctx, api, drive),
        Kind::Presentation => slides::execute(ctx, api, &format!("/{file}")),
        Kind::Spreadsheet => sheets::execute(ctx, api, &format!("/{file}")),
    }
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
