use super::*;
use crate::cli::setup::{answer_or_ask, ask};

fn secret(a: &Args, key: &str, label: &str, required: bool) -> Result<String> {
    answer_or_ask(
        &json!({"label":label,"kind":"secret","required":required}),
        a.get(key),
    )
}

pub fn setup(store: &mut dyn crate::profiles::Target, a: &Args) -> Result<()> {
    let flags = ["es", "kibana", "cloud"]
        .iter()
        .any(|name| a.has(&format!("{name}-url")) || a.has(&format!("{name}-api-key")));
    let choice = if flags {
        String::new()
    } else {
        ask(&json!({
            "label":"What do you want to connect?","kind":"choice","default":"elasticsearch",
            "choices":[
                {"value":"elasticsearch","label":"Elasticsearch: search and documents, on Elastic Cloud or your own server"},
                {"value":"cloud","label":"Elastic Cloud API: your deployments and projects"},
                {"value":"kibana","label":"Kibana: its API"},
                {"value":"several","label":"Several of these, in one profile"}
            ]
        }))?
    };
    let mut credentials = json!({});
    for (endpoint, flag, domain) in [
        (Endpoint::Search, "es", "es"),
        (Endpoint::Kibana, "kibana", "kb"),
    ] {
        let label = endpoint.label();
        let key = format!("{flag}-api-key");
        let required = choice == endpoint.name();
        let given = a.get(&format!("{flag}-url"));
        let url = if given.is_some() || required || choice == "several" {
            let help = if required {
                format!("For example https://my-cluster.{domain}.eu-west-1.aws.elastic.cloud")
            } else {
                format!("For example https://my-cluster.{domain}.example.com; leave empty to skip")
            };
            answer_or_ask(
                &json!({"label":format!("{label} URL"),"kind":"url","required":required,"help":help}),
                given,
            )?
        } else {
            String::new()
        };
        if url.is_empty() {
            if a.has(&key) {
                return Err(invalid(format!(
                    "{label} API key given without {label} URL\nSuggestion: Add the {label} URL"
                )));
            }
            continue;
        }
        let key = secret(a, &key, &format!("{label} API key"), true)?;
        credentials[endpoint.name()] = json!({"url":url,"apiKey":key});
    }
    let cloud_key = if a.has("cloud-api-key") || matches!(choice.as_str(), "cloud" | "several") {
        secret(
            a,
            "cloud-api-key",
            "Elastic Cloud API key",
            choice == "cloud",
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
