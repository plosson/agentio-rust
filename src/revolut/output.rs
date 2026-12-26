use super::*;
fn select(v: &Value, keys: &str) -> Value {
    let mut out = json!({});
    for key in keys.split_whitespace() {
        if let Some(x) = v.get(key) {
            let mut parts = key.split('_');
            let mut name = parts.next().unwrap().to_string();
            for part in parts {
                name.push_str(&part[..1].to_uppercase());
                name.push_str(&part[1..])
            }
            out[name] = x.clone()
        }
    }
    out
}
fn extend(out: &mut Value, v: &Value, keys: &str) {
    if let Value::Object(map) = select(v, keys) {
        out.as_object_mut().unwrap().extend(map)
    }
}
fn copy(v: &mut Value, key: &str, x: &Value) {
    if !x.is_null() {
        v[key] = x.clone()
    }
}
fn person(v: &Value) -> String {
    if let Some(s) = v.as_str() {
        return s.into();
    }
    if !text(v, "name").is_empty() {
        return text(v, "name").into();
    }
    format!("{} {}", text(v, "first_name"), text(v, "last_name"))
        .trim()
        .into()
}
fn payment(v: &Value) -> Value {
    let mut out = select(v, "id");
    out["amount"] = v["amount"]["amount"]
        .as_number()
        .cloned()
        .map(Value::Number)
        .unwrap_or(json!(0));
    if v["amount"]["currency"].is_null() {
        copy(&mut out, "currency", &v["currency"])
    } else {
        out["currency"] = v["amount"]["currency"].clone()
    }
    copy(&mut out, "accountId", &v["account_id"]);
    for (k, f) in [
        ("counterparty_id", "counterpartyId"),
        ("account_id", "counterpartyAccountId"),
        ("card_id", "counterpartyCardId"),
    ] {
        copy(&mut out, f, &v["receiver"][k])
    }
    extend(
        &mut out,
        v,
        "state reason error_message reference transfer_reason_code",
    );
    let c = &v["current_charge_options"];
    if c.is_object() {
        let mut charge = json!({});
        for k in ["from", "to", "fee"] {
            if k == "fee" {
                copy(&mut charge, "rate", &c["rate"])
            }
            for f in ["amount", "currency"] {
                copy(
                    &mut charge,
                    &format!("{k}{}{}", f[..1].to_uppercase(), &f[1..]),
                    &c[k][f],
                )
            }
        }
        out["charge"] = charge
    }
    out
}
pub(super) fn map(op: &str, v: &Value) -> Value {
    match op {
        "accounts" => select(
            v,
            "id name balance currency state public created_at updated_at",
        ),
        "transfer" => select(v, "id state created_at completed_at"),
        "drafts list" => select(v, "id title scheduled_for payments_count source"),
        "drafts get" => {
            let mut out = select(v, "title scheduled_for source");
            out["payments"] = items(v, "payments").iter().map(payment).collect();
            out
        }
        "links list" | "links get" => {
            let mut out = select(v, "id state created_at updated_at counterparty_name");
            out["saveCounterparty"] = json!(v["save_counterparty"] == true);
            extend(&mut out, v, "request_id expiry_date");
            out["payoutMethods"] = json!(items(v, "payout_methods"));
            extend(
                &mut out,
                v,
                "account_id amount currency url reference transfer_reason_code counterparty_id transaction_id cancellation_reason",
            );
            out
        }
        "transaction" | "transactions" => {
            let mut out = select(
                v,
                "id type state request_id reference reason_code created_at updated_at completed_at",
            );
            if v["merchant"].is_object() {
                out["merchant"] = select(&v["merchant"], "name city category_code country")
            }
            let name = person(&v["card"]);
            if !name.is_empty() {
                out["cardHolder"] = json!(name)
            }
            out["legs"]=items(v,"legs").iter().map(|l|{let mut d=select(l,"leg_id account_id amount currency bill_amount bill_currency description balance");for(k,f)in [("id","counterpartyId"),("account_id","counterpartyAccountId"),("type","counterpartyType")]{copy(&mut d,f,&l["counterparty"][k])}d}).collect();
            out
        }
        "expense" | "expenses" | "receipt" => {
            let mut out = select(v, "id state expense_date completed_at");
            let money = if v["spent_amount"].is_object() {
                &v["spent_amount"]
            } else {
                &v["amount"]
            };
            let amount = money.get("amount").unwrap_or(&v["amount"]);
            if amount.is_number() {
                out["amount"] = amount.clone()
            }
            if !money["currency"].is_null() {
                out["currency"] = money["currency"].clone()
            } else {
                extend(&mut out, v, "currency")
            }
            extend(&mut out, v, "description");
            copy(&mut out, "category", &v["category"]);
            if out["category"].is_null()
                && let Some(s) = items(v, "splits")
                    .iter()
                    .find_map(|x| x["category"]["name"].as_str().filter(|s| !s.is_empty()))
            {
                out["category"] = json!(s)
            }
            for (k, x) in [
                ("merchant", &v["merchant"]),
                (
                    "spender",
                    if v["payer"].is_null() {
                        &v["spender"]
                    } else {
                        &v["payer"]
                    },
                ),
            ] {
                if k == "spender" {
                    extend(&mut out, v, "transaction_id")
                }
                let name = person(x);
                if !name.is_empty() {
                    out[k] = json!(name)
                }
            }
            out["receiptIds"] = json!(items(v, "receipt_ids"));
            out
        }
        _ => {
            let mut out = select(
                v,
                "id name phone profile_type country state created_at updated_at",
            );
            out["accounts"]=items(v,"accounts").iter().map(|x|select(x,"id name bank_country currency type account_no iban sort_code routing_number bic recipient_charges")).collect();
            out
        }
    }
}
fn row(fields: &[&str]) -> String {
    fields
        .iter()
        .map(|s| {
            if s.contains(['"', ',', '\n']) {
                format!("\"{}\"", s.replace('"', "\"\""))
            } else {
                s.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(",")
}
pub(super) fn csv(op: &str, rows: &[Value]) -> String {
    let mut lines = vec![];
    let amount = |v: &Value| v["amount"].as_f64().map(display::fixed).unwrap_or_default();
    if op == "transactions" {
        lines.push(
            "date,transaction_id,leg_id,type,state,amount,currency,description,merchant,reference,account_id,counterparty_id".into()
        );
        for t in rows {
            for l in items(t, "legs") {
                lines.push(row(&[
                    t["completedAt"].as_str().unwrap_or(text(t, "createdAt")),
                    text(t, "id"),
                    text(l, "legId"),
                    text(t, "type"),
                    text(t, "state"),
                    &amount(l),
                    text(l, "currency"),
                    text(l, "description"),
                    text(&t["merchant"], "name"),
                    text(t, "reference"),
                    text(l, "accountId"),
                    text(l, "counterpartyId"),
                ]))
            }
        }
    } else {
        lines.push(
            "date,expense_id,state,amount,currency,merchant,category,description,spender,transaction_id,receipt_count,receipt_ids".into()
        );
        for v in rows {
            let ids = items(v, "receiptIds");
            lines.push(row(&[
                v["expenseDate"].as_str().unwrap_or(text(v, "completedAt")),
                text(v, "id"),
                text(v, "state"),
                &amount(v),
                text(v, "currency"),
                text(v, "merchant"),
                text(v, "category"),
                text(v, "description"),
                text(v, "spender"),
                text(v, "transactionId"),
                &ids.len().to_string(),
                &ids.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" "),
            ]))
        }
    }
    lines.join("\n")
}
fn filename(header: &str) -> Option<String> {
    let mut plain = None;
    for field in header.split(';') {
        let Some((key, value)) = field.trim().split_once('=') else {
            continue;
        };
        let encoded = key.trim().eq_ignore_ascii_case("filename*");
        let value = value.trim().trim_matches('"');
        let decoded;
        let name = if encoded {
            let Some(data) = value.splitn(3, '\'').nth(2) else {
                continue;
            };
            if data.match_indices('%').any(|(i, _)| {
                !data
                    .as_bytes()
                    .get(i + 1..i + 3)
                    .is_some_and(|s| s.iter().all(u8::is_ascii_hexdigit))
            }) {
                continue;
            }
            let Ok(s) = percent_encoding::percent_decode_str(data).decode_utf8() else {
                continue;
            };
            decoded = s;
            decoded.as_ref()
        } else if key.trim().eq_ignore_ascii_case("filename") {
            value.trim_matches(js_space)
        } else {
            continue;
        };
        let tail = name.rsplit(['/', '\\']).next().unwrap_or_default();
        if matches!(tail, "" | "." | "..") || tail.contains(char::is_control) {
            continue;
        }
        if encoded {
            return Some(tail.to_string());
        }
        plain.get_or_insert_with(|| tail.to_string());
    }
    plain
}
fn size(bytes: u64) -> String {
    let mut n = bytes as f64;
    let mut unit = "B";
    for next in ["KB", "MB", "GB"] {
        if n < 1024.0 {
            break;
        }
        unit = next;
        n /= 1024.;
    }
    format!("{} {unit}", (n * 10.).round() / 10.)
}
fn filename_id(id: &str) -> String {
    if id.contains(['/', '\\', ':']) || id.chars().any(char::is_control) {
        enc(id)
    } else {
        id.to_owned()
    }
}
fn download(
    api: &Api,
    expense: &str,
    receipt: &str,
    dir: &str,
    bulk: bool,
) -> Result<std::path::PathBuf> {
    let path = format!(
        "/expenses/{}/receipts/{}/content",
        segment(expense)?,
        segment(receipt)?
    );
    let mut r = api.request("GET", &path, &Value::Null, true)?;
    let header = |k: &str| {
        r.headers()
            .get(k)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
    };
    let ext = match header("content-type")
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "application/pdf" => "pdf",
        "image/jpeg" | "image/jpg" => "jpg",
        "image/png" => "png",
        "image/heic" => "heic",
        "image/heif" => "heif",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "image/tiff" => "tiff",
        _ => "bin",
    };
    let mut name = filename(header("content-disposition"))
        .unwrap_or_else(|| format!("{}.{ext}", filename_id(receipt)));
    if bulk {
        name = format!("{}-{name}", filename_id(expense))
    }
    let directory = crate::cli::paths::normalized(dir);
    let dir = if directory.as_os_str().is_empty() {
        std::path::Path::new(".")
    } else {
        directory.as_path()
    };
    std::fs::create_dir_all(dir)?;
    let mut f = tempfile::NamedTempFile::new_in(dir)?;
    std::io::copy(
        &mut r.body_mut().with_config().limit(128 * 1024 * 1024).reader(),
        &mut f,
    )
    .map_err(|e| crate::services::body_disconnect(&e).unwrap_or_else(|| e.into()))?;
    let file = std::path::Path::new(&name);
    for i in 1..=10000 {
        let path = directory.join(if i == 1 {
            name.clone()
        } else {
            format!(
                "{}-{i}{}",
                file.file_stem().unwrap_or_default().to_string_lossy(),
                file.extension()
                    .map(|s| format!(".{}", s.to_string_lossy()))
                    .unwrap_or_default()
            )
        });
        match f.persist_noclobber(&path) {
            Ok(_) => return Ok(path),
            Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => f = e.file,
            Err(e) => return Err(e.error.into()),
        }
    }
    Err(config("Too many duplicate receipt filenames"))
}
pub(super) fn receipts(api: &Api, a: &Args, rows: &[Value], dir: &str, bulk: bool) -> Result<()> {
    let total = rows
        .iter()
        .map(|row| {
            items(row, "receiptIds")
                .iter()
                .filter(|r| {
                    a.get("receipt")
                        .filter(|s| !s.is_empty())
                        .is_none_or(|id| *r == id)
                })
                .count()
        })
        .sum::<usize>();
    if bulk && total == 0 {
        eprintln!("No receipts to download");
        return Ok(());
    }
    if !bulk && total > 1 {
        println!("Downloading {total} receipt(s)...\n")
    }
    let mut count = 0;
    let mut failed = 0;
    for row in rows {
        for rid in items(row, "receiptIds").iter().filter_map(Value::as_str) {
            if a.get("receipt")
                .filter(|s| !s.is_empty())
                .is_some_and(|s| s != rid)
            {
                continue;
            }
            let expense = if bulk { text(row, "id") } else { a.arg(0)? };
            match download(api, expense, rid, dir, bulk) {
                Ok(path) => {
                    count += 1;
                    if !bulk {
                        let bytes = std::fs::metadata(&path)?.len();
                        println!(
                            "Downloaded: {}",
                            path.file_name().unwrap_or_default().to_string_lossy()
                        );
                        println!(
                            "  Path: {}",
                            path.strip_prefix(".").unwrap_or(&path).display()
                        );
                        println!("  Size: {}", size(bytes));
                        if total > 1 {
                            println!()
                        }
                    }
                }
                Err(e) if bulk => {
                    failed += 1;
                    eprintln!(
                        "Failed to download receipt {rid} of expense {}: {}",
                        text(row, "id"),
                        e.message()
                    )
                }
                Err(e) => return Err(e),
            }
        }
    }
    if bulk {
        let suffix = if failed > 0 {
            format!(", {failed} failed")
        } else {
            String::new()
        };
        eprintln!("Downloaded {count} receipt(s) to {dir}{suffix}")
    } else if count == 0 {
        if let Some(rid) = a.get("receipt").filter(|s| !s.is_empty()) {
            let id = a.arg(0)?;
            return Err(Error(
                "NOT_FOUND",
                format!(
                    "Expense {id} has no receipt \"{rid}\"\nSuggestion: Run: agentio revolut expense {id}"
                ),
            ));
        }
        println!("No receipts found")
    }
    Ok(())
}

#[test]
fn receipt_names_and_errors() {
    use tiny_http::{Header, Response, Server};
    assert_eq!(
        filename("attachment; filename=backup; FILENAME*=UTF-8''%2Ftmp%2FBill%201.pdf").as_deref(),
        Some("Bill 1.pdf")
    );
    assert_eq!(
        filename(r#"filename="..\other\ok.jpg"; filename*=UTF-8''%zz"#).as_deref(),
        Some("ok.jpg")
    );
    assert!(filename("filename*=UTF-8''%2e%2e").is_none());
    assert!(filename("filename*=UTF-8''%00bad").is_none());
    assert_eq!(size(1536), "1.5 KB");
    let server = Server::http("127.0.0.1:0").unwrap();
    let base = format!("http://{}", server.server_addr());
    let worker = std::thread::spawn(move || {
        for code in [200, 200, 403, 401] {
            let req = server
                .recv_timeout(std::time::Duration::from_secs(3))
                .unwrap()
                .unwrap();
            if code != 401 {
                assert_eq!(req.url(), "/expenses/exp/receipts/r/content")
            }
            req.respond(
                Response::from_string("fixture")
                    .with_status_code(code)
                    .with_header(
                        Header::from_bytes(
                            "Content-Disposition",
                            "attachment; filename=../file.jpg",
                        )
                        .unwrap(),
                    ),
            )
            .unwrap()
        }
    });
    let d = tempfile::tempdir().unwrap();
    let path = d.path().to_str().unwrap();
    let api = Api {
        base: &base,
        token: "fixture",
    };
    for name in ["file.jpg", "file-2.jpg"] {
        let file = download(&api, "exp", "r", path, false).unwrap();
        assert_eq!(file, d.path().join(name));
        assert_eq!(std::fs::read(file).unwrap(), b"fixture");
    }
    let err = download(&api, "exp", "r", path, false).unwrap_err();
    assert_eq!(err.0, "PERMISSION_DENIED");
    assert!(err.1.contains("read access to expenses"));
    let err = api.get("/accounts").unwrap_err();
    assert_eq!(err.0, "AUTH_FAILED");
    assert!(err.1.contains("re-authorise"));
    worker.join().unwrap()
}
