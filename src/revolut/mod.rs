use crate::{
    cli::*,
    google::{enc, items, text},
    plugins::Context,
    profiles, services,
};
use serde_json::{Value, json};
use std::time::Duration;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
mod auth;
pub use auth::{refresh, setup, signin};
#[cfg(test)]
mod comparison;
mod display;
mod output;
mod records;
mod writes;
fn base(c: &Value) -> Result<&'static str> {
    #[cfg(test)]
    if let Ok(origin) = std::env::var("REVOLUT_FIXTURE") {
        assert!(origin.starts_with("http://127.0.0.1:"));
        static URL: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        return Ok(URL.get_or_init(|| format!("{origin}/{}/api/1.0", text(c, "environment"))));
    }
    match text(c, "environment") {
        "production" => Ok("https://b2b.revolut.com/api/1.0"),
        "sandbox" => Ok("https://sandbox-b2b.revolut.com/api/1.0"),
        _ => Err(invalid("Use sandbox or production")),
    }
}
struct Api<'a> {
    base: &'a str,
    token: &'a str,
}
fn malformed() -> Error {
    Error("API_ERROR", "Unexpected response from Revolut".into())
}
fn segment(s: &str) -> Result<String> {
    if matches!(s.trim_matches(js_space), "" | "." | "..") {
        return Err(invalid("Invalid resource ID"));
    }
    Ok(services::encode_component(s))
}
fn check_status(
    res: &mut ureq::http::Response<ureq::Body>,
    receipt: bool,
    token: &str,
) -> Result<()> {
    let status = res.status().as_u16();
    if res.status().is_success() {
        return Ok(());
    }
    let code = services::http_code(status);
    let hint = match status {
        401 => "\nSuggestion: Run: agentio revolut profile add to re-authorise",
        403 if receipt => {
            "\nSuggestion: The Revolut API app needs read access to expenses; check its permissions in the Revolut Business app"
        }
        _ => "",
    };
    let body = crate::services::response_bytes(res.body_mut(), 64 * 1024, "Revolut")?;
    let body = crate::oauth::redact(services::fetch_text(&body).into_owned(), [token]);
    Err(Error(
        code,
        format!("Revolut API error ({status}): {body}{hint}"),
    ))
}
impl<'a> Api<'a> {
    fn from(c: &'a Value) -> Result<Self> {
        let token = text(c, "accessToken");
        if token.is_empty() {
            return Err(config("Missing Revolut access token"));
        }
        Ok(Self {
            base: base(c)?,
            token,
        })
    }
    fn request(
        &self,
        method: &str,
        path: &str,
        body: &Value,
        receipt: bool,
    ) -> Result<ureq::http::Response<ureq::Body>> {
        let mut res = services::follow_redirects(
            method,
            &format!("{}{path}", self.base),
            REQUEST_TIMEOUT,
            services::FETCH_REDIRECT_LIMIT,
            |verb, url, authorized, remaining| {
                // Receipt storage may be on another origin. Account and
                // payee data used to construct payments must come from the API.
                if !authorized && !receipt {
                    return Err(Error(
                        "NETWORK_ERROR",
                        "Cross-origin API redirect refused".into(),
                    ));
                }
                services::request_with(
                    &services::http_agent(remaining),
                    verb,
                    url,
                    authorized.then_some(self.token),
                    body,
                    if receipt { "*/*" } else { "application/json" },
                )
            },
        )
        .map_err(|Error(code, msg)| {
            Error(code, format!("Could not reach the Revolut API: {msg}"))
        })?;
        check_status(&mut res, receipt, self.token)?;
        Ok(res)
    }
    // A missing object must fail before displaying a successful payment or
    // building a confirmation prompt from an empty record.
    fn object(&self, op: &str, path: &str, body: Value) -> Result<Value> {
        let field = match op {
            "expense" | "receipt" => "raw.spent_amount",
            "transaction" => "raw.card",
            "drafts get" | "drafts delete" => "raw.title",
            "drafts create" => r#"(await this.request("POST", "/payment-drafts", body)).id"#,
            _ => "raw.id",
        };
        let method = if body.is_null() { "GET" } else { "POST" };
        match self.call(op, method, path, body)? {
            None => Err(missing("undefined", field)),
            Some(Value::Null) => Err(missing("null", field)),
            Some(value) => {
                validate_record(op, &value)?;
                Ok(value)
            }
        }
    }
    // A 204 resolves to undefined in Bun. Preserve the distinction from a
    // JSON null until the caller consumes or discards the response.
    fn call(&self, op: &str, method: &str, path: &str, body: Value) -> Result<Option<Value>> {
        let res = self.request(method, path, &body, false)?;
        self.decode(res, |raw| records::decode(op, raw))
    }
    fn decode(
        &self,
        mut res: ureq::http::Response<ureq::Body>,
        parse: impl FnOnce(&str) -> serde_json::Result<Value>,
    ) -> Result<Option<Value>> {
        if res.status() == 204 {
            return Ok(None);
        }
        let bytes = crate::services::response_bytes(res.body_mut(), 32 * 1024 * 1024, "Revolut")?;
        let raw = services::fetch_text(&bytes);
        let value: Value = if raw.is_empty() {
            Value::Null
        } else {
            parse(&raw).map_err(|err| {
                if !self.token.is_empty() && raw.contains(self.token) {
                    return malformed();
                }
                Error("UNKNOWN_ERROR", services::json_parse_error(&raw, &err))
            })?
        };
        Ok(Some(value))
    }
    fn discard(&self, method: &str, path: &str) -> Result<()> {
        let res = self.request(method, path, &Value::Null, false)?;
        self.decode(res, |raw| services::fields::Shape::Acknowledgement.read(raw))?;
        Ok(())
    }
}
fn missing(value: &str, field: &str) -> Error {
    Error(
        "UNKNOWN_ERROR",
        format!("{value} is not an object (evaluating '{field}')"),
    )
}
// The provider maps these collections before returning a record, including
// when the caller only wants a name for a confirmation prompt.
fn validate_record(op: &str, record: &Value) -> Result<()> {
    let (key, mapper, field) = match op {
        "counterparties list"
        | "counterparties get"
        | "counterparties add"
        | "counterparties delete" => (
            "accounts",
            "(account) => ({
      id: account.id,
      name: account.name,
      bankCountry: account.bank_country,
      currency: account.currency,
      type: account.type,
      accountNo: account.account_no,
      iban: account.iban,
      sortCode: account.sort_code,
      routingNumber: account.routing_number,
      bic: account.bic,
      recipientCharges: account.recipient_charges
    })",
            "account.id",
        ),
        "drafts get" | "drafts delete" => {
            ("payments", "mapDraftPayment", "raw.current_charge_options")
        }
        _ => return Ok(()),
    };
    if !record[key].is_null() {
        let rows = mapped_array(&record[key], &format!("(raw.{key} ?? [])"), mapper)?;
        if rows.iter().any(Value::is_null) {
            return Err(missing("null", field));
        }
    }
    Ok(())
}
fn mapped_array<'a>(value: &'a Value, expression: &str, mapper: &str) -> Result<&'a [Value]> {
    value.as_array().map(Vec::as_slice).ok_or_else(|| {
        let detail = format!(
            "{expression}.map is not a function. \
             (In '{expression}.map({mapper})', '{expression}.map' is undefined)"
        );
        Error("UNKNOWN_ERROR", detail)
    })
}
// Two list endpoints also accept a missing array in an envelope.
// A malformed array must not be reported as a successful empty export.
fn list_rows<'a>(op: &str, response: Option<&'a Value>) -> Result<&'a [Value]> {
    let absent = |expr: &str| {
        missing(
            if response.is_none() {
                "undefined"
            } else {
                "null"
            },
            expr,
        )
    };
    let raw = response.unwrap_or(&Value::Null);
    let (rows, expression, mapper, first_field) = match op {
        "accounts" => (
            raw,
            r#"(await this.request("GET", "/accounts"))"#,
            "mapAccount",
            "raw.id",
        ),
        "counterparties list" => (
            raw,
            r#"(await this.request("GET", "/counterparties"))"#,
            "mapCounterparty",
            "raw.id",
        ),
        "transactions" => (
            raw,
            r#"(await this.request("GET", `/transactions${query ? `?${query}` : ""}`))"#,
            "mapTransaction",
            "raw.card",
        ),
        "links list" => (
            raw,
            r#"(await this.request("GET", `/payout-links${query ? `?${query}` : ""}`))"#,
            "mapPayoutLink",
            "raw.id",
        ),
        "expenses" => {
            if raw.is_null() {
                return Err(absent("raw.expenses"));
            }
            let rows = if raw.is_array() {
                raw
            } else {
                &raw["expenses"]
            };
            if rows.is_null() {
                return Ok(&[]);
            }
            (
                rows,
                "(Array.isArray(raw) ? raw : raw.expenses ?? [])",
                "mapExpense",
                "raw.spent_amount",
            )
        }
        "drafts list" => {
            if raw.is_null() {
                return Err(absent(
                    r#"(await this.request("GET", `/payment-drafts${query}`)).payment_orders"#,
                ));
            }
            let rows = &raw["payment_orders"];
            if rows.is_null() {
                return Ok(&[]);
            }
            let rows = rows.as_array().ok_or_else(malformed)?;
            if rows.iter().any(Value::is_null) {
                return Err(absent("order.id"));
            }
            return Ok(rows);
        }
        _ => return Err(malformed()),
    };
    if rows.is_null() {
        return Err(absent(&format!("{expression}.map")));
    }
    let rows = mapped_array(rows, expression, mapper)?;
    for row in rows {
        if row.is_null() {
            return Err(absent(first_field));
        }
        validate_record(op, row)?;
    }
    Ok(rows)
}
pub fn validate(_: &str, c: &Value) -> Result<String> {
    let base = base(c).map_err(|_| {
        Error(
            "NETWORK_ERROR",
            "Could not reach the Revolut API: fetch() URL is invalid".into(),
        )
    })?;
    let token = js_field(c, "accessToken");
    let api = Api {
        base,
        token: &token,
    };
    let res = api.request("GET", "/accounts", &Value::Null, false)?;
    let v = api.decode(res, |raw| {
        use services::fields::Shape::{Keep, Rows};
        // The regular parser gives more precise diagnostics for malformed JSON.
        Rows(&[("currency", Keep)])
            .read(raw.trim_start_matches([' ', '\r', '\n', '\t']))
            .or_else(|_| parse_bounded(raw.as_bytes()))
    })?;
    let list = list_rows("accounts", v.as_ref())?;
    // Set deduplicates primitive values before sorting by UTF-16. Objects
    // have distinct identities and undefined sorts after all defined values.
    let mut seen = std::collections::HashSet::new();
    let mut currencies = list
        .iter()
        .map(|account| account.get("currency"))
        .filter(|value| value.is_some_and(|v| v.is_object() || v.is_array()) || seen.insert(*value))
        .collect::<Vec<_>>();
    currencies.sort_by_cached_key(|value| {
        (
            value.is_none(),
            value
                .map(js_label)
                .unwrap_or_default()
                .encode_utf16()
                .collect::<Vec<_>>(),
        )
    });
    Ok(format!(
        "{} - {} account(s): {}",
        text(c, "environment"),
        list.len(),
        if list.is_empty() {
            "no accounts".into()
        } else {
            currencies
                .into_iter()
                .map(|v| v.filter(|c| !c.is_null()).map(js_label).unwrap_or_default())
                .collect::<Vec<_>>()
                .join(", ")
        }
    ))
}
fn limit(a: &Args, key: &str) -> Result<String> {
    let n = decimal_prefix(a.get(key).unwrap_or("100"));
    if n == "NaN" || n == "0" || n.starts_with('-') {
        return Err(invalid(format!("--{key} must be a positive number")));
    }
    Ok(n)
}
pub(crate) fn prepare(a: &Args) -> Result<()> {
    match a.path[1..].join(" ").as_str() {
        "transactions" | "expenses" => {
            limit(a, "count")?;
        }
        "links list" => {
            limit(a, "limit")?;
        }
        "pay" => {
            writes::payment_options(a)?;
        }
        "counterparties add" => writes::validate_counterparty(a)?,
        _ => (),
    }
    Ok(())
}
fn execute(ctx: &Context, api: &Api) -> Result<Value> {
    let a = ctx.args;
    let action = ctx.op();
    let op = action.as_str();
    let mut q = Vec::new();
    let mut filter = |k: &'static str| {
        if let Some(s) = a.get(k).filter(|s| !s.is_empty()) {
            q.push((
                if k == "created-before" {
                    "created_before"
                } else {
                    k
                },
                s.to_string(),
            ))
        }
    };
    let path = match op {
        "accounts" | "counterparties list" => if op == "accounts" {
            "/accounts"
        } else {
            "/counterparties"
        }
        .to_owned(),
        "transactions" | "expenses" | "links list" => {
            let links = op == "links list";
            let key = if links { "limit" } else { "count" };
            let n = limit(a, key)?;
            if links {
                filter("created-before")
            } else {
                filter("from");
                filter("to");
                if op == "transactions" {
                    filter("counterparty");
                    filter("account");
                    filter("type")
                }
            }
            q.push((key, n));
            let path = if links {
                "/payout-links"
            } else if op == "expenses" {
                "/expenses"
            } else {
                "/transactions"
            };
            let mut params = url::form_urlencoded::Serializer::new(String::new());
            params.extend_pairs(q);
            format!("{path}?{}", params.finish())
        }
        "drafts list" => match a.get("source").unwrap_or("api") {
            "" => "/payment-drafts".to_owned(),
            source => format!(
                "/payment-drafts?source={}",
                services::encode_component(source)
            ),
        },
        "transaction" | "expense" | "receipt" | "counterparties get" | "drafts get"
        | "links get" => {
            let root = match op {
                "transaction" => "transaction",
                "expense" | "receipt" => "expenses",
                "counterparties get" => "counterparty",
                "drafts get" => "payment-drafts",
                _ => "payout-links",
            };
            format!("/{root}/{}", segment(a.arg(0)?)?)
        }
        _ => {
            ctx.writable(match op {
                "pay" => "move money",
                "counterparties add" => "add a counterparty",
                "counterparties delete" => "delete a counterparty",
                "drafts delete" => "delete a payment draft",
                "links cancel" => "cancel a payout link",
                _ => op,
            })?;
            return writes::execute(api, a, op);
        }
    };
    if matches!(
        op,
        "accounts"
            | "transactions"
            | "expenses"
            | "counterparties list"
            | "drafts list"
            | "links list"
    ) {
        let raw = api.call(op, "GET", &path, Value::Null)?;
        let list = list_rows(op, raw.as_ref())?;
        Ok(list.iter().map(|v| output::map(op, v)).collect())
    } else {
        Ok(output::map(op, &api.object(op, &path, Value::Null)?))
    }
}
pub fn run(ctx: &Context) -> Result<()> {
    let api = Api::from(ctx.credentials)?;
    let v = execute(ctx, &api)?;
    let a = ctx.args;
    let action = ctx.op();
    let op = action.as_str();
    if op == "receipt" {
        return output::receipts(
            &api,
            a,
            std::slice::from_ref(&v),
            a.get("output").unwrap_or("."),
            false,
        );
    }
    if !v.is_null() {
        if a.get("format") == Some("csv") && matches!(op, "expenses" | "transactions") {
            println!("{}", output::csv(op, v.as_array().unwrap()))
        } else if a.get("format") != Some("json") {
            if op != "pay" {
                println!(
                    "{}",
                    display::render(
                        op,
                        &v,
                        a.pos.first().map(String::as_str).unwrap_or_default()
                    )
                )
            }
        } else {
            println!("{}", js_json(&v, true))
        }
    }
    if op == "expenses"
        && let Some(dir) = a.get("receipts").filter(|s| !s.is_empty())
    {
        output::receipts(&api, a, v.as_array().unwrap(), dir, true)?
    }
    Ok(())
}
#[test]
fn transfer_and_draft_are_distinct() {
    use tiny_http::{Response, Server};
    let server = Server::http("127.0.0.1:0").unwrap();
    let base = format!("http://{}", server.server_addr());
    let worker = std::thread::spawn(move || {
        let accounts = json!([{"id":"a","currency":"EUR"},{"id":"b","currency":"EUR"}]);
        for (path, v) in [
            ("/accounts", accounts.clone()),
            ("/accounts", accounts.clone()),
            ("/accounts", accounts.clone()),
            (
                "/transfer",
                json!({"state":"pending","id":"move","created_at":"now"}),
            ),
            ("/accounts", accounts),
            ("/counterparty/c", json!({"id":"c"})),
            ("/payment-drafts", json!({"id":"draft"})),
            (
                "/expenses?count=100",
                json!({"expenses":[{"id":"e","spent_amount":{"amount":2,"currency":"EUR"},"payer":{"first_name":"Demo"},"receipt_ids":["r"]}]}),
            ),
        ] {
            let mut req = server
                .recv_timeout(std::time::Duration::from_secs(4))
                .unwrap()
                .unwrap();
            assert_eq!(req.url(), path);
            assert!(
                req.headers()
                    .iter()
                    .any(|h| h.field.equiv("Authorization") && h.value.as_str() == "Bearer demo")
            );
            if matches!(path, "/transfer" | "/payment-drafts") {
                assert_eq!(req.method().as_str(), "POST");
                let b: Value = serde_json::from_reader(req.as_reader()).unwrap();
                assert_eq!(
                    b,
                    if path == "/transfer" {
                        json!({"source_account_id":"a","target_account_id":"b","currency":"EUR","amount":2.5,"request_id":"stable"})
                    } else {
                        json!({"payments":[{"account_id":"a","receiver":{"counterparty_id":"c"},"currency":"EUR","amount":2.5,"reference":"fixture"}]})
                    }
                )
            }
            req.respond(Response::from_string(v.to_string())).unwrap()
        }
    });
    let cat = crate::catalog::load();
    let run = |s: &str, ro: bool| {
        let a = Args::parse(&cat, &s.split_whitespace().collect::<Vec<_>>())?;
        execute(
            &Context {
                remote: false,
                args: &a,
                service: "revolut",
                profile: "demo",
                read_only: ro,
                credentials: &Value::Null,
            },
            &Api {
                base: &base,
                token: "demo",
            },
        )
    };
    let own = "revolut pay --from a --to b --amount 2.5 --currency eur --request-id stable --force";
    assert_eq!(run(own, true).unwrap_err().0, "PERMISSION_DENIED");
    assert_eq!(
        run(&format!("{own} --title draft"), false).unwrap_err().0,
        "INVALID_PARAMS"
    );
    assert_eq!(
        run(&own.replace("eur", "USD"), false).unwrap_err().0,
        "INVALID_PARAMS"
    );
    assert_eq!(run(own, false).unwrap()["createdAt"], "now");
    assert_eq!(
        run(
            "revolut pay --from a --to c --amount 2.5 --currency EUR --reference fixture",
            false
        )
        .unwrap()["id"],
        "draft"
    );
    let v = run("revolut expenses --format json", true).unwrap();
    assert_eq!(v[0]["spender"], "Demo");
    assert_eq!(v[0]["amount"], 2);
    worker.join().unwrap()
}

