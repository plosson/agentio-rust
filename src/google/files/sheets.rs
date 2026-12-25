use super::*;
mod format;
use workspace::Kind::Spreadsheet;

pub(super) fn validate(a: &Args) -> Result<()> {
    if matches!(a.path.get(1).map(String::as_str), Some("update" | "append")) {
        if let Some(raw) = a.get("values-json").filter(|s| !s.is_empty()) {
            let v = parse_input(raw, "JSON values")?;
            if !v.is_array() {
                return Err(invalid("Invalid JSON values: JSON must be a 2D array"));
            }
        } else if a.pos.len() < 3 {
            return Err(invalid(
                "No values provided\nSuggestion: Provide values as args or via --values-json",
            ));
        }
    }
    Ok(())
}
fn nonempty<'a>(v: &'a Value, k: &str, fallback: &'a str) -> &'a str {
    v[k].as_str().filter(|s| !s.is_empty()).unwrap_or(fallback)
}
fn count(v: &Value, k: &str) -> u64 {
    v[k].as_u64().unwrap_or_default()
}

pub(super) fn execute(ctx: &Context, api: &Client, path: &str) -> Result<()> {
    let a = ctx.args;
    let op = ctx.op();
    match op.as_str() {
        "update" | "append" | "clear" => ctx.writable(&format!("{op} values"))?,
        "resize" | "format" => ctx.writable(&format!("{op} range"))?,
        "create" => ctx.writable("create spreadsheet")?,
        _ => (),
    }
    if op == "create" {
        let mut body = json!({"properties":{"title":a.arg(0)?}});
        if let Some(titles) = a.get("sheets").filter(|s| !s.is_empty()) {
            body["sheets"] = Value::Array(
                titles
                    .split(',')
                    .map(|s| json!({"properties":{"title":s.trim_matches(crate::cli::js_space)}}))
                    .collect(),
            );
        }
        let v = Spreadsheet.request(api, "POST", "", body, "create spreadsheet")?;
        workspace::required(&v["spreadsheetId"], "spreadsheet ID", "create spreadsheet")?;
        Spreadsheet.created(
            text(&v, "spreadsheetId"),
            nonempty(&v["properties"], "title", a.arg(0)?),
            text(&v, "spreadsheetUrl"),
        );
        return Ok(());
    }
    if op == "metadata" {
        let v = Spreadsheet.request(api, "GET", path, Value::Null, "get metadata")?;
        workspace::required(&v["properties"], "spreadsheet properties", "get metadata")?;
        workspace::required(&v["spreadsheetId"], "spreadsheet ID", "get metadata")?;
        println!(
            "ID: {}\nTitle: {}",
            text(&v, "spreadsheetId"),
            nonempty(&v["properties"], "title", "Untitled")
        );
        opt(&v["properties"], "locale", "Locale");
        opt(&v["properties"], "timeZone", "TimeZone");
        println!(
            "URL: {}\n\nSheets:",
            nonempty(
                &v,
                "spreadsheetUrl",
                &Spreadsheet.url(path.trim_start_matches('/'))
            )
        );
        for s in items(&v, "sheets") {
            let p = &s["properties"];
            let g = &p["gridProperties"];
            println!(
                "  [{}] {} ({} rows x {} cols)",
                count(p, "sheetId"),
                nonempty(p, "title", "Untitled"),
                count(g, "rowCount"),
                count(g, "columnCount")
            )
        }
        return Ok(());
    }
    let range = a.arg(1)?.replace("\\!", "!");
    let values = format!("{path}/values/{}", enc(&range));
    let mut params = vec![];
    match op.as_str() {
        "format" | "resize" => format::apply(ctx, api, path, &range)?,
        "get" => {
            for (key, param) in [
                ("dimension", "majorDimension"),
                ("render", "valueRenderOption"),
            ] {
                if let Some(v) = a.get(key) {
                    params.push((param, v.into()))
                }
            }
            let v = Spreadsheet.request(
                api,
                "GET",
                &query(&values, &params),
                Value::Null,
                "get values",
            )?;
            let rows = items(&v, "values");
            if rows.is_empty() {
                println!("No data found");
                return Ok(());
            }
            println!("Range: {}\n", nonempty(&v, "range", &range));
            for row in rows {
                let cells = row
                    .as_array()
                    .ok_or_else(|| config("Malformed Sheets row"))?
                    .iter()
                    .map(|v| match v {
                        Value::String(s) => s.clone(),
                        Value::Null => String::new(),
                        _ => v.to_string(),
                    })
                    .collect::<Vec<_>>();
                println!("{}", cells.join("\t"));
            }
        }
        "clear" => {
            let v = Spreadsheet.request(
                api,
                "POST",
                &format!("{values}:clear"),
                Value::Null,
                "clear values",
            )?;
            println!("Cleared {}", nonempty(&v, "clearedRange", &range))
        }
        "append" | "update" => {
            let rows = if let Some(raw) = a.get("values-json").filter(|s| !s.is_empty()) {
                parse(raw)?
            } else if a.pos.len() > 2 {
                let raw = a.pos[2..].join(" ");
                json!(
                    raw.split(',')
                        .map(|row| row
                            .split('|')
                            .map(|s| s.trim_matches(crate::cli::js_space))
                            .collect::<Vec<_>>())
                        .collect::<Vec<_>>()
                )
            } else {
                return Err(invalid("No values provided"));
            };
            let append = op == "append";
            params.push((
                "valueInputOption",
                a.get("input")
                    .filter(|s| !s.is_empty())
                    .unwrap_or("USER_ENTERED")
                    .into(),
            ));
            if let Some(ins) = a.get("insert") {
                params.push(("insertDataOption", ins.into()))
            }
            let (method, url, label) = if append {
                ("POST", format!("{values}:append"), "Appended")
            } else {
                ("PUT", values, "Updated")
            };
            let v = Spreadsheet.request(
                api,
                method,
                &query(&url, &params),
                json!({"values":rows}),
                &format!("{op} values"),
            )?;
            let res = if append { &v["updates"] } else { &v };
            println!(
                "{label} {} cells {} {}\n  Rows: {}\n  Columns: {}",
                count(res, "updatedCells"),
                if append { "to" } else { "in" },
                nonempty(res, "updatedRange", &range),
                count(res, "updatedRows"),
                count(res, "updatedColumns")
            );
        }
        _ => return Err(invalid("Unknown Sheets command")),
    }
    Ok(())
}
