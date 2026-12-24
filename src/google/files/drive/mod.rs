use super::*;
mod batch;
mod list;
const FOLDER: &str = "application/vnd.google-apps.folder";
const SHORTCUT: &str = "application/vnd.google-apps.shortcut";
const FIELDS: &str = "id,name,mimeType,size,md5Checksum,createdTime,modifiedTime,owners(displayName,emailAddress),parents,webViewLink,webContentLink,starred,trashed,shared,description,shortcutDetails(targetId,targetMimeType)";
fn positive(a: &Args, k: &str, default: usize) -> Result<usize> {
    a.get(k)
        .map(|s| {
            s.parse::<usize>()
                .ok()
                .filter(|n| *n > 0)
                .ok_or_else(|| invalid(format!("Invalid --{k}")))
        })
        .unwrap_or(Ok(default))
}
fn quote(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\'', "\\'")
}
fn bytes(size: u64) -> String {
    let mut unit = 0;
    let mut n = size as f64;
    while n >= 1024. && unit < 3 {
        unit += 1;
        n /= 1024.
    }
    format!(
        "{} {}",
        format!("{n:.1}").trim_end_matches(".0"),
        ["B", "KB", "MB", "GB"][unit]
    )
}
fn normalize(v: &Value) -> Value {
    let mut f = json!({"id":v["id"],"name":v["name"].as_str().unwrap_or("Untitled"),"mimeType":v["mimeType"].as_str().unwrap_or("application/octet-stream"),"size":v["size"].as_u64().or_else(||text(v,"size").parse::<u64>().ok()),"md5Checksum":v["md5Checksum"],"modifiedTime":v["modifiedTime"],"createdTime":v["createdTime"]});
    f["parents"] = json!(items(v, "parents"));
    f["owners"] = json!(
        items(v, "owners")
            .iter()
            .map(|o| o["displayName"]
                .as_str()
                .or(o["emailAddress"].as_str())
                .unwrap_or("Unknown"))
            .collect::<Vec<_>>()
    );
    for k in ["starred", "shared", "trashed"] {
        f[k] = (v[k] == true).into()
    }
    if v["shortcutDetails"]["targetId"].is_string() {
        f["shortcutDetails"] = v["shortcutDetails"].clone()
    }
    f["webViewLink"] = v["webViewLink"].clone();
    if v["description"].is_string() {
        f["description"] = v["description"].clone()
    }
    f
}
fn show(raw: &Value, json: bool) {
    let f = normalize(raw);
    if json {
        println!("{f:#}");
        return;
    }
    println!(
        "ID: {}\nName: {}\nType: {}",
        text(&f, "id"),
        text(&f, "name"),
        text(&f, "mimeType")
    );
    if let Some(size) = f["size"].as_u64() {
        println!("Size: {} ({size} bytes)", bytes(size))
    }
    println!("MD5: {}", f["md5Checksum"].as_str().unwrap_or("-"));
    if let Some(id) = f["shortcutDetails"]["targetId"].as_str() {
        println!(
            "Shortcut to: {id}{}",
            f["shortcutDetails"]["targetMimeType"]
                .as_str()
                .map(|s| format!(" ({s})"))
                .unwrap_or_default()
        )
    }
    opt(&f, "description", "Description");
    for (k, label) in [("owners", "Owners"), ("parents", "Parents")] {
        let names = items(&f, k)
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>();
        if !names.is_empty() {
            println!("{label}: {}", names.join(", "))
        }
    }
    for (k, label) in [
        ("starred", "Starred"),
        ("shared", "Shared"),
        ("trashed", "Trashed"),
    ] {
        println!("{label}: {}", if f[k] == true { "yes" } else { "no" })
    }
    for (k, label) in [
        ("createdTime", "Created"),
        ("modifiedTime", "Modified"),
        ("webViewLink", "View"),
        ("webContentLink", "Download"),
    ] {
        opt(raw, k, label)
    }
}
fn permissions(client: &Client, file: &str) -> Result<Vec<Value>> {
    let mut rows = vec![];
    let mut token = String::new();
    loop {
        let mut p=vec![("supportsAllDrives","true".into()),("fields","nextPageToken,permissions(id,type,role,emailAddress,domain,displayName,allowFileDiscovery)".into())];
        if !token.is_empty() {
            p.push(("pageToken", token.clone()))
        }
        let v = client.get(&query(&format!("/files/{file}/permissions"), &p))?;
        rows.extend_from_slice(items(&v, "permissions"));
        token = text(&v, "nextPageToken").into();
        if token.is_empty() {
            return Ok(rows);
        }
    }
}
fn share(client: &Client, file: &str, a: &Args) -> Result<()> {
    let kinds = ["user", "anyone", "group", "domain"]
        .into_iter()
        .filter(|k| a.has(k) || *k == "anyone" && a.has("public"))
        .collect::<Vec<_>>();
    let [kind] = kinds.as_slice() else {
        return Err(invalid("Choose one sharing target"));
    };
    let role = a.get("role").unwrap_or("reader");
    if !matches!(role, "reader" | "commenter" | "writer")
        || a.has("message") && !a.has("notify")
        || a.has("allow-discovery") && *kind != "anyone"
    {
        return Err(invalid("Invalid sharing options"));
    }
    let mut body = json!({"type":kind,"role":role});
    match *kind {
        "anyone" => body["allowFileDiscovery"] = a.has("allow-discovery").into(),
        "domain" => body["domain"] = json!(a.get("domain")),
        _ => body["emailAddress"] = json!(a.get(kind)),
    }
    let mut params = vec![
        ("supportsAllDrives", "true".into()),
        ("sendNotificationEmail", a.has("notify").to_string()),
        ("fields", "id,type,role,emailAddress,domain".into()),
    ];
    if let Some(msg) = a.get("message") {
        params.push(("emailMessage", msg.into()))
    }
    let result = client.call(
        "POST",
        &query(&format!("/files/{file}/permissions"), &params),
        body,
    )?;
    println!(
        "Permission created\n  Permission ID: {}\n  Type: {kind}\n  Role: {role}",
        text(&result, "id")
    );
    opt(&result, "emailAddress", "  Email");
    opt(&result, "domain", "  Domain");
    if *kind == "anyone" {
        println!("  Public URL: https://drive.google.com/uc?id={file}")
    }
    Ok(())
}
fn put(client: &Client, a: &Args) -> Result<()> {
    let path = std::path::Path::new(a.arg(0)?);
    let data = fs::read(path)?;
    let name = a
        .get("name")
        .or_else(|| path.file_name()?.to_str())
        .ok_or_else(|| invalid("Invalid name"))?;
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let ty = a
        .get("type")
        .unwrap_or_else(|| mime(&ext).unwrap_or("application/octet-stream"));
    let mut body = json!({"name":name});
    if let Some(folder) = a.get("folder") {
        body["parents"] = json!([id(folder)?])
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
            | "text/markdown"
            | "application/msword"
            | "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
            | "application/vnd.oasis.opendocument.text"
            | "application/rtf"
            | "application/pdf" => "document",
            _ => return Err(invalid("Unsupported conversion")),
        };
        body["mimeType"] = format!("application/vnd.google-apps.{kind}").into()
    }
    let result = upload(client, "", body, ty, &data)?;
    println!(
        "Uploaded: {}\n  ID: {}\n  Size: {}\n  Type: {}",
        text(&result, "name"),
        text(&result, "id"),
        bytes(data.len() as u64),
        text(&result, "mimeType")
    );
    opt(&result, "webViewLink", "  Link");
    if a.has("public") {
        share(client, id(text(&result, "id"))?, a)?
    }
    Ok(())
}
pub(super) fn execute(ctx: &Context, client: &Client) -> Result<()> {
    let a = ctx.args;
    let op = ctx.op();
    if matches!(op.as_str(), "list" | "folders" | "search") {
        return list::run(ctx, client);
    }
    if !matches!(op.as_str(), "get" | "permissions" | "download") && !a.has("dry-run") {
        ctx.writable(&op)?;
        if ctx.credentials["accessLevel"] == "readonly" {
            return Err(Error(
                "PERMISSION_DENIED",
                "This profile has read-only access".into(),
            ));
        }
    }
    if matches!(op.as_str(), "move" | "shortcut") {
        return batch::run(client, a, op == "shortcut");
    }
    if op == "put" {
        return put(client, a);
    }
    if op == "mkdir" {
        let mut body = json!({"name":a.arg(0)?,"mimeType":FOLDER});
        if let Some(parent) = a.get("parent") {
            body["parents"] = json!([id(parent)?])
        }
        let v = client.call(
            "POST",
            "/files?fields=id,name,webViewLink&supportsAllDrives=true",
            body,
        )?;
        println!("Created folder: {} ({})", text(&v, "name"), text(&v, "id"));
        opt(&v, "webViewLink", "  Link");
        return Ok(());
    }
    let file = id(a.arg(0)?)?;
    let path = format!("/files/{file}");
    let metadata = || client.get(&format!("{path}?fields={FIELDS}&supportsAllDrives=true"));
    match op.as_str() {
        "get" => show(&metadata()?, a.has("json")),
        "rename" | "trash" => {
            let (body, label) = if op == "rename" {
                (json!({"name":a.arg(1)?}), "Renamed")
            } else {
                (json!({"trashed":true}), "Trashed")
            };
            let v = client.call(
                "PATCH",
                &format!("{path}?fields=id,name&supportsAllDrives=true"),
                body,
            )?;
            println!("{label}: {} ({file})", text(&v, "name"));
        }
        "copy" => {
            let name = if let Some(n) = a.get("name") {
                n.into()
            } else {
                format!("Copy of {}", text(&metadata()?, "name"))
            };
            let mut body = json!({"name":name});
            if let Some(folder) = a.get("folder") {
                body["parents"] = json!([id(folder)?])
            }
            let v = client.call(
                "POST",
                &format!(
                    "{path}/copy?fields=id,name,mimeType,parents,webViewLink&supportsAllDrives=true"
                ),
                body,
            )?;
            println!(
                "Copied: {}\n  ID: {}\n  Type: {}",
                text(&v, "name"),
                text(&v, "id"),
                text(&v, "mimeType")
            );
            if let Some(parent) = v["parents"][0].as_str() {
                println!("  Folder: {parent}")
            }
            opt(&v, "webViewLink", "  Link")
        }
        "download" => {
            let v = metadata()?;
            let ty = text(&v, "mimeType");
            let (route, ty) = if let Some(kind) = ty.strip_prefix("application/vnd.google-apps.") {
                let fmt = a
                    .get("export")
                    .ok_or_else(|| invalid("Workspace files require --export"))?;
                if !matches!(
                    (kind, fmt),
                    ("spreadsheet", "xlsx" | "csv" | "pdf" | "ods" | "tsv")
                        | ("document", "pdf" | "docx" | "odt" | "txt" | "html" | "rtf")
                        | ("presentation", "pptx" | "pdf" | "odp" | "txt")
                        | ("drawing", "pdf" | "png" | "jpeg" | "svg")
                ) {
                    return Err(invalid("Unsupported export format"));
                }
                let m = mime(fmt)?;
                (
                    query(&format!("{path}/export"), &[("mimeType", m.into())]),
                    m,
                )
            } else {
                (format!("{path}?alt=media&supportsAllDrives=true"), ty)
            };
            let out = a.get("output").ok_or_else(|| invalid("Missing --output"))?;
            let n = download(client, &route, Some(out))?;
            println!(
                "Downloaded: {}\n  Path: {out}\n  Size: {}\n  Type: {ty}",
                text(&v, "name"),
                bytes(n)
            )
        }
        "permissions" => {
            let rows = permissions(client, file)?;
            if rows.is_empty() {
                println!("No permissions found")
            } else {
                println!("Permissions ({})\n", rows.len())
            }
            for p in rows {
                let target = p["emailAddress"]
                    .as_str()
                    .or(p["domain"].as_str())
                    .unwrap_or_else(|| text(&p, "type"));
                println!(
                    "  {:<10} {target}\n    ID: {}",
                    text(&p, "role"),
                    text(&p, "id")
                );
                opt(&p, "displayName", "    Name")
            }
        }
        "share" => share(client, file, a)?,
        "unshare" => {
            if a.has("permission-id") == a.has("anyone") {
                return Err(invalid("Choose --permission-id or --anyone"));
            }
            let permission = if let Some(pid) = a.get("permission-id") {
                pid.to_owned()
            } else {
                permissions(client, file)?
                    .iter()
                    .find(|p| p["type"] == "anyone")
                    .map(|p| text(p, "id").to_owned())
                    .ok_or_else(|| Error("NOT_FOUND", "No anyone permission".into()))?
            };
            client.call(
                "DELETE",
                &format!(
                    "{path}/permissions/{}?supportsAllDrives=true",
                    enc(&permission)
                ),
                Value::Null,
            )?;
            println!("Permission {permission} removed")
        }
        _ => return Err(invalid("Unknown Drive operation")),
    }
    Ok(())
}
