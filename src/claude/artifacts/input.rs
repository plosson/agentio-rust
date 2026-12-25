use super::*;
use std::io::Read;

fn input(path: &str) -> Result<String> {
    let bytes=if path=="-" {
        if std::io::stdin().is_terminal(){return Err(invalid("Pipe input on stdin when using - as the input file"))}
        let mut buf=Vec::new();
        std::io::stdin().read_to_end(&mut buf).map(|_|buf)
    }else{std::fs::read(path)}.map_err(|_|invalid("Cannot read the artifact input\nSuggestion: Check the input file path, or use - to read stdin"))?;
    String::from_utf8(bytes).map_err(|_| invalid("Artifact input must be valid UTF-8"))
}
fn edits(raw: &str) -> Result<()> {
    let value: Value =
        serde_json::from_str(raw).map_err(|_| invalid("The edits input is not valid JSON"))?;
    let edits = value
        .as_array()
        .filter(|v| (1..=64).contains(&v.len()))
        .ok_or_else(|| invalid("Edits must be a JSON array containing 1–64 replacements"))?;
    let mut bytes = 0;
    for edit in edits {
        let old = text(edit, "old_text");
        if old.is_empty()
            || !edit["new_text"].is_string()
            || edit.as_object().is_none_or(|o| o.len() != 2)
        {
            return Err(invalid(
                "Each edit must contain a nonempty old_text string and a new_text string (which may be empty)",
            ));
        }
        bytes += old.len();
    }
    if bytes > 65536 {
        return Err(invalid(
            "All old_text strings together must fit within 64 KiB",
        ));
    }
    Ok(())
}
fn html(raw: &str) -> Result<()> {
    let valid = raw
        .trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
        .split_once('>')
        .is_some_and(|(s, _)| {
            let mut parts = s.split_whitespace();
            parts
                .next()
                .is_some_and(|s| s.eq_ignore_ascii_case("<!doctype"))
                && parts.next().is_some_and(|s| s.eq_ignore_ascii_case("html"))
        });
    if !valid {
        return Err(invalid(
            "An artifact must be a complete HTML document beginning with <!DOCTYPE html>",
        ));
    }
    if raw.len() > 16 * 1024 * 1024 {
        return Err(invalid("Artifact HTML exceeds the service limit of 16 MiB"));
    }
    Ok(())
}
pub(super) fn limit(a: &Args) -> Result<u64> {
    let raw = a.get("limit").unwrap_or("50").trim();
    let value = match raw.get(..2) {
        Some("0x" | "0X") => u64::from_str_radix(&raw[2..], 16).ok().map(|n| n as f64),
        Some("0o" | "0O") => u64::from_str_radix(&raw[2..], 8).ok().map(|n| n as f64),
        Some("0b" | "0B") => u64::from_str_radix(&raw[2..], 2).ok().map(|n| n as f64),
        _ => raw.parse::<f64>().ok(),
    };
    value
        .filter(|v| v.fract() == 0. && (1.0..=100.0).contains(v))
        .map(|n| n as u64)
        .ok_or_else(|| invalid("Artifact page size must be an integer from 1 to 100"))
}

// Read the explicitly chosen file once, before profile resolution. A pipe
// cannot be rewound and a file could change between validation and publish.
pub(crate) fn prepare(a: &mut Args) -> Result<()> {
    if a.path.get(1).map(String::as_str) != Some("artifacts") {
        return Ok(());
    }
    let Some(op) = a.path.get(2).map(String::as_str) else {
        return Ok(());
    };
    match op {
        "list" | "search" => {
            limit(a)?;
            return Ok(());
        }
        "edit" | "update" => {
            let base = a.get("base-version").unwrap_or("").trim();
            if base.is_empty() {
                return Err(invalid("A base version is required"));
            }
            if op == "update" && base.ends_with("#part") {
                return Err(invalid(
                    "A partial-document version cannot replace the whole page\nSuggestion: Read the complete document and use the version from artifact info",
                ));
            }
        }
        "create" => (),
        _ => return Ok(()),
    }
    if a.get("title").is_some_and(|s| s.trim().is_empty()) {
        return Err(invalid("Artifact title must not be empty"));
    }
    if a.get("path").is_some_and(|s| s.trim().is_empty()) {
        return Err(invalid("The served file path must not be empty"));
    }
    if a.has("title") && a.has("path") {
        return Err(invalid("--path cannot be combined with --title"));
    }
    let key = if op == "edit" { "edits" } else { "file" };
    let raw = input(a.get(key).unwrap_or_default())?;
    if op == "edit" {
        edits(&raw)?
    } else {
        html(&raw)?
    }
    a.flags.insert("artifact-input".into(), vec![raw]);
    Ok(())
}
