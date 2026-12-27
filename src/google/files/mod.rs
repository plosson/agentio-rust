mod drive;
use super::*;
use std::{fs, io::Read};
mod docs;
mod workspace;
pub use workspace::prepare;
mod script;
mod sheets;
mod slides;

use super::field_or as file_label;

fn parse(s: &str) -> Result<JsonDocument> {
    parse_input(s, "JSON")
}
fn parse_input(raw: &str, label: &str) -> Result<JsonDocument> {
    JsonDocument::parse(raw, false).map_err(|err| {
        invalid(format!(
            "Invalid {label}: {}",
            services::json_parse_error(raw, &err)
        ))
    })
}
// Within one family of Google links, the first matching marker wins.
// Only the identifier prefix belongs to the link. Opaque IDs are encoded
// separately when inserted into a request path.
fn link_id<'a>(raw: &'a str, markers: &[&str]) -> Option<&'a str> {
    markers
        .iter()
        .flat_map(|marker| raw.match_indices(*marker))
        .filter_map(|(i, marker)| {
            let tail = &raw[i + marker.len()..];
            let length = tail
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                .count();
            (length > 0).then_some((i, &tail[..length]))
        })
        .min_by_key(|(i, _)| *i)
        .map(|(_, file)| file)
}

fn checked_id(file: &str) -> Result<&str> {
    if matches!(file, "" | "." | "..") {
        return Err(invalid("Invalid Google file ID or URL"));
    }
    Ok(file)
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
    crate::attachment::write_staged(std::path::Path::new(path), reader)
}
pub fn run(ctx: &Context) -> Result<()> {
    let base = match ctx.service {
        "gdocs" => "https://docs.googleapis.com/v1/documents",
        "gsheets" => "https://sheets.googleapis.com/v4/spreadsheets",
        "gslides" => "https://slides.googleapis.com/v1/presentations",
        _ => "https://script.googleapis.com/v1/projects",
    };
    let drive = "https://www.googleapis.com/drive/v3";
    // Media downloads and multipart uploads construct absolute Drive URLs.
    #[cfg(test)]
    let drive = &oauth_endpoint(drive);
    execute(ctx, &Client::new(ctx, base), &Client::new(ctx, drive))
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
        kind.editor_id(a.arg(0)?)?
    };
    match kind {
        Kind::Script => script::execute(ctx, api, drive),
        _ if op == "list" => kind.list(a, drive),
        _ if op == "batch" => kind.batch(ctx, api, file),
        _ if op == "copy" => kind.copy(ctx, drive, file),
        _ if op == "export" => kind.export(a, drive, file),
        Kind::Document => docs::execute(ctx, api, drive, &enc(file)),
        Kind::Presentation => slides::execute(ctx, api, file),
        Kind::Spreadsheet => sheets::execute(ctx, api, file),
    }
}

// Drive uploads and Docs Markdown imports use the same multipart wire format.
// Chain the metadata and terminator around the source without copying it.
fn multipart_upload(
    client: &Client,
    method: &str,
    url: &str,
    metadata: &Value,
    kind: &str,
    data: impl Read,
    receipt: &[&str],
) -> std::result::Result<Value, (u16, Error)> {
    let boundary = format!("agentio-{}", crate::crypto::random_key());
    let prefix = format!(
        "--{boundary}\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n{metadata}\r\n--{boundary}\r\nContent-Type: {kind}\r\n\r\n"
    );
    let suffix = format!("\r\n--{boundary}--\r\n");
    let mut stream = prefix.as_bytes().chain(data).chain(suffix.as_bytes());
    client.upload_stream(
        method,
        url,
        &format!("multipart/related; boundary={boundary}"),
        &mut stream,
        Duration::from_secs(120),
        receipt,
    )
}
