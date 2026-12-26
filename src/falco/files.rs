use super::*;
use crate::attachment::{mkdir, save_in_existing_dir, write_staged};
#[cfg(test)]
use base64::engine::general_purpose::STANDARD;
use base64::{Engine, engine::general_purpose::STANDARD_NO_PAD};
use std::{
    collections::HashMap,
    fs,
    io::{Read, Seek, Write},
    path::{Path, PathBuf},
};
use unicode_normalization::UnicodeNormalization;
fn iso(s: &str) -> bool {
    s.len() == 10
        && s.bytes().enumerate().all(|(i, c)| {
            if i == 4 || i == 7 {
                c == b'-'
            } else {
                c.is_ascii_digit()
            }
        })
}
pub(super) fn prepare(a: &Args) -> Result<()> {
    if let Some(s) = a.get("since")
        && !iso(s)
    {
        return Err(invalid(format!("--since must be YYYY-MM-DD, got: {s}")));
    }
    if a.get("include")
        .is_some_and(|s| s.split(',').all(|v| v.trim_matches(js_space).is_empty()))
    {
        return Err(invalid("--include needs at least one document type"));
    }
    Ok(())
}
fn binary(api: &Api, id: &str, billing: bool) -> Result<tempfile::SpooledTempFile> {
    let path = segment(id)?;
    let (url, accept, what) = if billing {
        (
            format!("{}/billing-documents/src/{path}", api.bill),
            "application/json",
            format!("downloading billing document {id}"),
        )
    } else {
        (
            format!("{}/peppol/document/{path}", api.base),
            "application/xml",
            format!("downloading document {id}"),
        )
    };
    let mut r = api.send("GET", &url, &Value::Null, accept, &what)?;
    api.check_status(&mut r, &what)?;
    // A transfer can fail even after returning 200 and a complete-looking
    // XML prefix. Finish it before replacing a file or printing any bytes.
    let bytes = crate::attachment::stage_download(r.body_mut().as_reader())?;
    // Only the Peppol UBL endpoint treats a 200 HTML response as an error.
    if !billing
        && r.headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|s| s.to_ascii_lowercase().contains("html"))
    {
        return Err(Error(
            "API_ERROR",
            format!(
                "Falco returned a web page instead of UBL XML for {id}\nSuggestion: The document may not be available yet. Run: agentio falco peppol list"
            ),
        ));
    }
    Ok(bytes)
}
// Bun reads the manifest as UTF-8 text. Decode only version and entries:
// unrelated top-level fields can exceed the normal JSON depth or number
// range without invalidating the document-to-filename mapping.
fn load_entries(path: &Path) -> Result<serde_json::Map<String, Value>> {
    use serde_json::value::RawValue;
    let bytes = match fs::read(path) {
        Ok(v) => v,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Default::default()),
        Err(e) => return Err(crate::attachment::file_error(path, "open", e)),
    };
    let raw = services::fetch_text(&bytes);
    let unreadable = || {
        invalid(format!(
            "Cannot decode document names in {}",
            path.display()
        ))
    };
    let Ok(fields) = serde_json::from_str::<HashMap<String, &RawValue>>(&raw) else {
        // Keep the existing reset behavior for syntactically invalid JSON.
        if raw.trim_start().starts_with('{') && serde_json::from_str::<&RawValue>(&raw).is_ok() {
            return Err(unreadable());
        }
        return Ok(Default::default());
    };
    if fields
        .get("version")
        .and_then(|v| v.get().parse::<f64>().ok())
        != Some(1.)
    {
        return Ok(Default::default());
    }
    let Some(entries) = fields.get("entries").filter(|v| v.get().starts_with('{')) else {
        return Ok(Default::default());
    };
    match json_for_output(entries.get()) {
        Ok(Value::Object(entries)) => Ok(entries),
        _ => Err(unreadable()),
    }
}

