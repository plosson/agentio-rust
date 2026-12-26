//! Bun accepts the same TLS vocabulary for both databases. SQLx uses
//! PostgreSQL and MySQL spellings and ignores some of the aliases entirely.
use super::{Error, Result};
use url::Url;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Mode {
    Disable,
    Prefer,
    Require,
    VerifyCa,
    VerifyFull,
}

// Keep driver details (hostnames, paths, and certificate contents) out
// of diagnostics. SQLx wraps rustls handshake failures in an I/O error.
pub(super) fn diagnostic(error: &sqlx::Error) -> Option<&'static str> {
    use rustls::CertificateError::*;
    let tls = match error {
        sqlx::Error::Io(io) => io.get_ref()?.downcast_ref::<rustls::Error>()?,
        sqlx::Error::Tls(cause) if cause.to_string() == "server does not support TLS" => {
            return Some("Server does not support SSL");
        }
        sqlx::Error::Tls(cause) => cause.downcast_ref::<rustls::Error>()?,
        _ => return None,
    };
    let rustls::Error::InvalidCertificate(reason) = tls else {
        return None;
    };
    Some(match reason {
        NotValidForName | NotValidForNameContext { .. } => {
            "Hostname/IP does not match certificate's altnames"
        }
        UnknownIssuer => "unable to verify the first certificate",
        Expired | ExpiredContext { .. } => "certificate has expired",
        NotValidYet | NotValidYetContext { .. } => "certificate is not yet valid",
        Revoked => "certificate revoked",
        _ => "certificate verification failed",
    })
}

// Bun checks these files before opening the socket, even for a single
// client key or certificate. SQLx would silently ignore an unpaired file.
fn check_files(files: &[Option<String>; 3]) -> Result<()> {
    for (value, label) in files.iter().zip(["keyFile", "certFile", "caFile"]) {
        let Some(file) = value else { continue };
        if label == "caFile" && file == "system" {
            continue;
        }
        if !std::path::Path::new(file).is_file() || std::fs::File::open(file).is_err() {
            return Err(Error(
                "API_ERROR",
                format!("Query failed: Unable to access {label} path"),
            ));
        }
    }
    Ok(())
}

