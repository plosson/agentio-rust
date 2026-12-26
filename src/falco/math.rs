use super::*;
use num_bigint::BigInt;
use num_traits::{Signed, Zero};

// Fixed-point hundred-millionths. Keep products unbounded until the billing
// protocol asks for a particular precision, including for negative credits.
const ONE: i64 = 100_000_000;

fn decimal(input: &str, what: &str) -> Result<BigInt> {
    let s = input.trim_matches(js_space);
    let raw = s.strip_prefix('-').unwrap_or(s);
    let (whole, fraction) = raw.split_once('.').unwrap_or((raw, ""));
    if whole.is_empty()
        || fraction.len() > 8
        || raw.ends_with('.')
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return Err(invalid(format!(
            "{what} must be a number such as 12.50, not \"{input}\""
        )));
    }
    let digits = format!("{whole}{fraction:0<8}");
    let value = BigInt::parse_bytes(digits.as_bytes(), 10).expect("validated decimal digits");
    Ok(if s.starts_with('-') { -value } else { value })
}

fn number_text(v: &Value) -> String {
    v.as_f64()
        .map(decimal_string)
        .unwrap_or_else(|| js_label(v))
}

// Round halfway cases away from zero, even when the divisor is negative.
fn quotient(n: &BigInt, d: &BigInt) -> BigInt {
    let q = n / d;
    if (n % d).abs() * 2 >= d.abs() {
        q + n.signum() * d.signum()
    } else {
        q
    }
}
fn round(n: &BigInt, places: u32) -> BigInt {
    let step = BigInt::from(10i64.pow(8 - places));
    quotient(n, &step) * step
}
fn div(n: &BigInt, d: &BigInt, places: u32) -> Result<BigInt> {
    if d.is_zero() {
        return Err(invalid("Division by zero"));
    }
    Ok(quotient(&(n * 10i64.pow(places)), d) * 10i64.pow(8 - places))
}
fn fmt(n: &BigInt, places: u32) -> Value {
    let rounded = round(n, places);
    let abs = rounded.abs();
    let fraction = format!("{:08}", &abs % ONE);
    json!(format!(
        "{}{}.{}",
        if rounded.is_negative() { "-" } else { "" },
        abs / ONE,
        &fraction[..places as usize]
    ))
}

struct Input {
    label: String,
    details: Option<String>,
    unit: Option<String>,
    quantity: BigInt,
    price: BigInt,
    vat: BigInt,
    discount: BigInt,
}

impl Input {
    fn option(s: &str, n: usize) -> Result<Self> {
        let parts = s
            .rsplitn(4, '|')
            .map(|s| s.trim_matches(js_space))
            .collect::<Vec<_>>();
        let [vat, price, quantity, label] = parts.as_slice() else {
            return Err(invalid(format!(
                "--line {n} must be \"label|quantity|unit price|VAT %\", not \"{s}\"\nSuggestion: Example: --line \"Consulting December|10|850|21\""
            )));
        };
        if label.is_empty() {
            return Err(invalid(format!("--line {n} has no label")));
        }
        Ok(Self {
            label: (*label).into(),
            details: None,
            unit: None,
            quantity: decimal(quantity, &format!("Line {n} quantity"))?,
            price: decimal(price, &format!("Line {n} unit price"))?,
            vat: decimal(vat, &format!("Line {n} VAT %"))?,
            discount: BigInt::zero(),
        })
    }

    fn from_json(v: &Value, n: usize) -> Result<Self> {
        if !v.is_object() && !v.is_array() {
            return Err(invalid(format!("Line {n} must be an object")));
        }
        let label = text(v, "label").trim_matches(js_space);
        if label.is_empty() {
            return Err(invalid(format!("Line {n} needs a \"label\"")));
        }
        let number = |key: &str| {
            let x = &v[key];
            if x.is_null() {
                if key == "discount" {
                    return Ok(BigInt::zero());
                }
                return Err(invalid(format!("Line {n} needs \"{key}\"")));
            }
            if !x.is_string() && !x.is_number() {
                return Err(invalid(format!("Line {n} \"{key}\" must be a number")));
            }
            decimal(&number_text(x), &format!("Line {n} {key}"))
        };
        let optional = |key| {
            v.get(key)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };
        Ok(Self {
            label: label.into(),
            details: optional("details"),
            unit: optional("unit"),
            quantity: number("quantity")?,
            price: number("unitPrice")?,
            vat: number("vat")?,
            discount: number("discount")?,
        })
    }

