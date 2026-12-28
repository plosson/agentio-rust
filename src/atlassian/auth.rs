use super::*;
use services::fields::Shape::{Keep, Rows};

const SITE_FIELDS: services::fields::Fields = &[("id", Keep), ("url", Keep), ("name", Keep)];
const GRANT_FIELDS: &[&str] = &["access_token", "refresh_token", "expires_in"];

const TOKEN: &str = "https://auth.atlassian.com/oauth/token";
const SITES: &str = "https://api.atlassian.com/oauth/token/accessible-resources";

fn response(
    mut res: ureq::http::Response<ureq::Body>,
    operation: &str,
    payload: client::Payload,
    private: &[&str],
    parse: impl FnOnce(&str) -> serde_json::Result<Value>,
) -> Result<Value> {
    if res.status().is_success() {
        return client::decode_with(res, payload, private, parse);
    }
    let body = services::response_bytes(res.body_mut(), 4 * 1024 * 1024, "Atlassian")?;
    let body =
        crate::oauth::token_diagnostic(&services::fetch_text(&body), private.iter().copied());
    Err(Error(
        "UNKNOWN_ERROR",
        format!("Failed to {operation}: {body}"),
    ))
}

fn exchange(endpoint: &str, mut grant: Value) -> Result<Value> {
    let refresh = grant["grant_type"] == "refresh_token";
    let (id, secret) = crate::oauth::desktop::ATLASSIAN.registration()?;
    grant["client_id"] = id.into();
    grant["client_secret"] = secret.into();
    let res = client::request(&client::agent(), "POST", endpoint, None, &grant)?;
    let operation = if refresh {
        "refresh token"
    } else {
        "exchange code for tokens"
    };
    let data = response(
        res,
        operation,
        client::Payload::Object(GRANT_FIELDS),
        &[
            text(&grant, "client_secret"),
            &grant.get("refresh_token").map(js_label).unwrap_or_default(),
            text(&grant, "code"),
        ],
        |raw| crate::oauth::parse_grant(raw, GRANT_FIELDS),
    )
    .map_err(|error| {
        // A provider can reflect an individual field from a structured
        // legacy token, which cannot be scrubbed as a single string.
        if matches!(grant["refresh_token"], Value::Array(_) | Value::Object(_)) {
            Error(error.0, format!("Failed to {operation}: [redacted]"))
        } else {
            error
        }
    })?;
    if data.is_null() {
        return Err(Error(
            "UNKNOWN_ERROR",
            "null is not an object (evaluating 'data.access_token')".into(),
        ));
    }
    if text(&data, "access_token").is_empty() {
        return Err(Error("AUTH_FAILED", "Missing Atlassian token".into()));
    }
    Ok(data)
}

// A refresh may retain the prior refresh token. A new authorization
// replaces the grant, including explicitly empty and null fields.
fn apply_tokens(mut credentials: Value, data: &Value, refresh: bool) -> Value {
    credentials["accessToken"] = data["access_token"].clone();
    if let Some(token) = data.get("refresh_token")
        && (!refresh || js_truthy(token))
    {
        credentials["refreshToken"] = token.clone();
    }
    credentials["expiryDate"] = crate::lifecycle::token_expiry(data);
    credentials
}

pub fn refresh(c: &Value, policy: crate::lifecycle::Refresh) -> Result<Option<Value>> {
    refresh_at(TOKEN, c, policy)
}
pub(super) fn refresh_at(
    endpoint: &str,
    c: &Value,
    policy: crate::lifecycle::Refresh,
) -> Result<Option<Value>> {
    if !policy.due(c.get("expiryDate"), false) || !js_truthy(&c["refreshToken"]) {
        return Ok(None);
    }
    let data = exchange(
        endpoint,
        json!({"grant_type":"refresh_token","refresh_token":c["refreshToken"]}),
    )?;
    Ok(Some(apply_tokens(c.clone(), &data, true)))
}
pub fn renew(a: &Args, id: &str, c: &Value) -> Result<Value> {
    eprintln!("\nRe-authenticating {} / {id}...", a.arg(0)?);
    let next = profiles::renew_via_setup(a, id, &[])?;
    eprintln!("  Done ({})", js_field(&next, "siteUrl"));
    Ok(replace_grant(c, next))
}

pub(super) fn replace_grant(existing: &Value, next: Value) -> Value {
    // A new sign-in can select a different site or account. Only a
    // refresh of the same grant may reuse its previous refresh token.
    let mut metadata = existing.clone();
    if let Some(fields) = metadata.as_object_mut() {
        fields.remove("refreshToken");
        fields.remove("siteUrl");
    }
    profiles::merge_renewal(&metadata, next)
}

