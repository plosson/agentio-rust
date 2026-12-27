use super::*;
pub(super) fn number(v: &Value) -> Option<&str> {
    ["invoiceNumber", "creditNoteNumber", "id"]
        .iter()
        .find_map(|k| v[*k].as_str().filter(|s| !s.is_empty()))
}
fn next(s: &str) -> Option<String> {
    let end = s.rfind(|c: char| c.is_ascii_digit())? + 1;
    let start = s[..end]
        .trim_end_matches(|c: char| c.is_ascii_digit())
        .len();
    let mut digits = s.as_bytes()[start..end].to_vec();
    let mut carry = true;
    for d in digits.iter_mut().rev() {
        if *d == b'9' {
            *d = b'0'
        } else {
            *d += 1;
            carry = false;
            break;
        }
    }
    if carry {
        digits.insert(0, b'1')
    }
    Some(format!(
        "{}{}{}",
        &s[..start],
        String::from_utf8(digits).unwrap(),
        &s[end..]
    ))
}
pub(super) fn date<'a>(raw: &'a str, flag: &str) -> Result<&'a str> {
    let s = raw.trim_matches(js_space);
    // Bun checks ISO syntax and Date.parse accepts days 01..31, including
    // short-month overflows. Pass the original date through to the API.
    let bytes = s.as_bytes();
    if bytes.len() != 10
        || !bytes.iter().enumerate().all(|(i, b)| match i {
            4 | 7 => *b == b'-',
            _ => b.is_ascii_digit(),
        })
        || !matches!(s[5..7].parse::<u8>(), Ok(1..=12))
        || !matches!(s[8..].parse::<u8>(), Ok(1..=31))
    {
        return Err(invalid(format!(
            "--{flag} must be a date as YYYY-MM-DD, not \"{raw}\""
        )));
    }
    Ok(s)
}
fn all(api: &Api, mut params: Vec<(&str, String)>, progress: bool) -> Result<Vec<Value>> {
    let mut rows = vec![];
    for page in 1u64.. {
        params.push(("page", page.to_string()));
        params.push(("limit", "200".into()));
        let v = api.get(&query("documents", &params))?;
        params.pop();
        params.pop();
        let documents = v["documents"].as_array().ok_or_else(|| {
            Error(
                "UNKNOWN_ERROR",
                "Spread syntax requires ...iterable not be null or undefined".into(),
            )
        })?;
        let p = required_field(&v, "pagination", "answer.pagination.totalPages")?;
        let total = p
            .get("totalPages")
            .map(provider_number)
            .filter(|n| n.is_finite())
            .ok_or_else(|| config("Invalid pagination"))?;
        rows.extend_from_slice(documents);
        if progress {
            eprintln!(
                "  [page {page}/{}] {} of {}",
                js_field(p, "totalPages"),
                rows.len(),
                js_field(p, "total")
            )
        }
        if page as f64 >= total {
            return Ok(rows);
        }
    }
    unreachable!()
}
fn created_at(row: &Value) -> f64 {
    dates::date_millis(&js_field(row, "createdAt")).map_or(f64::NAN, |ms| ms as f64)
}
fn latest(api: &Api, a: &Args, op: &str) -> Result<()> {
    let kind = match a.get("type").unwrap_or("invoice") {
        "invoice" => "invoice",
        "credit-note" => "creditNote",
        _ => return Err(invalid("--type must be invoice or credit-note")),
    };
    let id = api.company(a)?;
    let mut params = vec![];
    if let Some(id) = &id {
        params.push(("companyId", js_label(id)));
    }
    params.extend([
        ("direction", "outgoing".into()),
        ("type", kind.into()),
        ("excludeAttachments", "true".into()),
    ]);
    let list = all(api, params, false)?;
    // A strict comparison keeps the first result on ties and when Date.parse
    // produces NaN. API timestamps sometimes include sub-millisecond digits.
    let mut last: Option<&Value> = None;
    for row in &list {
        if let Some(best) = last {
            if row.is_null() {
                return Err(Error(
                    "UNKNOWN_ERROR",
                    "null is not an object (evaluating 'document.createdAt')".into(),
                ));
            }
            if created_at(row) > created_at(best) {
                last = Some(row);
            }
        } else if js_truthy(row) {
            last = Some(row);
        }
    }
    let num = last.and_then(|r| number(&r["parsed"]));
    let doc = last.map(|r| {
        let mut summary = json!({});
        for key in ["id", "number", "createdAt", "receiverId", "deliveryStatus"] {
            match key {
                "number" => summary[key] = json!(num),
                "deliveryStatus" => summary[key] = r[key].clone(),
                _ if r.get(key).is_some() => summary[key] = r[key].clone(),
                _ => (),
            }
        }
        summary
    });
    let next = num.and_then(next);
    if op == "last" {
        if doc.is_none() && !a.has("json") {
            println!("No outgoing document of this type yet.")
        } else {
            print(a, json!({"document":doc}))
        }
    } else if a.has("json") {
        let mut result = json!({});
        if let Some(id) = id {
            result["companyId"] = id;
        }
        result["type"] = kind.into();
        result["last"] = json!(doc);
        result["nextNumber"] = json!(next);
        print(a, result)
    } else {
        let r =
            last.ok_or_else(|| Error("NOT_FOUND", "No outgoing document of this type yet\nSuggestion: Choose the first number yourself".into()))?;
        let next = next.ok_or_else(|| {
            Error(
                "NOT_FOUND",
                format!("The last number, {}, has no digits to count on\nSuggestion: Choose the next number yourself",num.unwrap_or("null")),
            )
        })?;
        eprintln!("Last: {} ({})", num.unwrap(), text(r, "createdAt"));
        println!("{next}")
    }
    Ok(())
}
fn list(api: &Api, a: &Args, inbox: bool) -> Result<()> {
    let mut params = vec![];
    if a.has("company")
        && let Some(id) = api.company(a)?
    {
        params.push(("companyId", js_label(&id)))
    }
    let result = if inbox {
        let v = api.get(&query("inbox", &params))?;
        json!({"documents":list_value(v,"documents")})
    } else {
        for (flag, k) in [
            ("direction", "direction"),
            ("type", "type"),
            ("unread", "isUnread"),
            ("delivery-status", "deliveryStatus"),
            ("label", "labelId"),
            ("from", "from"),
            ("to", "to"),
            ("search", "search"),
        ] {
            if let Some(s) = a.get(flag) {
                if flag == "direction" && !matches!(s, "incoming" | "outgoing")
                    || flag == "delivery-status" && !matches!(s, "pending" | "delivered" | "failed")
                {
                    return Err(invalid(if flag == "direction" {
                        "--direction must be one of: incoming, outgoing"
                    } else {
                        "--delivery-status must be one of: pending, delivered, failed"
                    }));
                }
                let value = match flag {
                    "from" | "to" => date(s, flag)?,
                    "unread" => "true",
                    _ => s,
                };
                params.push((k, value.to_owned()))
            }
        }
        params.push(("excludeAttachments", "true".into()));
        if a.has("all") {
            json!({"documents":all(api,params,true)?})
        } else {
            paging(a, &mut params)?;
            api.get(&query("documents", &params))?
        }
    };
    if inbox {
        let length = list_length(&result["documents"]);
        if provider_number(&length) > 200.0 {
            eprintln!(
                "{} unread documents: mark the processed ones read, or page with documents list --unread",
                js_label(&length)
            )
        }
    }
    if a.has("json") {
        print(a, result);
        return Ok(());
    }
    let rows = required_field(&result, "documents", "documents.length")?;
    print_rows(rows, "No documents.", |r| {
        if r.is_null() {
            return Err(Error(
                "UNKNOWN_ERROR",
                "null is not an object (evaluating 'document.direction')".into(),
            ));
        }
        let date = match required_field(r,"createdAt","document.createdAt.slice")? {
            Value::String(s) => String::from_utf16_lossy(&s.encode_utf16().take(10).collect::<Vec<_>>()),
            Value::Array(values) => js_join(&values[..values.len().min(10)], ","),
            _ => return Err(Error("UNKNOWN_ERROR", "document.createdAt.slice is not a function. (In 'document.createdAt.slice(0, 10)', 'document.createdAt.slice' is undefined)".into())),
        };
        let counterparty = if r["direction"] == "incoming" {
            "senderId"
        } else {
            "receiverId"
        };
        println!(
            "{}  {}  {}  {}  {}  {}  {}  {}",
            cell(&r["id"]),
            date,
            cell(&r["direction"]),
            cell(&r["type"]),
            number(&r["parsed"]).unwrap_or("-"),
            cell(&r[counterparty]),
            cell(&r["deliveryStatus"]),
            if js_truthy(&r["readAt"]) {
                "read"
            } else {
                "unread"
            }
        );
        Ok(())
    })?;
    if !inbox && !a.has("all") {
        let p = required_field(&result, "pagination", "answer.pagination.page")?;
        eprintln!(
            "Page {} of {} ({} documents)",
            js_field(p, "page"),
            js_field(p, "totalPages"),
            js_field(p, "total")
        )
    }
    Ok(())
}
pub(super) fn run(ctx: &Context, api: &Api, op: &str) -> Result<()> {
    let a = ctx.args;
    if matches!(op, "last" | "next-number") {
        return latest(api, a, op);
    }
    if matches!(op, "list" | "inbox") {
        return list(api, a, op == "inbox");
    }
    let id = a.arg(0)?;
    let path = || segment(id, "document id").map(|id| format!("documents/{id}"));
    let v = match op {
        "get" => {
            let answer = api.get(&path()?)?;
            if a.has("xml") {
                let d = required_field(&answer, "document", "document.xml")?;
                if !js_truthy(&d["xml"]) {
                    return Err(Error(
                        "NOT_FOUND",
                        format!("Document {id} has no stored XML"),
                    ));
                }
                let xml = d["xml"].as_str().ok_or_else(|| {
                    Error("UNKNOWN_ERROR", concat!(
                        "document.xml.endsWith is not a function. ",
                        "(In 'document.xml.endsWith(`\n`)', 'document.xml.endsWith' is undefined)"
                    ).into())
                })?;
                print!("{xml}");
                if !xml.ends_with('\n') {
                    println!()
                }
                return Ok(());
            }
            let Some(document) = answer.get("document") else {
                println!("undefined");
                return Ok(());
            };
            document.clone()
        }
        "mark-read" => {
            writable(
                ctx,
                &format!(
                    "mark {} document(s) {}",
                    a.pos.len(),
                    if a.has("unread") { "unread" } else { "read" }
                ),
            )?;
            let read = !a.has("unread");
            for raw in &a.pos {
                let id = segment(raw, "document id")?;
                api.call(
                    "POST",
                    &format!("documents/{id}/mark-as-read"),
                    json!({"read":read}),
                )?;
            }
            json!({"marked":a.pos,"read":read})
        }
        "label" | "unlabel" => {
            writable(ctx, &format!("{op} document {id}"))?;
            api.call(
                if op == "label" { "POST" } else { "DELETE" },
                &format!("{}/labels/{}", path()?, segment(a.arg(1)?, "label id")?),
                Value::Null,
            )?
        }
        "delete" => {
            writable(ctx, &format!("delete document {id}"))?;
            api.confirm(a, "delete a document")?;
            api.call("DELETE", &path()?, Value::Null)?
        }
        "download" | "render" => {
            let (suffix, ext, mime) = if op == "download" {
                let pdf = match a.get("pdf").unwrap_or("never") {
                    s @ ("always" | "never") => s,
                    "when-missing" => "when_no_pdf_attachment",
                    _ => return Err(invalid("Invalid --pdf")),
                };
                (
                    format!("download-package?generatePdf={pdf}"),
                    "zip",
                    "application/zip",
                )
            } else {
                match a.get("as").unwrap_or("pdf") {
                    "pdf" => ("render/pdf".into(), "pdf", "application/pdf"),
                    "html" => ("render/html".into(), "html", "text/html"),
                    _ => return Err(invalid("Invalid --as")),
                }
            };
            let body = api.send(
                "GET",
                &format!("v1/{}/{suffix}", path()?),
                Value::Null,
                None,
                mime,
            )?;
            // Finish the transfer before opening the destination or writing
            // stdout. Large archives spill to disk outside the JSON limit.
            let mut staged = crate::attachment::stage_download(body.into_reader())?;
            let default = format!(
                "{}.{ext}",
                Path::new(id)
                    .file_name()
                    .ok_or_else(|| invalid("Invalid name"))?
                    .to_string_lossy()
            );
            let out = a.get("out").unwrap_or(&default);
            if out == "-" {
                std::io::copy(&mut staged, &mut std::io::stdout().lock())?;
            } else {
                let path = Path::new(out);
                let size = if a.get("out").is_some() {
                    crate::attachment::ensure_parent(path)?;
                    crate::attachment::write_staged(path, staged)?
                } else {
                    crate::attachment::save(path, staged)?
                };
                eprintln!("Wrote {out} ({size} bytes)")
            }
            return Ok(());
        }
        _ => return Err(invalid("Unknown document command")),
    };
    print(a, v);
    Ok(())
}
#[test]
fn numbering() {
    assert_eq!(next("INV-2025-009a").as_deref(), Some("INV-2025-010a"));
    assert_eq!(next("帳99").as_deref(), Some("帳100"));
    assert!(next("none").is_none())
}
