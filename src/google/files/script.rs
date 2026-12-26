use super::*;
mod response;
use response::Content;
use std::path::Path;
use workspace::Kind::Script;
const TYPES: [(&str, &str); 3] = [("gs", "SERVER_JS"), ("html", "HTML"), ("json", "JSON")];
fn kind(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?;
    TYPES
        .iter()
        .find(|(e, _)| e.eq_ignore_ascii_case(ext))
        .map(|(_, k)| *k)
}
// These are remote names. Node's extname examines only the last literal
// component, whereas Path::new("Code.gs/.") would select Code.gs itself.
// Only a name with an extension loses its directory and suffix.
fn file_spec(raw: &str) -> (&str, Option<&'static str>) {
    let leaf = raw
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or_default();
    let path = Path::new(leaf);
    if path.extension().is_none() {
        return (raw, None);
    }
    (
        path.file_stem().and_then(|v| v.to_str()).unwrap_or(raw),
        kind(path),
    )
}

fn save(dir: &Path, name: &str, data: &str) -> Result<std::path::PathBuf> {
    let target = paths::normalized(dir.join(name));
    let refused = || {
        invalid(format!(
            "Refusing to write outside {}: {}",
            dir.display(),
            json!(name)
        ))
    };
    let relative = target.strip_prefix(dir).map_err(|_| refused())?;
    if relative.as_os_str().is_empty() {
        return Err(refused());
    }
    // A project may use subdirectories. Never follow a directory link supplied
    // by the checkout, and replace the final entry atomically.
    let mut parent = dir.to_owned();
    for part in relative.parent().unwrap_or(Path::new("")).components() {
        parent.push(part);
        if parent.symlink_metadata().is_ok_and(|m| m.is_symlink()) {
            return Err(refused());
        }
    }
    crate::attachment::save_in_existing_dir(&target, data.as_bytes())?;
    Ok(target)
}

const CONTENT_FIELDS: SdkFields<'static> = SdkFields::Rows {
    key: "files",
    columns: &["name", "type", "source"],
    fields: &[],
};

fn push(api: &Client, project: &str, files: &[Value]) -> Result<()> {
    let out = Script.request_fields(
        api,
        "PUT",
        &format!("/{}/content", enc(project)),
        json!({"files":files}),
        Content::Write.action(),
        CONTENT_FIELDS,
    )?;
    let updated = Content::Write.files(&out)?;
    println!("Pushed {} file(s) to {project}", updated.len());
    for f in &updated {
        println!("  {} ({})", js_field(f, "name"), js_field(f, "type"))
    }
    Ok(())
}
fn list_scripts(a: &Args, drive: &Client) -> Result<()> {
    let label = "Script projects";
    let kind = "script";
    let mut q = format!("mimeType='application/vnd.google-apps.{kind}' and trashed=false");
    if let Some(parent) = a.get("parent").filter(|p| !p.is_empty()) {
        q.push_str(&format!(" and '{parent}' in parents"))
    }
    let response = Script.request(
        drive,
        "GET",
        &query(
            "/files",
            &[
                ("q", q),
                ("pageSize", limit(a, 25, 100)),
                ("fields", "files(id,name,parents,modifiedTime)".into()),
                ("orderBy", "modifiedTime desc".into()),
            ],
        ),
        Value::Null,
        "list script projects",
    )?;
    let rows = response::projects(&response)?;
    if rows.is_empty() {
        println!("No {} found", label.to_lowercase());
        return Ok(());
    }
    println!("{label} ({})\n", rows.len());
    for (i, f) in rows.iter().enumerate() {
        print!("[{}] {}", i + 1, file_label(f, "name", "Untitled"));
        let parents = &f["parents"];
        if let Some(parent) = parents
            .get(0)
            .or_else(|| parents.get("0"))
            .filter(|v| js_truthy(v))
        {
            print!("  [bound to {}]", js_label(parent));
        } else if let Some(unit) = parents.as_str().and_then(|s| s.encode_utf16().next()) {
            print!("  [bound to {}]", String::from_utf16_lossy(&[unit]));
        }
        println!("\n    ID: {}", js_field(f, "id"));
        optional_field(f, "modifiedTime", "    Modified");
        println!();
    }
    Ok(())
}

