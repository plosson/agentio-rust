//! Slack uses null and absent lists for empty results. A malformed list
//! must stop pagination before the caller acts on a partial result.
use super::*;

pub(super) enum List {
    Users,
    Channels,
    Conversations,
    History,
    Replies,
    Files,
    Canvases,
}

impl List {
    pub(super) fn read(self, value: &Value) -> Result<&[Value]> {
        let (field, method, callback, access) = match self {
            Self::Users => ("data.members", "map", "toUser", "raw.profile"),
            Self::Channels => ("data.channels", "map", "toChannel", "raw.id"),
            Self::Conversations => ("data.channels", "map", "toConversation", "raw.is_im"),
            Self::History => (
                "data.messages",
                "map",
                r#"(m) => toMessage(m, "history")"#,
                "raw.ts",
            ),
            Self::Replies => (
                "data.messages",
                "filter",
                "(m) => m.ts !== threadTs",
                "m.ts",
            ),
            Self::Files => ("raw.files", "filter", "(f) => !!f.id", "f.id"),
            Self::Canvases => (
                "data.files",
                "filter",
                "(f) => f.filetype === CANVAS_FILETYPE",
                "f.filetype",
            ),
        };
        match value {
            Value::Null => Ok(&[]),
            Value::Array(rows) => non_null(rows, access),
            _ => {
                let call = format!("({field} ?? []).{method}");
                Err(Error(
                    "UNKNOWN_ERROR",
                    format!(
                        "{call} is not a function. (In '{call}({callback})', '{call}' is undefined)"
                    ),
                ))
            }
        }
    }
}

fn non_null<'a>(rows: &'a [Value], access: &str) -> Result<&'a [Value]> {
    if rows.iter().any(Value::is_null) {
        return Err(Error(
            "UNKNOWN_ERROR",
            format!("null is not an object (evaluating '{access}')"),
        ));
    }
    Ok(rows)
}

pub(super) fn matches(value: &Value) -> Result<&[Value]> {
    match value {
        Value::Array(rows) => non_null(rows, "raw.channel"),
        // A string iterates over characters, none of which have a channel.
        Value::Null | Value::String(_) => Ok(&[]),
        Value::Object(_) => Err(Error("UNKNOWN_ERROR", "{} is not iterable".into())),
        _ => Err(Error("UNKNOWN_ERROR", format!("{value} is not iterable"))),
    }
}
