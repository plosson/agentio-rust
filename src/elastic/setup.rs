use super::*;
use std::io::IsTerminal;

fn secret(a: &Args, key: &str, label: &str, required: bool) -> Result<String> {
    let s = match a.get(key) {
        Some(s) => s.trim().to_owned(),
        None => prompt(&format!("? {label}"), true)?,
    };
    if required && s.is_empty() {
        return Err(invalid(format!("{label} is required")));
    }
    Ok(s)
}

pub fn setup(store: &mut dyn crate::profiles::Target, a: &Args) -> Result<()> {
    let flags = ["es", "kibana", "cloud"]
        .iter()
        .any(|name| a.has(&format!("{name}-url")) || a.has(&format!("{name}-api-key")));
    let choice = if flags {
        None
    } else if !std::io::stdin().is_terminal() {
        Some(0) // The connection selector defaults to Elasticsearch.
    } else {
        let options = [
            "Elasticsearch: search and documents, on Elastic Cloud or your own server",
            "Elastic Cloud API: your deployments and projects",
            "Kibana: its API",
            "Several of these, in one profile",
        ]
        .map(String::from);
        Some(select("What do you want to connect?", &options)?)
    };
    let mut credentials = json!({});
    for (endpoint, flag, index) in [(Endpoint::Search, "es", 0), (Endpoint::Kibana, "kibana", 2)] {
        let label = endpoint.label();
        let key = format!("{flag}-api-key");
        let required = choice == Some(index);
        let raw = match a.get(&format!("{flag}-url")) {
            Some(s) => s.trim().to_owned(),
            None if required || choice == Some(3) => {
                let domain = if flag == "es" { "es" } else { "kb" };
                if required {
                    eprintln!("For example https://my-cluster.{domain}.eu-west-1.aws.elastic.cloud")
                } else {
                    eprintln!(
                        "For example https://my-cluster.{domain}.example.com; leave empty to skip"
                    )
                }
                eprint!("? {label} URL: ");
                let mut line = String::new();
                if std::io::stdin().read_line(&mut line)? == 0 {
                    eprintln!()
                }
                line.trim().to_owned()
            }
            None => String::new(),
        };
        if raw.is_empty() && !required {
            if a.has(&key) {
                return Err(invalid(format!(
                    "{label} API key given without {label} URL\nSuggestion: Add the {label} URL"
                )));
            }
            continue;
        }
        let url = server_answer(&format!("{label} URL"), &raw)?;
        let key = secret(a, &key, &format!("{label} API key"), true)?;
        credentials[endpoint.name()] = json!({"url":url,"apiKey":key});
    }
    let cloud_key = if a.has("cloud-api-key") || matches!(choice, Some(1 | 3)) {
        secret(
            a,
            "cloud-api-key",
            "Elastic Cloud API key",
            choice == Some(1),
        )?
    } else {
        String::new()
    };
    if !cloud_key.is_empty() {
        let url = server_answer(
            "Elastic Cloud API URL",
            a.get("cloud-url")
                .unwrap_or("https://api.elastic-cloud.com"),
        )?;
        credentials["cloud"] = json!({"url":url,"apiKey":cloud_key});
    } else if a.has("cloud-url") {
        return Err(invalid(
            "Elastic Cloud API URL given without an Elastic Cloud API key\nSuggestion: Add --cloud-api-key",
        ));
    }
    if credentials == json!({}) {
        return Err(invalid(
            "No connection given\nSuggestion: Give an Elasticsearch URL, a Kibana URL or an Elastic Cloud API key",
        ));
    }
    let mut labels = Vec::new();
    for endpoint in ENDPOINTS {
        if credentials[endpoint.name()].is_object() {
            let url = endpoint.check(&credentials)?;
            let label = endpoint.label();
            labels.push(label);
            eprintln!("{label} answers at {url}")
        }
    }
    crate::profiles::add(
        store,
        a,
        "elastic",
        "default",
        credentials,
        Some(&format!("Elastic profile saved: {}", labels.join(", "))),
    )?;
    Ok(())
}
