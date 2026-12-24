use super::*;
use std::collections::BTreeMap;

fn first<'a>(v: &'a Value, keys: &str, fallback: &'a str) -> &'a str {
    keys.split_whitespace()
        .map(|k| text(v, k))
        .find(|x| !x.is_empty())
        .unwrap_or(fallback)
}
fn fields(out: &mut Vec<String>, v: &Value, keys: &[(&str, &str)]) {
    for (key, label) in keys {
        let s = text(v, key);
        if !s.is_empty() {
            out.push(format!("{label}: {s}"))
        }
    }
}
// JS toFixed rounds exact halfway cases away from zero. Rust's default
// formatting uses ties to even. A binary float halfway between cents
// has a reduced denominator of exactly eight.
pub(super) fn fixed(n: f64) -> String {
    if n == 0.0 {
        return "0.00".into();
    }
    if (n * 4.).fract().abs() == 0.5 {
        let cents = ((n.abs() * 8.) as u128 * 25).div_ceil(2);
        return format!(
            "{}{}.{:02}",
            if n < 0. { "-" } else { "" },
            cents / 100,
            cents % 100
        );
    }
    format!("{n:.2}")
}
pub(super) fn money(v: &Value, amount: &str, currency: &str) -> String {
    let Some(value) = v[amount].as_f64() else {
        return "-".into();
    };
    format!("{} {}", fixed(value), text(v, currency))
        .trim_end()
        .to_owned()
}
fn amount(v: &Value) -> String {
    money(v, "amount", "currency")
}
fn list(op: &str, rows: &[Value]) -> Vec<String> {
    let label = match op {
        "accounts" => "Accounts",
        "transactions" => "Transactions",
        "expenses" => "Expenses",
        "drafts list" => "Payment drafts",
        "links list" => "Payout links",
        _ => "Counterparties",
    };
    if rows.is_empty() {
        return vec![format!("No {} found", label.to_lowercase())];
    }
    let mut out = vec![format!("{label} ({})\n", rows.len())];
    let mut totals = BTreeMap::<&str, f64>::new();
    let mut with_receipts = 0;
    for v in rows {
        let id = text(v, "id");
        let state = text(v, "state");
        match op {
            "accounts" | "counterparties list" => {
                let account = op == "accounts";
                let name = first(v, "name", if account { "(unnamed)" } else { "" });
                let status = if state == if account { "active" } else { "created" } {
                    String::new()
                } else {
                    format!(" [{state}]")
                };
                out.push(format!("{id} | {name}{status}"));
                if account {
                    out.push(format!("    Balance: {}", money(v, "balance", "currency")));
                    *totals.entry(text(v, "currency")).or_default() +=
                        v["balance"].as_f64().unwrap_or_default();
                } else {
                    fields(&mut out, v, &[("country", "    Country")]);
                    for ac in items(v, "accounts") {
                        let desc = first(ac, "iban accountNo id", "(no account number)");
                        out.push(
                            format!("    {desc} {}", text(ac, "currency"))
                                .trim_end()
                                .into(),
                        );
                    }
                }
            }
            "transactions" => {
                let leg = &v["legs"][0];
                let date = first(v, "completedAt createdAt", "")
                    .chars()
                    .take(10)
                    .collect::<String>();
                let desc = first(
                    leg,
                    "description",
                    first(&v["merchant"], "name", text(v, "reference")),
                );
                out.push(format!(
                    "{date} | {} | {} [{state}]",
                    amount(leg),
                    text(v, "type")
                ));
                if !desc.is_empty() {
                    out.push(format!("    {desc}"))
                }
                out.push(format!("    ID: {id}"));
            }
            "expenses" => {
                let date = first(v, "expenseDate completedAt", "-")
                    .chars()
                    .take(10)
                    .collect::<String>();
                let desc = first(v, "merchant description category", "");
                let total = if text(v, "currency").is_empty() {
                    "-".into()
                } else {
                    amount(v)
                };
                out.push(format!("{date} | {total} | {state}"));
                if !desc.is_empty() {
                    out.push(format!("    {desc}"))
                }
                let count = items(v, "receiptIds").len();
                let receipts = if count == 0 {
                    "none".into()
                } else {
                    with_receipts += 1;
                    count.to_string()
                };
                out.push(format!("    Receipts: {receipts}"));
                out.push(format!("    ID: {id}"));
            }
            "drafts list" => {
                out.push(format!("{id} | {}", first(v, "title", "(untitled)")));
                out.push(format!("    Payments: {}", v["paymentsCount"]));
                fields(
                    &mut out,
                    v,
                    &[
                        ("scheduledFor", "    Scheduled for"),
                        ("source", "    Source"),
                    ],
                );
            }
            "links list" => {
                out.push(format!("{id} | {} | {state}", amount(v)));
                out.push(format!("    Recipient: {}", text(v, "counterpartyName")));
                out.push(format!("    Reference: {}", text(v, "reference")));
                fields(&mut out, v, &[("url", "    URL")]);
            }
            _ => unreachable!(),
        }
        out.push(String::new())
    }
    if op == "accounts" {
        let summary = totals
            .into_iter()
            .map(|(currency, n)| format!("{} {currency}", fixed(n)))
            .collect::<Vec<_>>()
            .join(" | ");
        out.push(format!("Total: {summary}"));
    } else if op == "expenses" {
        out.push(format!("{with_receipts} of {} have a receipt", rows.len()));
    }
    out
}
fn transaction(out: &mut Vec<String>, v: &Value) {
    fields(
        out,
        v,
        &[
            ("type", "Type"),
            ("state", "State"),
            ("reasonCode", "Reason"),
            ("createdAt", "Created"),
            ("completedAt", "Completed"),
            ("reference", "Reference"),
            ("cardHolder", "Card holder"),
        ],
    );
    let merchant = &v["merchant"];
    if !text(merchant, "name").is_empty() {
        let loc = [text(merchant, "city"), text(merchant, "country")]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(", ");
        let suffix = if loc.is_empty() {
            String::new()
        } else {
            format!(" ({loc})")
        };
        out.push(format!("Merchant: {}{suffix}", text(merchant, "name")));
        fields(out, merchant, &[("categoryCode", "Category")]);
    }
    out.push("---".into());
    for leg in items(v, "legs") {
        out.push(format!("\n[Leg {}]", text(leg, "legId")));
        out.push(format!("Account: {}", text(leg, "accountId")));
        out.push(format!("Amount: {}", amount(leg)));
        if leg["billAmount"].is_number()
            && !text(leg, "billCurrency").is_empty()
            && leg["currency"] != leg["billCurrency"]
        {
            out.push(format!(
                "Billed: {}",
                money(leg, "billAmount", "billCurrency")
            ));
        }
        if leg["balance"].is_number() {
            out.push(format!(
                "Balance after: {}",
                money(leg, "balance", "currency")
            ))
        }
        fields(out, leg, &[("description", "Description")]);
        if !text(leg, "counterpartyId").is_empty() {
            out.push(format!(
                "Counterparty: {} ({})",
                text(leg, "counterpartyId"),
                first(leg, "counterpartyType", "unknown")
            ));
        }
    }
}
fn draft(out: &mut Vec<String>, v: &Value) {
    fields(
        out,
        v,
        &[
            ("title", "Title"),
            ("scheduledFor", "Scheduled for"),
            ("source", "Source"),
        ],
    );
    for p in items(v, "payments") {
        out.push(format!("\n[Payment {}]", text(p, "id")));
        out.push(format!("Amount: {}", amount(p)));
        fields(
            out,
            p,
            &[
                ("state", "State"),
                ("accountId", "From account"),
                ("counterpartyId", "Counterparty"),
                ("counterpartyAccountId", "Counterparty account"),
                ("counterpartyCardId", "Counterparty card"),
                ("reference", "Reference"),
                ("transferReasonCode", "Transfer reason"),
                ("reason", "Reason"),
                ("errorMessage", "Error"),
            ],
        );
        let c = &p["charge"];
        if c["fromCurrency"] != c["toCurrency"] {
            if let Some(rate) = c["rate"].as_f64().filter(|n| *n != 0.) {
                out.push(format!("Rate: {rate}"))
            } else {
                fields(out, c, &[("rate", "Rate")])
            }
        }
        if c["feeAmount"].is_number() && !text(c, "feeCurrency").is_empty() {
            out.push(format!("Fee: {}", money(c, "feeAmount", "feeCurrency")))
        }
    }
}
pub(super) fn render(op: &str, v: &Value, id: &str) -> String {
    if let Some(rows) = v.as_array() {
        return list(op, rows).join("\n");
    }
    let id = if op == "drafts get" {
        id
    } else {
        text(v, "id")
    };
    let mut out = vec![format!("ID: {id}")];
    match op {
        "transaction" => transaction(&mut out, v),
        "expense" => {
            fields(
                &mut out,
                v,
                &[
                    ("state", "State"),
                    ("expenseDate", "Date"),
                    ("completedAt", "Completed"),
                ],
            );
            if v["amount"].is_number() && !text(v, "currency").is_empty() {
                out.push(format!("Amount: {}", amount(v)))
            }
            fields(
                &mut out,
                v,
                &[
                    ("merchant", "Merchant"),
                    ("category", "Category"),
                    ("description", "Description"),
                    ("spender", "Spender"),
                    ("transactionId", "Transaction"),
                ],
            );
            let ids = items(v, "receiptIds");
            if ids.is_empty() {
                out.push("Receipts: none".into())
            } else {
                out.push(format!("Receipts ({}):", ids.len()));
                for rid in ids.iter().filter_map(Value::as_str) {
                    out.push(format!("  {rid}"))
                }
                out.push(format!(
                    "\nDownload them with: agentio revolut receipt {id}"
                ));
            }
        }
        "counterparties get" | "counterparties add" => {
            fields(
                &mut out,
                v,
                &[
                    ("name", "Name"),
                    ("state", "State"),
                    ("profileType", "Profile type"),
                    ("country", "Country"),
                    ("phone", "Phone"),
                    ("createdAt", "Created"),
                ],
            );
            let accounts = items(v, "accounts");
            if !accounts.is_empty() {
                out.push("---".into())
            }
            for ac in accounts {
                out.push(format!("\n[Account {}]", first(ac, "id", "-")));
                fields(
                    &mut out,
                    ac,
                    &[
                        ("name", "Name"),
                        ("currency", "Currency"),
                        ("type", "Type"),
                        ("iban", "IBAN"),
                        ("accountNo", "Account number"),
                        ("bic", "BIC"),
                        ("sortCode", "Sort code"),
                        ("routingNumber", "Routing number"),
                        ("bankCountry", "Bank country"),
                        ("recipientCharges", "Recipient charges"),
                    ],
                )
            }
        }
        "drafts get" => draft(&mut out, v),
        "links get" => {
            fields(
                &mut out,
                v,
                &[("state", "State"), ("counterpartyName", "Recipient")],
            );
            out.push(format!("Amount: {}", amount(v)));
            fields(
                &mut out,
                v,
                &[
                    ("reference", "Reference"),
                    ("url", "URL"),
                    ("accountId", "From account"),
                ],
            );
            let methods = items(v, "payoutMethods")
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ");
            out.push(format!(
                "Payout methods: {}",
                if methods.is_empty() { "-" } else { &methods }
            ));
            out.push(format!(
                "Save counterparty: {}",
                if v["saveCounterparty"] == true {
                    "yes"
                } else {
                    "no"
                }
            ));
            fields(
                &mut out,
                v,
                &[
                    ("expiryDate", "Expires"),
                    ("createdAt", "Created"),
                    ("transferReasonCode", "Transfer reason"),
                    ("counterpartyId", "Counterparty"),
                    ("transactionId", "Transaction"),
                    ("cancellationReason", "Cancellation reason"),
                ],
            );
        }
        _ => return v.to_string(),
    }
    out.join("\n")
}
pub(super) fn payment(v: &Value, summary: &str, transfer: bool) -> String {
    let mut out = vec![summary.to_string()];
    if transfer {
        fields(
            &mut out,
            v,
            &[
                ("id", "ID"),
                ("state", "State"),
                ("createdAt", "Created"),
                ("completedAt", "Completed"),
            ],
        );
    } else {
        out.push(format!("Draft ID: {}", text(v, "id")));
        out.push(
            "Nothing has moved yet - approve it in the Revolut Business app to send it.".into(),
        );
    }
    out.join("\n")
}
