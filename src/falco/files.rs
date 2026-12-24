use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};
use unicode_normalization::UnicodeNormalization;
fn binary(api: &Api, id: &str, billing: bool) -> Result<Vec<u8>> {
    let id = segment(id)?;
    let (url, accept) = if billing {
        (
            format!("{}/billing-documents/src/{id}", api.bill),
            "application/pdf",
        )
    } else {
        (
            format!("{}/peppol/document/{id}", api.base),
            "application/xml",
        )
    };
    let mut r = http()
        .get(url)
        .header("Authorization", format!("Bearer {}", api.token))
        .header("Accept", accept)
        .call()
        .map_err(|_| Error("NETWORK_ERROR", "Falco download failed".into()))?;
    if !r.status().is_success()
        || r.headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|s| s.contains("html"))
    {
        return Err(malformed());
    }
    let bytes = r
        .body_mut()
        .with_config()
        .limit(128 * 1024 * 1024)
        .read_to_vec()
        .map_err(|_| malformed())?;
    if bytes.is_empty() {
        return Err(malformed());
    }
    Ok(bytes)
}
fn save(path: &Path, data: &[u8]) -> Result<()> {
    let dir = path
        .parent()
        .filter(|s| !s.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    let mut f = tempfile::NamedTempFile::new_in(dir)?;
    f.write_all(data)?;
    f.persist(path).map_err(|e| e.error)?;
    Ok(())
}
struct Pdf {
    bytes: Vec<u8>,
    embedded: bool,
    name: Option<String>,
}
fn pdf(data: &[u8]) -> Result<Pdf> {
    let xml = std::str::from_utf8(data).map_err(|_| malformed())?;
    let doc = roxmltree::Document::parse(xml).map_err(|_| invalid("Invalid UBL XML"))?;
    for n in doc
        .descendants()
        .filter(|n| n.tag_name().name() == "EmbeddedDocumentBinaryObject")
    {
        if n.attribute("mimeCode")
            .is_some_and(|s| !s.to_lowercase().starts_with("application/pdf"))
        {
            continue;
        }
        if let Ok(bytes) = STANDARD.decode(
            n.text()
                .unwrap_or("")
                .split_whitespace()
                .collect::<String>(),
        ) && !bytes.is_empty()
        {
            return Ok(Pdf {
                bytes,
                embedded: true,
                name: n.attribute("filename").map(String::from),
            });
        }
    }
    // Build a printable fallback from the UBL text fields, keeping external entities disabled.
    let mut lines = vec![doc.root_element().tag_name().name().to_owned()];
    for n in doc.descendants().filter(|n| {
        n.is_element()
            && !n.children().any(|c| c.is_element())
            && n.tag_name().name() != "EmbeddedDocumentBinaryObject"
    }) {
        let value = n.text().unwrap_or("").trim();
        if value.is_empty() {
            continue;
        }
        let line = format!(
            "{}: {} {}",
            n.tag_name().name(),
            value,
            n.attribute("currencyID").unwrap_or("")
        )
        .chars()
        .map(|c| {
            if c.is_ascii_graphic() {
                c
            } else if c.is_whitespace() {
                ' '
            } else {
                '?'
            }
        })
        .collect::<String>();
        for chunk in line.as_bytes().chunks(92) {
            lines.push(String::from_utf8_lossy(chunk).into_owned())
        }
    }
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        String::new(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Courier >>".to_string(),
    ];
    let mut kids = vec![];
    for page in lines.chunks(55) {
        let id = objects.len() + 1;
        kids.push(format!("{id} 0 R"));
        let mut s = "BT /F1 9 Tf 14 TL 44 800 Td\n".to_string();
        for l in page {
            s.push_str(&format!(
                "({}) Tj T*\n",
                l.replace('\\', "\\\\")
                    .replace('(', "\\(")
                    .replace(')', "\\)")
            ))
        }
        s.push_str("ET\n");
        objects.push(format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 3 0 R >> >> /Contents {} 0 R >>",id+1));
        objects.push(format!("<< /Length {} >>\nstream\n{s}endstream", s.len()))
    }
    objects[1] = format!(
        "<< /Type /Pages /Count {} /Kids [{}] >>",
        kids.len(),
        kids.join(" ")
    );
    let mut out = "%PDF-1.4\n".to_owned();
    let mut xref = format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1);
    for (i, obj) in objects.iter().enumerate() {
        xref.push_str(&format!("{:010} 00000 n \n", out.len()));
        out.push_str(&format!("{} 0 obj\n{obj}\nendobj\n", i + 1))
    }
    out.push_str(&format!(
        "{xref}trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{}\n%%EOF\n",
        objects.len() + 1,
        out.len()
    ));
    Ok(Pdf {
        bytes: out.into_bytes(),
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
    a.get("since").is_none_or(|s| when >= s)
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
        .find_map(|k| text(v, k).get(..10).filter(|s| day(s).is_ok()))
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
    let mut num = raw
        .split(|c: char| c.is_whitespace() || c.is_control() || "/\\:*?\"<>|-".contains(c))
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-")
        .chars()
        .take(30)
        .collect::<String>();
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
    fs::create_dir_all(dir)?;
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
    let mut m = if manifest.exists() {
        serde_json::from_slice::<Value>(&fs::read(&manifest)?)
            .map_err(|_| invalid("Invalid manifest"))?
    } else {
        json!({"version":1,"entries":{}})
    };
    if m["version"] != 1 || !m["entries"].is_object() {
        return Err(invalid("Invalid manifest"));
    }
    let (mut failed, mut wrote, mut skipped, mut renamed, mut extracted, mut rendered) =
        (0, 0, 0, 0, 0, 0);
    for row in rows {
        let id = text(row, if bill { "Id" } else { "id" });
        segment(id)?;
        let proposed = basename(row, bill, id);
        let target = (1..)
            .map(|i| {
                if i == 1 {
                    proposed.clone()
                } else {
                    format!("{proposed}_{i}")
                }
            })
            .find(|s| {
                !m["entries"]
                    .as_object()
                    .unwrap()
                    .iter()
                    .any(|(k, v)| k != id && v == s)
            })
            .unwrap();
        if let Some(old) = m["entries"][id].as_str().filter(|s| *s != target) {
            if Path::new(old).file_name().and_then(|s| s.to_str()) != Some(old) {
                return Err(invalid("Unsafe manifest entry"));
            }
            let mut changed = false;
            for ext in if bill {
                &["pdf"][..]
            } else {
                &["xml", "pdf"][..]
            } {
                let src = dir.join(format!("{old}.{ext}"));
                let dst = dir.join(format!("{target}.{ext}"));
                if src.is_file() && !dst.exists() {
                    fs::rename(src, dst)?;
                    changed = true
                }
            }
            if changed {
                renamed += 1
            }
        }
        m["entries"][id] = json!(target);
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
        let result = (|| -> Result<()> {
            if !reuse {
                save(if bill { &pdf_path } else { &xml }, &binary(api, id, bill)?)?;
                wrote += 1;
            }
            if write_pdf {
                let file = pdf(&fs::read(&xml)?)?;
                save(&pdf_path, &file.bytes)?;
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
            eprintln!("  ✗ {target} — {}", e.1);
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
    m["updated_at"] = json!(chrono::Utc::now().to_rfc3339());
    save(&manifest, format!("{m:#}\n").as_bytes())?;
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
pub(super) fn execute(api: &Api, a: &Args, op: &str) -> Result<Value> {
    if op == "peppol get" {
        let id = a.arg(0)?;
        let bytes = binary(api, id, false)?;
        let name = format!("{}.xml", segment(id)?);
        let mut path = PathBuf::from(a.get("output").unwrap_or(&name));
        if path.is_dir() {
            path.push(&name)
        }
        if path == Path::new("-") {
            std::io::stdout().write_all(&bytes)?;
            if !bytes.ends_with(b"\n") {
                println!()
            }
            path = name.into()
        } else {
            save(&path, &bytes)?;
            eprintln!("wrote {} ({} bytes)", path.display(), bytes.len())
        }
        if a.has("extract-pdf") {
            if path
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("xml"))
            {
                path.set_extension("pdf");
            } else {
                path.as_mut_os_string().push(".pdf")
            }
            let file = pdf(&bytes)?;
            save(&path, &file.bytes)?;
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
    if let Some(s) = a.get("since") {
        day(s)?;
    }
    let bill = op == "invoices sync";
    let mut rows = if bill {
        let types = a
            .get("include")
            .unwrap_or("Invoice,CreditNote")
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>();
        if types.is_empty() {
            return Err(invalid("Missing document types"));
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
        )?;
        items(&v, "BillingDocuments")
            .iter()
            .filter(|d| types.contains(&text(d, "Type")))
            .cloned()
            .collect()
    } else {
        api.documents(false, op != "peppol list")?
    };
    rows.retain(|v| matches(v, a, bill));
    if op == "peppol list" {
        return Ok(json!(rows));
    }
    sync(api, a, bill, &rows)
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
