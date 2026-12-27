//! PostgreSQL's text protocol preserves the display scale of numeric values
//! and the server's rendering of ranges, intervals, enums and extension types.
use super::{
    Error, Result, failure, invalid,
    server::number,
    server_rows::{Cell, Record},
};
use chrono::{DateTime, Datelike, NaiveDate, NaiveDateTime, SecondsFormat, TimeDelta};
use serde_json::Value;
use sqlx::{Column, Row, TypeInfo, ValueRef, postgres::PgRow};

// Bun consumes connection and pool options locally. Other URL fields are
// PostgreSQL startup settings, including extension-defined dotted names.
pub(super) fn connect_options(raw: &str) -> Result<(sqlx::postgres::PgConnectOptions, u64)> {
    use sqlx::ConnectOptions;
    let mut url = url::Url::parse(raw)
        .map_err(|_| Error("API_ERROR", "Database connection or decoding failed".into()))?;
    super::tls::normalize(&mut url)?;
    let mut settings = super::settings(&url)?;
    if let Some(database) = settings.database {
        settings.overrides.push(("dbname".into(), database));
    }
    // SQLx otherwise looks up the operating-system account even when
    // Bun would use postgres (for example in a minimal container).
    if url.username().is_empty() && !settings.overrides.iter().any(|(key, _)| key == "user") {
        let user = ["PGUSER", "USER"]
            .into_iter()
            .filter_map(|name| std::env::var(name).ok())
            .find(|value| !value.is_empty())
            .unwrap_or_else(|| "postgres".into());
        settings.overrides.push(("user".into(), user));
    }
    if let Some(port) = settings.port {
        url.set_port(Some(port))
            .map_err(|_| invalid("Invalid PostgreSQL port"))?;
    }
    // SQLx decodes the authority before applying its query fields. Drop
    // superseded values, including malformed escapes in ignored fields.
    let mut driver = settings.overrides;
    for (key, _) in &driver {
        match key.as_str() {
            "user" => {
                let _ = url.set_username("");
            }
            "password" => {
                let _ = url.set_password(None);
            }
            "dbname" => url.set_path("/"),
            _ => {}
        }
    }
    let mut session: Vec<(String, String)> = Vec::new();
    for (key, value) in url.query_pairs() {
        let lower = key.to_ascii_lowercase();
        match lower.as_str() {
            "hostaddr"
            | "sslmode"
            | "ssl-mode"
            | "sslrootcert"
            | "ssl-root-cert"
            | "ssl-ca"
            | "sslcert"
            | "ssl-cert"
            | "sslkey"
            | "ssl-key"
            | "statement-cache-capacity" => {
                driver.push((lower, value.into_owned()));
            }
            "port"
            | "host"
            | "user"
            | "password"
            | "dbname"
            | "max"
            | "max_lifetime"
            | "idle_timeout"
            | "connect_timeout"
            | "prepare"
            | "keepalives"
            | "keepalives_idle"
            | "keepalives_interval"
            | "keepalives_count"
            | "tcp_user_timeout"
            | "fallback_application_name"
            | "target_session_attrs"
            | "sslpassword"
            | "sslnegotiation"
            | "sslcompression"
            | "gssencmode"
            | "channel_binding"
            | "load_balance_hosts" => {}
            _ => {
                if key.is_empty() || key.contains('\0') || value.contains('\0') {
                    return Err(invalid("Invalid PostgreSQL connection parameter"));
                }
                // Repeated keys are comma-joined in their first position.
                if let Some((_, previous)) = session.iter_mut().find(|(k, _)| k == key.as_ref()) {
                    previous.push(',');
                    previous.push_str(&value);
                } else {
                    session.push((key.into_owned(), value.into_owned()));
                }
            }
        }
    }
    url.set_query(None);
    url.query_pairs_mut().extend_pairs(driver);
    Ok((
        sqlx::postgres::PgConnectOptions::from_url(&url)
            .map_err(failure)?
            .extra_float_digits(None)
            .startup_parameters(session),
        settings.timeout_ms,
    ))
}

pub(super) fn row(r: &PgRow) -> Result<Record> {
    let mut obj = Record::new();
    for (i, col) in r.columns().iter().enumerate() {
        // Bun's server drivers enumerate duplicate names at their last position.
        obj.shift_remove(col.name());
        let raw = r.try_get_raw(i).map_err(failure)?;
        if raw.is_null() {
            obj.insert(col.name().to_owned(), Cell::Json(Value::Null));
            continue;
        }
        // The simple PostgreSQL protocol can return built-in type OIDs
        // without SQLx resolving their names. Only decode known array OIDs.
        let kind = match col.type_info().oid().map(|oid| oid.0) {
            Some(28 | 29) => "OID", // xid, cid
            Some(1011 | 1012) => "OID[]",
            // The Bun driver leaves anonymous record arrays in PostgreSQL text format.
            Some(2287) => "RECORD",
            Some(271 | 5039) => "TEXT[]", // xid8[], pg_snapshot[]
            // XML, vector, catalog reference, text search and multirange arrays
            Some(
                143
                | 1006
                | 1008
                | 1010
                | 1013
                | 1034
                | 2201
                | 2207..=2211
                | 2949
                | 3221
                | 3643..=3645
                | 3735
                | 3770
                | 4090
                | 4097
                | 4192
                | 6150..=6153
                | 6155
                | 6157,
            ) => "TEXT[]",
            _ => col.type_info().name(),
        };
        let text = raw.as_str().map_err(|_| decode_error())?;
        let cell = if let Some(inner) = kind.strip_suffix("[]") {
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
        obj.insert(col.name().to_owned(), cell);
    }
    Ok(obj)
}

fn decode_error() -> Error {
    Error("API_ERROR", "Query failed: Failed to read data".into())
}

fn scalar(kind: &str, s: &str) -> Result<Cell> {
    Ok(Cell::Json(match kind {
        "BOOL" => Value::Bool(s == "t"),
        "INT2" | "INT4" | "OID" => Value::from(s.parse::<i64>().map_err(|_| decode_error())?),
        "FLOAT4" | "FLOAT8" => number(s.parse().map_err(|_| decode_error())?),
        "DATE" | "TIMESTAMP" | "TIMESTAMPTZ" if matches!(s, "infinity" | "-infinity") => {
            Value::Null
        }
        "DATE" | "TIMESTAMP" | "TIMESTAMPTZ" => instant(kind, s)?,
        "JSON" | "JSONB" => return Cell::document(s).map_err(|_| decode_error()),
        "BYTEA" => {
            let hex = s.strip_prefix("\\x").ok_or_else(decode_error)?;
            if !hex.len().is_multiple_of(2) || !hex.is_ascii() {
                return Err(decode_error());
            }
            let bytes = (0..hex.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).map_err(|_| decode_error()))
                .collect::<Result<_>>()?;
            return Ok(Cell::Buffer(bytes));
        }
        _ => s.into(),
    }))
}

