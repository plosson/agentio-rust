use crate::{
    cli::*,
    google::{enc, items, query, text},
    plugins::Context,
    profiles, services,
};
use serde_json::{Value, json};
mod auth;
pub use auth::{refresh, renew, setup};
#[cfg(test)]
mod comparison;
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
    Ok(services::encode_component(s))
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
        let (base, bill) = (API, BILL);
        #[cfg(test)]
        let (base, bill) = if let Ok(origin) = std::env::var("FALCO_FIXTURE") {
            assert!(origin.starts_with("http://127.0.0.1:"));
            static ENDPOINTS: std::sync::OnceLock<(String, String)> = std::sync::OnceLock::new();
            let pair = ENDPOINTS.get_or_init(|| (origin.clone(), format!("{origin}/api.billing")));
            (pair.0.as_str(), pair.1.as_str())
        } else {
            (base, bill)
        };
        Ok(Self {
            base,
            bill,
            token,
            org,
        })
    }
    fn request(&self, base: &str, m: &str, p: &str, b: Value) -> Result<Value> {
        services::request(m, &format!("{base}/{p}"), Some(self.token), b)
    }
    fn billing(&self, m: &str, p: &str, b: Value, what: &str) -> Result<Value> {
        let mut res = services::request_raw(m, &format!("{}/{p}", self.bill), Some(self.token), b)
            .map_err(|e| Error(e.0, format!("Could not reach Falco while {what}: {}", e.1)))?;
        let status = res.status().as_u16();
        let body = res
            .body_mut()
            .with_config()
            .limit(32 * 1024 * 1024)
            .read_to_string()
            .map_err(|_| malformed())?;
        let detail = || {
            body.replace(self.token, "[redacted]")
                .chars()
                .take(200)
                .collect::<String>()
        };
        if status == 400 && p == "customers/check-vat-number" && body.contains("No result provided")
        {
            return Ok(Value::Null);
        }
        if !(200..300).contains(&status) {
            let code = match status {
                401 => "AUTH_FAILED",
                403 => "PERMISSION_DENIED",
                404 => "NOT_FOUND",
                429 => "RATE_LIMITED",
                _ => "API_ERROR",
            };
            let mut msg = format!("Falco request failed while {what} (HTTP {status})");
            if !body.trim().is_empty() {
                msg.push_str(&format!(": {}", detail()))
            }
            if status == 401 {
                msg.push_str("\nSuggestion: Run: agentio reauth")
            }
            return Err(Error(code, msg));
        }
        if body.trim().is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(&body).map_err(|_| {
            Error(
                "API_ERROR",
                format!("Falco returned malformed JSON while {what}: {}", detail()),
            )
        })
    }
    fn organization(&self) -> Result<Value> {
        let org = self.billing(
            "GET",
            &format!("organizations/{}/detail", enc(self.org)),
            Value::Null,
            "reading the billing organization",
        )?;
        if org.is_null() {
            return Err(Error(
                "NOT_FOUND",
                format!("No billing settings for organization {}", self.org),
            ));
        }
        Ok(org)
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
pub fn prepare(a: &Args) -> Result<()> {
    match a.path.join(" ").as_str() {
        "falco customers search"
            if ["name", "vat"]
                .iter()
                .all(|k| a.get(k).unwrap_or_default().is_empty()) =>
        {
            return Err(invalid("Give --name, --vat, or both"));
        }
        "falco customers create" | "falco customers update" => {
            customers::fields(a)?;
        }
        "falco invoices create" => {
            invoices::dates(a)?;
        }
        _ => {}
    }
    Ok(())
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
            "customers create" => "create a customer",
            "customers update" => "update a customer",
            "invoices delete" => "delete a draft",
            "invoices create" if a.has("credit-note") => "create a draft credit-note",
            "invoices create" => "create a draft invoice",
            "invoices send" => "send an invoice",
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
