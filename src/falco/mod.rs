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
mod output;
mod payments;
mod ubl;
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
                ("take", if all { "100".into() } else { "200".into() }),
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
fn execute(ctx: &Context, api: &Api) -> Result<Value> {
    let a = ctx.args;
    let action = ctx.op();
    let op = action.as_str();
    if matches!(
        op,
        "customers create" | "customers update" | "peppol mark-paid" | "invoices delete"
    ) || matches!(op, "invoices create" | "invoices send" | "peppol import") && !a.has("dry-run")
    {
        ctx.writable(match op {
            "peppol mark-paid" => "mark an invoice as paid",
            "peppol import" => "import a Peppol document into the invoice register",
            _ => op,
        })?
    }
    match op {
        "peppol mark-paid" | "peppol import" => payments::change(api, a, op == "peppol import"),
        "peppol list" | "peppol get" | "peppol sync" | "invoices sync" => {
            files::execute(api, a, op)
        }
        _ if op.starts_with("customers ") => customers::execute(api, a, op),
        _ => invoices::execute(api, a, op),
    }
}
pub fn run(ctx: &Context) -> Result<()> {
    let v = execute(ctx, &Api::from(ctx.credentials)?)?;
    output::print(ctx.args, &ctx.op(), &v);
    Ok(())
}
