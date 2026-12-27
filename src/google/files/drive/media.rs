use super::*;
pub(super) fn put(client: &Client, a: &Args) -> Result<()> {
    let path = std::path::Path::new(a.arg(0)?);
    let failed = |op, e| {
        api_error(
            0,
            "upload file",
            &crate::attachment::file_error(path, op, e).1,
        )
    };
    let meta = fs::metadata(path).map_err(|e| failed("stat", e))?;
    let size = meta.len();
    let name = a
        .get("name")
        .filter(|s| !s.is_empty())
        .or_else(|| path.file_name()?.to_str())
        .ok_or_else(|| invalid("Invalid name"))?;
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let ty = a
        .get("type")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| match ext.as_str() {
            "doc" => "application/msword",
            "xls" => "application/vnd.ms-excel",
            "ppt" => "application/vnd.ms-powerpoint",
            "htm" => "text/html",
            "docx" | "odt" | "txt" | "html" | "rtf" | "xlsx" | "ods" | "csv" | "tsv" | "pptx"
            | "odp" => mime(&ext).unwrap(),
            _ => "application/octet-stream",
        });
    let mut body = json!({"name":name});
    if let Some(folder) = a.get("folder").filter(|s| !s.is_empty()) {
        body["parents"] = json!([folder])
    }
    if a.has("convert") {
        let kind = match ty {
            "text/csv"
            | "text/tab-separated-values"
            | "application/vnd.ms-excel"
            | "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
            | "application/vnd.oasis.opendocument.spreadsheet" => "spreadsheet",
            "application/vnd.ms-powerpoint"
            | "application/vnd.openxmlformats-officedocument.presentationml.presentation"
            | "application/vnd.oasis.opendocument.presentation" => "presentation",
            "text/plain"
            | "text/html"
            | "application/msword"
            | "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
            | "application/vnd.oasis.opendocument.text"
            | "application/rtf" => "document",
            _ => {
                let label = if path.extension().is_none() {
                    "this file type".into()
                } else {
                    format!(".{ext}")
                };
                return Err(invalid(format!(
                    "Cannot convert {label} to Google Workspace format\nSuggestion: Supported: docx, doc, odt, txt, html, rtf, xlsx, xls, ods, csv, tsv, pptx, ppt, odp"
                )));
            }
        };
        if let Some((stem, suffix)) = name.rsplit_once('.')
            && !suffix.is_empty()
        {
            body["name"] = stem.into()
        }
        body["mimeType"] = format!("application/vnd.google-apps.{kind}").into()
    }
    // Opening a directory as a file succeeds on Unix. Reject it before
    // sending the multipart prefix and leaving an incomplete request.
    if meta.is_dir() {
        return Err(api_error(
            0,
            "upload file",
            "EISDIR: illegal operation on a directory, read",
        ));
    }
    let file = fs::File::open(path).map_err(|e| failed("open", e))?;
    let result = upload(client, body, ty, file)?;
    workspace::check_data(&result, "upload file", "response.data.id")?;
    require_id(&result)?;
    println!(
        "Uploaded: {}\n  ID: {}\n  Size: {}\n  Type: {}",
        file_label(&result, "name", name),
        js_label(&result["id"]),
        bytes(size),
        file_label(&result, "mimeType", ty)
    );
    print_link(&result);
    if a.has("public") {
        let id = result["id"].as_str().ok_or_else(|| Error("UNKNOWN_ERROR",
            "fileIdOrUrl.match is not a function. (In 'fileIdOrUrl.match(pattern)', 'fileIdOrUrl.match' is undefined)".into()))?;
        share(client, id, a)?
    }
    Ok(())
}

fn upload(client: &Client, metadata: Value, ty: &str, file: fs::File) -> Result<Value> {
    if ty.contains(['\r', '\n']) {
        return Err(invalid("Invalid MIME type"));
    }
    let base = client.base.replace("/drive/v3", "/upload/drive/v3");
    let url = format!("{base}/files?uploadType=multipart&fields=id,name,mimeType,size,webViewLink");
    multipart_upload(
        client,
        "POST",
        &url,
        &metadata,
        ty,
        file,
        &["id", "name", "mimeType", "webViewLink"],
    )
    .map_err(|(status, Error(_, msg))| api_error(status, "upload file", &msg))
}
pub(super) fn download(client: &Client, a: &Args, path: &str, v: &Value) -> Result<()> {
    // Missing or empty types have already received Drive's binary fallback.
    // A malformed type must not select a media request and overwrite output.
    let ty = v["mimeType"].as_str().ok_or_else(|| api_error(
        0,
        "download file",
        r#"file.mimeType.startsWith is not a function. (In 'file.mimeType.startsWith("application/vnd.google-apps.")', 'file.mimeType.startsWith' is undefined)"#,
    ))?;
    let export = a.get("export").filter(|s| !s.is_empty());
    let (route, ty) = if let Some(kind) = ty.strip_prefix("application/vnd.google-apps.") {
        let (label, formats) = match kind {
            "document" => ("Doc", "pdf, docx, odt, txt, html, rtf"),
            "spreadsheet" => ("Sheet", "xlsx, csv, pdf, ods, tsv"),
            "presentation" => ("Slide", "pptx, pdf, odp, txt"),
            "drawing" => ("Drawing", "pdf, png, jpeg, svg"),
            "form" => ("Form", ""),
            _ => ("Workspace file", ""),
        };
        let fmt=export.ok_or_else(||invalid(format!("Cannot download Google {label} directly\nSuggestion: Use --export with one of: {formats}")))?;
        if !formats.split(", ").any(|s| s == fmt) {
            return Err(invalid(format!(
                "Cannot export Google {label} to {fmt}\nSuggestion: Supported formats: {formats}"
            )));
        }
        let m = mime(fmt)?;
        (
            query(&format!("{path}/export"), &[("mimeType", m.into())]),
            m,
        )
    } else {
        if export.is_some() {
            return Err(invalid(
                "Export format is only for Google Workspace files\nSuggestion: Remove --export flag for regular files",
            ));
        }
        (format!("{path}?alt=media"), ty)
    };
    let out = a.get("output").ok_or_else(|| invalid("Missing --output"))?;
    let fail = |e: Error| api_error(0, "download file", &e.1);
    let reply = client.media(&format!("{}{route}", client.base), "download file")?;
    // The SDK treats binary responses as opaque, including on failure.
    if !reply.status().is_success() {
        let status = reply.status().as_u16();
        return Err(api_error(
            status,
            "download file",
            &format!("Request failed with status code {status}"),
        ));
    }
    let mut body = reply.into_body();
    let n = save_download(body.as_reader(), out).map_err(fail)?;
    println!(
        "Downloaded: {}\n  Path: {out}\n  Size: {}\n  Type: {ty}",
        js_field(v, "name"),
        bytes(n)
    );
    Ok(())
}
