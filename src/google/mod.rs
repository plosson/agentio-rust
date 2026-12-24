pub mod calendar;
pub mod chat;
pub mod files;
pub mod gmail;
pub mod tasks;
use crate::{cli::*, plugins::Context, services};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::{Value, json};
use std::time::Duration;

// Commander passes strings through to JavaScript's parseInt(value, 10).
fn decimal(value: &str) -> Option<i64> {
    let v = value.trim_start();
    let sign = usize::from(v.starts_with(['+', '-']));
    let digits = v[sign..].bytes().take_while(u8::is_ascii_digit).count();
    v[..sign + digits].parse().ok()
}

fn limit(a: &Args, default: i64, cap: i64) -> String {
    match a.get("limit") {
        None => default.to_string(),
        Some(s) => decimal(s)
            .map(|n| n.min(cap).to_string())
            .unwrap_or_else(|| "NaN".into()),
    }
}
pub fn enc(s: &str) -> String {
    const ESC: &AsciiSet = &NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'.')
        .remove(b'_')
        .remove(b'~');
    utf8_percent_encode(s, ESC).to_string()
}
pub fn text<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or_default()
}
pub fn items<'a>(v: &'a Value, k: &str) -> &'a [Value] {
    v[k].as_array().map(Vec::as_slice).unwrap_or_default()
}
pub fn opt(v: &Value, key: &str, label: &str) {
    let s = text(v, key);
    if !s.is_empty() {
        println!("{label}: {s}");
    }
}
pub fn query(path: &str, pairs: &[(&str, String)]) -> String {
    if pairs.is_empty() {
        return path.to_owned();
    }
    format!(
        "{path}?{}",
        pairs
            .iter()
            .map(|(k, v)| format!("{k}={}", enc(v)))
            .collect::<Vec<_>>()
            .join("&")
    )
}
pub struct Client<'a> {
    base: &'a str,
    token: &'a str,
}
impl<'a> Client<'a> {
    pub fn new(ctx: &'a Context, base: &'a str) -> Result<Self> {
        let c = ctx.credentials;
        let token = c["access_token"]
            .as_str()
            .or_else(|| c["accessToken"].as_str())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| Error("AUTH_FAILED", "Missing Google access token".into()))?;
        Ok(Self { base, token })
    }
    fn request(&self, method: &str, path: &str, payload: Value) -> Result<Value> {
        self.request_with_status(method, path, payload)
            .map_err(|(_, err)| err)
    }
    fn request_with_status(
        &self,
        method: &str,
        path: &str,
        payload: Value,
    ) -> std::result::Result<Value, (u16, Error)> {
        let mut response = services::request_raw(
            method,
            &format!("{}{path}", self.base),
            Some(self.token),
            payload,
        )
        .map_err(|e| (0, e))?;
        let status = response.status();
        if status.as_u16() == 204 {
            return Ok(Value::Null);
        }
        let data = response
            .body_mut()
            .with_config()
            .limit(32 * 1024 * 1024)
            .read_json::<Value>();
        if !status.is_success() {
            let message = data
                .ok()
                .and_then(|v| v["error"]["message"].as_str().map(String::from))
                .filter(|s| !s.is_empty() && !s.contains(self.token))
                .unwrap_or_else(|| format!("Service returned HTTP {}", status.as_u16()));
            return Err((
                status.as_u16(),
                Error(
                    if status.as_u16() == 404 {
                        "NOT_FOUND"
                    } else {
                        "API_ERROR"
                    },
                    message,
                ),
            ));
        }
        data.map_err(|_| {
            (
                status.as_u16(),
                Error("API_ERROR", "Invalid JSON response".into()),
            )
        })
    }
    pub fn call(&self, method: &str, path: &str, payload: Value) -> Result<Value> {
        services::request(
            method,
            &format!("{}{path}", self.base),
            Some(self.token),
            payload,
        )
    }
    pub fn get(&self, path: &str) -> Result<Value> {
        self.call("GET", path, Value::Null)
    }
}
fn app() -> Result<(String, String)> {
    let get = |k| {
        std::env::var(k)
            .ok()
            .filter(|v| !v.is_empty())
            .ok_or_else(|| config(format!("Set {k} for the Google desktop OAuth client")))
    };
    Ok((
        get("AGENTIO_GOOGLE_CLIENT_ID")?,
        get("AGENTIO_GOOGLE_CLIENT_SECRET")?,
    ))
}
fn exchange(fields: &[(&str, &str)]) -> Result<Value> {
    let (id, secret) = app()?;
    let mut params = vec![
        ("client_id", id.as_str()),
        ("client_secret", secret.as_str()),
    ];
    params.extend_from_slice(fields);
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(30)))
        .http_status_as_error(false)
        .build()
        .into();
    let mut res = agent
        .post("https://oauth2.googleapis.com/token")
        .send_form(params)
        .map_err(|_| Error("NETWORK_ERROR", "Cannot reach Google OAuth".into()))?;
    if !res.status().is_success() {
        return Err(Error(
            "AUTH_EXPIRED",
            "Google rejected the token exchange. Re-authenticate the profile.".into(),
        ));
    }
    let tokens: Value = res
        .body_mut()
        .read_json()
        .map_err(|_| config("Invalid token response"))?;
    if !tokens["access_token"].is_string() {
        return Err(config("Missing access token"));
    }
    Ok(tokens)
}
fn merge_tokens(mut c: Value, tokens: &Value, camel: bool) -> Value {
    for (field, alt) in [
        ("access_token", "accessToken"),
        ("refresh_token", "refreshToken"),
        ("scope", "scope"),
        ("token_type", "tokenType"),
    ] {
        if tokens[field].is_string() {
            c[if camel { alt } else { field }] = tokens[field].clone();
        }
    }
    c[if camel { "expiryDate" } else { "expiry_date" }] = (chrono::Utc::now().timestamp_millis()
        + tokens["expires_in"].as_i64().unwrap_or(3600) * 1000)
        .into();
    c
}
pub fn refresh(c: &Value, policy: crate::lifecycle::Refresh) -> Result<Option<Value>> {
    let camel = c["refreshToken"].is_string() || c["accessToken"].is_string();
    let expires = c[if camel { "expiryDate" } else { "expiry_date" }].as_i64();
    if !policy.due(expires, false) {
        return Ok(None);
    }
    let Some(token) = c[if camel {
        "refreshToken"
    } else {
        "refresh_token"
    }]
    .as_str()
    .filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let updated = exchange(&[("grant_type", "refresh_token"), ("refresh_token", token)])?;
    Ok(Some(merge_tokens(c.clone(), &updated, camel)))
}
pub fn renew(a: &Args, id: &str, c: &Value) -> Result<Value> {
    let svc = a.arg(0)?;
    if svc == "gchat" && c["type"] == "webhook" {
        eprintln!("\nRenewing gchat / {id}: a webhook is replaced by a new URL.");
        return crate::profiles::renew_via_setup(a, id, &[("chat-method", "webhook")]);
    }
    let opts: &[(&str, &str)] = match svc {
        "gchat" => &[("chat-method", "oauth")],
        "gdrive" if c["accessLevel"] == "full" => &[("full", "true")],
        "gdrive" => &[("readonly", "true")],
        _ => &[],
    };
    eprintln!("\nRe-authenticating {svc} / {id}...");
    let next = crate::profiles::renew_via_setup(a, id, opts)?;
    if svc == "gdrive" {
        eprintln!(
            "  Done ({}, {})",
            text(&next, "email"),
            text(&next, "accessLevel")
        );
    } else {
        eprintln!("  Done ({})", text(&next, "email"));
    }
    Ok(crate::profiles::merge_renewal(c, next))
}
fn drive_full_access(a: &Args, ask: impl FnOnce() -> Result<String>) -> Result<bool> {
    if a.has("readonly") || a.has("read-only") {
        if a.has("full") {
            let flag = if a.has("readonly") {
                "--readonly"
            } else {
                "--read-only"
            };
            return Err(invalid(format!(
                "Choose one of {flag} and --full\nSuggestion: Pass only one of them"
            )));
        }
        return Ok(false);
    }
    if a.has("full") {
        return Ok(true);
    }
    match ask()?.trim() {
        "" | "1" | "readonly" => Ok(false),
        "2" | "full" => Ok(true),
        _ => Err(invalid("Choose readonly or full")),
    }
}

