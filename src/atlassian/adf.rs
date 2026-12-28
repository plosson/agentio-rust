//! Shared plain-text rendering of Atlassian Document Format.
use super::*;
use serde_json::value::RawValue;
use std::collections::HashMap;

fn literal(kind: &str, value: &Value) -> Result<Option<String>> {
    match kind {
        "text" if js_truthy(value) => {
            check_interpolation(value)?;
            Ok(Some(js_label(value)))
        }
        "hardBreak" => Ok(Some("\n".into())),
        _ => Ok(None),
    }
}

pub(super) fn render(doc: &Value) -> Result<String> {
    let mut out = String::new();
    let mut pending = Vec::new();
    for (i, block) in items(doc, "content").iter().enumerate() {
        if i > 0 {
            out.push_str("\n\n");
        }
        pending.push(block);
        while let Some(node) = pending.pop() {
            if let Some(s) = literal(text(node, "type"), &node["text"])? {
                out.push_str(&s);
            } else {
                pending.extend(items(node, "content").iter().rev());
            }
        }
    }
    Ok(out)
}

type Object<'a> = HashMap<String, &'a RawValue>;

// ADF may contain very deeply nested marks, extension attributes or
// containers. RawValue validates skipped fields without constructing a
// recursive Value. Only descend into content, never into formatting data.
fn flatten(raw: &RawValue) -> Option<Value> {
    let doc: Object = serde_json::from_str(raw.get()).ok()?;
    let Some(content) = doc.get("content") else {
        return Some(json!({}));
    };
    if !content.get().starts_with('[') {
        // Jira rejects a truthy non-array; Confluence renders it as empty.
        return Some(json!({"content":parse_bounded(content.get().as_bytes()).ok()?}));
    }
    let blocks: Vec<&RawValue> = serde_json::from_str(content.get()).ok()?;
    let mut out = String::new();
    let mut pending = Vec::new();
    // Bound the cumulative cost of rescanning nested raw slices.
    let mut budget = 256 * 1024 * 1024usize;
    for (i, block) in blocks.into_iter().enumerate() {
        if i > 0 {
            out.push_str("\n\n");
        }
        pending.push(block);
        while let Some(node) = pending.pop() {
            if !node.get().starts_with('{') {
                continue;
            }
            budget = budget.checked_sub(node.get().len())?;
            let fields: Object = serde_json::from_str(node.get()).ok()?;
            let kind = fields
                .get("type")
                .and_then(|v| serde_json::from_str::<String>(v.get()).ok());
            let value = match (kind.as_deref(), fields.get("text")) {
                (Some("text"), Some(v)) => parse_bounded(v.get().as_bytes()).ok()?,
                _ => Value::Null,
            };
            // Keep a non-convertible text node for the caller. Jira reports
            // the conversion error and Confluence falls back to the original body.
            let Ok(literal) = literal(kind.as_deref().unwrap_or_default(), &value) else {
                return Some(json!({"content":[{"type":"text","text":value}]}));
            };
            if let Some(s) = literal {
                out.push_str(&s);
            } else if let Some(children) =
                fields.get("content").filter(|c| c.get().starts_with('['))
            {
                let rows: Vec<&RawValue> = serde_json::from_str(children.get()).ok()?;
                pending.extend(rows.into_iter().rev());
            }
        }
    }
    Some(json!({"content":[{"type":"text","text":out}]}))
}

pub(super) fn parse(raw: &str) -> Option<String> {
    let doc = parse_bounded(raw.as_bytes())
        .ok()
        .or_else(|| flatten(serde_json::from_str(raw).ok()?))?;
    render(&doc).ok()
}

// Replace only the document at a known Jira response path. Keep custom
// fields, pagination tokens, and nulls intact, failing on unreadable data
// outside the document instead of silently dropping a requested field.
fn recover(raw: &RawValue, path: &[&str]) -> Option<Value> {
    let Some((key, rest)) = path.split_first() else {
        return parse_bounded(raw.get().as_bytes())
            .ok()
            .or_else(|| flatten(raw));
    };
    if *key == "[]" && raw.get().starts_with('[') {
        let rows: Vec<&RawValue> = serde_json::from_str(raw.get()).ok()?;
        return rows
            .into_iter()
            .map(|row| recover(row, rest))
            .collect::<Option<Vec<_>>>()
            .map(Value::Array);
    }
    if *key == "[]" || !raw.get().starts_with('{') {
        return parse_bounded(raw.get().as_bytes()).ok();
    }
    let fields: indexmap::IndexMap<String, &RawValue> = serde_json::from_str(raw.get()).ok()?;
    let mut out = json!({});
    for (name, value) in fields {
        out[&name] = if name == *key {
            recover(value, rest)?
        } else {
            parse_bounded(value.get().as_bytes()).ok()?
        };
    }
    Some(out)
}

pub(super) fn jira_response(path: &str, raw: &str) -> serde_json::Result<Value> {
    parse_bounded(raw.as_bytes()).or_else(|e| {
        let path = path.split('?').next().unwrap_or_default();
        let fields: &[&str] = match path {
            "/search/jql" => &["issues", "[]", "fields", "description"],
            p if p.starts_with("/issue/") && p.ends_with("/comment") => &["comments", "[]", "body"],
            p if p.starts_with("/issue/") => &["fields", "description"],
            _ => return Err(e),
        };
        serde_json::from_str(raw)
            .ok()
            .and_then(|value| recover(value, fields))
            .ok_or(e)
    })
}

#[test]
fn nested_formatting_does_not_change_content_or_custom_fields() {
    let doc = r#"{"content":[{"attrs":{"text":"hidden","size":1e400},"type":"text","text":"visible"},null]}"#;
    let issue = format!(r#"{{"fields":{{"description":{doc},"custom":{{"body":1}}}}}}"#);
    let response = jira_response("/issue/ABC?fields=description,custom", &issue).unwrap();
    assert_eq!(
        render(&response["fields"]["description"]).unwrap(),
        "visible\n\n"
    );
    assert_eq!(response["fields"]["custom"], json!({"body":1}));
    assert!(jira_response("/issue/ABC", &issue.replace(":1}", ":1e400}")).is_err());
    assert!(jira_response("/issue/ABC", &format!("{issue}x")).is_err());
    assert!(parse(&format!("{doc}x")).is_none());
}

#[test]
fn invalid_nested_content_retains_each_services_validation() {
    let raw = r#"{"content":true,"marks":1e400}"#;
    assert_eq!(parse(raw).unwrap(), "");
    let issue = format!(r#"{{"fields":{{"description":{raw}}}}}"#);
    let data = jira_response("/issue/ABC", &issue).unwrap();
    assert_eq!(data["fields"]["description"]["content"], true);
}

#[test]
fn nested_formatting_preserves_invalid_text_errors() {
    let doc = r#"{"content":[{"type":"text","text":{"toString":null},"attrs":1e400}]}"#;
    let issue = format!(r#"{{"fields":{{"description":{doc}}}}}"#);
    let response = jira_response("/issue/ABC", &issue).unwrap();
    let err = render(&response["fields"]["description"]).unwrap_err();
    assert_eq!(err.1, "No default value");
    assert!(parse(doc).is_none());
}
