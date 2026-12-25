use super::*;
pub(super) fn http(status: u16) -> &'static str {
    match status {
        401 => "AUTH_FAILED",
        403 => "PERMISSION_DENIED",
        404 => "NOT_FOUND",
        429 => "RATE_LIMITED",
        _ => "API_ERROR",
    }
}
pub(super) fn response(method: &str, data: &Value) -> Error {
    let raw = data["error"].as_str().unwrap_or("unknown_error");
    let mut error=match raw{
        "not_authed"=>Error("AUTH_FAILED","Slack received no token".into()),
        "invalid_auth"=>Error("AUTH_FAILED","Slack refused the token\nSuggestion: Check the token, then run: agentio slack profile add".into()),
        "token_revoked"=>Error("AUTH_FAILED","The Slack token was revoked\nSuggestion: Reinstall the Slack app, then run: agentio slack profile add".into()),
        "token_expired"=>Error("AUTH_EXPIRED","The Slack token expired\nSuggestion: Turn off token rotation in the Slack app, reinstall it, then run: agentio slack profile add".into()),
        "account_inactive"=>Error("AUTH_FAILED","The Slack account behind the token is deactivated".into()),
        "not_allowed_token_type"=>Error("AUTH_FAILED","Slack does not accept this kind of token here\nSuggestion: Use the User OAuth Token (xoxp-), not the bot token".into()),
        "users_not_found"=>Error("NOT_FOUND","No Slack user has this email address".into()),
        "user_not_found"=>Error("NOT_FOUND","No Slack user has this id".into()),
        "ratelimited"=>Error("RATE_LIMITED","Slack rate limit reached\nSuggestion: Wait a minute and try again".into()),
        "channel_not_found"=>Error("NOT_FOUND","No channel with this id is visible to you\nSuggestion: Private channels are visible only to their members".into()),
        "name_taken"=>Error("INVALID_PARAMS","A channel with this name already exists, perhaps archived or private".into()),
        "restricted_action"=>Error("PERMISSION_DENIED","A workspace setting does not let you do this".into()),
        "is_archived"=>Error("INVALID_PARAMS","The channel is archived".into()),
        "not_in_channel"=>Error("PERMISSION_DENIED","You must be a member of the channel to do this".into()),
        "cant_invite_self"=>Error("INVALID_PARAMS","You cannot invite yourself".into()),
        "cant_kick_self"=>Error("INVALID_PARAMS","You cannot uninvite yourself; leave the channel in Slack instead".into()),
        "cant_archive_general"=>Error("INVALID_PARAMS","The workspace's general channel cannot be archived".into()),
        "cant_leave_general"=>Error("INVALID_PARAMS","Nobody can leave the workspace's general channel".into()),
        "last_member"=>Error("INVALID_PARAMS","You are the last member of this private channel, so you cannot leave it".into()),
        "cant_kick_from_general"=>Error("INVALID_PARAMS","Nobody can be removed from the workspace's general channel".into()),
        "ura_max_channels"=>Error("INVALID_PARAMS","A single-channel guest cannot join a second channel".into()),
        "user_is_restricted"=>Error("PERMISSION_DENIED","A guest cannot be invited here".into()),
        "user_is_ultra_restricted"=>Error("INVALID_PARAMS","A single-channel guest cannot join a second channel".into()),
        "thread_not_found"=>Error("NOT_FOUND","The thread is gone, perhaps deleted".into()),
        "file_not_found"=>Error("NOT_FOUND","No canvas or file with this id is visible to you".into()),
        "file_deleted"=>Error("NOT_FOUND","The canvas was deleted".into()),
        "canvas_not_found"=>Error("NOT_FOUND","No canvas with this id is visible to you".into()),
        "canvas_deleted"=>Error("NOT_FOUND","The canvas was deleted".into()),
        "canvas_creation_failed"=>Error("API_ERROR","Slack could not create a canvas from this Markdown\nSuggestion: Check the Markdown: headings, lists, links and mentions such as ![](@U123) are supported".into()),
        "canvas_editing_failed"=>Error("API_ERROR","Slack could not apply this Markdown to the canvas\nSuggestion: Check the Markdown: headings, lists, links and mentions such as ![](@U123) are supported".into()),
        "channel_canvas_already_exists"=>Error("INVALID_PARAMS","This channel already has a canvas\nSuggestion: Replace its content with: agentio slack canvases set #<channel>".into()),
        "canvas_disabled_user_team"=>Error("PERMISSION_DENIED","Canvases are turned off in this workspace".into()),
        "team_tier_cannot_create_channel_canvases"=>Error("PERMISSION_DENIED","This workspace's plan does not allow channel canvases".into()),
        "missing_scope"=>{
            let needed=data["needed"].as_str().unwrap_or("unknown");
            Error("PERMISSION_DENIED",format!("The Slack token lacks the {needed} scope for {method}\nSuggestion: Add {needed} under User Token Scopes in your Slack app, reinstall it, then run: agentio slack profile add"))
        }
        _=>Error("API_ERROR",format!("Slack {method} failed: {raw}"))
    };
    // History collection distinguishes recoverable failures by Slack's code.
    if matches!(
        method,
        "conversations.history" | "conversations.replies" | "search.messages"
    ) {
        error.0 = match raw {
            "thread_not_found" | "channel_not_found" => "SLACK_GONE",
            "not_in_channel" => "SLACK_NOT_MEMBER",
            "missing_scope" => "SLACK_SCOPE",
            _ => error.0,
        }
    }
    error
}
