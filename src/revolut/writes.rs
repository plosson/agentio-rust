use super::*;
fn confirm(a: &Args, msg: String) -> Result<bool> {
    if a.has("force") {
        return Ok(true);
    }
    let yes = crate::cli::confirm(&format!("{msg}?"))?;
    if !yes {
        eprintln!("Cancelled")
    }
    Ok(yes)
}
fn fields(a: &Args, v: &mut Value, keys: &str) {
    for k in keys.split_whitespace() {
        if let Some(s) = a.get(k).filter(|s| !s.is_empty()) {
            v[k.replace('-', "_")] = json!(s)
        }
    }
}
fn required<'a>(a: &'a Args, k: &str) -> Result<&'a str> {
    a.get(k)
        .filter(|s| !s.trim_matches(js_space).is_empty())
        .ok_or_else(|| invalid(format!("Missing --{k}")))
}
fn describe(v: &Value) -> Result<String> {
    if js_truthy(&v["name"]) {
        Ok(format!(r#""{}""#, interpolate_field(v, "name")?))
    } else {
        Ok(interpolate_field(v, "id")?.into_owned())
    }
}
pub(super) fn payment_options(a: &Args) -> Result<(f64, Option<String>)> {
    if let Some(date) = a.get("on").filter(|s| !s.is_empty()) {
        let valid = date.len() == 10
            && date.bytes().enumerate().all(|(i, b)| {
                if i == 4 || i == 7 {
                    b == b'-'
                } else {
                    b.is_ascii_digit()
                }
            });
        if !valid {
            return Err(invalid(format!(
                r#"--on must be a date as YYYY-MM-DD, got "{date}""#
            )));
        }
    }
    let raw_amount = a.get("amount").unwrap_or_default();
    let amount = numeric_option(raw_amount)
        .filter(|n| n.is_finite() && *n > 0.)
        .ok_or_else(|| {
            invalid(format!(
                r#"--amount must be a positive number, got "{raw_amount}""#
            ))
        })?;
    let charge = a
        .get("charge-bearer")
        .filter(|s| !s.is_empty())
        .map(|s| s.trim_matches(js_space).to_lowercase());
    if charge
        .as_deref()
        .is_some_and(|s| !matches!(s, "shared" | "debtor"))
    {
        return Err(invalid(format!(
            "Unknown charge bearer \"{}\"\nSuggestion: Use shared (SHA, fees split) or debtor (OUR, you pay all fees)",
            a.get("charge-bearer").unwrap_or_default()
        )));
    }
    Ok((amount, charge))
}
pub(super) fn validate_counterparty(a: &Args) -> Result<()> {
    if required(a, "company-name").is_err()
        && (required(a, "first-name").is_err() || required(a, "last-name").is_err())
    {
        return Err(invalid(
            "A counterparty needs a name\nSuggestion: Pass --company-name, or both --first-name and --last-name",
        ));
    }
    if required(a, "iban").is_err() && required(a, "account-no").is_err() {
        return Err(invalid("Pass --iban or --account-no"));
    }
    Ok(())
}
fn pay(api: &Api, a: &Args) -> Result<Value> {
    let (amount, charge) = payment_options(a)?;
    let from = required(a, "from")?;
    let to = required(a, "to")?;
    let currency = required(a, "currency")?
        .trim_matches(js_space)
        .to_uppercase();
    let raw = api.call("accounts", "GET", "/accounts", Value::Null)?;
    let accounts = list_rows("accounts", raw.as_ref())?;
    let source = accounts
        .iter()
        .find(|x| x["id"] == from)
        .ok_or_else(|| Error("NOT_FOUND", format!("--from \"{from}\" is not one of your accounts\nSuggestion: Run: agentio revolut accounts")))?;
    if let Some(target) = accounts.iter().find(|x| x["id"] == to) {
        if a.get("to-account").is_some_and(|s| !s.is_empty())
            || a.get("to-card").is_some_and(|s| !s.is_empty())
        {
            return Err(invalid(
                "--to-account and --to-card only apply to counterparty payments",
            ));
        }
        if charge.is_some() || a.get("reason-code").is_some_and(|s| !s.is_empty()) {
            return Err(invalid(
                "--charge-bearer and --reason-code only apply to counterparty payments",
            ));
        }
        if a.get("on").is_some_and(|s| !s.is_empty())
            || a.get("title").is_some_and(|s| !s.is_empty())
        {
            return Err(invalid(format!(
                "--on and --title only apply to counterparty payments\nSuggestion: \"{to}\" is your own account, so the money moves immediately and there is no draft to schedule or name"
            )));
        }
        if source["currency"] != currency || target["currency"] != currency {
            return Err(invalid(format!(
                "Moving money between your own accounts needs a single currency: {} holds {}, {} holds {}, and --currency is {currency}\nSuggestion: Exchange the funds in the Revolut Business app first",
                describe(source)?,
                interpolate_field(source, "currency")?,
                describe(target)?,
                interpolate_field(target, "currency")?
            )));
        }
        // Even --force and JSON mode construct the summary before a
        // transfer. A conversion failure here must stop the POST.
        let summary = format!(
            "Move {} {currency} from {} to {} (your own account)",
            display::fixed(amount),
            describe(source)?,
            describe(target)?
        );
        if !confirm(a, summary.clone())? {
            return Ok(Value::Null);
        }
        let supplied = a
            .get("request-id")
            .map(|s| s.trim_matches(js_space))
            .filter(|s| !s.is_empty());
        let rid = supplied
            .map(String::from)
            .unwrap_or_else(crate::memory::uuid);
        let mut b = json!({"request_id":rid,"source_account_id":from,"target_account_id":to,"amount":amount,"currency":currency});
        fields(a, &mut b, "reference");
        let v = api
            .object("transfer", "/transfer", b)
            .map_err(|Error(k, msg)| {
                // Only a generated ID would otherwise be lost on disconnect.
                // Never echo a caller's request ID into the diagnostic.
                if k == "NETWORK_ERROR" && supplied.is_none() {
                    Error(
                        k,
                        format!(
                            "{msg}. Check the transaction status before retrying. Request ID {rid}"
                        ),
                    )
                } else {
                    Error(k, msg)
                }
            })?;
        let result = output::map("transfer", &v);
        if a.get("format") != Some("json") {
            display::payment(&result, &summary, true, |line| println!("{line}"))?;
        }
        return Ok(result);
    }
    let reference =
        required(a, "reference").map_err(|_| invalid("A payment draft requires --reference"))?;
    let cp = api.object(
        "counterparties get",
        &format!("/counterparty/{}", segment(to)?),
        Value::Null,
    )?;
    if cp["id"] != to {
        return Err(malformed());
    }
    let mut payment = json!({"account_id":from,"receiver":{"counterparty_id":to},"amount":amount,"currency":currency,"reference":reference});
    if let Some(s) = a.get("to-account").filter(|s| !s.is_empty()) {
        payment["receiver"]["account_id"] = json!(s)
    }
    if let Some(s) = a.get("to-card").filter(|s| !s.is_empty()) {
        payment["receiver"]["card_id"] = json!(s)
    }
    if let Some(s) = charge {
        payment["charge_bearer"] = json!(s)
    }
    if let Some(s) = a.get("reason-code").filter(|s| !s.is_empty()) {
        payment["transfer_reason_code"] = json!(s)
    }
    let mut b = json!({"payments":[payment]});
    fields(a, &mut b, "title");
    if let Some(s) = a.get("on").filter(|s| !s.is_empty()) {
        b["schedule_for"] = json!(s)
    }
    let v = api.object("drafts create", "/payment-drafts", b)?;
    let result = output::map("drafts create", &v);
    if a.get("format") != Some("json") {
        let when = a
            .get("on")
            .filter(|s| !s.is_empty())
            .map(|d| format!(", scheduled for {d}"))
            .unwrap_or_default();
        let summary = format!(
            "Drafted {} {currency} to {}{when}, from {}",
            display::fixed(amount),
            interpolate_field(&cp, "name")?,
            describe(source)?
        );
        display::payment(&result, &summary, false, |line| println!("{line}"))?;
    }
    Ok(result)
}
pub(super) fn execute(api: &Api, a: &Args, op: &str) -> Result<Value> {
    if op == "pay" {
        return pay(api, a);
    }
    if op == "counterparties add" {
        let mut b = json!({"bank_country":a.get("bank-country"),"currency":a.get("currency")});
        fields(a, &mut b, "company-name");
        if !b["company_name"].is_string() {
            b["individual_name"] =
                json!({"first_name":required(a,"first-name")?,"last_name":required(a,"last-name")?})
        }
        fields(
            a,
            &mut b,
            "iban bic account-no sort-code routing-number email phone",
        );
        return Ok(output::map(op, &api.object(op, "/counterparty", b)?));
    }
    let root = match op {
        "counterparties delete" => "counterparty",
        "drafts delete" => "payment-drafts",
        "links cancel" => "payout-links",
        _ => return Err(invalid("Unknown Revolut operation")),
    };
    let id = a.arg(0)?;
    let path = format!("/{root}/{}", segment(id)?);
    if !a.has("force") {
        let v = api.object(op, &path, Value::Null)?;
        let msg = match op {
            "links cancel" => {
                let amount = v
                    .get("amount")
                    .filter(|n| !n.is_null())
                    .ok_or_else(|| js_missing_object(v.get("amount"), "amount.toFixed"))?;
                let n = amount.as_f64().ok_or_else(|| Error("UNKNOWN_ERROR",
                    "amount.toFixed is not a function. (In 'amount.toFixed(2)', 'amount.toFixed' is undefined)".into()))?;
                format!(
                    "Cancel the {} {} payout link to {}",
                    display::fixed(n),
                    interpolate_field(&v, "currency")?,
                    interpolate_field(&v, "counterparty_name")?
                )
            }
            "drafts delete" => format!(
                "Delete payment draft {} ({} payment(s))",
                if js_truthy(&v["title"]) {
                    format!(r#""{}""#, interpolate_field(&v, "title")?)
                } else {
                    id.to_string()
                },
                items(&v, "payments").len()
            ),
            _ => format!(
                r#"Delete counterparty "{}" ({id})"#,
                interpolate_field(&v, "name")?
            ),
        };
        if !confirm(a, msg)? {
            return Ok(Value::Null);
        }
    }
    if op == "links cancel" {
        api.discard("POST", &format!("{path}/cancel"))?;
        println!("Cancelled payout link: {id}")
    } else {
        api.discard("DELETE", &path)?;
        println!(
            "Deleted {}: {id}",
            if op == "drafts delete" {
                "payment draft"
            } else {
                "counterparty"
            }
        )
    }
    Ok(Value::Null)
}
