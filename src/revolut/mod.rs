use crate::{
    cli::*,
    google::{enc, items, text},
    plugins::Context,
    profiles, services,
};
use serde_json::{Value, json};
mod auth;
pub use auth::{refresh, setup, signin};
#[cfg(test)]
mod comparison;
mod display;
mod output;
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
    if matches!(s.trim(), "" | "." | "..") {
        return Err(invalid("Invalid resource ID"));
    }
    Ok(services::encode_component(s))
}
fn status_code(status: u16) -> &'static str {
    match status {
        401 => "AUTH_FAILED",
        403 => "PERMISSION_DENIED",
        404 => "NOT_FOUND",
        429 => "RATE_LIMITED",
        _ => "API_ERROR",
    }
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
    let code = status_code(status);
    let hint = match status {
        401 => "\nSuggestion: Run: agentio revolut profile add to re-authorise",
        403 if receipt => {
            "\nSuggestion: The Revolut API app needs read access to expenses; check its permissions in the Revolut Business app"
        }
        _ => "",
    };
    let body = res
        .body_mut()
        .with_config()
        .limit(64 * 1024)
        .read_to_string()
        .unwrap_or_default();
    let body = if token.is_empty() {
        body
    } else {
        body.replace(token, "[redacted]")
    };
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
    fn call(&self, m: &str, p: &str, b: Value) -> Result<Value> {
        let mut res = services::request_raw(m, &format!("{}{p}", self.base), Some(self.token), b)
            .map_err(|Error(code, msg)| {
            Error(code, format!("Could not reach the Revolut API: {msg}"))
        })?;
        check_status(&mut res, false, self.token)?;
        if res.status() == 204 {
            return Ok(Value::Null);
        }
        res.body_mut()
            .with_config()
            .limit(32 * 1024 * 1024)
            .read_json()
            .map_err(|_| malformed())
    }
    fn get(&self, p: &str) -> Result<Value> {
        self.call("GET", p, Value::Null)
    }
}
pub fn validate(_: &str, c: &Value) -> Result<String> {
    let base = base(c).map_err(|_| {
        Error(
            "NETWORK_ERROR",
            "Could not reach the Revolut API: fetch() URL is invalid".into(),
        )
    })?;
    let token = js_field(c, "accessToken");
    let v = Api {
        base,
        token: &token,
    }
    .get("/accounts")?;
    let list = v.as_array().ok_or_else(malformed)?;
    let mut currencies = list.iter().map(|x| text(x, "currency")).collect::<Vec<_>>();
    currencies.sort();
    currencies.dedup();
    Ok(format!(
        "{} - {} account(s): {}",
        text(c, "environment"),
        list.len(),
        if list.is_empty() {
            "no accounts".into()
        } else {
            currencies.join(", ")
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
    let raw = api.get(&path)?;
    if matches!(
        op,
        "accounts"
            | "transactions"
            | "expenses"
            | "counterparties list"
            | "drafts list"
            | "links list"
    ) {
        let list = if op == "drafts list" {
            items(&raw, "payment_orders")
        } else if op == "expenses" && !raw.is_array() {
            items(&raw, "expenses")
        } else {
            raw.as_array().ok_or_else(malformed)?
        };
        Ok(list.iter().map(|v| output::map(op, v)).collect())
    } else {
        Ok(output::map(op, &raw))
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
            println!("{v:#}")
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
    assert_eq!(
        display::payment(&oracle["transfer"], "summary", true),
        text(&oracle, "transferText")
    );
    assert_eq!(
        display::payment(&json!({"id":"d"}), "summary", false),
        text(&oracle, "draftText")
    );
}
