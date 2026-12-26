use super::*;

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
    if lower.trim_start().starts_with("<!doctype") || lower.trim_start().starts_with("<html") {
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
    let binary=[
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/Applications/Chromium.app/Contents/MacOS/Chromium",
        "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
        "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
        "/usr/bin/google-chrome","/usr/bin/google-chrome-stable","/usr/bin/chromium",
        "/usr/bin/chromium-browser","/snap/bin/chromium","/usr/bin/microsoft-edge","/usr/bin/brave-browser",
    ].into_iter().find(|p|Path::new(p).is_file()).ok_or_else(||Error("NOT_FOUND","Chrome/Chromium not found\nSuggestion: Install Google Chrome, Chromium, or Microsoft Edge".into()))?;
    let tmp = paths::private_tempdir("agentio-gmail-")?;
    let html = tmp.path().join("message.html");
    let pdf = tmp.path().join("message.pdf");
    fs::write(&html, page(m, body))?;
    let mut cmd = std::process::Command::new(binary);
    cmd.args(["--headless=new", "--disable-gpu", "--no-pdf-header-footer"])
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
    let bytes =
        fs::read(pdf).map_err(|_| Error("API_ERROR", "Chrome did not produce a PDF".into()))?;
    if !bytes.starts_with(b"%PDF-") {
        return Err(Error("API_ERROR", "Chrome produced an invalid PDF".into()));
    }
    crate::store::private(&std::path::absolute(output)?, &bytes, false)?;
    println!("Exported to {output}");
    Ok(())
}

#[cfg(test)]
#[test]
#[ignore = "Requires Chromium in the offline Docker browser image"]
fn print_gmail_pdf() {
    assert!(Path::new("/.dockerenv").exists());
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("out.pdf");
    let m = json!({"payload":{"headers":[{"name":"From","value":"Ada <ada@example.org>"},{"name":"Subject","value":"A & B"}]}});
    let body = "<!doctype html><html><BODY class='message'><p>Hello</p></BODY></html>";
    let html = page(&m, body);
    assert!(html.contains("Ada &lt;ada@example.org&gt;"));
    assert!(html.find("A &amp; B").unwrap() < html.find("<p>Hello").unwrap());
    export(&m, body, dest.to_str().unwrap()).unwrap();
    assert!(fs::read(dest).unwrap().starts_with(b"%PDF-"));
}
