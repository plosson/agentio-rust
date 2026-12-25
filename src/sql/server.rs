//! SQLx returns typed values. The CLI exposes the JSON representation of
//! Bun's server drivers, which differs from both SQLite and serde defaults.
use super::*;
use chrono::{DateTime, NaiveDate, NaiveTime, SecondsFormat, Utc};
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
                    if std::any::TypeId::of::<DB>() == std::any::TypeId::of::<sqlx::Postgres>()
                        && index == "\"typtype\""
                        && source.to_string() == "unknown type code 109" => {}
                Err(error) => return Err(error),
            }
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

pub(super) fn buffer(bytes: Vec<u8>) -> Value {
    json!({"type":"Buffer","data":bytes})
}

pub(super) fn timestamp(t: DateTime<Utc>) -> Value {
    t.to_rfc3339_opts(SecondsFormat::Millis, true).into()
}

pub(super) fn date(d: NaiveDate) -> Value {
    timestamp(d.and_time(NaiveTime::MIN).and_utc())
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
        "DATE" => date(r.try_get(i).map_err(failure)?),
        "DATETIME" | "TIMESTAMP" => timestamp(r.try_get(i).map_err(failure)?),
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
        "JSON" => r.try_get::<Value, _>(i).map_err(failure)?,
        "BLOB" | "TINYBLOB" | "MEDIUMBLOB" | "LONGBLOB" | "BINARY" | "VARBINARY" | "GEOMETRY" => {
            buffer(r.try_get_unchecked::<Vec<u8>, _>(i).map_err(failure)?)
        }
        _ => common!(r, i, i64, u64, i32, u32, i16, u16, i8, u8, String, Value),
    })
}
