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
    let mut out = select(
        v,
        "id currency account_id state reason error_message reference transfer_reason_code",
    );
    out["amount"] = v["amount"].get("amount").cloned().unwrap_or(json!(0));
    copy(&mut out, "currency", &v["amount"]["currency"]);
    for (k, f) in [
        ("counterparty_id", "counterpartyId"),
        ("account_id", "counterpartyAccountId"),
        ("card_id", "counterpartyCardId"),
    ] {
        copy(&mut out, f, &v["receiver"][k])
    }
    let c = &v["current_charge_options"];
    if c.is_object() {
        let mut charge = select(c, "rate");
        for k in ["from", "to", "fee"] {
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
            let mut out = select(
                v,
                "id state created_at updated_at counterparty_name request_id expiry_date account_id amount currency url reference transfer_reason_code counterparty_id transaction_id cancellation_reason",
            );
            out["saveCounterparty"] = json!(v["save_counterparty"] == true);
            out["payoutMethods"] = json!(items(v, "payout_methods"));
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
            let mut out = select(
                v,
                "id state expense_date completed_at description category transaction_id currency",
            );
            let money = if v["spent_amount"].is_object() {
                &v["spent_amount"]
            } else {
                &v["amount"]
            };
            let amount = money.get("amount").unwrap_or(&v["amount"]);
            if amount.is_number() {
                out["amount"] = amount.clone()
            }
            copy(&mut out, "currency", &money["currency"]);
            if out["category"].is_null()
                && let Some(s) = items(v, "splits")
                    .iter()
                    .find_map(|x| x["category"]["name"].as_str())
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
fn row(fields: &[&str]) {
    println!(
        "{}",
        fields
            .iter()
            .map(|s| if s.contains(['"', ',', '\n']) {
                format!("\"{}\"", s.replace('"', "\"\""))
            } else {
                s.to_string()
            })
            .collect::<Vec<_>>()
            .join(",")
    )
}
pub(super) fn csv(op: &str, rows: &[Value]) {
    let amount = |v: &Value| {
        v["amount"]
            .as_f64()
            .map(|n| format!("{n:.2}"))
            .unwrap_or_default()
    };
    if op == "transactions" {
        println!(
            "date,transaction_id,leg_id,type,state,amount,currency,description,merchant,reference,account_id,counterparty_id"
        );
        for t in rows {
            for l in items(t, "legs") {
                row(&[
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
                ])
            }
        }
    } else {
        println!(
            "date,expense_id,state,amount,currency,merchant,category,description,spender,transaction_id,receipt_count,receipt_ids"
        );
        for v in rows {
            let ids = items(v, "receiptIds");
            row(&[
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
            ])
        }
    }
}
fn download(
    api: &Api,
    expense: &str,
    receipt: &str,
    dir: &str,
    bulk: bool,
) -> Result<std::path::PathBuf> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .max_redirects(0)
        .timeout_global(Some(std::time::Duration::from_secs(60)))
        .build()
        .into();
    let url = format!(
        "{}/expenses/{}/receipts/{}/content",
        api.base,
        segment(expense)?,
        segment(receipt)?
    );
    let mut r = agent
        .get(url)
        .header("Authorization", format!("Bearer {}", api.token))
        .call()
        .map_err(|_| Error("API_ERROR", "Receipt download failed".into()))?;
    if !r.status().is_success() {
        return Err(malformed());
    }
    let header = |k: &str| {
        r.headers()
            .get(k)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
    };
    let ext = match header("content-type").split(';').next().unwrap_or_default() {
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
    let mut name = header("content-disposition")
        .split(';')
        .filter_map(|s| s.trim().strip_prefix("filename="))
        .map(|s| s.trim_matches('"'))
        .find(|s| {
            !matches!(*s, "" | "." | "..")
                && !s.contains(['/', '\\'])
                && !s.contains(char::is_control)
        })
        .map(String::from)
        .unwrap_or_else(|| format!("{}.{ext}", enc(receipt)));
    if bulk {
        name = format!("{}-{name}", enc(expense))
    }
    std::fs::create_dir_all(dir)?;
    let mut f = tempfile::NamedTempFile::new_in(dir)?;
    std::io::copy(
        &mut r.body_mut().with_config().limit(128 * 1024 * 1024).reader(),
        &mut f,
    )?;
    let file = std::path::Path::new(&name);
    for i in 1..=10000 {
        let path = std::path::Path::new(dir).join(if i == 1 {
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
    let mut count = 0;
    let mut failed = 0;
    for row in rows {
        for rid in items(row, "receiptIds").iter().filter_map(Value::as_str) {
            if a.get("receipt").is_some_and(|s| s != rid) {
                continue;
            }
            match download(api, text(row, "id"), rid, dir, bulk) {
                Ok(path) => {
                    count += 1;
                    if !bulk {
                        println!("{}", path.display())
                    }
                }
                Err(e) if bulk => {
                    failed += 1;
                    eprintln!("Failed to download receipt {rid}: {}", e.1)
                }
                Err(e) => return Err(e),
            }
        }
    }
    if bulk {
        eprintln!("Downloaded {count} receipt(s) to {dir}, {failed} failed")
    } else if count == 0 {
        if a.has("receipt") {
            return Err(Error("NOT_FOUND", "Receipt not found".into()));
        }
        println!("No receipts found")
    }
    Ok(())
}
