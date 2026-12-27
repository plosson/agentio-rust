use super::*;
use std::path::Path;
mod style;
fn read_text(file: &str) -> Result<String> {
    let failed = || invalid(format!("Cannot read {file}"));
    if file == "-" {
        // Bun uses Response.text() for stdin and readFile('utf8') for files.
        let bytes = stdin_bytes().map_err(|_| failed())?;
        return Ok(services::fetch_text(&bytes).into_owned());
    }
    paths::input_file(Path::new(file)).map_err(|_| failed())
}
pub(super) fn content(a: &Args) -> Result<Value> {
    let Some(file) = a.pos.first() else {
        return Ok(json!(r#"{"nodes":[],"edges":[]}"#));
    };
    let text = read_text(file)?;
    parse_canvas(&text, file)?;
    Ok(Value::String(text))
}
fn parse_canvas(text: &str, file: &str) -> Result<Value> {
    let bad = |reason: &str| {
        invalid(format!(
            "{file} is not {reason}\nSuggestion: A canvas is JSON Canvas 1.0: {{\"nodes\": [...], \"edges\": [...]}}"
        ))
    };
    let data: Value = json_for_output(text).map_err(|_| bad("JSON"))?;
    if !data.is_object()
        || ["nodes", "edges"]
            .iter()
            .any(|k| data.get(k).is_some_and(|x| !x.is_array()))
    {
        return Err(bad("a canvas"));
    }
    Ok(data)
}
pub(super) fn numeric(s: &str, what: &str, min: f64) -> Result<Value> {
    let n = numeric_option(s)
        .filter(|n| n.is_finite() && *n >= min)
        .ok_or_else(|| {
            let hint = if min.is_finite() {
                format!("Give a number of {min} or more.")
            } else {
                "Give a number, like 120 or -40.".into()
            };
            invalid(format!("Not a number for {what}: {s}\nSuggestion: {hint}"))
        })?;
    Ok(if n.fract() == 0. && n.abs() <= 9007199254740991. {
        json!(n as i64)
    } else {
        json!(n)
    })
}
fn side(s: &str, flag: &str) -> Result<Value> {
    if !matches!(s, "left" | "right" | "top" | "bottom") {
        return Err(invalid(format!(
            "Not a side for {flag}: {s}\nSuggestion: Use one of top, right, bottom, left."
        )));
    }
    Ok(json!(s))
}
fn batch(a: &Args) -> Result<Value> {
    let (source, raw) = match (a.get("ops"), a.pos.get(1)) {
        (Some(text), None) => ("--ops", text.to_owned()),
        (None, Some(file)) => (file.as_str(), read_text(file)?),
        _ => {
            return Err(invalid(
                "Give the operations as a file or with --ops, not both or neither",
            ));
        }
    };
    let example = r#"[{"op":"move","id":"n1","x":0,"y":0}]"#;
    let data: Value = json_for_output(&raw).map_err(|_| {
        invalid(format!(
            "{source} is not JSON\nSuggestion: Give a list of operations, like {example}"
        ))
    })?;
    let embedded = data
        .get("baseVersion")
        .map(|_| number(&js_field(&data, "baseVersion")))
        .transpose()?;
    let ops = data.as_array().or_else(|| data["ops"].as_array())
        .filter(|ops| !ops.is_empty() && ops.iter().all(|v| v["op"].is_string()))
        .ok_or_else(|| {
            invalid(format!("{source} has no operations\nSuggestion: Give a list of operations, each with an \"op\", like {example}"))
        })?;
    let version = a.get("base-version").map(number).transpose()?.or(embedded)
        .ok_or_else(|| {
            invalid(format!("A batch needs the version it was planned against\nSuggestion: Pass --base-version, the version outline or get showed (agentio kite canvas outline {})", a.pos[0]))
        })?;
    Ok(json!({"baseVersion":version,"ops":ops}))
}
pub(super) fn prepare_ops(a: &Args, op: &str) -> Result<Value> {
    if op == "ops" {
        return batch(a);
    }
    Ok(json!({"ops":ops(a,op)?}))
}
fn ops(a: &Args, op: &str) -> Result<Vec<Value>> {
    let mut list = vec![];
    let mut obj = json!({"op":op});
    match op {
        "delete" => {
            a.arg(1)?;
            return Ok(a.pos[1..]
                .iter()
                .map(|s| json!({"op":"delete","id":s}))
                .collect());
        }
        "disconnect" => obj["id"] = json!(a.arg(1)?),
        "move" | "resize" => {
            obj["id"] = json!(a.arg(1)?);
            if op == "move" {
                obj["x"] = numeric(a.arg(2)?, "x", f64::NEG_INFINITY)?;
                obj["y"] = numeric(a.arg(3)?, "y", f64::NEG_INFINITY)?
            } else {
                obj["width"] = numeric(a.arg(2)?, "width", 1.)?;
                obj["height"] = numeric(a.arg(3)?, "height", 1.)?
            }
        }
        "theme" => obj["set"] = style::theme(a)?,
        "add" => {
            let keys = ["text", "group", "link", "doc"]
                .into_iter()
                .filter(|k| a.has(k))
                .collect::<Vec<_>>();
            let [kind] = keys.as_slice() else {
                return Err(invalid("Give one of --text, --link, --doc or --group"));
            };
            let s = a.get(kind).unwrap();
            let mut node = match *kind {
                "text" => json!({"type":"text","text":s}),
                "group" => json!({"type":"group","label":s}),
                "link" => json!({"type":"link","url":s}),
                _ => json!({}),
            };
            if let Some(view) = a.get("view")
                && !matches!(view, "card" | "preview")
            {
                return Err(invalid(format!(
                    "Not a view: {view}\nSuggestion: Use card or preview."
                )));
            }
            if let Some(s) = a.get("at") {
                let mut parts = s.split(',');
                let x = parts.next().unwrap();
                let y = parts
                    .next()
                    .filter(|_| parts.next().is_none())
                    .ok_or_else(|| {
                        invalid(format!(
                            "Not a position: {s}\nSuggestion: Give x,y, like --at 120,-40"
                        ))
                    })?;
                node["x"] = numeric(x, "--at x", f64::NEG_INFINITY)?;
                node["y"] = numeric(y, "--at y", f64::NEG_INFINITY)?;
            }
            for k in ["width", "height"] {
                if let Some(s) = a.get(k) {
                    node[k] = numeric(s, &format!("--{k}"), 1.)?
                }
            }
            if let Some(s) = a.get("color") {
                node["color"] = json!(s)
            }
            style::decorate(a, &mut node, &mut list)?;
            obj["node"] = node;
            obj["tempId"] = json!("new");
            if let Some(s) = a.get("in") {
                obj["in"] = json!(s)
            }
            if let Some(s) = a.get("near") {
                obj["near"] = json!(s);
                obj["side"] = side(a.get("side").unwrap_or("right"), "--side")?
            }
        }
        "update" | "connect" => {
            let mut set = json!({});
            for (k, f) in [
                ("text", "text"),
                ("label", "label"),
                ("color", "color"),
                ("link", "url"),
                ("from-side", "fromSide"),
                ("to-side", "toSide"),
            ] {
                if let Some(s) = a.get(k) {
                    set[f] = if k.ends_with("side") {
                        side(s, &format!("--{k}"))?
                    } else {
                        json!(s)
                    }
                }
            }
            if let Some(s) = a.get("arrow") {
                if !matches!(s, "start" | "end" | "both" | "none") {
                    return Err(invalid(format!(
                        "Not a value for --arrow: {s}\nSuggestion: Use one of end, start, both, none."
                    )));
                }
                for (end, f) in [("start", "fromEnd"), ("end", "toEnd")] {
                    set[f] = json!(if s == end || s == "both" {
                        "arrow"
                    } else {
                        "none"
                    })
                }
            }
            style::decorate(a, &mut set, &mut list)?;
            if op == "connect" {
                obj = set;
                obj["op"] = json!("connect");
                obj["tempId"] = json!("edge");
                obj["from"] = json!(a.arg(1)?);
                obj["to"] = json!(a.arg(2)?)
            } else {
                let mut unset = vec![];
                for k in a.flags.get("unset").into_iter().flatten() {
                    if k == "style" {
                        set["kite"]["style"] = Value::Null;
                    } else if k == "icon" {
                        if set["kite"].get("icon").is_none() {
                            set["kite"]["icon"] = Value::Null;
                        }
                    } else if let Some(key) = k.strip_prefix("style.") {
                        if key.is_empty() || !key.bytes().all(|b| b.is_ascii_alphabetic()) {
                            return Err(invalid(format!("Not a style key: {key}")));
                        }
                        if !set["kite"].get("style").is_some_and(Value::is_null)
                            && set["kite"]["style"].get(key).is_none()
                        {
                            set["kite"]["style"][key] = Value::Null
                        }
                    } else {
                        unset.push(k)
                    }
                }
                if !unset.is_empty() {
                    obj["unset"] = json!(unset)
                } else if set == json!({}) {
                    return Err(invalid(
                        "Nothing to change\nSuggestion: Give --text, --link, --label, --color, --from-side, --to-side, a style or icon flag, or --unset",
                    ));
                }
                obj["id"] = json!(a.arg(1)?);
                obj["set"] = set
            }
        }
        _ => return Err(invalid("Unknown canvas operation")),
    }
    list.push(obj);
    Ok(list)
}
pub(super) fn execute(api: &Api, a: &Args, op: &str) -> Result<Value> {
    if op == "create" {
        let mut b = description(a)?;
        b["type"] = json!("canvas");
        b["content"] = a.prepared.clone();
        return doc(&api.call("POST", DOC, b)?);
    }
    if op == "image" {
        return image(api, a);
    }
    let id = api.id(a.arg(0)?)?;
    let path = format!("{DOC}/{id}");
    let p = format!("{path}/canvas");
    let base = a
        .get("base-version")
        .map(number)
        .transpose()?
        .or_else(|| a.prepared["baseVersion"].as_u64());
    match op {
        "outline" => {
            let mut q = vec![];
            if let Some(f) = a.get("frame") {
                q.push(("frame", f.into()))
            }
            if let Some(n) = a.get("depth") {
                q.push(("depth", n.to_owned()))
            }
            let mut v = api.get(&query(&format!("{p}/outline"), &q))?;
            v.as_object_mut()
                .ok_or_else(|| config("Invalid outline"))?
                .shift_remove("docId");
            let mut result = json!({"id":id});
            result
                .as_object_mut()
                .unwrap()
                .append(v.as_object_mut().unwrap());
            Ok(result)
        }
        "get" | "versions get" | "restore" => {
            let (mut data, mut meta) = if op == "get" {
                let strict = if a.has("strict") {
                    "?format=jsoncanvas-strict"
                } else {
                    ""
                };
                let response = api.checked("GET", &format!("{p}{strict}"), Value::Null)?;
                let headers = response.headers;
                let mut v = response.data;
                let version = if v["kite"]["version"].is_number() {
                    v["kite"]["version"].clone()
                } else {
                    header_number(
                        headers
                            .get("x-artifact-version")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or(""),
                    )
                };
                let mut own = pick(&v["kite"], "theme assets");
                own.as_object_mut().unwrap().retain(|_, v| v.is_object());
                // Kite spreads document fields over the requested id and
                // header version. Both fields stay out of exported files.
                let mut meta = json!({"id":id,"version":version});
                let fields = v.as_object_mut().ok_or_else(|| config("Invalid canvas"))?;
                for key in ["id", "version"] {
                    if let Some(value) = fields.shift_remove(key) {
                        meta[key] = value;
                    }
                }
                fields.shift_remove("kite");
                if own != json!({}) {
                    v["kite"] = own
                }
                let mut data = json!({"nodes":[],"edges":[]});
                data.as_object_mut()
                    .unwrap()
                    .append(v.as_object_mut().unwrap());
                (data, meta)
            } else {
                let n = number(a.arg(1)?)?;
                let v = api.version(&id, n)?;
                let id = js_field(&v, "id");
                let n = js_field(&v, "version");
                if v["type"] != "canvas" {
                    let hint = if op == "restore" {
                        "Only a canvas version can be restored here.".into()
                    } else {
                        format!("Read it with: agentio kite versions get {id} {n}")
                    };
                    return Err(invalid(format!(
                        "Version {n} of {id} is {}, not a canvas\nSuggestion: {hint}",
                        js_field(&v, "type")
                    )));
                }
                if op == "restore" {
                    // replaceContent validates the ID returned by version history.
                    let target = match v.get("id") {
                        Some(Value::String(raw)) => super::id(raw)?,
                        missing @ (None | Some(Value::Null)) => return Err(js_missing_object(missing, "input.trim")),
                        _ => return Err(Error("UNKNOWN_ERROR", "input.trim is not a function. (In 'input.trim()', 'input.trim' is undefined)".into())),
                    };
                    let mut body = json!({"type":"canvas","content":v["content"]});
                    if let Some(version) = base {
                        body["baseVersion"] = version.into();
                    } else {
                        fields(&mut body, &v, "currentVersion:baseVersion");
                    }
                    let version = js_field(&body, "baseVersion");
                    let restored = api.call("PUT", &format!("{DOC}/{target}"), body).map_err(|err| {
                        let message = err.1.to_ascii_lowercase();
                        if message.contains("changed this document") || message.contains("version_conflict") {
                            Error(
                                "API_ERROR",
                                format!(
                                    "The canvas {id} changed since version {version}\nSuggestion: Nothing was changed. Run it again: agentio kite canvas restore {id} {n}"
                                ),
                            )
                        } else {
                            err
                        }
                    })?;
                    let mut d = doc(&restored)?;
                    fields(&mut d, &v, "version:restoredFrom");
                    return Ok(d);
                }
                let mut old = parse_canvas(text(&v, "content"), &format!("Version {n}"))?;
                let mut data = json!({"nodes":[],"edges":[]});
                for key in ["nodes", "edges"] {
                    if let Some(value) = old.get_mut(key) {
                        data[key] = value.take();
                    }
                }
                let meta = pick(
                    &v,
                    "id version title currentVersion isCurrent:current updatedAt:created",
                );
                (data, meta)
            };
            if let Some(f) = a.get("out") {
                let path = paths::resolve(f)?;
                std::fs::write(&path, format!("{}\n", js_json(&data, true)))
                    .map_err(|_| invalid(format!("Cannot write {f}")))?;
                meta = pick(&meta, "id version currentVersion");
                meta["file"] = json!(path)
            } else {
                meta.as_object_mut()
                    .unwrap()
                    .append(data.as_object_mut().unwrap());
            }
            Ok(meta)
        }
        _ => {
            let mut ops = a.prepared["ops"]
                .as_array()
                .cloned()
                .ok_or_else(|| config("Missing canvas operations"))?;
            if op == "add"
                && let Some(link) = a.get("doc")
            {
                let doc = api.get(&reference(link)?)?;
                require_record(&doc, "raw.id")?;
                let view = a.get("view").unwrap_or("card");
                let add = ops
                    .last_mut()
                    .ok_or_else(|| config("Missing canvas add operation"))?;
                let node = &mut add["node"];
                node["type"] = json!("link");
                node["url"] = doc["url"].clone();
                node["kite"]["kind"] = json!("kite");
                node["kite"]["ref"] = doc["id"].clone();
                node["kite"]["view"] = json!(view);
                let (w, h) = if view == "card" {
                    (320, 110)
                } else {
                    (420, 360)
                };
                if node["width"].is_null() {
                    node["width"] = json!(w)
                }
                if node["height"].is_null() {
                    node["height"] = json!(h)
                }
            }
            let mut body = json!({});
            if let Some(version) = base {
                body["baseVersion"] = version.into();
            } else {
                let outline = api.get(&format!("{p}/outline?depth=1"))?;
                fields(&mut body, &outline, "version:baseVersion");
            }
            let op_count = ops.len();
            body["ops"] = Value::Array(ops);
            if a.has("dry-run") {
                body["dryRun"] = json!(true)
            }
            let v = api.call("POST", &format!("{p}/ops"), body)?;
            require_record(&v, "d.version")?;
            let mut result = json!({"id":id});
            fields(&mut result, &v, "version");
            result["ids"] = v
                .get("ids")
                .filter(|v| !v.is_null())
                .cloned()
                .unwrap_or(json!({}));
            result["touched"] = v
                .get("touched")
                .filter(|v| !v.is_null())
                .cloned()
                .unwrap_or(json!([]));
            result["dryRun"] = a.has("dry-run").into();
            if !a.has("json") && a.has("dry-run") {
                result["operationCount"] = op_count.into()
            }
            Ok(result)
        }
    }
}
fn image_name(header: &str, fallback: String) -> String {
    let lower = header.to_ascii_lowercase();
    let parameters = |key: &'static str| {
        lower.match_indices(key).filter_map(move |(offset, _)| {
            header[offset + key.len()..]
                .trim_start_matches(js_space)
                .strip_prefix('=')
                .map(|s| s.trim_start_matches(js_space))
        })
    };
    // Match the first complete UTF-8 parameter. A malformed percent
    // escape in that match falls back to the quoted name.
    let extended = parameters("filename*").find_map(|v| {
        if !v.get(..7)?.eq_ignore_ascii_case("UTF-8''") {
            return None;
        }
        let value = v[7..].split(';').next()?;
        (!value.is_empty()).then(|| value.trim_matches(js_space))
    });
    let encoded = extended.and_then(|value| {
        if value.split('%').skip(1).any(|s| {
            !s.get(..2)
                .is_some_and(|hex| hex.bytes().all(|c| c.is_ascii_hexdigit()))
        }) {
            return None;
        }
        percent_encoding::percent_decode_str(value)
            .decode_utf8()
            .ok()
    });
    let quoted =
        parameters("filename").find_map(|s| s.strip_prefix('"')?.split_once('"').map(|x| x.0));
    let safe = encoded
        .as_deref()
        .or(quoted)
        .unwrap_or_default()
        .split(|c: char| js_space(c) || c.is_ascii_control() || r#"/\:*?"<>|"#.contains(c))
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if safe.trim_matches('.').is_empty() {
        fallback
    } else {
        safe
    }
}

fn header_number(v: &str) -> Value {
    if v.trim_matches(js_space).is_empty() {
        json!(0)
    } else {
        numeric(v, "header", f64::NEG_INFINITY).unwrap_or(Value::Null)
    }
}

fn image(api: &Api, a: &Args) -> Result<Value> {
    let mut file = paths::resolve(a.get("out").unwrap_or("."))?;
    let directory = file.is_dir();
    let format = a.get("format").unwrap_or("png");
    let mime = if format == "svg" {
        "image/svg+xml"
    } else {
        "image/png"
    };
    let mut q = vec![("format", format.into())];
    for k in ["version", "node", "scale", "padding"] {
        if let Some(v) = a.get(k) {
            let value = match k {
                "version" => number(v)?.to_string(),
                "scale" => numeric(v, "--scale", 1.)?.to_string(),
                "padding" => numeric(v, "--padding", 0.)?.to_string(),
                _ => v.to_owned(),
            };
            q.push((k, value))
        }
    }
    let id = api.id(a.arg(0)?)?;
    let p = format!("{DOC}/{id}/canvas");
    let unsupported = || {
        Error(
            "API_ERROR",
            format!(
                "Kite at {} cannot draw canvases as images yet\nSuggestion: Canvas images need Kite 1.6.0 or later. Ask whoever runs it to update.",
                api.base
            ),
        )
    };
    if a.has("transparent") {
        q.push(("background", "transparent".into()))
    }
    let mut res = api.send(
        "GET",
        &query(&format!("{p}/image"), &q),
        Value::Null,
        &format!("{mime}, application/json"),
    )?;
    if !res.status().is_success() {
        let reply = api.response(&mut res)?;
        return Err(if reply.missing_route() {
            unsupported()
        } else {
            api.error(&reply)
        });
    }
    // Finish the response before checking its type or opening the output.
    // The shared spool spills large canvases to disk after the first MiB.
    let staged = crate::attachment::stage_download(res.body_mut().as_reader()).map_err(|_| {
        Error(
            "NETWORK_ERROR",
            format!(
                "Kite at {} stopped before the whole file arrived\nSuggestion: Try again",
                api.base
            ),
        )
    })?;
    let header = |k: &str| {
        res.headers()
            .get(k)
            .and_then(|h| h.to_str().ok())
            .unwrap_or("")
    };
    if !header("content-type")
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .eq_ignore_ascii_case(mime)
    {
        return Err(unsupported());
    }
    let version = header_number(header("x-artifact-version"));
    let mut coords = header("x-canvas-origin").split(',').map(header_number);
    let origin =
        json!({"x":coords.next().unwrap_or(json!(0)),"y":coords.next().unwrap_or(json!(0))});
    let bytes = if directory {
        file.push(image_name(
            header("content-disposition"),
            format!("{id}.{format}"),
        ));
        // The server chose this name. Replace a directory entry without
        // following a pre-existing link to an unrelated local file.
        crate::attachment::save_in_existing_dir(&file, staged)
    } else {
        crate::attachment::write_staged(&file, staged)
    }
    .map_err(|_| invalid(format!("Cannot write {}", file.display())))?;
    Ok(json!({"id":id,"version":version,"format":format,"file":file,"origin":origin,"bytes":bytes}))
}

pub(super) fn image_format(a: &Args) -> Result<String> {
    let path = a.get("out").unwrap_or("");
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .filter(|s| matches!(s.as_str(), "png" | "svg"));
    let Some(format) = a.get("format") else {
        return Ok(ext.unwrap_or_else(|| "png".into()));
    };
    if !matches!(format, "png" | "svg") {
        return Err(invalid(format!(
            "Not an image format: {format}\nSuggestion: Use png or svg."
        )));
    }
    if ext.is_some_and(|e| e != format) {
        return Err(invalid(format!(
            "--format {format} does not match {path}\nSuggestion: Name the file .{format}, or leave out --format."
        )));
    }
    Ok(format.into())
}