pub fn setup(store: &mut dyn crate::profiles::Target, a: &Args) -> Result<()> {
    let svc = if a.path[0] == "profile" {
        a.arg(0)?
    } else {
        &a.path[0]
    };
    if svc == "gchat" {
        let method = match a.get("chat-method") {
            Some(method) => method.to_owned(),
            None => prompt("Profile type (oauth or webhook)", false)?,
        };
        match method.as_str() {
            "webhook" => {
                let url = prompt("Webhook URL", true)?;
                if !url.starts_with("https://chat.googleapis.com/") {
                    return Err(invalid(
                        "Not a Google Chat webhook URL\nSuggestion: It starts with https://chat.googleapis.com/",
                    ));
                }
                let check=services::request_raw("POST",&url,None,json!({"text":"Test message from agentio"}))
                    .map_err(|_|Error("API_ERROR","Failed to validate webhook\nSuggestion: Check that the URL is correct and accessible".into()))?;
                if !check.status().is_success() {
                    return Err(Error(
                        "API_ERROR",
                        format!(
                            "Webhook validation failed: {}\nSuggestion: Check the webhook URL and try again",
                            check.status().as_u16()
                        ),
                    ));
                }

                crate::profiles::add(
                    store,
                    a,
                    svc,
                    "webhook",
                    json!({"type":"webhook","webhookUrl":url}),
                    Some("Webhook profile\nTest with: agentio gchat send \"Hello from agentio\""),
                )?;
                return Ok(());
            }
            "oauth" | "" => (),
            _ => return Err(invalid("Expected oauth or webhook")),
        }
    }
    let scopes = match svc {
        "gtasks" => "tasks",
        "gmail" => "gmail.readonly gmail.send gmail.compose gmail.modify gmail.settings.basic",
        "gcal" => "calendar",
        "gdrive"
            if drive_full_access(a, || prompt("Access (readonly or full) [readonly]", false))? =>
        {
            "drive"
        }
        "gdrive" => "drive.readonly",
        "gdocs" => "documents drive",
        "gsheets" => "spreadsheets drive.file drive.readonly",
        "gslides" => "presentations drive.file drive.readonly",
        "gscript" => "script.projects drive",
        "gchat" => {
            "chat.messages.create chat.messages.readonly chat.spaces.readonly chat.memberships.readonly directory.readonly drive.readonly"
        }
        _ => return Err(invalid("Unknown Google service")),
    };
    let full_drive = scopes == "drive";
    let (client_id, _) = app()?;
    let scopes = scopes
        .split_whitespace()
        .chain(["userinfo.email"])
        .map(|s| format!("https://www.googleapis.com/auth/{s}"))
        .collect::<Vec<_>>()
        .join(" ");
    let (code, redirect) = crate::oauth::authorize(
        "Google",
        a.has("no-browser"),
        0,
        "https://accounts.google.com/o/oauth2/v2/auth",
        vec![
            ("response_type", "code".into()),
            ("client_id", client_id),
            ("access_type", "offline".into()),
            ("prompt", "consent".into()),
            ("scope", scopes),
        ],
    )?;
    let tokens = exchange(&[
        ("grant_type", "authorization_code"),
        ("redirect_uri", &redirect),
        ("code", &code),
    ])?;
    let info = services::request(
        "GET",
        "https://www.googleapis.com/oauth2/v2/userinfo",
        tokens["access_token"].as_str(),
        Value::Null,
    )?;
    let email = info["email"]
        .as_str()
        .ok_or_else(|| config("Missing account email"))?;
    let mut credentials = merge_tokens(
        json!({}),
        &tokens,
        !matches!(svc, "gmail" | "gtasks" | "gcal"),
    );
    credentials["email"] = email.into();
    if svc == "gchat" {
        credentials["type"] = "oauth".into();
        if !a.has("chat-method") {
            validate("gchat",&credentials).map_err(|e|Error("AUTH_FAILED",format!("Failed to validate Google Chat access: {}\nSuggestion: Google Chat API requires a Google Workspace account. Personal Gmail accounts cannot use the Chat API.",e.1)))?;
        }
    }
    if svc == "gdrive" {
        credentials["accessLevel"] = if full_drive { "full" } else { "readonly" }.into();
    }
    let summary = match svc {
        "gchat" => {
            format!("OAuth profile ({email})\nTest with: agentio gchat send \"Hello from agentio\"")
        }
        "gdrive" => format!(
            "Email: {email}\nAPI Access: {}\nTest with: agentio gdrive list",
            if credentials["accessLevel"] == "full" {
                "Full (read & write)"
            } else {
                "Read-only"
            }
        ),
        _ => format!(
            "Email: {email}\nTest with: agentio {svc} {}",
            if matches!(svc, "gmail" | "gcal" | "gtasks") {
                "--help"
            } else {
                "list"
            }
        ),
    };
    crate::profiles::add(store, a, svc, email, credentials, Some(&summary))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn refresh_preserves_long_lived_fields() {
        let old = json!({"accessToken":"old","refreshToken":"keep","scope":"scope","custom":1});
        let v = merge_tokens(old, &json!({"access_token":"new","expires_in":3600}), true);
        assert_eq!(v["accessToken"], "new");
        assert_eq!(v["refreshToken"], "keep");
        assert_eq!(v["custom"], 1);
    }
}

