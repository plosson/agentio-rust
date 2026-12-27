use super::*;
fn expand(file: &str) -> Result<PathBuf> {
    if let Some(tail) = file
        .strip_prefix("~/")
        .or_else(|| (file == "~").then_some(""))
    {
        let home = std::env::var_os("HOME").ok_or_else(|| config("Missing HOME"))?;
        paths::resolve(PathBuf::from(home).join(tail))
    } else {
        paths::resolve(file)
    }
}
pub(super) fn body(a: &Args) -> Result<Value> {
    let mut data = if let Some(source) = a.get("json-body") {
        let raw = if source == "-" {
            String::from_utf8_lossy(&stdin_bytes()?).into_owned()
        } else {
            let path = expand(source)?;
            let bytes = std::fs::read(&path).map_err(|e| match e.kind() {
                std::io::ErrorKind::NotFound => Error(
                    "UNKNOWN_ERROR",
                    format!(
                        "ENOENT: no such file or directory, open '{}'",
                        path.display()
                    ),
                ),
                std::io::ErrorKind::IsADirectory => Error(
                    "UNKNOWN_ERROR",
                    "EISDIR: illegal operation on a directory, read".into(),
                ),
                _ => Error("UNKNOWN_ERROR", e.to_string()),
            })?;
            String::from_utf8_lossy(&bytes).into_owned()
        };
        let parsed = json_for_output(&raw)
            .map_err(|_| invalid(format!("--json-body {source} is not valid JSON")))?;
        if !parsed.is_object() {
            return Err(invalid(format!(
                "--json-body {source} must be a JSON object"
            )));
        }
        parsed
    } else {
        json!({})
    };
    let mut groups = json!({});
    let mut arrays = std::collections::HashSet::new();
    for pair in a.flags.get("arg").into_iter().flatten() {
        let (name, s) = pair
            .split_once('=')
            .filter(|(k, _)| !k.is_empty())
            .ok_or_else(|| invalid(format!("--arg needs key=value, got: {pair}")))?;
        let name = name.trim_matches(js_space);
        let key = name.strip_suffix("[]").unwrap_or(name);
        if key.is_empty() {
            return Err(invalid(format!("--arg needs a key: {pair}")));
        }
        let v = if s.starts_with(['[', '{']) {
            json_for_output(s).map_err(|_| invalid(format!("Not valid JSON: {s}")))?
        } else if s.trim() == s && matches!(s.as_bytes().first(), Some(b'0'..=b'9' | b'-'))
            || matches!(s, "true" | "false" | "null")
        {
            json_for_output(s).unwrap_or_else(|_| s.into())
        } else {
            s.into()
        };
        if name != key || groups.get(key).is_some() {
            if arrays.insert(key) {
                let prior = groups.get_mut(key).map(Value::take);
                groups[key] = Value::Array(prior.into_iter().collect());
            }
            groups[key].as_array_mut().unwrap().push(v);
        } else {
            groups[key] = v
        }
    }
    for (key, value) in groups.as_object_mut().unwrap() {
        data[key] = value.take()
    }
    Ok(data)
}
fn mime(s: &str) -> Option<&'static str> {
    if s.split_once("://").is_some_and(|(scheme, _)| {
        scheme
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphabetic)
            && scheme
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"+.-".contains(&b))
    }) {
        return None;
    }
    Some(
        match Path::new(s)
            .extension()?
            .to_str()?
            .to_ascii_lowercase()
            .as_str()
        {
            "jpg" | "jpeg" => "image/jpeg",
            "png" => "image/png",
            "webp" => "image/webp",
            "gif" => "image/gif",
            "wav" => "audio/wav",
            "mp4" => "video/mp4",
            _ => return None,
        },
    )
}
pub(super) fn prepare(v: &mut Value, api: &Api, uploads: &mut Vec<Value>) -> Result<()> {
    match v {
        Value::String(s) if mime(s).is_some() => {
            let path = expand(s)?;
            if !path.is_file() {
                return Err(invalid(format!(
                    "No such file: {s}\nSuggestion: Give a local file or an https:// URL"
                )));
            }
            if let Some(item) = uploads
                .iter()
                .find(|x| x["path"] == path.to_string_lossy().as_ref())
            {
                *s = text(item, "url").into()
            } else {
                let url = api.upload(&path, mime(s).unwrap())?;
                uploads.push(json!({"path":path,"url":url}));
                *s = url
            }
        }
        Value::Array(values) => {
            for x in values {
                prepare(x, api, uploads)?
            }
        }
        Value::Object(map) => {
            // Object.entries visits canonical integer keys first. Preserve
            // that order even if a later file lookup or upload fails.
            let mut fields: Vec<_> = map.iter_mut().collect();
            fields.sort_by_key(|(key, _)| js_index(key));
            for (_, x) in fields {
                prepare(x, api, uploads)?
            }
        }
        _ => (),
    }
    Ok(())
}

pub(super) fn limit(a: &Args) -> Result<usize> {
    numeric_option(a.get("limit").unwrap_or("20"))
        .filter(|n| n.fract() == 0. && *n >= 1.)
        .map(|n| n as usize)
        .ok_or_else(|| invalid("--limit must be a positive whole number"))
}
pub(crate) fn validate_args(a: &Args) -> Result<()> {
    match a.path.get(1).map(String::as_str) {
        Some("run" | "estimate") => {
            let raw = a.arg(0)?;
            let model = raw.trim_matches(js_space).trim_matches('/');
            if !model.contains('/')
                || model.split('/').any(|s| {
                    matches!(s, "" | "." | "..")
                        || !s
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
                })
            {
                return Err(invalid(format!(
                    "Not a model id: {raw}\nSuggestion: For example higgsfield-ai/soul/v2/standard (see https://console.higgsfield.ai)"
                )));
            }
        }
        Some("list") => {
            limit(a)?;
        }
        Some("upload") => {
            if let Some(file) = a.pos.iter().find(|f| mime(f).is_none()) {
                return Err(invalid(format!(
                    "Higgsfield does not take {file}\nSuggestion: Upload .jpg, .jpeg, .png, .webp, .gif, .wav or .mp4 files"
                )));
            }
        }
        _ => (),
    }
    Ok(())
}