#[test]
#[ignore = "runs in Docker dev with the reference source and Bun"]
fn compare_bun() {
    let output = std::process::Command::new("bun")
        .arg("tests/revolut.ts")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let oracle: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(items(&oracle, "cases").len(), 17);
    for case in items(&oracle, "cases") {
        let op = text(case, "op");
        let raw = &case["raw"];
        let rows = match op {
            "expenses" => raw["expenses"].as_array(),
            "drafts list" => raw["payment_orders"].as_array(),
            _ => raw.as_array(),
        };
        let mapped = if let Some(rows) = rows {
            rows.iter().map(|row| output::map(op, row)).collect()
        } else {
            output::map(op, raw)
        };
        assert_eq!(mapped, case["data"], "JSON {op}");
        assert_eq!(
            display::render(op, &mapped, "draft"),
            text(case, "text"),
            "text {op}"
        );
        if let Some(csv) = case["csv"].as_str() {
            assert_eq!(output::csv(op, mapped.as_array().unwrap()), csv, "CSV {op}");
        }
    }
    for (record, transfer, key) in [
        (&oracle["transfer"], true, "transferText"),
        (&json!({"id":"d"}), false, "draftText"),
    ] {
        let mut lines = Vec::new();
        display::payment(record, "summary", transfer, |line| {
            lines.push(line.to_owned())
        })
        .unwrap();
        assert_eq!(lines.join("\n"), text(&oracle, key));
    }
}
