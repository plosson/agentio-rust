//! SQLx returns typed values. The CLI exposes the JSON representation of
//! Bun's server drivers, which differs from both SQLite and serde defaults.
use super::*;
use chrono::{NaiveDate, NaiveDateTime, SecondsFormat};
use sqlx::{AssertSqlSafe, Either, Executor, SqlSafeStr};
use std::future::poll_fn;

pub(super) async fn execute<DB: sqlx::Database>(
    db: &mut DB::Connection,
    begin: &'static str,
    row: fn(&DB::Row) -> Result<Value>,
    query: &str,
    readonly: bool,
    limit: usize,
) -> Result<(Vec<Value>, usize)>
where
    for<'c> &'c mut DB::Connection: Executor<'c, Database = DB>,
{
    if readonly {
        sqlx::raw_sql(begin)
            .execute(&mut *db)
            .await
            .map_err(failure)?;
    }
    // The entire statement is the user's SQL. No values are interpolated
    // by the CLI. Keep the read-only policy and server transaction in force.
    // A MySQL CALL can return multiple sets even without a semicolon.
    // PostgreSQL returns one set for a single parsed statement.
    let postgres = std::any::TypeId::of::<DB>() == std::any::TypeId::of::<sqlx::Postgres>();
    let single_set =
        postgres && (readonly || !query.trim_end().trim_end_matches(';').contains(';'));
    let query = AssertSqlSafe(query).into_sql_str();
    let result = async {
        if readonly {
            // Keep the server-side single-statement guarantee in addition to
            // the CLI policy. Parse on the same connection without executing.
            match db.prepare(query.clone()).await {
                Ok(_) => {}
                // SQLx 0.9.1 resolves pg_type after ParseComplete. Its
                // typtype enum omits 'm' (multirange). We only need the
                // successful parse here and decode the text rows ourselves.
                Err(sqlx::Error::ColumnDecode { index, source })
                    if postgres
                        && index == "\"typtype\""
                        && source.to_string() == "unknown type code 109" => {}
                Err(error) => return Err(failure(error)),
            }
        }
        let mut stream = sqlx::raw_sql(query).fetch_many(&mut *db);
        let mut sets = Vec::new();
        let mut rows = Vec::new();
        let mut set_count = 0;
        let mut row_count = 0;
        // Bun decodes before applying --limit. Even a discarded row can
        // fail, so keep reading and decoding after the displayed prefix.
        while let Some(item) = poll_fn(|cx| stream.as_mut().poll_next(cx)).await {
            match item.map_err(failure)? {
                Either::Left(_) => {
                    if set_count < limit {
                        sets.push(Value::Array(std::mem::take(&mut rows)));
                    }
                    set_count += 1;
                }
                Either::Right(raw) => {
                    let value = row(&raw)?;
                    if set_count < limit && (!single_set || row_count < limit) {
                        rows.push(value);
                    }
                    row_count += 1;
                }
            }
        }
        // Multiple statements count whole result sets towards the limit.
        if set_count == 1
            && let Some(Value::Array(mut rows)) = sets.pop()
        {
            rows.truncate(limit);
            Ok((rows, row_count))
        } else {
            Ok((sets, set_count))
        }
    }
    .await;
    if readonly {
        sqlx::raw_sql("ROLLBACK")
            .execute(&mut *db)
            .await
            .map_err(failure)?;
    }
    result
}

pub(super) fn buffer(bytes: Vec<u8>) -> Value {
    json!({"type":"Buffer","data":bytes})
}

// Database JSON can exceed serde_json's default depth of 127. Only retry
// the deeper decoder after checking a bound for parsing, rendering and Drop.
// RawValue validates the entire document without recursively building it.
pub(super) fn json_column(text: &str) -> serde_json::Result<Value> {
    parse_output(text, |bytes| {
        let error = match serde_json::from_slice(bytes) {
            Err(e) if e.to_string().starts_with("recursion limit exceeded") => e,
            other => return other,
        };
        let raw: &serde_json::value::RawValue = serde_json::from_slice(bytes)?;
        let mut depth = 0usize;
        let mut string = false;
        let mut chars = raw.get().bytes();
        while let Some(c) = chars.next() {
            match c {
                b'\\' if string => {
                    chars.next();
                }
                b'"' => string = !string,
                b'[' | b'{' if !string => {
                    depth += 1;
                    if depth > 512 {
                        return Err(error);
                    }
                }
                b']' | b'}' if !string => depth -= 1,
                _ => {}
            }
        }
        let mut decoder = serde_json::Deserializer::from_str(raw.get());
        decoder.disable_recursion_limit();
        decoder.into_iter::<Value>().next().ok_or(error)?
    })
}

