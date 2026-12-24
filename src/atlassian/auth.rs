use super::*;

const TOKEN: &str = "https://auth.atlassian.com/oauth/token";
const SITES: &str = "https://api.atlassian.com/oauth/token/accessible-resources";

fn setting(k: &str) -> Result<String> {
    std::env::var(k)
        .ok()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| config(format!("Set {k} for Atlassian OAuth")))
}

fn response(
    mut res: ureq::http::Response<ureq::Body>,
    operation: &str,
    private: &[&str],
) -> Result<Value> {
    let success = res.status().is_success();
    let mut body = res
        .body_mut()
        .with_config()
        .limit(4 * 1024 * 1024)
        .read_to_string()
        .map_err(|_| Error("API_ERROR", "Cannot read Atlassian response".into()))?;
    if !success {
        for value in private.iter().filter(|s| !s.is_empty()) {
            body = body.replace(value, "[redacted]");
        }
        return Err(Error(
            "UNKNOWN_ERROR",
            format!("Failed to {operation}: {body}"),
        ));
    }
    serde_json::from_str(&body).map_err(|_| Error("API_ERROR", "Invalid Atlassian response".into()))
}

fn exchange(endpoint: &str, mut credentials: Value, mut grant: Value) -> Result<Value> {
    let refresh = grant["grant_type"] == "refresh_token";
    grant["client_id"] = setting("AGENTIO_ATLASSIAN_CLIENT_ID")?.into();
    grant["client_secret"] = setting("AGENTIO_ATLASSIAN_CLIENT_SECRET")?.into();
    let res = services::request_raw("POST", endpoint, None, grant.clone())?;
    let operation = if refresh {
        "refresh token"
    } else {
        "exchange code for tokens"
    };
    let data = response(
        res,
        operation,
        &[
            text(&grant, "client_secret"),
            text(&grant, "refresh_token"),
            text(&grant, "code"),
        ],
    )?;
    if text(&data, "access_token").is_empty() {
        return Err(Error("AUTH_FAILED", "Missing Atlassian token".into()));
    }
    credentials["accessToken"] = data["access_token"].clone();
    if !text(&data, "refresh_token").is_empty() {
        credentials["refreshToken"] = data["refresh_token"].clone()
    }
    let expires = data["expires_in"]
        .as_i64()
        .unwrap_or(3600)
        .checked_mul(1000)
        .and_then(|ms| chrono::Utc::now().timestamp_millis().checked_add(ms))
        .ok_or_else(|| config("Invalid Atlassian token lifetime"))?;
    credentials["expiryDate"] = expires.into();
    Ok(credentials)
}
pub fn refresh(c: &Value, policy: crate::lifecycle::Refresh) -> Result<Option<Value>> {
    refresh_at(TOKEN, c, policy)
}
pub(super) fn refresh_at(
    endpoint: &str,
    c: &Value,
    policy: crate::lifecycle::Refresh,
) -> Result<Option<Value>> {
    if !policy.due(c["expiryDate"].as_i64(), false) || text(c, "refreshToken").is_empty() {
        return Ok(None);
    }
    exchange(
        endpoint,
        c.clone(),
        json!({"grant_type":"refresh_token","refresh_token":c["refreshToken"]}),
    )
    .map(Some)
}
pub fn renew(a: &Args, id: &str, c: &Value) -> Result<Value> {
    eprintln!("\nRe-authenticating {} / {id}...", a.arg(0)?);
    let next = profiles::renew_via_setup(a, id, &[])?;
    eprintln!("  Done ({})", text(&next, "siteUrl"));
    Ok(profiles::merge_renewal(c, next))
}

fn initial_at(
    token: &str,
    resources: &str,
    svc: &str,
    code: &str,
    redirect: &str,
) -> Result<Value> {
    let mut credentials = exchange(
        token,
        json!({}),
        json!({"grant_type":"authorization_code","code":code,"redirect_uri":redirect}),
    )?;
    let access = text(&credentials, "accessToken");
    let res = services::request_raw("GET", resources, Some(access), Value::Null)?;
    let data = response(res, "get accessible resources", &[access])?;
    let sites = data
        .as_array()
        .ok_or_else(|| config("Invalid Atlassian site list"))?;
    let product = if svc == "jira" { "Jira" } else { "Confluence" };
    let site = match sites.as_slice() {
        [] => {
            return Err(config(format!(
                "No accessible {product} sites found. Make sure your app has the correct permissions.\nSuggestion: Check that your Atlassian account can open a {product} site, then try again"
            )));
        }
        [site] => site,
        _ => {
            let choices = sites
                .iter()
                .map(|site| format!("{} ({})", text(site, "name"), text(site, "url")))
                .collect::<Vec<_>>();
            &sites[select(&format!("{product} site"), &choices)?]
        }
    };
    if matches!(text(site, "id"), "" | "." | "..") {
        return Err(config("Invalid Atlassian cloudId"));
    }
    credentials["cloudId"] = site["id"].clone();
    credentials["siteUrl"] = site["url"].clone();
    Ok(credentials)
}
pub fn setup(store: &mut dyn profiles::Target, a: &Args) -> Result<()> {
    setup_at(store, a, TOKEN, SITES)
}
pub(super) fn setup_at(
    store: &mut dyn profiles::Target,
    a: &Args,
    token: &str,
    sites: &str,
) -> Result<()> {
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
    let id = setting("AGENTIO_ATLASSIAN_CLIENT_ID")?;
    setting("AGENTIO_ATLASSIAN_CLIENT_SECRET")?;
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
    let site = text(&c, "siteUrl");
    if !a.has("renewal") {
        eprintln!("\nAuthorized for site: {site}\n")
    }
    let url = url::Url::parse(site).map_err(|_| config("Invalid site URL"))?;
    profiles::add(
        store,
        a,
        svc,
        url.host_str()
            .ok_or_else(|| config("Invalid site hostname"))?,
        c,
        Some(if svc == "jira" {
            "Test with: agentio jira projects"
        } else {
            "Test with: agentio confluence spaces"
        }),
    )?;
    Ok(())
}
