use super::*;
// Distinguish bare A1 references from a whole tab named without a bang.
fn split_range(range: &str) -> (Option<String>, &str) {
    if let Some((sheet, cells)) = range.split_once('!') {
        let name = sheet
            .strip_prefix('\'')
            .and_then(|s| s.strip_suffix('\''))
            .map(|s| s.replace("''", "'"))
            .unwrap_or_else(|| sheet.into());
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

fn cell(s: &str) -> Result<[Option<i64>; 2]> {
    let bad = || {
        invalid(format!(
            "Invalid cell reference: {s}\nSuggestion: Use A1 notation like A1, B2, or A:B"
        ))
    };
    let mut col = 0i64;
    let mut n = 0;
    for b in s.bytes().take_while(u8::is_ascii_alphabetic) {
        col = col
            .checked_mul(26)
            .and_then(|v| v.checked_add(i64::from(b.to_ascii_uppercase() - 64)))
            .ok_or_else(bad)?;
        n += 1;
    }
    if s.is_empty() || !s[n..].bytes().all(|b| b.is_ascii_digit()) {
        return Err(bad());
    }
    let row = if n == s.len() {
        None
    } else {
        Some(s[n..].parse().map_err(|_| bad())?)
    };
    Ok([(col > 0).then_some(col), row])
}

fn color(raw: &str) -> Result<Value> {
    let s = raw.trim().strip_prefix('#').unwrap_or(raw.trim());
    if s.len() != 6 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid(format!(
            "Invalid hex color: {raw}\nSuggestion: Use format #rrggbb (e.g., #ff0000)"
        )));
    }
    let c = |i| u8::from_str_radix(&s[i..i + 2], 16).unwrap() as f64 / 255.;
    Ok(json!({"red":c(0),"green":c(2),"blue":c(4)}))
}

fn options(a: &Args) -> Result<Value> {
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
        let v: Value =
            serde_json::from_str(raw).map_err(|e| invalid(format!("Invalid --raw JSON: {e}")))?;
        if !v.is_object() {
            return Err(invalid("--raw must be a JSON object (CellFormat)"));
        }
        opts["raw"] = v;
    }
    Ok(opts)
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
        fmt["textFormat"]["fontSize"] = json!(decimal(n))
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
        for (k, v) in raw {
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
            "innerVertical",
            "innerHorizontal",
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
    let meta = Spreadsheet.request(api, "GET", path, Value::Null, action)?;
    let p = items(&meta, "sheets")
        .iter()
        .map(|s| &s["properties"])
        .find(|p| title.as_ref().is_none_or(|t| text(p, "title") == t))
        .filter(|p| p.is_object())
        .ok_or_else(|| {
            Error(
                "NOT_FOUND",
                format!(
                    "Sheet not found: {}",
                    title.as_deref().unwrap_or("(first sheet)")
                ),
            )
        })?;
    let sheet_id = count(p, "sheetId");
    let title = text(p, "title");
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
        for (i, axis) in ["Column", "Row"].iter().enumerate() {
            if let Some(x) = start[i] {
                grid[format!("start{axis}Index")] = (x - 1).into();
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
        let start = start[i].unwrap() - 1;
        let end = end[i];
        let mut dim = json!({"sheetId":sheet_id,"dimension":dimension,"startIndex":start});
        if let Some(end) = end {
            dim["endIndex"] = end.into();
        }
        let (req, size) = if let Some(n) = a.get("size") {
            (
                json!({"updateDimensionProperties":{"range":dim,"properties":{"pixelSize":decimal(n)},"fields":"pixelSize"}}),
                format!(
                    "{}px",
                    decimal(n).map(|v| v.to_string()).unwrap_or("NaN".into())
                ),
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
                end.unwrap_or_default().saturating_sub(start),
                if i == 0 { "column(s)" } else { "row(s)" }
            ),
        )
    } else {
        let (requests, mask) = style(a, &grid, &opts)?;
        let mut line = format!("Formatted {range}\n  Sheet: {title}");
        if a.has("clear-format") {
            line.push_str("\n  Cleared existing formatting")
        }
        if !mask.is_empty() {
            line.push_str(&format!("\n  Applied: {}", mask.join(", ")))
        }
        if a.has("merge") {
            line.push_str("\n  Merged: yes")
        }
        (requests, line)
    };
    Spreadsheet.request(
        api,
        "POST",
        &format!("{path}:batchUpdate"),
        json!({"requests":requests}),
        action,
    )?;
    println!("{summary}");
    Ok(())
}
