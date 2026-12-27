use super::*;
use crate::services::fields::{Fields, Shape::*};
mod batch;
mod list;
mod media;
const FOLDER: &str = "application/vnd.google-apps.folder";
const SHORTCUT: &str = "application/vnd.google-apps.shortcut";
const FIELDS: &str = "id,name,mimeType,size,md5Checksum,createdTime,modifiedTime,owners(displayName,emailAddress),parents,webViewLink,webContentLink,starred,trashed,shared,description,shortcutDetails(targetId,targetMimeType)";
fn id(raw: &str) -> Result<&str> {
    let file = link_id(raw, &["/file/d/"])
        .or_else(|| {
            link_id(
                raw,
                &[
                    "/document/d/",
                    "/spreadsheets/d/",
                    "/presentation/d/",
                    "/drawings/d/",
                    "/forms/d/",
                ],
            )
        })
        .or_else(|| link_id(raw, &["/folders/"]))
        .or_else(|| link_id(raw, &["id="]))
        .unwrap_or(raw);
    checked_id(file)
}
fn quote(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\'', "\\'")
}
fn bytes(size: u64) -> String {
    format_bytes(size as f64)
}
fn value_or(v: &Value, fallback: impl Into<Value>) -> Value {
    if js_truthy(v) {
        v.clone()
    } else {
        fallback.into()
    }
}

