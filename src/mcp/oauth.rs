use super::*;
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use std::time::Duration;
use url::Url;

fn auth(s: &str) -> Error {
    Error("AUTH_FAILED", s.into())
}
fn http() -> ureq::Agent {
    ureq::Agent::config_builder()
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(15)))
        .http_status_as_error(false)
        .build()
        .into()
}
fn local(u: &Url) -> bool {
    match u.host() {
        Some(url::Host::Ipv4(ip)) => {
            ip.is_private() || ip.is_loopback() || ip.is_link_local() || ip.is_unspecified()
        }
        Some(url::Host::Ipv6(ip)) => {
            ip.is_loopback()
                || ip.is_unique_local()
                || ip.is_unicast_link_local()
                || ip.is_unspecified()
                || ip.to_ipv4_mapped().is_some()
        }
        Some(url::Host::Domain(d)) => matches!(
            d.trim_end_matches('.'),
            "localhost" | "metadata.google.internal"
        ),
        None => true,
    }
}
fn endpoint(raw: &str, server: &Url) -> Result<Url> {
    let u = Url::parse(raw).map_err(|_| auth("Invalid OAuth URL"))?;
    transport::validate_url(raw)?;
    if (local(&u) && !local(server)) || u.fragment().is_some() {
        return Err(auth("Refusing private or invalid OAuth endpoint"));
    }
    Ok(u)
}
fn resource(u: &Url) -> String {
    format!(
        "{}{}",
        u.origin().ascii_serialization(),
        u.path().trim_end_matches('/')
    )
}
fn get(url: &str) -> Option<Value> {
    let mut res = http()
        .get(url)
        .header("Accept", "application/json")
        .call()
        .ok()?;
    if !res.status().is_success() {
        return None;
    }
    res.body_mut().read_json().ok()
}
fn attr<'a>(header: &'a str, key: &str) -> Option<&'a str> {
    header.split(',').find_map(|s| {
        let (name, value) = s.trim().split_once('=')?;
        name.split_whitespace()
            .last()?
            .eq_ignore_ascii_case(key)
            .then(|| value.trim().trim_matches('"'))
    })
}
fn metadata(server: &Url, header: &str, a: &Args) -> Result<(Value, String)> {
    let mut urls = vec![];
    if let Some(raw) = attr(header, "resource_metadata") {
        urls.push(endpoint(raw, server)?.to_string())
    }
    let origin = server.origin().ascii_serialization();
    let path = server.path().trim_end_matches('/');
    if !path.is_empty() {
        urls.push(format!(
            "{origin}/.well-known/oauth-protected-resource{path}"
        ))
    }
    urls.push(format!("{origin}/.well-known/oauth-protected-resource"));
    let mut prm = None;
    for url in urls {
        let Some(doc) = get(&url) else { continue };
        if let Some(id) = doc["resource"].as_str()
            && resource(&endpoint(id, server)?) != resource(server)
        {
            return Err(auth("OAuth resource mismatch"));
        }
        if !items(&doc, "authorization_servers").is_empty() {
            prm = Some(doc);
            break;
        }
    }
    let doc = prm.ok_or_else(|| auth("Missing MCP protected resource metadata"))?;
    let scope = a
        .get("scope")
        .or_else(|| attr(header, "scope"))
        .map(str::to_owned)
        .unwrap_or_else(|| {
            items(&doc, "scopes_supported")
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" ")
        });
    let issuers = a.get("auth-server").map(|s| vec![s]).unwrap_or_else(|| {
        items(&doc, "authorization_servers")
            .iter()
            .filter_map(Value::as_str)
            .collect()
    });
    for issuer in issuers.into_iter().take(8) {
        let u = endpoint(issuer, server)?;
        let origin = u.origin().ascii_serialization();
        let path = u.path().trim_end_matches('/');
        let mut urls = vec![
            format!("{origin}/.well-known/oauth-authorization-server{path}"),
            format!("{origin}/.well-known/openid-configuration{path}"),
        ];
        if !path.is_empty() {
            urls.push(format!("{origin}{path}/.well-known/openid-configuration"))
        }
        let Some(meta) = urls.iter().find_map(|url| get(url)) else {
            continue;
        };
        if meta["issuer"] != issuer && meta["issuer"] != issuer.trim_end_matches('/') {
            return Err(auth("OAuth issuer mismatch"));
        }
        if !items(&meta, "code_challenge_methods_supported")
            .iter()
            .any(|m| m == "S256")
        {
            return Err(auth("OAuth requires PKCE S256"));
        }
        for field in [
            "authorization_endpoint",
            "token_endpoint",
            "registration_endpoint",
        ] {
            if field != "registration_endpoint" || meta.get(field).is_some() {
                endpoint(text(&meta, field), server)?;
            }
        }
        return Ok((meta, scope));
    }
    Err(auth("Missing MCP authorization server metadata"))
}
fn register(meta: &Value, redirect: &str, a: &Args) -> Result<Value> {
    if let Some(id) = a.get("client-id") {
        return Ok(
            json!({"clientId":id,"clientSecret":a.get("client-secret"),"clientRegistration":"static"}),
        );
    }
    if meta["client_id_metadata_document_supported"] == true
        && let Ok(url) = std::env::var("AGENTIO_MCP_CLIENT_METADATA_URL")
        && !url.trim().is_empty()
    {
        return Ok(json!({"clientId":url,"clientRegistration":"cimd"}));
    }
    if let Some(url) = meta["registration_endpoint"].as_str() {
        let mut res=http().post(url).send_json(json!({"client_name":"agentio","client_uri":"https://github.com/plosson/agentio-rust","software_id":"agentio","software_version":env!("CARGO_PKG_VERSION"),"application_type":"native","redirect_uris":[redirect],"grant_types":["authorization_code","refresh_token"],"response_types":["code"],"token_endpoint_auth_method":"none"})).map_err(|_|auth("Cannot register OAuth client"))?;
        if !res.status().is_success() {
            return Err(auth("OAuth client registration refused. Pass --client-id"));
        }
        let data: Value = res
            .body_mut()
            .read_json()
            .map_err(|_| auth("Invalid OAuth registration"))?;
        return Ok(
            json!({"clientId":data["client_id"],"clientSecret":data["client_secret"],"clientRegistration":"dcr"}),
        );
    }
    eprintln!("Register your client with redirect URI {redirect}");
    Ok(
        json!({"clientId":prompt("OAuth client ID",false)?,"clientSecret":prompt("OAuth client secret (optional)",true)?,"clientRegistration":"static"}),
    )
}
fn exchange(mut c: Value, fields: &[(&str, &str)]) -> Result<Value> {
    let server = Url::parse(text(&c, "resource")).map_err(|_| auth("Invalid MCP resource"))?;
    let url = endpoint(text(&c, "tokenEndpoint"), &server)?;
    let mut req = http()
        .post(url.as_str())
        .header("Accept", "application/json")
        .header("Content-Type", "application/x-www-form-urlencoded");
    let mut form = url::form_urlencoded::Serializer::new(String::new());
    form.extend_pairs(fields.iter().copied())
        .append_pair("resource", text(&c, "resource"));
    let id = text(&c, "clientId");
    let secret = text(&c, "clientSecret");
    if secret.is_empty() {
        form.append_pair("client_id", id);
    } else {
        let basic = STANDARD.encode(format!(
            "{}:{}",
            crate::google::enc(id),
            crate::google::enc(secret)
        ));
        req = req.header("Authorization", format!("Basic {basic}"));
    }
    let mut res = req.send(form.finish()).map_err(|_| {
        Error(
            "NETWORK_ERROR",
            "Cannot connect to MCP token endpoint".into(),
        )
    })?;
    let t: Value = res
        .body_mut()
        .read_json()
        .map_err(|_| auth("Invalid MCP token response"))?;
    if t["error"] == "invalid_grant" {
        return Err(Error("TOKEN_EXPIRED", "MCP authorization expired".into()));
    }
    if !res.status().is_success()
        || t.get("error").is_some()
        || text(&t, "access_token").is_empty()
        || t["token_type"]
            .as_str()
            .is_some_and(|s| !s.eq_ignore_ascii_case("bearer"))
    {
        return Err(auth("MCP token request failed"));
    }
    c["accessToken"] = t["access_token"].clone();
    if t["refresh_token"].is_string() {
        c["refreshToken"] = t["refresh_token"].clone()
    }
    c.as_object_mut().unwrap().remove("expiresAt");
    if let Some(ms) = t["expires_in"]
        .as_i64()
        .filter(|n| *n > 0)
        .and_then(|n| n.checked_mul(1000))
        .and_then(|n| chrono::Utc::now().timestamp_millis().checked_add(n))
    {
        c["expiresAt"] = ms.into()
    }
    if let Some(s) = t["scope"].as_str() {
        c["scopes"] = json!(s.split_whitespace().collect::<Vec<_>>())
    }
    Ok(c)
}
pub fn refresh(c: &Value, buffer: i64) -> Result<Option<Value>> {
    if c["auth"] != "oauth"
        || text(c, "refreshToken").is_empty()
        || c["expiresAt"]
            .as_i64()
            .is_none_or(|t| t > chrono::Utc::now().timestamp_millis() + buffer)
    {
        return Ok(None);
    }
    exchange(
        c.clone(),
        &[
            ("grant_type", "refresh_token"),
            ("refresh_token", text(c, "refreshToken")),
        ],
    )
    .map(Some)
}
pub fn signin(url: &str, a: &Args, c: &mut Value, header: &str, existing: &Value) -> Result<()> {
    let server = Url::parse(url).map_err(|_| invalid("Invalid MCP URL"))?;
    let (meta, scope) = metadata(&server, header, a)?;
    let previous = url::Url::parse(text(existing, "redirectUri"))
        .ok()
        .and_then(|u| u.port())
        .filter(|p| *p > 1023 && existing["issuer"] == meta["issuer"]);
    let listener = tiny_http::Server::http(("127.0.0.1", previous.unwrap_or(0)))
        .or_else(|_| tiny_http::Server::http(("127.0.0.1", 0)))
        .map_err(|e| config(e.to_string()))?;
    let port = listener.server_addr().to_ip().unwrap().port();
    let redirect = format!("http://localhost:{port}/callback");
    let client = if !a.has("client-id")
        && existing["issuer"] == meta["issuer"]
        && existing["redirectUri"] == redirect
        && existing["clientId"].is_string()
    {
        json!({"clientId":existing["clientId"],"clientSecret":existing["clientSecret"],"clientRegistration":existing["clientRegistration"]})
    } else {
        register(&meta, &redirect, a)?
    };
    let id = text(&client, "clientId");
    if id.is_empty() {
        return Err(auth("Missing OAuth client ID"));
    }
    let verifier = crate::crypto::random_key();
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let state = crate::crypto::random_key();
    let resource = resource(&server);
    let mut authorize = endpoint(text(&meta, "authorization_endpoint"), &server)?;
    authorize.query_pairs_mut().extend_pairs([
        ("response_type", "code"),
        ("client_id", id),
        ("redirect_uri", &redirect),
        ("code_challenge_method", "S256"),
        ("code_challenge", &challenge),
        ("state", &state),
        ("resource", &resource),
    ]);
    if !scope.is_empty() {
        authorize.query_pairs_mut().append_pair("scope", &scope);
    }
    eprintln!("Open this URL to authorize MCP server:\n{authorize}");
    let callback = |raw: &str| -> Result<String> {
        let code = crate::oauth::callback(raw, &redirect, &state)?;
        let url = Url::parse(raw).map_err(|_| auth("Invalid redirect"))?;
        let mut issuers = url.query_pairs().filter(|(k, _)| k == "iss");
        if issuers.next().map_or(
            meta["authorization_response_iss_parameter_supported"] == true,
            |(_, v)| v != text(&meta, "issuer"),
        ) || issuers.next().is_some()
        {
            return Err(auth("Authorization response issuer mismatch"));
        }
        Ok(code)
    };
    let code = if a.has("no-browser") {
        callback(&prompt("Paste the redirect URL", true)?)?
    } else {
        let req = listener
            .recv_timeout(Duration::from_secs(300))?
            .ok_or_else(|| auth("Sign-in timed out"))?;
        let result = callback(&format!("http://localhost:{port}{}", req.url()));
        req.respond(
            tiny_http::Response::from_string("Return to Agentio")
                .with_status_code(if result.is_ok() { 200 } else { 400 }),
        )?;
        result?
    };
    for (k, v) in client.as_object().unwrap() {
        if !v.is_null() {
            c[k] = v.clone()
        }
    }
    c["auth"] = "oauth".into();
    c["issuer"] = meta["issuer"].clone();
    c["resource"] = resource.into();
    c["tokenEndpoint"] = meta["token_endpoint"].clone();
    c["redirectUri"] = json!(redirect);
    c["scopes"] = json!(scope.split_whitespace().collect::<Vec<_>>());
    *c = exchange(
        c.clone(),
        &[
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("redirect_uri", &redirect),
            ("code_verifier", &verifier),
        ],
    )?;
    Ok(())
}
