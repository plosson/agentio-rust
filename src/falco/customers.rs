use super::*;
fn vat(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '.' | '-'))
        .collect::<String>()
        .to_uppercase()
}
pub(super) fn emails(s: &str) -> String {
    s.split([',', ';'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(";")
}
fn page(api: &Api, filter: Option<&str>) -> Result<Vec<Value>> {
    let mut rows = vec![];
    for i in 0..500 {
        let v = api.billing(
            "POST",
            &format!("customers/{}/page", enc(api.org)),
            json!({"FilterGlobal":filter,"Offset":i}),
        )?;
        let customers = items(&v, "Customers");
        rows.extend_from_slice(customers);
        if customers.len() < 50 {
            return Ok(rows);
        }
    }
    Err(malformed())
}
fn search(api: &Api, name: Option<&str>, number: Option<&str>) -> Result<Vec<Value>> {
    if name.is_none() && number.is_none() {
        return Err(invalid("Give --name or --vat"));
    }
    let v = api.billing(
        "POST",
        "customers/search/",
        json!({"NameFilter":name,"VatFilter":number.map(vat),"OrganizationId":api.org}),
    )?;
    Ok(items(&v, "Customers").to_vec())
}
fn lookup(api: &Api, s: &str) -> Result<Value> {
    let v = api.billing(
        "POST",
        "customers/check-vat-number",
        json!({"VatNumber":vat(s)}),
    )?;
    if text(&v, "Name").is_empty() {
        return Err(missing());
    }
    Ok(v)
}
pub(super) fn get(api: &Api, id: &str) -> Result<Value> {
    let v = api.billing(
        "GET",
        &format!("customers/customer/{}", segment(id)?),
        Value::Null,
    )?;
    if v["Id"] != id {
        return Err(missing());
    }
    Ok(v)
}
pub(super) fn resolve(api: &Api, s: &str) -> Result<Value> {
    if s.len() == 36 && s.bytes().all(|c| c.is_ascii_hexdigit() || c == b'-') {
        return get(api, s);
    }
    let num = vat(s);
    let ambiguous = || invalid("Ambiguous customer. Use the customer ID");
    if (10..=14).contains(&num.len())
        && num.as_bytes()[..2].iter().all(u8::is_ascii_alphabetic)
        && num.as_bytes()[2..].iter().all(u8::is_ascii_digit)
    {
        let mut found = search(api, None, Some(&num))?
            .into_iter()
            .filter(|x| vat(text(x, "VatNumber")) == num);
        if let Some(row) = found.next() {
            if found.next().is_some() {
                return Err(ambiguous());
            }
            return Ok(row);
        }
    }
    let rows = page(api, Some(s))?;
    let needle = s.to_lowercase();
    for exact in [true, false] {
        let mut found = rows.iter().filter(|x| {
            let n = text(x, "Name").to_lowercase();
            if exact {
                n == needle
            } else {
                n.contains(&needle)
            }
        });
        if let Some(v) = found.next() {
            if found.next().is_some() {
                return Err(ambiguous());
            }
            return Ok(v.clone());
        }
    }
    Err(missing())
}
fn subset(v: &Value, keys: &str) -> Value {
    let mut b = json!({});
    for k in keys.split_whitespace() {
        if let Some(x) = v.get(k) {
            b[k] = x.clone()
        }
    }
    b
}
pub(super) fn execute(api: &Api, a: &Args, op: &str) -> Result<Value> {
    let mut b = match op {
        "customers list" => return Ok(json!(page(api, a.get("filter"))?)),
        "customers search" => return Ok(json!(search(api, a.get("name"), a.get("vat"))?)),
        "customers get" => return get(api, a.arg(0)?),
        "customers check-vat" => return lookup(api, a.arg(0)?),
        "customers create" => {
            if let Some(s) = a.get("from-vat") {
                let mut v = subset(
                    &lookup(api, s)?,
                    "Name Address1 Address2 ZipCode Locality CountryCode VatNumber",
                );
                if v["VatNumber"].is_null() {
                    v["VatNumber"] = json!(vat(s))
                }
                v
            } else {
                json!({})
            }
        }
        "customers update" => {
            let v = get(api, a.arg(0)?)?;
            let mut b = subset(
                &v,
                "Name Name2 ContactName Address1 Address2 ZipCode Locality CountryCode VatNumber IsVatLiable IsReducedVat EmailAddress AdditionalEmails PhoneNumber LanguageCode Memo IsPeppolRecipient PeppolIdentifier SearchKey FiduciaryId DueDateFormat EstimateDueDateFormat DefaultInvoiceText DefaultCreditNoteText DefaultEstimateText DefaultEmailContent ExternalReferences",
            );
            if let Some(x) = v.get("FiduciaryId") {
                b["IdAccountantDb"] = x.clone()
            }
            b
        }
        _ => return Err(invalid("Unknown customer operation")),
    };
    let mut changed = false;
    for (k, f) in [
        ("name", "Name"),
        ("name2", "Name2"),
        ("contact", "ContactName"),
        ("address", "Address1"),
        ("address2", "Address2"),
        ("zip", "ZipCode"),
        ("city", "Locality"),
        ("phone", "PhoneNumber"),
        ("email", "EmailAddress"),
        ("memo", "Memo"),
        ("vat", "VatNumber"),
        ("country", "CountryCode"),
        ("language", "LanguageCode"),
        ("cc", "AdditionalEmails"),
        ("peppol-id", "PeppolIdentifier"),
        ("vat-liable", "IsVatLiable"),
    ] {
        if let Some(s) = a.get(k).map(str::trim) {
            changed = true;
            b[f] = match k {
                "vat" => json!(vat(s)),
                "country" => {
                    if s.len() != 2 || !s.bytes().all(|b| b.is_ascii_alphabetic()) {
                        return Err(invalid("Invalid country"));
                    }
                    json!(s.to_uppercase())
                }
                "cc" => json!(emails(s)),
                "language" => {
                    let lang = s.to_lowercase();
                    if !matches!(lang.as_str(), "nl" | "fr" | "en" | "de") {
                        return Err(invalid("Invalid language"));
                    }
                    json!(lang)
                }
                "peppol-id" => {
                    b["IsPeppolRecipient"] = json!(!s.is_empty());
                    if s.is_empty() { Value::Null } else { json!(s) }
                }
                "vat-liable" => match s.to_lowercase().as_str() {
                    "true" | "yes" | "1" => json!(true),
                    "false" | "no" | "0" => json!(false),
                    _ => return Err(invalid("Expected yes or no")),
                },
                _ => json!(s),
            }
        }
    }
    if text(&b, "Name").is_empty() {
        return Err(invalid("Missing customer name"));
    }
    b["UpdatePeppolIdentifier"] = json!(true);
    if op == "customers update" {
        if !changed {
            return Err(invalid("Give at least one field to change"));
        }
        let id = a.arg(0)?;
        api.billing("PUT", &format!("customers/update/{}", segment(id)?), b)?;
        return get(api, id);
    }
    if b["LanguageCode"].is_null() {
        b["LanguageCode"] = json!(
            api.organization()?["defaultLanguageCode"]
                .as_str()
                .unwrap_or("fr")
        )
    }
    for (k, x) in [
        ("CountryCode", json!("BE")),
        ("IsVatLiable", json!(!text(&b, "VatNumber").is_empty())),
        ("IsReducedVat", json!(false)),
        ("IsPeppolRecipient", json!(false)),
    ] {
        if b[k].is_null() {
            b[k] = x
        }
    }
    b["OrganizationId"] = json!(api.org);
    let v = api.billing("POST", &format!("customers/{}", enc(api.org)), b)?;
    if v["Id"].is_null() {
        return Err(malformed());
    }
    Ok(v)
}
