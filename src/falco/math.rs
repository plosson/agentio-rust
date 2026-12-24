use super::*;
// Values are held in hundred-millionths. Bound inputs and intermediate products
// before multiplying so an out-of-range invoice cannot silently wrap in release.
const ONE: i128 = 100_000_000;
fn decimal(v: &Value) -> Result<i128> {
    let s = v
        .as_str()
        .map(String::from)
        .unwrap_or_else(|| v.to_string());
    let s = s.trim();
    let raw = s.strip_prefix('-').unwrap_or(s);
    let (w, f) = raw.split_once('.').unwrap_or((raw, ""));
    if w.is_empty()
        || w.len() > 12
        || f.len() > 8
        || raw.ends_with('.')
        || !w.bytes().chain(f.bytes()).all(|b| b.is_ascii_digit())
    {
        return Err(invalid("Expected a decimal with at most eight places"));
    }
    let val = format!("{w}{f:0<8}")
        .parse::<i128>()
        .map_err(|_| invalid("Invalid decimal"))?;
    Ok(if s.starts_with('-') { -val } else { val })
}
fn quotient(n: i128, d: i128) -> i128 {
    n / d
        + if (n % d).abs() * 2 >= d.abs() {
            n.signum() * d.signum()
        } else {
            0
        }
}
fn round(n: i128, p: u32) -> i128 {
    let step = 10i128.pow(8 - p);
    quotient(n, step) * step
}
fn div(n: i128, d: i128, p: u32) -> Result<i128> {
    if d == 0 {
        return Err(invalid("Division by zero"));
    }
    n.checked_mul(10i128.pow(p))
        .map(|v| quotient(v, d) * 10i128.pow(8 - p))
        .ok_or_else(|| invalid("Invoice amount too large"))
}
fn fmt(n: i128, p: usize) -> Value {
    let n = round(n, p as u32);
    let a = n.abs();
    json!(format!(
        "{}{}.{}",
        if n < 0 { "-" } else { "" },
        a / ONE,
        &format!("{:08}", a % ONE)[..p]
    ))
}
struct Line {
    row: Value,
    net: i128,
    total: i128,
    rate: i128,
    quantity: i128,
    discount: i128,
}
fn line(v: &Value, included: bool) -> Result<Line> {
    let label = text(v, "label").trim();
    let price = round(decimal(&v["unitPrice"])?, 4);
    let quantity = round(decimal(&v["quantity"])?, 4);
    let rate = round(decimal(&v["vat"])?, 2) / 100;
    let discount = if v["discount"].is_null() {
        0
    } else {
        round(decimal(&v["discount"])?, 2) / 100
    };
    if label.is_empty()
        || quantity == 0
        || !(0..=ONE).contains(&rate)
        || !(0..=ONE).contains(&discount)
    {
        return Err(invalid("Invalid line label, quantity, VAT or discount"));
    }
    let gross = price
        .checked_mul(quantity)
        .map(|p| p / ONE)
        .filter(|n| n.abs() <= 10i128.pow(23))
        .ok_or_else(|| invalid("Line amount too large"))?;
    let off = gross * discount / ONE;
    let amount = round(gross - off, 2);
    let (unit, with, net, total) = if included {
        (
            div(price, ONE + rate, 4)?,
            price,
            div(amount, ONE + rate, 2)?,
            amount,
        )
    } else {
        (
            price,
            round(price * (ONE + rate) / ONE, 4),
            amount,
            round(amount * (ONE + rate) / ONE, 2),
        )
    };
    let row = json!({"OriginalArticleId":null,"ArticleReference":label,"ArticleDescription":v["details"],"VatRate":fmt(rate,4),"Quantity":fmt(quantity,4),"Unit":v["unit"],"UnitPriceWithVat":fmt(with,4),"UnitPriceWithoutVat":fmt(unit,4),"TotalAmount":fmt(net,2),"TotalAmountWithVat":fmt(total,2),"DiscountRate":if discount==0{Value::Null}else{fmt(discount*100,2)},"DiscountAmount":if discount==0{Value::Null}else{fmt(off,2)},"RowType":"Article","Title":null,"Comment":null,"TotalSum":null,"IndentCount":0,"CostSectionCode":null,"AccountSearchKey":null,"DoNotSaveArticle":true});
    Ok(Line {
        row,
        rate,
        net,
        total,
        discount,
        quantity,
    })
}
fn inputs(a: &Args, src: &Value) -> Result<Vec<Value>> {
    let mut list = vec![];
    for s in a.flags.get("line").into_iter().flatten() {
        let parts = s.rsplitn(4, '|').collect::<Vec<_>>();
        if parts.len() != 4 {
            return Err(invalid("Expected label|quantity|unit price|VAT"));
        }
        list.push(json!({"label":parts[3],"quantity":parts[2],"unitPrice":parts[1],"vat":parts[0]}))
    }
    if let Some(f) = a.get("lines") {
        list.extend(
            serde_json::from_str::<Vec<Value>>(&services::input(f)?)
                .map_err(|_| invalid("Expected a JSON array of invoice lines"))?,
        )
    }
    if list.is_empty() {
        for row in items(src, "InvoiceRows")
            .iter()
            .filter(|r| r["RowType"] == "Article")
        {
            let price = if src["IsVatIncluded"] == true {
                "UnitPriceWithVat"
            } else {
                "UnitPriceWithoutVat"
            };
            let label = ["ArticleReference", "ArticleDescription", "ArticleName"]
                .into_iter()
                .map(|k| text(row, k))
                .find(|s| !s.is_empty())
                .map(String::from)
                .unwrap_or_else(|| format!("Line {}", list.len() + 1));
            list.push(json!({"label":label,"details":if !text(row,"ArticleReference").is_empty(){row["ArticleDescription"].clone()}else{Value::Null},"quantity":row["Quantity"],"unitPrice":row[price],"vat":fmt(decimal(&row["VatRate"])?*100,6),"unit":row["Unit"],"discount":row["DiscountRate"]}))
        }
    }
    if list.is_empty() || list.len() > 100000 {
        return Err(invalid("Invalid number of invoice lines"));
    }
    Ok(list)
}
pub(super) fn compute(a: &Args, src: &Value) -> Result<Value> {
    let included = a.has("vat-included")
        || (!a.has("line") && !a.has("lines") && src["IsVatIncluded"] == true);
    let mut lines = inputs(a, src)?
        .iter()
        .map(|v| line(v, included))
        .collect::<Result<Vec<_>>>()?;
    let mut groups = Vec::<(i128, i128, i128, usize)>::new();
    let mut index = std::collections::HashMap::new();
    for (i, l) in lines.iter().enumerate() {
        let key = *index.entry(l.rate).or_insert_with(|| {
            groups.push((l.rate, 0, 0, i));
            groups.len() - 1
        });
        let (_, net, total, big) = &mut groups[key];
        *net += l.net;
        *total += l.total;
        if l.net.abs() > lines[*big].net.abs() {
            *big = i
        }
    }
    let mut vat = vec![];
    let mut net = 0;
    let mut total = 0;
    for (rate, base, amount, big) in groups {
        let (n, t) = if included {
            let actual = div(amount, ONE + rate, 2)?;
            if base != actual {
                let l = &mut lines[big];
                let corrected = l.net + actual - base;
                let full = div(corrected, ONE - l.discount, 8)?;
                l.row["TotalAmount"] = fmt(corrected, 2);
                l.row["UnitPriceWithoutVat"] = fmt(div(full, l.quantity, 4)?, 4)
            }
            (actual, amount)
        } else {
            (base, round(base * (ONE + rate) / ONE, 2))
        };
        vat.push(json!({"VatRate":fmt(rate,4),"BaseAmount":fmt(n,2),"TaxAmount":fmt(t-n,2),"TotalAmount":fmt(t,2)}));
        net += n;
        total += t
    }
    Ok(
        json!({"DocumentRows":lines.iter().map(|l|&l.row).collect::<Vec<_>>(),"VatRows":vat,"IsVatIncluded":included,"HasDiscount":lines.iter().any(|l|l.discount!=0),"IntermediateAmount":fmt(net,2),"TotalTax":fmt(total-net,2),"FinalAmount":fmt(total,2)}),
    )
}
