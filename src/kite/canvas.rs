use super::*;
use std::path::Path;
mod style;
fn parse(s: &str) -> Result<Value> {
    serde_json::from_str(s).map_err(|_| invalid("Invalid JSON"))
}
fn numeric(s: &str, min: f64, max: f64) -> Result<Value> {
    let n = s
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|n| n.is_finite() && *n >= min && *n <= max)
        .ok_or_else(|| invalid(format!("Invalid number: {s}")))?;
    Ok(if let Ok(i) = s.parse::<i64>() {
        json!(i)
    } else {
        json!(n)
    })
}
fn coord(s: &str) -> Result<Value> {
    numeric(s, f64::MIN, f64::MAX)
}
fn side(s: &str) -> Result<Value> {
    if !matches!(s, "left" | "right" | "top" | "bottom") {
        return Err(invalid("Invalid side"));
    }
    Ok(json!(s))
}
fn ops(api: &Api, a: &Args, op: &str, base: &mut Option<u64>) -> Result<Vec<Value>> {
    let mut list = vec![];
    let mut obj = json!({"op":op});
    match op {
        "ops" => {
            let v = match (a.get("ops"), a.pos.get(1)) {
                (Some(s), None) => parse(s)?,
                (None, Some(f)) => parse(&services::input(f)?)?,
                _ => return Err(invalid("Provide operations as a file or --ops")),
            };
            if base.is_none() {
                *base = v["baseVersion"].as_u64().filter(|n| *n > 0)
            }
            if base.is_none() {
                return Err(invalid("A batch needs the version it was planned against"));
            }
            return v
                .as_array()
                .or_else(|| v["ops"].as_array())
                .filter(|ops| !ops.is_empty() && ops.iter().all(|o| o["op"].is_string()))
                .cloned()
                .ok_or_else(|| invalid("Invalid operations"));
        }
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
                obj["x"] = coord(a.arg(2)?)?;
                obj["y"] = coord(a.arg(3)?)?
            } else {
                obj["width"] = numeric(a.arg(2)?, 1., f64::MAX)?;
                obj["height"] = numeric(a.arg(3)?, 1., f64::MAX)?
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
                _ => {
                    let view = a.get("view").unwrap_or("card");
                    if !matches!(view, "card" | "preview") {
                        return Err(invalid("Invalid view"));
                    }
                    let d = api.get(&reference(s)?)?;
                    let (w, h) = if view == "card" {
                        (320, 110)
                    } else {
                        (420, 360)
                    };
                    json!({"type":"link","url":d["url"],"width":w,"height":h,"kite":{"kind":"kite","ref":d["id"],"view":view}})
                }
            };
            if let Some(s) = a.get("at") {
                let (x, y) = s.split_once(',').ok_or_else(|| invalid("Expected x,y"))?;
                node["x"] = coord(x)?;
                node["y"] = coord(y)?
            }
            for k in ["width", "height"] {
                if let Some(s) = a.get(k) {
                    node[k] = numeric(s, 1., f64::MAX)?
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
                obj["side"] = side(a.get("side").unwrap_or("right"))?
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
                        side(s)?
                    } else {
                        json!(s)
                    }
                }
            }
            if let Some(s) = a.get("arrow") {
                if !matches!(s, "start" | "end" | "both" | "none") {
                    return Err(invalid("Invalid arrow"));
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
                    if matches!(k.as_str(), "icon" | "style") {
                        set["kite"][k] = Value::Null
                    } else if let Some(key) = k.strip_prefix("style.") {
                        if set["kite"]["style"].get(key).is_none() {
                            set["kite"]["style"][key] = Value::Null
                        }
                    } else {
                        unset.push(k)
                    }
                }
                if !unset.is_empty() {
                    obj["unset"] = json!(unset)
                } else if set == json!({}) {
                    return Err(invalid("Nothing to change"));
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
        let content = if let Some(f) = a.pos.first() {
            services::input(f)?
        } else {
            json!({"nodes":[],"edges":[]}).to_string()
        };
        let v = parse(&content)?;
        if !v.is_object()
            || ["nodes", "edges"]
                .iter()
                .any(|k| v.get(k).is_some_and(|x| !x.is_array()))
        {
            return Err(invalid("Invalid JSON Canvas document"));
        }
        b["type"] = json!("canvas");
        b["content"] = json!(content);
        return Ok(doc(&api.call("POST", DOC, b)?));
    }
    let id = api.id(a.arg(0)?)?;
    let path = format!("{DOC}/{id}");
    let p = format!("{path}/canvas");
    let mut base = a.get("base-version").map(number).transpose()?;
    match op {
        "image" => image(api, a, &id, &p),
        "outline" => {
            let mut q = vec![];
            if let Some(f) = a.get("frame") {
                q.push(("frame", f.into()))
            }
            if let Some(n) = a.get("depth") {
                q.push(("depth", number(n)?.to_string()))
            }
            let mut v = api.get(&query(&format!("{p}/outline"), &q))?;
            v.as_object_mut()
                .ok_or_else(|| config("Invalid outline"))?
                .remove("docId");
            v["id"] = json!(id);
            Ok(v)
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
                let version = v["kite"]["version"]
                    .as_u64()
                    .or_else(|| {
                        headers
                            .get("x-artifact-version")?
                            .to_str()
                            .ok()?
                            .parse()
                            .ok()
                    })
                    .ok_or_else(|| config("Missing canvas version"))?;
                let own = pick(&v["kite"], "theme assets");
                v.as_object_mut()
                    .ok_or_else(|| config("Invalid canvas"))?
                    .remove("kite");
                if own != json!({}) {
                    v["kite"] = own
                }
                (v, json!({"id":id,"version":version}))
            } else {
                let n = number(a.arg(1)?)?;
                let v = api.get(&format!("{path}/versions/{n}?record=false"))?;
                if v["type"] != "canvas" {
                    return Err(invalid("This version is not a canvas"));
                }
                if op == "restore" {
                    let version = base
                        .or(v["currentVersion"].as_u64())
                        .ok_or_else(|| config("Missing current version"))?;
                    let mut d = doc(&api.call(
                        "PUT",
                        &path,
                        json!({"baseVersion":version,"type":"canvas","content":v["content"]}),
                    )?);
                    d["restoredFrom"] = json!(n);
                    return Ok(d);
                }
                (
                    pick(&parse(text(&v, "content"))?, "nodes edges"),
                    json!({"id":id,"version":n,"title":v["title"],"currentVersion":v["currentVersion"],"current":v["isCurrent"],"created":v["updatedAt"]}),
                )
            };
            for k in ["nodes", "edges"] {
                if data[k].is_null() {
                    data[k] = json!([])
                }
            }
            if let Some(f) = a.get("out") {
                std::fs::write(f, format!("{data:#}\n"))?;
                meta = pick(&meta, "id version currentVersion");
                meta["file"] = json!(std::path::absolute(f)?)
            } else {
                data.as_object_mut()
                    .unwrap()
                    .extend(meta.as_object().unwrap().clone());
                meta = data
            }
            Ok(meta)
        }
        _ => {
            let ops = ops(api, a, op, &mut base)?;
            let version = match base {
                Some(n) => n,
                None => api.get(&format!("{p}/outline?depth=1"))?["version"]
                    .as_u64()
                    .ok_or_else(|| config("Missing canvas version"))?,
            };
            let mut body = json!({"baseVersion":version,"ops":ops});
            if a.has("dry-run") {
                body["dryRun"] = json!(true)
            }
            let v = api.call("POST", &format!("{p}/ops"), body)?;
            let mut result = json!({"id":id,"version":v["version"],"ids":v.get("ids").cloned().unwrap_or(json!({})),"touched":v.get("touched").cloned().unwrap_or(json!([])),"dryRun":a.has("dry-run")});
            if !a.has("json") && a.has("dry-run") {
                result["operationCount"] = ops.len().into()
            }
            Ok(result)
        }
    }
}
fn image(api: &Api, a: &Args, id: &str, p: &str) -> Result<Value> {
    let mut file = std::path::absolute(a.get("out").unwrap_or("."))?;
    let ext = Path::new(a.get("out").unwrap_or(""))
        .extension()
        .and_then(|e| e.to_str())
        .filter(|s| matches!(*s, "png" | "svg"));
    let format = a.get("format").or(ext).unwrap_or("png");
    let mime = match format {
        "svg" => "image/svg+xml",
        "png" => "image/png",
        _ => return Err(invalid("Use png or svg")),
    };
    if ext.is_some_and(|e| e != format) {
        return Err(invalid("Image format and extension disagree"));
    }
    let mut q = vec![("format", format.into())];
    for k in ["version", "node", "scale", "padding"] {
        if let Some(v) = a.get(k) {
            match k {
                "version" => {
                    number(v)?;
                }
                "scale" => {
                    numeric(v, 1., 3.)?;
                }
                "padding" => {
                    numeric(v, 0., 400.)?;
                }
                _ => {}
            }
            q.push((k, v.into()))
        }
    }
    if a.has("transparent") {
        q.push(("background", "transparent".into()))
    }
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(30)))
        .build()
        .into();
    let mut res = agent
        .get(query(&format!("{}{p}/image", api.base), &q))
        .header("Authorization", format!("Bearer {}", api.token))
        .header("Accept", format!("{mime}, application/json"))
        .call()
        .map_err(|_| Error("API_ERROR", "Canvas image request failed".into()))?;
    if !res.status().is_success() {
        return Err(api.error(&api.response(&mut res)?));
    }
    let header = |k: &str| {
        res.headers()
            .get(k)
            .and_then(|h| h.to_str().ok())
            .unwrap_or("")
    };
    if header("content-type").split(';').next() != Some(mime) {
        return Err(config("Unexpected canvas image type"));
    }
    let version = header("x-artifact-version").parse::<u64>().ok();
    let mut coords = header("x-canvas-origin")
        .split(',')
        .map(|s| s.parse::<f64>().unwrap_or_default());
    let origin =
        json!({"x":coords.next().unwrap_or_default(),"y":coords.next().unwrap_or_default()});
    if file.is_dir() {
        let name = header("content-disposition")
            .split("filename=")
            .nth(1)
            .and_then(|s| s.split(';').next())
            .map(|s| s.trim_matches('"'))
            .filter(|n| {
                Path::new(n).file_name().and_then(|s| s.to_str()) == Some(n)
                    && n.ends_with(&format!(".{format}"))
                    && !n.contains('\\')
            });
        file.push(
            name.map(String::from)
                .unwrap_or_else(|| format!("{id}.{format}")),
        )
    }
    let bytes = res
        .body_mut()
        .with_config()
        .limit(64 * 1024 * 1024)
        .read_to_vec()
        .map_err(|_| config("Unable to read canvas image"))?;
    std::fs::write(&file, &bytes)?;
    Ok(
        json!({"id":id,"version":version,"format":format,"file":file,"origin":origin,"bytes":bytes.len()}),
    )
}
