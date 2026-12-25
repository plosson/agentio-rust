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
