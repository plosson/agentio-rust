use super::*;
use chrono::{Datelike, Days, Months, NaiveDate};
const DOC: &str = "billing-documents";
fn due(date: NaiveDate, s: &str) -> Option<NaiveDate> {
    let s = s.trim_matches(js_space);
    let n = s.bytes().take_while(u8::is_ascii_digit).count();
    if !(1..=3).contains(&n) {
        return None;
    }
    let count = s[..n].parse::<u32>().ok()?;
    let mut rule = &s[n..];
    let months = rule.starts_with(['m', 'M']);
    if rule.starts_with(['m', 'M', 'd', 'D', 'j', 'J']) {
        rule = &rule[1..]
    }
    let end = |d: NaiveDate| {
        d.with_day(1)?
            .checked_add_months(Months::new(1))?
            .pred_opt()
    };
    let d = match rule {
        "f" | "e" => end(date)?,
        "" | "F" | "E" => date,
        _ => return None,
    };
    let d = if months {
        d.checked_add_months(Months::new(count))?
    } else {
        d.checked_add_days(Days::new(count.into()))?
    };
    if matches!(rule, "F" | "E") {
        end(d)
    } else {
        Some(d)
    }
}
fn reference(kind: &str, number: f64) -> Result<(u64, String)> {
    // Bun checks the numeric value, so 123, 123.0 and 1.23e2 are
    // equivalent. Validate before casting to avoid truncation or saturation.
    if number.fract() != 0.0 || !(0.0..=999_999_999.0).contains(&number) {
        return Err(invalid(format!(
            "Document number {} does not fit a structured reference",
            decimal_string(number)
        )));
    }
    let n = number as u64;
    let digits = if kind == "invoice" {
        1000000000
    } else {
        2000000000
    } + n;
    let check = match digits % 97 {
        0 => 97,
        r => r,
    };
    let s = format!("{digits}{check:02}");
    Ok((n, format!("+++{}/{}/{}+++", &s[..3], &s[3..7], &s[7..])))
}
fn get(api: &Api, id: &str) -> Result<Value> {
    get_as(api, id, Shape::Keep)
}
fn get_as(api: &Api, id: &str, shape: Shape) -> Result<Value> {
    let v = api
        .billing_as(
            "GET",
            &format!("{DOC}/{}/details", segment(id)?),
            Value::Null,
            &format!("reading billing document {id}"),
            shape,
        )?
        .value;
    if v["Id"] != id {
        return Err(Error(
            "NOT_FOUND",
            format!("No billing document with ID {id}"),
        ));
    }
    Ok(v)
}
fn kind(v: &Value) -> Result<&'static str> {
    match text(v, "Type") {
        "Invoice" => Ok("invoice"),
        "CreditNote" => Ok("credit-note"),
        _ => Err(invalid(format!(
            "Document {} is a {}; only invoices and credit notes are handled",
            text(v, "Id"),
            js_field(v, "Type")
        ))),
    }
}
fn calendar_day(value: &str, flag: &str) -> Result<NaiveDate> {
    day(value)
        .ok()
        .filter(|d| (100..=9999).contains(&d.year()))
        .ok_or_else(|| {
            invalid(format!(
                "{flag} must be a real date as YYYY-MM-DD, not \"{value}\""
            ))
        })
}
fn today() -> NaiveDate {
    #[cfg(test)]
    let now = std::env::var("FALCO_TEST_NOW")
        .map(|s| s.parse().unwrap())
        .unwrap_or_else(|_| chrono::Utc::now());
    #[cfg(not(test))]
    let now = chrono::Utc::now();
    dates::local_instant(now).date_naive()
}

