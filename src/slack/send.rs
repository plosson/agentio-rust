use super::*;

pub(crate) fn prepare(a: &mut Args) -> Result<()> {
    if a.path != ["slack", "send"] {
        return Ok(());
    }
    let message = a.pos.first().filter(|s| !s.is_empty());
    let content = if let Some(source) = a.get("json") {
        crate::webhook::read_payload(a, source)?.to_string()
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
        let channel = decode::required(
            opened.get("channel"),
            r#"(await this.call("conversations.open", { users: user.id })).channel.id"#,
        )?;
        return Ok((
            js_field(channel, "id"),
            format!("@{}", js_field(&user, "name")),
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
    let is_block = a.has("json") && crate::webhook::rich(&payload);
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
        if js_truthy(&result["channel"]) {
            let channel = js_field(&result, "channel");
            if result["channel"] == label {
                println!("Channel: {channel}")
            } else {
                println!("Channel: {channel} ({label})")
            }
        }
        if js_truthy(&result["ts"]) {
            println!("Timestamp: {}", js_field(&result, "ts"))
        }
    }
    if is_block {
        println!("Type: Block Kit payload")
    }
    Ok(())
}
