use super::*;
mod directory;
mod history;
use chrono::{DateTime, SecondsFormat, Utc};
use std::collections::{HashMap, HashSet};
mod attachments;
use attachments::file;
fn date(raw: &str, end: bool) -> Result<DateTime<Utc>> {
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
        Ok(date + chrono::Duration::milliseconds(86_399_999))
    } else {
        Ok(date)
    }
}
fn iso(t: DateTime<Utc>) -> String {
    use chrono::Datelike;
    if (0..=9999).contains(&t.year()) {
        t.to_rfc3339_opts(SecondsFormat::Millis, true)
    } else {
        format!("{:+07}{}", t.year(), t.format("-%m-%dT%H:%M:%S%.3fZ"))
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
        println!("{data:#}");
        return Ok(());
    }
    println!("{}", render(&data));
    Ok(())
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
    let seconds = match m.get("ts")? {
        Value::Null => 0.,
        Value::String(s) if s.trim_matches(js_space).is_empty() => 0.,
        Value::String(s) => numeric_option(s)?,
        value => value.as_f64()?,
    };
    let ms = seconds * 1000.;
    if !ms.is_finite() || ms.abs() > 8.64e15 {
        return None;
    }
    DateTime::from_timestamp_millis(ms as i64)
}
fn when(m: &Value) -> String {
    timestamp(m)
        .map(|d| {
            d.with_timezone(&chrono::Local)
                .format("%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_default()
}
fn body(m: &Value, indent: usize) -> String {
    std::iter::once(text(m, "text").to_owned())
        .chain(
            items(m, "files")
                .iter()
                .map(|f| format!("[file: {}]", text(f, "name"))),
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
    let words = t.split_whitespace().take(7).collect::<Vec<_>>();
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
            text(c, "name"),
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
                        p["userName"].as_str().unwrap_or("unknown"),
                        preview(p)
                    ));
                }
                std::slice::from_ref(m)
            } else {
                lines.push(format!(
                    "{}  {}: {}",
                    when(m),
                    text(m, "userName"),
                    body(m, 13)
                ));
                items(m, "replies")
            };
            for r in replies {
                lines.push(format!(
                    "  ↳ {}  {}: {}",
                    when(r),
                    text(r, "userName"),
                    body(r, 17)
                ))
            }
        }
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests;