    fn copied(row: &Value, n: usize, included: bool) -> Result<Self> {
        let field = |key: &str| js_truthy(&row[key]).then(|| number_text(&row[key]));
        let label = field("ArticleReference")
            .or_else(|| field("ArticleDescription"))
            .or_else(|| field("ArticleName"))
            .unwrap_or_else(|| format!("Line {n}"));
        let number = |key: &str, what| {
            decimal(
                &row.get(key)
                    .map(number_text)
                    .unwrap_or_else(|| "undefined".into()),
                what,
            )
        };
        let price = if included {
            "UnitPriceWithVat"
        } else {
            "UnitPriceWithoutVat"
        };
        Ok(Self {
            label,
            details: if js_truthy(&row["ArticleReference"]) {
                field("ArticleDescription")
            } else {
                None
            },
            unit: field("Unit"),
            discount: if js_truthy(&row["DiscountRate"]) {
                number("DiscountRate", "discount")?
            } else {
                BigInt::zero()
            },
            quantity: number("Quantity", "quantity")?,
            price: number(price, "unit price")?,
            vat: number("VatRate", "VAT")? * 100,
        })
    }
}

fn inputs(a: &Args, src: &Value) -> Result<Vec<Input>> {
    let mut list = vec![];
    for s in a.flags.get("line").into_iter().flatten() {
        list.push(Input::option(s, list.len() + 1)?);
    }
    if let Some(f) = a.get("lines").filter(|s| !s.is_empty()) {
        let data = if f == "-" {
            read_stdin_raw()?.unwrap_or_default()
        } else {
            let bytes = std::fs::read(f).map_err(|_| invalid(format!("Cannot read {f}")))?;
            String::from_utf8_lossy(&bytes).into_owned()
        };
        if data.trim_matches(js_space).is_empty() {
            return Err(invalid("--lines - reads stdin, and nothing was piped"));
        }
        let parsed: Value = parse_bounded(data.as_bytes())
            .map_err(|_| invalid("The lines file is not valid JSON"))?;
        let rows = parsed
            .as_array()
            .ok_or_else(|| invalid("The lines file must hold a JSON array of lines"))?;
        for (i, v) in rows.iter().enumerate() {
            list.push(Input::from_json(v, i + 1)?)
        }
    }
    if list.is_empty() && !src.is_null() {
        let rows = match &src["InvoiceRows"] {
            Value::Null => &[][..],
            Value::Array(rows) => rows.as_slice(),
            _ => {
                let method = "(document.InvoiceRows ?? []).filter";
                let predicate = r#"(row) => row.RowType === "Article""#;
                return Err(Error(
                    "UNKNOWN_ERROR",
                    format!(
                        "{method} is not a function. (In '{method}({predicate})', '{method}' is undefined)"
                    ),
                ));
            }
        };
        if let Some(row) = rows.iter().find(|row| row.is_null()) {
            return Err(js_missing_object(Some(row), "row.RowType"));
        }
        for row in rows.iter().filter(|r| r["RowType"] == "Article") {
            list.push(Input::copied(
                row,
                list.len() + 1,
                js_truthy(&src["IsVatIncluded"]),
            )?);
        }
        if list.is_empty() {
            return Err(invalid(format!(
                "Document {} has no lines to copy",
                text(src, "Id")
            )));
        }
    }
    if list.is_empty() {
        return Err(invalid("Give at least one --line, --lines, or --from"));
    }
    Ok(list)
}

struct Line {
    row: Value,
    net: BigInt,
    total: BigInt,
    rate: BigInt,
    quantity: BigInt,
    discount: BigInt,
}

