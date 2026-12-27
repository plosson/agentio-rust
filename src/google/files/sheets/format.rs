use super::*;
// Distinguish bare A1 references from a whole tab named without a bang.
fn split_range(range: &str) -> (Option<String>, &str) {
    if let Some((sheet, cells)) = range.split_once('!') {
        // The SDK tests the two ends independently, so even a single
        // quote is an empty tab selector after slice(1, -1).
        let name = if sheet.starts_with('\'') && sheet.ends_with('\'') {
            sheet[1..]
                .strip_suffix('\'')
                .unwrap_or_default()
                .replace("''", "'")
        } else {
            sheet.to_owned()
        };
        return (Some(name).filter(|s| !s.is_empty()), cells);
    }
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let reference = |s: &str| {
        let suffix = s.trim_start_matches(|c: char| c.is_ascii_alphabetic());
        suffix.len() < s.len() && (suffix.is_empty() || digits(suffix))
    };
    let cells = match range.split_once(':') {
        Some((a, b)) => reference(a) && reference(b) || digits(a) && digits(b),
        None => reference(range),
    };
    if cells {
        (None, range)
    } else {
        (Some(range.to_owned()).filter(|s| !s.is_empty()), "")
    }
}

// A1 references use zero-based start indices. Match the SDK's Number
// arithmetic here and convert the inclusive last cell to an exclusive end
// only after parsing, including for large indices sent for API validation.
fn cell(s: &str) -> Result<[Option<f64>; 2]> {
    let bad = || {
        invalid(format!(
            "Invalid cell reference: {s}\nSuggestion: Use A1 notation like A1, B2, or A:B"
        ))
    };
    let digits = s.trim_start_matches(|c: char| c.is_ascii_alphabetic());
    if s.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(bad());
    }
    let letters = &s[..s.len() - digits.len()];
    let col = (!letters.is_empty()).then(|| {
        letters.bytes().fold(0.0, |index, b| {
            index * 26.0 + f64::from(b.to_ascii_uppercase() - b'A' + 1)
        }) - 1.0
    });
    let row = (!digits.is_empty()).then(|| decimal_number(digits) - 1.0);
    Ok([col, row])
}

fn color(raw: &str) -> Result<Value> {
    let s = raw.trim_matches(crate::cli::js_space);
    let s = s.strip_prefix('#').unwrap_or(s);
    if s.len() != 6 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid(format!(
            "Invalid hex color: {raw}\nSuggestion: Use format #rrggbb (e.g., #ff0000)"
        )));
    }
    let c = |i| u8::from_str_radix(&s[i..i + 2], 16).unwrap() as f64 / 255.;
    Ok(json!({"red":c(0),"green":c(2),"blue":c(4)}))
}