#[cfg(test)]
mod wire_tests {
    use super::*;
    use std::thread;
    use tiny_http::{Response, Server};
    fn exercise(argv: &[&str], steps: Vec<(&'static str, &'static str, Value, Value)>) {
        let s = Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", s.server_addr());
        let worker = thread::spawn(move || {
            for (method, path, expected, reply) in steps {
                let mut req = s
                    .recv_timeout(Duration::from_secs(3))
                    .unwrap()
                    .expect("expected an API call");
                assert_eq!(req.method().as_str(), method);
                assert_eq!(req.url(), path);
                assert!(req.headers().iter().any(
                    |h| h.field.equiv("Authorization") && h.value.as_str() == "Bearer fixture"
                ));
                let mut body = String::new();
                req.as_reader().read_to_string(&mut body).unwrap();
                if !expected.is_null() {
                    let actual: Value = serde_json::from_str(&body).unwrap();
                    if expected == "mime" {
                        use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
                        let mime = String::from_utf8(
                            URL_SAFE_NO_PAD
                                .decode(actual["raw"].as_str().unwrap())
                                .unwrap(),
                        )
                        .unwrap();
                        assert!(mime.contains("Subject: Hello\r\n"));
                        assert!(mime.ends_with("\r\n\r\nBody"));
                    } else {
                        assert_eq!(actual, expected);
                    }
                }
                req.respond(Response::from_string(reply.to_string()))
                    .unwrap();
            }
        });
        let a = Args::parse(&crate::catalog::load(), argv).unwrap();
        let credentials = json!({"access_token":"fixture","accessLevel":"full"});
        let ctx = Context {
            remote: false,
            args: &a,
            service: argv[0],
            credentials: &credentials,
            profile: "local",
            read_only: false,
        };
        let client = Client::new(&ctx, &base).unwrap();
        if argv[0] == "gchat" {
            chat::execute(&ctx, &client, &client, &client).unwrap()
        } else if argv[0] == "gcal" {
            calendar::execute(&ctx, &client).unwrap();
        } else if matches!(
            argv[0],
            "gdrive" | "gdocs" | "gsheets" | "gslides" | "gscript"
        ) {
            files::execute(&ctx, &client, &client).unwrap();
        } else if argv[0] == "gmail" {
            gmail::execute(&ctx, &client).unwrap();
        } else {
            tasks::execute(&ctx, &client).unwrap();
        }
        worker.join().unwrap();
    }
    #[test]
    fn chat_reply_and_list() {
        exercise(
            &[
                "gchat",
                "send",
                "test",
                "--space",
                "spaces/abc",
                "--thread",
                "def",
            ],
            vec![
                (
                    "GET",
                    "/spaces/abc",
                    Value::Null,
                    json!({"name":"spaces/abc"}),
                ),
                (
                    "POST",
                    "/spaces/abc/messages?messageReplyOption=REPLY_MESSAGE_OR_FAIL",
                    json!({"text":"test","thread":{"name":"spaces/abc/threads/def"}}),
                    json!({"name":"spaces/abc/messages/done"}),
                ),
            ],
        );
        exercise(
            &["gchat", "spaces", "--filter", "demo"],
            vec![(
                "GET",
                "/spaces?pageSize=100",
                Value::Null,
                json!({"spaces":[{"displayName":"demo","name":"spaces/abc"}]}),
            )],
        );
    }
    #[test]
    fn drive_access_selection() {
        let catalog = crate::catalog::load();
        for (answer, full) in [("", false), ("readonly", false), ("full", true)] {
            assert_eq!(
                drive_full_access(&Args::default(), || Ok(answer.into())).unwrap(),
                full
            );
        }
        for flag in ["--full", "--readonly", "--read-only"] {
            let mut args = vec!["gdrive", "profile", "add", flag];
            let parsed = Args::parse(&catalog, &args).unwrap();
            assert_eq!(
                drive_full_access(&parsed, || panic!()).unwrap(),
                flag == "--full"
            );
            if flag != "--full" {
                args.push("--full");
                let parsed = Args::parse(&catalog, &args).unwrap();
                assert!(
                    drive_full_access(&parsed, || panic!())
                        .unwrap_err()
                        .1
                        .contains(flag)
                );
            }
        }
    }
    #[test]
    fn drive_single_file_writes() {
        exercise(
            &["gdrive", "move", "file", "new"],
            vec![
                (
                    "GET",
                    "/files/file?fields=parents&supportsAllDrives=true",
                    Value::Null,
                    json!({"name":"doc","parents":["old"]}),
                ),
                (
                    "PATCH",
                    "/files/file?addParents=new&fields=id%2Cname%2CmimeType%2Csize%2CcreatedTime%2CmodifiedTime%2Cowners%2Cparents%2CwebViewLink%2CwebContentLink%2Cstarred%2Ctrashed%2Cshared%2Cdescription&supportsAllDrives=true&removeParents=old",
                    Value::Null,
                    json!({"id":"file","name":"doc","parents":["new"]}),
                ),
            ],
        );
        exercise(
            &["gdrive", "share", "file", "--anyone"],
            vec![(
                "POST",
                "/files/file/permissions?supportsAllDrives=true&sendNotificationEmail=false&fields=id%2Ctype%2Crole%2CemailAddress%2Cdomain",
                json!({"type":"anyone","role":"reader","allowFileDiscovery":false}),
                json!({"id":"permission","type":"anyone","role":"reader"}),
            )],
        );
        exercise(
            &[
                "gdrive",
                "rename",
                "https://drive.google.com/file/d/test/view",
                "new name",
            ],
            vec![(
                "PATCH",
                "/files/test?fields=id,name,mimeType,size,createdTime,modifiedTime,owners,parents,webViewLink,webContentLink,starred,trashed,shared,description&supportsAllDrives=true",
                json!({"name":"new name"}),
                json!({"id":"test","name":"new name"}),
            )],
        );
    }
    #[test]
    fn calendar_and_workspace_requests() {
        exercise(
            &["gcal", "calendars", "--limit", "3"],
            vec![(
                "GET",
                "/users/me/calendarList?maxResults=3",
                Value::Null,
                json!({"items":[]}),
            )],
        );
        exercise(
            &[
                "gsheets",
                "append",
                "https://docs.google.com/spreadsheets/d/demo/edit",
                "Sheet 1!A1",
                "hello|world,1|2",
            ],
            vec![(
                "POST",
                "/demo/values/Sheet%201%21A1:append?valueInputOption=USER_ENTERED",
                json!({"values":[["hello","world"],["1","2"]]}),
                json!({"updates":{"updatedCells":4,"updatedRows":2,"updatedColumns":2,"updatedRange":"A1:B2"}}),
            )],
        );
        exercise(
            &["gsheets", "resize", "sample", "'Tab 2'!Z:AA", "--auto"],
            vec![
                (
                    "GET",
                    "/sample",
                    Value::Null,
                    json!({"sheets":[{"properties":{"title":"First","sheetId":0}},{"properties":{"title":"Tab 2","sheetId":42}}]}),
                ),
                (
                    "POST",
                    "/sample:batchUpdate",
                    json!({"requests":[{"autoResizeDimensions":{"dimensions":{"sheetId":42,"dimension":"COLUMNS","startIndex":25,"endIndex":27}}}]}),
                    json!({}),
                ),
            ],
        );
        exercise(
            &["gdocs", "structure", "doc", "--tab", "second"],
            vec![(
                "GET",
                "/doc?includeTabsContent=true",
                Value::Null,
                json!({"tabs":[{"childTabs":[{"tabProperties":{"tabId":"second"},"documentTab":{}}]}]}),
            )],
        );
        exercise(
            &[
                "gslides",
                "batch",
                "slide",
                "--requests-json",
                r#"[{"createSlide":{}}]"#,
            ],
            vec![(
                "POST",
                "/slide:batchUpdate",
                json!({"requests":[{"createSlide":{}}]}),
                json!({"replies":[{}]}),
            )],
        );
        let old = json!({"name":"appsscript","type":"JSON","source":"{}"});
        exercise(
            &[
                "gscript",
                "put",
                "proj",
                "Code.gs",
                "--source",
                "function main(){}",
            ],
            vec![
                ("GET", "/proj/content", Value::Null, json!({"files":[old]})),
                (
                    "PUT",
                    "/proj/content",
                    json!({"files":[old,{"name":"Code","type":"SERVER_JS","source":"function main(){}"}]}),
                    json!({"files":[old]}),
                ),
            ],
        );
    }
    #[test]
    fn task_paths_and_patches() {
        exercise(
            &[
                "gtasks", "update", "list/a", "id", "--due", "", "--notes", "note",
            ],
            vec![(
                "PATCH",
                "/lists/list%2Fa/tasks/id",
                json!({"due":null,"notes":"note"}),
                json!({"id":"id"}),
            )],
        );
        exercise(
            &[
                "gtasks",
                "add",
                "one",
                "--title",
                "test",
                "--notes",
                "hi",
                "--due",
                "2026-01-02",
                "--parent",
                "parent",
            ],
            vec![(
                "POST",
                "/lists/one/tasks?parent=parent",
                json!({"title":"test","notes":"hi","due":"2026-01-02T00:00:00.000Z"}),
                json!({"id":"new"}),
            )],
        );
        exercise(
            &["gtasks", "lists", "list"],
            vec![(
                "GET",
                "/users/@me/lists?maxResults=100",
                Value::Null,
                json!({"items":[]}),
            )],
        );
    }
    #[test]
    fn mail_read_modify_and_compose() {
        exercise(
            &["gmail", "get", "id", "--body-only"],
            vec![(
                "GET",
                "/messages/id?format=full",
                Value::Null,
                json!({"payload":{"parts":[{"mimeType":"text/plain","body":{"data":"SGk"}}]}}),
            )],
        );
        exercise(
            &["gmail", "label", "id", "--apply", "urgent"],
            vec![
                (
                    "GET",
                    "/labels",
                    Value::Null,
                    json!({"labels":[{"name":"Urgent","id":"L1"}]}),
                ),
                (
                    "POST",
                    "/messages/id/modify",
                    json!({"addLabelIds":["L1"]}),
                    json!({}),
                ),
            ],
        );
        exercise(
            &[
                "gmail",
                "send",
                "--to",
                "nobody@example.invalid",
                "--subject",
                "Hello",
                "--body",
                "Body",
            ],
            vec![
                (
                    "GET",
                    "/profile",
                    Value::Null,
                    json!({"emailAddress":"fixture@example.invalid"}),
                ),
                (
                    "POST",
                    "/messages/send",
                    json!("mime"),
                    json!({"id":"id","threadId":"thread"}),
                ),
            ],
        );
    }
    #[test]
    fn read_only_and_remote_redaction() {
        let cat = crate::catalog::load();
        for argv in [
            vec!["gmail", "mark", "m", "--read"],
            vec!["gtasks", "done", "list", "id"],
        ] {
            let a = Args::parse(&cat, &argv).unwrap();
            let raw = json!({"access_token":"fixture","refresh_token":"never-export","refreshToken":"private"});
            let plugin = crate::plugins::lookup(argv[0]).unwrap();
            let public = plugin.public_credentials(&raw);
            assert_eq!(public, json!({"access_token":"fixture"}));
            let ctx = Context {
                remote: false,
                args: &a,
                service: argv[0],
                credentials: &public,
                profile: "test",
                read_only: true,
            };
            let result = if argv[0] == "gmail" {
                gmail::run(&ctx)
            } else {
                tasks::run(&ctx)
            };
            assert!(matches!(result, Err(Error("PERMISSION_DENIED", _))));
        }
    }
}

