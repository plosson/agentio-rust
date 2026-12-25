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
    ) -> Result<Vec<u8>> {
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
        let client: ureq::Agent = ureq::Agent::config_builder()
            .max_redirects(0)
            .timeout_global(Some(std::time::Duration::from_secs(60)))
            .http_status_as_error(false)
            .build()
            .into();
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
        let raw = res
            .body_mut()
            .with_config()
            .limit(256 * 1024 * 1024)
            .read_to_vec()
            .map_err(|_| Error("API_ERROR", "Incomplete Recommand response".into()))?;
        if !(200..300).contains(&code) {
            let after = res
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok());
            let mut err = errors::response(
                code,
                &raw,
                after,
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
        Ok(raw)
    }
    fn call(&self, method: &str, path: &str, data: Value) -> Result<Value> {
        self.json(method, &format!("v1/{path}"), data, None)
    }
    fn json(&self, method: &str, path: &str, data: Value, key: Option<&str>) -> Result<Value> {
        let bytes = self.send(method, path, data, key, "application/json")?;
        let decoded = services::fetch_text(&bytes);
        if decoded.is_empty() {
            return Ok(json!({}));
        }
        let mut v = serde_json::from_str::<Value>(&decoded).map_err(|_| {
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
            Ok(v) if v["playground"].is_object() => Ok((
                if v["playground"]["useTestNetwork"] == true {
                    "test-network"
                } else {
                    "playground"
                },
                v["playground"].clone(),
            )),
            Ok(v) => {
                required_field(&v, "playground", "playground.useTestNetwork")?;
                Err(config("Invalid playground response"))
            }
            Err(Error("NOT_FOUND", _)) => Ok(("live", Value::Null)),
            Err(e) => Err(e),
        }
    }
    fn verify(&self) -> Result<(&'static str, Value)> {
        self.json("GET", "core/auth/verify", Value::Null, None)?;
        self.environment()
    }
    fn company(&self, a: &Args) -> Result<String> {
        let given = a.get("company").map(|s| s.trim_matches(js_space));
        if let Some(s) = given.filter(|s| s.starts_with("c_")) {
            return Ok(s.into());
        }
        if given.is_none()
            && let Some(s) = self.0["defaultCompanyId"].as_str()
        {
            return Ok(s.into());
        }
        let v = self.get("companies")?;
        let mut list = items(&v, "companies").iter().filter(|x| {
            given.is_none_or(|s| {
                !s.is_empty()
                    && (text(x, "vatNumber").eq_ignore_ascii_case(s) || x["enterpriseNumber"] == s)
            })
        });
        let first = list.next().and_then(|x| x["id"].as_str());
        if let Some(id) = first
            && list.next().is_none()
        {
            return Ok(id.into());
        }
        if let Some(raw) = a.get("company") {
            return Err(invalid(format!(
                "No single company matches \"{raw}\"\nSuggestion: Give a company id: agentio recommand companies list"
            )));
        }
        let rows = items(&v, "companies");
        if rows.is_empty() {
            return Err(invalid(
                "The team has no company yet\nSuggestion: Create one: agentio recommand companies create",
            ));
        }
        let options = rows
            .iter()
            .map(|c| format!("{} {}", text(c, "id"), text(c, "name")))
            .collect::<Vec<_>>()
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
    Ok(
        if let Some(name) = p["name"].as_str().filter(|s| !s.is_empty()) {
            format!("{env} · {name}")
        } else {
            env.into()
        },
    )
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
        eprintln!(
            "The key works: playground \"{}\"{}",
            text(&p, "name"),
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
        Some(api.get(&format!("companies/{}", segment(id, "company id")?))?["company"].clone())
    } else {
        let v = api.get("companies")?;
        let list = items(&v, "companies");
        if list.len() == 1 {
            eprintln!("Default company: {}", text(&list[0], "name"))
        } else {
            eprintln!(
                "{} companies: commands that act for one take --company",
                list.len()
            )
        }
        (list.len() == 1).then(|| list[0].clone())
    };
    if env == "live" {
        eprintln!(
            "Live team: sends and deletes need --yes. Prefer a key with only the permissions the agent needs, and --read-only for reading"
        )
    }
    c["environment"] = env.into();
    if !p.is_null() {
        c["teamId"] = p["id"].clone();
        c["teamName"] = p["name"].clone()
    }
    if let Some(v) = company {
        c["defaultCompanyId"] = v["id"]
            .as_str()
            .ok_or_else(|| config("Missing company id"))?
            .into()
    }
    use unicode_normalization::UnicodeNormalization;
    let slug = text(&p, "name")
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
        let rows = items(&v, "companies");
        if a.has("json") {
            print(a, json!(rows))
        } else {
            if rows.is_empty() {
                println!("No companies.")
            }
            for r in rows {
                println!(
                    "{}  {}  {}  {}  {}",
                    text(r, "id"),
                    text(r, "name"),
                    r["vatNumber"].as_str().unwrap_or("-"),
                    if r["isVerified"] == true {
                        "verified"
                    } else {
                        "not verified"
                    },
                    if r["isSmpRecipient"] == true {
                        "receives"
                    } else {
                        "sends only"
                    }
                )
            }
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
            let companies = items(&list, "companies")
                .iter()
                .map(|row| {
                    let mut out = json!({});
                    for key in ["id", "name", "vatNumber", "isVerified", "isSmpRecipient"] {
                        if let Some(v) = row.get(key) {
                            out[key] = v.clone()
                        }
                    }
                    out
                })
                .collect::<Vec<_>>();
            let mut v = json!({"profile":ctx.profile,"environment":env});
            if !p.is_null() {
                v["team"] = json!({"id":p["id"],"name":p["name"]})
            }
            v["defaultCompanyId"] = ctx.credentials["defaultCompanyId"].clone();
            v["companies"] = companies.into();
            v
        }
        "playground" if op == "show" => {
            let (env, p) = api.environment()?;
            if p.is_null() {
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
