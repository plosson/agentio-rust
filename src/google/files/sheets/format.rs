use super::*;
fn number(raw: &str) -> Result<u32> {
    raw.parse::<u32>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| invalid(format!("Expected positive number: {raw}")))
}
fn cell(s: &str) -> Result<[Option<u32>; 2]> {
    if s.is_empty() {
        return Err(invalid("Empty cell reference"));
    }
    let mut col = 0u32;
    let mut n = 0;
    for b in s.bytes().take_while(u8::is_ascii_alphabetic) {
        col = col
            .checked_mul(26)
            .and_then(|v| v.checked_add((b.to_ascii_uppercase() - 64) as u32))
            .ok_or_else(|| invalid("Column out of range"))?;
        n += 1;
    }
    Ok([
        (col > 0).then_some(col),
        if n < s.len() {
            Some(number(&s[n..])?)
        } else {
            None
        },
    ])
}
fn color(s: &str) -> Result<Value> {
    let s = s.trim().trim_start_matches('#');
    if s.len() != 6 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid("Use #rrggbb for colors"));
    }
    let c = |i| u8::from_str_radix(&s[i..i + 2], 16).unwrap() as f64 / 255.;
    Ok(json!({"red":c(0),"green":c(2),"blue":c(4)}))
}
fn style(a: &Args, grid: &Value) -> Result<(Vec<Value>, Vec<String>)> {
    let mut requests = vec![];
    if a.has("clear-format") {
        requests.push(json!({"repeatCell":{"range":grid,"cell":{},"fields":"userEnteredFormat"}}))
    }
    let mut fmt = json!({});
    if let Some(c) = a.get("background") {
        fmt["backgroundColor"] = color(c)?
    }
    for (flag, k) in [
        ("align", "horizontalAlignment"),
        ("valign", "verticalAlignment"),
        ("wrap", "wrapStrategy"),
    ] {
        if let Some(s) = a.get(flag) {
            fmt[k] = s.to_ascii_uppercase().into()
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
        fmt["textFormat"]["fontSize"] = number(n)?.into()
    }
    if let Some(f) = a.get("font-family") {
        fmt["textFormat"]["fontFamily"] = f.into()
    }
    if let Some(c) = a.get("text-color") {
        fmt["textFormat"]["foregroundColor"] = color(c)?
    }
    if let Some(raw) = a.get("raw") {
        let v = parse(raw)?;
        for (k, val) in v
            .as_object()
            .ok_or_else(|| invalid("Expected CellFormat object"))?
        {
            fmt[k] = val.clone()
        }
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
    if let Some(style) = a.get("border") {
        if !matches!(style, "all" | "outer" | "none") {
            return Err(invalid("Invalid border style"));
        }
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
        mask.push("borders".into())
    }
    if a.has("merge") {
        requests.push(json!({"mergeCells":{"range":grid,"mergeType":"MERGE_ALL"}}))
    }
    if requests.is_empty() {
        return Err(invalid("No formatting options provided"));
    }
    Ok((requests, mask))
}
pub(super) fn apply(ctx: &Context, api: &Client, path: &str, range: &str) -> Result<()> {
    let a = ctx.args;
    let meta = api.get(&format!("{path}?fields=sheets.properties"))?;
    let (title, refs) = if let Some((name, refs)) = range.rsplit_once('!') {
        (Some(name.trim_matches('\'').replace("''", "'")), refs)
    } else if !range.contains(':') && cell(range).is_err() {
        (Some(range.into()), "")
    } else {
        (None, range)
    };
    let p = items(&meta, "sheets")
        .iter()
        .map(|s| &s["properties"])
        .find(|p| title.as_ref().is_none_or(|t| text(p, "title") == t))
        .ok_or_else(|| Error("NOT_FOUND", "Sheet not found".into()))?;
    let mut grid = json!({"sheetId":p["sheetId"]});
    let mut dims = vec![];
    if !refs.is_empty() {
        let (from, to) = refs.split_once(':').unwrap_or((refs, refs));
        let start = cell(from)?;
        let end = cell(to)?;
        for (i, axis) in ["Column", "Row"].iter().enumerate() {
            if let Some(x) = start[i] {
                grid[format!("start{axis}Index")] = (x - 1).into()
            }
            if let Some(y) = end[i] {
                grid[format!("end{axis}Index")] = y.into()
            }
            if let (Some(x), Some(y)) = (start[i], end[i]) {
                if y < x {
                    return Err(invalid("Range ends before it starts"));
                }
                dims.push((i, x - 1, y))
            }
        }
    }
    let title = text(p, "title");
    let (requests, summary) = if ctx.op() == "resize" {
        if dims.len() != 1 || grid.as_object().unwrap().len() != 3 || a.has("size") == a.has("auto")
        {
            return Err(invalid(
                "Specify rows or columns and either --size or --auto",
            ));
        }
        let (i, start, end) = dims[0];
        let dimension = ["COLUMNS", "ROWS"][i];
        let dim =
            json!({"sheetId":p["sheetId"],"dimension":dimension,"startIndex":start,"endIndex":end});
        let (req, size) = if let Some(n) = a.get("size") {
            (
                json!({"updateDimensionProperties":{"range":dim,"properties":{"pixelSize":number(n)?},"fields":"pixelSize"}}),
                format!("{n}px"),
            )
        } else {
            (
                json!({"autoResizeDimensions":{"dimensions":dim}}),
                "auto".into(),
            )
        };
        (
            vec![req],
            format!(
                "Resized {} {} in {range}\n  Sheet: {title}\n  Size: {size}",
                end - start,
                dimension.to_lowercase()
            ),
        )
    } else {
        let (requests, mask) = style(a, &grid)?;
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
    api.call(
        "POST",
        &format!("{path}:batchUpdate"),
        json!({"requests":requests}),
    )?;
    println!("{summary}");
    Ok(())
}
