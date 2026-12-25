use super::*;

pub(crate) fn prepare(a: &mut Args) -> Result<()> {
    if a.path != ["slack", "send"] {
        return Ok(());
    }
    let message = a.pos.first().filter(|s| !s.is_empty());
    let content = if let Some(source) = a.get("json") {
        if message.is_some() {
            return Err(invalid(
                "Cannot use both text message and --json option\nSuggestion: Use either: agentio slack send \"text\" OR agentio slack send --json file.json",
            ));
        }
        let raw = if source == "true" {
            let raw = crate::ask::stdin()?;
            if raw.is_empty() {
                return Err(invalid(
                    "No JSON provided via stdin\nSuggestion: Pipe JSON content: cat message.json | agentio slack send --json",
                ));
            }
            raw
        } else {
            std::fs::read_to_string(source).map_err(|_|invalid(format!("Failed to read JSON file: {source}\nSuggestion: Check that the file exists and is readable")))?
        };
        let value: Value = serde_json::from_str(&raw).map_err(|e| {
            invalid(format!(
                "Invalid JSON: JSON Parse error: {}\nSuggestion: Check that the JSON is valid",
                json_error(&raw, &e)
            ))
        })?;
        value.to_string()
    } else {
        let text = match message {
            Some(s) => s.clone(),
            None => crate::ask::stdin()?,
        };
        if text.is_empty() {
            return Err(invalid(
                "Message is required. Provide as argument or pipe via stdin.",
            ));
        }
        text
    };
    a.pos = vec![content];
    Ok(())
}

pub(super) fn webhook(url: &str, payload: Value, checking: bool) -> Result<()> {
    if !url.starts_with("https://") {
        return Err(invalid(
            "Invalid webhook URL - must be HTTPS\nSuggestion: Check the webhook URL configuration",
        ));
    }
    let mut r=crate::services::request_raw("POST",&endpoint(url),None,payload).map_err(|_|{
        if checking{Error("API_ERROR","Failed to validate webhook\nSuggestion: Check that the URL is correct and accessible".into())}
        else{Error("NETWORK_ERROR","Webhook request failed: Cannot reach Slack\nSuggestion: Verify the webhook URL is correct and accessible".into())}
    })?;
    if r.status().is_success() {
        return Ok(());
    }
    let status = r.status().as_u16();
    let detail = r
        .body_mut()
        .read_to_string()
        .unwrap_or_default()
        .replace(url, "[webhook]");
    if checking {
        return Err(Error(
            "API_ERROR",
            format!(
                "Webhook validation failed: {status} {detail}\nSuggestion: Check the webhook URL and try again"
            ),
        ));
    }
    Err(Error(
        errors::http(status),
        format!(
            "Failed to send message via webhook: {status} {detail}\nSuggestion: Check that the webhook URL is valid and the app has permission to post"
        ),
    ))
}

fn target(api: &Api, key: &str) -> Result<(String, String)> {
    if ident(key, "CGD") {
        return Ok((key.into(), key.into()));
    }
    if key.starts_with('@') || channels::is_user(key) {
        let key = key.strip_prefix('@').unwrap_or(key).trim();
        if key.is_empty() {
            return Err(invalid("A member handle is required after @"));
        }
        let user = if channels::is_user(key) {
            api.member(key)?
        } else {
            let users = api.users()?;
            let wanted = key.to_lowercase();
            let matches = ["name", "displayName"]
                .iter()
                .map(|field| {
                    users
                        .iter()
                        .filter(|u| u["deleted"] != true && text(u, field).to_lowercase() == wanted)
                        .collect::<Vec<_>>()
                })
                .find(|v| !v.is_empty())
                .unwrap_or_default();
            match matches.as_slice() {
                [] => {
                    return Err(Error(
                        "NOT_FOUND",
                        format!(
                            "No workspace member has the handle @{key}\nSuggestion: Use their email address or user id instead; see: agentio slack users list"
                        ),
                    ));
                }
                [user] => (*user).clone(),
                _ => {
                    return Err(invalid(format!(
                        "@{key} matches {} members: {}\nSuggestion: Pass the user id or email address of the one you mean",
                        matches.len(),
                        matches
                            .iter()
                            .map(|u| text(u, "id"))
                            .collect::<Vec<_>>()
                            .join(", ")
                    )));
                }
            }
        };
        let opened = api.call("conversations.open", json!({"users":user["id"]}))?;
        return Ok((
            text(&opened["channel"], "id").into(),
            format!("@{}", text(&user, "name")),
        ));
    }
    let c = api.channel(key)?;
    Ok((text(&c, "id").into(), format!("#{}", text(&c, "name"))))
}

pub(super) fn run(ctx: &Context, api: &Api) -> Result<()> {
    let a = ctx.args;
    let raw = a.arg(0)?;
    let payload: Value = if a.has("json") {
        serde_json::from_str(raw).map_err(|_| invalid("Invalid JSON payload"))?
    } else {
        json!({"text":raw})
    };
    let is_block = a.has("json")
        && !matches!(&payload, Value::Null | Value::Bool(false))
        && payload != ""
        && payload != 0;
    if ctx.credentials["type"] == "webhook" {
        if a.get("channel").is_some_and(|s| !s.is_empty()) {
            return Err(invalid(
                "A webhook posts only to its own channel, so it takes no --channel\nSuggestion: Use a user-token profile for --channel: agentio slack send --profile <token profile> --channel <target>",
            ));
        }
        webhook(
            text(ctx.credentials, "webhookUrl"),
            if payload.is_null() {
                json!({})
            } else {
                payload
            },
            false,
        )?;
        println!("Message sent")
    } else {
        let key = a.get("channel").unwrap_or_default().trim();
        if key.is_empty() {
            return Err(invalid(
                "A user-token profile needs --channel to know where to post\nSuggestion: Pass --channel with a channel (#name or C…) or a member (@handle, email or U…)",
            ));
        }
        let (id, label) = target(api, key)?;
        let mut params = json!({"channel":id});
        match payload {
            Value::Object(map) => {
                for (k, v) in map {
                    if k != "channel" && !v.is_null() {
                        params[k] = v
                    }
                }
            }
            Value::Array(values) => {
                for (i, v) in values.into_iter().enumerate() {
                    if !v.is_null() {
                        params[i.to_string()] = v
                    }
                }
            }
            Value::String(s) if is_block => {
                for (i, c) in s.chars().enumerate() {
                    params[i.to_string()] = c.to_string().into()
                }
            }
            _ if !is_block => params["text"] = "".into(),
            _ => (),
        }
        let result = api.call("chat.postMessage", params)?;
        println!("Message sent");
        let channel = text(&result, "channel");
        if !channel.is_empty() {
            if channel == label {
                println!("Channel: {channel}")
            } else {
                println!("Channel: {channel} ({label})")
            }
        }
        opt(&result, "ts", "Timestamp")
    }
    if is_block {
        println!("Type: Block Kit payload")
    }
    Ok(())
}
