//! Incoming webhook setup and delivery for Slack and Google Chat.
//! An address is a credential. Only the test binary can redirect requests.
use crate::{cli::*, services};
use serde_json::{Value, json};

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Webhook {
    Slack,
    Chat,
}

impl Webhook {
    pub fn ask(self, questions: &mut setup::Questions) -> Result<String> {
        let url = questions.ask(&json!({"label":"Webhook URL","kind":"secret"}))?;
        let (prefix, reason) = match self {
            Self::Slack => (
                "https://hooks.slack.com/",
                "Invalid Slack webhook URL\nSuggestion: URL should start with https://hooks.slack.com/",
            ),
            Self::Chat => (
                "https://chat.googleapis.com/",
                "Not a Google Chat webhook URL\nSuggestion: It starts with https://chat.googleapis.com/",
            ),
        };
        if !url.starts_with(prefix) {
            return Err(invalid(reason));
        }
        self.post(&url, json!({"text":"Test message from agentio"}), true)?;
        Ok(url)
    }

    pub fn send(self, url: &str, payload: Value) -> Result<Value> {
        if !url.starts_with("https://") {
            return Err(invalid(
                "Invalid webhook URL - must be HTTPS\nSuggestion: Check the webhook URL configuration",
            ));
        }
        self.post(url, payload, false)
    }

    fn post(self, url: &str, payload: Value, checking: bool) -> Result<Value> {
        #[cfg(test)]
        let target = match std::env::var("WEBHOOK_FIXTURE") {
            Ok(origin) => {
                assert!(origin.starts_with("http://127.0.0.1:"));
                format!(
                    "{origin}/{}",
                    if self == Self::Chat { "gchat" } else { "slack" }
                )
            }
            Err(_) if self == Self::Slack => crate::slack::endpoint(url),
            _ => url.into(),
        };
        #[cfg(not(test))]
        let target = url.to_owned();
        let body = js_json(&payload, false);
        let reply = services::follow_redirects(
            "POST",
            &target,
            std::time::Duration::from_secs(60),
            services::FETCH_REDIRECT_LIMIT,
            |method, destination, _, remaining| {
                let agent = services::http_agent(remaining);
                if method == "GET" {
                    agent.get(destination).call()
                } else {
                    agent
                        .post(destination)
                        .header("Content-Type", "application/json")
                        .send(body.as_bytes())
                }
                .map_err(|error| {
                    Error(
                        "NETWORK_ERROR",
                        services::fetch_reason(destination, error).unwrap_or_default(),
                    )
                })
            },
        );
        let request_error = |error: Error| {
            if checking {
                return Error("API_ERROR", "Failed to validate webhook\nSuggestion: Check that the URL is correct and accessible".into());
            }
            let detail = match error.1.as_str() {
                "" | "Service request failed" => String::new(),
                msg => format!(": {msg}"),
            };
            Error(
                "NETWORK_ERROR",
                format!(
                    "Webhook request failed{detail}\nSuggestion: Verify the webhook URL is correct and accessible"
                ),
            )
        };
        let mut reply = reply.map_err(request_error)?;
        if reply.status().is_success() {
            // Chat may accept the message without returning a message ID.
            return Ok(if !checking && self == Self::Chat {
                reply
                    .body_mut()
                    .with_config()
                    .limit(10 * 1024 * 1024)
                    .read_to_vec()
                    .ok()
                    .and_then(|bytes| parse_bounded(services::fetch_text(&bytes).as_bytes()).ok())
                    .unwrap_or_default()
            } else {
                Value::Null
            });
        }
        let status = reply.status().as_u16();
        let detail = if checking && self == Self::Chat {
            String::new()
        } else {
            // Setup tolerates an unreadable rejection body. During a send,
            // Bun propagates the read failure as a webhook network error.
            let bytes = match reply.body_mut().with_config().limit(65536).read_to_vec() {
                Ok(bytes) => bytes,
                Err(ureq::Error::BodyExceedsLimit(_)) => Vec::new(),
                Err(_) if checking => Vec::new(),
                Err(error) => {
                    return Err(request_error(Error(
                        "NETWORK_ERROR",
                        services::transport_detail(error)
                            .trim_start_matches(": ")
                            .into(),
                    )));
                }
            };
            let raw = services::fetch_text(&bytes);
            // A provider may echo the secret path or a single query value.
            let mut detail = raw.replace(url, "[webhook]");
            if let Ok(parsed) = url::Url::parse(url) {
                for (key, value) in parsed.query_pairs() {
                    if matches!(key.as_ref(), "key" | "token") && !value.is_empty() {
                        detail = detail.replace(value.as_ref(), "[redacted]");
                    }
                }
                if self == Self::Slack
                    && let Some(secret) = parsed
                        .path_segments()
                        .and_then(|mut segments| segments.next_back())
                        .filter(|s| !s.is_empty())
                {
                    detail = detail.replace(secret, "[redacted]");
                }
            }
            format!(" {detail}")
        };
        if checking {
            return Err(Error(
                "API_ERROR",
                format!(
                    "Webhook validation failed: {status}{detail}\nSuggestion: Check the webhook URL and try again"
                ),
            ));
        }
        let (code, actor) = match self {
            Self::Slack => (services::http_code(status), "app"),
            Self::Chat => ("API_ERROR", "bot"),
        };
        Err(Error(
            code,
            format!(
                "Failed to send message via webhook: {status}{detail}\nSuggestion: Check that the webhook URL is valid and the {actor} has permission to post"
            ),
        ))
    }
}

