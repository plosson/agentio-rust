use super::*;
mod format;
pub(super) fn execute(ctx: &Context, api: &Client, path: &str) -> Result<()> {
    let a = ctx.args;
    let op = ctx.op();
    if op == "create" {
        let mut body = json!({"properties":{"title":a.arg(0)?}});
        if let Some(titles) = a.get("sheets") {
            body["sheets"] = Value::Array(
                titles
                    .split(',')
                    .map(|s| json!({"properties":{"title":s.trim()}}))
                    .collect(),
            );
        }
        let v = api.call("POST", "", body)?;
        created(
            ctx.service,
            text(&v, "spreadsheetId"),
            text(&v["properties"], "title"),
        );
        return Ok(());
    }
    if op == "metadata" {
        let v = api.get(path)?;
        println!(
            "ID: {}\nTitle: {}",
            text(&v, "spreadsheetId"),
            text(&v["properties"], "title")
        );
        opt(&v["properties"], "locale", "Locale");
        opt(&v["properties"], "timeZone", "TimeZone");
        println!("URL: {}\n\nSheets:", text(&v, "spreadsheetUrl"));
        for s in items(&v, "sheets") {
            let p = &s["properties"];
            let g = &p["gridProperties"];
            println!(
                "  [{}] {} ({} rows x {} cols)",
                p["sheetId"],
                text(p, "title"),
                g["rowCount"],
                g["columnCount"]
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
            let v = api.get(&query(&values, &params))?;
            let rows = items(&v, "values");
            if rows.is_empty() {
                println!("No data found");
                return Ok(());
            }
            println!("Range: {}\n", v["range"].as_str().unwrap_or(&range));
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
            let v = api.call("POST", &format!("{values}:clear"), json!({}))?;
            println!("Cleared {}", text(&v, "clearedRange"))
        }
        "append" | "update" => {
            let rows = if let Some(raw) = a.get("values-json") {
                parse(raw)?
            } else if a.pos.len() > 2 {
                let raw = a.pos[2..].join(" ");
                json!(
                    raw.split(',')
                        .map(|row| row.split('|').map(str::trim).collect::<Vec<_>>())
                        .collect::<Vec<_>>()
                )
            } else {
                return Err(invalid("No values provided"));
            };
            if !rows
                .as_array()
                .is_some_and(|r| r.iter().all(Value::is_array))
            {
                return Err(invalid("JSON must be a 2D array"));
            }
            let append = op == "append";
            params.push((
                "valueInputOption",
                a.get("input").unwrap_or("USER_ENTERED").into(),
            ));
            if let Some(ins) = a.get("insert") {
                params.push(("insertDataOption", ins.into()))
            }
            let (method, url, label) = if append {
                ("POST", format!("{values}:append"), "Appended")
            } else {
                ("PUT", values, "Updated")
            };
            let v = api.call(method, &query(&url, &params), json!({"values":rows}))?;
            let res = if append { &v["updates"] } else { &v };
            println!(
                "{label} {} cells {} {}\n  Rows: {}\n  Columns: {}",
                res["updatedCells"],
                if append { "to" } else { "in" },
                text(res, "updatedRange"),
                res["updatedRows"],
                res["updatedColumns"]
            );
        }
        _ => return Err(invalid("Unknown Sheets command")),
    }
    Ok(())
}
