use super::*;
mod directory;
mod history;
use chrono::{DateTime, Utc};
use decode::iso;
use std::collections::{HashMap, HashSet};
mod attachments;
use attachments::file;
fn date(raw: &str, end: bool) -> Result<i64> {
    let date = dates::option(raw, if end { "--until" } else { "--since" })?;
    let raw = raw.trim_matches(js_space);
    let bare = raw.len() == 10
        && raw.bytes().enumerate().all(|(i, b)| {
            if i == 4 || i == 7 {
                b == b'-'
            } else {
                b.is_ascii_digit()
            }
        });
    if end && bare {
        Ok(date + 86_399_999)
    } else {
        Ok(date)
    }
}
pub(super) fn run(ctx: &Context, api: &Api) -> Result<()> {
    let a = ctx.args;
    if ctx.op() == "download" {
        return attachments::download(api, a);
    }
    let data = history::collect(api, a).map_err(|Error(code, msg)| {
        Error(
            match code {
                "SLACK_GONE" => "NOT_FOUND",
                "SLACK_NOT_MEMBER" | "SLACK_SCOPE" => "PERMISSION_DENIED",
                _ => code,
            },
            msg,
        )
    })?;
    if ctx.op() == "attachments" {
        if attachments::export(api, a, &data)? {
            return Err(Error("PARTIAL_FAILURE", String::new()));
        }
        return Ok(());
    }
    if a.has("json") {
        println!("{}", MessageJson(&data));
        return Ok(());
    }
    println!("{}", render(&data));
    Ok(())
}
// Standalone replies sort together by their older parent's timestamp.
// Text needs just one heading and attachments never include older files.
fn older_threads(messages: &mut [Value]) -> impl Iterator<Item = &mut [Value]> {
    messages
        .chunk_by_mut(|left, right| left["parent"]["ts"] == right["parent"]["ts"])
        .filter(|group| group[0]["parent"].is_object())
}

// Stream the three object levels assembled by history::collect. Their
// field names and order are fixed by the CLI. Provider values (including
// nested replies and attachments) still use the regular JS serializer.
struct MessageJson<'a>(&'a Value);

impl std::fmt::Display for MessageJson<'_> {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        fn object(
            out: &mut std::fmt::Formatter<'_>,
            row: &Value,
            depth: usize,
            parent: Option<&str>,
        ) -> std::fmt::Result {
            out.write_str("{")?;
            for (i, (key, value)) in row.as_object().unwrap().iter().enumerate() {
                if i != 0 {
                    out.write_str(",")?;
                }
                write!(out, "\n{:width$}\"{key}\": ", "", width = 2 * depth + 2)?;
                if key == "parent"
                    && let Some(encoded) = parent
                {
                    out.write_str(encoded)?;
                } else if matches!(key.as_str(), "conversations" | "messages") {
                    let rows = value.as_array().unwrap();
                    out.write_str("[")?;
                    // Cache only the current thread. Equal timestamps in
                    // different conversations can name different parents.
                    let mut cached = None;
                    for (n, item) in rows.iter().enumerate() {
                        if n != 0 {
                            out.write_str(",")?;
                        }
                        write!(out, "\n{:width$}", "", width = 2 * depth + 4)?;
                        if item["parent"].is_object()
                            && (n == 0 || item["parent"]["ts"] != rows[n - 1]["parent"]["ts"])
                        {
                            cached = Some(js_json_at(&item["parent"], depth + 3));
                        }
                        object(out, item, depth + 2, cached.as_deref())?;
                    }
                    if !rows.is_empty() {
                        write!(out, "\n{:width$}", "", width = 2 * depth + 2)?;
                    }
                    out.write_str("]")?;
                } else {
                    out.write_str(&js_json_at(value, depth + 1))?;
                }
            }
            write!(out, "\n{:width$}}}", "", width = 2 * depth)
        }
        object(out, self.0, 0, None)
    }
}

fn count(c: &Value) -> usize {
    items(c, "messages")
        .iter()
        .map(|m| 1 + items(m, "replies").len())
        .sum()
}
fn plural(n: usize, word: &str) -> String {
    let suffix = if n == 1 {
        word.into()
    } else if word == "reply" {
        "replies".into()
    } else {
        format!("{word}s")
    };
    format!("{n} {suffix}")
}
fn timestamp(m: &Value) -> Option<DateTime<Utc>> {
    decode::timestamp(m.get("ts")?)
}
fn when(m: &Value) -> String {
    timestamp(m)
        .map(|d| dates::local_instant(d).format("%m-%d %H:%M").to_string())
        .unwrap_or_default()
}
fn body(m: &Value, indent: usize) -> String {
    std::iter::once(text(m, "text").to_owned())
        .chain(
            items(m, "files")
                .iter()
                .map(|f| format!("[file: {}]", js_field(f, "name"))),
        )
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .replace('\n', &format!("\n{}", " ".repeat(indent)))
}
fn preview(parent: &Value) -> String {
    let Some(t) = parent["text"].as_str() else {
        return "(no longer available)".into();
    };
    let words = t
        .split(js_space)
        .filter(|word| !word.is_empty())
        .take(7)
        .collect::<Vec<_>>();
    if words.is_empty() {
        let files = body(&json!({"files":parent["files"]}), 0);
        return if files.is_empty() {
            "(no text)".into()
        } else {
            files
        };
    }
    format!(
        r#""{}{}""#,
        words[..words.len().min(6)].join(" "),
        if words.len() > 6 { " …" } else { "" }
    )
}
fn render(data: &Value) -> String {
    let rows = items(data, "conversations");
    let top = rows
        .iter()
        .flat_map(|c| items(c, "messages"))
        .filter(|m| m["parent"].is_null())
        .count();
    let replies = rows.iter().map(count).sum::<usize>() - top;
    let mut lines = vec![format!(
        "Slack messages {} → {}: {}, {}, {}",
        &text(data, "since")[..10],
        &text(data, "until")[..10],
        plural(rows.len(), "conversation"),
        plural(top, "message"),
        plural(replies, "reply")
    )];
    for c in rows {
        let prefix = match text(c, "type") {
            "dm" => "@",
            "group" => "",
            _ => "#",
        };
        lines.push(format!(
            "\n{prefix}{}  ({})",
            js_field_ref(c, "name"),
            plural(count(c), "message")
        ));
        let mut thread = "";
        for m in items(c, "messages") {
            let p = &m["parent"];
            let replies = if p.is_object() {
                if thread != text(p, "ts") {
                    thread = text(p, "ts");
                    lines.push(format!(
                        "{}  thread by {}: {}",
                        when(p),
                        p.get("userName")
                            .map(js_label)
                            .unwrap_or_else(|| "unknown".into()),
                        preview(p)
                    ));
                }
                std::slice::from_ref(m)
            } else {
                lines.push(format!(
                    "{}  {}: {}",
                    when(m),
                    js_field_ref(m, "userName"),
                    body(m, 13)
                ));
                items(m, "replies")
            };
            for r in replies {
                lines.push(format!(
                    "  ↳ {}  {}: {}",
                    when(r),
                    js_field_ref(r, "userName"),
                    body(r, 17)
                ))
            }
        }
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests;
