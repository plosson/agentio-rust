use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use std::{
    collections::HashMap,
    fs,
    io::Write,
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
        .is_some_and(|s| s.split(',').all(|v| v.trim().is_empty()))
    {
        return Err(invalid("--include needs at least one document type"));
    }
    Ok(())
}
fn binary(api: &Api, id: &str, billing: bool) -> Result<Vec<u8>> {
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
    let mut r = http()
        .get(url)
        .header("Authorization", format!("Bearer {}", api.token))
        .header("Accept", accept)
        .call()
        .map_err(|_| {
            Error(
                "NETWORK_ERROR",
                format!("Could not reach Falco while {what}: Service request failed"),
            )
        })?;
    if !r.status().is_success() {
        api.response(r, &path, &what, None)?;
        return Err(malformed());
    }
    if r.headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|s| s.to_ascii_lowercase().contains("html"))
    {
        return Err(Error(
            "API_ERROR",
            if billing {
                format!("Falco returned a web page instead of a PDF for {id}")
            } else {
                format!(
                    "Falco returned a web page instead of UBL XML for {id}\nSuggestion: The document may not be available yet. Run: agentio falco peppol list"
                )
            },
        ));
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
    let mut entries: std::collections::BTreeMap<String, String> = fs::read(&manifest)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .filter(|m| m["version"] == 1)
        .and_then(|mut m| serde_json::from_value(m["entries"].take()).ok())
        .unwrap_or_default();
    // A name can be claimed by an older document outside this sync's filters.
    let mut owners: HashMap<_, _> = entries
        .iter()
        .map(|(id, name)| (name.clone(), id.clone()))
        .collect();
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
            .find(|s| owners.get(s).is_none_or(|owner| owner == id))
            .unwrap();
        if let Some(old) = entries.get(id).filter(|s| **s != target) {
            owners.remove(old);
            if Path::new(old).file_name().and_then(|s| s.to_str()) != Some(old.as_str()) {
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
        entries.insert(id.to_owned(), target.clone());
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
                save(if bill { &pdf_path } else { &xml }, &binary(api, id, bill)?)?;
                wrote += 1;
            }
            if write_pdf {
                let data = fs::read(&xml)?;
                writing_pdf = true;
                let file = pdf(&data)?;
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
    save(&manifest, format!("{m:#}").as_bytes())?;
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
            let xml = String::from_utf8_lossy(&bytes);
            std::io::stdout().write_all(xml.trim_start_matches('\u{feff}').as_bytes())?;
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
            let file = pdf(&bytes).map_err(|e| Error("UNKNOWN_ERROR", e.1))?;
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
    if op.ends_with(" sync") {
        fs::create_dir_all(
            a.get("output")
                .ok_or_else(|| invalid("Missing output folder"))?,
        )?;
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