/// Both send commands read their JSON argument before opening the vault.
pub(crate) fn read_payload(args: &Args, source: &str) -> Result<String> {
    let service = &args.path[0];
    let message = args.pos.first().is_some_and(|s| !s.is_empty());
    if message {
        return Err(invalid(format!(
            "Cannot use both text message and --json option\nSuggestion: Use either: agentio {service} send \"text\" OR agentio {service} send --json file.json"
        )));
    }
    // The string "true" can also be the literal name of a JSON file.
    let bare = args
        .supplied
        .iter()
        .rev()
        .find(|(key, _)| key == "json")
        .is_some_and(|(_, bare)| *bare);
    let raw = if bare {
        let value = read_stdin()?.unwrap_or_default();
        if value.is_empty() {
            return Err(invalid(format!(
                "No JSON provided via stdin\nSuggestion: Pipe JSON content: cat message.json | agentio {service} send --json"
            )));
        }
        value
    } else {
        let bytes = std::fs::read(source).map_err(|_| invalid(format!("Failed to read JSON file: {source}\nSuggestion: Check that the file exists and is readable")))?;
        // Bun readFile(..., "utf-8") replaces malformed sequences and keeps
        // the initial BOM. Only piped text goes through read_stdin's trim.
        String::from_utf8_lossy(&bytes).into_owned()
    };
    // Validate before profile resolution, but keep the input until we know
    // whether it will be sent as JSON or as Slack form fields.
    json_for_output(&raw).map_err(|e| {
        invalid(format!(
            "Invalid JSON: JSON Parse error: {}\nSuggestion: Check that the JSON is valid",
            json_error(&raw, &e)
        ))
    })?;
    Ok(raw)
}

pub(crate) fn parse_payload(raw: &str) -> Result<(Value, bool)> {
    let payload = json_for_output(raw).map_err(|_| invalid("Invalid JSON payload"))?;
    // Literal null selects the empty default message. An overflowing number
    // also serializes as null, but is truthy when Bun selects the message type.
    if payload.is_null() {
        return if raw.trim() == "null" {
            Ok((json!({}), false))
        } else {
            Ok((Value::Null, true))
        };
    }
    let rich = js_truthy(&payload);
    Ok((payload, rich))
}

#[test]
#[ignore = "Docker subprocess for webhook comparisons"]
fn fixture() {
    let args: Vec<String> = serde_json::from_str(&std::env::var("WEBHOOK_ARGS").unwrap()).unwrap();
    assert!(matches!(
        args[0].as_str(),
        "gchat" | "slack" | "profile" | "status"
    ));
    println!("BEGIN OUTPUT");
    crate::cli_main(&args.iter().map(String::as_str).collect::<Vec<_>>());
    std::process::exit(0)
}

#[test]
#[ignore = "Docker with pinned Bun reference"]
fn compare_bun_webhooks() {
    assert!(
        std::process::Command::new("bun")
            .arg("tests/webhooks.ts")
            .env("RUST_TEST_BIN", std::env::current_exe().unwrap())
            .status()
            .unwrap()
            .success()
    )
}