// Legacy MySQL tables may contain zero or incomplete dates even when
// the current connection uses strict SQL mode. Bun serializes invalid
// dates as null, preserving the row and its other columns.
fn mysql_date(text: &str) -> Value {
    let date = if text.contains(' ') {
        NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S%.f").ok()
    } else {
        text.parse::<NaiveDate>()
            .ok()
            .and_then(|d| d.and_hms_opt(0, 0, 0))
    };
    date.map_or(Value::Null, |v| {
        v.and_utc()
            .to_rfc3339_opts(SecondsFormat::Millis, true)
            .into()
    })
}

pub(super) fn number(v: f64) -> Value {
    if !v.is_finite() {
        Value::Null
    } else if v.fract() == 0. && v.abs() <= 9_007_199_254_740_991. {
        (v as i64).into()
    } else if v.fract() == 0. && v.abs() < 1e21 {
        serde_json::from_str(&v.to_string()).unwrap_or_else(|_| v.into())
    } else {
        v.into()
    }
}

pub(super) fn mysql(r: &sqlx::mysql::MySqlRow) -> Result<Value> {
    let mut obj = json!({});
    for (i, col) in r.columns().iter().enumerate() {
        obj.as_object_mut().unwrap().shift_remove(col.name());
        obj[col.name()] = mysql_value(r, i)?;
    }
    Ok(obj)
}

fn mysql_value(r: &sqlx::mysql::MySqlRow, i: usize) -> Result<Value> {
    if r.try_get_raw(i).map_err(failure)?.is_null() {
        return Ok(Value::Null);
    }
    let kind = r.column(i).type_info().name();
    Ok(match kind {
        "DATE" | "DATETIME" | "TIMESTAMP" => {
            mysql_date(r.try_get_unchecked::<&str, _>(i).map_err(failure)?)
        }
        // Text protocol preserves display precision, including trailing zeros.
        "TIME" | "DECIMAL" => r.try_get_unchecked::<String, _>(i).map_err(failure)?.into(),
        "YEAR" => r.try_get_unchecked::<u16, _>(i).map_err(failure)?.into(),
        "BIT" => {
            let bytes = r.try_get_unchecked::<Vec<u8>, _>(i).map_err(failure)?;
            // SQLx exposes BIT width only in serialized column metadata.
            let metadata = serde_json::to_value(r.column(i).type_info()).ok();
            if metadata
                .as_ref()
                .and_then(|v| v.get("max_size"))
                .and_then(Value::as_u64)
                == Some(1)
            {
                Value::Bool(bytes.first() == Some(&1))
            } else {
                buffer(bytes)
            }
        }
        // Bun returns BIGINT as a number only within the corresponding 32-bit range.
        "BIGINT" => {
            let value = r.try_get::<i64, _>(i).map_err(failure)?;
            if i32::try_from(value).is_ok() {
                value.into()
            } else {
                value.to_string().into()
            }
        }
        "BIGINT UNSIGNED" => {
            let value = r.try_get::<u64, _>(i).map_err(failure)?;
            if u32::try_from(value).is_ok() {
                value.into()
            } else {
                value.to_string().into()
            }
        }
        "FLOAT" | "DOUBLE" => number(r.try_get_unchecked(i).map_err(failure)?),
        "JSON" => json_column(r.try_get_unchecked::<&str, _>(i).map_err(failure)?)
            .map_err(|_| Error("API_ERROR", "Database connection or decoding failed".into()))?,
        "BLOB" | "TINYBLOB" | "MEDIUMBLOB" | "LONGBLOB" | "BINARY" | "VARBINARY" | "GEOMETRY" => {
            buffer(r.try_get_unchecked::<Vec<u8>, _>(i).map_err(failure)?)
        }
        _ => common!(r, i, i64, u64, i32, u32, i16, u16, i8, u8, String, Value),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nested_json_column() {
        let quoted = serde_json::to_string(&r#"["\"#.repeat(600)).unwrap();
        let doc = |depth: usize| {
            format!(
                "{}[{quoted},1e400]{}",
                r#"{"next":"#.repeat(depth),
                "}".repeat(depth)
            )
        };
        let v = json_column(&doc(511)).unwrap();
        assert!(js_json(&v, true).contains("null"));
        assert!(json_column(&doc(512)).is_err());
        assert!(json_column(&(doc(130) + " false")).is_err());
        assert!(json_column(&("[".repeat(150) + "bad" + &"]".repeat(150))).is_err());
    }
}
