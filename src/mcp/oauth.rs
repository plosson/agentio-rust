use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use std::time::Duration;
use url::Url;

fn auth(s: &str) -> Error {
    Error("AUTH_FAILED", s.into())
}
fn http() -> ureq::Agent {
    crate::services::http_agent(Duration::from_secs(15))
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
mod discovery;
use discovery::{metadata, resource};

fn endpoint(raw: &str, server: &Url, what: &str) -> Result<Url> {
    let u = Url::parse(raw).map_err(|_| auth(&format!("Invalid {what} URL: {raw}")))?;
    let origin = u.origin().ascii_serialization();
    if local(&u) && !local(server) {
        return Err(auth(&format!(
            "Refusing {what} at a private address: {origin}"
        )));
    }
    let loopback = match u.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        Some(url::Host::Domain("localhost")) => true,
        _ => false,
    };
    if u.scheme() != "https" && !(u.scheme() == "http" && loopback && local(server)) {
        return Err(auth(&format!(
            "Refusing {what} over {}: {origin}\nSuggestion: Authorization endpoints must use https",
            u.scheme()
        )));
    }
    if !u.username().is_empty() || u.password().is_some() {
        return Err(auth(&format!(
            "Refusing {what} with credentials in the URL"
        )));
    }
    if u.fragment().is_some() || u.host().is_none() {
        return Err(auth("Refusing private or invalid OAuth endpoint"));
    }
    Ok(u)
}
// OAuth endpoints use Fetch JSON decoding, including a leading UTF-8 BOM.
fn response_json(body: &mut ureq::Body, fields: &[&str]) -> Option<Value> {
    let bytes = body.read_to_vec().ok()?;
    crate::oauth::parse_grant(&crate::services::fetch_text(&bytes), fields).ok()
}
fn register(meta: &Value, redirect: &str, a: &Args) -> Result<Value> {
    if let Some(id) = a.get("client-id").filter(|s| !s.is_empty()) {
        return Ok(
            json!({"clientId":id,"clientSecret":a.get("client-secret"),"clientRegistration":"static"}),
        );
    }
    if meta["client_id_metadata_document_supported"] == true
        && let Ok(url) = std::env::var("AGENTIO_MCP_CLIENT_METADATA_URL")
        && !url.trim().is_empty()
    {
        return Ok(json!({"clientId":url.trim(),"clientRegistration":"cimd"}));
    }
    if let Some(url) = meta["registration_endpoint"]
        .as_str()
        .filter(|v| !v.is_empty())
    {
        let mut res = http()
            .post(url)
            .config()
            .timeout_global(Some(Duration::from_secs(10)))
            .build()
            .header("Accept", "application/json")
            .send_json(json!({
                "client_name":"agentio",
                "client_uri":"https://github.com/plosson/agentio",
                "software_id":"agentio","software_version":env!("CARGO_PKG_VERSION"),
                "application_type":"native","redirect_uris":[redirect],
                "grant_types":["authorization_code","refresh_token"],
                "response_types":["code"],"token_endpoint_auth_method":"none"
            }))
            .map_err(|_| auth("Cannot register OAuth client"))?;
        if !res.status().is_success() {
            return Err(auth(&format!(
                "Client registration was refused (HTTP {})\nSuggestion: Pass a pre-registered client with --client-id",
                res.status().as_u16()
            )));
        }
        let data = response_json(res.body_mut(), &["client_id", "client_secret"])
            .ok_or_else(|| auth("Invalid OAuth registration"))?;
        if text(&data, "client_id").is_empty() {
            return Err(auth("Client registration returned no client_id"));
        }
        return Ok(
            json!({"clientId":data["client_id"],"clientSecret":data["client_secret"],"clientRegistration":"dcr"}),
        );
    }
    let id = setup::ask(&json!({
        "kind":"text","label":format!("OAuth client id registered with {}",text(meta,"issuer")),
        "help":format!("This server offers no automatic registration: register a client with redirect URI {redirect}")
    }))?;
    let secret = setup::ask(
        &json!({"label":"OAuth client secret (empty for a public client)", "kind":"secret","required":false}),
    )?;
    Ok(
        json!({"clientId":id,"clientSecret":(!secret.is_empty()).then_some(secret),"clientRegistration":"static"}),
    )
}
fn exchange(mut c: Value, fields: &[(&str, &str)], server: &Url) -> Result<Value> {
    // Older credentials may omit resource. Always check the token
    // endpoint against the configured server, even for these profiles.

    let url = endpoint(text(&c, "tokenEndpoint"), server, "token endpoint")?;
    let mut req = http()
        .post(url.as_str())
        .header("Accept", "application/json")
        .header("Content-Type", "application/x-www-form-urlencoded");
    let mut form = url::form_urlencoded::Serializer::new(String::new());
    form.extend_pairs(fields.iter().copied());
    if let Some(resource) = c["resource"].as_str().filter(|v| !v.is_empty()) {
        form.append_pair("resource", resource);
    }
    let id = text(&c, "clientId");
    let secret = text(&c, "clientSecret");
    if secret.is_empty() {
        form.append_pair("client_id", id);
    } else {
        let basic = STANDARD.encode(format!(
            "{}:{}",
            crate::services::encode_component(id),
            crate::services::encode_component(secret)
        ));
        req = req.header("Authorization", format!("Basic {basic}"));
    }
    let mut res = req.send(form.finish()).map_err(|_| {
        Error(
            "NETWORK_ERROR",
            "Cannot connect to MCP token endpoint".into(),
        )
    })?;
    let status = res.status();
    let t = response_json(
        res.body_mut(),
        &[
            "access_token",
            "refresh_token",
            "token_type",
            "scope",
            "expires_in",
            "error",
            "error_description",
        ],
    )
    .unwrap_or_default();
    let error = text(&t, "error");
    if !status.is_success() || !error.is_empty() {
        let code = if error == "invalid_grant" {
            "TOKEN_EXPIRED"
        } else {
            "AUTH_FAILED"
        };
        let mut reason = if error.is_empty() {
            format!("HTTP {}", status.as_u16())
        } else {
            error.to_owned()
        };
        if let Some(detail) = t["error_description"].as_str().filter(|v| !v.is_empty()) {
            reason.push_str(" - ");
            reason.push_str(detail);
        }
        // Never repeat private inputs echoed by an OAuth provider.
        let secrets = [
            secret,
            text(&c, "accessToken"),
            text(&c, "refreshToken"),
            text(&t, "access_token"),
            text(&t, "refresh_token"),
        ]
        .into_iter()
        .chain(crate::oauth::private_fields(fields));
        reason = crate::oauth::redact(reason, secrets);
        return Err(Error(code, format!("Token request failed: {reason}")));
    }
    if text(&t, "access_token").is_empty() {
        return Err(auth("Token response has no access_token"));
    }
    let kind = text(&t, "token_type");
    if !kind.is_empty() && !kind.eq_ignore_ascii_case("bearer") {
        return Err(auth(&format!("Unsupported token type {kind}")));
    }
    c["accessToken"] = t["access_token"].clone();
    if t["refresh_token"].is_string() {
        c["refreshToken"] = t["refresh_token"].clone()
    }
    c.as_object_mut().unwrap().remove("expiresAt");
    // Numeric zero omits expiry. A nonempty string (including "0") is
    // converted to seconds with the same rules as other OAuth lifecycles.
    if js_truthy(&t["expires_in"]) {
        c["expiresAt"] = crate::lifecycle::token_expiry(&t);
    }
    if let Some(s) = t["scope"].as_str().filter(|s| !s.is_empty()) {
        c["scopes"] = json!(s.split(' ').filter(|s| !s.is_empty()).collect::<Vec<_>>())
    }
    Ok(c)
}
pub fn refresh(
    c: &Value,
    policy: crate::lifecycle::Refresh,
    server_url: &str,
) -> Result<Option<Value>> {
    if c["auth"] != "oauth"
        || (policy != crate::lifecycle::Refresh::Forced && text(c, "refreshToken").is_empty())
        || !policy.due(c.get("expiresAt"), false)
    {
        return Ok(None);
    }
    if ["refreshToken", "clientId", "tokenEndpoint"]
        .iter()
        .any(|k| text(c, k).is_empty())
    {
        return Err(Error("TOKEN_EXPIRED","This MCP profile cannot refresh its token\nSuggestion: Run: agentio mcp profile reauth <cmd>".into()));
    }
    let server = Url::parse(server_url).map_err(|_| auth("Invalid MCP resource"))?;
    exchange(
        c.clone(),
        &[
            ("grant_type", "refresh_token"),
            ("refresh_token", text(c, "refreshToken")),
        ],
        &server,
    )
    .map(Some)
}
pub fn signin(url: &str, a: &Args, c: &mut Value, header: &str, existing: &Value) -> Result<()> {
    let server = Url::parse(url).map_err(|_| invalid("Invalid MCP URL"))?;
    let (meta, scope) = metadata(&server, header, a, existing)?;
    let previous = url::Url::parse(text(existing, "redirectUri"))
        .ok()
        .and_then(|u| u.port())
        .filter(|p| *p > 1023 && existing["issuer"] == meta["issuer"]);
    let listener = previous
        .and_then(|port| crate::oauth::listen("MCP server", "localhost", port).ok())
        .map_or_else(|| crate::oauth::listen("MCP server", "localhost", 0), Ok)?;
    let port = listener.local_addr()?.port();
    let redirect = format!("http://localhost:{port}/callback");
    let client = if a.get("client-id").is_none_or(str::is_empty)
        && existing["issuer"] == meta["issuer"]
        && existing["redirectUri"] == redirect
        && !text(existing, "clientId").is_empty()
    {
        json!({"clientId":existing["clientId"],"clientSecret":existing["clientSecret"],"clientRegistration":existing["clientRegistration"].as_str().unwrap_or("dcr")})
    } else {
        register(&meta, &redirect, a)?
    };
    let id = text(&client, "clientId");
    if id.is_empty() {
        return Err(auth("Missing OAuth client ID"));
    }
    let (verifier, challenge) = crate::oauth::pkce();
    let state = crate::crypto::random_key();
    let resource = resource(&server);
    let mut authorize = endpoint(
        text(&meta, "authorization_endpoint"),
        &server,
        "authorization endpoint",
    )?;
    let mut params = authorize.query_pairs().into_owned().collect::<Vec<_>>();
    let mut set = |key: &str, value: &str| {
        let mut found = false;
        params.retain_mut(|(k, v)| {
            if k != key {
                return true;
            }
            if found {
                return false;
            }
            *v = value.to_owned();
            found = true;
            true
        });
        if !found {
            params.push((key.to_owned(), value.to_owned()))
        }
    };
    set("response_type", "code");
    set("client_id", id);
    set("redirect_uri", &redirect);
    set("code_challenge", &challenge);
    set("code_challenge_method", "S256");
    set("state", &state);
    set("resource", &resource);
    if !scope.is_empty() {
        set("scope", &scope)
    }
    authorize.query_pairs_mut().clear().extend_pairs(params);
    let code = crate::oauth::wait(
        listener,
        &redirect,
        "MCP server",
        authorize.as_str(),
        a.has("no-browser"),
        |raw, pasted| {
            let response = crate::oauth::answer("MCP server", raw, &redirect, Some(&state), pasted)
                .map_err(|Error(_, message)| Error("AUTH_FAILED", message))?;
            if response.state.is_none() {
                return Err(auth(
                    "The pasted value is not the full redirect URL (no matching state)\nSuggestion: Copy the whole address bar contents, starting with http://",
                ));
            }
            match response.issuer {
                None if meta["authorization_response_iss_parameter_supported"] == true => {
                    return Err(auth("Authorization response has no iss parameter"));
                }
                Some(issuer) if issuer != text(&meta, "issuer") => {
                    return Err(auth(
                        "Authorization response came from another issuer (iss mismatch)",
                    ));
                }
                _ => (),
            }
            Ok(response.code)
        },
    )?;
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
    if !scope.is_empty() {
        c["scopes"] = json!(
            scope
                .split(' ')
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
        );
    }
    *c = exchange(
        c.clone(),
        &[
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("redirect_uri", &redirect),
            ("code_verifier", &verifier),
        ],
        &server,
    )?;
    Ok(())
}
