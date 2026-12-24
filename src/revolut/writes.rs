use super::*;
fn confirm(a: &Args, msg: String) -> Result<bool> {
    if a.has("force") {
        return Ok(true);
    }
    let yes = matches!(
        prompt(&format!("{msg}? [y/N]"), false)?
            .to_lowercase()
            .as_str(),
        "yes" | "y"
    );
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
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| invalid(format!("Missing --{k}")))
}
fn pay(api: &Api, a: &Args) -> Result<Value> {
    let from = required(a, "from")?;
    let to = required(a, "to")?;
    let amount = required(a, "amount")?
        .parse::<f64>()
        .ok()
        .filter(|n| n.is_finite() && *n > 0.)
        .ok_or_else(|| invalid("--amount must be positive"))?;
    let currency = required(a, "currency")?.trim().to_uppercase();
    if let Some(date) = a.get("on") {
        chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d")
            .map_err(|_| invalid("--on must be YYYY-MM-DD"))?;
    }
    let charge = a.get("charge-bearer").map(|s| s.trim().to_lowercase());
    if charge
        .as_deref()
        .is_some_and(|s| !matches!(s, "shared" | "debtor"))
    {
        return Err(invalid("Expected shared or debtor"));
    }
    let raw = api.get("/accounts")?;
    let accounts = raw.as_array().ok_or_else(malformed)?;
    let source = accounts
        .iter()
        .find(|x| x["id"] == from)
        .ok_or_else(|| Error("NOT_FOUND", "Unknown source account".into()))?;
    if let Some(target) = accounts.iter().find(|x| x["id"] == to) {
        if [
            "to-account",
            "to-card",
            "reason-code",
            "title",
            "charge-bearer",
            "on",
        ]
        .iter()
        .any(|k| a.has(k))
        {
            return Err(invalid(
                "Draft options cannot be used for immediate transfers",
            ));
        }
        if source["currency"] != currency || target["currency"] != currency {
            return Err(invalid("Both accounts must hold the transfer currency"));
        }
        if !confirm(
            a,
            format!(
                "Move {amount} {currency} from {} ({from}) to {} ({to}) immediately",
                text(source, "name"),
                text(target, "name")
            ),
        )? {
            return Ok(Value::Null);
        }
        let rid = a
            .get("request-id")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .unwrap_or_else(crate::memory::uuid);
        let mut b = json!({"request_id":rid,"source_account_id":from,"target_account_id":to,"amount":amount,"currency":currency});
        fields(a, &mut b, "reference");
        let v = api.call("POST", "/transfer", b).map_err(|Error(k, msg)| {
            Error(
                k,
                format!("{msg}. Check the transaction status before retrying. Request ID {rid}"),
            )
        })?;
        return Ok(output::map("transfer", &v));
    }
    let reference = required(a, "reference")?;
    let cp = api.get(&format!("/counterparty/{}", segment(to)?))?;
    if cp["id"] != to {
        return Err(malformed());
    }
    let mut payment = json!({"account_id":from,"receiver":{"counterparty_id":to},"amount":amount,"currency":currency,"reference":reference});
    if let Some(s) = a.get("to-account") {
        payment["receiver"]["account_id"] = json!(s)
    }
    if let Some(s) = a.get("to-card") {
        payment["receiver"]["card_id"] = json!(s)
    }
    if let Some(s) = charge {
        payment["charge_bearer"] = json!(s)
    }
    if let Some(s) = a.get("reason-code") {
        payment["transfer_reason_code"] = json!(s)
    }
    let mut b = json!({"payments":[payment]});
    fields(a, &mut b, "title");
    if let Some(s) = a.get("on") {
        b["schedule_for"] = json!(s)
    }
    let v = api.call("POST", "/payment-drafts", b)?;
    Ok(json!({"id":v["id"].as_str().ok_or_else(malformed)?}))
}
pub(super) fn execute(api: &Api, a: &Args, op: &str) -> Result<Value> {
    if op == "pay" {
        return pay(api, a);
    }
    if op == "counterparties add" {
        let mut b = json!({});
        fields(
            a,
            &mut b,
            "company-name bank-country currency iban bic account-no sort-code routing-number email phone",
        );
        if !b["company_name"].is_string() {
            b["individual_name"] =
                json!({"first_name":required(a,"first-name")?,"last_name":required(a,"last-name")?})
        }
        if b["iban"].is_null() && b["account_no"].is_null() {
            return Err(invalid("Pass --iban or --account-no"));
        }
        return Ok(output::map(op, &api.call("POST", "/counterparty", b)?));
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
        let v = api.get(&path)?;
        let msg = match op {
            "links cancel" => format!(
                "Cancel the {} {} payout link to {}",
                v["amount"],
                text(&v, "currency"),
                text(&v, "counterparty_name")
            ),
            "drafts delete" => format!(
                "Delete payment draft {} ({id}, {} payments)",
                text(&v, "title"),
                items(&v, "payments").len()
            ),
            _ => format!("Delete counterparty {} ({id})", text(&v, "name")),
        };
        if !confirm(a, msg)? {
            return Ok(Value::Null);
        }
    }
    if op == "links cancel" {
        api.call("POST", &format!("{path}/cancel"), Value::Null)?;
        println!("Cancelled payout link {id}")
    } else {
        api.call("DELETE", &path, Value::Null)?;
        println!("Deleted {id}")
    }
    Ok(Value::Null)
}
