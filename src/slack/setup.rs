use super::*;
use crate::{cli::setup::ask, webhook::Webhook};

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
    let token = ask(&json!({"label":"User OAuth Token","kind":"secret"}))?;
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
    let auth = Api::new(BASE, Auth::User(token.as_str().into())).auth_test(decode::SETUP)?;
    let team = decode::required(auth.get("team"), "name.toLowerCase")?;
    let slug = decode::lowercase(team, "name.toLowerCase")?
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let mut credentials = json!({"type":"token","token":token});
    for (source, key) in [
        ("team_id", "teamId"),
        ("team", "teamName"),
        ("user", "userName"),
    ] {
        if let Some(value) = auth.get(source) {
            credentials[key] = value.clone();
        }
    }
    Ok((
        credentials,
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
    let mut questions = crate::cli::setup::Questions::default();
    let url = Webhook::Slack.ask(&mut questions)?;
    let channel = questions.ask(
        &json!({"label":"Channel name","kind":"text","required":false,"help":"Only for display; also the default profile name"}),
    )?;
    let mut credentials = json!({"type":"webhook","webhookUrl":url});
    if channel.is_empty() {
        return Ok((credentials, "webhook".into()));
    }
    credentials["channelName"] = channel.clone().into();
    Ok((credentials, channel))
}

pub fn setup(a: &Args) -> Result<profiles::SetupResult> {
    let token = a.has("token")
        || ask(&json!({
            "label":"Profile type","kind":"choice","default":"webhook",
            "choices":[
                {"value":"webhook","label":"Incoming webhook (send messages to one channel)"},
                {"value":"token","label":"User token (manage and read as you)"}
            ]
        }))? == "token";
    let (credentials, default) = if token {
        user_profile()?
    } else {
        webhook_profile()?
    };
    let info = if token {
        format!(
            "Signed in as {} in {}. Test with: agentio slack users list",
            interpolate_field(&credentials, "userName")?,
            js_field(&credentials, "teamName")
        )
    } else {
        "Test with: agentio slack send \"Hello from agentio\"".into()
    };
    Ok(profiles::SetupResult::new(
        &default,
        credentials,
        Some(&info),
    ))
}