fn directory(a: &Args, n: usize) -> Result<std::path::PathBuf> {
    let path = Path::new(a.pos.get(n).map_or(".", String::as_str));
    paths::resolve(path)
}
fn pull_target(a: &Args) -> Result<std::path::PathBuf> {
    let dir = directory(a, 1)?;
    crate::attachment::mkdir(&dir)?;
    let clasp = dir.join(".clasp.json");
    if !a.has("force") && clasp.exists() {
        let old = clasp_config(&clasp, "existing.scriptId")?;
        let existing = js_field(&old, "scriptId");
        if js_truthy(&old["scriptId"]) && old["scriptId"] != a.arg(0)? {
            return Err(invalid(format!(
                "{} already points to scriptId {existing}\nSuggestion: Pass --force to overwrite, or pull into a different directory",
                clasp.display()
            )));
        }
    }
    Ok(dir)
}
fn clasp_config(path: &Path, expression: &str) -> Result<Value> {
    let raw = workspace::input_file(path)?;
    let config: Value = parse_bounded(raw.as_bytes())
        .map_err(|e| Error("UNKNOWN_ERROR", services::json_parse_error(&raw, &e)))?;
    if config.is_null() {
        return Err(js_missing_object(Some(&config), expression));
    }
    Ok(config)
}

fn collect_files(dir: &Path) -> Result<Vec<Value>> {
    let mut files = Vec::new();
    let entries =
        fs::read_dir(dir).map_err(|e| crate::attachment::file_error(dir, "scandir", e))?;
    for entry in entries {
        let entry = entry?;
        let filename = entry.file_name();
        let name = filename
            .to_str()
            .ok_or_else(|| invalid("Invalid script filename"))?;
        if name.starts_with('.') {
            continue;
        }
        let path = entry.path();
        let stat =
            fs::metadata(&path).map_err(|e| crate::attachment::file_error(&path, "stat", e))?;
        if !stat.is_file() {
            continue;
        }
        let Some(ty) = kind(&path) else { continue };
        if entry.file_type()?.is_symlink() && !path.canonicalize()?.starts_with(dir.canonicalize()?)
        {
            return Err(invalid(format!(
                "Refusing to upload a file outside {}",
                dir.display()
            )));
        }
        // Bun lowercases the extension for type lookup, then removes that
        // exact suffix. Uppercase extensions remain part of the API name.
        let ext = path
            .extension()
            .unwrap()
            .to_string_lossy()
            .to_ascii_lowercase();
        let name = name.strip_suffix(&format!(".{ext}")).unwrap_or(name);
        let source = workspace::input_file(path)?;
        files.push(json!({"name":name,"type":ty,"source":source}));
    }
    if !files
        .iter()
        .any(|f| f["name"] == "appsscript" && f["type"] == "JSON")
    {
        return Err(invalid(format!(
            "Apps Script API requires an appsscript.json manifest in {}\nSuggestion: Pull the project first, or create appsscript.json manually",
            dir.display()
        )));
    }
    Ok(files)
}

