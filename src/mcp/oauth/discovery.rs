use super::*;
use std::io::Read;

fn without_slash(path: &str) -> &str {
    path.strip_suffix('/').unwrap_or(path)
}

pub(super) fn resource(u: &Url) -> String {
    format!(
        "{}{}",
        u.origin().ascii_serialization(),
        without_slash(u.path())
    )
}

fn get(url: &str) -> Result<Option<Value>> {
    let Ok(mut res) = http()
        .get(url)
        .config()
        .timeout_global(Some(Duration::from_secs(10)))
        .build()
        .header("Accept", "application/json")
        .header("MCP-Protocol-Version", "2026-07-28")
        .call()
    else {
        return Ok(None);
    };
    if !res.status().is_success() {
        return Ok(None);
    }
    const LIMIT: usize = 1_048_576;
    let mut body = Vec::new();
    if res
        .body_mut()
        .as_reader()
        // One UTF-16 code unit takes at most three UTF-8 bytes.
        // Allow a leading BOM and a byte to detect overflow.
        .take((3 * LIMIT + 4) as u64)
        .read_to_end(&mut body)
        .is_err()
    {
        return Ok(None);
    }
    let text = crate::services::fetch_text(&body);
    if text.encode_utf16().count() > LIMIT {
        return Err(auth(&format!("Metadata document too large: {url}")));
    }
    Ok(serde_json::from_str(&text).ok())
}

// A quoted challenge parameter may contain commas, spaces and quoted-pairs.
fn challenge(header: &str) -> std::collections::HashMap<String, String> {
    let mut fields = std::collections::HashMap::new();
    let mut chars = header.chars().peekable();
    while let Some(c) = chars.next() {
        if !c.is_ascii_alphabetic() && c != '_' {
            continue;
        }
        let mut key = String::from(c);
        while chars
            .peek()
            .is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
        {
            key.push(chars.next().unwrap());
        }
        while chars.next_if(|c| c.is_whitespace()).is_some() {}
        if chars.next_if_eq(&'=').is_none() {
            continue;
        }
        while chars.next_if(|c| c.is_whitespace()).is_some() {}
        let mut value = String::new();
        if chars.next_if_eq(&'"').is_some() {
            while let Some(c) = chars.next() {
                match c {
                    '"' => break,
                    '\\' => {
                        if let Some(c) = chars.next() {
                            value.push(c)
                        }
                    }
                    _ => value.push(c),
                }
            }
        } else {
            while let Some(c) = chars.next_if(|c| !c.is_whitespace() && *c != ',') {
                value.push(c)
            }
        }
        fields.insert(key.to_ascii_lowercase(), value);
    }
    fields
}

fn issuer_metadata(issuer: &str, server: &Url) -> Result<Value> {
    let u = endpoint(issuer, server, "authorization server")?;
    let origin = u.origin().ascii_serialization();
    let path = without_slash(u.path());
    let mut candidates = vec![
        format!("{origin}/.well-known/oauth-authorization-server{path}"),
        format!("{origin}/.well-known/openid-configuration{path}"),
    ];
    if !path.is_empty() {
        candidates.push(format!("{origin}{path}/.well-known/openid-configuration"))
    }
    for url in candidates {
        let Some(doc) = get(&url)? else { continue };
        if doc["issuer"] != issuer && doc["issuer"] != without_slash(issuer) {
            let found = doc["issuer"].as_str().unwrap_or("undefined");
            return Err(auth(&format!(
                "Authorization server metadata issuer {found} does not match {issuer}"
            )));
        }
        if !items(&doc, "code_challenge_methods_supported")
            .iter()
            .any(|m| m == "S256")
        {
            return Err(auth(
                "The authorization server does not advertise PKCE S256 support\nSuggestion: agentio refuses to sign in without PKCE, as the MCP spec requires",
            ));
        }
        for kind in ["authorization", "token", "registration"] {
            let field = format!("{kind}_endpoint");
            let raw = doc[&field].as_str().unwrap_or("undefined");
            if kind == "registration" && (doc[&field].is_null() || raw.is_empty()) {
                continue;
            }
            endpoint(raw, server, &format!("{kind} endpoint"))?;
        }
        return Ok(doc);
    }
    Err(auth(&format!(
        "No authorization server metadata found for {issuer}"
    )))
}

pub(super) fn metadata(
    server: &Url,
    header: &str,
    a: &Args,
    stored: &Value,
) -> Result<(Value, String)> {
    let challenge = challenge(header);
    let mut urls = Vec::new();
    if let Some(raw) = challenge.get("resource_metadata").filter(|s| !s.is_empty()) {
        urls.push(endpoint(raw, server, "resource metadata")?.to_string());
    }
    let origin = server.origin().ascii_serialization();
    let path = without_slash(server.path());
    if !path.is_empty() {
        urls.push(format!(
            "{origin}/.well-known/oauth-protected-resource{path}"
        ))
    }
    urls.push(format!("{origin}/.well-known/oauth-protected-resource"));
    for url in urls {
        let Some(doc) = get(&url)? else { continue };
        if let Some(id) = doc["resource"].as_str().filter(|s| !s.is_empty())
            && Url::parse(id).ok().map(|u| resource(&u)).as_ref() != Some(&resource(server))
        {
            return Err(auth(&format!(
                "Protected resource metadata names another resource: {id}"
            )));
        }
        let servers = items(&doc, "authorization_servers");
        if servers.is_empty() {
            continue;
        }
        let issuers = a
            .get("auth-server")
            .filter(|s| !s.is_empty())
            .map(|s| vec![s])
            .unwrap_or_else(|| servers.iter().filter_map(Value::as_str).collect());
        let mut failure = auth("No usable authorization server");
        for issuer in issuers {
            let meta = match issuer_metadata(issuer, server) {
                Ok(meta) => meta,
                Err(err) => {
                    failure = err;
                    continue;
                }
            };
            let mut scopes = Vec::new();
            if let Some(scope) = a
                .get("scope")
                .or_else(|| challenge.get("scope").map(String::as_str))
            {
                scopes.extend(scope.split(' ').filter(|s| !s.is_empty()));
            } else {
                scopes.extend(
                    items(&doc, "scopes_supported")
                        .iter()
                        .filter_map(Value::as_str),
                );
            }
            if a.get("scope").is_some_and(|s| !s.is_empty()) {
                scopes.extend(items(stored, "scopes").iter().filter_map(Value::as_str));
            }
            let mut seen = std::collections::HashSet::new();
            scopes.retain(|s| seen.insert(*s));
            return Ok((meta, scopes.join(" ")));
        }
        return Err(failure);
    }
    Err(auth(
        "The MCP server asked for authorization but publishes no protected resource metadata (RFC 9728)",
    ))
}
