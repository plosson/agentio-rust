mod documents;
mod send;
use crate::{
    cli::*,
    google::{enc, items, query, text},
    plugins::Context,
    profiles, services,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::path::Path;
fn segment(raw: &str) -> Result<String> {
    let s = raw.trim();
    if matches!(s, "" | "." | "..") {
        return Err(invalid("Invalid Recommand id"));
    }
    Ok(enc(s))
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
        let url = format!("{base}/api/{path}");
        let auth = format!(
            "Basic {}",
            STANDARD.encode(format!(
                "{}:{}",
                text(self.0, "apiKey"),
                text(self.0, "apiSecret")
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
                    req.send_json(data)
                }
            }
            "PUT" => headers!(client.put(&url)).send_json(data),
            "DELETE" => headers!(client.delete(&url)).call(),
            _ => return Err(invalid("Unsupported Recommand method")),
        }
        .map_err(|_| Error("NETWORK_ERROR", "Cannot connect to Recommand".into()))?;
        let code = res.status().as_u16();
        let raw = res
            .body_mut()
            .with_config()
            .limit(256 * 1024 * 1024)
            .read_to_vec()
            .map_err(|_| Error("API_ERROR", "Incomplete Recommand response".into()))?;
        if !(200..300).contains(&code) {
            let v = serde_json::from_slice::<Value>(&raw).unwrap_or_default();
            let mut messages = vec![];
            for (field, values) in v["errors"].as_object().into_iter().flatten() {
                for msg in values
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                {
                    messages.push(if field == "root" {
                        msg.to_owned()
                    } else {
                        format!("{field}: {msg}")
                    })
                }
            }
            let mut msg = format!("Recommand returned HTTP {code}");
            if !messages.is_empty() {
                msg.push_str(": ");
                msg.push_str(&messages.join("; "))
            }
            for secret in [text(self.0, "apiKey"), text(self.0, "apiSecret"), &auth] {
                if !secret.is_empty() {
                    msg = msg.replace(secret, "[redacted]")
                }
            }
            return Err(Error(
                match code {
                    400 | 422 => "INVALID_PARAMS",
                    401 => "AUTH_FAILED",
                    403 => "PERMISSION_DENIED",
                    404 => "NOT_FOUND",
                    429 => "RATE_LIMITED",
                    _ => "API_ERROR",
                },
                msg,
            ));
        }
        Ok(raw)
    }
    fn call(&self, method: &str, path: &str, data: Value) -> Result<Value> {
        self.json(method, &format!("v1/{path}"), data, None)
    }
    fn json(&self, method: &str, path: &str, data: Value, key: Option<&str>) -> Result<Value> {
        let bytes = self.send(method, path, data, key, "application/json")?;
        if bytes.is_empty() {
            return Ok(json!({}));
        }
        let mut v = serde_json::from_slice::<Value>(&bytes)
            .map_err(|_| Error("API_ERROR", "Invalid Recommand response".into()))?;
        if let Some(o) = v.as_object_mut() {
            o.shift_remove("success");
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
            Ok(_) => Err(config("Invalid playground response")),
            Err(Error("NOT_FOUND", _)) => Ok(("live", Value::Null)),
            Err(e) => Err(e),
        }
    }
    fn verify(&self) -> Result<(&'static str, Value)> {
        self.json("GET", "core/auth/verify", Value::Null, None)?;
        self.environment()
    }
    fn company(&self, a: &Args) -> Result<String> {
        let given = a.get("company").map(str::trim);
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
        Err(invalid("No single company matches. Specify --company <id>"))
    }
    fn confirm(&self, a: &Args, op: &str) -> Result<()> {
        if !matches!(text(self.0, "environment"), "playground" | "test-network") && !a.has("yes") {
            return Err(invalid(format!(
                "Refusing to {op} on a live Recommand team without --yes"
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
            text(c, "environment")
        )));
    }
    Ok(if let Some(name) = p["name"].as_str() {
        format!("{env} · {name}")
    } else {
        env.into()
    })
}
fn required<'a>(a: &'a Args, k: &str) -> Result<&'a str> {
    a.get(k)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| invalid(format!("Missing --{k}")))
}
pub fn setup(store: &mut dyn profiles::Target, a: &Args) -> Result<()> {
    let raw = a
        .get("url")
        .unwrap_or("https://app.recommand.eu")
        .trim_end_matches('/');
    crate::keys::origin(raw)?;
    let mut c = json!({"url":raw,"apiKey":answer(a,"api-key","API key",false)?,"apiSecret":answer(a,"api-secret","API secret",true)?});
    let api = Api(&c);
    let (env, p) = api.verify()?;
    let company = if let Some(id) = a.get("company") {
        Some(api.get(&format!("companies/{}", segment(id)?))?["company"].clone())
    } else {
        let v = api.get("companies")?;
        let list = items(&v, "companies");
        (list.len() == 1).then(|| list[0].clone())
    };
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
    let slug = text(&p, "name")
        .to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");

    profiles::add(
        store,
        a,
        "recommand",
        if slug.is_empty() {
            "default"
        } else {
            &slug[..slug.len().min(40)]
        },
        c,
        Some(&format!("Recommand profile saved ({env})")),
    )?;
    Ok(())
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
    if a.has("json") {
        println!("{v}")
    } else {
        println!("{v:#}")
    }
}
fn input(a: &Args, k: &str, inline: bool) -> Result<Value> {
    let Some(raw) = a.get(k) else {
        return Ok(json!({}));
    };
    let s = if inline && raw.trim_start().starts_with('{') {
        raw.to_owned()
    } else {
        services::input(raw)?
    };
    serde_json::from_str::<Value>(&s)
        .ok()
        .filter(Value::is_object)
        .ok_or_else(|| invalid(format!("--{k} must be a JSON object")))
}
fn code(s: &str, n: usize) -> Result<String> {
    let s = s.trim();
    if s.len() != n || !s.bytes().all(|b| b.is_ascii_alphabetic()) {
        return Err(invalid(format!("Expected a {n}-letter code")));
    }
    Ok(s.to_ascii_uppercase())
}
fn paging(a: &Args, params: &mut Vec<(&'static str, String)>) -> Result<()> {
    for k in ["limit", "page"] {
        if let Some(raw) = a.get(k) {
            let n = raw
                .trim()
                .parse::<usize>()
                .ok()
                .filter(|n| *n > 0 && (k != "limit" || *n <= 200))
                .ok_or_else(|| invalid(format!("Invalid --{k}")))?;
            params.push((k, n.to_string()))
        }
    }
    Ok(())
}
fn fields(a: &Args, v: &mut Value, keys: &[(&str, &str)]) {
    for (flag, k) in keys {
        if let Some(s) = a.get(flag) {
            v[*k] = s.trim().into()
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
    let mut path = group.to_string();
    let mut key = "";
    if nested {
        let (route, k) = match a.path[2].as_str() {
            "identifiers" => ("identifiers", "identifiers"),
            "document-types" => ("document-types", "documentTypes"),
            "notification-emails" => ("notification-email-addresses", "notificationEmailAddresses"),
            _ => return Err(invalid("Unknown company collection")),
        };
        path = format!("companies/{}/{route}", segment(a.arg(0)?)?);
        key = k
    }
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
    if matches!(
        op,
        "get" | "verify" | "update" | "delete" | "migrate" | "migrations" | "label" | "unlabel"
    ) {
        path.push('/');
        path.push_str(&segment(a.arg(nested as usize)?)?)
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
            body = input(a, "body", !company || nested)?;
            if company && !nested {
                fields(
                    a,
                    &mut body,
                    &[
                        ("name", "name"),
                        ("address", "address"),
                        ("postal-code", "postalCode"),
                        ("city", "city"),
                        ("vat", "vatNumber"),
                        ("enterprise-number", "enterpriseNumber"),
                        ("email", "email"),
                        ("phone", "phone"),
                    ],
                );
                if let Some(s) = a.get("country") {
                    body["country"] = code(s, 2)?.into()
                }
                if a.has("sends-only") {
                    body["isSmpRecipient"] = false.into()
                }
                if op == "update" && body == json!({}) {
                    return Err(invalid("Nothing to change"));
                }
            }
        }
        "label" | "unlabel" => path.push_str(&format!("/labels/{}", segment(a.arg(1)?)?)),
        "delete" if company && !nested => api.confirm(a, "delete a company")?,
        "verify" | "schemes" | "migrations" => path.push_str(&format!("/{op}")),
        "migrate" => {
            path.push_str("/migration");
            body = json!({"migrationKey":required(a,"migration-key")?})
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
        print(a, v["company"].clone())
    } else if nested && op == "list" && v.get(key).is_some() {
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
            let mut companies = items(&list, "companies").to_vec();
            for c in &mut companies {
                if let Some(o) = c.as_object_mut() {
                    o.retain(|k, _| {
                        matches!(
                            k.as_str(),
                            "id" | "name" | "vatNumber" | "isVerified" | "isSmpRecipient"
                        )
                    })
                }
            }
            let mut v = json!({"profile":ctx.profile,"environment":env,"defaultCompanyId":ctx.credentials["defaultCompanyId"],"companies":companies});
            if !p.is_null() {
                v["team"] = json!({"id":p["id"],"name":p["name"]})
            }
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
                    fields(a, &mut v, &[("process-id", "processId")]);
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