fn line(v: Input, included: bool, n: usize) -> Result<Line> {
    let price = round(&v.price, 4);
    let quantity = round(&v.quantity, 4);
    if quantity.is_zero() {
        return Err(invalid(format!("Line {n}: the quantity cannot be 0")));
    }
    let percent = |amount: &BigInt, what: &str| {
        let rounded = round(amount, 2);
        if rounded.is_negative() || rounded > BigInt::from(100 * ONE) {
            return Err(invalid(format!(
                "Line {n}: the {what} must be between 0 and 100 %"
            )));
        }
        Ok(rounded / 100i64)
    };
    let rate = percent(&v.vat, "VAT rate")?;
    let discount = percent(&v.discount, "discount")?;
    let gross = &price * &quantity / ONE;
    let off = &gross * &discount / ONE;
    let amount = round(&(gross - &off), 2);
    let factor = &rate + ONE;
    let (unit, with, net, total) = if included {
        (
            div(&price, &factor, 4)?,
            price,
            div(&amount, &factor, 2)?,
            amount,
        )
    } else {
        let with = round(&(&price * &factor / ONE), 4);
        let total = round(&(&amount * &factor / ONE), 2);
        (price, with, amount, total)
    };
    let discounted = !v.discount.is_zero();
    let row = json!({
        "OriginalArticleId":null,"ArticleReference":v.label,"ArticleDescription":v.details,
        "VatRate":fmt(&rate,4),"Quantity":fmt(&quantity,4),"Unit":v.unit,
        "UnitPriceWithVat":fmt(&with,4),"UnitPriceWithoutVat":fmt(&unit,4),
        "TotalAmount":fmt(&net,2),"TotalAmountWithVat":fmt(&total,2),
        "DiscountRate":discounted.then(||fmt(&v.discount,2)),
        "DiscountAmount":discounted.then(||fmt(&off,2)),
        "RowType":"Article","Title":null,"Comment":null,"TotalSum":null,
        "IndentCount":0,"CostSectionCode":null,"AccountSearchKey":null,"DoNotSaveArticle":true
    });
    Ok(Line {
        row,
        rate,
        net,
        total,
        discount,
        quantity,
    })
}

#[derive(Default)]
struct Group {
    net: BigInt,
    total: BigInt,
    largest: usize,
}

pub(super) fn compute(a: &Args, src: &Value) -> Result<Value> {
    // The source flag selects the copied price and the calculation basis.
    // Preserve its wire value on the draft, including a missing field.
    let inherited = !src.is_null()
        && !a.has("vat-included")
        && !a.has("line")
        && a.get("lines").is_none_or(str::is_empty);
    let vat_flag = if inherited {
        src.get("IsVatIncluded").cloned()
    } else {
        Some(json!(a.has("vat-included")))
    };
    let included = vat_flag.as_ref().is_some_and(js_truthy);
    let mut lines = inputs(a, src)?
        .into_iter()
        .enumerate()
        .map(|(i, v)| line(v, included, i + 1))
        .collect::<Result<Vec<_>>>()?;
    let mut groups = Vec::new();
    let mut index = std::collections::HashMap::new();
    for (i, l) in lines.iter().enumerate() {
        let key = *index.entry(l.rate.clone()).or_insert_with(|| {
            groups.push(Group {
                largest: i,
                ..Group::default()
            });
            groups.len() - 1
        });
        let g = &mut groups[key];
        g.net += &l.net;
        g.total += &l.total;
        if l.net.abs() > lines[g.largest].net.abs() {
            g.largest = i
        }
    }
    let mut vat = vec![];
    let mut net = BigInt::zero();
    let mut total = BigInt::zero();
    for group in groups {
        // Compute VAT once per rate, in first-seen order. Included VAT can
        // leave a cent difference. Adjust the first largest line in that group.
        let l = &mut lines[group.largest];
        let factor = &l.rate + ONE;
        let (n, t) = if included {
            let actual = div(&group.total, &factor, 2)?;
            if group.net != actual {
                let corrected = &l.net + &actual - group.net;
                let full = div(&corrected, &(ONE - &l.discount), 8)?;
                l.row["TotalAmount"] = fmt(&corrected, 2);
                l.row["UnitPriceWithoutVat"] = fmt(&div(&full, &l.quantity, 4)?, 4)
            }
            (actual, group.total)
        } else {
            let t = round(&(&group.net * factor / ONE), 2);
            (group.net, t)
        };
        vat.push(json!({"VatRate":fmt(&l.rate,4),"BaseAmount":fmt(&n,2),"TaxAmount":fmt(&(&t-&n),2),"TotalAmount":fmt(&t,2)}));
        net += n;
        total += t;
    }
    let has_discount = lines.iter().any(|l| !l.row["DiscountAmount"].is_null());
    let mut result = json!({
        "VatRows":vat,"HasDiscount":has_discount,
        "IntermediateAmount":fmt(&net,2),"TotalTax":fmt(&(&total-&net),2),"FinalAmount":fmt(&total,2)
    });
    if let Some(flag) = vat_flag {
        result["IsVatIncluded"] = flag;
    }
    result["DocumentRows"] = Value::Array(lines.into_iter().map(|l| l.row).collect());
    Ok(result)
}
