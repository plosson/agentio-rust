use super::*;
fn vat(s: &str) -> String {
    s.chars()
        .filter(|c| !js_space(*c) && !matches!(c, '.' | '-'))
        .collect::<String>()
        .to_uppercase()
}
pub(super) fn emails(s: &str) -> String {
    s.split([',', ';'])
        .map(|s| s.trim_matches(js_space))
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
            "listing customers",
        )?;
        let customers = items(&v, "Customers");
        rows.extend_from_slice(customers);
        if customers.len() < 50 {
            return Ok(rows);
        }
    }
    Err(Error(
        "API_ERROR",
        "Stopped listing customers after 500 pages".into(),
    ))
}
fn search(api: &Api, name: Option<&str>, number: Option<&str>) -> Result<Vec<Value>> {
    if name.is_none() && number.is_none() {
        return Err(invalid("Give --name or --vat"));
    }
    let v = api.billing(
        "POST",
        "customers/search/",
        json!({"NameFilter":name,"VatFilter":number.map(vat),"OrganizationId":api.org}),
        "searching customers",
    )?;
    Ok(items(&v, "Customers").to_vec())
}
fn lookup(api: &Api, s: &str) -> Result<Value> {
    let v = api.billing(
        "POST",
        "customers/check-vat-number",
        json!({"VatNumber":vat(s)}),
        &format!("looking up VAT number {}", vat(s)),
    )?;
    if text(&v, "Name").is_empty() {
        return Err(Error(
            "NOT_FOUND",
            format!("No company found for VAT number {s}"),
        ));
    }
    Ok(v)
}
pub(super) fn get(api: &Api, id: &str) -> Result<Value> {
    get_as(api, id, Shape::Keep)
}
pub(super) fn get_as(api: &Api, id: &str, shape: Shape) -> Result<Value> {
    let v = api
        .billing_as(
            "GET",
            &format!("customers/customer/{}", segment(id)?),
            Value::Null,
            &format!("reading customer {id}"),
            shape,
        )?
        .value;
    if v["Id"] != id && !(v["Id"].is_number() && js_label(&v["Id"]) == id) {
        return Err(Error("NOT_FOUND", format!("No customer with ID {id}")));
    }
    Ok(v)
}
pub(super) fn resolve(api: &Api, s: &str) -> Result<Value> {
    if s.len() == 36
        && s.bytes().enumerate().all(|(i, c)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                c == b'-'
            } else {
                c.is_ascii_hexdigit()
            }
        })
    {
        return get(api, s);
    }
    let num = vat(s);
    let choose = |hits: Vec<&Value>| -> Result<Option<Value>> {
        if hits.len() > 1 {
            let names = hits
                .iter()
                .take(5)
                .map(|x| format!("{} ({})", text(x, "Name"), text(x, "Id")))
                .collect::<Vec<_>>()
                .join(", ");
            return Err(invalid(format!(
                "\"{s}\" matches {} customers: {names}\nSuggestion: Pass the customer ID",
                hits.len()
            )));
        }
        Ok(hits.first().copied().cloned())
    };
    if (10..=14).contains(&num.len())
        && num.as_bytes()[..2].iter().all(u8::is_ascii_alphabetic)
        && num.as_bytes()[2..].iter().all(u8::is_ascii_digit)
    {
        let rows = search(api, None, Some(&num))?;
        if let Some(row) = choose(
            rows.iter()
                .filter(|x| vat(text(x, "VatNumber")) == num)
                .collect(),
        )? {
            return Ok(row);
        }
    }
    let rows = page(api, Some(s))?;
    let needle = s.to_lowercase();
    for exact in [true, false] {
        if let Some(row) = choose(
            rows.iter()
                .filter(|x| {
                    let n = text(x, "Name").to_lowercase();
                    if exact {
                        n == needle
                    } else {
                        n.contains(&needle)
                    }
                })
                .collect(),
        )? {
            return Ok(row);
        }
    }
    Err(Error(
        "NOT_FOUND",
        format!("No customer matches \"{s}\"\nSuggestion: Run: agentio falco customers list"),
    ))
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
        "customers search" => {
            return Ok(json!(search(
                api,
                a.get("name"),
                a.get("vat").filter(|s| !s.is_empty())
            )?));
        }
        "customers get" => return get(api, a.arg(0)?),
        "customers check-vat" => return lookup(api, a.arg(0)?),
        "customers create" => {
            if let Some(s) = a.get("from-vat").filter(|s| !s.is_empty()) {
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
            if v.get("Name").is_none() {
                b["Name"] = json!("");
            }
            if let Some(x) = v.get("FiduciaryId") {
                b["IdAccountantDb"] = x.clone()
            }
            b
        }
        _ => return Err(invalid("Unknown customer operation")),
    };
    b.as_object_mut()
        .unwrap()
        .extend(fields(a)?.as_object().unwrap().clone());
    b["UpdatePeppolIdentifier"] = json!(true);
    if op == "customers update" {
        let id = a.arg(0)?;
        api.billing_as(
            "PUT",
            &format!("customers/update/{}", segment(id)?),
            b,
            &format!("updating customer {id}"),
            Shape::Acknowledgement,
        )?;
        return get(api, id);
    }
    if text(&b, "Name").is_empty() {
        return Err(invalid("Give --name, or --from-vat to fill it"));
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
    let v = api.billing(
        "POST",
        &format!("customers/{}", enc(api.org)),
        b,
        "creating a customer",
    )?;
    if text(&v, "Id").is_empty() {
        return Err(Error(
            "API_ERROR",
            "Falco did not return the new customer".into(),
        ));
    }
    Ok(v)
}
pub(super) fn fields(a: &Args) -> Result<Value> {
    let mut b = json!({});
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
        ("vat-liable", "IsVatLiable"),
        ("cc", "AdditionalEmails"),
        ("language", "LanguageCode"),
        ("peppol-id", "PeppolIdentifier"),
    ] {
        if let Some(raw) = a.get(k) {
            let s = raw.trim_matches(js_space);
            b[f] = match k {
                "name" if s.is_empty() => return Err(invalid("--name cannot be empty")),
                "vat" => json!(vat(s)),
                "country" => {
                    let country = s.to_uppercase();
                    if country.len() != 2 || !country.bytes().all(|b| b.is_ascii_uppercase()) {
                        return Err(invalid(format!(
                            "--country must be a two-letter code such as BE, not \"{raw}\""
                        )));
                    }
                    json!(country)
                }
                "cc" => json!(emails(s)),
                "language" => {
                    let lang = s.to_lowercase();
                    if !matches!(lang.as_str(), "nl" | "fr" | "en" | "de") {
                        return Err(invalid(format!(
                            "--language must be one of fr, nl, en, de, not \"{raw}\""
                        )));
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
                    _ => {
                        return Err(invalid(format!(
                            "--vat-liable must be yes or no, not \"{raw}\""
                        )));
                    }
                },
                _ => json!(s),
            }
        }
    }
    if b == json!({}) && a.path.last().is_some_and(|s| s == "update") {
        return Err(invalid("Give at least one field to change"));
    }
    Ok(b)
}