// PostgreSQL has no year zero. ECMAScript uses astronomical years and
// accepts dates beyond chrono's upper bound. Gregorian calendars repeat
// every 400 years, so convert the offset in a matching cycle, then restore
// the original year (including a possible UTC rollover).
fn instant(kind: &str, text: &str) -> Result<Value> {
    let (text, bc) = text
        .strip_suffix(" BC")
        .map_or((text, false), |s| (s, true));
    // Bun serializes unrecognized DateStyle output as an invalid JS Date.
    let Some((year, rest)) = text.split_once('-').filter(|(y, _)| y.len() >= 4) else {
        return Ok(Value::Null);
    };
    let year = year.parse::<i32>().map_err(|_| decode_error())?;
    let year = if bc { 1 - year } else { year };
    let cycle = year.div_euclid(400) * 400 - 2000;
    let local = format!("{}-{rest}", year - cycle);
    let utc = match kind {
        "DATE" => local
            .parse::<NaiveDate>()
            .map_err(|_| decode_error())?
            .and_hms_opt(0, 0, 0)
            .unwrap()
            .and_utc(),
        "TIMESTAMP" => NaiveDateTime::parse_from_str(&local, "%Y-%m-%d %H:%M:%S%.f")
            .map_err(|_| decode_error())?
            .and_utc(),
        _ => {
            // Historical local mean time can include offset seconds. Chrono's
            // numeric offset parser consumes only the hours and minutes.
            let (time, seconds) = match local.rsplit_once(['+', '-']) {
                Some((prefix, offset)) if offset.len() == 8 => {
                    let (minutes, seconds) = local.rsplit_once(':').ok_or_else(decode_error)?;
                    let seconds = seconds.parse::<i64>().map_err(|_| decode_error())?;
                    let sign = if local.as_bytes()[prefix.len()] == b'-' {
                        -1
                    } else {
                        1
                    };
                    (minutes, sign * seconds)
                }
                _ => (local.as_str(), 0),
            };
            DateTime::parse_from_str(time, "%Y-%m-%d %H:%M:%S%.f%#z")
                .map_err(|_| decode_error())?
                .to_utc()
                - TimeDelta::seconds(seconds)
        }
    };
    let year = utc.year() + cycle;
    let iso = utc.to_rfc3339_opts(SecondsFormat::Millis, true);
    let suffix = &iso[4..];
    if year > 275760 || (year == 275760 && suffix > "-09-13T00:00:00.000Z") {
        return Ok(Value::Null);
    }
    Ok(if (0..10000).contains(&year) {
        format!("{year:04}{suffix}")
    } else {
        format!("{year:+07}{suffix}")
    }
    .into())
}

fn array(
    kind: &str,
    chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
    depth: usize,
) -> Result<Cell> {
    // PostgreSQL supports up to six dimensions.
    if depth > 6 {
        return Err(decode_error());
    }
    let mut out = Vec::new();
    let delimiter = if kind == "BOX" { ';' } else { ',' };
    if chars.next_if_eq(&'}').is_some() {
        return Ok(Cell::Array(out));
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
                Cell::Json(Value::Null)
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
    Ok(Cell::Array(out))
}

#[test]
fn postgres_connection_fields() {
    use sqlx::postgres::PgSslMode;
    for (flag, expected) in [
        ("ssl=true", PgSslMode::Require),
        ("ssl=1", PgSslMode::Require),
        ("ssl=verify-full", PgSslMode::VerifyFull),
        ("sslmode=verify-ca", PgSslMode::VerifyCa),
        ("ssl=false", PgSslMode::Disable),
    ] {
        let (options, _) =
            connect_options(&format!("postgres://demo@pg/test?{flag}&search_path=team")).unwrap();
        assert_eq!(
            std::mem::discriminant(&options.get_ssl_mode()),
            std::mem::discriminant(&expected)
        );
    }
    for query in ["foo%00bar=a", "application_name=x%00y", "ssl=invalid"] {
        assert!(connect_options(&format!("postgres://demo@pg/test?{query}")).is_err());
    }
}