pub(super) fn dates(a: &Args) -> Result<(NaiveDate, Option<NaiveDate>)> {
    let option = |key: &str| a.get(key).filter(|s| !s.is_empty());
    let date = option("date")
        .map(|s| calendar_day(s, "--date"))
        .transpose()?
        .unwrap_or_else(today);
    if option("due").is_some() && option("due-in").is_some() {
        return Err(invalid("Give --due or --due-in, not both"));
    }
    let deadline = if let Some(s) = option("due-in") {
        Some(due(date, s).ok_or_else(|| {
            invalid(format!(
                "--due-in must look like 30J, 1M or 30JF, not \"{s}\""
            ))
        })?)
    } else {
        option("due")
            .map(|s| calendar_day(s, "--due"))
            .transpose()?
    };
    if deadline.is_some_and(|d| d < date) {
        return Err(invalid("--due is before the document date"));
    }
    Ok((date, deadline))
}
// The two reads are independent. Return the first error without waiting for
// the other endpoint's timeout. Only the caller can submit a draft.
fn draft_parties(api: &Api, name: &str) -> Result<(Value, Value)> {
    enum Party {
        Customer(Value),
        Organization(Value),
    }
    let (tx, rx) = std::sync::mpsc::channel();
    for customer in [None, Some(name.to_owned())] {
        let tx = tx.clone();
        let base = api.base.to_owned();
        let bill = api.bill.to_owned();
        let org = api.org.to_owned();
        let token = zeroize::Zeroizing::new(api.token.to_owned());
        std::thread::Builder::new().spawn(move || {
            let client = Api {
                base: &base,
                bill: &bill,
                org: &org,
                token: &token,
            };
            let response = match customer {
                Some(name) => customers::resolve(&client, &name).map(Party::Customer),
                None => client.organization().map(Party::Organization),
            };
            let _ = tx.send(response);
        })?;
    }
    drop(tx);
    let mut customer = None;
    let mut organization = None;
    while let Ok(response) = rx.recv() {
        match response {
            Ok(Party::Customer(c)) => customer = Some(c),
            Ok(Party::Organization(o)) => organization = Some(o),
            Err(error) => {
                // A fast rejection can exit the CLI before the other worker
                // gets to dispatch its read. Allow a short drain, bounded
                // independently of the provider's 60-second timeout.
                let _ = rx.recv_timeout(std::time::Duration::from_millis(25));
                return Err(error);
            }
        }
    }
    customer.zip(organization).ok_or_else(malformed)
}

