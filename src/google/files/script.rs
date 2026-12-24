use super::*;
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
fn stem(path: &Path) -> Result<&str> {
    path.file_stem()
        .and_then(|v| v.to_str())
        .ok_or_else(|| invalid("Invalid script filename"))
}
fn save(dir: &Path, name: &str, data: &str) -> Result<()> {
    if Path::new(name).file_name().and_then(|n| n.to_str()) != Some(name) {
        return Err(invalid(format!(
            "Refusing to write outside {}: {}",
            dir.display(),
            json!(name)
        )));
    }
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    use io::Write;
    tmp.write_all(data.as_bytes())?;
    tmp.persist(dir.join(name))
        .map_err(|e| config(e.to_string()))?;
    Ok(())
}
fn push(api: &Client, project: &str, files: Vec<Value>) -> Result<()> {
    let out = Script.request(
        api,
        "PUT",
        &format!("/{project}/content"),
        json!({"files":files}),
        "update script content",
    )?;
    println!("Pushed {} file(s) to {project}", items(&out, "files").len());
    for f in items(&out, "files") {
        println!("  {} ({})", text(f, "name"), text(f, "type"))
    }
    Ok(())
}
fn list_scripts(a: &Args, drive: &Client) -> Result<()> {
    let label = "Script projects";
    let kind = "script";
    let mut q = format!("mimeType='application/vnd.google-apps.{kind}' and trashed=false");
    if let Some(parent) = a.get("parent") {
        q.push_str(&format!(" and '{}' in parents", id(parent)?))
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
    let rows = items(&response, "files");
    if rows.is_empty() {
        println!("No {} found", label.to_lowercase());
        return Ok(());
    }
    println!("{label} ({})\n", rows.len());
    for (i, f) in rows.iter().enumerate() {
        print!("[{}] {}", i + 1, title(f));
        if let Some(p) = f["parents"][0].as_str() {
            print!("  [bound to {p}]")
        }
        println!("\n    ID: {}", text(f, "id"));
        opt(f, "modifiedTime", "    Modified");
        println!();
    }
    Ok(())
}

fn title(v: &Value) -> &str {
    v["title"]
        .as_str()
        .or_else(|| v["name"].as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("Untitled")
}
fn directory(a: &Args, n: usize) -> Result<std::path::PathBuf> {
    let path = Path::new(a.pos.get(n).map_or(".", String::as_str));
    Ok(std::path::absolute(path)?)
}
fn pull_target(a: &Args) -> Result<std::path::PathBuf> {
    let dir = directory(a, 1)?;
    fs::create_dir_all(&dir)?;
    let clasp = dir.join(".clasp.json");
    if !a.has("force") && clasp.exists() {
        let old = parse(&fs::read_to_string(&clasp)?)?;
        let existing = text(&old, "scriptId");
        if !existing.is_empty() && existing != a.arg(0)? {
            return Err(invalid(format!(
                "{} already points to scriptId {existing}\nSuggestion: Pass --force to overwrite, or pull into a different directory",
                clasp.display()
            )));
        }
    }
    Ok(dir)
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
                (_, Some(p)) => fs::read_to_string(p)?,
                _ => {
                    let raw = if io::stdin().is_terminal() {
                        String::new()
                    } else {
                        io::read_to_string(io::stdin())?
                    };
                    if raw.is_empty() {
                        return Err(invalid(
                            "No content provided\nSuggestion: Pass --source <text>, --from <path>, or pipe content via stdin",
                        ));
                    }
                    raw.trim().to_owned()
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
                let cfg = parse(&fs::read_to_string(clasp)?)?;
                let project = text(&cfg, "scriptId");
                if project.is_empty() {
                    return Err(invalid(".clasp.json missing scriptId field"));
                }
                a.flags.insert("id".into(), vec![project.into()]);
            }
            if !dir
                .join("appsscript.json")
                .symlink_metadata()
                .is_ok_and(|m| m.is_file())
            {
                return Err(invalid(format!(
                    "Apps Script API requires an appsscript.json manifest in {}\nSuggestion: Pull the project first, or create appsscript.json manually",
                    dir.display()
                )));
            }
        }
        _ => (),
    }
    Ok(())
}
fn content(api: &Client, path: &str) -> Result<Vec<Value>> {
    let response = Script.request(api, "GET", path, Value::Null, "get script content")?;
    Ok(items(&response, "files")
        .iter()
        .map(|f| {
            let ty = f["type"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or("SERVER_JS");
            json!({"name":text(f,"name"),"type":ty,"source":text(f,"source")})
        })
        .collect())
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
            let dir = directory(a, 0)?;
            let project = id(a.get("id").unwrap_or_default())?;
            let mut files = vec![];
            for entry in fs::read_dir(dir)? {
                let entry = entry?;
                let p = entry.path();
                if !entry.file_type()?.is_file()
                    || entry.file_name().to_string_lossy().starts_with('.')
                {
                    continue;
                }
                if let Some(k) = kind(&p) {
                    files.push(json!({"name":stem(&p)?,"type":k,"source":fs::read_to_string(&p)?}))
                }
            }
            if !files
                .iter()
                .any(|f| f["name"] == "appsscript" && f["type"] == "JSON")
            {
                return Err(invalid(
                    "Apps Script API requires an appsscript.json manifest",
                ));
            }
            return push(api, project, files);
        }
        _ => (),
    }
    let project = if op == "create" { "" } else { id(a.arg(0)?)? };
    let path = format!("/{project}/content");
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
                    &format!("/{project}"),
                    Value::Null,
                    "get script project metadata",
                )?
            };
            let sid = text(&v, "scriptId");
            println!("Script ID: {sid}\nTitle: {}", title(&v));
            for (k, l) in [
                ("parentId", "Bound to"),
                ("createTime", "Created"),
                ("updateTime", "Updated"),
            ] {
                opt(&v, k, l)
            }
            opt(&v["creator"], "email", "Creator");
            opt(&v["lastModifyUser"], "email", "Last modified by");
            println!("URL: https://script.google.com/d/{sid}/edit")
        }
        "delete" => {
            if !a.has("force") {
                let v = Script.request(
                    api,
                    "GET",
                    &format!("/{project}"),
                    Value::Null,
                    "get script project metadata",
                )?;
                eprintln!(
                    "About to delete script project: {} ({})\nPass --force to confirm.",
                    title(&v),
                    text(&v, "scriptId")
                );
                return Ok(());
            }
            Script.request(
                drive,
                "DELETE",
                &format!("/files/{project}"),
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
                let name = format!("{}.{ext}", text(f, "name"));
                if name == ".clasp.json" {
                    return Err(invalid("Invalid script name"));
                }
                save(&dir, &name, text(f, "source"))?;
                lines.push(format!("  {} ({ty})", dir.join(name).display()));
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
            let p = Path::new(a.arg(1)?);
            let name = stem(p)?;
            let mut files = content(api, &path)?;
            let found = files.iter().position(|f| f["name"] == name);
            if op == "get" {
                let Some(i) = found else {
                    let names = files
                        .iter()
                        .map(|f| text(f, "name"))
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
                print!("{}", text(&files[i], "source"));
            } else {
                let src = a
                    .get("source")
                    .ok_or_else(|| invalid("No content provided"))?;
                if let Some(i) = found {
                    files[i]["source"] = src.into()
                } else {
                    let ty = kind(p).unwrap_or("SERVER_JS");
                    if ty == "JSON" && name != "appsscript" {
                        return Err(invalid("JSON files must be named \"appsscript\""));
                    }
                    files.push(json!({"name":name,"type":ty,"source":src}));
                }
                push(api, project, files)?
            }
        }
        _ => return Err(invalid("Unknown Apps Script command")),
    }
    Ok(())
}
