//! Resolve compose inputs before profile resolution. A body obtained from a
//! file or spec is literal, including a single dash.
use super::*;

fn read(path: &str, label: &str) -> Result<String> {
    fs::read(path).map(|bytes|String::from_utf8_lossy(&bytes).into_owned()).map_err(|_|{
        invalid(format!("Failed to read {label} file: {path}\nSuggestion: Check that the file exists and is readable UTF-8 text"))
    })
}
fn strings(spec: &Value, key: &str) -> Result<Vec<String>> {
    let bad = || {
        invalid(format!(
            "Spec field \"{key}\" must be a string or array of strings"
        ))
    };
    match &spec[key] {
        Value::Null => Ok(vec![]),
        Value::String(s) => Ok((!s.trim_matches(js_space).is_empty())
            .then(|| s.trim_matches(js_space).to_owned())
            .into_iter()
            .collect()),
        Value::Array(values) => values
            .iter()
            .map(|v| v.as_str().map(str::to_owned).ok_or_else(bad))
            .collect(),
        _ => Err(bad()),
    }
}
fn load(a: &mut Args, path: &str) -> Result<Value> {
    let raw = read(path, "spec")?;
    let spec:Value=parse_bounded(raw.as_bytes()).map_err(|e|{
        let e = services::json_parse_error(&raw, &e);
        invalid(format!("Invalid JSON in spec file: {e}\nSuggestion: Provide a JSON object with fields like {{to, cc, bcc, subject, body, attachments}}"))
    })?;
    if !spec.is_object() {
        return Err(invalid(
            "Spec file must contain a JSON object\nSuggestion: Example: {\"to\":[\"a@b.com\"],\"subject\":\"Hi\",\"body\":\"Hello\"}",
        ));
    }
    let paths = strings(
        &spec,
        if spec["attachments"].is_null() {
            "attachment"
        } else {
            "attachments"
        },
    )?;
    for k in ["subject", "body"] {
        if spec.get(k).is_some_and(|v| !v.is_string()) {
            return Err(invalid(format!("Spec field \"{k}\" must be a string")));
        }
    }
    if spec.get("html").is_some_and(|v| !v.is_boolean()) {
        return Err(invalid("Spec field \"html\" must be a boolean"));
    }
    for k in ["to", "cc", "bcc"] {
        let values = strings(&spec, k)?;
        if !values.is_empty() {
            a.flags.entry(k.into()).or_insert(values);
        }
    }
    if !paths.is_empty() {
        a.flags.entry("attachment".into()).or_insert(paths);
    }
    if spec["html"] == true {
        a.flags.insert("html".into(), vec!["true".into()]);
    }
    if a.get("reply-to").is_none_or(str::is_empty)
        && let Some(id) = spec["replyTo"]
            .as_str()
            .or_else(|| spec["reply_to"].as_str())
            .filter(|s| !s.is_empty())
    {
        a.flags.insert("reply-to".into(), vec![id.into()]);
    }
    Ok(spec)
}
fn check_subject(s: &str) -> Result<()> {
    let n = s.encode_utf16().count();
    if n > 500 {
        return Err(invalid(format!(
            "Subject is absurdly long ({n} chars; max 500).\nSuggestion: Pass a short --subject, or use --subject-file / --spec with a UTF-8 file instead of shell-quoting a long string."
        )));
    }
    if s.contains(['\n', '\r']) {
        return Err(invalid(
            "Subject contains newlines (likely shell/heredoc quoting garbage).\nSuggestion: Use --subject-file <path> or --spec <path.json> so agents do not shell-quote the subject.",
        ));
    }
    let crumb = if s.contains("<<") {
        Some("a heredoc marker (<<)")
    } else if s
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .any(|w| w == "EOF")
    {
        Some("shell crumb \"EOF\"")
    } else {
        None
    };
    if let Some(reason) = crumb {
        return Err(invalid(format!(
            "Subject contains {reason}. Refusing to create a garbage draft.\nSuggestion: Use --subject-file or --spec instead of heredoc/shell quoting for --subject."
        )));
    }
    if s.split(js_space)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
        .contains("agentio gmail")
    {
        return Err(invalid(
            "Subject contains shell crumb \"agentio gmail\". Refusing to create a garbage draft.\nSuggestion: Use --subject-file or --spec instead of embedding CLI text in --subject.",
        ));
    }
    Ok(())
}
pub(super) fn prepare(a: &mut Args) -> Result<()> {
    let spec = match a.get("spec").filter(|p| !p.is_empty()).map(str::to_owned) {
        Some(path) => load(a, &path)?,
        None => Value::Null,
    };
    let subject_file = a.get("subject-file").filter(|p| !p.is_empty());
    let body_file = a.get("body-file").filter(|p| !p.is_empty());
    if a.has("subject") && subject_file.is_some() {
        return Err(invalid(
            "Cannot use both --subject and --subject-file\nSuggestion: Prefer --subject-file for agent-written subjects to avoid shell quoting bugs.",
        ));
    }
    if a.has("body") && body_file.is_some() {
        return Err(invalid(
            "Cannot use both --body and --body-file\nSuggestion: Prefer --body-file (or --body - for stdin) instead of shell-quoting the body.",
        ));
    }
    let subject = if let Some(path) = subject_file {
        read(path, "subject")?.trim_matches(js_space).to_owned()
    } else {
        a.get("subject")
            .unwrap_or_else(|| text(&spec, "subject"))
            .to_owned()
    };
    let literal = body_file.is_some() || (!a.has("body") && spec["body"].is_string());
    let mut body = if let Some(path) = body_file {
        let data = read(path, "body")?;
        data.strip_suffix("\r\n")
            .or_else(|| data.strip_suffix('\n'))
            .unwrap_or(&data)
            .to_owned()
    } else {
        a.get("body")
            .unwrap_or_else(|| text(&spec, "body"))
            .to_owned()
    };
    check_subject(&subject)?;
    if a.get("reply-to").is_none_or(str::is_empty) {
        if !a.has("to") {
            return Err(invalid("--to is required (unless using --reply-to)"));
        }
        if subject.is_empty() {
            return Err(invalid(
                "--subject is required (unless using --reply-to)\nSuggestion: Use --subject, --subject-file, or --spec",
            ));
        }
    }
    if !literal && (body.is_empty() || body == "-") {
        body = read_stdin()?.unwrap_or_default();
    }
    if body.is_empty() {
        return Err(invalid(
            "Body is required. Use --body, --body-file, --spec, or pipe via stdin.",
        ));
    }
    for v in labels::flags(a, "inline") {
        if !v.contains(':') {
            return Err(invalid(format!(
                "Invalid inline format: {v}\nSuggestion: Use format: contentId:filepath (e.g., logo:./logo.png)"
            )));
        }
    }
    a.flags.insert("subject".into(), vec![subject]);
    a.flags.insert("body".into(), vec![body]);
    Ok(())
}