fn normalize(v: &Value, location: Option<(&str, usize)>, json_output: bool) -> Value {
    let field = |key: &str| value_or(&v[key], Value::Null);
    // Drive normally sends decimal strings. The SDK uses parseInt, then
    // serializes non-finite sizes as null and integral values without ".0".
    let size = v.get("size").filter(|n| js_truthy(n)).map(|n| {
        let n = decimal_number(&js_label(n));
        if !json_output && !n.is_finite() {
            // --fields bytes distinguishes a malformed size from a missing one.
            Value::String(decimal_string(n))
        } else {
            Value::from(n)
        }
    });
    let mut f = json!({
        "id":v["id"],
        "name":value_or(&v["name"],"Untitled"),
        "mimeType":value_or(&v["mimeType"],"application/octet-stream"),
        "size":size,
        "md5Checksum":field("md5Checksum"),
        "modifiedTime":field("modifiedTime"),
        "createdTime":field("createdTime"),
    });
    if let Some((path, depth)) = location {
        f["path"] = path.into();
        f["depth"] = depth.into()
    }
    f["parents"] = value_or(&v["parents"], json!([]));
    f["owners"] = json!(
        items(v, "owners")
            .iter()
            .map(|o| value_or(&o["displayName"], value_or(&o["emailAddress"], "Unknown")))
            .collect::<Vec<_>>()
    );
    for k in ["starred", "shared", "trashed"] {
        f[k] = value_or(&v[k], false)
    }
    let shortcut = &v["shortcutDetails"];
    if js_truthy(&shortcut["targetId"]) {
        f["shortcutDetails"] = json!({"targetId":shortcut["targetId"]});
        if js_truthy(&shortcut["targetMimeType"]) {
            f["shortcutDetails"]["targetMimeType"] = shortcut["targetMimeType"].clone();
        }
    }
    f["webViewLink"] = field("webViewLink");
    if js_truthy(&v["description"]) {
        f["description"] = v["description"].clone()
    }
    f
}
fn show(raw: &Value, json: bool) -> Result<()> {
    let f = normalize(raw, None, json);
    if json {
        println!("{}", js_json(&f, true));
        return Ok(());
    }
    println!(
        "ID: {}\nName: {}\nType: {}",
        js_field(&f, "id"),
        js_field(&f, "name"),
        js_field(&f, "mimeType")
    );
    if js_truthy(&raw["size"]) {
        let size = decimal_number(&js_label(&raw["size"]));
        println!(
            "Size: {} ({} bytes)",
            format_bytes(size),
            decimal_string(size)
        )
    }
    println!("MD5: {}", file_label(&f, "md5Checksum", "-"));
    let shortcut = &f["shortcutDetails"];
    if js_truthy(shortcut) {
        let kind = if js_truthy(&shortcut["targetMimeType"]) {
            format!(" ({})", js_field(shortcut, "targetMimeType"))
        } else {
            String::new()
        };
        println!("Shortcut to: {}{kind}", js_field(shortcut, "targetId"));
    }
    if js_truthy(&f["description"]) {
        println!("Description: {}", js_field(&f, "description"));
    }
    for (k, label) in [("owners", "Owners"), ("parents", "Parents")] {
        if !f[k].is_array()
            && (f[k].as_str().is_some_and(|s| !s.is_empty()) || js_truthy(&f[k]["length"]))
        {
            return Err(Error("UNKNOWN_ERROR",r#"file.parents.join is not a function. (In 'file.parents.join(", ")', 'file.parents.join' is undefined)"#.into()));
        }
        let names = items(&f, k);
        if !names.is_empty() {
            println!("{label}: {}", js_join(names, ", "))
        }
    }
    for (k, label) in [
        ("starred", "Starred"),
        ("shared", "Shared"),
        ("trashed", "Trashed"),
    ] {
        println!("{label}: {}", if js_truthy(&f[k]) { "yes" } else { "no" })
    }
    for (k, label) in [
        ("createdTime", "Created"),
        ("modifiedTime", "Modified"),
        ("webViewLink", "View"),
        ("webContentLink", "Download"),
    ] {
        if js_truthy(&raw[k]) {
            println!("{label}: {}", js_field(raw, k));
        }
    }
    Ok(())
}
const WRITE_FIELDS: &str = "id,name,mimeType,size,createdTime,modifiedTime,owners,parents,webViewLink,webContentLink,starred,trashed,shared,description";

fn api_error(status: u16, op: &str, msg: &str) -> Error {
    let code = services::http_code(status);
    let msg = if msg.trim_matches(js_space).is_empty() {
        match status {
            401 => "OAuth token expired or invalid",
            403 => "Insufficient permissions to access this file",
            404 => "File not found",
            429 => "Rate limit exceeded, please try again later",
            _ => msg,
        }
    } else {
        msg
    };
    Error(code, format!("Failed to {op}: {msg}"))
}
// Downloads display the name and validate owner rows without printing them.
const DOWNLOAD: Fields = &[
    ("id", Keep),
    ("name", Display),
    ("mimeType", Keep),
    ("owners", Rows(&[])),
];
// Keep exactly what normalize and the file/permission validators read.
const FILE: Fields = &[
    ("id", Keep),
    ("name", Keep),
    ("mimeType", Keep),
    ("size", Keep),
    ("md5Checksum", Keep),
    ("modifiedTime", Keep),
    ("createdTime", Keep),
    ("parents", Keep),
    ("starred", Keep),
    ("shared", Keep),
    ("trashed", Keep),
    ("webViewLink", Keep),
    ("description", Keep),
    (
        "owners",
        Rows(&[("displayName", Keep), ("emailAddress", Keep)]),
    ),
    (
        "shortcutDetails",
        Object(&[("targetId", Keep), ("targetMimeType", Keep)]),
    ),
];
const PERMISSION: Fields = &[
    ("id", Keep),
    ("type", Keep),
    ("role", Keep),
    ("emailAddress", Keep),
    ("domain", Keep),
    ("displayName", Keep),
    ("allowFileDiscovery", Keep),
];

fn request(
    client: &Client,
    op: &str,
    method: &str,
    path: &str,
    payload: Value,
    fields: SdkFields<'_>,
) -> Result<Value> {
    client
        .request_decoded(method, path, payload, fields)
        .map_err(|(http, code, Error(_, msg))| api_error(service_status(http, &code), op, &msg))
}
fn validate_file(file: &Value, op: &str) -> Result<()> {
    let failed = |Error(_, msg)| api_error(0, op, &msg);
    response::present(file, "file.id").map_err(failed)?;
    workspace::required(&file["id"], "ID", op)?;
    validate_owners(file, op)
}

fn validate_owners(file: &Value, op: &str) -> Result<()> {
    let failed = |Error(_, msg)| api_error(0, op, &msg);
    let owners = response::optional(
        &file["owners"],
        "file.owners",
        r#"(o) => o.displayName || o.emailAddress || "Unknown""#,
    )
    .map_err(failed)?;
    for owner in owners {
        response::present(owner, "o.displayName").map_err(failed)?;
    }
    Ok(())
}

fn print_change(label: &str, file: &Value) {
    println!(
        "{label}: {} ({})",
        file_label(file, "name", "Untitled"),
        js_label(&file["id"])
    );
}

fn print_parent(file: &Value) {
    let parents = &file["parents"];
    if let Some(first) = parents.get(0) {
        println!("  Folder: {}", js_label(first));
    } else if let Some(first) = parents.as_str().and_then(|s| s.encode_utf16().next()) {
        println!("  Folder: {}", String::from_utf16_lossy(&[first]));
    }
}

fn print_link(file: &Value) {
    if js_truthy(&file["webViewLink"]) {
        println!("  Link: {}", js_label(&file["webViewLink"]));
    }
}

fn file_request(
    client: &Client,
    op: &str,
    method: &str,
    path: &str,
    payload: Value,
    fields: Fields,
) -> Result<Value> {
    let file = request(client, op, method, path, payload, SdkFields::Drive(fields))?;
    validate_file(&file, op)?;
    Ok(file)
}
fn permissions(client: &Client, file: &str) -> Result<Vec<Value>> {
    let v = request(
        client,
        "list permissions",
        "GET",
        &format!(
            "/files/{}/permissions?supportsAllDrives=true&fields=permissions(id,type,role,emailAddress,domain,displayName,allowFileDiscovery)",
            enc(file)
        ),
        Value::Null,
        SdkFields::Drive(&[("permissions", Rows(PERMISSION))]),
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
fn share(client: &Client, raw: &str, a: &Args) -> Result<()> {
    let file = id(raw)?;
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
    let result = request(
        client,
        "share file",
        "POST",
        &query(&format!("/files/{}/permissions", enc(file)), &params),
        body,
        SdkFields::Object(&["id", "type", "role", "emailAddress", "domain"]),
    )?;
    workspace::check_data(&result, "share file", "response.data.id")?;
    workspace::required(&result["id"], "ID", "share file")?;
    println!(
        "Permission created\n  Permission ID: {}\n  Type: {}\n  Role: {}",
        js_label(&result["id"]),
        js_field(&result, "type"),
        js_field(&result, "role")
    );
    for (field, label) in [("emailAddress", "Email"), ("domain", "Domain")] {
        if js_truthy(&result[field]) {
            println!("  {label}: {}", js_label(&result[field]));
        }
    }
    if result["type"] == "anyone" {
        // The CLI's printed link recognizes fewer URL shapes than the API.
        let public_id = link_id(raw, &["/file/d/"])
            .or_else(|| link_id(raw, &["id="]))
            .unwrap_or(raw);
        println!("  Public URL: https://drive.google.com/uc?id={public_id}")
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
        if let Some(parent) = a.get("parent").filter(|s| !s.is_empty()) {
            body["parents"] = json!([id(parent)?])
        }
        let v = file_request(
            client,
            "create folder",
            "POST",
            &format!("/files?fields={WRITE_FIELDS}&supportsAllDrives=true"),
            body,
            FILE,
        )?;
        print_change("Created folder", &v);
        print_link(&v);
        return Ok(());
    }
    if op == "share" {
        return share(client, a.arg(0)?, a);
    }
    let file = id(a.arg(0)?)?;
    let path = format!("/files/{}", enc(file));
    let metadata = |fields| {
        file_request(
            client,
            "get file",
            "GET",
            &format!("{path}?fields={FIELDS}&supportsAllDrives=true"),
            Value::Null,
            fields,
        )
    };
    match op.as_str() {
        "get" => show(&metadata(FILE)?, a.has("json"))?,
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
                FILE,
            )?;
            print_change(label, &v);
        }
        "copy" => {
            let mut body = json!({});
            if let Some(name) = a.get("name").filter(|s| !s.is_empty()) {
                body["name"] = name.into()
            }
            if let Some(folder) = a.get("folder").filter(|s| !s.is_empty()) {
                body["parents"] = json!([folder])
            }
            let v = request(
                client,
                "copy file",
                "POST",
                &format!(
                    "{path}/copy?fields=id,name,mimeType,parents,webViewLink&supportsAllDrives=true"
                ),
                body,
                SdkFields::Object(&["id", "name", "mimeType", "parents", "webViewLink"]),
            )?;
            workspace::required(&v["id"], "ID", "copy file")?;
            println!(
                "Copied: {}\n  ID: {}\n  Type: {}",
                file_label(&v, "name", "Untitled"),
                js_label(&v["id"]),
                file_label(&v, "mimeType", "application/octet-stream")
            );
            print_parent(&v);
            print_link(&v);
        }
        "download" => media::download(
            client,
            a,
            &path,
            &normalize(&metadata(DOWNLOAD)?, None, false),
        )?,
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
                SdkFields::All,
            )?;
            println!("Permission {permission} removed")
        }
        _ => return Err(invalid("Unknown Drive operation")),
    }
    Ok(())
}

#[test]
fn drive_ids_keep_opaque_paths_and_reject_dot_segments() {
    for raw in ["", ".", ".."] {
        assert!(id(raw).is_err());
    }
    assert_eq!(id("/d/raw").unwrap(), "/d/raw");
    assert_eq!(id("/document/d/one/file/d/two?x=3").unwrap(), "two");
    assert_eq!(id("/forms/d/one.extra/drawings/d/two").unwrap(), "one");
    assert_eq!(enc(id("file/a?#%2F").unwrap()), "file%2Fa%3F%23%252F");
}