fn save_manifest(path: &Path, data: &[u8]) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut f = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
    f.write_all(data)?;
    f.as_file()
        .set_permissions(fs::Permissions::from_mode(0o600))?;
    f.persist(path).map_err(|e| e.error)?;
    Ok(())
}
struct Pdf {
    bytes: Vec<u8>,
    embedded: bool,
    name: Option<String>,
}
fn pdf(data: &[u8]) -> Result<Pdf> {
    let xml = services::fetch_text(data);
    let doc = roxmltree::Document::parse(&xml).map_err(|_| invalid("Invalid UBL XML"))?;
    for n in doc.descendants().filter(|n| {
        n.tag_name()
            .name()
            .eq_ignore_ascii_case("EmbeddedDocumentBinaryObject")
    }) {
        // Keep the original attribute spelling in the extraction notice.
        let attr = |name: &str| {
            n.attributes()
                .find(|a| a.name().eq_ignore_ascii_case(name))
                .and_then(|a| xml.get(a.range_value()))
                .filter(|s| !s.is_empty())
        };
        if attr("mimeCode").is_some_and(|s| !s.to_ascii_lowercase().starts_with("application/pdf"))
        {
            continue;
        }
        // Bun accepts wrapped, unpadded and URL-safe Base64 attachments.
        let encoded = n
            .text()
            .unwrap_or("")
            .chars()
            .filter(|c| !js_space(*c))
            .map(|c| match c {
                '-' => '+',
                '_' => '/',
                c => c,
            })
            .collect::<String>();
        if let Ok(bytes) = STANDARD_NO_PAD.decode(encoded.trim_end_matches('='))
            && !bytes.is_empty()
        {
            return Ok(Pdf {
                bytes,
                embedded: true,
                name: attr("filename").map(String::from),
            });
        }
    }
    Ok(Pdf {
        bytes: super::ubl::render(doc.root_element())?,
        embedded: false,
        name: None,
    })
}
fn matches(v: &Value, a: &Args, bill: bool) -> bool {
    let (date, fallback, filter, keys) = if bill {
        ("SendDate", "CreationDate", "customer", "CustomerName")
    } else {
        (
            "documentDate",
            "documentDate",
            "sender",
            "supplierName supplierVatNumber",
        )
    };
    let when = v[date].as_str().unwrap_or(text(v, fallback));
    a.get("since")
        .is_none_or(|s| when.get(..10).unwrap_or(when) >= s)
        && a.get(filter).is_none_or(|s| {
            keys.split_whitespace()
                .any(|k| text(v, k).to_lowercase().contains(&s.to_lowercase()))
        })
}
fn basename(v: &Value, bill: bool, id: &str) -> String {
    let (date, other, name, number) = if bill {
        (
            "SendDate",
            "CreationDate",
            "CustomerName",
            &v["DocumentNumber"],
        )
    } else {
        (
            "documentDate",
            "downloadDate",
            "supplierName",
            if v["invoiceReference"].is_null() {
                &v["documentNumber"]
            } else {
                &v["invoiceReference"]
            },
        )
    };
    let date = [date, other]
        .iter()
        .find_map(|k| text(v, k).get(..10).filter(|s| iso(s)))
        .unwrap_or("0000-00-00");
    let party = text(v, name)
        .nfd()
        .filter(|c| !('\u{0300}'..='\u{036f}').contains(c))
        .collect::<String>()
        .to_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let party = party[..party.len().min(40)].trim_matches('-');
    let raw = if number.is_number() {
        number.to_string()
    } else {
        number.as_str().unwrap_or("").into()
    };
    let number = raw
        .split(|c: char| js_space(c) || c.is_control() || "/\\:*?\"<>|-".contains(c))
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    // The manifest is shared with Bun, which limits numbers by UTF-16 units.
    let mut num = String::from_utf16_lossy(&number.encode_utf16().take(30).collect::<Vec<_>>());
    if num.is_empty() {
        num = enc(id).chars().take(8).collect()
    }
    format!(
        "{date}_{}_{}{}",
        if party.is_empty() { "unknown" } else { party },
        if v["Type"] == "CreditNote" { "CN_" } else { "" },
        num.trim_end_matches('-')
    )
}
fn sync(api: &Api, a: &Args, bill: bool, rows: &[Value]) -> Result<Value> {
    let dir = Path::new(
        a.get("output")
            .ok_or_else(|| invalid("Missing output folder"))?,
    );
    if rows.is_empty() {
        println!(
            "{}",
            if bill {
                "No billing documents match."
            } else {
                "No matching documents."
            }
        );
        return Ok(Value::Null);
    }
    let manifest = dir.join(".manifest.json");
    // Preserve insertion order and unrelated entries when updating a Bun manifest.
    let mut entries = load_entries(&manifest)?;
    // A name can be claimed by an older document outside this sync's filters.
    let mut owners: HashMap<_, _> = entries
        .iter()
        .filter_map(|(id, name)| Some((name.as_str()?.to_owned(), id.clone())))
        .collect();
    let (mut failed, mut wrote, mut skipped, mut renamed, mut extracted, mut rendered) =
        (0, 0, 0, 0, 0, 0);
    for row in rows {
        let id = text(row, if bill { "Id" } else { "id" });
        segment(id)?;
        let proposed = basename(row, bill, id);
        let target = (1..100)
            .map(|i| {
                if i == 1 {
                    proposed.clone()
                } else {
                    format!("{proposed}_{i}")
                }
            })
            .find(|s| owners.get(s).is_none_or(|owner| owner == id))
            .unwrap_or_else(|| format!("{proposed}_{}", &crate::memory::uuid()[..6]));
        if let Some(old) = entries
            .get(id)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty() && *s != target)
        {
            owners.remove(old);
            if Path::new(old).file_name().and_then(|s| s.to_str()) != Some(old) {
                return Err(invalid("Unsafe manifest entry"));
            }

            for ext in if bill {
                &["pdf"][..]
            } else {
                &["xml", "pdf"][..]
            } {
                let src = dir.join(format!("{old}.{ext}"));
                let dst = dir.join(format!("{target}.{ext}"));
                if src.is_file() && !dst.exists() {
                    fs::rename(src, dst)?;
                }
            }
            renamed += 1;
        }
        owners.insert(target.clone(), id.to_owned());
        entries.insert(id.to_owned(), target.clone().into());
        let pdf_path = dir.join(format!("{target}.pdf"));
        let xml = dir.join(format!("{target}.xml"));
        let reuse = !a.has("force")
            && if bill {
                pdf_path.is_file()
            } else {
                xml.is_file()
            };
        let write_pdf = !bill && a.has("extract-pdf") && (!reuse || !pdf_path.is_file());
        if reuse {
            skipped += 1;
            if !write_pdf {
                continue;
            }
        }
        let mut writing_pdf = false;
        let result = (|| -> Result<()> {
            if !reuse {
                let data = binary(api, id, bill)?;
                save_in_existing_dir(if bill { &pdf_path } else { &xml }, data)?;
                wrote += 1;
            }
            if write_pdf {
                let data = fs::read(&xml)?;
                writing_pdf = true;
                let file = pdf(&data)?;
                save_in_existing_dir(&pdf_path, file.bytes.as_slice())?;
                if file.embedded {
                    extracted += 1
                } else {
                    rendered += 1
                }
            }
            Ok(())
        })();
        if let Err(e) = result {
            failed += 1;
            eprintln!(
                "  ✗ {target}{} — {}",
                if writing_pdf { ".pdf" } else { "" },
                e.1.split("\nSuggestion: ").next().unwrap_or_default()
            );
        } else {
            let date = if bill {
                row["SendDate"]
                    .as_str()
                    .unwrap_or(text(row, "CreationDate"))
            } else {
                text(row, "documentDate")
            };
            let day = date.get(..10).unwrap_or("—");
            let party = row[if bill { "CustomerName" } else { "supplierName" }]
                .as_str()
                .unwrap_or("?");
            let amount = if bill {
                let total = match &row["FinalAmount"] {
                    Value::Null => "?".into(),
                    Value::String(s) => s.clone(),
                    n => n.to_string(),
                };
                format!("{total} {}", text(row, "CurrencyCode"))
                    .trim()
                    .to_owned()
            } else {
                output::amount(row, "currency")
            };
            println!(
                "  {} {target}  ({day}  {party}  {amount})",
                if reuse { "·" } else { "✓" }
            );
        }
    }
    let m = json!({"version":1,"updated_at":chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis,true),"entries":entries});
    save_manifest(&manifest, js_json(&m, true).as_bytes())?;
    let counts = if bill {
        String::new()
    } else {
        format!(", {extracted} PDFs extracted, {rendered} PDFs rendered")
    };
    println!(
        "\nDone: {wrote} downloaded, {skipped} already on disk, {renamed} renamed, {failed} failed{counts}. Dir: {}",
        dir.display()
    );
    if failed != 0 {
        return Err(Error(
            "API_ERROR",
            format!(
                "{failed} of {} document(s) could not be downloaded\nSuggestion: Everything else was written. Re-run to retry only what is missing.",
                rows.len()
            ),
        ));
    }
    Ok(Value::Null)
}
// Match TextDecoder followed by one trailing newline, including when a
// UTF-8 character or the initial BOM is split across reads.
fn write_xml(mut source: impl Read, mut out: impl Write) -> std::io::Result<()> {
    let mut buf = [0u8; 32 * 1024];
    let mut pending = 0;
    let mut first = true;
    let mut newline = false;
    loop {
        let n = source.read(&mut buf[pending..])?;
        let end = pending + n;
        let mut rest = &buf[..end];
        while !rest.is_empty() {
            let (valid, invalid) = match std::str::from_utf8(rest) {
                Ok(_) => (rest.len(), Some(0)),
                Err(e) => (e.valid_up_to(), e.error_len()),
            };
            if valid > 0 {
                let mut text = &rest[..valid];
                if first {
                    text = text.strip_prefix(b"\xef\xbb\xbf").unwrap_or(text);
                    first = false;
                }
                out.write_all(text)?;
                newline = text.ends_with(b"\n");
                rest = &rest[valid..];
            }
            match invalid {
                Some(0) => break,
                None if n != 0 => break,
                len => {
                    out.write_all("\u{fffd}".as_bytes())?;
                    first = false;
                    newline = false;
                    rest = &rest[len.unwrap_or(rest.len())..];
                }
            }
        }
        if n == 0 {
            break;
        }
        pending = rest.len();
        buf.copy_within(end - pending..end, 0);
    }
    if !newline {
        out.write_all(b"\n")?;
    }
    Ok(())
}

