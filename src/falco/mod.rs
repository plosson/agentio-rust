use crate::{
    cli::*,
    google::{enc, items, query, text},
    plugins::Context,
    profiles, services,
};
use serde_json::{Value, json};
mod auth;
pub use auth::{refresh, setup, signin};
mod customers;
mod files;
mod invoices;
mod math;
const API: &str = "https://api.my-falco.be";
const BILL: &str = "https://horusapi-billing.azurewebsites.net/api.billing";
fn http() -> ureq::Agent {
    ureq::Agent::config_builder()
        .max_redirects(0)
        .timeout_global(Some(std::time::Duration::from_secs(60)))
        .http_status_as_error(false)
        .build()
        .into()
}
struct Api<'a> {
    base: &'a str,
    bill: &'a str,
    token: &'a str,
    org: &'a str,
}
fn malformed() -> Error {
    Error("API_ERROR", "Unexpected Falco response".into())
}
fn segment(s: &str) -> Result<String> {
    if matches!(s.trim(), "" | "." | "..") {
        return Err(invalid("Invalid Falco identifier"));
    }
    Ok(enc(s))
}
fn missing() -> Error {
    Error("NOT_FOUND", "No matching record".into())
}
fn day(s: &str) -> Result<chrono::NaiveDate> {
    chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d")
        .ok()
        .filter(|d| d.to_string() == s)
        .ok_or_else(|| invalid("Invalid date, use YYYY-MM-DD"))
}
impl<'a> Api<'a> {
    fn from(c: &'a Value) -> Result<Self> {
        let token = text(c, "accessToken");
        let org = text(c, "organizationId");
        segment(org)?;
        if token.is_empty() {
            return Err(config("Missing Falco token"));
        }
        Ok(Self {
            base: API,
            bill: BILL,
            token,
            org,
        })
    }
    fn request(&self, base: &str, m: &str, p: &str, b: Value) -> Result<Value> {
        services::request(m, &format!("{base}/{p}"), Some(self.token), b)
    }
    fn billing(&self, m: &str, p: &str, b: Value) -> Result<Value> {
        self.request(self.bill, m, p, b)
    }
    fn organization(&self) -> Result<Value> {
        self.billing(
            "GET",
            &format!("organizations/{}/detail", enc(self.org)),
            Value::Null,
        )
    }
    fn documents(&self, invoices: bool, all: bool) -> Result<Vec<Value>> {
        let mut q = if invoices {
            vec![
                ("organizationId", self.org.to_string()),
                ("take", "200".into()),
                ("sortBy", "createdAt".into()),
                ("sortDirection", "desc".into()),
            ]
        } else {
            [
                "showNotImported",
                "showImported",
                "showProcessing",
                "showAccepted",
                "showRejected",
                "showNoResponse",
                "selfBilling",
            ]
            .into_iter()
            .map(|k| (k, (k != "selfBilling").to_string()))
            .collect()
        };
        let p = if invoices {
            "document/invoices".into()
        } else {
            format!("peppol/documents/{}", enc(self.org))
        };
        let mut rows = vec![];
        let mut seen = std::collections::HashSet::new();
        for i in 0..500 {
            let v = self.request(self.base, "GET", &query(&p, &q), Value::Null)?;
            let page = v.as_array().ok_or_else(malformed)?;
            let count = rows.len();
            for x in page {
                let id = x["id"].as_str().ok_or_else(malformed)?;
                if seen.insert(id.to_owned()) {
                    rows.push(x.clone())
                }
            }
            if !all || rows.len() == count {
                break;
            }
            if i != 0 {
                q.pop();
            }
            q.push(("last", text(page.last().unwrap(), "id").into()))
        }
        Ok(rows)
    }
    fn resolve(&self, invoices: bool, s: &str) -> Result<Option<Value>> {
        let keys = if invoices {
            "id peppolInvoiceId invoiceReference"
        } else {
            "id invoiceReference documentNumber fiduciaryDocumentId paymentReference"
        };
        if s.trim().is_empty() {
            return Err(invalid("Missing reference"));
        }
        let mut hits = self
            .documents(invoices, true)?
            .into_iter()
            .filter(|x| keys.split_whitespace().any(|k| x[k] == s));
        let first = hits.next();
        if hits.next().is_some() {
            return Err(invalid("Ambiguous document reference. Use the ID"));
        }
        Ok(first)
    }
}
pub fn validate(_: &str, c: &Value) -> Result<String> {
    let api = Api::from(c)?;
    let me = api.request(API, "GET", "user/me", Value::Null)?;
    let org = items(&me, "organizations")
        .iter()
        .find(|x| x["id"] == api.org)
        .ok_or_else(missing)?;
    Ok(format!("{} — {}", text(&me, "email"), text(org, "name")))
}
fn change(api: &Api, a: &Args, import: bool) -> Result<Value> {
    let s = a.arg(0)?;
    if import {
        let d = api.resolve(false, s)?.ok_or_else(missing)?;
        if d["doNotImport"] == true || d["importState"] == "Imported" {
            return Err(invalid("This document cannot be imported"));
        }
        if a.has("dry-run") {
            return Ok(d);
        }
        let v = api.request(
            api.base,
            "POST",
            "peppol/transfer-falco",
            json!({"PeppolDocumentId":d["id"]}),
        )?;
        let invoice = api
            .documents(true, true)
            .ok()
            .and_then(|list| list.into_iter().find(|x| x["peppolInvoiceId"] == d["id"]));
        return Ok(json!({"document":v,"invoice":invoice}));
    }
    let status = match a.get("status").unwrap_or("Paid") {
        "Paid" if !a.has("unpaid") => "Paid",
        "Paid" | "NotPaid" => "NotPaid",
        _ => return Err(invalid("Expected Paid or NotPaid")),
    };
    let (invoice, d) = match api.resolve(true, s)? {
        Some(v) => (true, v),
        None => (false, api.resolve(false, s)?.ok_or_else(missing)?),
    };
    if d["paymentStatus"] == status {
        return Ok(d);
    }
    let id = segment(text(&d, "id"))?;
    if invoice {
        api.request(
            api.base,
            "PUT",
            "document/invoices/status",
            json!({"DocumentId":d["id"],"PaymentStatus":status}),
        )?;
    } else {
        api.request(
            api.base,
            "PUT",
            &format!("peppol/document/{id}/status"),
            json!({"Status":status}),
        )?;
    }
    api.documents(invoice, true)?
        .into_iter()
        .find(|x| x["id"] == d["id"] && x["paymentStatus"] == status)
        .ok_or_else(|| Error("API_ERROR", "Payment update was not confirmed".into()))
}
fn execute(ctx: &Context, api: &Api) -> Result<Value> {
    let a = ctx.args;
    let action = ctx.op();
    let op = action.as_str();
    if matches!(
        op,
        "customers create" | "customers update" | "peppol mark-paid" | "invoices delete"
    ) || matches!(op, "invoices create" | "invoices send" | "peppol import") && !a.has("dry-run")
    {
        ctx.writable(op)?
    }
    match op {
        "peppol mark-paid" | "peppol import" => change(api, a, op == "peppol import"),
        "peppol list" | "peppol get" | "peppol sync" | "invoices sync" => {
            files::execute(api, a, op)
        }
        _ if op.starts_with("customers ") => customers::execute(api, a, op),
        _ => invoices::execute(api, a, op),
    }
}
pub fn run(ctx: &Context) -> Result<()> {
    let v = execute(ctx, &Api::from(ctx.credentials)?)?;
    if !v.is_null() {
        println!("{v:#}")
    }
    Ok(())
}
