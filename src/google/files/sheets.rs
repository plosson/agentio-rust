use super::*;
use crate::services::fields::{Fields, Shape::*};
mod format;
use workspace::Kind::Spreadsheet;

const TABS: Fields = &[(
    "sheets",
    Rows(&[("properties", Object(&[("sheetId", Keep), ("title", Keep)]))]),
)];
const BOOK: Fields = &[
    ("spreadsheetId", Keep),
    ("spreadsheetUrl", Keep),
    (
        "properties",
        Object(&[("title", Keep), ("locale", Keep), ("timeZone", Keep)]),
    ),
    (
        "sheets",
        Rows(&[(
            "properties",
            Object(&[
                ("sheetId", Keep),
                ("title", Keep),
                (
                    "gridProperties",
                    Object(&[("rowCount", Keep), ("columnCount", Keep)]),
                ),
            ]),
        )]),
    ),
];
const UPDATED: Fields = &[
    ("updatedCells", Keep),
    ("updatedRange", Keep),
    ("updatedRows", Keep),
    ("updatedColumns", Keep),
];

pub(super) fn validate(a: &Args) -> Result<()> {
    if matches!(a.path.get(1).map(String::as_str), Some("update" | "append")) {
        if let Some(raw) = a.get("values-json").filter(|s| !s.is_empty()) {
            let v = parse_input(raw, "JSON values")?;
            if !v.value.is_array() {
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
        let v = Spreadsheet.request_fields(
            api,
            "POST",
            "",
            body,
            "create spreadsheet",
            SdkFields::Editor(&[
                ("spreadsheetId", Keep),
                ("spreadsheetUrl", Keep),
                ("properties", Object(&[("title", Keep)])),
            ]),
        )?;
        workspace::check_data(&v, "create spreadsheet", "response.data.spreadsheetId")?;
        workspace::required(&v["spreadsheetId"], "spreadsheet ID", "create spreadsheet")?;
        Spreadsheet.created(
            &v["spreadsheetId"],
            file_label(&v["properties"], "title", a.arg(0)?),
            &v["spreadsheetUrl"],
        );
        return Ok(());
    }
    if op == "metadata" {
        let v = Spreadsheet.request_fields(
            api,
            "GET",
            path,
            Value::Null,
            "get metadata",
            SdkFields::Editor(BOOK),
        )?;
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
            js_label(&v["spreadsheetId"]),
            file_label(&v["properties"], "title", "Untitled")
        );
        for (field, label) in [("locale", "Locale"), ("timeZone", "TimeZone")] {
            if js_truthy(&v["properties"][field]) {
                println!("{label}: {}", js_label(&v["properties"][field]));
            }
        }
        println!(
            "URL: {}\n\nSheets:",
            file_label(&v, "spreadsheetUrl", &Spreadsheet.url(file))
        );
        for s in sheets {
            let p = &s["properties"];
            let g = &p["gridProperties"];
            println!(
                "  [{}] {} ({} rows x {} cols)",
                file_label(p, "sheetId", "0"),
                file_label(p, "title", "Untitled"),
                file_label(g, "rowCount", "0"),
                file_label(g, "columnCount", "0")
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
            let v = Spreadsheet.request_fields(
                api,
                "GET",
                &query(&values, &params),
                Value::Null,
                "get values",
                SdkFields::Editor(&[("range", Display), ("values", Display)]),
            )?;
            workspace::check_data(&v, "get values", "response.data.range")?;
            let rows = items(&v, "values");
            let malformed = js_truthy(&v["values"]) && !v["values"].is_array();
            if (rows.is_empty() && !malformed) || v["values"]["length"].as_f64() == Some(0.) {
                println!("No data found");
                return Ok(());
            }
            println!("Range: {}\n", file_label(&v, "range", &range));
            if malformed && !v["values"].is_string() {
                return Err(js_not_iterable(&v["values"]));
            }
            if malformed {
                return Err(bad_row());
            }
            for row in rows {
                if row.is_null() {
                    return Err(js_missing_object(Some(row), "row.map"));
                }
                let cells = row.as_array().ok_or_else(bad_row)?;
                println!("{}", js_join(cells, "\t"));
            }
        }
        "clear" => {
            let v = Spreadsheet.request_fields(
                api,
                "POST",
                &format!("{values}:clear"),
                Value::Null,
                "clear values",
                SdkFields::Object(&["clearedRange"]),
            )?;
            workspace::check_data(
                &v,
                "clear values",
                "(await this.sheets.spreadsheets.values.clear({
          spreadsheetId,
          range: cleanedRange
        })).data.clearedRange",
            )?;
            println!("Cleared {}", file_label(&v, "clearedRange", &range))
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
                .into()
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
            let v = Spreadsheet.request_fields(
                api,
                method,
                &query(&url, &params),
                rows.wrap("values"),
                &format!("{op} values"),
                SdkFields::Editor(if append {
                    &[("updates", Object(UPDATED))]
                } else {
                    UPDATED
                }),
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
                file_label(res, "updatedCells", "0"),
                if append { "to" } else { "in" },
                file_label(res, "updatedRange", &range),
                file_label(res, "updatedRows", "0"),
                file_label(res, "updatedColumns", "0")
            );
        }
        _ => return Err(invalid("Unknown Sheets command")),
    }
    Ok(())
}
