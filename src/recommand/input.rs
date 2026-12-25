use super::*;
use std::io::IsTerminal;

pub(super) fn read_input(path: &str, flag: &str) -> Result<String> {
    if path == "-" {
        let data = if std::io::stdin().is_terminal() {
            String::new()
        } else {
            services::input("-")?
        };
        if data.trim().is_empty() {
            return Err(invalid(format!(
                "--{flag} - reads stdin, and nothing was piped"
            )));
        }
        return Ok(data);
    }
    if !Path::new(path).is_file() {
        return Err(invalid(format!("--{flag}: no file at {path}")));
    }
    Ok(String::from_utf8_lossy(&std::fs::read(path)?).into_owned())
}
fn object(raw: &str, flag: &str) -> Result<Value> {
    let value: Value = serde_json::from_str(raw).map_err(|e| {
        invalid(format!(
            "--{flag} is not valid JSON: JSON Parse error: {}",
            json_error(raw, &e)
        ))
    })?;
    if !value.is_object() {
        return Err(invalid(format!("--{flag} must be a JSON object")));
    }
    Ok(value)
}
pub(super) fn country(raw: &str, k: &str) -> Result<String> {
    let s = raw.trim().to_uppercase();
    if s.len() != 2 || !s.bytes().all(|c| c.is_ascii_alphabetic()) {
        return Err(invalid(format!(
            "--{k} must be a two-letter country code such as BE, not \"{raw}\""
        )));
    }
    Ok(s)
}
fn company(a: &Args, body: &mut Value, op: &str) -> Result<()> {
    fields(
        a,
        body,
        &[
            ("name", "name"),
            ("address", "address"),
            ("postal-code", "postalCode"),
            ("city", "city"),
        ],
    );
    if let Some(s) = a.get("country") {
        body["country"] = country(s, "country")?.into()
    }
    fields(
        a,
        body,
        &[
            ("vat", "vatNumber"),
            ("enterprise-number", "enterpriseNumber"),
            ("email", "email"),
            ("phone", "phone"),
        ],
    );
    if a.has("sends-only") {
        body["isSmpRecipient"] = false.into()
    }
    if op == "update" && *body == json!({}) {
        return Err(invalid(
            "Nothing to change\nSuggestion: Give at least one field",
        ));
    }
    Ok(())
}
const BODY: &str = "_recommand_input";
pub(super) fn prepared(a: &Args) -> Result<Value> {
    serde_json::from_str(
        a.get(BODY)
            .ok_or_else(|| config("Missing Recommand input"))?,
    )
    .map_err(|_| config("Invalid Recommand input"))
}
pub fn prepare(a: &mut Args) -> Result<()> {
    let Some(group) = a.path.get(1).map(String::as_str) else {
        return Ok(());
    };
    let op = a.path.last().unwrap().as_str();
    if group == "documents" {
        return match op {
            "last" | "next-number"
                if !matches!(
                    a.get("type").unwrap_or("invoice"),
                    "invoice" | "credit-note"
                ) =>
            {
                Err(invalid("--type must be invoice or credit-note"))
            }
            "render" if !matches!(a.get("as").unwrap_or("pdf"), "pdf" | "html") => {
                Err(invalid("--as must be one of: pdf, html"))
            }
            "download"
                if !matches!(
                    a.get("pdf").unwrap_or("never"),
                    "never" | "always" | "when-missing"
                ) =>
            {
                Err(invalid("--pdf must be never, always or when-missing"))
            }
            _ => Ok(()),
        };
    }
    let sending = group == "send";
    let main_company = group == "companies" && a.path.len() == 3;
    if !sending
        && (!matches!(op, "create" | "upsert" | "update" | "add")
            || matches!(group, "profile" | "playground"))
    {
        return Ok(());
    }
    let flag = if sending && op != "document" {
        "document"
    } else {
        "body"
    };
    if sending {
        if op == "document"
            && !matches!(
                a.get("type"),
                Some(
                    "invoice"
                        | "creditNote"
                        | "selfBillingInvoice"
                        | "selfBillingCreditNote"
                        | "messageLevelResponse"
                        | "invoiceResponse"
                        | "xml"
                )
            )
        {
            return Err(invalid(
                "--type must be one of: invoice, creditNote, selfBillingInvoice, selfBillingCreditNote, messageLevelResponse, invoiceResponse, xml",
            ));
        }
        if a.get("email-html-body-file") == Some("-") && a.get(flag) == Some("-") {
            return Err(invalid(format!(
                "--email-html-body-file - and --{flag} - cannot both read stdin"
            )));
        }
    }
    let mut body = if let Some(value) = a.get(flag) {
        let s = if !sending && !main_company && value.trim_start().starts_with('{') {
            value.to_owned()
        } else {
            read_input(value, flag)?
        };
        if sending && a.get("type") == Some("xml") {
            Value::String(s)
        } else {
            object(&s, flag)?
        }
    } else {
        json!({})
    };
    if main_company {
        company(a, &mut body, op)?
    }
    if sending && op != "document" {
        send::attach(a, &mut body)?
    }
    a.flags.insert(BODY.into(), vec![body.to_string()]);
    Ok(())
}