pub(super) fn execute(api: &Api, a: &Args, op: &str) -> Result<Value> {
    if op == "peppol get" {
        let id = a.arg(0)?;
        let mut bytes = binary(api, id, false)?;
        // URL escaping belongs to the request. Keep the local name readable
        // without letting an identifier introduce directory components.
        let name = format!("{}.xml", id.replace('/', "%2F"));
        let output = a.get("output").filter(|s| !s.is_empty());
        let mut path = PathBuf::from(&name);
        if output == Some("-") {
            write_xml(&mut bytes, std::io::stdout().lock())?;
        } else {
            let size = if let Some(target) = output.filter(|s| !Path::new(s).is_dir()) {
                path = target.into();
                if let Some(parent) = path.parent() {
                    mkdir(parent)?;
                }
                write_staged(&path, &mut bytes)?
            } else {
                if let Some(dir) = output {
                    path = crate::cli::paths::normalized(Path::new(dir).join(name));
                }
                save_in_existing_dir(&path, &mut bytes)?
            };
            eprintln!("wrote {} ({size} bytes)", path.display())
        }
        if a.has("extract-pdf") {
            // Bun replaces the trailing .xml even for the basename ".xml".
            let name = path.to_string_lossy();
            let stem = if name.to_ascii_lowercase().ends_with(".xml") {
                &name[..name.len() - 4]
            } else {
                &name
            };
            let path = PathBuf::from(format!("{stem}.pdf"));
            // Only PDF extraction needs a materialized XML document.
            bytes.rewind()?;
            let mut xml = zeroize::Zeroizing::new(Vec::new());
            bytes.read_to_end(&mut xml)?;
            let file = pdf(&xml).map_err(|e| Error("UNKNOWN_ERROR", e.1))?;
            save_in_existing_dir(&path, file.bytes.as_slice())?;
            let note = if file.embedded {
                file.name
                    .map(|s| format!("extracted [original name: {s}]"))
                    .unwrap_or_else(|| "extracted".into())
            } else {
                "rendered from UBL".into()
            };
            eprintln!(
                "wrote {} ({} bytes, {note})",
                path.display(),
                file.bytes.len()
            )
        }
        return Ok(Value::Null);
    }
    if op.ends_with(" sync") {
        mkdir(Path::new(
            a.get("output")
                .ok_or_else(|| invalid("Missing output folder"))?,
        ))?;
    }
    let bill = op == "invoices sync";
    let mut rows = if bill {
        let types = a
            .get("include")
            .unwrap_or("Invoice,CreditNote")
            .split(',')
            .map(|s| s.trim_matches(js_space))
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>();
        if types.is_empty() {
            return Err(invalid("--include needs at least one document type"));
        }
        let mut b = json!({"Offset":0});
        for key in [
            "Invoice",
            "CreditNote",
            "Estimate",
            "AdvancePayment",
            "Proforma",
        ] {
            b[format!("{key}s")] = json!(types.contains(&key))
        }
        let v = api.billing(
            "POST",
            &format!("billing-documents/period/{}", enc(api.org)),
            b,
            "listing billing documents",
        )?;
        items(&v, "BillingDocuments")
            .iter()
            .filter(|d| types.contains(&text(d, "Type")))
            .cloned()
            .collect()
    } else {
        api.documents(false, op != "peppol list", op == "peppol sync")?
    };
    rows.retain(|v| matches(v, a, bill));
    if op == "peppol list" {
        return Ok(json!(rows));
    }
    sync(api, a, bill, &rows)
}