fn options(a: &Args) -> Result<JsonDocument> {
    let mut opts = json!({});
    for (flag, field, hint) in [
        ("align", "horizontalAlignment", "Use left, center, or right"),
        ("valign", "verticalAlignment", "Use top, middle, or bottom"),
        ("wrap", "wrapStrategy", "Use overflow, clip, or wrap"),
        ("border", "border", "Use all, outer, or none"),
    ] {
        let Some(raw) = a.get(flag).filter(|v| !v.is_empty()) else {
            continue;
        };
        let lower = raw.to_ascii_lowercase();
        let value = match (flag, lower.as_str()) {
            ("align", "centre" | "center") => "CENTER".into(),
            ("valign", "center" | "middle") => "MIDDLE".into(),
            ("wrap", "overflow") => "OVERFLOW_CELL".into(),
            ("align", "left" | "right")
            | ("valign", "top" | "bottom")
            | ("wrap", "clip" | "wrap") => lower.to_ascii_uppercase(),
            ("border", "all" | "outer" | "none") => lower,
            _ => {
                return Err(invalid(format!(
                    "Invalid --{flag} value: {raw}\nSuggestion: {hint}"
                )));
            }
        };
        opts[field] = value.into();
    }
    if let Some(raw) = a.get("raw").filter(|s| !s.is_empty()) {
        let v = parse_input(raw, "--raw JSON")?;
        if !v.value.is_object() {
            return Err(invalid("--raw must be a JSON object (CellFormat)"));
        }
        return Ok(v.map(|raw| {
            opts["raw"] = raw;
            opts
        }));
    }
    Ok(opts.into())
}
fn style(a: &Args, grid: &Value, options: &Value) -> Result<(Vec<Value>, Vec<String>)> {
    let mut requests = vec![];
    if a.has("clear-format") {
        requests.push(json!({"repeatCell":{"range":grid,"cell":{},"fields":"userEnteredFormat"}}))
    }
    let mut fmt = json!({});
    if let Some(c) = a.get("background") {
        fmt["backgroundColor"] = color(c)?
    }
    for key in ["horizontalAlignment", "verticalAlignment", "wrapStrategy"] {
        if options[key].is_string() {
            fmt[key] = options[key].clone();
        }
    }
    if let Some(n) = a.get("number-format") {
        fmt["numberFormat"] = json!({"type":"NUMBER","pattern":n})
    }
    for k in ["bold", "italic", "underline"] {
        if a.has(k) {
            fmt["textFormat"][k] = true.into()
        }
    }
    if let Some(n) = a.get("font-size") {
        fmt["textFormat"]["fontSize"] = json!(decimal_number(n))
    }
    if let Some(f) = a.get("font-family") {
        fmt["textFormat"]["fontFamily"] = f.into()
    }
    if let Some(c) = a.get("text-color") {
        fmt["textFormat"]["foregroundColor"] = color(c)?
    }
    let mut mask = vec![];
    for (k, v) in fmt.as_object().unwrap() {
        if k == "textFormat"
            && let Some(obj) = v.as_object()
        {
            mask.extend(obj.keys().map(|k| format!("textFormat.{k}")))
        } else {
            mask.push(k.clone())
        }
    }
    if let Some(raw) = options["raw"].as_object() {
        // Object.keys orders array indices before other properties. Use
        // the same order in both the field mask and the printed summary.
        let mut fields = raw.iter().collect::<Vec<_>>();
        fields.sort_by_key(|(key, _)| js_index(key));
        for (k, v) in fields {
            fmt[k] = v.clone();
            if !mask
                .iter()
                .any(|field| field == k || field.starts_with(&format!("{k}.")))
            {
                mask.push(k.clone());
            }
        }
    }
    if !mask.is_empty() {
        let fields = mask
            .iter()
            .map(|k| format!("userEnteredFormat.{k}"))
            .collect::<Vec<_>>()
            .join(",");
        requests.push(
            json!({"repeatCell":{"range":grid,"cell":{"userEnteredFormat":fmt},"fields":fields}}),
        )
    }
    if let Some(style) = options["border"].as_str() {
        let mut b = json!({"range":grid});
        for k in [
            "top",
            "bottom",
            "left",
            "right",
            "innerHorizontal",
            "innerVertical",
        ] {
            if style == "all" || !k.starts_with("inner") {
                b[k] = json!({"style":if style=="none"{"NONE"}else{"SOLID"}})
            }
        }
        requests.push(json!({"updateBorders":b}));
        mask.push(format!("border:{style}"))
    }
    if a.has("merge") {
        requests.push(json!({"mergeCells":{"range":grid,"mergeType":"MERGE_ALL"}}))
    }
    if requests.is_empty() {
        return Err(invalid(
            "No formatting options specified\nSuggestion: Pass at least one format flag or --clear-format",
        ));
    }
    Ok((requests, mask))
}
pub(super) fn apply(ctx: &Context, api: &Client, path: &str, range: &str) -> Result<()> {
    let a = ctx.args;
    let resize = ctx.op() == "resize";
    let action = if resize {
        "resize dimension"
    } else {
        "format range"
    };
    let opts = options(a)?;
    if resize {
        match (a.has("size"), a.has("auto")) {
            (true, true) => return Err(invalid("--size and --auto are mutually exclusive")),
            (false, false) => return Err(invalid("Specify --size <pixels> or --auto")),
            _ => (),
        }
    }
    let (title, refs) = split_range(range);
    if resize && refs.is_empty() {
        return Err(invalid(
            "Resize range must reference columns or rows (e.g. Sheet1!A:C or Sheet1!1:10)",
        ));
    }
    let meta = Spreadsheet.request_fields(
        api,
        "GET",
        path,
        Value::Null,
        action,
        SdkFields::Editor(TABS),
    )?;
    let failed = |Error(_, msg)| Error("API_ERROR", format!("Failed to {action}: {msg}"));
    response::present(
        &meta,
        "(await this.sheets.spreadsheets.get({ spreadsheetId })).data.sheets",
    )
    .map_err(failed)?;
    let tabs = &meta["sheets"];
    let sheet = if let Some(name) = &title {
        if js_truthy(tabs) && !tabs.is_array() {
            return Err(failed(response::invalid_method(
                "sheets.find",
                "(s) => s.properties?.title === requestedTitle",
            )));
        }
        let mut found = None;
        for tab in items(&meta, "sheets") {
            response::present(tab, "s.properties").map_err(failed)?;
            if tab["properties"]["title"].as_str() == Some(name) {
                found = Some(tab);
                break;
            }
        }
        found
    } else {
        tabs.get(0).or_else(|| tabs.get("0"))
    };
    let p = sheet
        .map(|s| &s["properties"])
        .filter(|p| js_truthy(p))
        .ok_or_else(|| {
            Error(
                "NOT_FOUND",
                format!(
                    "Sheet not found: {}",
                    title.as_deref().unwrap_or("(first sheet)")
                ),
            )
        })?;
    let sheet_id = p
        .get("sheetId")
        .filter(|v| !v.is_null())
        .cloned()
        .unwrap_or_else(|| json!(0));
    let title = file_label(p, "title", "");
    let mut grid = json!({"sheetId":sheet_id});
    let mut start = [None; 2];
    let mut end = [None; 2];
    if !refs.is_empty() {
        let mut parts = refs.split(':');
        start = cell(parts.next().unwrap())?;
        end = if let Some(last) = parts.next().filter(|v| !v.is_empty()) {
            cell(last)?
        } else {
            start
        };
        end = end.map(|index| index.map(|n| n + 1.0));
        for (i, axis) in [(1, "Row"), (0, "Column")] {
            if let Some(x) = start[i] {
                grid[format!("start{axis}Index")] = x.into();
            }
            if let Some(y) = end[i] {
                grid[format!("end{axis}Index")] = y.into();
            }
        }
    }
    let (requests, summary) = if resize {
        let i = match start {
            [Some(_), None] => 0,
            [None, Some(_)] => 1,
            _ => {
                return Err(invalid(format!(
                    "Resize range must be columns-only (A:C) or rows-only (1:10), got {refs}"
                )));
            }
        };
        let dimension = ["COLUMNS", "ROWS"][i];
        let start = start[i].unwrap();
        let end = end[i];
        let mut dim = json!({"sheetId":sheet_id,"dimension":dimension,"startIndex":start});
        if let Some(end) = end {
            dim["endIndex"] = end.into();
        }
        let (req, size) = if let Some(n) = a.get("size") {
            (
                json!({"updateDimensionProperties":{"range":dim,"properties":{"pixelSize":decimal_number(n)},"fields":"pixelSize"}}),
                format!("{}px", decimal_prefix(n)),
            )
        } else {
            (
                json!({"autoResizeDimensions":{"dimensions":dim}}),
                "auto-fit".into(),
            )
        };
        (
            vec![req],
            format!(
                "Resized {} {} in {range}\n  Sheet: {title}\n  Size: {size}",
                decimal_string(end.unwrap_or_default() - start),
                if i == 0 { "column(s)" } else { "row(s)" }
            ),
        )
    } else {
        let (requests, mask) = style(a, &grid, &opts.value)?;
        let mut line = format!("Formatted {range}\n  Sheet: {title}");
        if a.has("clear-format") {
            line.push_str("\n  Cleared existing formatting")
        }
        if !mask.is_empty() {
            line.push_str(&format!("\n  Applied: {}", opts.display(&mask.join(", "))))
        }
        if a.has("merge") {
            line.push_str("\n  Merged: yes")
        }
        (requests, line)
    };
    let payload = opts.map(|_| json!({"requests":requests}));
    Spreadsheet.request(api, "POST", &format!("{path}:batchUpdate"), payload, action)?;
    println!("{summary}");
    Ok(())
}