pub(super) fn prepare(a: &mut Args) -> Result<()> {
    match a.path.get(1).map(String::as_str) {
        Some("pull") => {
            pull_target(a)?;
        }
        Some("put") => {
            let src = match (a.get("source"), a.get("from")) {
                (Some(_), Some(_)) => {
                    return Err(invalid("--source and --from are mutually exclusive"));
                }
                (Some(_), None) => return Ok(()),
                (_, Some(p)) => workspace::input_file(p)?,
                _ => {
                    let Some(raw) = read_stdin()? else {
                        return Err(invalid(
                            "No content provided\nSuggestion: Pass --source <text>, --from <path>, or pipe content via stdin",
                        ));
                    };
                    raw
                }
            };
            a.flags.insert("source".into(), vec![src]);
        }
        Some("push") => {
            let dir = directory(a, 0)?;
            if a.get("id").is_none_or(str::is_empty) {
                let clasp = dir.join(".clasp.json");
                if !clasp.exists() {
                    return Err(invalid(format!(
                        "No .clasp.json found in {}\nSuggestion: Pass --id <scriptId>, or run `agentio gscript pull` first",
                        dir.display()
                    )));
                }
                let cfg = clasp_config(&clasp, "config.scriptId")?;
                let project = text(&cfg, "scriptId");
                if project.is_empty() {
                    return Err(invalid(".clasp.json missing scriptId field"));
                }
                a.flags.insert("id".into(), vec![project.into()]);
            }
            a.prepared = Value::Array(collect_files(&dir)?);
        }
        _ => (),
    }
    Ok(())
}
fn content(api: &Client, path: &str) -> Result<Vec<Value>> {
    let response = Script.request_fields(
        api,
        "GET",
        path,
        Value::Null,
        Content::Read.action(),
        CONTENT_FIELDS,
    )?;
    Content::Read.files(&response)
}
// Project IDs are opaque SDK path parameters. In particular, never turn a
// pasted URL into a different target for a destructive operation.
fn script_id(raw: &str) -> Result<&str> {
    if matches!(raw, "" | "." | "..") {
        return Err(invalid("Invalid script ID"));
    }
    Ok(raw)
}
pub(super) fn execute(ctx: &Context, api: &Client, drive: &Client) -> Result<()> {
    let a = ctx.args;
    let op = ctx.op();
    match op.as_str() {
        "list" => return list_scripts(a, drive),
        "create" => ctx.writable("create script project")?,
        "delete" => ctx.writable("delete script project")?,
        "put" => ctx.writable("update script content")?,
        "push" => {
            ctx.writable("push script content")?;
            let project = script_id(a.get("id").unwrap_or_default())?;
            let files = a
                .prepared
                .as_array()
                .filter(|f| !f.is_empty())
                .ok_or_else(|| invalid("Missing script files"))?;
            return push(api, project, files);
        }
        _ => (),
    }
    let project = if op == "create" {
        ""
    } else {
        script_id(a.arg(0)?)?
    };
    let encoded = enc(project);
    let path = format!("/{encoded}/content");
    match op.as_str() {
        "metadata" | "create" => {
            let v = if op == "create" {
                let mut body = json!({"title":a.get("title")});
                if let Some(p) = a.get("parent") {
                    body["parentId"] = p.into()
                }
                Script.request(api, "POST", "", body, "create script project")?
            } else {
                Script.request(
                    api,
                    "GET",
                    &format!("/{encoded}"),
                    Value::Null,
                    "get script project metadata",
                )?
            };
            let action = if op == "create" {
                "create script project"
            } else {
                "get script project metadata"
            };
            let sid = response::project_id(&v, action)?;
            println!(
                "Script ID: {sid}\nTitle: {}",
                file_label(&v, "title", "Untitled")
            );
            for (k, l) in [
                ("parentId", "Bound to"),
                ("createTime", "Created"),
                ("updateTime", "Updated"),
            ] {
                optional_field(&v, k, l)
            }
            optional_field(&v["creator"], "email", "Creator");
            optional_field(&v["lastModifyUser"], "email", "Last modified by");
            println!("URL: https://script.google.com/d/{sid}/edit")
        }
        "delete" => {
            if !a.has("force") {
                let v = Script.request(
                    api,
                    "GET",
                    &format!("/{encoded}"),
                    Value::Null,
                    "get script project metadata",
                )?;
                let sid = response::project_id(&v, "get script project metadata")?;
                eprintln!(
                    "About to delete script project: {} ({})\nPass --force to confirm.",
                    file_label(&v, "title", "Untitled"),
                    sid
                );
                return Ok(());
            }
            Script.request(
                drive,
                "DELETE",
                &format!("/files/{encoded}"),
                Value::Null,
                "delete script project",
            )?;
            println!("Deleted script project {project}")
        }
        "pull" => {
            let dir = pull_target(a)?;
            let files = content(api, &path)?;
            let mut lines = vec![];
            for f in &files {
                let ty = text(f, "type");
                let ext = TYPES
                    .iter()
                    .find(|(_, t)| *t == ty)
                    .ok_or_else(|| invalid("Unknown script file type"))?
                    .0;
                let name = format!("{}.{ext}", js_field(f, "name"));
                if paths::normalized(dir.join(&name)) == dir.join(".clasp.json") {
                    return Err(invalid("Invalid script name"));
                }
                let source = f["source"].as_str().ok_or_else(|| {
                    Error(
                        "UNKNOWN_ERROR",
                        r#"The "data" argument must be of type string or an instance of Buffer, TypedArray, or DataView"#.into(),
                    )
                })?;
                let target = save(&dir, &name, source)?;
                lines.push(format!("  {} ({ty})", target.display()));
            }
            save(
                &dir,
                ".clasp.json",
                &format!("{:#}\n", json!({"scriptId":project,"rootDir":"."})),
            )?;
            println!(
                "Pulled {} file(s) from {project} into {}",
                files.len(),
                dir.display()
            );
            for s in lines {
                println!("{s}")
            }
        }
        "get" | "put" => {
            let (name, inferred_type) = file_spec(a.arg(1)?);
            let mut files = content(api, &path)?;
            let found = files.iter().position(|f| f["name"] == name);
            if op == "get" {
                let Some(i) = found else {
                    let names = files
                        .iter()
                        .map(|f| js_field(f, "name"))
                        .collect::<Vec<_>>()
                        .join(", ");
                    let names = if names.is_empty() { "(empty)" } else { &names };
                    return Err(Error(
                        "NOT_FOUND",
                        format!(
                            "No file named \"{name}\" in script {project}\nSuggestion: Available: {names}"
                        ),
                    ));
                };
                let source = files[i]["source"].as_str().ok_or_else(|| {
                    Error(
                        "UNKNOWN_ERROR",
                        "write() expects a string, ArrayBufferView, or ArrayBuffer".into(),
                    )
                })?;
                print!("{source}");
            } else {
                let src = a
                    .get("source")
                    .ok_or_else(|| invalid("No content provided"))?;
                if found.is_some() {
                    for file in files.iter_mut().filter(|f| f["name"] == name) {
                        file["source"] = src.into();
                    }
                } else {
                    let ty = inferred_type.unwrap_or("SERVER_JS");
                    if ty == "JSON" && name != "appsscript" {
                        return Err(invalid("JSON files must be named \"appsscript\""));
                    }
                    files.push(json!({"name":name,"type":ty,"source":src}));
                }
                push(api, project, &files)?
            }
        }
        _ => return Err(invalid("Unknown Apps Script command")),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn push_uses_the_validated_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("Code.gs");
        fs::write(&file, "first").unwrap();
        fs::write(dir.path().join("appsscript.json"), "{}").unwrap();
        let mut args = Args::parse(
            &crate::catalog::load(),
            &[
                "gscript",
                "push",
                dir.path().to_str().unwrap(),
                "--id",
                "work",
            ],
        )
        .unwrap();
        prepare(&mut args).unwrap();
        fs::write(&file, "second").unwrap();
        fs::remove_file(dir.path().join("appsscript.json")).unwrap();
        let files = args.prepared.as_array().unwrap();
        assert_eq!(files.len(), 2);
        assert!(files.iter().any(|f| f["source"] == "first"));
    }

    #[cfg(unix)]
    #[test]
    fn project_links_cannot_escape_the_checkout() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let file = other.path().join("Code.gs");
        fs::write(&file, "private").unwrap();
        fs::write(dir.path().join("appsscript.json"), "{}").unwrap();
        symlink(other.path(), dir.path().join("lib")).unwrap();
        assert!(save(dir.path(), "lib/Code.gs", "changed").is_err());
        symlink(&file, dir.path().join("Code.gs")).unwrap();
        assert!(collect_files(dir.path()).is_err());
        save(dir.path(), "Code.gs", "public").unwrap();
        assert_eq!(fs::read_to_string(file).unwrap(), "private");
    }
}
