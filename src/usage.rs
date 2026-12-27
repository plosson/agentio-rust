//! An event describes a credential read. Arguments, output and credentials
//! must never be copied into the database or the hub's usage headers.
use crate::{cli::*, store::Store};
use serde_json::{Value, json};
use sqlx::{
    Connection, Row, SqliteConnection,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqliteSynchronous},
};
use std::{
    collections::HashSet,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};
const DAY: i64 = 86400000;
const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS events (
 ts INTEGER NOT NULL, service TEXT NOT NULL, profile TEXT NOT NULL, command TEXT NOT NULL,
 host TEXT NOT NULL, key_id TEXT NOT NULL, key_name TEXT NOT NULL, outcome TEXT NOT NULL,
 refreshed INTEGER, version TEXT NOT NULL);
 CREATE INDEX IF NOT EXISTS events_ts ON events(ts);
 CREATE INDEX IF NOT EXISTS events_key ON events(key_id);
 CREATE INDEX IF NOT EXISTS events_key_latest ON events(key_id,ts DESC);
 CREATE INDEX IF NOT EXISTS events_profile ON events(service,profile);
 CREATE TABLE IF NOT EXISTS meta(name TEXT PRIMARY KEY,value INTEGER NOT NULL);";
fn error(err: sqlx::Error) -> Error {
    // All statements are fixed by the usage store. Surface SQLite's reason
    // without printing a query, bound arguments or the connection settings.
    match err.as_database_error() {
        Some(db) => Error("UNKNOWN_ERROR", db.message().to_owned()),
        None => config("Cannot access usage.db"),
    }
}
async fn init(path: &Path) -> sqlx::Result<SqliteConnection> {
    if !path.exists() {
        use std::os::unix::fs::OpenOptionsExt;
        match std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(path)
        {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e.into()),
            _ => (),
        }
    }
    let opts = SqliteConnectOptions::new()
        .filename(path)
        .busy_timeout(Duration::from_millis(200))
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Normal);
    let mut db = SqliteConnection::connect_with(&opts).await?;
    sqlx::raw_sql(SCHEMA).execute(&mut db).await?;
    Ok(db)
}
async fn open(path: &Path) -> Result<SqliteConnection> {
    use std::os::unix::fs::MetadataExt;
    crate::cli::paths::test_writable(path, "usage store")?;
    let original = std::fs::symlink_metadata(path).ok();
    match init(path).await {
        Ok(db) => return Ok(db),
        Err(e) => {
            let code = e
                .as_database_error()
                .and_then(|db| db.code())
                .and_then(|code| code.parse::<i32>().ok())
                .map(|n| n & 255);
            // Only SQLITE_CORRUPT or SQLITE_NOTADB warrants replacing a file.
            if !matches!(code, Some(11 | 26)) {
                return Err(error(e));
            }
        }
    }
    let old = original
        .filter(|m| m.is_file())
        .ok_or_else(|| config("Cannot recover usage.db"))?;
    let file = std::fs::File::open(path)?;
    file.try_lock()
        .map_err(|_| config("Usage recovery in progress"))?;
    let current = std::fs::symlink_metadata(path)?;
    if (old.dev(), old.ino()) == (current.dev(), current.ino()) {
        let backup = path.with_extension(format!(
            "db.corrupt-{}",
            chrono::Utc::now().timestamp_millis()
        ));
        if backup.exists() {
            return Err(config("Usage backup already exists"));
        }
        std::fs::rename(path, backup)?;
    }
    init(path).await.map_err(error)
}

fn warn_once(result: Result<()>) {
    static WARNING: std::sync::Once = std::sync::Once::new();
    if let Err(e) = result
        && std::env::var_os("AGENTIO_DEBUG").is_some_and(|s| !s.is_empty())
    {
        WARNING.call_once(|| eprintln!("agentio: usage not recorded: {}", e.1));
    }
}