pub fn validate(id: &str, c: &Value) -> Result<String> {
    if id == "gchat" && c["type"] == "webhook" {
        return Ok("webhook".into());
    }
    let token = c["access_token"]
        .as_str()
        .or(c["accessToken"].as_str())
        .ok_or_else(|| config("Missing Google access token"))?;
    let url = match id {
        "gmail" => "https://gmail.googleapis.com/gmail/v1/users/me/profile".into(),
        "gtasks" => "https://tasks.googleapis.com/tasks/v1/users/@me/lists?maxResults=1".into(),
        "gcal" => "https://www.googleapis.com/calendar/v3/users/me/calendarList/primary".into(),
        "gchat" => "https://chat.googleapis.com/v1/spaces?pageSize=1".into(),
        _ => {
            let mime = match id {
                "gdocs" => "document",
                "gsheets" => "spreadsheet",
                "gslides" => "presentation",
                "gscript" => "script",
                _ => "",
            };
            let mut params = vec![("pageSize", "1".into())];
            if !mime.is_empty() {
                params.push((
                    "q",
                    format!("mimeType='application/vnd.google-apps.{mime}'"),
                ))
            }
            query("https://www.googleapis.com/drive/v3/files", &params)
        }
    };
    let v = services::request("GET", &url, Some(token), Value::Null)?;
    Ok(match id {
        "gtasks" => "tasks access ok",
        "gmail" => v["emailAddress"].as_str().unwrap_or("me"),
        "gcal" => v["id"].as_str().unwrap_or("me"),
        "gchat" => c["email"].as_str().unwrap_or("oauth"),
        _ => text(c, "email"),
    }
    .to_owned())
}

