//! Fields consumed by the Revolut mappers. Use these projections only when
//! unrelated provider metadata exceeds the ordinary JSON decoder's limits.
use crate::services::fields::{Fields, Shape::{Object, Rows, Keep}};
use serde_json::Value;

macro_rules! fields {
    ($($name:literal),* $(; $($nested:literal => $shape:expr),+)? $(,)?) => {
        &[$(($name, Keep),)* $($(($nested, $shape),)+)?]
    };
}

const ACCOUNT: Fields = fields!(
    "id", "name", "balance", "currency", "state", "public", "created_at", "updated_at"
);
const PERSON: Fields = fields!("name", "first_name", "last_name");
const MONEY: Fields = fields!("amount", "currency");
const TRANSACTION: Fields = fields!(
    "id", "type", "state", "request_id", "reference", "reason_code", "created_at",
    "updated_at", "completed_at";
    "merchant" => Object(fields!("name", "city", "category_code", "country")),
    "card" => Object(PERSON),
    "legs" => Rows(fields!(
        "leg_id", "account_id", "amount", "currency", "bill_amount", "bill_currency",
        "description", "balance";
        "counterparty" => Object(fields!("id", "account_id", "type"))
    ))
);
const EXPENSE: Fields = fields!(
    "id", "state", "expense_date", "completed_at", "currency", "description", "category",
    "transaction_id", "receipt_ids";
    "amount" => Object(MONEY),
    "spent_amount" => Object(MONEY),
    "merchant" => Object(PERSON),
    "payer" => Object(PERSON),
    "spender" => Object(PERSON),
    "splits" => Rows(fields!(; "category" => Object(fields!("name"))))
);
const COUNTERPARTY: Fields = fields!(
    "id", "name", "phone", "profile_type", "country", "state", "created_at", "updated_at";
    "accounts" => Rows(fields!(
        "id", "name", "bank_country", "currency", "type", "account_no", "iban", "sort_code",
        "routing_number", "bic", "recipient_charges"
    ))
);
const PAYMENT: Fields = fields!(
    "id", "currency", "account_id", "state", "reason", "error_message", "reference",
    "transfer_reason_code";
    "amount" => Object(MONEY),
    "receiver" => Object(fields!("counterparty_id", "account_id", "card_id")),
    "current_charge_options" => Object(fields!(
        "rate"; "from" => Object(MONEY), "to" => Object(MONEY), "fee" => Object(MONEY)
    ))
);
const LINK: Fields = fields!(
    "id", "state", "created_at", "updated_at", "counterparty_name", "save_counterparty",
    "request_id", "expiry_date", "payout_methods", "account_id", "amount", "currency",
    "url", "reference", "transfer_reason_code", "counterparty_id", "transaction_id",
    "cancellation_reason"
);

pub(super) fn decode(op: &str, raw: &str) -> serde_json::Result<Value> {
    crate::cli::parse_bounded(raw.as_bytes()).or_else(|error| {
        let input = raw.trim_start_matches([' ', '\r', '\n', '\t']);
        let shape = match op {
            "accounts" => Rows(ACCOUNT),
            "transactions" => Rows(TRANSACTION),
            "transaction" => Object(TRANSACTION),
            "expenses" if input.starts_with('[') => Rows(EXPENSE),
            "expenses" => Object(&[("expenses", Rows(EXPENSE))]),
            "expense" | "receipt" => Object(EXPENSE),
            "counterparties list" => Rows(COUNTERPARTY),
            "counterparties get" | "counterparties add" | "counterparties delete" => {
                Object(COUNTERPARTY)
            }
            "drafts list" => Object(&[(
                "payment_orders",
                Rows(fields!("id", "title", "scheduled_for", "payments_count", "source")),
            )]),
            "drafts get" | "drafts delete" => {
                Object(fields!("title", "scheduled_for", "source"; "payments" => Rows(PAYMENT)))
            }
            "drafts create" => Object(fields!("id")),
            "links list" => Rows(LINK),
            "links get" | "links cancel" => Object(LINK),
            "transfer" => Object(fields!("id", "state", "created_at", "completed_at")),
            _ => return Err(error),
        };
        // RawValue still checks skipped fields for valid JSON. Preserve
        // the original parser's diagnostic when the response is malformed.
        shape.read(input).map_err(|_| error)
    })
}
