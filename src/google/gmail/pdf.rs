use super::*;
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn page(m: &Value, body: &str) -> String {
    let subject = match header(m, "subject") {
        "" => "(no subject)",
        s => s,
    };
    let block = format!(
        r#"
<div style="font-family: -apple-system, BlinkMacSystemFont, 'Segoe UI', Roboto, sans-serif; padding: 16px 20px; margin-bottom: 16px; border-bottom: 1px solid #ddd; background: #f9f9f9;">
  <div style="font-size: 1.3em; font-weight: 600; margin-bottom: 12px;">{}</div>
  <div style="margin: 4px 0; font-size: 0.9em;"><strong>From:</strong> {}</div>
  <div style="margin: 4px 0; font-size: 0.9em;"><strong>To:</strong> {}</div>
  <div style="margin: 4px 0; font-size: 0.9em;"><strong>Date:</strong> {}</div>
</div>"#,
        escape(subject),
        escape(header(m, "from")),
        escape(&addresses(m, "to")),
        escape(header(m, "date"))
    );
    // Install policy before parsing any untrusted markup from the message.
    let prefix = r#"<!DOCTYPE html><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; img-src data:; base-uri 'none'; form-action 'none'">"#;
    let lower = body.to_ascii_lowercase();
    let start = lower.trim_start_matches(js_space);
    if start.starts_with("<!doctype") || start.starts_with("<html") {
        if let Some(i) = lower.find("<body")
            && let Some(n) = lower[i..].find('>')
        {
            let (before, after) = body.split_at(i + n + 1);
            return format!("{prefix}{before}{block}{after}");
        }
        return format!("{prefix}{body}");
    }
    format!(r#"{prefix}<body>{block}<div style="padding: 0 20px;">{body}</div></body>"#)
}

pub(super) fn export(m: &Value, body: &str, output: &str) -> Result<()> {
    // The reference escapes these headers before looking for Chromium.
    // The address list has already been checked by validate_message.
    for key in ["subject", "from", "date"] {
        if header_value(m, key).is_some_and(|v| !v.is_string()) {
            let Error(_, message) = response::invalid_method("text.replace", r#"/&/g, "&amp;""#);
            return Err(Error("UNKNOWN_ERROR", message));
        }
    }
    let binary = [
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/Applications/Chromium.app/Contents/MacOS/Chromium",
        "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
        "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
        "/usr/bin/google-chrome",
        "/usr/bin/google-chrome-stable",
        "/usr/bin/chromium",
        "/usr/bin/chromium-browser",
        "/snap/bin/chromium",
        "/usr/bin/microsoft-edge",
        "/usr/bin/brave-browser",
    ]
    .into_iter()
    .find(|p| paths::executable(Path::new(p)))
    .ok_or_else(|| {
        Error(
            "NOT_FOUND",
            "Chrome/Chromium not found\nSuggestion: Install Google Chrome, Chromium, or Microsoft Edge".into(),
        )
    })?;
    let tmp = paths::private_tempdir("agentio-gmail-")?;
    let html = tmp.path().join("message.html");
    // Chrome can exit successfully without finishing its output. Stage on
    // the destination filesystem so even a large PDF can be renamed in place.
    // Bun joins relative paths to cwd before the browser opens the file.
    // Resolve '..' lexically so a preceding symlink cannot redirect a PDF.
    let dest = if Path::new(output).is_absolute() {
        Path::new(output).to_owned()
    } else {
        let mut path = paths::resolve(output)?;
        if output.ends_with('/') {
            path.push("");
        }
        path
    };
    let parent = paths::output_parent(&dest)?;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(parent)?;
    let staging = paths::private_tempdir_in(parent, ".agentio-pdf-")?;
    let pdf = staging.path().join("message.pdf");
    fs::write(&html, page(m, body))?;
    let mut cmd = std::process::Command::new(binary);
    for key in std::env::vars_os().map(|(key, _)| key) {
        if key.to_string_lossy().starts_with("AGENTIO_") {
            cmd.env_remove(key);
        }
    }
    cmd.args([
        "--headless=new",
        "--disable-gpu",
        "--no-pdf-header-footer",
        "--no-first-run",
        "--disable-background-networking",
        "--disable-extensions",
        "--disable-sync",
    ])
    .arg(format!(
        "--user-data-dir={}",
        tmp.path().join("profile").display()
    ))
    .arg(format!("--print-to-pdf={}", pdf.display()))
    .arg(&html);
    // Only the test executable runs Chromium as root in an isolated container.
    #[cfg(test)]
    if Path::new("/.dockerenv").exists() {
        cmd.arg("--no-sandbox");
    }
    eprintln!("Generating PDF...");
    let out = cmd.output()?;
    if !out.status.success() {
        return Err(Error(
            "API_ERROR",
            format!("Chrome failed: {}", String::from_utf8_lossy(&out.stderr)),
        ));
    }
    publish_pdf(&pdf, &dest)?;
    println!("Exported to {output}");
    Ok(())
}

fn publish_pdf(pdf: &Path, dest: &Path) -> Result<()> {
    let mut file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(pdf)
        .map_err(|_| Error("API_ERROR", "Chrome did not produce a PDF".into()))?;
    let mut header = [0; 5];
    let mut tail = [0; 32];
    if file.metadata()?.len() < tail.len() as u64 {
        return Err(Error("API_ERROR", "Chrome produced an invalid PDF".into()));
    }
    file.read_exact(&mut header)?;
    file.seek(SeekFrom::End(-(tail.len() as i64)))?;
    file.read_exact(&mut tail)?;
    if &header != b"%PDF-" || !tail.trim_ascii_end().ends_with(b"%%EOF") {
        return Err(Error("API_ERROR", "Chrome produced an invalid PDF".into()));
    }
    file.set_permissions(fs::Permissions::from_mode(0o600))?;
    file.sync_all()?;
    fs::rename(pdf, dest)?;
    Ok(())
}

#[cfg(test)]
#[test]
#[ignore = "Requires Chromium in the offline Docker browser image"]
fn print_gmail_pdf() {
    assert!(Path::new("/.dockerenv").exists());
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("Saved mail/Résumé.pdf");
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let base = format!("http://{}/gmail/v1/users/me", server.server_addr());
    let body = r#"<!doctype html><html><BODY class="message"><p>Invoice 1842</p><script>document.write("Unwanted script")</script></BODY></html>"#;
    let message = json!({
        "id":"demo","threadId":"thread",
        "payload":{
            "mimeType":"multipart/alternative",
            "headers":[
                {"name":"From","value":"Ada <ada@example.org>"},
                {"name":"To","value":"sam@example.org, kim@example.org"},
                {"name":"Date","value":"1 Jun 2026"},
                {"name":"Subject","value":"Orders & Billing"}
            ],
            "parts":[
                {"mimeType":"text/plain","body":{"data":URL64.encode("Plain fallback")}},
                {"mimeType":"text/html","body":{"data":URL64.encode(body)}}
            ]
        }
    });
    let provider = std::thread::spawn(move || {
        let request = server
            .recv_timeout(Duration::from_secs(10))
            .unwrap()
            .unwrap();
        assert_eq!(request.method(), &tiny_http::Method::Get);
        assert_eq!(
            request.url(),
            "/gmail/v1/users/me/messages/demo?format=full"
        );
        assert!(
            request
                .headers()
                .iter()
                .any(|h| h.field.equiv("Authorization")
                    && h.value.as_str() == "Bearer synthetic-google-token")
        );
        request
            .respond(
                tiny_http::Response::from_string(message.to_string()).with_header(
                    "Content-Type: application/json"
                        .parse::<tiny_http::Header>()
                        .unwrap(),
                ),
            )
            .unwrap();
    });
    let mut args = Args::parse(
        &crate::catalog::load(),
        &[
            "gmail",
            "export",
            "demo",
            "--output",
            dest.to_str().unwrap(),
        ],
    )
    .unwrap();
    crate::plugins::prepare(&mut args).unwrap();
    let context = Context {
        remote: false,
        service: "gmail",
        profile: "demo",
        read_only: true,
        args: &args,
        credentials: &json!({"access_token":"synthetic-google-token"}),
    };
    execute(&context, &Client::new(&context, &base)).unwrap();
    provider.join().unwrap();
    let extracted = std::process::Command::new("pdftotext")
        .arg(&dest)
        .arg("-")
        .output()
        .unwrap();
    assert!(extracted.status.success());
    let text = String::from_utf8(extracted.stdout).unwrap();
    // PDF text extraction infers spacing from glyph positions.
    let text = text.split_whitespace().collect::<String>();
    for field in [
        "Orders & Billing",
        "Ada <ada@example.org>",
        "sam@example.org, kim@example.org",
        "1 Jun 2026",
        "Invoice 1842",
    ] {
        assert!(text.contains(&field.replace(' ', "")), "{text}");
    }
    assert!(text.find("Orders&Billing") < text.find("Invoice1842"));
    assert!(!text.contains("Plainfallback") && !text.contains("Unwantedscript"));
    assert_eq!(dest.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(fs::read_dir(dest.parent().unwrap()).unwrap().count(), 1);
}

#[test]
fn incomplete_pdf_preserves_previous_export() {
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("out.pdf");
    let pdf = dir.path().join("partial.pdf");
    fs::write(&dest, "previous").unwrap();
    for contents in [
        "",
        "%PDF-1.4\ntruncated file without a trailer",
        "not a PDF even with an end marker\n%%EOF",
    ] {
        fs::write(&pdf, contents).unwrap();
        assert!(publish_pdf(&pdf, &dest).is_err());
        assert_eq!(fs::read_to_string(&dest).unwrap(), "previous");
    }
}
