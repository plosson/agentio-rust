//! Connection fields shared by server setup, validation and queries.
use super::*;
use std::borrow::Cow;
use url::Url;

// The Bun SQL constructor treats a scheme-less authority as PostgreSQL.
// SQLite also accepts a single colon before a file path or :memory:.
// Normalize only for the driver. Store the original string in the vault.
pub(super) fn driver_url(raw: &str) -> Cow<'_, str> {
    if raw.trim().is_empty()
        || raw == ":memory:"
        || raw.contains("://")
        || raw.split_once(':').is_some_and(|(scheme, _)| {
            scheme.eq_ignore_ascii_case("sqlite") || scheme.eq_ignore_ascii_case("file")
        })
    {
        Cow::Borrowed(raw)
    } else {
        Cow::Owned(format!("postgres://{raw}"))
    }
}

pub(super) struct Settings {
    pub timeout_ms: u64,
    pub port: Option<u16>,
    pub host: Option<String>,
    pub username: Option<String>,
    pub overrides: Vec<(String, String)>,
    pub database: Option<String>,
}

// decodeURIComponent rejects incomplete escapes as well as invalid UTF-8.
// The WHATWG URL parser alone leaves a bare percent sign in place.
pub(super) fn decode(value: &str) -> Option<Cow<'_, str>> {
    if !value.split('%').skip(1).all(|s| {
        s.as_bytes()
            .get(..2)
            .is_some_and(|pair| pair.iter().all(u8::is_ascii_hexdigit))
    }) {
        return None;
    }
    percent_encoding::percent_decode_str(value)
        .decode_utf8()
        .ok()
}

// A CLI query owns a single connection for its whole lifetime. Pool limits
// cannot evict this active connection, but Bun validates them at construction.
pub(super) fn settings(url: &Url) -> Result<Settings> {
    let postgres = matches!(url.scheme(), "postgres" | "postgresql");
    // The URL parser groups repeated spellings before the driver does a
    // case-insensitive lookup. A repeated key becomes a comma-separated
    // value, which is never a number.
    let mut fields = std::collections::HashMap::<_, String>::new();
    let mut order = Vec::new();
    for (key, value) in url.query_pairs() {
        use std::collections::hash_map::Entry;
        match fields.entry(key.clone()) {
            Entry::Vacant(slot) => {
                order.push(key);
                slot.insert(value.into_owned());
            }
            Entry::Occupied(mut slot) => {
                slot.get_mut().push(',');
                slot.get_mut().push_str(&value);
            }
        }
    }
    let option = |key: &str| {
        order
            .iter()
            .find(|k| k.eq_ignore_ascii_case(key) && !fields[*k].is_empty())
            .map(|k| fields[k].as_str())
    };
    // Bun chooses a nonempty adapter-specific database name before
    // decoding either the URL path or PostgreSQL's dbname parameter.
    let prefix = match url.scheme() {
        "postgres" | "postgresql" => "PG",
        "mariadb" => "MARIADB_",
        _ => "MYSQL_",
    };
    let env = |name: &str| std::env::var(name).ok().filter(|s| !s.is_empty());
    let field = |key: &str| env(&format!("{prefix}{key}"));
    let database = field("DATABASE").or_else(|| {
        // MySQL defaults to the mysql schema. MariaDB starts without one.
        (matches!(url.scheme(), "mysql" | "mysql2") && matches!(url.path(), "" | "/"))
            .then(|| "mysql".into())
    });
    // Only PostgreSQL recognizes query-string overrides for these fields.
    // URLSearchParams has already decoded them, including literal percent signs.
    let mut overrides = Vec::new();
    let mut null_field = None;
    for (name, key, encoded) in [
        ("username", "user", url.username()),
        ("password", "password", url.password().unwrap_or_default()),
        ("database", "dbname", url.path()),
        ("hostname", "host", ""),
    ] {
        if key == "dbname" && database.is_some() {
            continue;
        }
        let value = match option(key).filter(|_| postgres) {
            Some(v) => {
                overrides.push((key.to_owned(), v.to_owned()));
                Cow::Borrowed(v)
            }
            None => decode(encoded).ok_or_else(|| Error("UNKNOWN_ERROR", "URI error".into()))?,
        };
        if value.contains('\0') && null_field.is_none() {
            null_field = Some(name);
        }
    }
    for key in &order {
        let lower = key.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "connect_timeout" | "idle_timeout" | "max_lifetime" | "max"
        ) || postgres
            && matches!(
                lower.as_str(),
                "user" | "password" | "dbname" | "host" | "port"
            )
        {
            continue;
        }
        if key.contains('\0') || fields[key].contains('\0') {
            return Err(Error(
                "UNKNOWN_ERROR",
                format!(
                    "The property 'options.{key}' must not contain null bytes. Received '[REDACTED]'"
                ),
            ));
        }
    }
    // Host, port and user only fall back to the environment if the
    // profile omitted them. PostgreSQL query options win over both.
    let host = if postgres && option("host").is_some() {
        option("host").map(str::to_owned)
    } else if url.host_str().is_none() {
        Some(field("HOST").unwrap_or_else(|| "localhost".into()))
    } else {
        None
    };
    let username = if url.username().is_empty() && !(postgres && option("user").is_some()) {
        Some(
            field("USER")
                .or_else(|| env("USER"))
                .unwrap_or_else(|| if postgres { "postgres" } else { "root" }.into()),
        )
    } else {
        None
    };
    let port = option("port")
        .filter(|_| postgres)
        .map(js_string_number)
        .or_else(|| url.port().map(f64::from))
        .or_else(|| field("PORT").as_deref().map(js_string_number));
    if let Some(n) = port
        && (!(1.0..=65535.).contains(&n) || n.fract() != 0.)
    {
        return Err(Error(
            "UNKNOWN_ERROR",
            format!(
                "The argument 'port' must be a non-negative integer between 1 and 65535. Received {}",
                decimal_string(n)
            ),
        ));
    }
    let mut seconds = 0.;
    for (key, name) in [
        ("idle_timeout", "idle_timeout"),
        ("connect_timeout", "connection_timeout"),
        ("max_lifetime", "max_lifetime"),
        ("max", "max"),
    ] {
        let Some(field) = option(key) else {
            continue;
        };
        let n = js_string_number(field);
        let (min, range) = if key == "max" {
            (1., "between 1 and 2^31")
        } else {
            (0., "less than 2^31")
        };
        // The driver accepts the endpoint and fractions despite its wording.
        if !(min..=2147483648.).contains(&n) {
            return Err(Error(
                "UNKNOWN_ERROR",
                format!(
                    "The property 'options.{name}' must be a non-negative integer {range}. Received {}",
                    decimal_string(n)
                ),
            ));
        }
        if key == "connect_timeout" {
            seconds = n;
        }
    }
    // These are connection errors, after the constructor has validated
    // options. The SQL client classifies password errors as auth failures.
    if null_field == Some("password") {
        return Err(Error(
            "AUTH_FAILED",
            "Database authentication failed: password must not contain null bytes".into(),
        ));
    }
    if let Some(name) = null_field {
        return Err(Error(
            "API_ERROR",
            format!("Query failed: {name} must not contain null bytes"),
        ));
    }
    Ok(Settings {
        host,
        username,
        database,
        overrides,
        timeout_ms: (seconds * 1000.) as u64,
        port: port.map(|p| p as u16),
    })
}