fn create(api: &Api, a: &Args) -> Result<Value> {
    let (date, explicit) = dates(a)?;
    let src = if let Some(s) = a.get("from").filter(|s| !s.is_empty()) {
        let v = get(api, s)?;
        kind(&v)?;
        v
    } else {
        Value::Null
    };
    let mut b = math::compute(a, &src)?;
    let name = a
        .get("customer")
        .or(src["CustomerId"].as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| invalid("Give --customer, or --from to take that document's customer"))?;
    let (c, o) = draft_parties(api, name)?;
    if c["Id"].is_null() || o["id"] != api.org {
        return Err(malformed());
    }
    // The billing API can supply a plain number of days, including zero.
    let deadline = explicit
        .or_else(|| due(date, &js_label(&c["DueDateFormat"])))
        .or_else(|| due(date, &js_label(&o["dueDateFormat"])))
        .unwrap_or(date);
    let credit = a.has("credit-note");
    let lang = c["LanguageCode"]
        .as_str()
        .filter(|s| !s.is_empty())
        .or(o["defaultLanguageCode"].as_str())
        .unwrap_or("fr");
    let footer = a
        .get("footer")
        .or_else(|| {
            o[if credit {
                "creditNoteFooter"
            } else {
                "invoiceFooter"
            }][format!("content{}", lang.to_uppercase())]
            .as_str()
            .filter(|s| !s.is_empty())
        })
        .or_else(|| {
            o[if credit {
                "defaultCreditNoteText"
            } else {
                "defaultInvoiceText"
            }]
            .as_str()
            .filter(|s| !s.is_empty())
        });
    for k in "BillingDocumentId ProfileId DocumentNumber Communication SendDate AdvancePayment TotalToPay MainComment CustomLegalText CustomerMemo PersonalNote DocumentLabel ExonerationType PaymentStatus CostSectionCode RecurringInvoiceTemplateId PeriodStartDate PeriodEndDate MasterEstimateId MasterProformaId".split_whitespace(){b[k]=Value::Null}
    for (prefix, d) in [("CreationDate", date), ("DueDate", deadline)] {
        b[prefix] = json!(format!("{d}T00:00:00"));
        b[format!("{prefix}Year")] = json!(d.year());
        b[format!("{prefix}Month")] = json!(d.month());
        b[format!("{prefix}Day")] = json!(d.day())
    }
    for k in "Name Name2 Address1 Address2 ZipCode Locality VatNumber EmailAddress PhoneNumber"
        .split_whitespace()
    {
        b[format!(
            "Receiver{}{k}",
            if k.starts_with("Name") { "Company" } else { "" }
        )] = c[k].clone()
    }
    for (k, f) in [
        ("name", "SenderCompanyName"),
        ("address1", "SenderAddress1"),
        ("address2", "SenderAddress2"),
        ("zipCode", "SenderZipCode"),
        ("locality", "SenderLocality"),
        ("vatNumber", "SenderVatNumber"),
        ("establishmentNumber", "SenderEstablishmentNumber"),
        ("phone", "SenderPhoneNumber"),
        ("iban", "Iban"),
        ("bic", "Bic"),
        ("bankLabel", "BankLabel"),
    ] {
        if let Some(v) = o.get(k) {
            b[f] = v.clone()
        }
    }
    for k in [
        "ShowCountry",
        "ShowArticleUnit",
        "ShowPeriod",
        "ShowCustomerPhone",
        "ShowFooterLogo",
        "DisableVat",
        "DisableTotalArea",
        "DisableQuantity",
        "DisablePaymentInfo",
        "HideArticlePrice",
        "HideArticleReference",
    ] {
        let setting = format!("{}{}", k[..1].to_lowercase(), &k[1..]);
        b[k] = Value::Bool(js_truthy(&o[setting]) || credit && k == "DisablePaymentInfo");
    }
    let email = |key: &str| match &o[key] {
        Value::Null => Ok(None),
        Value::String(value) => Ok(Some(value.trim_matches(js_space))),
        _ => Err(Error(
            "UNKNOWN_ERROR",
            format!(
                "org.{key}?.trim is not a function. (In 'org.{key}?.trim()', 'org.{key}?.trim' is undefined)"
            ),
        )),
    };
    let extra = json!({
        "OrganizationId":api.org,"CustomerId":c["Id"],
        "DocumentType":if credit{"CreditNote"}else{"Invoice"},
        "BillingDocumentStatus":"Draft","CommunicationType":"Vcs",
        "ReceiverCountryCode":c["CountryCode"].as_str().unwrap_or("BE"),
        "AdditionalEmails":c["AdditionalEmails"],
        "SenderEmailAddress":email("email")?,"ReplyToEmail":email("replyToEmail")?,
        "AdditionalBankAccounts":items(&o,"additionalBankAccounts"),
        "CurrencyCode":o["currencyCode"].as_str().unwrap_or("EUR"),
        "Language":lang,"CustomerLanguage":lang,"DiscountEnabled":false,
        "TopComment":a.get("comment"),"CustomText":footer,"PurchaseOrderReference":a.get("po"),
        "HasGoods":true,"HasServices":true,"NeedReducedVatCertificate":false,
        "AttachedFileIds":[],"AttachedFiles":[],"LogoId":o["logoId"],
        "FooterLogoId":o["footerLogoId"],"Color":o["color"],
        "FooterFrequency":o["footerFrequency"].as_str().unwrap_or("None"),
        "IsPartialPaymentFinalInvoice":false,"IsIntermediaryInvoice":false
    });
    if let Value::Object(fields) = extra {
        b.as_object_mut().unwrap().extend(fields);
    }
    if js_truthy(&o["logoId"]) {
        b["LogoSize"] = if o["logoSize"].is_null() {
            json!(100)
        } else {
            o["logoSize"].clone()
        };
    }
    if a.has("dry-run") {
        return Ok(json!({"dryRun":true,"payload":b}));
    }
    // Only the ID is needed to fetch the authoritative draft.
    let created = api
        .billing_as(
            "POST",
            DOC,
            b,
            "creating a billing document",
            Shape::Object(&[("Id", Shape::Keep)]),
        )?
        .value;
    if text(&created, "Id").is_empty() {
        return Err(Error(
            "API_ERROR",
            "Falco did not return the new document".into(),
        ));
    }
    get(api, text(&created, "Id"))
}
pub(super) fn execute(api: &Api, a: &Args, op: &str) -> Result<Value> {
    if op == "invoices create" {
        return create(api, a);
    }
    let id = a.arg(0)?;
    // A draft can carry all invoice rows and attachments. Only retrieve
    // the fields needed for the action, keeping the final read complete.
    let shape = match op {
        "invoices delete" => Shape::Object(&[("Id", Shape::Keep), ("Status", Shape::Keep)]),
        "invoices send" => Shape::Object(&[
            ("Id", Shape::Keep),
            ("Status", Shape::Keep),
            ("Type", Shape::Keep),
            ("CreationDate", Shape::Keep),
            ("ReceiverEmailAddress", Shape::Keep),
            ("ReceiverPeppolIdentifier", Shape::Keep),
            ("CustomerId", Shape::Keep),
            ("CustomerName", Shape::Keep),
            ("ReceiverCompanyName", Shape::Keep),
            ("FinalAmount", Shape::Keep),
            ("CurrencyCode", Shape::Keep),
            ("Language", Shape::Keep),
            ("AdditionalEmails", Shape::Keep),
            ("PaymentStatus", Shape::Keep),
        ]),
        _ => Shape::Keep,
    };
    let d = get_as(api, id, shape)?;
    if op == "invoices get" {
        return Ok(d);
    }

    if op == "invoices delete" {
        if d["Status"] != "Draft" {
            return Err(invalid(format!(
                "Document {id} is {}, not a draft; only drafts can be deleted",
                js_field(&d, "Status")
            )));
        }
        api.billing_as(
            "DELETE",
            &format!("{DOC}/{}", segment(id)?),
            Value::Null,
            &format!("deleting billing document {id}"),
            Shape::Acknowledgement,
        )?;
        return Ok(json!({"deleted":id}));
    }
    if op != "invoices send" {
        return Err(invalid("Unknown invoice operation"));
    }
    let kind = kind(&d)?;
    if d["Status"] != "Draft" {
        return Err(invalid(format!(
            "Document {id} is {}, not a draft; it was already sent",
            js_field(&d, "Status")
        )));
    }
    // A malformed creation date must never select today's number series.
    let date = match &d["CreationDate"] {
        value if !js_truthy(value) => today(),
        Value::String(s) => {
            let raw = String::from_utf16_lossy(&s.encode_utf16().take(10).collect::<Vec<_>>());
            calendar_day(&raw, "CreationDate")?
        }
        Value::Array(values) => {
            let raw = js_join(&values[..values.len().min(10)], ",");
            return Err(invalid(format!("CreationDate must be a real date as YYYY-MM-DD, not \"{raw}\"")));
        }
        _ => return Err(Error("UNKNOWN_ERROR", "document.CreationDate.slice is not a function. (In 'document.CreationDate.slice(0, 10)', 'document.CreationDate.slice' is undefined)".into())),
    };
    let info = api
        .billing_as(
            "GET",
            &format!(
                "{DOC}/new-{kind}-info/{}?year={}&month={}",
                enc(api.org),
                date.year(),
                date.month()
            ),
            Value::Null,
            &format!("reading the next {kind} number"),
            Shape::Object(&[("NextNumber", Shape::Keep), ("NoNumberLeft", Shape::Keep)]),
        )?
        .value;
    if js_truthy(&info["NoNumberLeft"]) {
        return Err(Error(
            "API_ERROR",
            format!(
                "Falco has no {kind} number left for {}",
                date.format("%Y-%m")
            ),
        ));
    }
    let Some(number) = info["NextNumber"].as_f64() else {
        return Err(Error(
            "API_ERROR",
            format!("Falco did not return the next {kind} number"),
        ));
    };
    let (n, reference) = reference(kind, number)?;
    let receiver = a
        .get("to")
        .map(Value::from)
        .or_else(|| {
            d.get("ReceiverEmailAddress")
                .filter(|v| !v.is_null())
                .cloned()
        })
        .unwrap_or_else(|| json!(""));
    if a.has("email") && !js_truthy(&receiver) {
        return Err(invalid(
            "The customer has no email address\nSuggestion: Pass --to, or set one with: agentio falco customers update",
        ));
    }
    if a.has("peppol") && !js_truthy(&d["ReceiverPeppolIdentifier"]) {
        let registered = js_truthy(&d["CustomerId"])
            && js_truthy(
                &customers::get_as(
                    api,
                    &js_label(&d["CustomerId"]),
                    Shape::Object(&[("Id", Shape::Keep), ("IsPeppolRecipient", Shape::Keep)]),
                )?["IsPeppolRecipient"],
            );
        if !registered {
            return Err(invalid(
                "The customer is not registered as a Peppol recipient\nSuggestion: Set one with: agentio falco customers update <id> --peppol-id <id>",
            ));
        }
    }
    let mut channels = vec![];
    if a.has("email") {
        channels.push(format!("email to {}", js_label(&receiver)))
    }
    if a.has("peppol") {
        channels.push("Peppol".to_string())
    }
    let by = if channels.is_empty() {
        String::new()
    } else {
        format!(" by {}", channels.join(" and "))
    };
    let customer = if d["CustomerName"].is_null() {
        js_field(&d, "ReceiverCompanyName")
    } else {
        js_label(&d["CustomerName"])
    };
    let total = js_field(&d, "FinalAmount");
    let currency = d
        .get("CurrencyCode")
        .filter(|v| !v.is_null())
        .map(js_label)
        .unwrap_or_else(|| "EUR".into());
    let summary = format!("{kind} {n} ({reference}) for {customer}, {total} {currency}");
    if a.has("dry-run") && !a.has("json") {
        println!(
            "Would send {summary}{}.",
            if by.is_empty() {
                ", without sending it anywhere"
            } else {
                &by
            }
        );
        return Ok(Value::Null);
    }
    if a.has("dry-run") {
        return Ok(
            json!({"dryRun":true,"id":id,"number":n,"reference":reference,"email":a.has("email"),"peppol":a.has("peppol"),"receiver":receiver}),
        );
    }
    let org = api.organization_as(Shape::Object(&[
        ("email", Shape::Keep),
        ("defaultLanguageCode", Shape::Keep),
        ("invoiceEmail", Shape::Keep),
        ("creditNoteEmail", Shape::Keep),
    ]))?;
    let sender = org
        .get("email")
        .filter(|v| !v.is_null())
        .cloned()
        .unwrap_or_else(|| json!(""));
    let msg = a.get("message").unwrap_or_else(|| {
        let lang = d
            .get("Language")
            .filter(|v| !v.is_null())
            .or_else(|| org.get("defaultLanguageCode").filter(|v| !v.is_null()))
            .map(js_label)
            .unwrap_or_else(|| "fr".into());
        let template = if kind == "invoice" {
            "invoiceEmail"
        } else {
            "creditNoteEmail"
        };
        text(&org[template], &format!("content{}", lang.to_uppercase()))
    });
    let cc = a
        .get("cc")
        .map(customers::emails)
        .or_else(|| {
            d.get("AdditionalEmails")
                .filter(|v| !v.is_null())
                .map(js_label)
        })
        .unwrap_or_default();
    let mut b = json!({"OrganizationId":api.org,"BillingDocumentId":id,"DocumentNumber":n,"Communication":reference,"SendByEmail":a.has("email"),"SendByPeppol":a.has("peppol"),"ReceiverEmail":receiver,"SenderEmail":sender,"AdditionalEmails":cc,"EmailContent":msg,"UsePeppolTestServer":false});
    if let Some(x) = d.get("PaymentStatus") {
        b["PaymentStatus"] = x.clone()
    }
    // JSON output includes the full receipt. Text output only uses
    // delivery flags, even when the response contains the whole document.
    let receipt = if a.has("json") {
        Shape::Output
    } else {
        Shape::Object(&[
            ("HasError", Shape::Keep),
            ("HasEmailError", Shape::Keep),
            ("HasPeppolError", Shape::Keep),
        ])
    };
    let mut result = api.billing_as(
        "POST",
        &format!("{DOC}/send"),
        b,
        &format!("sending billing document {id}"),
        receipt,
    )?;
    let sent = get(api, id)?;
    if !a.has("json") {
        eprintln!("Sent {summary}{by}.");
        output::print(a, op, &sent);
        let problems = [
            ("HasError", "the server reported an error"),
            ("HasEmailError", "the email failed"),
            ("HasPeppolError", "the Peppol delivery failed"),
        ]
        .into_iter()
        .filter(|(k, _)| js_truthy(&result.value[k]))
        .map(|(_, msg)| msg)
        .collect::<Vec<_>>();
        if !problems.is_empty() {
            return Err(Error(
                "API_ERROR",
                format!(
                    "Document {id} was finalized, but {}",
                    problems.join(" and ")
                ),
            ));
        }
        return Ok(Value::Null);
    }
    let mut out = result.literal(&sent);
    out["sendResult"] = if result.value.is_null() {
        json!({})
    } else {
        result.value.take()
    };
    println!("{}", result.render_part(&out, false));
    Ok(Value::Null)
}

