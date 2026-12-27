//! Read-only document views. Skip unselected tab bodies, and keep the
//! original JSON available for a complete structure export.
use super::*;
use crate::services::fields::Shape::{Keep, Object as Properties};
use serde_json::value::RawValue;
type Raw<'a> = &'a RawValue;
type Object<'a> = indexmap::IndexMap<String, Raw<'a>>;

fn invalid_document() -> Error {
    Error(
        "API_ERROR",
        "Could not decode the Google document structure".into(),
    )
}

// RawValue validates nested fields without recursively building them.
// Bound cumulative scans of overlapping slices, including indentation.
struct Budget(usize);
impl Budget {
    fn new() -> Self {
        Self(256 * 1024 * 1024)
    }
    fn charge(&mut self, size: usize) -> Result<()> {
        self.0 = self.0.checked_sub(size).ok_or_else(invalid_document)?;
        Ok(())
    }
    fn read<'a, T: serde::Deserialize<'a>>(&mut self, raw: &'a str) -> Result<T> {
        self.charge(raw.len())?;
        serde_json::from_str(raw).map_err(|_| invalid_document())
    }
}

struct Tab {
    depth: usize,
    id: String,
    title: String,
}

fn label(value: &Value) -> String {
    if value.is_null() {
        String::new()
    } else {
        js_label(value)
    }
}

enum Lookup<'a> {
    Missing,
    Found(Option<Raw<'a>>),
}

// Stop at the first matching ID. A malformed later sibling must not
// invalidate the selected tab.
fn walk<'a>(source: &'a str, find: Option<&str>, tabs: &mut Vec<Tab>) -> Result<Lookup<'a>> {
    let mut budget = Budget::new();
    let raw: Raw = budget.read(source)?;
    if raw.get() == "null" {
        return Err(js_missing_object(Some(&Value::Null), "document.tabs"));
    }
    if !raw.get().starts_with('{') {
        return Ok(Lookup::Missing);
    }
    let doc: Object = budget.read(raw.get())?;
    let Some(&root) = doc.get("tabs") else {
        return Ok(Lookup::Missing);
    };
    let mut malformed_list = false;
    let mut pending = vec![(root, 0usize, true)];
    while let Some((raw, depth, collection)) = pending.pop() {
        let s = raw.get();
        if collection {
            if s == "null" {
                continue;
            }
            // findTab can iterate a string without finding an ID. Only
            // flattenTabs (needed for a missing ID hint) then rejects it.
            if find.is_some() && s.starts_with('"') {
                malformed_list = true;
                continue;
            }
            if !s.starts_with('[') {
                let reason = if find.is_none() {
                    BAD_TABS.to_owned()
                } else if s.starts_with('{') {
                    "{} is not iterable".into()
                } else {
                    format!("{s} is not iterable")
                };
                return Err(Error("UNKNOWN_ERROR", reason));
            }
            let rows: Vec<Raw> = budget.read(s)?;
            pending.extend(rows.into_iter().rev().map(|row| (row, depth, false)));
            continue;
        }
        if s == "null" {
            return Err(js_missing_object(Some(&Value::Null), "tab.tabProperties"));
        }
        let fields: Object = if s.starts_with('{') {
            budget.read(s)?
        } else {
            Object::new()
        };
        let props = if let Some(p) = fields.get("tabProperties") {
            Properties(&[("tabId", Keep), ("title", Keep)])
                .read(p.get())
                .map_err(|_| invalid_document())?
        } else {
            Value::Null
        };
        if find.is_some_and(|id| props["tabId"] == id) {
            return Ok(Lookup::Found(fields.get("documentTab").copied()));
        }
        budget.charge(depth * 2)?;
        tabs.push(Tab {
            depth,
            id: label(&props["tabId"]),
            title: label(&props["title"]),
        });
        if let Some(&children) = fields.get("childTabs") {
            pending.push((children, depth + 1, true));
        }
    }
    if malformed_list {
        return Err(Error("UNKNOWN_ERROR", BAD_TABS.into()));
    }
    Ok(Lookup::Missing)
}

pub(super) fn list(source: &str) -> Result<()> {
    let mut tabs = Vec::new();
    walk(source, None, &mut tabs)?;
    if tabs.is_empty() {
        println!("No tabs found (document has a single untitled tab)");
    } else {
        println!("Tabs ({})\n", tabs.len());
    }
    for tab in tabs {
        println!("{}{}\t{}", "  ".repeat(tab.depth), tab.id, tab.title);
    }
    Ok(())
}

pub(super) fn get(source: &str, id: Option<&str>) -> Result<String> {
    let Some(id) = id else { return pretty(source) };
    let mut tabs = Vec::new();
    match walk(source, Some(id), &mut tabs)? {
        Lookup::Found(Some(body)) => pretty(body.get()),
        Lookup::Found(None) => Ok("undefined".into()),
        Lookup::Missing => {
            let hint = if tabs.is_empty() {
                "Run: agentio gdocs tabs <doc-id-or-url>".into()
            } else {
                let names = tabs
                    .iter()
                    .map(|t| format!("{} ({})", t.id, t.title))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("Available tabs: {names}")
            };
            Err(Error(
                "NOT_FOUND",
                format!("Tab not found: {id}\nSuggestion: {hint}"),
            ))
        }
    }
}

// Use the shared serializer for ordinary documents. Beyond its nesting
// limit, walk raw containers with an explicit stack instead of quoting the
// whole tree as a string. Match JS key ordering and number conversion.
fn pretty(source: &str) -> Result<String> {
    if let Ok(value) = json_for_output(source) {
        return Ok(js_json(&value, true));
    }
    enum Step<'a> {
        Value(Raw<'a>, Option<String>, bool),
        Close(char),
    }
    let mut budget = Budget::new();
    let mut pending = vec![Step::Value(budget.read(source)?, None, true)];
    let mut depth = 0usize;
    let mut out = String::new();
    while let Some(step) = pending.pop() {
        let (value, key, first) = match step {
            Step::Value(value, key, first) => (value, key, first),
            Step::Close(c) => {
                depth -= 1;
                budget.charge(depth * 2)?;
                out.push('\n');
                out.push_str(&"  ".repeat(depth));
                out.push(c);
                continue;
            }
        };
        if !first {
            out.push(',');
        }
        if depth > 0 {
            budget.charge(depth * 2)?;
            out.push('\n');
            out.push_str(&"  ".repeat(depth));
        }
        if let Some(k) = key {
            out.push_str(&serde_json::to_string(&k).unwrap());
            out.push_str(": ");
        }
        let s = value.get();
        if s.starts_with('{') {
            let mut fields: Object = budget.read(s)?;
            if fields.is_empty() {
                out.push_str("{}");
                continue;
            }
            fields.sort_by_cached_key(|key, _| js_index(key));
            out.push('{');
            pending.push(Step::Close('}'));
            pending.extend(
                fields
                    .into_iter()
                    .enumerate()
                    .rev()
                    .map(|(i, (key, v))| Step::Value(v, Some(key), i == 0)),
            );
        } else if s.starts_with('[') {
            let rows: Vec<Raw> = budget.read(s)?;
            if rows.is_empty() {
                out.push_str("[]");
                continue;
            }
            out.push('[');
            pending.push(Step::Close(']'));
            pending.extend(
                rows.into_iter()
                    .enumerate()
                    .rev()
                    .map(|(i, v)| Step::Value(v, None, i == 0)),
            );
        } else {
            let scalar = json_for_output(s).map_err(|_| invalid_document())?;
            out.push_str(&js_json(&scalar, false));
            continue;
        }
        depth += 1;
    }
    Ok(out)
}