#[cfg(test)]
mod comparison {
    use super::*;
    #[test]
    #[ignore = "Docker fixture subprocess for Google command comparisons"]
    fn fixture() {
        let Ok(input) = std::env::var("GOOGLE_CASE") else {
            return;
        };
        let args: Vec<String> = serde_json::from_str(&input).unwrap();
        let mut args = Args::parse(
            &crate::catalog::load(),
            &args.iter().map(String::as_str).collect::<Vec<_>>(),
        )
        .unwrap();
        println!("BEGIN OUTPUT");
        if args.path[0] == "gchat"
            && let Err(Error(code, msg)) = chat::prepare(&mut args)
        {
            println!("{code}: {msg}\nEND OUTPUT");
            return;
        }
        if args.path[0] == "gmail"
            && let Err(Error(code, msg)) = gmail::prepare(&mut args)
        {
            println!("{code}: {msg}\nEND OUTPUT");
            return;
        }
        if matches!(
            args.path[0].as_str(),
            "gdrive" | "gdocs" | "gslides" | "gsheets" | "gscript"
        ) && let Err(Error(code, msg)) = files::prepare(&mut args)
        {
            println!("{code}: {msg}\nEND OUTPUT");
            return;
        }
        let ctx = Context {
            remote: false,
            args: &args,
            service: &args.path[0],
            profile: "demo",
            read_only: std::env::var_os("GOOGLE_READ_ONLY").is_some(),
            credentials: &json!({"access_token":"synthetic-google-token","accessLevel":std::env::var("GOOGLE_ACCESS").unwrap_or_else(|_|"full".into()),"email":"test@example.org","type":"oauth","scope":std::env::var("GOOGLE_SCOPE").ok()}),
        };
        let base = std::env::var("GOOGLE_FIXTURE").unwrap();
        assert!(base.starts_with("http://127.0.0.1:"));
        let client = Client::new(&ctx, &base).unwrap();
        let result = match ctx.service {
            "gchat" if std::env::var_os("GOOGLE_WEBHOOK").is_some() => chat::webhook(&ctx),
            "gchat" => {
                let base = format!(
                    "{}/drive/v3",
                    url::Url::parse(&base)
                        .unwrap()
                        .origin()
                        .ascii_serialization()
                );
                chat::execute(&ctx, &client, &client, &Client::new(&ctx, &base).unwrap())
            }
            "gdrive" | "gdocs" | "gslides" | "gsheets" | "gscript" => {
                let drive = format!(
                    "{}/drive/v3",
                    url::Url::parse(&base)
                        .unwrap()
                        .origin()
                        .ascii_serialization()
                );
                files::execute(&ctx, &client, &Client::new(&ctx, &drive).unwrap())
            }
            "gmail" => {
                if args.has("dry-run") {
                    gmail::dry_run(&args)
                } else {
                    gmail::execute(&ctx, &client)
                }
            }
            "gcal" => calendar::validate(&args).and_then(|_| calendar::execute(&ctx, &client)),
            "gtasks" => tasks::validate(&args).and_then(|_| tasks::execute(&ctx, &client)),
            _ => panic!("unsupported Google fixture"),
        };
        if let Err(Error("PARTIAL_FAILURE", _)) = &result {
            std::process::exit(1);
        }
        if let Err(Error("MAIL_PARTIAL_FAILURE", _)) = &result {
            std::process::exit(5);
        }
        if let Err(Error(code, msg)) = result {
            println!("{code}: {msg}");
        }
        println!("END OUTPUT");
    }
    fn compare(script: &str) {
        let status = std::process::Command::new("bun")
            .arg(script)
            .env("RUST_TEST_BIN", std::env::current_exe().unwrap())
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    #[ignore = "Docker with the Bun reference"]
    fn compare_bun_calendar() {
        compare("tests/calendar.ts")
    }
    #[test]
    #[ignore = "Docker with the Bun reference"]
    fn compare_bun_chat() {
        compare("tests/chat.ts")
    }
    #[test]
    #[ignore = "Docker with the Bun reference"]
    fn compare_bun_gmail() {
        compare("tests/gmail.ts")
    }
    #[test]
    #[ignore = "Docker with the Bun reference"]
    fn compare_bun_script() {
        compare("tests/script.ts")
    }
    #[test]
    #[ignore = "Docker with the Bun reference"]
    fn compare_bun_workspace() {
        compare("tests/workspace.ts")
    }
    #[test]
    #[ignore = "Docker with the Bun reference"]
    fn compare_bun_drive() {
        compare("tests/drive.ts")
    }
    #[test]
    #[ignore = "Docker with the Bun reference"]
    fn compare_bun_docs() {
        compare("tests/docs.ts")
    }
    #[test]
    #[ignore = "Docker with the Bun reference"]
    fn compare_bun_tasks() {
        compare("tests/tasks.ts")
    }
}
