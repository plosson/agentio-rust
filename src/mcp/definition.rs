//! Rebuild untrusted definitions from known fields in the same order used
//! by the hub. The serialized field order participates in the revision hash.
use super::*;

fn bad(field: &str) -> Error {
    invalid(format!("Invalid MCP definition: {field}"))
}

fn string<'a>(v: &'a Value, field: &str, max: usize, optional: bool) -> Result<&'a str> {
    v.as_str()
        .filter(|s| s.encode_utf16().count() <= max && (optional || !s.trim().is_empty()))
        .ok_or_else(|| bad(field))
}

fn optional(src: &Value, dst: &mut Value, key: &str, label: &str, max: usize) -> Result<()> {
    if let Some(value) = src.get(key) {
        dst[key] = string(value, label, max, true)?.into();
    }
    Ok(())
}

fn tool(i: usize, v: &Value) -> Result<Value> {
    let label = format!("tool {i}");
    if !v.is_object() {
        return Err(bad(&label));
    }
    let fail = |key: &str| bad(&format!("{label} {key}"));
    if !matches!(text(v, "access"), "read" | "write") {
        return Err(fail("access"));
    }
    if v.get("held").is_some_and(|b| !b.is_boolean()) {
        return Err(fail("held"));
    }
    if !v["inputSchema"].is_object() {
        return Err(fail("inputSchema"));
    }
    if v.get("outputSchema").is_some_and(|o| !o.is_object()) {
        return Err(fail("outputSchema"));
    }
    let slug = string(&v["slug"], &format!("{label} slug"), 64, false)?;
    if !slug.as_bytes()[0].is_ascii_lowercase()
        || !slug
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
    {
        return Err(fail("slug"));
    }
    let name = string(&v["name"], &format!("{label} name"), 256, false)?;
    let mut out =
        json!({"name":name,"slug":slug,"inputSchema":v["inputSchema"],"access":v["access"]});
    optional(v, &mut out, "title", &format!("{label} title"), 256)?;
    optional(
        v,
        &mut out,
        "description",
        &format!("{label} description"),
        20000,
    )?;
    if let Some(schema) = v.get("outputSchema") {
        out["outputSchema"] = schema.clone();
    }
    if let Some(raw) = v.get("annotations") {
        if !raw.is_object() {
            return Err(fail("annotations"));
        }
        let mut hints = json!({});
        for hint in [
            "readOnlyHint",
            "destructiveHint",
            "idempotentHint",
            "openWorldHint",
        ] {
            if let Some(value) = raw.get(hint) {
                hints[hint] = value.as_bool().ok_or_else(|| fail(hint))?.into();
            }
        }
        optional(
            raw,
            &mut hints,
            "title",
            &format!("{label} annotation title"),
            256,
        )?;
        out["annotations"] = hints;
    }
    if v["held"] == true {
        out["held"] = true.into();
    }
    Ok(out)
}

pub fn parse_definition(id: &str, v: &Value) -> Result<Value> {
    if v.to_string().encode_utf16().count() > 2 * 1024 * 1024 {
        return Err(bad("too large"));
    }
    if v["v"] != 1 {
        return Err(bad("v must be 1"));
    }
    let url = string(&v["url"], "url", 2048, false)?;
    let uri = url::Url::parse(url).map_err(|_| invalid(format!("Not a URL: {url}")))?;
    if !matches!(uri.scheme(), "http" | "https") {
        return Err(invalid(
            "MCP servers must use https (http only for localhost)",
        ));
    }
    transport::validate_url(url)?;
    let c = &v["catalog"];
    let raw = c["tools"]
        .as_array()
        .filter(|a| a.len() <= 2000)
        .ok_or_else(|| bad("catalog"))?;
    if c.get("ttlMs")
        .is_some_and(|v| !v.as_f64().is_some_and(|n| n >= 0.))
    {
        return Err(bad("catalog ttlMs"));
    }
    let tools = raw
        .iter()
        .enumerate()
        .map(|(i, t)| tool(i, t))
        .collect::<Result<Vec<_>>>()?;
    let mut names = std::collections::HashSet::new();
    if tools.iter().any(|t| !names.insert(text(t, "slug"))) {
        return Err(bad("duplicate tool slugs"));
    }
    let mut entry = json!({"v":1,"url":url,"displayName":null});
    if let Some(era) = v.get("era") {
        if !matches!(text(era, "kind"), "legacy" | "modern") {
            return Err(bad("era"));
        }
        entry["era"] = json!({"kind":era["kind"],
            "protocolVersion":string(&era["protocolVersion"],"era protocolVersion",64,false)?,
            "checkedAt":string(&era["checkedAt"],"era checkedAt",64,false)?});
    }
    let instructions = c
        .get("instructions")
        .map(|v| string(v, "catalog instructions", 100000, true))
        .transpose()?;
    entry["displayName"] = string(&v["displayName"], "displayName", 200, false)?.into();
    let mut catalog = json!({
        "fetchedAt":string(&c["fetchedAt"],"catalog fetchedAt",64,false)?,
        "fromProfile":string(&c["fromProfile"],"catalog fromProfile",128,false)?,
        "hash":string(&c["hash"],"catalog hash",128,false)?
    });
    if let Some(ttl) = c.get("ttlMs") {
        catalog["ttlMs"] = ttl.clone();
    }
    if let Some(s) = instructions {
        catalog["instructions"] = s.into();
    }
    for t in &tools {
        match text(t, "slug") {
            "profile" => {
                return Err(invalid(format!(
                    "Plugin {id} command path \"profile\" is reserved"
                )));
            }
            slug @ ("tools" | "refresh" | "call") => {
                return Err(invalid(format!(
                    "Plugin {id} has duplicate command path: {slug}"
                )));
            }
            _ => (),
        }
    }
    catalog["tools"] = Value::Array(tools);
    entry["catalog"] = catalog;
    Ok(entry)
}