fn valid_version(s: &str) -> bool {
    fn suffix(s: &str) -> bool {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b))
    }
    if s.len() > 64 {
        return false;
    }
    let version = match s.split_once('+') {
        Some((version, build)) if suffix(build) => version,
        Some(_) => return false,
        None => s,
    };
    let core = match version.split_once('-') {
        Some((core, pre)) if suffix(pre) => core,
        Some(_) => return false,
        None => version,
    };
    let mut parts = core.split('.');
    (0..3).all(|_| {
        parts
            .next()
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    }) && parts.next().is_none()
}
pub fn header(value: &str, kind: &str) -> bool {
    !value.is_empty() && clean(value, kind) == value
}
fn clean<'a>(s: &'a str, kind: &str) -> &'a str {
    if kind == "outcome" {
        return if (1..=40).contains(&s.len())
            && s.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
        {
            s
        } else {
            "error"
        };
    }
    if s.is_empty() {
        return "unknown";
    }
    let valid = match kind {
        "host" => {
            s.len() <= 64
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b))
        }
        "command" => {
            s.len() <= 100
                && s.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b" -".contains(&b))
        }
        "version" => valid_version(s),
        _ => {
            s.chars().count() <= 128
                && !s
                    .chars()
                    .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
        }
    };
    if valid {
        s
    } else if kind == "version" {
        "unknown"
    } else {
        "invalid"
    }
}
pub struct Event<'a> {
    pub svc: &'a str,
    pub profile: &'a str,
    pub command: &'a str,
    pub host: &'a str,
    pub id: &'a str,
    pub name: &'a str,
    pub outcome: &'a str,
    pub refreshed: Option<bool>,
    pub version: &'a str,
}
async fn insert(db: &mut SqliteConnection, e: Event<'_>) -> Result<()> {
    let now = chrono::Utc::now().timestamp_millis();
    sqlx::query("INSERT INTO events(ts,service,profile,command,host,key_id,key_name,outcome,refreshed,version) VALUES(?,?,?,?,?,?,?,?,?,?)")
          .bind(now).bind(clean(e.svc,"label")).bind(clean(e.profile,"label")).bind(clean(e.command,"command")).bind(clean(e.host,"host")).bind(clean(e.id,"label")).bind(clean(e.name,"label")).bind(clean(e.outcome,"outcome")).bind(e.refreshed).bind(clean(e.version,"version")).execute(&mut *db).await.map_err(error)?;
    // A normal read needs only one writer lock for its event. When pruning
    // is due, recheck after acquiring the lock in case another CLI won it.
    if !prune_due(db, now).await? {
        return Ok(());
    }
    let mut tx = db.begin_with("BEGIN IMMEDIATE").await.map_err(error)?;
    if prune_due(&mut tx, now).await? {
        sqlx::query("DELETE FROM events WHERE ts < ?")
            .bind(now - 90 * DAY)
            .execute(&mut *tx)
            .await
            .map_err(error)?;
        sqlx::query("INSERT INTO meta(name,value) VALUES ('pruned',?) ON CONFLICT(name) DO UPDATE SET value=excluded.value")
            .bind(now).execute(&mut *tx).await.map_err(error)?;
    }
    tx.commit().await.map_err(error)
}

async fn prune_due(db: &mut SqliteConnection, now: i64) -> Result<bool> {
    // SQLite's INTEGER affinity still admits arbitrary text and real
    // values. Apply JS Number to text and keep numeric infinities intact
    // instead of passing them through JSON (which turns them into null).
    let Some(row) = sqlx::query("SELECT typeof(value), value FROM meta WHERE name='pruned'")
        .fetch_optional(db)
        .await
        .map_err(error)?
    else {
        return Ok(true);
    };
    let stamp = match row.try_get::<&str, _>(0).map_err(error)? {
        "integer" => row.try_get::<i64, _>(1).map_err(error)? as f64,
        "real" => row.try_get::<f64, _>(1).map_err(error)?,
        "text" => js_string_number(&String::from_utf8_lossy(
            row.try_get::<&[u8], _>(1).map_err(error)?,
        )),
        _ => return Ok(true),
    };
    Ok(stamp.is_nan() || now as f64 - stamp >= DAY as f64)
}

// The hub serializes credential responses. Keep its SQLite worker and
// prepared statements for the selected vault, separate from report readers.
#[derive(Default)]
pub(crate) struct Recorder {
    connection: Option<Writer>,
}

struct Writer {
    file: std::path::PathBuf,
    id: (u64, u64),
    db: SqliteConnection,
}

fn identity(path: &Path) -> std::io::Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::metadata(path)?;
    Ok((m.dev(), m.ino()))
}

impl Recorder {
    pub fn close(&mut self) {
        if let Some(Writer { db, .. }) = self.connection.take() {
            warn_once(crate::sql::block(async { db.close().await.map_err(error) }));
        }
    }

    pub fn record(&mut self, path: &Path, e: Event) {
        let file = path.with_file_name("usage.db");
        // A reset or external replacement must never keep writing to an
        // unlinked database, even if the vault pointer stayed the same.
        if self
            .connection
            .as_ref()
            .is_some_and(|writer| writer.file != file || identity(&file).ok() != Some(writer.id))
        {
            self.close();
        }
        let result = crate::sql::block(async {
            let writer = match &mut self.connection {
                Some(writer) => writer,
                None => {
                    let db = open(&file).await?;
                    let id = identity(&file)?;
                    self.connection.insert(Writer { file, id, db })
                }
            };
            insert(&mut writer.db, e).await
        });
        if result.is_err() {
            self.close();
        }
        warn_once(result);
    }
}