#[test]
fn streamed_xml_matches_fetch_text_across_read_boundaries() {
    // Force a short first read at every byte, including inside the BOM,
    // a four-byte character, malformed text, and a partial final character.
    for raw in [
        &b"\xef\xbb\xbfHello \xf0\x9f\x93\xa6\n"[..],
        &b"\xef\xbb\xbf\xef\xbb\xbfHi\xff\xfe\xe2\x82"[..],
        &b"\xff\xef\xbb\xbf\n\n"[..],
        &b"\xef\xbb\xbf"[..],
        &b""[..],
    ] {
        let mut expected = services::fetch_text(raw).into_owned();
        if !expected.ends_with('\n') {
            expected.push('\n');
        }
        for i in 0..=raw.len() {
            let mut out = Vec::new();
            write_xml(raw[..i].chain(&raw[i..]), &mut out).unwrap();
            assert_eq!(out, expected.as_bytes());
        }
    }
}

#[test]
fn unreadable_entries_are_not_treated_as_an_empty_manifest() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(".manifest.json");
    let nested = format!("{}0{}", "[".repeat(540), "]".repeat(540));
    let raw = format!(r#"{{"version":1,"entries":{{"old":"reserved","other":{nested}}}}}"#);
    fs::write(&path, &raw).unwrap();
    assert!(load_entries(&path).is_err());
    assert_eq!(fs::read_to_string(path).unwrap(), raw);
}

