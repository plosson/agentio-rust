use super::*;
mod batch;
mod list;
mod media;
const FOLDER: &str = "application/vnd.google-apps.folder";
const SHORTCUT: &str = "application/vnd.google-apps.shortcut";
const FIELDS: &str = "id,name,mimeType,size,md5Checksum,createdTime,modifiedTime,owners(displayName,emailAddress),parents,webViewLink,webContentLink,starred,trashed,shared,description,shortcutDetails(targetId,targetMimeType)";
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
    // JavaScript toFixed rounds positive half-tenths upward.
    let n = (n * 10.).round() / 10.;
    format!(
        "{} {}",
        format!("{n:.1}").trim_end_matches(".0"),
        ["B", "KB", "MB", "GB"][unit]
    )
}
fn normalize(v: &Value, location: Option<(&str, usize)>) -> Value {
    let field = |key: &str| v[key].as_str().filter(|s| !s.is_empty());
    let mut f = json!({
        "id":v["id"],
        "name":field("name").unwrap_or("Untitled"),
        "mimeType":field("mimeType").unwrap_or("application/octet-stream"),
        "size":v["size"].as_u64().or_else(||field("size")?.parse::<u64>().ok()),
        "md5Checksum":field("md5Checksum"),
        "modifiedTime":field("modifiedTime"),
        "createdTime":field("createdTime"),
    });
    if let Some((path, depth)) = location {
        f["path"] = path.into();
        f["depth"] = depth.into()
    }
    f["parents"] = json!(items(v, "parents"));
    f["owners"] = json!(
        items(v, "owners")
            .iter()
            .map(|o| o["displayName"]
                .as_str()
                .filter(|s| !s.is_empty())
                .or(o["emailAddress"].as_str().filter(|s| !s.is_empty()))
                .unwrap_or("Unknown"))
            .collect::<Vec<_>>()
    );
    for k in ["starred", "shared", "trashed"] {
        f[k] = (v[k] == true).into()
    }
    let shortcut = &v["shortcutDetails"];
    if !text(shortcut, "targetId").is_empty() {
        f["shortcutDetails"] = json!({"targetId":shortcut["targetId"]});
        if !text(shortcut, "targetMimeType").is_empty() {
            f["shortcutDetails"]["targetMimeType"] = shortcut["targetMimeType"].clone();
        }
    }
    f["webViewLink"] = json!(field("webViewLink"));
    if !text(v, "description").is_empty() {
        f["description"] = v["description"].clone()
    }
    f
}
fn show(raw: &Value, json: bool) {
    let f = normalize(raw, None);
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
const WRITE_FIELDS: &str = "id,name,mimeType,size,createdTime,modifiedTime,owners,parents,webViewLink,webContentLink,starred,trashed,shared,description";

fn api_error(status: u16, op: &str, msg: &str) -> Error {
    let code = match status {
        401 => "AUTH_FAILED",
        403 => "PERMISSION_DENIED",
        404 => "NOT_FOUND",
        429 => "RATE_LIMITED",
        _ => "API_ERROR",
    };
    Error(code, format!("Failed to {op}: {msg}"))
}
fn request(client: &Client, op: &str, method: &str, path: &str, payload: Value) -> Result<Value> {
    client
        .request_with_status(method, path, payload)
        .map_err(|(status, Error(_, msg))| api_error(status, op, &msg))
}
fn file_request(
    client: &Client,
    op: &str,
    method: &str,
    path: &str,
    payload: Value,
) -> Result<Value> {
    let file = request(client, op, method, path, payload)?;
    workspace::required(&file["id"], "ID", op)?;
    Ok(file)
}
fn permissions(client: &Client, file: &str) -> Result<Vec<Value>> {
    let v = request(
        client,
        "list permissions",
        "GET",
        &format!(
            "/files/{file}/permissions?supportsAllDrives=true&fields=permissions(id,type,role,emailAddress,domain,displayName,allowFileDiscovery)"
        ),
        Value::Null,
    )?;
    let failed = |Error(_, msg)| api_error(0, "list permissions", &msg);
    let rows = response::rows(
        &v,
        "permissions",
        r#"(await this.drive.permissions.list({
        fileId,
        supportsAllDrives: !0,
        fields: "permissions(id,type,role,emailAddress,domain,displayName,allowFileDiscovery)"
      })).data.permissions"#,
        r#"(p) => ({
        id: required(p.id, "ID in Google response"),
        type: p.type,
        role: p.role,
        emailAddress: p.emailAddress || void 0,
        domain: p.domain || void 0,
        displayName: p.displayName || void 0,
        allowFileDiscovery: p.allowFileDiscovery ?? void 0
      })"#,
    )
    .map_err(failed)?;
    for permission in rows {
        response::present(permission, "p.id").map_err(failed)?;
        workspace::required(&permission["id"], "ID", "list permissions")?;
    }
    Ok(rows.to_vec())
}
fn target(a: &Args) -> Result<&'static str> {
    let kinds = ["user", "anyone", "group", "domain"]
        .into_iter()
        .filter(|k| {
            if *k == "anyone" {
                a.has(k) || a.has("public")
            } else {
                a.get(k).is_some_and(|s| !s.is_empty())
            }
        })
        .collect::<Vec<_>>();
    match kinds.as_slice() {
        [] => Err(invalid(
            "Specify one of --anyone, --user, --domain, or --group",
        )),
        [kind] => Ok(kind),
        _ => Err(invalid(
            "--anyone, --user, --domain, and --group are mutually exclusive",
        )),
    }
}
pub(super) fn prepare(a: &mut Args) -> Result<()> {
    match a.path.get(1).map(String::as_str) {
        Some("move" | "shortcut") => batch::prepare(a)?,
        Some("list" | "search") => list::prepare(a)?,
        Some("share") => {
            if target(a)? != "anyone" && a.has("allow-discovery") {
                return Err(invalid("--allow-discovery only applies with --anyone"));
            }
            let role = a.get("role").unwrap_or("reader");
            if !matches!(role, "reader" | "commenter" | "writer") {
                return Err(invalid(format!(
                    "Invalid role: {role}\nSuggestion: Use reader, commenter, or writer"
                )));
            }
        }
        Some("unshare") => match (
            a.get("permission-id").is_some_and(|s| !s.is_empty()),
            a.has("anyone"),
        ) {
            (false, false) => return Err(invalid("Specify --permission-id or --anyone")),
            (true, true) => {
                return Err(invalid(
                    "--permission-id and --anyone are mutually exclusive",
                ));
            }
            _ => (),
        },
        _ => (),
    }
    Ok(())
}
fn share(client: &Client, file: &str, a: &Args) -> Result<()> {
    let kind = target(a)?;
    let role = a.get("role").unwrap_or("reader");
    let mut body = json!({"type":kind,"role":role});
    match kind {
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
    let result = file_request(
        client,
        "share file",
        "POST",
        &query(&format!("/files/{file}/permissions"), &params),
        body,
    )?;
    println!(
        "Permission created\n  Permission ID: {}\n  Type: {}\n  Role: {}",
        text(&result, "id"),
        text(&result, "type"),
        text(&result, "role")
    );
    opt(&result, "emailAddress", "  Email");
    opt(&result, "domain", "  Domain");
    if result["type"] == "anyone" {
        println!("  Public URL: https://drive.google.com/uc?id={file}")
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
        let action = match op.as_str() {
            "put" => "upload file",
            "copy" => "copy file",
            "mkdir" => "create folder",
            "rename" => "rename file",
            "move" => "move file",
            "shortcut" => "create shortcut",
            "trash" => "trash file",
            "share" => "share file",
            "unshare" => "remove permission",
            _ => return Err(invalid("Unknown Drive operation")),
        };
        ctx.writable(action)?;
        if matches!(
            op.as_str(),
            "put" | "copy" | "mkdir" | "rename" | "move" | "shortcut"
        ) && ctx.credentials["accessLevel"] != "full"
        {
            return Err(Error("PERMISSION_DENIED","This profile has read-only access\nSuggestion: Create a new profile with full access: agentio gdrive profile add --full".into()));
        }
    }
    if matches!(op.as_str(), "move" | "shortcut") {
        return batch::run(client, a, op == "shortcut");
    }
    if op == "put" {
        return media::put(client, a);
    }
    if op == "mkdir" {
        let mut body = json!({"name":a.arg(0)?,"mimeType":FOLDER});
        if let Some(parent) = a.get("parent") {
            body["parents"] = json!([id(parent)?])
        }
        let v = file_request(
            client,
            "create folder",
            "POST",
            &format!("/files?fields={WRITE_FIELDS}&supportsAllDrives=true"),
            body,
        )?;
        let v = normalize(&v, None);
        println!("Created folder: {} ({})", text(&v, "name"), text(&v, "id"));
        opt(&v, "webViewLink", "  Link");
        return Ok(());
    }
    let file = id(a.arg(0)?)?;
    let path = format!("/files/{file}");
    let metadata = || {
        file_request(
            client,
            "get file",
            "GET",
            &format!("{path}?fields={FIELDS}&supportsAllDrives=true"),
            Value::Null,
        )
    };
    match op.as_str() {
        "get" => show(&metadata()?, a.has("json")),
        "rename" | "trash" => {
            let (body, label) = if op == "rename" {
                (json!({"name":a.arg(1)?}), "Renamed")
            } else {
                (json!({"trashed":true}), "Trashed")
            };
            let v = file_request(
                client,
                &format!("{op} file"),
                "PATCH",
                &format!("{path}?fields={WRITE_FIELDS}&supportsAllDrives=true"),
                body,
            )?;
            let v = normalize(&v, None);
            println!("{label}: {} ({})", text(&v, "name"), text(&v, "id"));
        }
        "copy" => {
            let mut body = json!({});
            if let Some(name) = a.get("name").filter(|s| !s.is_empty()) {
                body["name"] = name.into()
            }
            if let Some(folder) = a.get("folder").filter(|s| !s.is_empty()) {
                body["parents"] = json!([folder])
            }
            let v = file_request(
                client,
                "copy file",
                "POST",
                &format!(
                    "{path}/copy?fields=id,name,mimeType,parents,webViewLink&supportsAllDrives=true"
                ),
                body,
            )?;
            let v = normalize(&v, None);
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
        "download" => media::download(client, a, &path, &normalize(&metadata()?, None))?,
        "permissions" => {
            let rows = permissions(client, file)?;
            if rows.is_empty() {
                println!("No permissions found")
            } else {
                println!("Permissions ({})\n", rows.len())
            }
            for p in rows {
                let key = ["emailAddress", "domain"]
                    .into_iter()
                    .find(|k| js_truthy(&p[*k]))
                    .unwrap_or("type");
                let target = js_field(&p, key);
                let discovery = if p["type"] == "anyone" && js_truthy(&p["allowFileDiscovery"]) {
                    " (discoverable)"
                } else {
                    ""
                };
                let role = match p.get("role") {
                    Some(Value::String(role)) => role,
                    value @ (None | Some(Value::Null)) => {
                        return Err(js_missing_object(value, "p.role.padEnd"));
                    }
                    _ => {
                        return Err(Error(
                            "UNKNOWN_ERROR",
                            response::invalid_method("p.role.padEnd", "10").1,
                        ));
                    }
                };
                let padding = 10usize.saturating_sub(role.encode_utf16().count());
                println!(
                    "  {role}{:padding$} {target}{discovery}\n    ID: {}",
                    "",
                    js_field(&p, "id")
                );
                if js_truthy(&p["displayName"]) {
                    println!("    Name: {}", js_field(&p, "displayName"));
                }
            }
        }
        "share" => share(client, file, a)?,
        "unshare" => {
            let permission = if let Some(pid) = a.get("permission-id").filter(|s| !s.is_empty()) {
                pid.to_owned()
            } else {
                permissions(client, file)?
                    .iter()
                    .find(|p| p["type"] == "anyone")
                    .map(|p| js_field(p, "id"))
                    .ok_or_else(|| {
                        Error(
                            "NOT_FOUND",
                            "No anyone-with-link permission found on this file".into(),
                        )
                    })?
            };
            request(
                client,
                "remove permission",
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
