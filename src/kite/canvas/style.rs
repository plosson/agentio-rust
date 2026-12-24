use super::*;
fn read(k: &str, s: &str) -> Result<Value> {
    let choices = match k {
        "font" | "label-font" => "sans inter grotesk serif mono hand",
        "line" | "border-style" => "solid dashed dotted",
        "shadow" => "none sm md lg",
        "curve" => "bezier straight step",
        "grid" => "dots lines cross none",
        "align" => "left center right",
        "valign" => "top middle bottom",
        "icon-position" => "left top",
        "weight" | "label-weight" | "radius" | "font-size" | "label-size" | "border-width"
        | "line-width" | "icon-size" => {
            let n = s
                .parse::<u64>()
                .map_err(|_| invalid(format!("Invalid --{k}")))?;
            let ok = match k {
                "weight" | "label-weight" => (300..=800).contains(&n) && n % 100 == 0,
                "radius" => n <= 96,
                "border-width" => n <= 16,
                "line-width" => (1..=12).contains(&n),
                "icon-size" => (12..=160).contains(&n),
                _ => (8..=96).contains(&n),
            };
            return if ok {
                Ok(json!(n))
            } else {
                Err(invalid(format!("Invalid --{k}")))
            };
        }
        _ => {
            if s == "transparent"
                || matches!(s, "1" | "2" | "3" | "4" | "5" | "6")
                || s.strip_prefix('#').is_some_and(|x| {
                    matches!(x.len(), 6 | 8) && x.bytes().all(|b| b.is_ascii_hexdigit())
                })
            {
                return Ok(json!(s));
            }
            return Err(invalid(format!("Invalid color for --{k}")));
        }
    };
    if choices.split_whitespace().any(|v| s == v) {
        Ok(json!(s))
    } else {
        Err(invalid(format!("Invalid --{k}")))
    }
}
fn styles(a: &Args, theme: bool, mut out: Value) -> Result<Value> {
    if ["dashed", "dotted", "line"]
        .iter()
        .filter(|k| a.has(k))
        .count()
        > 1
    {
        return Err(invalid("Conflicting line styles"));
    }
    for (group, flags) in [
        (
            "node",
            "fill:fill border:borderColor border-width:borderWidth border-style:borderStyle radius:radius shadow:shadow text-color:textColor font:font font-size:fontSize weight:fontWeight align:textAlign valign:verticalAlign",
        ),
        (
            "group",
            "label-color:labelColor label-font:labelFont label-size:labelSize label-weight:labelWeight label-background:labelBackground group-fill:fill group-border:borderColor",
        ),
        (
            "edge",
            "line-width:width line:line curve:curve edge-color:color dashed:line dotted:line",
        ),
        ("", "background:background grid:grid grid-color:gridColor"),
    ] {
        for entry in flags.split_whitespace() {
            let (k, f) = entry.split_once(':').unwrap();
            if let Some(s) = a.get(k) {
                let v = if matches!(k, "dashed" | "dotted") {
                    json!(k)
                } else {
                    read(k, s)?
                };
                if theme && !group.is_empty() {
                    if !out[group].is_object() {
                        out[group] = json!({})
                    }
                    out[group][f] = v
                } else {
                    out[f] = v
                }
            }
        }
    }
    Ok(out)
}
pub(super) fn theme(a: &Args) -> Result<Value> {
    let mut t = json!({});
    if let Some(f) = a.get("from") {
        t = parse(&services::input(f)?)?;
        if !t.is_object() {
            return Err(invalid("Invalid theme"));
        }
    }
    t = styles(a, true, t)?;
    match (a.has("reset"), t == json!({})) {
        (true, true) => Ok(Value::Null),
        (false, false) => Ok(t),
        _ => Err(invalid("Supply a theme or --reset")),
    }
}
pub(super) fn decorate(a: &Args, node: &mut Value, ops: &mut Vec<Value>) -> Result<()> {
    let st = styles(a, false, json!({}))?;
    if st != json!({}) {
        node["kite"]["style"] = st
    }
    if !a.flags.keys().any(|k| k.starts_with("icon")) {
        return Ok(());
    }
    let mut icon = match (a.get("icon"), a.get("icon-svg")) {
        (Some(s), None)
            if s.split_once(':').is_some_and(|(k, n)| {
                matches!(k, "asset" | "lucide")
                    && !n.is_empty()
                    && n.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
            }) =>
        {
            json!({"name":s})
        }
        (None, Some(f)) => {
            let mut asset = json!({"op":"addAsset","tempId":"icon","svg":services::input(f)?});
            if f != "-" {
                asset["name"] = json!(Path::new(f).file_stem().and_then(|n| n.to_str()))
            }
            ops.push(asset);
            json!({"name":"asset:icon"})
        }
        _ => return Err(invalid("Supply one valid --icon or --icon-svg")),
    };
    for (k, f) in [
        ("icon-position", "position"),
        ("icon-color", "color"),
        ("icon-size", "size"),
    ] {
        if let Some(s) = a.get(k) {
            if f == "color" && text(&icon, "name").starts_with("asset:") {
                return Err(invalid("--icon-color is for Lucide icons"));
            }
            icon[f] = read(k, s)?
        }
    }
    node["kite"]["icon"] = icon;
    Ok(())
}
