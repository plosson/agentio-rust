use super::*;
use std::io::IsTerminal;

fn user_profile() -> Result<(Value, String)> {
    eprintln!(
        r#"
Slack User Token Setup

1. Go to https://api.slack.com/apps?new_app=1, click "Create an app", then "Blank app"
2. In OAuth & Permissions, add these User Token Scopes (not Bot Token Scopes):
   users:read, users:read.email, channels:read, groups:read, im:read, mpim:read, channels:manage, groups:write, channels:write.invites, groups:write.invites, channels:write, chat:write, im:write, channels:history, groups:history, im:history, mpim:history, canvases:read, canvases:write, files:read, search:read
3. Click "Install to Workspace", signed in as a workspace admin
4. Copy the User OAuth Token (starts with xoxp-)
"#
    );
    let token = prompt("? User OAuth Token", true)?;
    if token.is_empty() {
        return Err(invalid("User OAuth Token is required"));
    }
    if token.starts_with("xoxb-") {
        return Err(invalid(
            "This is a bot token (xoxb-)\nSuggestion: Admin commands act as you: copy the User OAuth Token (xoxp-) from OAuth & Permissions",
        ));
    }
    if !token
        .strip_prefix("xoxp-")
        .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
    {
        return Err(invalid(
            "A Slack user token starts with xoxp-\nSuggestion: Copy the User OAuth Token from your Slack app, under OAuth & Permissions",
        ));
    }
    let auth = Api::new(BASE, &token).call("auth.test", json!({}))?;
    let slug = text(&auth, "team")
        .to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    Ok((
        json!({"type":"token","token":token,"teamId":auth["team_id"],"teamName":auth["team"],"userName":auth["user"]}),
        if slug.is_empty() {
            "workspace".into()
        } else {
            slug
        },
    ))
}

fn webhook_profile() -> Result<(Value, String)> {
    eprintln!(
        r#"
Slack Webhook Setup

1. Go to https://api.slack.com/apps and create a new app (or use existing)
2. Enable "Incoming Webhooks" in Features
3. Click "Add New Webhook to Workspace" and select a channel
4. Copy the Webhook URL
"#
    );
    let url = prompt("? Webhook URL", true)?;
    if url.is_empty() {
        return Err(invalid("Webhook URL is required"));
    }
    if !url.starts_with("https://hooks.slack.com/") {
        return Err(invalid(
            "Invalid Slack webhook URL\nSuggestion: URL should start with https://hooks.slack.com/",
        ));
    }
    send::webhook(&url, json!({"text":"Test message from agentio"}), true)?;
    eprintln!("Only for display; also the default profile name");
    let channel = prompt("? Channel name", false)?;
    let mut credentials = json!({"type":"webhook","webhookUrl":url});
    if channel.is_empty() {
        return Ok((credentials, "webhook".into()));
    }
    credentials["channelName"] = channel.clone().into();
    Ok((credentials, channel))
}

pub fn setup(store: &mut dyn profiles::Target, a: &Args) -> Result<()> {
    let token = a.has("token")
        || std::io::stdin().is_terminal()
            && select(
                "Profile type",
                &[
                    "Incoming webhook (send messages to one channel)".into(),
                    "User token (manage and read as you)".into(),
                ],
            )? == 1;
    let (credentials, default) = if token {
        user_profile()?
    } else {
        webhook_profile()?
    };
    let info = if token {
        format!(
            "Signed in as {} in {}. Test with: agentio slack users list",
            text(&credentials, "userName"),
            text(&credentials, "teamName")
        )
    } else {
        "Test with: agentio slack send \"Hello from agentio\"".into()
    };
    profiles::add(store, a, "slack", &default, credentials, Some(&info))?;
    Ok(())
}
