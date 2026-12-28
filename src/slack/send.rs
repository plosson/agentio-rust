use super::*;

pub(crate) fn prepare(a: &mut Args) -> Result<()> {
    if a.path != ["slack", "send"] {
        return Ok(());
    }
    let message = a.pos.first().filter(|s| !s.is_empty());
    let content = if let Some(source) = a.get("json") {
        crate::webhook::read_payload(a, source)?
    } else {
        let text = match message {
            Some(s) => s.clone(),
            None => read_stdin()?.unwrap_or_default(),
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

// Bun constructs URLSearchParams inside the request's network error handler.
fn form_id(record: &Value, method: &str) -> Result<String> {
    interpolate_field(record, "id")
        .map(|id| id.into_owned())
        .map_err(|_| errors::offline(method))
}

fn target(api: &Api, key: &str) -> Result<(String, String)> {
    if ident(key, "CGD") {
        return Ok((key.into(), key.into()));
    }
    if key.starts_with('@') || channels::is_user(key) {
        let key = key.strip_prefix('@').unwrap_or(key).trim_matches(js_space);
        if key.is_empty() {
            return Err(invalid("A member handle is required after @"));
        }
        let user = if channels::is_user(key) {
            api.member(key)?
        } else {
            let users = api.users()?;
            let wanted = key.to_lowercase();
            // Look at every active username before considering display
            // names. A malformed record must not hide an ambiguous match.
            let mut matches = Vec::new();
            for (field, expression) in [
                ("name", "u.name.toLowerCase"),
                ("displayName", "u.displayName?.toLowerCase"),
            ] {
                for user in users.iter().filter(|u| u["deleted"] != true) {
                    if field == "displayName" && user[field].is_null() {
                        continue;
                    }
                    let value = decode::required(user.get(field), expression)?;
                    if decode::lowercase(value, expression)? == wanted {
                        matches.push(user);
                    }
                }
                if !matches.is_empty() {
                    break;
                }
            }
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
                    let ids = matches.iter().map(|u| u["id"].clone()).collect::<Vec<_>>();
                    for id in &ids {
                        check_interpolation(id)?;
                    }
                    return Err(invalid(format!(
                        "@{key} matches {} members: {}\nSuggestion: Pass the user id or email address of the one you mean",
                        matches.len(),
                        js_join(&ids, ", ")
                    )));
                }
            }
        };
        let id = form_id(&user, "conversations.open")?;
        let opened = api.call("conversations.open", json!({"users":id}))?;
        let channel = decode::required(
            opened.get("channel"),
            r#"(await this.call("conversations.open", { users: user.id })).channel.id"#,
        )?;
        let label = format!("@{}", interpolate_field(&user, "name")?);
        return Ok((form_id(channel, "chat.postMessage")?, label));
    }
    let c = api.channel(key)?;
    let label = format!("#{}", interpolate_field(&c, "name")?);
    Ok((form_id(&c, "chat.postMessage")?, label))
}

// Slack omits literal null fields, but JSON.stringify on a non-finite
// number supplies the string "null". Inspect the original tokens only when
// the parsed object has nulls that need disambiguation.
fn block_fields(raw: &str, payload: &Value, params: &mut Value) -> Result<()> {
    use serde_json::value::RawValue;
    let fields = js_object_fields(payload);
    let fields = fields.as_object().unwrap();
    let mut tokens = std::collections::HashMap::<String, &RawValue>::new();
    if fields.values().any(Value::is_null) {
        let bad = |_| invalid("Invalid JSON payload");
        if payload.is_array() {
            tokens = serde_json::from_str::<Vec<&RawValue>>(raw)
                .map_err(bad)?
                .into_iter()
                .enumerate()
                .map(|(i, v)| (i.to_string(), v))
                .collect();
        } else {
            tokens = serde_json::from_str(raw).map_err(bad)?;
        }
    }
    for (key, value) in fields {
        if matches!(key.as_str(), "channel" | "__proto__")
            || (value.is_null() && tokens.get(key).is_none_or(|v| v.get() == "null"))
        {
            continue;
        }
        params[key] = match value {
            Value::String(_) => value.clone(),
            _ => js_json(value, false).into(),
        };
    }
    Ok(())
}

pub(super) fn run(ctx: &Context, api: &Api) -> Result<()> {
    let a = ctx.args;
    let raw = a.arg(0)?;
    let (payload, is_block) = if a.has("json") {
        crate::webhook::parse_payload(raw)?
    } else {
        (json!({"text":raw}), false)
    };
    if let Auth::Webhook(url) = api.auth {
        if a.get("channel").is_some_and(|s| !s.is_empty()) {
            return Err(invalid(
                "A webhook posts only to its own channel, so it takes no --channel\nSuggestion: Use a user-token profile for --channel: agentio slack send --profile <token profile> --channel <target>",
            ));
        }
        crate::webhook::Webhook::Slack.send(url, payload)?;
        println!("Message sent")
    } else {
        let key = a.get("channel").unwrap_or_default().trim_matches(js_space);
        if key.is_empty() {
            return Err(invalid(
                "A user-token profile needs --channel to know where to post\nSuggestion: Pass --channel with a channel (#name or C…) or a member (@handle, email or U…)",
            ));
        }
        let (id, label) = target(api, key)?;
        let mut params = json!({"channel":id});
        if is_block {
            block_fields(raw, &payload, &mut params)?;
        } else {
            params["text"] = if a.has("json") { "" } else { raw }.into();
        }
        let result = api.call("chat.postMessage", params)?;
        println!("Message sent");
        if js_truthy(&result["channel"]) {
            let channel = interpolate_field(&result, "channel")?;
            if result["channel"] == label {
                println!("Channel: {channel}")
            } else {
                println!("Channel: {channel} ({label})")
            }
        }
        if js_truthy(&result["ts"]) {
            println!("Timestamp: {}", interpolate_field(&result, "ts")?)
        }
    }
    if is_block {
        println!("Type: Block Kit payload")
    }
    Ok(())
}
