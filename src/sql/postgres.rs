//! PostgreSQL's text protocol preserves the display scale of numeric values
//! and the server's rendering of ranges, intervals, enums and extension types.
use super::{
    Error, Result, failure,
    server::{buffer, date, number, timestamp},
};
use chrono::{DateTime, NaiveDateTime};
use serde_json::{Value, json};
use sqlx::{Column, Either, Executor, PgConnection, Row, TypeInfo, ValueRef, postgres::PgRow};
use std::future::poll_fn;

pub(super) async fn execute(
    db: &mut PgConnection,
    query: &str,
    readonly: bool,
    limit: usize,
) -> Result<(Vec<Value>, usize)> {
    if readonly {
        sqlx::raw_sql("BEGIN READ ONLY")
            .execute(&mut *db)
            .await
            .map_err(failure)?;
    }
    let result = async {
        if readonly {
            // Keep the server-side single-statement guarantee in addition to
            // the CLI policy. Parse on the same connection without executing.
            db.prepare(query).await?;
        }
        let mut stream = sqlx::raw_sql(query).fetch_many(&mut *db);
        let mut sets = Vec::new();
        let mut rows = Vec::new();
        while let Some(item) = poll_fn(|cx| stream.as_mut().poll_next(cx)).await {
            match item? {
                Either::Left(_) => sets.push(std::mem::take(&mut rows)),
                Either::Right(row) => rows.push(row),
            }
        }
        Ok::<_, sqlx::Error>(sets)
    }
    .await;
    if readonly {
        sqlx::raw_sql("ROLLBACK")
            .execute(&mut *db)
            .await
            .map_err(failure)?;
    }
    let mut sets = result.map_err(failure)?;
    // With multiple statements the outer list contains whole result sets.
    if sets.len() <= 1 {
        let rows = sets.pop().unwrap_or_default();
        let count = rows.len();
        Ok((
            rows.iter().take(limit).map(row).collect::<Result<_>>()?,
            count,
        ))
    } else {
        let count = sets.len();
        let mut out = Vec::new();
        for rows in sets.iter().take(limit) {
            out.push(Value::Array(rows.iter().map(row).collect::<Result<_>>()?));
        }
        Ok((out, count))
    }
}

fn row(r: &PgRow) -> Result<Value> {
    let mut obj = json!({});
    for (i, col) in r.columns().iter().enumerate() {
        let raw = r.try_get_raw(i).map_err(failure)?;
        if raw.is_null() {
            obj[col.name()] = Value::Null;
            continue;
        }
        let kind = col.type_info().name();
        let text = raw.as_str().map_err(|_| decode_error())?;
        obj[col.name()] = if let Some(inner) = kind.strip_suffix("[]") {
            // Explicit lower bounds such as [2:3]= are absent in JSON.
            let (_, body) = text.split_once('{').ok_or_else(decode_error)?;
            let mut chars = body.chars().peekable();
            let value = array(inner, &mut chars, 1)?;
            if chars.next().is_some() {
                return Err(decode_error());
            }
            value
        } else {
            scalar(kind, text)?
        };
    }
    Ok(obj)
}

fn decode_error() -> Error {
    Error("API_ERROR", "Database connection or decoding failed".into())
}

fn scalar(kind: &str, s: &str) -> Result<Value> {
    Ok(match kind {
        "BOOL" => Value::Bool(s == "t"),
        "INT2" | "INT4" | "OID" => Value::from(s.parse::<i64>().map_err(|_| decode_error())?),
        "FLOAT4" | "FLOAT8" => number(s.parse().map_err(|_| decode_error())?),
        "DATE" | "TIMESTAMP" | "TIMESTAMPTZ" if matches!(s, "infinity" | "-infinity") => {
            Value::Null
        }
        "DATE" => date(s.parse().map_err(|_| decode_error())?),
        "TIMESTAMP" => timestamp(
            NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S%.f")
                .map_err(|_| decode_error())?
                .and_utc(),
        ),
        "TIMESTAMPTZ" => timestamp(
            DateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S%.f%#z")
                .map_err(|_| decode_error())?
                .to_utc(),
        ),
        "JSON" | "JSONB" => serde_json::from_str(s).map_err(|_| decode_error())?,
        "BYTEA" => {
            let hex = s.strip_prefix("\\x").ok_or_else(decode_error)?;
            if !hex.len().is_multiple_of(2) || !hex.is_ascii() {
                return Err(decode_error());
            }
            let bytes = (0..hex.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).map_err(|_| decode_error()))
                .collect::<Result<_>>()?;
            buffer(bytes)
        }
        _ => s.into(),
    })
}

fn array(
    kind: &str,
    chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
    depth: usize,
) -> Result<Value> {
    // PostgreSQL supports up to six dimensions.
    if depth > 6 {
        return Err(decode_error());
    }
    let mut out = Vec::new();
    let delimiter = if kind == "BOX" { ';' } else { ',' };
    if chars.next_if_eq(&'}').is_some() {
        return Ok(Value::Array(out));
    }
    loop {
        let item = if chars.next_if_eq(&'{').is_some() {
            array(kind, chars, depth + 1)?
        } else {
            let quoted = chars.next_if_eq(&'"').is_some();
            let mut text = String::new();
            while let Some(&c) = chars.peek() {
                if !quoted && (c == delimiter || c == '}') {
                    break;
                }
                chars.next();
                if quoted && c == '"' {
                    break;
                }
                text.push(if c == '\\' {
                    chars.next().ok_or_else(decode_error)?
                } else {
                    c
                });
            }
            if !quoted && text == "NULL" {
                Value::Null
            } else {
                scalar(kind, &text)?
            }
        };
        out.push(item);
        match chars.next() {
            Some('}') => break,
            Some(c) if c == delimiter => (),
            _ => return Err(decode_error()),
        }
    }
    Ok(Value::Array(out))
}
