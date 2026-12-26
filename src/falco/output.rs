use super::*;
fn string(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().map(string).collect::<Vec<_>>().join(","),
        _ => v.to_string(),
    }
}
fn value(v: &Value, key: &str, fallback: &str) -> String {
    if v[key].is_null() {
        fallback.into()
    } else {
        string(&v[key])
    }
}
fn date(v: &Value, key: &str) -> String {
    text(v, key).chars().take(10).collect()
}
fn pad(s: &str, width: usize, right: bool) -> String {
    let mut units = s.encode_utf16().take(width).collect::<Vec<_>>();
    if units.len() == width {
        units[width - 1] = '…' as u16;
        return String::from_utf16_lossy(&units);
    }
    let space = " ".repeat(width - units.len());
    if right {
        format!("{space}{s}")
    } else {
        format!("{s}{space}")
    }
}
fn table(rows: &[Value], customers: bool) -> Vec<String> {
    let label = if customers { "customer" } else { "document" };
    if rows.is_empty() {
        return vec![
            if customers {
                "No customers match."
            } else {
                "No Peppol documents match."
            }
            .into(),
        ];
    }
    let line = |cells: &[String], id: &str| -> String {
        let mut s = String::new();
        let widths: &[usize] = if customers {
            &[36, 16, 20, 30]
        } else {
            &[11, 18, 40, 14, 14]
        };
        for (i, (cell, width)) in cells.iter().zip(widths).enumerate() {
            if !customers && i == 4 {
                s.push_str("  ")
            }
            s.push_str(&pad(cell, *width, !customers && i == 3))
        }
        s.push_str(id);
        s
    };
    let names = if customers {
        "NAME VAT CITY EMAIL"
    } else {
        "DATE NUMBER SUPPLIER AMOUNT STATE"
    };
    let head = line(
        &names
            .split_whitespace()
            .map(String::from)
            .collect::<Vec<_>>(),
        "ID",
    );
    let rule = "-".repeat(head.len());
    let mut out = vec![head, rule];
    for row in rows {
        if customers {
            out.push(line(
                &["Name", "VatNumber", "Locality", "EmailAddress"].map(|key| value(row, key, "—")),
                text(row, "Id"),
            ));
        } else {
            let mut supplier = value(row, "supplierName", "?");
            let vat = text(row, "supplierVatNumber");
            if !vat.is_empty() {
                supplier.push_str(&format!(" ({vat})"))
            }
            let mut day = date(row, "documentDate");
            if day.is_empty() {
                day = "—".into()
            }
            out.push(line(
                &[
                    day,
                    value(row, "documentNumber", "—"),
                    supplier,
                    amount(row, "currency"),
                    value(row, "importState", "—"),
                ],
                text(row, "id"),
            ));
        }
    }
    out.push(format!("\n{} {label}(s)", rows.len()));
    out
}
pub(super) fn amount(v: &Value, key: &str) -> String {
    let num = string(&v["amount"]);
    if num.is_empty() {
        return "—".into();
    }
    let currency = text(v, key);
    format!("{num} {}", if currency == "EUR" { "€" } else { currency })
        .trim()
        .to_owned()
}
fn fields(rows: &[(&str, String)]) -> Vec<String> {
    let width = rows.iter().map(|(k, _)| k.len()).max().unwrap_or_default() + 2;
    rows.iter()
        .filter(|(_, s)| !s.is_empty())
        .map(|(k, s)| format!("{}{s}", pad(&format!("{k}:"), width, false)))
        .collect()
}
fn customer(v: &Value, vat: bool) -> Vec<String> {
    let mut rows = vec![];
    for (label, key) in [
        ("ID", "Id"),
        ("Name", "Name"),
        ("Name 2", "Name2"),
        ("Contact", "ContactName"),
        ("Address", "Address1"),
        ("Address 2", "Address2"),
        ("Zip", "ZipCode"),
        ("City", "Locality"),
        ("Country", "CountryCode"),
        ("VAT", "VatNumber"),
        ("VAT liable", "IsVatLiable"),
        ("Email", "EmailAddress"),
        ("Other emails", "AdditionalEmails"),
        ("Phone", "PhoneNumber"),
        ("Language", "LanguageCode"),
        ("Peppol", "PeppolIdentifier"),
        ("Memo", "Memo"),
    ] {
        if vat
            && !matches!(
                key,
                "Name"
                    | "Address1"
                    | "Address2"
                    | "ZipCode"
                    | "Locality"
                    | "CountryCode"
                    | "VatNumber"
            )
        {
            continue;
        }
        let s = if key == "PeppolIdentifier" {
            if js_truthy(&v["IsPeppolRecipient"]) {
                value(v, key, "yes")
            } else {
                String::new()
            }
        } else {
            string(&v[key])
        };
        rows.push((label, s));
    }
    fields(&rows)
}
fn number(v: &Value, key: &str) -> f64 {
    string(&v[key]).parse().unwrap_or_default()
}
fn interpolated(v: &Value, key: &str) -> String {
    match v.get(key) {
        None => "undefined".into(),
        Some(Value::Null) => "null".into(),
        Some(x) => string(x),
    }
}
fn document(v: &Value) -> Vec<String> {
    let currency = v["CurrencyCode"].as_str().unwrap_or("EUR");
    let money = |k: &str| format!("{} {currency}", interpolated(v, k));
    let mut out = fields(&[
        ("ID", string(&v["Id"])),
        ("Type", string(&v["Type"])),
        ("Status", string(&v["Status"])),
        (
            "Number",
            if v["DocumentNumber"] == 0 {
                String::new()
            } else {
                string(&v["DocumentNumber"])
            },
        ),
        (
            "Customer",
            value(v, "CustomerName", text(v, "ReceiverCompanyName")),
        ),
        ("Date", date(v, "CreationDate")),
        ("Due", date(v, "DueDate")),
        ("Reference", string(&v["Communication"])),
        ("Excl. VAT", money("IntermediateAmount")),
        ("VAT", money("TotalTax")),
        ("Total", money("FinalAmount")),
        ("Payment", string(&v["PaymentStatus"])),
        ("Peppol", string(&v["PeppolStatus"])),
    ]);
    for (i, row) in items(v, "InvoiceRows")
        .iter()
        .filter(|r| r["RowType"] == "Article")
        .enumerate()
    {
        if i == 0 {
            out.push("\nLines:".into())
        }
        let label = ["ArticleReference", "ArticleDescription", "ArticleName"]
            .into_iter()
            .map(|k| text(row, k))
            .find(|s| !s.is_empty())
            .unwrap_or("—");
        out.push(format!(
            "  {label}  {} × {} (VAT {} %) = {}",
            number(row, "Quantity"),
            interpolated(row, "UnitPriceWithoutVat"),
            number(row, "VatRate") * 100.,
            interpolated(row, "TotalAmount")
        ));
    }
    out
}
pub(super) fn preview(b: &Value, kind: &str) {
    eprintln!(
        "Would create a draft {kind} for {}, dated {}, due {}:",
        text(b, "ReceiverCompanyName"),
        date(b, "CreationDate"),
        date(b, "DueDate")
    );
    for row in items(b, "DocumentRows") {
        let rate = format!("{:.2}", number(row, "VatRate") * 100.);
        eprintln!(
            "  {}  {} × {} = {} + VAT {} %",
            text(row, "ArticleReference"),
            text(row, "Quantity")
                .trim_end_matches('0')
                .trim_end_matches('.'),
            string(&row["UnitPriceWithoutVat"]),
            string(&row["TotalAmount"]),
            rate.trim_end_matches('0').trim_end_matches('.')
        );
    }
    eprintln!(
        "  Excl. VAT {}, VAT {}, total {}",
        string(&b["IntermediateAmount"]),
        string(&b["TotalTax"]),
        string(&b["FinalAmount"])
    );
}
pub(super) fn print(a: &Args, op: &str, v: &Value) {
    if v.is_null() {
        return;
    }
    if a.has("json") {
        println!("{v}");
        return;
    }
    if a.get("format") == Some("json") {
        println!("{v:#}");
        return;
    }
    let id = text(v, "Id");
    let lines = match op {
        "customers list" | "customers search" | "peppol list" => table(
            v.as_array().map(Vec::as_slice).unwrap_or_default(),
            op != "peppol list",
        ),
        "invoices delete" => vec![format!("Deleted draft {}", text(v, "deleted"))],
        "invoices create" => {
            let kind = if a.has("credit-note") {
                "credit-note"
            } else {
                "invoice"
            };
            if v["dryRun"] == true {
                return preview(&v["payload"], kind);
            }
            eprintln!("Created draft {kind} {id}");
            document(v)
        }
        "invoices get" | "invoices send" => document(v),
        _ => {
            if matches!(op, "customers create" | "customers update") {
                eprintln!(
                    "{} customer {}",
                    if op == "customers create" {
                        "Created"
                    } else {
                        "Updated"
                    },
                    text(v, "Name")
                )
            }
            customer(v, op == "customers check-vat")
        }
    };
    for s in lines {
        println!("{s}")
    }
    if op == "invoices create" {
        eprintln!("\nNext: agentio falco invoices send {id} --dry-run")
    }
}

#[test]
#[ignore = "runs in Docker dev with the reference source and Bun"]
fn compare_bun() {
    let res = std::process::Command::new("bun")
        .arg("tests/falco-output.ts")
        .output()
        .unwrap();
    assert!(
        res.status.success(),
        "{}",
        String::from_utf8_lossy(&res.stderr)
    );
    let cases: Vec<Value> = serde_json::from_slice(&res.stdout).unwrap();
    assert_eq!(cases.len(), 5);
    for case in cases {
        let lines = match text(&case, "kind") {
            "customer" => customer(&case["value"], false),
            k => table(case["value"].as_array().unwrap(), k == "customers"),
        };
        assert_eq!(json!(lines), case["lines"]);
    }
}