fn record(path: &Path, e: Event) {
    warn_once(crate::sql::block(async {
        let mut db = open(&path.with_file_name("usage.db")).await?;
        insert(&mut db, e).await?;
        db.close().await.map_err(error)
    }));
}
/// One command may validate, refresh and renew the same profile. Only the
/// first read contributes to usage, including when that read found nothing.
#[derive(Clone, Default)]
pub(crate) struct Reads(Arc<Mutex<HashSet<(String, String)>>>);

pub fn local(store: &Store, svc: &str, profile: &str, a: &Args) {
    local_read(
        &store.path,
        svc,
        profile,
        a,
        &store.data["credentials"][svc][profile],
    );
}

pub(crate) fn local_read(path: &Path, svc: &str, profile: &str, a: &Args, credentials: &Value) {
    if a.path.is_empty() || a.path[0] == "daemon" {
        return;
    }
    let Ok(mut seen) = a.reads.0.lock() else {
        return;
    };
    if !seen.insert((svc.to_owned(), profile.to_owned())) {
        return;
    }
    drop(seen);
    record(
        path,
        Event {
            svc,
            profile,
            command: &a.path.join(" "),
            host: &hostname(),
            id: "local",
            name: "local",
            outcome: if crate::vault::credential_present(credentials) {
                "ok"
            } else {
                "not_found"
            },
            refreshed: None,
            version: env!("CARGO_PKG_VERSION"),
        },
    )
}
pub fn rename(path: &Path, svc: &str, from: &str, to: &str) {
    let file = path.with_file_name("usage.db");
    if !file.exists() {
        return;
    }
    warn_once(crate::sql::block(async {
        let mut db = open(&file).await?;
        sqlx::query("UPDATE events SET profile=? WHERE service=? AND profile=?")
            .bind(to)
            .bind(svc)
            .bind(from)
            .execute(&mut db)
            .await
            .map_err(error)?;
        db.close().await.map_err(error)
    }));
}
// events_key_latest lets every machine sharing a key find its current
// label without sorting all that key's events again for each host.
const KEY_NAME: &str =
    "(SELECT n.key_name FROM events n WHERE n.key_id=events.key_id ORDER BY n.ts DESC LIMIT 1)";
const UTC_DAY: &str = "strftime('%Y-%m-%d', ts / 1000, 'unixepoch')";

async fn grouped(
    db: &mut SqliteConnection,
    by: &str,
    since: i64,
    machine_details: bool,
) -> Result<Vec<Value>> {
    let machine = format!("host || ' · ' || {KEY_NAME}");
    let (label, group) = match by {
        "machine" => (machine.as_str(), "host,key_id"),
        "key" => (KEY_NAME, "key_id"),
        "command" => ("command", "1"),
        "service" => ("service", "1"),
        "profile" => ("service || '/' || profile", "1"),
        "day" => (UTC_DAY, "1"),
        _ => return Err(invalid(format!("Invalid --by: {by}"))),
    };
    let (extra, order) = if machine_details {
        (
            format!(",host,key_id,{KEY_NAME}"),
            "count DESC,1 ASC,key_id ASC",
        )
    } else if by == "day" {
        (String::new(), "1 ASC")
    } else {
        (String::new(), "count DESC,1 ASC")
    };
    let sql = format!(
        "SELECT {label}, COUNT(*) AS count,SUM(outcome <> 'ok'),MAX(ts){extra}
         FROM events WHERE ts>=? GROUP BY {group} ORDER BY {order}"
    );
    // The fragments above are fixed expressions. User values stay bound.
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(since)
        .fetch_all(db)
        .await
        .map_err(error)?;
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let mut row = json!({"group":crate::sql::sqlite(&r,0)?});
        if machine_details {
            for (i, key) in ["host", "keyId", "keyName"].iter().enumerate() {
                row[*key] = crate::sql::sqlite(&r, i + 4)?;
            }
        }
        row["count"] = r.try_get::<i64, _>(1).map_err(error)?.into();
        row["failures"] = r.try_get::<Option<i64>, _>(2).map_err(error)?.into();
        row["lastSeen"] = crate::sql::sqlite(&r, 3)?;
        out.push(row);
    }
    Ok(out)
}