pub(super) fn normalize(url: &mut Url) -> Result<()> {
    use Mode::*;
    let postgres = matches!(url.scheme(), "postgres" | "postgresql");
    let mut other = Vec::new();
    let mut settings: Vec<(String, String)> = Vec::new();
    let mut files: [Option<String>; 3] = Default::default();
    let names = ["sslkey", "sslcert", "sslrootcert"];
    for (key, value) in url.query_pairs() {
        let lower = key.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "ssl" | "tls" | "sslmode" | "ssl-mode" | "ssl_mode"
        ) {
            // Group identical keys before resolving aliases in URL order.
            if let Some((_, prior)) = settings.iter_mut().find(|(k, _)| k == &key) {
                prior.push(',');
                prior.push_str(&value);
            } else {
                settings.push((key.into_owned(), value.into_owned()));
            }
            continue;
        }
        if postgres && let Some(index) = names.iter().position(|k| *k == lower) {
            if let Some(previous) = &mut files[index] {
                previous.push(',');
                previous.push_str(&value);
            } else {
                files[index] = Some(value.into_owned());
            }
            continue;
        }
        other.push((key.into_owned(), value.into_owned()));
    }
    if settings.is_empty() && files.iter().all(Option::is_none) {
        // Preserve the driver's default, including PGSSLMODE.
        return Ok(());
    }

    let mut mode = Disable;
    let mut required = false;
    for (key, value) in settings {
        let boolean = key.eq_ignore_ascii_case("ssl") || key.eq_ignore_ascii_case("tls");
        let value = value.to_ascii_lowercase();
        mode = match value.as_str() {
            "" if boolean => continue,
            "true" | "1" if boolean => {
                required = true;
                continue;
            }
            "false" | "0" if boolean => Disable,
            "" | "disable" | "disabled" => Disable,
            "prefer" | "preferred" | "allow" => Prefer,
            "require" | "required" => Require,
            "verify-ca" | "verify_ca" => VerifyCa,
            "verify-full" | "verify_full" | "verify-identity" | "verify_identity" => VerifyFull,
            _ => {
                let password = url.password().unwrap_or_default();
                let decoded = percent_encoding::percent_decode_str(password)
                    .decode_utf8_lossy()
                    .to_ascii_lowercase();
                let shown = if value.contains(char::is_control)
                    || (!password.is_empty()
                        && (value.contains(&password.to_ascii_lowercase())
                            || value.contains(&decoded)))
                {
                    "[redacted]"
                } else {
                    &value
                };
                return Err(Error(
                    "API_ERROR",
                    format!(
                        "The argument 'sslmode' must be one of: disable, allow, prefer, require, verify-ca, verify-full. Received '{shown}'"
                    ),
                ));
            }
        };
    }
    if files.iter().any(Option::is_some) {
        // Constructor errors take precedence over file access.
        super::connection_timeout(url.as_str())?;
        for file in &mut files {
            if file.as_deref() == Some("") {
                *file = None;
            }
        }
        check_files(&files)?;
        required |= files[0].is_some() || files[1].is_some();
        for (name, file) in names.into_iter().zip(&files) {
            if let Some(file) = file {
                // "system" selects the driver's built-in trust roots.
                if name == "sslrootcert" && file == "system" {
                    continue;
                }
                other.push((name.into(), file.clone()));
            }
        }
    }
    if files[2].is_some() && mode < VerifyCa {
        mode = VerifyFull;
    } else if required {
        mode = mode.max(Require);
    }
    let (pg, my) = match mode {
        Disable => ("disable", "disabled"),
        Prefer => ("prefer", "preferred"),
        Require => ("require", "required"),
        VerifyCa => ("verify-ca", "verify_ca"),
        VerifyFull => ("verify-full", "verify_identity"),
    };
    let canonical = if postgres { pg } else { my };
    url.set_query(None);
    url.query_pairs_mut()
        .extend_pairs(other)
        .append_pair("sslmode", canonical);
    Ok(())
}

#[test]
fn connection_modes() {
    for (scheme, required, ca, full) in [
        ("postgres", "require", "verify-ca", "verify-full"),
        ("mysql", "required", "verify_ca", "verify_identity"),
    ] {
        for (setting, expected) in [
            ("tls=1", required),
            ("ssl_mode=required", required),
            ("ssl=true&sslmode=disable", required),
            ("sslmode=verify_ca&tls=true", ca),
            ("ssl=verify-full", full),
            ("SSL-MODE=VERIFY_IDENTITY", full),
        ] {
            let mut url = Url::parse(&format!(
                "{scheme}://demo@server/test?a=x%26y&{setting}&a=b"
            ))
            .unwrap();
            normalize(&mut url).unwrap();
            assert_eq!(
                url.query().unwrap(),
                format!("a=x%26y&a=b&sslmode={expected}")
            );
        }
    }
    for (setting, expected) in [
        ("sslrootcert=system", "verify-full"),
        ("sslrootcert=system&sslmode=verify-ca", "verify-ca"),
    ] {
        let mut url = Url::parse(&format!("postgres://demo@server/test?{setting}")).unwrap();
        normalize(&mut url).unwrap();
        assert_eq!(url.query_pairs().last().unwrap().1, expected);
    }
    for mode in ["Demo%40Secret", "Demo%2540Secret", "bad%0Amode"] {
        let mut url = Url::parse(&format!(
            "mysql://user:Demo%40Secret@server/test?ssl={mode}"
        ))
        .unwrap();
        assert!(normalize(&mut url).unwrap_err().1.ends_with("'[redacted]'"));
    }
}
