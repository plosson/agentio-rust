use super::*;
mod directory;
mod history;
use chrono::{DateTime, SecondsFormat, Utc};
use std::collections::{HashMap, HashSet};
mod attachments;
use attachments::file;
fn date(raw: &str, end: bool) -> Result<DateTime<Utc>> {
    let original = raw;
    let raw = raw.trim();
    let s = if raw.len() == 10 {
        format!("{raw}T{}Z", if end { "23:59:59.999" } else { "00:00:00" })
    } else {
        raw.into()
    };
    DateTime::parse_from_rfc3339(&s)
        .map(|d| d.to_utc())
        .map_err(|_| {
            invalid(format!(
                "Invalid {} date: {original}\nSuggestion: Use YYYY-MM-DD or an ISO 8601 timestamp",
                if end { "--until" } else { "--since" }
            ))
        })
}
fn iso(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Millis, true)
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
fn when(m: &Value) -> String {
    DateTime::from_timestamp_millis(
        (text(m, "ts").parse::<f64>().unwrap_or_default() * 1000.) as i64,
    )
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
