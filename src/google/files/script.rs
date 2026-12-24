use super::*;
use std::path::Path;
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
        return Err(invalid("Invalid script path"));
    }
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    use io::Write;
    tmp.write_all(data.as_bytes())?;
    tmp.persist(dir.join(name))
        .map_err(|e| config(e.to_string()))?;
    Ok(())
}
fn push(api: &Client, project: &str, files: Vec<Value>) -> Result<()> {
    let out = api.call(
        "PUT",
        &format!("/{project}/content"),
        json!({"files":files}),
    )?;
    println!("Pushed {} file(s) to {project}", items(&out, "files").len());
    for f in items(&out, "files") {
        println!("  {} ({})", text(f, "name"), text(f, "type"))
    }
    Ok(())
}
pub(super) fn execute(ctx: &Context, api: &Client, drive: &Client) -> Result<()> {
    let a = ctx.args;
    let op = ctx.op();
    if op == "push" {
        let dir = Path::new(a.pos.first().map_or(".", String::as_str));
        let project = if let Some(s) = a.get("id") {
            s.into()
        } else {
            text(
                &parse(&fs::read_to_string(dir.join(".clasp.json"))?)?,
                "scriptId",
            )
            .to_string()
        };
        let mut files = vec![];
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let p = entry.path();
            if !entry.file_type()?.is_file() || entry.file_name().to_string_lossy().starts_with('.')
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
        return push(api, id(&project)?, files);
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
                api.call("POST", "", body)?
            } else {
                api.get(&format!("/{project}"))?
            };
            let sid = text(&v, "scriptId");
            println!("Script ID: {sid}\nTitle: {}", text(&v, "title"));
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
                return Err(invalid("Pass --force to delete a script project"));
            }
            drive.call("DELETE", &format!("/files/{project}"), Value::Null)?;
            println!("Deleted script project {project}")
        }
        "pull" => {
            let dir = Path::new(a.pos.get(1).map_or(".", String::as_str));
            fs::create_dir_all(dir)?;
            let dir = dir.canonicalize()?;
            let clasp = dir.join(".clasp.json");
            if clasp.exists()
                && !a.has("force")
                && parse(&fs::read_to_string(&clasp)?)?["scriptId"]
                    .as_str()
                    .is_some_and(|s| s != project)
            {
                return Err(invalid(
                    "Directory belongs to a different script project. Pass --force to replace.",
                ));
            }
            let content = api.get(&path)?;
            let files = items(&content, "files");
            let mut lines = vec![];
            for f in files {
                let ty = text(f, "type");
                let ext = TYPES
                    .iter()
                    .find(|(_, t)| *t == ty)
                    .ok_or_else(|| invalid("Unknown script file type"))?
                    .0;
                let name = format!("{}.{ext}", text(f, "name"));
                if name.starts_with('.') {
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
            let content = api.get(&path)?;
            let mut files: Vec<_> = items(&content, "files")
                .iter()
                .map(|f| json!({"name":f["name"],"type":f["type"],"source":f["source"]}))
                .collect();
            let found = files.iter_mut().find(|f| f["name"] == name);
            if op == "get" {
                print!(
                    "{}",
                    text(
                        found.ok_or_else(|| Error(
                            "NOT_FOUND",
                            format!("No file named \"{name}\" in script {project}")
                        ))?,
                        "source"
                    )
                )
            } else {
                let src = input(a, "source", "from")?;
                if let Some(f) = found {
                    f["source"] = src.into()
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
