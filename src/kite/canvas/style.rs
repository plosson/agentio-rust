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
        "weight" | "label-weight" => "300 400 500 600 700 800",
        "radius" | "font-size" | "label-size" | "border-width" | "line-width" | "icon-size" => {
            let (min, max) = match k {
                "radius" => (0, 96),
                "border-width" => (0, 16),
                "line-width" => (1, 12),
                "icon-size" => (12, 160),
                _ => (8, 96),
            };
            let n = numeric(s, &format!("--{k}"), f64::NEG_INFINITY)?;
            return if n.as_i64().is_some_and(|v| (min..=max).contains(&v)) {
                Ok(n)
            } else {
                Err(invalid(format!(
                    "Not a value for --{k}: {s}\nSuggestion: Give a whole number from {min} to {max}."
                )))
            };
        }
        _ => {
            if s == "transparent"
                || matches!(s, "1" | "2" | "3" | "4" | "5" | "6")
                || s.strip_prefix('#').is_some_and(|x| {
                    matches!(x.len(), 3 | 6 | 8) && x.bytes().all(|b| b.is_ascii_hexdigit())
                })
            {
                return Ok(json!(s));
            }
            return Err(invalid(format!(
                "Not a colour for --{k}: {s}\nSuggestion: Use a preset 1–6, a hex colour like #ff8800 (or #ff880080), or transparent."
            )));
        }
    };
    if choices.split_whitespace().any(|v| s == v) {
        if matches!(k, "weight" | "label-weight") {
            return numeric(s, &format!("--{k}"), f64::NEG_INFINITY);
        }
        Ok(json!(s))
    } else {
        Err(invalid(format!(
            "Not a value for --{k}: {s}\nSuggestion: Use one of {}.",
            choices.replace(' ', ", ")
        )))
    }
}
fn styles(a: &Args, theme: bool, mut out: Value) -> Result<Value> {
    if ["dashed", "dotted", "line"]
        .iter()
        .filter(|k| a.has(k))
        .count()
        > 1
    {
        return Err(invalid("Give one of --line, --dashed or --dotted"));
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
    let raw = a.get("from").map(read_text).transpose()?;
    if a.has("reset") {
        if a.flags.keys().any(|k| {
            !matches!(
                k.as_str(),
                "reset" | "profile" | "base-version" | "json" | "dry-run"
            )
        }) {
            return Err(invalid("--reset removes the theme; give it on its own"));
        }
        return Ok(Value::Null);
    }
    let mut t = json!({});
    if let Some(raw) = raw {
        t = nested_json_for_output(&raw).map_err(|_| invalid("The --from file is not JSON"))?;
        if !t.is_object() {
            return Err(invalid(
                r##"The --from file is not a theme
Suggestion: A theme is an object: {"background": "#f7f5ef", "node": {"font": "inter"}, ...}"##,
            ));
        }
    }
    t = styles(a, true, t)?;
    if t == json!({}) {
        return Err(invalid(
            "Nothing to change\nSuggestion: Give theme flags such as --background, --grid, --font or --edge-color, --from <file>, or --reset",
        ));
    }
    Ok(t)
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
            let mut asset = json!({"op":"addAsset","tempId":"icon","svg":read_text(f)?});
            if f != "-" {
                let name = Path::new(f)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or_default();
                asset["name"] = json!(if name.to_ascii_lowercase().ends_with(".svg") {
                    &name[..name.len() - 4]
                } else {
                    name
                })
            }
            ops.push(asset);
            json!({"name":"asset:icon"})
        }
        (Some(_), Some(_)) => return Err(invalid("Give --icon or --icon-svg, not both")),
        (Some(name), None) => {
            return Err(invalid(format!(
                "Not an icon: {name}\nSuggestion: Use lucide:<name>, such as lucide:server (see https://lucide.dev/icons), or asset:<id> for a custom SVG on the canvas."
            )));
        }
        (None, None) => {
            return Err(invalid(
                "Which icon?\nSuggestion: Give --icon lucide:<name> or --icon-svg <file> with --icon-position, --icon-size or --icon-color",
            ));
        }
    };
    for (k, f) in [
        ("icon-position", "position"),
        ("icon-color", "color"),
        ("icon-size", "size"),
    ] {
        if let Some(s) = a.get(k) {
            if f == "color" && text(&icon, "name").starts_with("asset:") {
                return Err(invalid(
                    "--icon-color is for Lucide icons\nSuggestion: A custom SVG keeps its own colours.",
                ));
            }
            icon[f] = read(k, s)?
        }
    }
    node["kite"]["icon"] = icon;
    Ok(())
}
