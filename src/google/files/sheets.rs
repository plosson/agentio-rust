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
fn count(v: &Value, k: &str) -> String {
    if js_truthy(&v[k]) {
        js_field(v, k)
    } else {
        "0".into()
    }
}

fn bad_row() -> Error {
    Error(
        "UNKNOWN_ERROR",
        response::invalid_method("row.map", r#"(cell) => String(cell ?? "")"#).1,
    )
}

pub(super) fn execute(ctx: &Context, api: &Client, file: &str) -> Result<()> {
    let path = &format!("/{}", enc(file));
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
        workspace::check_data(&v, "create spreadsheet", "response.data.spreadsheetId")?;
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
        let failed = |Error(_, msg)| Error("API_ERROR", format!("Failed to get metadata: {msg}"));
        response::present(&v, "response.data.properties").map_err(failed)?;
        workspace::required(&v["properties"], "spreadsheet properties", "get metadata")?;
        let sheets = response::rows(
            &v,
            "sheets",
            "response.data.sheets",
            r#"(sheet) => ({
        id: sheet.properties?.sheetId || 0,
        title: sheet.properties?.title || "Untitled",
        rowCount: sheet.properties?.gridProperties?.rowCount || 0,
        columnCount: sheet.properties?.gridProperties?.columnCount || 0
      })"#,
        )
        .map_err(failed)?;
        for sheet in sheets {
            response::present(sheet, "sheet.properties").map_err(failed)?;
        }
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
            nonempty(&v, "spreadsheetUrl", &Spreadsheet.url(file))
        );
        for s in sheets {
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
            workspace::check_data(&v, "get values", "response.data.range")?;
            let rows = items(&v, "values");
            let malformed = js_truthy(&v["values"]) && !v["values"].is_array();
            if rows.is_empty() && !malformed {
                println!("No data found");
                return Ok(());
            }
            println!("Range: {}\n", nonempty(&v, "range", &range));
            if malformed && !v["values"].is_string() {
                return Err(Error(
                    "UNKNOWN_ERROR",
                    format!("{} is not iterable", v["values"]),
                ));
            }
            if malformed {
                return Err(bad_row());
            }
            for row in rows {
                if row.is_null() {
                    return Err(js_missing_object(Some(row), "row.map"));
                }
                let cells = row.as_array().ok_or_else(bad_row)?;
                let values = cells
                    .iter()
                    .map(|cell| match cell {
                        Value::Null => String::new(),
                        Value::Number(_) => js_json(cell, false),
                        _ => js_label(cell),
                    })
                    .collect::<Vec<_>>();
                println!("{}", values.join("\t"));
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
            workspace::check_data(
                &v,
                "clear values",
                "(await this.sheets.spreadsheets.values.clear({
          spreadsheetId,
          range: cleanedRange
        })).data.clearedRange",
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
            let res = if append {
                workspace::check_data(
                    &v,
                    "append values",
                    "(await this.sheets.spreadsheets.values.append({
        spreadsheetId,
        range: cleanedRange,
        valueInputOption,
        insertDataOption: options.insertDataOption,
        requestBody: {
          values
        }
      })).data.updates",
                )?;
                &v["updates"]
            } else {
                workspace::check_data(&v, "update values", "response.data.updatedRange")?;
                &v
            };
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
