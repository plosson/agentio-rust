use super::*;
fn fields(v: &Value, names: &str) -> Result<()> {
    if !v
        .as_object()
        .is_some_and(|o| o.keys().all(|k| names.split_whitespace().any(|a| a == k)))
    {
        return Err(invalid("Unexpected MCP definition fields"));
    }
    Ok(())
}
fn string(v: &Value, key: &str, max: usize, optional: bool) -> Result<()> {
    if optional && v.get(key).is_none() {
        return Ok(());
    }
    if !v[key]
        .as_str()
        .is_some_and(|s| s.len() <= max && (optional || !s.trim().is_empty()))
    {
        return Err(invalid(format!("Invalid MCP {key}")));
    }
    Ok(())
}
pub fn verify(v: &Value) -> Result<()> {
    fields(v, "v url displayName era catalog")?;
    if v["v"] != 1 || v.to_string().len() > 2097152 {
        return Err(invalid("Unsupported MCP definition"));
    }
    string(v, "url", 2048, false)?;
    transport::validate_url(text(v, "url"))?;
    string(v, "displayName", 200, false)?;
    if let Some(era) = v.get("era") {
        fields(era, "kind protocolVersion checkedAt")?;
        if !matches!(text(era, "kind"), "legacy" | "modern") {
            return Err(invalid("Invalid MCP protocol"));
        }
        string(era, "protocolVersion", 64, false)?;
        string(era, "checkedAt", 64, false)?;
    }
    let c = &v["catalog"];
    fields(c, "instructions tools ttlMs fromProfile hash fetchedAt")?;
    string(c, "instructions", 100000, true)?;
    string(c, "hash", 128, false)?;
    string(c, "fromProfile", 128, false)?;
    string(c, "fetchedAt", 64, false)?;
    if c.get("ttlMs")
        .is_some_and(|n| !n.as_f64().is_some_and(|x| x >= 0.0))
        || !c["tools"].is_array()
        || items(c, "tools").len() > 2000
    {
        return Err(invalid("Invalid MCP catalog"));
    }
    let mut slugs = std::collections::HashSet::new();
    for t in items(c, "tools") {
        fields(
            t,
            "name slug description title access inputSchema outputSchema annotations held",
        )?;
        string(t, "name", 256, false)?;
        string(t, "slug", 64, false)?;
        string(t, "description", 20000, true)?;
        string(t, "title", 256, true)?;
        let slug = text(t, "slug");
        if !slug.as_bytes()[0].is_ascii_lowercase()
            || !slug
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            || !slugs.insert(slug)
            || matches!(slug, "profile" | "help" | "tools" | "refresh" | "call")
        {
            return Err(invalid("Invalid MCP tool slug"));
        }
        if !matches!(text(t, "access"), "read" | "write")
            || t.get("held").is_some_and(|b| !b.is_boolean())
            || !t["inputSchema"].is_object()
            || t.get("outputSchema").is_some_and(|o| !o.is_object())
        {
            return Err(invalid("Invalid MCP tool schema"));
        }
        if let Some(a) = t.get("annotations") {
            fields(
                a,
                "readOnlyHint destructiveHint idempotentHint openWorldHint title",
            )?;
            string(a, "title", 256, true)?;
            if a.as_object()
                .unwrap()
                .iter()
                .any(|(k, b)| k != "title" && !b.is_boolean())
            {
                return Err(invalid("Invalid MCP annotation"));
            }
        }
    }
    Ok(())
}
