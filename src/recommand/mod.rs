mod documents;
mod errors;
mod input;
mod send;
use crate::{
    cli::*,
    google::{items, text},
    plugins::Context,
    profiles, services,
};
use base64::{Engine, engine::general_purpose::STANDARD};
pub use input::prepare;
use input::*;
use serde_json::{Value, json};
use std::path::Path;
fn segment(raw: &str, what: &str) -> Result<String> {
    let s = raw.trim_matches(js_space);
    if s.is_empty() {
        return Err(invalid(format!("The {what} cannot be empty")));
    }
    if matches!(s, "." | "..") {
        return Err(invalid(format!("\"{s}\" is not a valid {what}")));
    }
    Ok(services::encode_component(s))
}
// These collection item IDs are opaque in the API. Preserve spaces while
// refusing empty and dot segments that could target the collection itself.
fn item_segment(raw: &str, what: &str) -> Result<String> {
    if matches!(raw.trim_matches(js_space), "" | "." | "..") {
        return segment(raw, what);
    }
    Ok(services::encode_component(raw))
}

fn required_field<'a>(response: &'a Value, field: &str, expression: &str) -> Result<&'a Value> {
    match response.get(field) {
        Some(value) if !value.is_null() => Ok(value),
        missing => {
            let name = if missing.is_some() {
                "null"
            } else {
                "undefined"
            };
            Err(Error(
                "UNKNOWN_ERROR",
                format!("{name} is not an object (evaluating '{expression}')"),
            ))
        }
    }
}

// Recommand defaults only missing and null collections to []. Preserve all
// other values for JSON output, including provider-specific error details.
fn list_value(mut response: Value, field: &str) -> Value {
    match response.get_mut(field) {
        Some(value) if !value.is_null() => value.take(),
        _ => json!([]),
    }
}

fn list_length(value: &Value) -> Value {
    match value {
        Value::Array(rows) => rows.len().into(),
        Value::String(s) => s.encode_utf16().count().into(),
        _ => value["length"].clone(),
    }
}

// Setup and commands without --company both use companies.length === 1.
// Keep a missing first row distinct from a row with no id.
fn sole_company(companies: &Value) -> Result<Option<&Value>> {
    let first = match companies {
        Value::Array(rows) if rows.len() == 1 => rows.first(),
        Value::Object(_) if companies["length"].as_f64() == Some(1.0) => companies.get("0"),
        Value::String(s) if s.encode_utf16().count() == 1 => Some(companies),
        _ => return Ok(None),
    };
    match first {
        None | Some(Value::Null) => Err(js_missing_object(first, "companies[0].id")),
        row => Ok(row),
    }
}

fn print_rows(value: &Value, empty: &str, row: impl Fn(&Value) -> Result<()>) -> Result<()> {
    if !js_truthy(&list_length(value)) {
        println!("{empty}");
        return Ok(());
    }
    match value {
        Value::Array(rows) => rows.iter().try_for_each(row),
        Value::String(s) => s
            .chars()
            .try_for_each(|c| row(&Value::String(c.to_string()))),
        _ => Err(js_not_iterable(value)),
    }
}

fn cell(value: &Value) -> String {
    if value.is_null() {
        "-".to_owned()
    } else {
        js_label(value)
    }
}