fn query(path: &Path, by: &str, days: i64) -> Result<Vec<Value>> {
    let file = path.with_file_name("usage.db");
    if !file.exists() {
        return Ok(vec![]);
    }
    let since = chrono::Utc::now().timestamp_millis() - days * DAY;
    crate::sql::block(async {
        let mut db = open(&file).await?;
        grouped(&mut db, by, since, false).await
    })
}
pub fn report(path: &Path, a: &Args) -> Result<()> {
    let by = a.get("by").unwrap_or("command");
    if !matches!(
        by,
        "machine" | "key" | "service" | "profile" | "command" | "day"
    ) {
        return Err(invalid(format!(
            "Invalid --by: {by}\nSuggestion: Use one of: machine, key, service, profile, command, day"
        )));
    }
    let since = a.get("since").unwrap_or("7d");
    let days = since
        .strip_suffix('d')
        .filter(|s| s.len() <= 2 && s.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|s| s.parse::<i64>().ok())
        .filter(|n| (1..=90).contains(n))
        .ok_or_else(|| invalid(format!("Invalid --since: {since}\nSuggestion: Use a number of days from 1 to 90, such as 30d")))?;
    let rows = query(path, by, days)?;
    if a.has("json") {
        println!(
            "{}",
            js_json(&json!({"v":1,"by":by,"since":since,"rows":rows}), false)
        )
    } else if rows.is_empty() {
        println!("No usage recorded yet")
    } else {
        // A bad row must fail the whole report before any table is emitted.
        let mut lines = vec![format!(
            "  USES  FAILED  LAST SEEN (UTC)   {}",
            by.to_ascii_uppercase()
        )];
        for r in rows {
            let count = r["count"].as_i64().unwrap();
            let fails = r["failures"].as_i64().unwrap_or_default();
            let percent = (fails as f64 / count as f64 * 100.).round() as i64;
            let rate = if fails > 0 && percent == 0 {
                "<1%".into()
            } else {
                format!("{percent}%")
            };
            // SQLite stores the runtime type of MAX(ts), even in an INTEGER
            // column. Date clips fractional milliseconds only for display.
            let timestamp = &r["lastSeen"];
            let ms = match timestamp {
                Value::String(raw) => dates::date_millis(raw),
                Value::Number(n) => n.as_f64().map(|n| n as i64),
                // SQLite blobs reach Date as Uint8Array, whose string
                // representation joins the decimal bytes with commas.
                Value::Object(bytes) if bytes.len() <= 3 => {
                    let raw = bytes
                        .values()
                        .map(Value::to_string)
                        .collect::<Vec<_>>()
                        .join(",");
                    dates::date_millis(&raw)
                }
                // A nonfinite REAL becomes null in JSON, never epoch zero.
                _ => None,
            };
            let iso = ms
                .and_then(dates::iso_millis)
                .ok_or_else(|| Error("UNKNOWN_ERROR", "Invalid Date".into()))?;
            let time = iso[..16].replace('T', " ");
            let label = r["group"]
                .as_str()
                .ok_or_else(|| {
                    if r["group"].is_null() {
                        js_missing_object(r.get("group"), "s.replace")
                    } else {
                        Error("UNKNOWN_ERROR", r#"s.replace is not a function. (In 's.replace(/[\r\n\t]/g, " ")', 's.replace' is undefined)"#.into())
                    }
                })?
                .replace(['\r', '\n', '\t'], " ");
            lines.push(format!("{count:>6}  {rate:>6}  {time}  {label}"));
        }
        println!("{}", lines.join("\n"));
    }
    Ok(())
}

pub fn dashboard(path: &Path) -> Result<Value> {
    let file = path.with_file_name("usage.db");
    if !file.exists() {
        return Ok(json!({"daily":[],"machines":[],"profiles":[],"commands":[]}));
    }
    let since = chrono::Utc::now().timestamp_millis() - 30 * DAY;
    crate::sql::block(async {
        // Keep the chart and all three cards on the same snapshot even if
        // another CLI records a use or renames a profile during this report.
        let mut db = open(&file).await?;
        let mut tx = db.begin().await.map_err(error)?;
        let sql = format!(
            "SELECT {UTC_DAY},service,count(*) FROM events
            WHERE ts>=? GROUP BY 1,2 ORDER BY 1 ASC,3 DESC,2 ASC"
        );
        let days = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(since)
            .fetch_all(&mut *tx)
            .await
            .map_err(error)?;
        let daily = days
            .into_iter()
            .map(|row| {
                Ok(json!({
                    "day": crate::sql::sqlite(&row, 0)?,
                    "service": crate::sql::sqlite(&row, 1)?,
                    "count": row.try_get::<i64, _>(2).map_err(error)?,
                }))
            })
            .collect::<Result<Vec<_>>>()?;
        let machines = grouped(&mut tx, "machine", since, true).await?;
        let profiles = grouped(&mut tx, "profile", since, false).await?;
        let commands = grouped(&mut tx, "command", since, false).await?;
        tx.commit().await.map_err(error)?;
        Ok(json!({"daily":daily,"machines":machines,"profiles":profiles,"commands":commands}))
    })
}
