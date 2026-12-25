use super::*;
use std::path::Path;

fn summary(a: &mut Args) -> Result<()> {
    if let Some(path) = a.get("summary-file") {
        if a.has("summary") {
            return Err(invalid("Pass --summary or --summary-file, not both"));
        }
        let text = std::fs::read(path).map_err(|_| invalid(format!("Cannot read {path}")))?;
        a.flags.insert(
            "summary".into(),
            vec![String::from_utf8_lossy(&text).into_owned()],
        );
    }
    Ok(())
}

fn document(file: &str) -> Result<Value> {
    let kind = match Path::new(file)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "md" | "markdown" => "markdown",
        "htm" | "html" => "html",
        _ => {
            return Err(invalid(format!(
                "Kite publishes Markdown and HTML only: {file}\nSuggestion: Use a file ending in .md, .markdown, .html or .htm"
            )));
        }
    };
    let meta = std::fs::metadata(file).map_err(|_| invalid(format!("File not found: {file}")))?;
    if meta.is_dir() {
        return Err(invalid(format!("{file} is a directory, not a file")));
    }
    let bytes = std::fs::read(file).map_err(|_| invalid(format!("Cannot read {file}")))?;
    Ok(json!({"type":kind,"content":String::from_utf8_lossy(&bytes)}))
}

fn output(a: &Args, folder: bool) -> Result<()> {
    if let Some(file) = a.get("out") {
        let path = paths::resolve(file)?;
        if path.is_dir() && !folder {
            return Err(invalid(format!(
                "--out is a directory: {file}\nSuggestion: Name a file"
            )));
        }
        if !path.exists() && path.parent().is_none_or(|p| !p.is_dir()) {
            return Err(invalid(format!(
                "Cannot write {file}: its folder does not exist"
            )));
        }
    }
    Ok(())
}

pub fn prepare(a: &mut Args) -> Result<()> {
    let action = a.path[1..].join(" ");
    match action.as_str() {
        "publish" | "describe" => {
            summary(a)?;
            if action == "publish" {
                a.prepared = document(a.arg(0)?)?;
            }
        }
        "delete" if !a.has("confirm") => {
            return Err(invalid(
                "Deleting a document cannot be undone\nSuggestion: Pass --confirm to delete it",
            ));
        }
        "get" | "canvas get" => output(a, false)?,
        "versions get" | "canvas versions get" => {
            number(a.arg(1)?)?;
            output(a, false)?;
        }
        "canvas restore" => {
            number(a.arg(1)?)?;
        }
        "canvas create" => {
            a.prepared = canvas::content(a)?;
            summary(a)?;
        }
        "canvas image" => {
            let format = canvas::image_format(a)?;
            a.flags.insert("format".into(), vec![format]);
            output(a, true)?;
        }
        "canvas outline" => {
            if let Some(depth) = a.get("depth") {
                let n = canvas::numeric(depth, "--depth", 1.)?;
                a.flags.insert("depth".into(), vec![n.to_string()]);
            }
        }
        "canvas versions list" | "canvas versions" => (),
        _ if action.starts_with("canvas ") => {
            a.prepared = canvas::prepare_ops(a, &action[7..])?;
        }
        _ => (),
    }
    Ok(())
}
