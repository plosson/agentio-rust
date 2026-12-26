use super::*;
use documents::date;
pub(super) fn address(raw: &str) -> Result<&str> {
    check_address(raw, "The Peppol address")
}
fn check_address<'a>(raw: &'a str, label: &str) -> Result<&'a str> {
    let s = raw.trim_matches(js_space);
    if s.split_once(':').is_some_and(|(k, v)| {
        (1..=10).contains(&k.len())
            && k.bytes().all(|b| b.is_ascii_alphanumeric())
            && !v.is_empty()
            && !v.contains(':')
            && !v.contains(js_space)
    }) {
        Ok(s)
    } else {
        Err(invalid(format!(
            "{label} must be scheme:identifier, such as 0208:0477889997, not \"{raw}\""
        )))
    }
}
fn amount<'a>(raw: &'a str, label: &str) -> Result<&'a str> {
    let s = raw.strip_prefix('-').unwrap_or(raw);
    if s.matches('.').count() > 1
        || !s
            .split('.')
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(invalid(format!(
            "The line {label} must be a decimal number such as 420.00, not \"{raw}\""
        )));
    }
    Ok(raw)
}
fn line(raw: &str) -> Result<Value> {
    let mut pairs = Vec::<(&str, String)>::new();
    for part in raw.split(',') {
        if let Some((key, value)) = part.split_once('=') {
            let k = match key.trim_matches(js_space).to_ascii_lowercase().as_str() {
                "name" => "name",
                "description" => "description",
                "quantity" | "qty" => "quantity",
                "unit" => "unitCode",
                "price" => "netPriceAmount",
                "vat" => "vat",
                "category" => "category",
                "id" => "sellersId",
                "note" => "note",
                _ => "",
            };
            if !k.is_empty() {
                if pairs.iter().any(|(field, _)| *field == k) {
                    return Err(invalid(format!(
                        "--line \"{raw}\": {} is given twice",
                        key.trim_matches(js_space)
                    )));
                }
                pairs.push((k, value.into()));
                continue;
            }
        }
        if pairs.is_empty()
            && let Some((key, _)) = part.split_once('=')
            && !key.trim_matches(js_space).is_empty()
            && key
                .trim_matches(js_space)
                .bytes()
                .all(|b| b.is_ascii_alphabetic())
        {
            return Err(invalid(format!(
                "--line \"{raw}\": unknown key \"{}\"\nSuggestion: Use: name, description, quantity, qty, unit, price, vat, category, id, note",
                key.trim_matches(js_space)
            )));
        }
        let (_, value) = pairs
            .last_mut()
            .ok_or_else(|| invalid(format!("--line \"{raw}\": \"{part}\" is not key=value\nSuggestion: For example: --line \"name=Consulting,quantity=6,price=420.00,vat=21\"")))?;
        value.push(',');
        value.push_str(part)
    }
    let mut v = json!({});
    for (k, val) in pairs {
        v[k] = val.trim_matches(js_space).into()
    }
    if text(&v, "name").is_empty() {
        return Err(invalid(format!("--line \"{raw}\" needs a name")));
    }
    if v["netPriceAmount"].is_null() {
        return Err(invalid(format!("--line \"{raw}\" needs a price")));
    }
    if v["vat"].is_null() {
        return Err(invalid(format!(
            "--line \"{raw}\" needs a vat percentage\nSuggestion: Use vat=21, or vat=0 with a category such as category=E"
        )));
    }
    let mut row = json!({"name":v["name"],"quantity":amount(v["quantity"].as_str().unwrap_or("1"),"quantity")?,
        "netPriceAmount":amount(text(&v,"netPriceAmount"),"price")?,"vat":{"percentage":amount(text(&v,"vat"),"vat")?}});
    if !text(&v, "category").is_empty() {
        row["vat"]["category"] = text(&v, "category").to_uppercase().into()
    }
    for k in ["unitCode", "description", "sellersId", "note"] {
        if !text(&v, k).is_empty() {
            row[k] = v[k].clone()
        }
    }
    Ok(row)
}
const ATTACHMENTS: &str = "_recommand_attachments";
fn invoice(a: &Args, kind: &str, customer: &Value) -> Result<Value> {
    let mut doc = prepared(a)?;
    let num = a.get("number").unwrap_or_default().trim_matches(js_space);
    if num.is_empty() {
        return Err(invalid("--number cannot be empty"));
    }
    let k = if kind == "invoice" {
        "invoiceNumber"
    } else {
        "creditNoteNumber"
    };
    if doc.get(k).is_some_and(|s| s != num) {
        return Err(invalid(format!(
            "--number {num} differs from {k} \"{}\" in --document\nSuggestion: Give the same number in both, or leave it out of the document",
            js_label(&doc[k])
        )));
    }
    doc[k] = num.into();
    let mut buyer = json!({});
    for (from, to) in [
        ("name", "name"),
        ("vatNumber", "vatNumber"),
        ("enterpriseNumber", "enterpriseNumber"),
        ("address", "street"),
        ("city", "city"),
        ("postalCode", "postalZone"),
        ("country", "country"),
        ("email", "email"),
        ("phone", "phone"),
    ] {
        if !text(customer, from).is_empty() {
            buyer[to] = customer[from].clone()
        }
    }
    if let Some(obj) = doc["buyer"].as_object() {
        buyer.as_object_mut().unwrap().extend(obj.clone())
    }
    fields(
        a,
        &mut buyer,
        &[
            ("buyer-name", "name"),
            ("buyer-vat", "vatNumber"),
            ("buyer-enterprise-number", "enterpriseNumber"),
            ("buyer-street", "street"),
            ("buyer-city", "city"),
            ("buyer-postal-code", "postalZone"),
        ],
    );
    if let Some(s) = a.get("buyer-country") {
        buyer["country"] = country(s, "buyer-country")?.into()
    }
    fields(a, &mut buyer, &[("buyer-email", "email")]);
    let missing = ["name", "street", "city", "postalZone", "country"]
        .into_iter()
        .filter(|k| text(&buyer, k).is_empty())
        .collect::<Vec<_>>();
    if !missing.is_empty() {
        return Err(invalid(format!(
            "The buyer needs {}\nSuggestion: Give --customer <id>, the --buyer-* flags, or a buyer in --document",
            missing.join(", ")
        )));
    }
    doc["buyer"] = buyer;
    if let Some(lines) = a.flags.get("line") {
        doc["lines"] = Value::Array(lines.iter().map(|s| line(s)).collect::<Result<_>>()?)
    }
    if items(&doc, "lines").is_empty() {
        return Err(invalid(
            "The document needs at least one line\nSuggestion: Add --line \"name=...,quantity=...,price=...,vat=...\" or lines in --document",
        ));
    }
    for (flag, k) in [("issue-date", "issueDate"), ("due-date", "dueDate")] {
        if let Some(s) = a.get(flag) {
            doc[k] = date(s, flag)?.into()
        }
    }
    for (flag, k) in [
        ("note", "note"),
        ("buyer-ref", "buyerReference"),
        ("po", "purchaseOrderReference"),
    ] {
        if let Some(s) = a.get(flag) {
            doc[k] = s.into()
        }
    }
    if let Some(raw) = a.get("currency") {
        let code = raw.trim_matches(js_space).to_uppercase();
        if code.len() != 3 || !code.bytes().all(|c| c.is_ascii_alphabetic()) {
            return Err(invalid(format!(
                "--currency must be a three-letter code such as EUR, not \"{raw}\""
            )));
        }
        doc["currency"] = code.into()
    }
    if let Some(refs) = a.flags.get("invoice-ref") {
        let mut out = vec![];
        for s in refs {
            let mut parts = s.splitn(2, '@');
            let id = parts.next().unwrap().trim_matches(js_space);
            if id.is_empty() || s.matches('@').count() > 1 {
                return Err(invalid(format!(
                    "--invoice-ref must be an invoice number, optionally @YYYY-MM-DD, not \"{s}\""
                )));
            }
            let mut v = json!({"id":id});
            if let Some(dt) = parts.next() {
                v["issueDate"] = date(dt, "invoice-ref date")?.into()
            }
            out.push(v)
        }
        doc["invoiceReferences"] = out.into()
    }
    if let Some(files) = a.flags.get(ATTACHMENTS) {
        let mut attachments = items(&doc, "attachments").to_vec();
        for file in files {
            attachments.push(
                serde_json::from_str(file).map_err(|_| config("Invalid prepared attachment"))?,
            );
        }
        doc["attachments"] = attachments.into()
    }
    Ok(doc)
}
// Read files before profile lookup. Append them after building invoice fields
// so the serialized body matches a retry made with the Bun client.
pub(super) fn prepare_attachments(a: &mut Args) -> Result<()> {
    if let Some(paths) = a.flags.get("attach") {
        let mut files = Vec::with_capacity(paths.len());
        for (i, s) in paths.iter().enumerate() {
            let path = Path::new(s);
            if !path.is_file() {
                return Err(invalid(format!("--attach: no file at {s}")));
            }
            let mime = match path
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or_default()
                .to_lowercase()
                .as_str()
            {
                "pdf" => "application/pdf",
                "png" => "image/png",
                "jpg" | "jpeg" => "image/jpeg",
                "csv" => "text/csv",
                "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
                "ods" => "application/vnd.oasis.opendocument.spreadsheet",
                _ => {
                    return Err(invalid(format!(
                        "--attach {s}: Peppol accepts pdf, png, jpg, csv, xlsx and ods attachments"
                    )));
                }
            };
            files.push(
                json!({
                    "id":format!("attachment-{}",i+1),
                    "filename":path.file_name().unwrap().to_string_lossy(),
                    "mimeCode":mime,
                    "embeddedDocument":STANDARD.encode(std::fs::read(path)?)
                })
                .to_string(),
            );
        }
        a.flags.insert(ATTACHMENTS.into(), files);
    }
    Ok(())
}
fn email<'a>(s: &'a str, flag: &str) -> Result<&'a str> {
    let s = s.trim_matches(js_space);
    if s.is_empty() {
        return Err(invalid(format!("--{flag} is required")));
    }
    if s.contains(js_space)
        || !s
            .split_once('@')
            .is_some_and(|(n, d)| !n.is_empty() && !d.is_empty() && !d.contains('@'))
    {
        return Err(invalid(format!("--{flag} must be an email address")));
    }
    Ok(s)
}
fn envelope(a: &Args) -> Result<Value> {
    let html = if let Some(file) = a.get("email-html-body-file") {
        if a.has("email-html-body") {
            return Err(invalid(
                "Cannot use both --email-html-body and --email-html-body-file\nSuggestion: Prefer --email-html-body-file (or --email-html-body-file - for stdin) instead of shell-quoting the HTML.",
            ));
        }
        let s = read_input(file, "email-html-body-file")?;
        Some(
            s.strip_suffix("\r\n")
                .or_else(|| s.strip_suffix('\n'))
                .unwrap_or(&s)
                .to_owned(),
        )
    } else {
        a.get("email-html-body").map(str::to_owned)
    };
    let mut body = json!({});
    if a.has("email-only") {
        if a.get("to").is_some_and(|s| !s.is_empty()) {
            return Err(invalid("--email-only and --to cannot be combined"));
        }
        body["recipient"] = Value::Null;
    } else if let Some(to) = a.get("to") {
        body["recipient"] = check_address(to, "--to")?.into()
    }
    if let Some(list) = a.flags.get("email-to") {
        let when = a
            .get("email-when")
            .or_else(|| (!a.has("email-only")).then_some("on_peppol_failure"));
        if when.is_some_and(|s| !matches!(s, "always" | "on_peppol_failure")) {
            return Err(invalid(
                "--email-when must be one of: always, on_peppol_failure",
            ));
        }
        let mut e =
            json!({"to":list.iter().map(|s|email(s,"email-to")).collect::<Result<Vec<_>>>()?});
        if let Some(s) = when {
            e["when"] = s.into()
        }
        if let Some(s) = a.get("email-subject").filter(|s| !s.is_empty()) {
            e["subject"] = s.into()
        }
        if let Some(s) = html {
            e["htmlBody"] = s.into()
        }
        if let Some(s) = a.get("email-reply-to") {
            e["replyTo"] = email(s, "email-reply-to")?.into()
        }
        body["email"] = e;
    } else if a
        .flags
        .keys()
        .any(|k| k.starts_with("email-") && k != "email-only")
    {
        return Err(invalid(
            "--email-when, --email-subject, --email-html-body, --email-html-body-file and --email-reply-to need --email-to",
        ));
    } else if a.has("email-only") {
        return Err(invalid("--email-only needs --email-to"));
    }
    if let Some(v) = a.get("pdf") {
        if !matches!(v, "always" | "never") {
            return Err(invalid("--pdf must be one of: always, never"));
        }
        body["pdfGeneration"] = json!({"enabled":v=="always"})
    }
    if a.has("doctype-id") != a.has("process-id") {
        return Err(invalid("--doctype-id and --process-id go together"));
    }
    if let Some(s) = a.get("doctype-id") {
        body["doctypeId"] = s.into();
        body["processId"] = json!(a.get("process-id"))
    }
    Ok(body)
}
pub(super) fn run(ctx: &Context, api: &Api, op: &str) -> Result<()> {
    let a = ctx.args;
    let kind = match op {
        "invoice" => "invoice",
        "credit-note" => "creditNote",
        "document" => a.get("type").unwrap_or_default(),
        _ => return Err(invalid("Unknown document type")),
    };
    if !a.has("dry-run") {
        let operation = if op == "document" {
            format!("send a {kind}")
        } else {
            format!("send {op} {}", a.get("number").unwrap_or_default())
        };
        writable(ctx, &operation)?;
    }
    let company = api.company(a)?;
    let company_path = || match company.as_ref() {
        Some(Value::String(id)) => segment(id, "company id"),
        None | Some(Value::Null) => {
            let value = if company.is_none() {
                "undefined"
            } else {
                "null"
            };
            Err(Error(
                "UNKNOWN_ERROR",
                format!("{value} is not an object (evaluating 'value.trim')"),
            ))
        }
        _ => Err(Error(
            "UNKNOWN_ERROR",
            "value.trim is not a function. (In 'value.trim()', 'value.trim' is undefined)".into(),
        )),
    };
    let customer = if let Some(s) = a.get("customer") {
        api.get(&format!("customers/{}", segment(s, "customer id")?))?["customer"].clone()
    } else {
        Value::Null
    };
    let doc = if op != "document" {
        invoice(a, kind, &customer)?
    } else {
        prepared(a)?
    };
    let mut body = envelope(a)?;
    body["documentType"] = kind.into();
    body["document"] = doc;
    if body.get("recipient").is_none() {
        let to = items(&customer, "peppolAddresses").first().ok_or_else(|| {
            invalid("No recipient\nSuggestion: Give --to <peppol address>, or --email-only with --email-to")
        })?;
        body["recipient"] = check_address(&js_label(to), "The customer's Peppol address")?.into();
    }
    if a.has("dry-run") {
        if kind == "xml" {
            return Err(invalid(
                "--dry-run cannot generate a raw XML document: there is nothing to generate",
            ));
        }
        body.as_object_mut().unwrap().shift_remove("email");
        let v = api.call("POST", &format!("{}/generate", company_path()?), body)?;
        if a.has("json") {
            print(a, v)
        } else {
            println!("{}", text(&v, "xml").trim_end_matches(js_space))
        }
        return Ok(());
    }
    api.confirm(a, &format!("send a {kind}"))?;
    let key = a.get("idempotency-key").map(str::to_owned).or_else(|| {
        let doc = &body["document"];
        let number = match op {
            "invoice" => doc["invoiceNumber"].as_str(),
            "credit-note" => doc["creditNoteNumber"].as_str(),
            _ => ["invoiceNumber", "creditNoteNumber", "id"]
                .iter()
                .find_map(|k| doc[*k].as_str()),
        };
        number.filter(|n| !n.is_empty()).map(|n| {
            let id = company
                .as_ref()
                .map(js_label)
                .unwrap_or_else(|| "undefined".into());
            format!("agentio:{id}:{kind}:{n}")
                .encode_utf16()
                .map(|c| {
                    if (33..=126).contains(&c) {
                        c as u8 as char
                    } else {
                        '_'
                    }
                })
                .take(255)
                .collect()
        })
    });
    if let Some(k) = &key
        && (!(1..=255).contains(&k.len())
            || k.contains('"')
            || !k.bytes().all(|b| (32..127).contains(&b)))
    {
        return Err(invalid(
            "--idempotency-key must be 1 to 255 printable ASCII characters, without double quotes",
        ));
    }
    let v = api.json(
        "POST",
        &format!("v1/{}/send", company_path()?),
        body,
        key.as_deref(),
    )?;
    print(a, v);
    Ok(())
}
#[test]
fn amounts() {
    assert_eq!(
        line("name=Work, December,price=420.00,vat=21,qty=3").unwrap(),
        json!({"name":"Work, December","quantity":"3","netPriceAmount":"420.00","vat":{"percentage":"21"}})
    );
    assert!(line("name=X,price=1e2,vat=20").is_err());
    assert!(line("name=X,price=2,vat=20,qty=1,quantity=2").is_err());
}
