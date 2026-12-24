use super::*;
use documents::date;
pub(super) fn address(raw: &str) -> Result<&str> {
    let s = raw.trim();
    if s.split_once(':').is_some_and(|(k, v)| {
        (1..=10).contains(&k.len())
            && k.bytes().all(|b| b.is_ascii_alphanumeric())
            && !v.is_empty()
            && !v.contains(':')
            && !v.contains(char::is_whitespace)
    }) {
        Ok(s)
    } else {
        Err(invalid(
            "Expected a Peppol address in scheme:identifier form",
        ))
    }
}
fn amount(raw: &str) -> Result<&str> {
    let s = raw.strip_prefix('-').unwrap_or(raw);
    if s.matches('.').count() > 1
        || !s
            .split('.')
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(invalid(format!("Invalid decimal amount: {raw}")));
    }
    Ok(raw)
}
fn line(raw: &str) -> Result<Value> {
    let mut pairs = Vec::<(&str, String)>::new();
    for part in raw.split(',') {
        if let Some((key, value)) = part.split_once('=') {
            let k = match key.trim().to_ascii_lowercase().as_str() {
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
                pairs.push((k, value.into()));
                continue;
            }
        }
        let (_, value) = pairs
            .last_mut()
            .ok_or_else(|| invalid("--line needs key=value"))?;
        value.push(',');
        value.push_str(part)
    }
    let mut v = json!({});
    for (k, val) in pairs {
        if v.get(k).is_some() {
            return Err(invalid(format!("Duplicate {k} in --line")));
        }
        v[k] = val.trim().into()
    }
    if text(&v, "name").is_empty() {
        return Err(invalid("--line needs a name"));
    }
    if v["quantity"].is_null() {
        v["quantity"] = "1".into()
    }
    for k in ["quantity", "netPriceAmount", "vat"] {
        amount(text(&v, k))?;
    }
    v["vat"] = json!({"percentage":v["vat"]});
    if let Some(cat) = v.as_object_mut().unwrap().shift_remove("category") {
        v["vat"]["category"] = cat.as_str().unwrap_or_default().to_uppercase().into()
    }
    Ok(v)
}
fn invoice(a: &Args, kind: &str, customer: &Value) -> Result<Value> {
    let mut doc = input(a, "document", false)?;
    let num = required(a, "number")?;
    let k = if kind == "invoice" {
        "invoiceNumber"
    } else {
        "creditNoteNumber"
    };
    if doc.get(k).is_some_and(|s| s != num) {
        return Err(invalid("The document number differs from --number"));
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
            ("buyer-email", "email"),
        ],
    );
    if let Some(s) = a.get("buyer-country") {
        buyer["country"] = code(s, 2)?.into()
    }
    let missing = ["name", "street", "city", "postalZone", "country"]
        .into_iter()
        .filter(|k| text(&buyer, k).is_empty())
        .collect::<Vec<_>>();
    if !missing.is_empty() {
        return Err(invalid(format!("The buyer needs {}", missing.join(", "))));
    }
    doc["buyer"] = buyer;
    if let Some(lines) = a.flags.get("line") {
        doc["lines"] = Value::Array(lines.iter().map(|s| line(s)).collect::<Result<_>>()?)
    }
    if items(&doc, "lines").is_empty() {
        return Err(invalid("The document needs at least one line"));
    }
    fields(
        a,
        &mut doc,
        &[
            ("note", "note"),
            ("buyer-ref", "buyerReference"),
            ("po", "purchaseOrderReference"),
        ],
    );
    for (flag, k) in [("issue-date", "issueDate"), ("due-date", "dueDate")] {
        if let Some(s) = a.get(flag) {
            doc[k] = date(s)?.into()
        }
    }
    if let Some(s) = a.get("currency") {
        doc["currency"] = code(s, 3)?.into()
    }
    if let Some(refs) = a.flags.get("invoice-ref") {
        let mut out = vec![];
        for s in refs {
            let mut parts = s.splitn(2, '@');
            let id = parts.next().unwrap().trim();
            if id.is_empty() {
                return Err(invalid("Missing invoice reference"));
            }
            let mut v = json!({"id":id});
            if let Some(dt) = parts.next() {
                v["issueDate"] = date(dt)?.into()
            }
            out.push(v)
        }
        doc["invoiceReferences"] = out.into()
    }
    if let Some(paths) = a.flags.get("attach") {
        let mut attachments = items(&doc, "attachments").to_vec();
        for (i, s) in paths.iter().enumerate() {
            let path = Path::new(s);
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
                _ => return Err(invalid("Unsupported Peppol attachment type")),
            };
            attachments.push(json!({"id":format!("attachment-{}",i+1),"filename":path.file_name().unwrap().to_string_lossy(),"mimeCode":mime,"embeddedDocument":STANDARD.encode(std::fs::read(path)?)}))
        }
        doc["attachments"] = attachments.into()
    }
    Ok(doc)
}
fn email(s: &str) -> Result<&str> {
    if s.contains(char::is_whitespace)
        || !s
            .split_once('@')
            .is_some_and(|(n, d)| !n.is_empty() && d.contains('.') && !d.contains('@'))
    {
        return Err(invalid("Invalid email address"));
    }
    Ok(s)
}
fn envelope(a: &Args, customer: &Value) -> Result<Value> {
    let mut body = json!({});
    if a.has("email-only") {
        if a.has("to") || !a.has("email-to") {
            return Err(invalid(
                "--email-only needs --email-to and cannot be combined with --to",
            ));
        }
        body["recipient"] = Value::Null
    } else {
        let to = a
            .get("to")
            .or_else(|| customer["peppolAddresses"][0].as_str())
            .ok_or_else(|| invalid("No recipient"))?;
        body["recipient"] = address(to)?.into()
    }
    if let Some(list) = a.flags.get("email-to") {
        let mut e = json!({"to":list.iter().map(|s|email(s)).collect::<Result<Vec<_>>>()?});
        if let Some(when) = a
            .get("email-when")
            .or_else(|| (!a.has("email-only")).then_some("on_peppol_failure"))
        {
            if !matches!(when, "always" | "on_peppol_failure") {
                return Err(invalid("Invalid --email-when"));
            }
            e["when"] = when.into()
        }
        if let Some(s) = a.get("email-subject") {
            e["subject"] = s.into()
        }
        if let Some(s) = a.get("email-reply-to") {
            e["replyTo"] = email(s)?.into()
        }
        if let Some(file) = a.get("email-html-body-file") {
            if a.has("email-html-body") {
                return Err(invalid("Choose one email HTML body source"));
            }
            let html = services::input(file)?;
            e["htmlBody"] = html
                .strip_suffix("\r\n")
                .or_else(|| html.strip_suffix('\n'))
                .unwrap_or(&html)
                .into()
        } else if let Some(s) = a.get("email-html-body") {
            e["htmlBody"] = s.into()
        }
        body["email"] = e;
    } else if a.flags.keys().any(|k| k.starts_with("email-")) {
        return Err(invalid("Email options need --email-to"));
    }
    if let Some(v) = a.get("pdf") {
        if !matches!(v, "always" | "never") {
            return Err(invalid("--pdf must be always or never"));
        }
        body["pdfGeneration"] = json!({"enabled":v=="always"})
    }
    if a.has("doctype-id") != a.has("process-id") {
        return Err(invalid("--doctype-id and --process-id go together"));
    }
    fields(
        a,
        &mut body,
        &[("doctype-id", "doctypeId"), ("process-id", "processId")],
    );
    Ok(body)
}
pub(super) fn run(ctx: &Context, api: &Api, op: &str) -> Result<()> {
    let a = ctx.args;
    let kind = match op {
        "invoice" => "invoice",
        "credit-note" => "creditNote",
        "document" => required(a, "type")?,
        _ => return Err(invalid("Unknown document type")),
    };
    if !matches!(
        kind,
        "invoice"
            | "creditNote"
            | "selfBillingInvoice"
            | "selfBillingCreditNote"
            | "messageLevelResponse"
            | "invoiceResponse"
            | "xml"
    ) {
        return Err(invalid("Invalid document type"));
    }
    if a.get("email-html-body-file") == Some("-")
        && ["body", "document"].iter().any(|k| a.get(k) == Some("-"))
    {
        return Err(invalid("Cannot read two inputs from stdin"));
    }
    if !a.has("dry-run") {
        let operation = if op == "document" {
            format!("send a {kind}")
        } else {
            format!("send {op} {}", required(a, "number")?)
        };
        writable(ctx, &operation)?;
        api.confirm(a, &format!("send a {kind}"))?
    }
    let id = api.company(a)?;
    let customer = if let Some(s) = a.get("customer") {
        api.get(&format!("customers/{}", segment(s)?))?["customer"].clone()
    } else {
        Value::Null
    };
    let doc = if op != "document" {
        invoice(a, kind, &customer)?
    } else if kind == "xml" {
        services::input(required(a, "body")?)?.into()
    } else {
        input(a, "body", false)?
    };
    let mut body = envelope(a, &customer)?;
    body["documentType"] = kind.into();
    body["document"] = doc;
    if a.has("dry-run") {
        if kind == "xml" {
            return Err(invalid("--dry-run cannot generate a raw XML document"));
        }
        body.as_object_mut().unwrap().shift_remove("email");
        let v = api.call("POST", &format!("{}/generate", segment(&id)?), body)?;
        if a.has("json") {
            print(a, v)
        } else {
            println!("{}", text(&v, "xml").trim_end())
        }
        return Ok(());
    }
    let key = a.get("idempotency-key").map(str::to_owned).or_else(|| {
        documents::number(&body["document"]).map(|n| {
            format!("agentio:{id}:{kind}:{n}")
                .chars()
                .map(|c| if c.is_ascii_graphic() { c } else { '_' })
                .take(255)
                .collect()
        })
    });
    if let Some(k) = &key
        && (!(1..=255).contains(&k.len())
            || k.contains('"')
            || !k.bytes().all(|b| (32..127).contains(&b)))
    {
        return Err(invalid("Invalid --idempotency-key"));
    }
    let v = api
        .json(
            "POST",
            &format!("v1/{}/send", segment(&id)?),
            body,
            key.as_deref(),
        )
        .map_err(|mut e| {
            e.1.push_str(
                "\nCheck delivery status before retrying. Reuse the same idempotency key.",
            );
            e
        })?;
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