fn query(path: &str, pairs: &[(&str, String)]) -> String {
    if pairs.is_empty() {
        return path.to_owned();
    }
    let mut params = url::form_urlencoded::Serializer::new(String::new());
    params.extend_pairs(pairs.iter().map(|(k, v)| (*k, v)));
    format!("{path}?{}", params.finish())
}
struct Api<'a>(&'a Value);
impl Api<'_> {
    fn send(
        &self,
        method: &str,
        path: &str,
        data: Value,
        key: Option<&str>,
        accept: &str,
    ) -> Result<ureq::Body> {
        let base = text(self.0, "url").trim_end_matches('/');
        let origin = url::Url::parse(base)
            .map_err(|_| Error("UNKNOWN_ERROR", "Invalid URL".into()))?
            .origin()
            .ascii_serialization();
        let url = format!("{base}/api/{path}");
        let auth = format!(
            "Basic {}",
            STANDARD.encode(format!(
                "{}:{}",
                js_field(self.0, "apiKey"),
                js_field(self.0, "apiSecret")
            ))
        );
        let client: ureq::Agent = crate::services::http_agent(std::time::Duration::from_secs(60));
        macro_rules! headers {
            ($r:expr) => {
                $r.header("Authorization", &auth).header("Accept", accept)
            };
        }
        let mut res = match method {
            "GET" => headers!(client.get(&url)).call(),
            "POST" => {
                let mut req = headers!(client.post(&url));
                if let Some(k) = key {
                    req = req.header("Idempotency-Key", format!("\"{k}\""))
                }
                if data.is_null() {
                    req.send_empty()
                } else {
                    req.header("Content-Type", "application/json")
                        .send(js_json(&data, false).as_bytes())
                }
            }
            "PUT" => headers!(client.put(&url))
                .header("Content-Type", "application/json")
                .send(js_json(&data, false).as_bytes()),
            "DELETE" => headers!(client.delete(&url)).call(),
            _ => return Err(invalid("Unsupported Recommand method")),
        }
        .map_err(|e| {
            let msg = if matches!(e, ureq::Error::Timeout(_)) {
                format!("Recommand at {origin} did not answer within 60 seconds")
            } else {
                format!("Cannot reach Recommand at {origin}")
            };
            Error(
                "NETWORK_ERROR",
                format!("{msg}\nSuggestion: Check the profile URL and your network"),
            )
        })?;
        let code = res.status().as_u16();
        if !res.status().is_success() {
            // HTTP errors retain their status and Retry-After even when the
            // optional error details could not be read in full.
            let raw = services::response_bytes(res.body_mut(), 256 * 1024 * 1024, "Recommand")
                .unwrap_or_default();
            let mut err = errors::response(
                code,
                &raw,
                services::retry_after(res.headers()).as_deref(),
                method == "POST" && path.ends_with("/send") && path.matches('/').count() == 2,
                key,
            );
            err.1 = crate::oauth::redact(
                err.1,
                [
                    auth.as_str(),
                    auth.trim_start_matches("Basic "),
                    text(self.0, "apiKey"),
                    text(self.0, "apiSecret"),
                ],
            );
            return Err(err);
        }
        Ok(res.into_body())
    }
    fn call(&self, method: &str, path: &str, data: Value) -> Result<Value> {
        self.json(method, &format!("v1/{path}"), data, None)
    }
    fn json(&self, method: &str, path: &str, data: Value, key: Option<&str>) -> Result<Value> {
        let mut body = self.send(method, path, data, key, "application/json")?;
        let bytes = services::response_bytes(&mut body, 256 * 1024 * 1024, "Recommand")?;
        let decoded = services::fetch_text(&bytes);
        if decoded.is_empty() {
            return Ok(json!({}));
        }
        let mut v = parse_bounded(decoded.as_bytes()).map_err(|_| {
            Error(
                "API_ERROR",
                format!(
                    "Recommand answered {method} /api/{} with something that is not JSON",
                    path.split('?').next().unwrap()
                ),
            )
        })?;
        if let Some(o) = v.as_object_mut() {
            o.shift_remove("success");
        } else {
            return Ok(json!({"value":v}));
        }
        Ok(v)
    }
    fn get(&self, path: &str) -> Result<Value> {
        self.call("GET", path, Value::Null)
    }
    fn environment(&self) -> Result<(&'static str, Value)> {
        match self.get("playgrounds/current") {
            Ok(v) => {
                let team = required_field(&v, "playground", "playground.useTestNetwork")?;
                let env = if js_truthy(&team["useTestNetwork"]) {
                    "test-network"
                } else {
                    "playground"
                };
                Ok((env, team.clone()))
            }
            Err(Error("NOT_FOUND", _)) => Ok(("live", Value::Null)),
            Err(e) => Err(e),
        }
    }
    fn verify(&self) -> Result<(&'static str, Value)> {
        self.json("GET", "core/auth/verify", Value::Null, None)?;
        self.environment()
    }
    // Keep a missing id distinct from JSON null. Queries omit an absent
    // value, while delivery requires a string when building the URL.
    fn company(&self, a: &Args) -> Result<Option<Value>> {
        let given = a.get("company").map(|s| s.trim_matches(js_space));
        if let Some(s) = given.filter(|s| s.starts_with("c_")) {
            return Ok(Some(s.into()));
        }
        if given.is_none() && js_truthy(&self.0["defaultCompanyId"]) {
            return Ok(Some(self.0["defaultCompanyId"].clone()));
        }
        let v = self.get("companies")?;
        let rows = items(&v, "companies");
        if let Some(wanted) = given {
            if !v["companies"].is_null() && !v["companies"].is_array() {
                return Err(Error("UNKNOWN_ERROR", concat!(
                    "(await client.listCompanies()).filter is not a function. ",
                    "(In '(await client.listCompanies()).filter((c) => c.vatNumber?.toUpperCase() === text.toUpperCase() || c.enterpriseNumber === text)', ",
                    "'(await client.listCompanies()).filter' is undefined)"
                ).into()));
            }
            // Bun filters the entire list before using a match. A malformed
            // later row must stop delivery even if the first row matched.
            let vat = wanted.to_uppercase();
            let mut found = None;
            let mut ambiguous = false;
            for row in rows {
                if row.is_null() {
                    return Err(Error(
                        "UNKNOWN_ERROR",
                        "null is not an object (evaluating 'c.vatNumber')".into(),
                    ));
                }
                let vat_matches = match &row["vatNumber"] {
                    Value::Null => false,
                    Value::String(number) => number.to_uppercase() == vat,
                    _ => return Err(Error("UNKNOWN_ERROR", "c.vatNumber?.toUpperCase is not a function. (In 'c.vatNumber?.toUpperCase()', 'c.vatNumber?.toUpperCase' is undefined)".into())),
                };
                if vat_matches || row["enterpriseNumber"] == wanted {
                    ambiguous |= found.replace(row).is_some();
                }
            }
            if !ambiguous && let Some(company) = found {
                return Ok(company.get("id").cloned());
            }
            let raw = a.get("company").unwrap_or(wanted);
            return Err(invalid(format!(
                "No single company matches \"{raw}\"\nSuggestion: Give a company id: agentio recommand companies list"
            )));
        }
        let companies = list_value(v, "companies");
        if let Some(company) = sole_company(&companies)? {
            return Ok(company.get("id").cloned());
        }
        if !js_truthy(&list_length(&companies)) {
            return Err(invalid(
                "The team has no company yet\nSuggestion: Create one: agentio recommand companies create",
            ));
        }
        let Some(rows) = companies.as_array() else {
            return Err(Error(
                "UNKNOWN_ERROR",
                "companies.map is not a function. (In 'companies.map((c) => `${c.id} ${c.name}`)', 'companies.map' is undefined)".into(),
            ));
        };
        let options = rows
            .iter()
            .map(|row| {
                if row.is_null() {
                    return Err(js_missing_object(Some(row), "c.id"));
                }
                Ok(format!(
                    "{} {}",
                    interpolate_field(row, "id")?,
                    interpolate_field(row, "name")?
                ))
            })
            .collect::<Result<Vec<_>>>()?
            .join("; ");
        Err(invalid(format!(
            "Several companies: say which with --company\nSuggestion: {options}"
        )))
    }
    fn confirm(&self, a: &Args, op: &str) -> Result<()> {
        if !matches!(text(self.0, "environment"), "playground" | "test-network") && !a.has("yes") {
            return Err(invalid(format!(
                "Refusing to {op} on a live Recommand team without --yes\nSuggestion: This cannot be undone. Check it with --dry-run where the command has one, then add --yes"
            )));
        }
        Ok(())
    }
}
pub fn validate(_: &str, c: &Value) -> Result<String> {
    let (env, p) = Api(c).verify()?;
    if c["environment"] != env {
        return Err(config(format!(
            "The key now belongs to a {env} team, not {}",
            js_field(c, "environment")
        )));
    }
    if js_truthy(&p["name"]) {
        check_interpolation(&p["name"])?;
        Ok(format!("{env} · {}", js_label(&p["name"])))
    } else {
        Ok(env.into())
    }
}
pub fn setup(a: &Args) -> Result<profiles::SetupResult> {
    let raw = server_answer(
        "Recommand URL",
        a.get("url").unwrap_or("https://app.recommand.eu"),
    )?;
    let key = setup::answer_or_ask(
        &json!({"label":"API key","kind":"text","help":"The key id from Recommand, API Keys (key_...)"}),
        a.get("api-key"),
    )?;
    let secret = setup::answer_or_ask(
        &json!({"label":"API secret","kind":"secret"}),
        a.get("api-secret"),
    )?;
    let mut c = json!({"url":raw,"apiKey":key,"apiSecret":secret});
    let api = Api(&c);
    let (env, p) = api.verify()?;
    if env == "live" {
        eprintln!("The key works: a live team")
    } else {
        check_interpolation(&p["name"])?;
        eprintln!(
            "The key works: playground \"{}\"{}",
            js_field(&p, "name"),
            if env == "test-network" {
                " on the Peppol Test Network"
            } else {
                ""
            }
        );
    }
    let company = if let Some(id) = a.get("company") {
        if id.trim_matches(js_space).is_empty() {
            return Err(invalid("Company id is required"));
        }
        let response = api.get(&format!("companies/{}", segment(id, "company id")?))?;
        let company = required_field(
            &response,
            "company",
            r#"(await probe.getCompany(checkAnswer({ label: "Company id", kind: "text" }, options.company))).id"#,
        )?;
        company.get("id").cloned()
    } else {
        let companies = list_value(api.get("companies")?, "companies");
        if let Some(company) = sole_company(&companies)? {
            eprintln!("Default company: {}", interpolate_field(company, "name")?);
            company.get("id").cloned()
        } else {
            let count = match &companies {
                Value::Array(_) | Value::String(_) => js_label(&list_length(&companies)),
                _ => interpolate_field(&companies, "length")?.into_owned(),
            };
            eprintln!("{count} companies: commands that act for one take --company");
            None
        }
    };
    if env == "live" {
        eprintln!(
            "Live team: sends and deletes need --yes. Prefer a key with only the permissions the agent needs, and --read-only for reading"
        )
    }
    c["environment"] = env.into();
    // Bun derives the suggested profile name even with --profile.
    // Reject malformed names before persisting any credentials.
    let team_name = if js_truthy(&p) {
        let name = required_field(&p, "name", "text.toLowerCase")?;
        let name = name.as_str().ok_or_else(|| {
            Error(
                "UNKNOWN_ERROR",
                "text.toLowerCase is not a function. (In 'text.toLowerCase()', 'text.toLowerCase' is undefined)".into(),
            )
        })?;
        if let Some(id) = p.get("id") {
            c["teamId"] = id.clone();
        }
        c["teamName"] = name.into();
        name
    } else {
        ""
    };
    if let Some(id) = company.filter(js_truthy) {
        c["defaultCompanyId"] = id;
    }
    use unicode_normalization::UnicodeNormalization;
    let slug = team_name
        .to_lowercase()
        .nfd()
        .filter(|c| !('\u{300}'..='\u{36f}').contains(c))
        .collect::<String>()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");

    Ok(profiles::SetupResult::new(
        if slug.is_empty() {
            "default"
        } else {
            &slug[..slug.len().min(40)]
        },
        c,
        Some(&format!("Recommand profile saved ({env})")),
    ))
}
fn mask(v: &mut Value) {
    match v {
        Value::Array(a) => a.iter_mut().for_each(mask),
        Value::Object(o) => {
            for (k, val) in o {
                if k == "secret" && val.as_str().is_some_and(|s| !s.is_empty()) {
                    *val = "********".into()
                } else {
                    mask(val)
                }
            }
        }
        _ => (),
    }
}
fn print(a: &Args, mut v: Value) {
    mask(&mut v);
    println!("{}", js_json(&v, !a.has("json")));
}
fn paging(a: &Args, params: &mut Vec<(&'static str, String)>) -> Result<()> {
    for k in ["limit", "page"] {
        if let Some(raw) = a.get(k) {
            let digits = raw.trim_matches(js_space);
            let n = digits
                .parse::<f64>()
                .ok()
                .filter(|n| {
                    digits.bytes().all(|b| b.is_ascii_digit())
                        && *n >= 1.0
                        && (k != "limit" || *n <= 200.0)
                })
                .ok_or_else(|| {
                    invalid(if k == "limit" {
                        "--limit must be a whole number from 1 to 200"
                    } else {
                        "--page must be a whole number from 1"
                    })
                })?;
            params.push((k, decimal_string(n)))
        }
    }
    Ok(())
}
fn fields(a: &Args, v: &mut Value, keys: &[(&str, &str)]) {
    for (flag, k) in keys {
        if let Some(s) = a.get(flag) {
            v[*k] = s.trim_matches(js_space).into()
        }
    }
}
fn writable(ctx: &Context, op: &str) -> Result<()> {
    ctx.writable(op)?;
    eprintln!(
        "recommand [{}] {}: {op}",
        text(ctx.credentials, "environment"),
        ctx.profile
    );
    Ok(())
}
fn collection(ctx: &Context, api: &Api, group: &str, op: &str) -> Result<()> {
    let a = ctx.args;
    let company = group == "companies";
    let nested = company && a.path.len() == 4;
    let mut body = Value::Null;
    let method = match op {
        "list" | "get" | "schemes" | "migrations" => "GET",
        "create" | "upsert" | "add" | "verify" | "migrate" | "label" => "POST",
        "delete" | "unlabel" => "DELETE",
        "update" => "PUT",
        _ => return Err(invalid("Unknown collection command")),
    };
    if method != "GET" {
        let operation = if nested && op == "migrate" {
            "migrate an identifier".to_owned()
        } else if nested {
            format!("{op} a company {}", a.path[2].trim_end_matches('s'))
        } else if company && matches!(op, "delete" | "verify") {
            format!("{op} company {}", a.arg(0)?)
        } else if company {
            format!("{op} a company")
        } else if matches!(op, "label" | "unlabel") {
            format!("{op} supplier {}", a.arg(0)?)
        } else {
            format!("{op} a {}", group.trim_end_matches('s'))
        };
        writable(ctx, &operation)?
    }
    if company && !nested && op == "delete" {
        api.confirm(a, "delete a company")?;
    }
    let mut path = group.to_string();
    let mut key = "";
    if nested {
        let (route, k) = match a.path[2].as_str() {
            "identifiers" => ("identifiers", "identifiers"),
            "document-types" => ("document-types", "documentTypes"),
            "notification-emails" => ("notification-email-addresses", "notificationEmailAddresses"),
            _ => return Err(invalid("Unknown company collection")),
        };
        path = format!("companies/{}/{route}", segment(a.arg(0)?, "company id")?);
        key = k
    }
    if matches!(
        op,
        "get" | "verify" | "update" | "delete" | "migrate" | "migrations" | "label" | "unlabel"
    ) {
        path.push('/');
        let id = if nested {
            item_segment(a.arg(1)?, "company item id")?
        } else {
            let name = if company {
                "company"
            } else {
                group.trim_end_matches('s')
            };
            segment(a.arg(0)?, &format!("{name} id"))?
        };
        path.push_str(&id);
    }
    match op {
        "list" => {
            let mut params = vec![];
            if !nested {
                for (flag, k) in [
                    ("vat", "vatNumber"),
                    ("enterprise-number", "enterpriseNumber"),
                    ("search", "search"),
                ] {
                    if let Some(s) = a.get(flag) {
                        params.push((k, s.into()))
                    }
                }
                paging(a, &mut params)?;
            }
            path = query(&path, &params);
        }
        "create" | "add" | "update" | "upsert" => {
            body = prepared(a)?;
        }
        "label" | "unlabel" => {
            path.push_str(&format!("/labels/{}", item_segment(a.arg(1)?, "label id")?))
        }
        "verify" | "schemes" | "migrations" => path.push_str(&format!("/{op}")),
        "migrate" => {
            path.push_str("/migration");
            body = json!({"migrationKey":a.get("migration-key")})
        }
        _ => (),
    }
    let v = api.call(method, &path, body)?;
    if company && !nested && op == "list" {
        let rows = list_value(v, "companies");
        if a.has("json") {
            print(a, rows)
        } else {
            print_rows(&rows, "No companies.", |r| {
                if r.is_null() {
                    return Err(Error(
                        "UNKNOWN_ERROR",
                        "null is not an object (evaluating 'company.id')".into(),
                    ));
                }
                println!(
                    "{}  {}  {}  {}  {}",
                    cell(&r["id"]),
                    cell(&r["name"]),
                    cell(&r["vatNumber"]),
                    if js_truthy(&r["isVerified"]) {
                        "verified"
                    } else {
                        "not verified"
                    },
                    if js_truthy(&r["isSmpRecipient"]) {
                        "receives"
                    } else {
                        "sends only"
                    }
                );
                Ok(())
            })?;
        }
    } else if company && !nested && op == "get" {
        if let Some(company) = v.get("company") {
            print(a, company.clone())
        } else {
            println!("undefined")
        }
    } else if nested && op == "list" && !v[key].is_null() {
        print(a, v[key].clone())
    } else {
        print(a, v)
    }
    Ok(())
}
pub fn run(ctx: &Context) -> Result<()> {
    let a = ctx.args;
    let api = Api(ctx.credentials);
    let group = a.path[1].as_str();
    let op = a.path.last().unwrap().as_str();
    let value = match group {
        "whoami" => {
            let (env, p) = api.verify()?;
            let list = api.get("companies")?;
            if !list["companies"].is_null() && !list["companies"].is_array() {
                return Err(Error("UNKNOWN_ERROR", concat!(
                    "companies.map is not a function. (In 'companies.map((c) => ({ id: c.id, name: c.name, ",
                    "vatNumber: c.vatNumber, isVerified: c.isVerified, isSmpRecipient: c.isSmpRecipient }))', 'companies.map' is undefined)"
                ).into()));
            }
            let companies = items(&list, "companies")
                .iter()
                .map(|row| {
                    if row.is_null() {
                        return Err(Error(
                            "UNKNOWN_ERROR",
                            "null is not an object (evaluating 'c.id')".into(),
                        ));
                    }
                    let mut out = json!({});
                    for key in ["id", "name", "vatNumber", "isVerified", "isSmpRecipient"] {
                        if let Some(v) = row.get(key) {
                            out[key] = v.clone()
                        }
                    }
                    Ok(out)
                })
                .collect::<Result<Vec<_>>>()?;
            let mut v = json!({"profile":ctx.profile,"environment":env});
            if js_truthy(&p) {
                let mut team = json!({});
                for key in ["id", "name"] {
                    if let Some(value) = p.get(key) {
                        team[key] = value.clone();
                    }
                }
                v["team"] = team;
            }
            v["defaultCompanyId"] = ctx.credentials["defaultCompanyId"].clone();
            v["companies"] = companies.into();
            v
        }
        "playground" if op == "show" => {
            let (env, p) = api.environment()?;
            if !js_truthy(&p) {
                return Err(Error(
                    "NOT_FOUND",
                    "This profile's team is a live team, not a playground".into(),
                ));
            }
            json!({"environment":env,"playground":p})
        }
        "playground" => {
            writable(ctx, &format!("create playground \"{}\"", a.arg(0)?))?;
            api.call(
                "POST",
                "playgrounds",
                json!({"name":a.arg(0)?,"useTestNetwork":a.has("test-network")}),
            )?
        }
        "peppol" => {
            let arg = a.arg(0)?;
            let (path, body) = match op {
                "search" => ("search-peppol-directory", json!({"query":arg})),
                "supports" => {
                    let mut v =
                        json!({"peppolAddress":send::address(arg)?,"documentType":a.arg(1)?});
                    if let Some(id) = a.get("process-id").filter(|s| !s.is_empty()) {
                        v["processId"] = id.into()
                    }
                    ("verify-document-support", v)
                }
                "verify" => {
                    let mut v = json!({"peppolAddress":send::address(arg)?});
                    if a.has("endpoint-details") {
                        v["includeEndpointDetails"] = true.into()
                    }
                    if a.has("business-card") {
                        v["includeBusinessCard"] = true.into()
                    }
                    ("verify", v)
                }
                _ => return Err(invalid("Invalid Peppol command")),
            };
            api.call("POST", path, body)?
        }
        "documents" => return documents::run(ctx, &api, op),
        "send" => return send::run(ctx, &api, op),
        "companies" | "labels" | "webhooks" | "customers" | "suppliers" => {
            return collection(ctx, &api, group, op);
        }
        _ => return Err(invalid("Unknown Recommand command")),
    };
    print(a, value);
    Ok(())
}
