//! SQLx returns typed values. The CLI exposes the JSON representation of
//! Bun's server drivers, which differs from both SQLite and serde defaults.
use super::*;
use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, SecondsFormat, Utc};
use sqlx::{
    Decode, Postgres, Type,
    postgres::{PgHasArrayType, PgTypeInfo, PgValueFormat, PgValueRef},
    types::{BigDecimal, Uuid},
};

// PostgreSQL stores groups of four digits. BigDecimal's inferred scale
// includes group padding, so retain the wire display scale for each value.
struct PgDecimal(String);
impl Type<Postgres> for PgDecimal {
    fn type_info() -> PgTypeInfo {
        <BigDecimal as Type<Postgres>>::type_info()
    }
}
impl PgHasArrayType for PgDecimal {
    fn array_type_info() -> PgTypeInfo {
        BigDecimal::array_type_info()
    }
}
impl<'r> Decode<'r, Postgres> for PgDecimal {
    fn decode(raw: PgValueRef<'r>) -> std::result::Result<Self, sqlx::error::BoxDynError> {
        if raw.format() == PgValueFormat::Text {
            return Ok(Self(raw.as_str()?.into()));
        }
        let bytes = raw.as_bytes()?;
        let [_, _, _, _, s1, s2, d1, d2, ..] = *bytes else {
            return Err("Invalid PostgreSQL numeric".into());
        };
        let text = match u16::from_be_bytes([s1, s2]) {
            0xc000 => "NaN".into(),
            0xd000 => "Infinity".into(),
            0xf000 => "-Infinity".into(),
            _ => {
                let scale = u16::from_be_bytes([d1, d2]);
                let value = <BigDecimal as Decode<Postgres>>::decode(raw)?;
                value.with_scale(i64::from(scale)).to_plain_string()
            }
        };
        Ok(Self(text))
    }
}

fn buffer(bytes: Vec<u8>) -> Value {
    json!({"type":"Buffer","data":bytes})
}

fn timestamp(t: DateTime<Utc>) -> Value {
    t.to_rfc3339_opts(SecondsFormat::Millis, true).into()
}

fn date(d: NaiveDate) -> Value {
    timestamp(d.and_time(NaiveTime::MIN).and_utc())
}

fn number(v: f64) -> Value {
    if !v.is_finite() {
        Value::Null
    } else if v.fract() == 0. && v.abs() <= 9_007_199_254_740_991. {
        (v as i64).into()
    } else {
        v.into()
    }
}

fn float(v: f32) -> Value {
    // Match the database's shortest decimal rendering of a single precision value.
    number(v.to_string().parse().unwrap_or(v as f64))
}

pub(super) fn pg(r: &sqlx::postgres::PgRow, i: usize) -> Result<Value> {
    let raw = r.try_get_raw(i).map_err(failure)?;
    if raw.is_null() {
        return Ok(Value::Null);
    }
    let kind = r.column(i).type_info().name();
    // Decode nullable elements separately so nulls retain their positions.
    macro_rules! field {
        ($ty:ty, $convert:expr) => {{
            let convert = $convert;
            if kind.ends_with("[]") {
                let values = r.try_get::<Vec<Option<$ty>>, _>(i).map_err(failure)?;
                Value::Array(
                    values
                        .into_iter()
                        .map(|v| v.map_or(Value::Null, &convert))
                        .collect(),
                )
            } else {
                convert(r.try_get::<$ty, _>(i).map_err(failure)?)
            }
        }};
    }
    Ok(match kind.strip_suffix("[]").unwrap_or(kind) {
        "INT8" => field!(i64, |v: i64| Value::String(v.to_string())),
        "INT4" => field!(i32, Value::from),
        "INT2" => field!(i16, Value::from),
        "BOOL" => field!(bool, Value::from),
        "FLOAT4" => field!(f32, float),
        "FLOAT8" => field!(f64, number),
        "BYTEA" => field!(Vec<u8>, buffer),
        "UUID" => field!(Uuid, |v: Uuid| Value::String(v.to_string())),
        "NUMERIC" => field!(PgDecimal, |v: PgDecimal| Value::String(v.0)),
        "DATE" => field!(NaiveDate, date),
        "TIMESTAMP" => field!(NaiveDateTime, |v: NaiveDateTime| timestamp(v.and_utc())),
        "TIMESTAMPTZ" => field!(DateTime<Utc>, timestamp),
        "TIME" => field!(NaiveTime, |v: NaiveTime| {
            let time = v.format("%H:%M:%S%.6f").to_string();
            Value::String(time.trim_end_matches('0').trim_end_matches('.').to_owned())
        }),
        "JSON" | "JSONB" => field!(Value, std::convert::identity),
        "TEXT" | "VARCHAR" | "BPCHAR" | "NAME" => field!(String, Value::String),
        "OID" => field!(
            sqlx::postgres::types::Oid,
            |v: sqlx::postgres::types::Oid| Value::from(v.0)
        ),
        _ => common!(r, i, String),
    })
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
