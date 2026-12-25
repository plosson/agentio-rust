use super::*;
use chrono::{DateTime, SecondsFormat};

pub(super) fn group<'a>(input: &'a str, label: &str) -> Result<&'a str> {
    let s = input.trim_matches(js_space);
    if s.is_empty()
        || !s
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(invalid(format!(
            "{label} must be letters, digits, - and _ only, not \"{input}\"\nSuggestion: For example: --group famille"
        )));
    }
    Ok(s)
}
pub(super) fn count(a: &Args, key: &str, default: usize, max: usize) -> Result<usize> {
    let Some(input) = a.get(key) else {
        return Ok(default);
    };
    let digits = input.trim_matches(js_space);
    digits
        .parse::<usize>()
        .ok()
        .filter(|n| digits.bytes().all(|b| b.is_ascii_digit()) && (1..=max).contains(n))
        .ok_or_else(|| {
            invalid(format!(
                "--{key} must be a whole number from 1 to {max}, not \"{input}\""
            ))
        })
}
fn timestamp(input: &str) -> Result<String> {
    dates::date_millis(input)
        .and_then(DateTime::from_timestamp_millis)
        .map(|t| t.to_rfc3339_opts(SecondsFormat::Millis, true))
        .ok_or_else(|| invalid(format!(
            "--time must be a date or an ISO 8601 time, not \"{input}\"\nSuggestion: For example: --time 2026-03-14 or --time 2026-03-14T09:30:00Z"
        )))
}
fn normalize(a: &mut Args, key: &str) -> Result<()> {
    let Some(input) = a.get(key) else {
        return Ok(());
    };
    let value = match key {
        "url" => url::Url::parse(input.trim_matches(js_space))
            .ok()
            .filter(|url| matches!(url.scheme(), "http" | "https"))
            .ok_or_else(|| {
                invalid(format!(
                    "--url must be an http or https link, not \"{input}\""
                ))
            })?
            .to_string(),
        "time" => timestamp(input)?,
        _ if input.trim_matches(js_space).is_empty() => {
            return Err(invalid(format!("--{key} cannot be empty")));
        }
        _ => input.trim_matches(js_space).to_owned(),
    };
    a.flags.insert(key.into(), vec![value]);
    Ok(())
}
pub fn prepare(a: &mut Args) -> Result<()> {
    let op = a.path[1..].join(" ");
    match op.as_str() {
        "profile add" => {
            if let Some(name) = a.pos.first() {
                if let Some(other) = a.get("profile").filter(|other| *other != name) {
                    return Err(invalid(format!(
                        "Two profile names given: \"{name}\" and --profile \"{other}\""
                    )));
                }
                a.flags.insert("profile".into(), vec![name.clone()]);
            }
        }
        "add" => {
            for key in ["ref", "url", "name", "time"] {
                normalize(a, key)?
            }
        }
        "forget" => {
            normalize(a, "ref")?;
            count(a, "scan", 1000, 10000)?;
        }
        "search" | "entity" | "episodes" => {
            if op != "episodes" && a.arg(0)?.trim_matches(js_space).is_empty() {
                return Err(invalid(if op == "search" {
                    "A search query is required"
                } else {
                    "An entity name is required"
                }));
            }
            count(a, "limit", 20, if op == "episodes" { 10000 } else { 200 })?;
            count(a, "scan", 1000, 10000)?;
            normalize(a, "ref")?;
        }
        _ => (),
    }
    Ok(())
}
