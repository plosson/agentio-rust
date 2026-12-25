//! SQLx returns typed values. The CLI exposes the JSON representation of
//! Bun's server drivers, which differs from both SQLite and serde defaults.
use super::*;
use chrono::{DateTime, NaiveDate, NaiveTime, SecondsFormat, Utc};
use sqlx::types::BigDecimal;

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

fn float(v: f32) -> Value {
    // Match the database's shortest decimal rendering of a single precision value.
    number(v.to_string().parse().unwrap_or(v as f64))
}

pub(super) fn mysql(r: &sqlx::mysql::MySqlRow, i: usize) -> Result<Value> {
    if r.try_get_raw(i).map_err(failure)?.is_null() {
        return Ok(Value::Null);
    }
    let kind = r.column(i).type_info().name();
    Ok(match kind {
        "DATE" => date(r.try_get(i).map_err(failure)?),
        "DATETIME" | "TIMESTAMP" => timestamp(r.try_get(i).map_err(failure)?),
        "TIME" => {
            let time = r
                .try_get::<sqlx::mysql::types::MySqlTime, _>(i)
                .map_err(failure)?
                .to_string();
            let digits = time.trim_start_matches('-');
            if digits.as_bytes().get(1) == Some(&b':') {
                Value::String(format!(
                    "{}0{digits}",
                    if time.starts_with('-') { "-" } else { "" }
                ))
            } else {
                Value::String(time)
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
        "DECIMAL" => r
            .try_get::<BigDecimal, _>(i)
            .map_err(failure)?
            .to_plain_string()
            .into(),
        "FLOAT" => float(r.try_get(i).map_err(failure)?),
        "DOUBLE" => number(r.try_get(i).map_err(failure)?),
        "JSON" => r.try_get::<Value, _>(i).map_err(failure)?,
        "BLOB" | "TINYBLOB" | "MEDIUMBLOB" | "LONGBLOB" | "BINARY" | "VARBINARY" | "BIT" => {
            buffer(r.try_get_unchecked::<Vec<u8>, _>(i).map_err(failure)?)
        }
        _ => common!(r, i, i64, u64, i32, u32, i16, u16, i8, u8, String, Value),
    })
}