fn initial_at(
    token: &str,
    resources: &str,
    svc: &str,
    code: &str,
    redirect: &str,
) -> Result<Value> {
    let tokens = exchange(
        token,
        json!({"grant_type":"authorization_code","code":code,"redirect_uri":redirect}),
    )?;
    let access = text(&tokens, "access_token");
    let res = client::request(
        &client::agent(),
        "GET",
        resources,
        Some(access),
        &Value::Null,
    )?;
    let data = response(
        res,
        "get accessible resources",
        client::Payload::Rows(SITE_FIELDS),
        &[access],
        |raw| {
            // Only these three fields participate in site selection. Validate the
            // full response even when unrelated metadata exceeds decoder limits.
            parse_bounded(raw.as_bytes()).or_else(|error| {
                Rows(SITE_FIELDS)
                    .read(raw.trim_start_matches([' ', '\t', '\r', '\n']))
                    .map_err(|_| error)
            })
        },
    )?;
    if data.is_null() {
        return Err(js_missing_object(Some(&data), "sites.length"));
    }
    let sites = data.as_array().ok_or_else(|| Error(
        "UNKNOWN_ERROR",
        "sites.map is not a function. (In 'sites.map((site) => ({ value: site.id, label: `${site.name} (${site.url})` }))', 'sites.map' is undefined)".into(),
    ))?;
    for site in sites {
        if site.is_null() {
            let field = if sites.len() == 1 {
                "selectedSite.id"
            } else {
                "site.id"
            };
            return Err(js_missing_object(Some(site), field));
        }
        // Bun builds every prompt label before asking, but skips a single choice.
        if sites.len() > 1 {
            check_interpolation(&site["name"])?;
            check_interpolation(&site["url"])?;
        }
    }
    let product = if svc == "jira" { "Jira" } else { "Confluence" };
    let site = match sites.as_slice() {
        [] => {
            return Err(config(format!(
                "No accessible {product} sites found. Make sure your app has the correct permissions.\nSuggestion: Check that your Atlassian account can open a {product} site, then try again"
            )));
        }
        [site] => site,
        _ => setup::select_by_id(&format!("{product} site"), sites, |site| {
            format!("{} ({})", js_field(site, "name"), js_field(site, "url"))
        })?,
    };
    if matches!(text(site, "id"), "" | "." | "..") {
        return Err(config("Invalid Atlassian cloudId"));
    }
    // The setup flow starts the lifetime after interactive site selection.
    let mut credentials = apply_tokens(json!({"cloudId":site["id"]}), &tokens, false);
    if let Some(url) = site.get("url") {
        credentials["siteUrl"] = url.clone();
    }
    Ok(credentials)
}
pub fn setup(a: &Args) -> Result<profiles::SetupResult> {
    #[cfg(test)]
    if let Some(base) = fixture_base() {
        return setup_at(
            a,
            &format!("{base}/oauth/token"),
            &format!("{base}/oauth/token/accessible-resources"),
        );
    }
    setup_at(a, TOKEN, SITES)
}
pub(super) fn setup_at(a: &Args, token: &str, sites: &str) -> Result<profiles::SetupResult> {
    let svc = if a.path[0] == "profile" {
        a.arg(0)?
    } else {
        &a.path[0]
    };
    if !a.has("renewal") {
        let product = if svc == "jira" { "JIRA" } else { "Confluence" };
        eprintln!("\n{product} OAuth Setup\n");
    }
    let scopes = if svc == "jira" {
        "read:jira-work write:jira-work read:me offline_access"
    } else {
        "read:page:confluence write:page:confluence read:space:confluence read:comment:confluence write:comment:confluence search:confluence read:me offline_access"
    };
    let (id, _) = crate::oauth::desktop::ATLASSIAN.registration()?;
    let (code, redirect) = crate::oauth::authorize(
        "Atlassian",
        a.has("no-browser"),
        9999,
        "https://auth.atlassian.com/authorize",
        vec![
            ("audience", "api.atlassian.com".into()),
            ("client_id", id),
            ("scope", scopes.into()),
            ("response_type", "code".into()),
            ("prompt", "consent".into()),
        ],
    )?;
    let c = initial_at(token, sites, svc, &code, &redirect)?;
    let site = interpolate_field(&c, "siteUrl")?;
    if a.has("renewal") {
        // Renewal keeps the profile name, so it never derives a hostname.
        return Ok(profiles::SetupResult::from_suggestion(None, c, None));
    }
    eprintln!("\nAuthorized for site: {site}\n");
    let url = url::Url::parse(&site).map_err(|_| Error("UNKNOWN_ERROR", "Invalid URL".into()))?;
    Ok(profiles::SetupResult::new(
        url.host_str()
            .ok_or_else(|| config("Invalid site hostname"))?,
        c,
        Some(if svc == "jira" {
            "Test with: agentio jira projects"
        } else {
            "Test with: agentio confluence spaces"
        }),
    ))
}