#[test]
fn sync_reuses_xml_and_reconciles_renames() {
    use tiny_http::{Response, Server};
    let server = Server::http("127.0.0.1:0").unwrap();
    let base = format!("http://{}", server.server_addr());
    let worker = std::thread::spawn(move || {
        for id in ["first", "second"] {
            let req = server
                .recv_timeout(std::time::Duration::from_secs(3))
                .unwrap()
                .unwrap();
            assert_eq!(req.url(), format!("/peppol/document/{id}"));
            let data = STANDARD.encode(format!("%PDF-{id}"));
            req.respond(Response::from_string(format!(r#"<Invoice><EmbeddedDocumentBinaryObject filename="original.pdf" mimeCode="application/pdf">{data}</EmbeddedDocumentBinaryObject></Invoice>"#))).unwrap();
        }
        assert!(
            server
                .recv_timeout(std::time::Duration::from_millis(300))
                .unwrap()
                .is_none()
        );
    });
    let dir = tempfile::tempdir().unwrap();
    let api = Api {
        base: &base,
        bill: &base,
        org: "org",
        token: "fixture",
    };
    let path = dir.path();
    let mut rows = vec![
        json!({"id":"first","supplierName":"Société d'été","documentDate":"2026-03-01","documentNumber":"INV/01"}),
        json!({"id":"second","supplierName":"Société d'été","documentDate":"2026-03-01","documentNumber":"INV/01"}),
    ];
    let mut a = Args::parse(
        &crate::catalog::load(),
        &[
            "falco",
            "peppol",
            "sync",
            "--output",
            path.to_str().unwrap(),
        ],
    )
    .unwrap();
    sync(&api, &a, false, &rows).unwrap();
    let name = "2026-03-01_societe-d-ete_INV-01";
    assert!(path.join(format!("{name}.xml")).exists());
    assert!(path.join(format!("{name}_2.xml")).exists());
    a.flags.insert("extract-pdf".into(), vec!["true".into()]);
    sync(&api, &a, false, &rows).unwrap();
    assert_eq!(
        fs::read(path.join(format!("{name}.pdf"))).unwrap(),
        b"%PDF-first"
    );
    rows[0]["documentNumber"] = "INV/02".into();
    sync(&api, &a, false, &rows).unwrap();
    // Once the first row moves, the second one inherits the unsuffixed basename.
    assert!(!path.join(format!("{name}_2.pdf")).exists());
    assert!(!path.join(format!("{name}_2.xml")).exists());
    assert_eq!(
        fs::read(path.join(format!("{name}.pdf"))).unwrap(),
        b"%PDF-second"
    );
    assert_eq!(
        fs::read(path.join("2026-03-01_societe-d-ete_INV-02.pdf")).unwrap(),
        b"%PDF-first"
    );
    let manifest: Value =
        serde_json::from_slice(&fs::read(path.join(".manifest.json")).unwrap()).unwrap();
    assert_eq!(manifest["entries"]["second"], name);
    assert_eq!(
        manifest["entries"]["first"],
        "2026-03-01_societe-d-ete_INV-02"
    );
    worker.join().unwrap();
}
