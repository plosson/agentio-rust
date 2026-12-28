use crate::{
    cli::*,
    google::{enc, items, query, text},
    plugins::Context,
    profiles, services,
};
use serde_json::{Value, json};
use services::fields::Shape;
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
// Account verification, setup and renewal use the same membership
// records. Keep their order and nulls for the picker and Array.find.
const ACCOUNT_FIELDS: services::fields::Fields = {
    use services::fields::Shape::{Keep, Rows};
    &[
        ("id", Keep),
        ("email", Keep),
        ("firstName", Keep),
        ("lastName", Keep),
        (
            "organizations",
            Rows(&[("id", Keep), ("name", Keep), ("vatNumber", Keep)]),
        ),
    ]
};
const API: &str = "https://api.my-falco.be";
const BILL: &str = "https://horusapi-billing.azurewebsites.net/api.billing";
const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);
struct Api<'a> {
    base: &'a str,
    bill: &'a str,
    token: &'a str,
    org: &'a str,
}
fn detail(body: &str, private: &[&str]) -> String {
    preview(&crate::oauth::redact(
        body.to_owned(),
        private.iter().copied(),
    ))
}
fn preview(msg: &str) -> String {
    let prefix = msg.encode_utf16().take(200).collect::<Vec<_>>();
    String::from_utf16_lossy(&prefix)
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
// Falco uses an empty bearer value for a missing or null access token.
fn access_token(c: &Value) -> std::borrow::Cow<'_, str> {
    if c["accessToken"].is_null() {
        "".into()
    } else {
        js_field_ref(c, "accessToken")
    }
}
impl<'a> Api<'a> {
    fn from(c: &'a Value) -> Result<Self> {
        Self::checked(text(c, "accessToken"), c)
    }
    fn checked(token: &'a str, c: &'a Value) -> Result<Self> {
        let org = text(c, "organizationId");
        segment(org)?;
        if token.is_empty() {
            return Err(config("Missing Falco token"));
        }
        Ok(Self::client(token, org))
    }
    fn client(token: &'a str, org: &'a str) -> Self {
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
        Self {
            base,
            bill,
            token,
            org,
        }
    }
    fn me(&self) -> Result<Value> {
        self.request_as(
            self.base,
            "GET",
            "user/me",
            Value::Null,
            "reading the account",
            Shape::Object(ACCOUNT_FIELDS),
        )
        .map(|doc| doc.value)
    }
    fn billing(&self, m: &str, p: &str, b: Value, what: &str) -> Result<Value> {
        self.request(self.bill, m, p, b, what)
    }
    fn billing_as(
        &self,
        m: &str,
        p: &str,
        b: Value,
        what: &str,
        shape: Shape,
    ) -> Result<JsonDocument> {
        self.request_as(self.bill, m, p, b, what, shape)
    }
    fn send(
        &self,
        method: &str,
        url: &str,
        body: &Value,
        accept: &str,
        what: &str,
    ) -> Result<ureq::http::Response<ureq::Body>> {
        services::request_following_redirects(
            method,
            url,
            Some(self.token),
            body,
            accept,
            TIMEOUT,
            services::FETCH_REDIRECT_LIMIT,
        )
        .map_err(|e| Error(e.0, format!("Could not reach Falco while {what}: {}", e.1)))
    }
    fn failure(&self, status: u16, body: &str, what: &str) -> Error {
        let mut msg = format!("Falco request failed while {what} (HTTP {status})");
        if !body.trim_matches(js_space).is_empty() {
            msg.push_str(&format!(": {}", detail(body, &[self.token])))
        }
        if status == 401 {
            msg.push_str("\nSuggestion: Run: agentio reauth")
        }
        Error(services::http_code(status), msg)
    }
    // Payment updates and file downloads use the HTTP status even when
    // Falco closes the connection before sending the full error message.
    fn check_status(&self, res: &mut ureq::http::Response<ureq::Body>, what: &str) -> Result<()> {
        if res.status().is_success() {
            return Ok(());
        }
        let bytes =
            services::response_bytes(res.body_mut(), 32 * 1024 * 1024, "Falco").unwrap_or_default();
        Err(self.failure(res.status().as_u16(), &services::fetch_text(&bytes), what))
    }
    fn request(&self, base: &str, m: &str, p: &str, b: Value, what: &str) -> Result<Value> {
        self.request_as(base, m, p, b, what, Shape::Keep)
            .map(|doc| doc.value)
    }
    fn request_as(
        &self,
        base: &str,
        m: &str,
        p: &str,
        b: Value,
        what: &str,
        shape: Shape,
    ) -> Result<JsonDocument> {
        let mut res = self.send(m, &format!("{base}/{p}"), &b, "application/json", what)?;
        if m == "PUT" && base == self.base {
            self.check_status(&mut res, what)?;
            return Ok(Value::Null.into());
        }
        let status = res.status().as_u16();
        let billing = base == self.bill;
        let import = p == "peppol/transfer-falco";
        const LIMIT: u64 = 32 * 1024 * 1024;
        // Only project successful responses. Keep the original error body
        // for the provider's error handling and validation messages.
        let bytes = match &shape {
            Shape::Object(fields) if res.status().is_success() => {
                services::response::read_fields(res.body_mut(), LIMIT, "Falco", fields)
            }
            Shape::Acknowledgement if res.status().is_success() => {
                services::response::read_object(res.body_mut(), LIMIT, "Falco", &[])
            }
            _ => services::response_bytes(res.body_mut(), LIMIT, "Falco"),
        };
        // The import endpoint treats unreadable responses as empty. Only
        // a complete reply can establish that a document was already imported.
        let body = if import {
            bytes.unwrap_or_default()
        } else {
            bytes?
        };
        let body = services::fetch_text(&body);
        let detail = || detail(&body, &[self.token]);
        if status == 400 && p == "customers/check-vat-number" && body.contains("No result provided")
        {
            return Ok(Value::Null.into());
        }
        if import && status == 400 && body.to_ascii_lowercase().contains("already_imported") {
            let id = text(&b, "PeppolDocumentId");
            return Err(payments::imported(&format!("Peppol document {id}")));
        }
        if !res.status().is_success() {
            return Err(self.failure(status, &body, what));
        }
        if body.is_empty() && import {
            return Err(Error(
                "API_ERROR",
                format!("Falco returned an empty body while {what}"),
            ));
        }
        if body.is_empty() || (billing && body.trim_matches(js_space).is_empty()) {
            return Ok(Value::Null.into());
        }
        let parsed = match shape {
            Shape::Output => JsonDocument::parse(&body, false),
            _ => shape
                .read(body.trim_start_matches([' ', '\t', '\n', '\r']))
                .map(JsonDocument::from),
        };
        parsed.map_err(|_| {
            Error(
                "API_ERROR",
                format!("Falco returned malformed JSON while {what}: {}", detail()),
            )
        })
    }
    fn organization(&self) -> Result<Value> {
        self.organization_as(Shape::Keep)
    }
    fn organization_as(&self, shape: Shape) -> Result<Value> {
        let org = self
            .billing_as(
                "GET",
                &format!("organizations/{}/detail", enc(self.org)),
                Value::Null,
                "reading the billing organization",
                shape,
            )?
            .value;
        if org.is_null() {
            return Err(Error(
                "NOT_FOUND",
                format!("No billing settings for organization {}", self.org),
            ));
        }
        Ok(org)
    }
    fn documents(&self, invoices: bool, all: bool, progress: bool) -> Result<Vec<Value>> {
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
            let what = if invoices {
                "listing invoices"
            } else {
                "listing Peppol documents"
            };
            let v = self.request(self.base, "GET", &query(&p, &q), Value::Null, what)?;
            let page = v.as_array().ok_or_else(malformed)?;
            if !all {
                return Ok(page.clone());
            }
            if page.is_empty() {
                break;
            }
            let count = rows.len();
            for x in page {
                let id = x["id"].as_str().ok_or_else(malformed)?;
                if seen.insert(id.to_owned()) {
                    rows.push(x.clone())
                }
            }
            if progress {
                eprintln!(
                    "  [page {}] +{} (total so far: {})",
                    i + 1,
                    rows.len() - count,
                    rows.len()
                )
            }
            if rows.len() == count {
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
fn missing_field(value: &str, field: &str) -> Error {
    Error(
        "UNKNOWN_ERROR",
        format!("{value} is not an object (evaluating '{field}')"),
    )
}
enum MembershipCheck {
    Validate,
    RefreshName,
}
// A missing membership and a malformed account response need different
// diagnostics. Like Array.find, stop inspecting entries after a match.
fn membership<'a>(me: &'a Value, c: &Value, check: MembershipCheck) -> Result<Option<&'a Value>> {
    if me.is_null() {
        return Err(missing_field("null", "me.organizations"));
    }
    let (variable, owner) = match check {
        MembershipCheck::Validate => ("o", "this"),
        MembershipCheck::RefreshName => ("org", "replacement"),
    };
    let organizations = match me.get("organizations") {
        None => return Err(missing_field("undefined", "me.organizations.find")),
        Some(Value::Null) => return Err(missing_field("null", "me.organizations.find")),
        Some(Value::Array(rows)) => rows,
        _ => {
            let predicate = format!("({variable}) => {variable}.id === {owner}.organizationId");
            return Err(Error(
                "UNKNOWN_ERROR",
                format!(
                    "me.organizations.find is not a function. (In 'me.organizations.find({predicate})', 'me.organizations.find' is undefined)"
                ),
            ));
        }
    };
    for org in organizations {
        if org.is_null() {
            return Err(missing_field("null", &format!("{variable}.id")));
        }
        if org.get("id") == c.get("organizationId")
            && !org["id"].is_object()
            && !org["id"].is_array()
        {
            return Ok(Some(org));
        }
    }
    Ok(None)
}
pub fn validate(_: &str, c: &Value) -> Result<String> {
    let token = access_token(c);
    let api = Api::client(&token, text(c, "organizationId"));
    let me = api.me()?;
    let org = membership(&me, c, MembershipCheck::Validate)?;
    let email = interpolate_field(&me, "email")?;
    let Some(org) = org else {
        return Err(Error(
            "AUTH_FAILED",
            format!(
                "{email} is no longer a member of organization {}",
                interpolate_field(c, "organizationId")?
            ),
        ));
    };
    Ok(format!("{email} — {}", interpolate_field(org, "name")?))
}
pub fn prepare(a: &mut Args) -> Result<()> {
    match a.path.join(" ").as_str() {
        "falco peppol list" | "falco peppol sync" | "falco invoices sync" => files::prepare(a)?,
        "falco peppol mark-paid" => {
            payments::status(a)?;
        }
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
            // Resolve today before profile lookup so a slow lookup crossing
            // midnight cannot change the validated invoice or due date.
            let (date, _) = invoices::dates(a)?;
            a.flags.insert("date".into(), vec![date.to_string()]);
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
    let token = access_token(ctx.credentials);
    let v = execute(ctx, &Api::checked(&token, ctx.credentials)?)?;
    output::print(ctx.args, &ctx.op(), &v);
    Ok(())
}