#[test]
fn bun_draft_parity() {
    use tiny_http::{Response, Server};
    let r = std::process::Command::new("bun")
        .arg("tests/falco.ts")
        .output()
        .unwrap();
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let data: Value = serde_json::from_slice(&r.stdout).unwrap();
    let server = Server::http("127.0.0.1:0").unwrap();
    let base = format!("http://{}", server.server_addr());
    let c = data["customer"].clone();
    let o = data["organization"].clone();
    let worker = std::thread::spawn(move || {
        for _ in 0..4 {
            let mut pending = std::collections::HashMap::from([
                (format!("/customers/customer/{}", text(&c, "Id")), &c),
                ("/organizations/org/detail".into(), &o),
            ]);
            while !pending.is_empty() {
                let req = server
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .unwrap()
                    .unwrap();
                let v = pending
                    .remove(req.url())
                    .expect("unexpected or repeated draft lookup");
                assert_eq!(req.method().as_str(), "GET");
                req.respond(Response::from_string(v.to_string())).unwrap()
            }
        }
    });
    let tmp = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(tmp.path(), data["lines"].to_string()).unwrap();
    let cat = crate::catalog::load();
    let api = Api {
        base: &base,
        bill: &base,
        token: "fixture",
        org: "org",
    };
    for case in items(&data, "cases") {
        let mut args = vec![
            "falco",
            "invoices",
            "create",
            "--dry-run",
            "--customer",
            text(&data["customer"], "Id"),
            "--lines",
            tmp.path().to_str().unwrap(),
            "--date",
            "2026-01-31",
            "--due-in",
            text(case, "terms"),
            "--json",
        ];
        if case["vatIncluded"] == true {
            args.push("--vat-included")
        }
        if case["kind"] == "credit-note" {
            args.push("--credit-note")
        }
        let a = Args::parse(&cat, &args).unwrap();
        let ctx = Context {
            remote: false,
            args: &a,
            credentials: &Value::Null,
            profile: "demo",
            read_only: true,
            service: "falco",
        };
        let v = super::execute(&ctx, &api).unwrap();
        assert_eq!(
            reference(text(case, "kind"), 123456.0).unwrap().1,
            case["reference"]
        );
        for (k, x) in case["payload"].as_object().unwrap() {
            assert_eq!(v["payload"].get(k), Some(x), "{k}")
        }
        assert_eq!(
            v["payload"].as_object().unwrap().len(),
            case["payload"].as_object().unwrap().len()
        )
    }
    worker.join().unwrap()
}
