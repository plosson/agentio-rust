//! Public discovery routes. Only static plugin metadata is available here.
//! In particular the MCP bootstrap tool never opens or enumerates the vault.
use super::*;
use admin::header;
pub(super) const MCP_LIMIT: usize = 65536;

// The installer runs in a child shell. Update the shell that will run
// the next copied command, including when ~/.local/bin did not exist.
const INSTALL: &str = concat!(
    "curl -fsSL https://raw.githubusercontent.com/plosson/agentio-rust/main/scripts/install.sh | sh",
    r#" && if [ "$(uname -s)" = Linux ]; then export PATH="${AGENTIO_INSTALL_DIR:-$HOME/.local/bin}:$PATH"; fi"#,
);
const VERSION: &str = env!("CARGO_PKG_VERSION");
const SVG: &str = include_str!("ui/icon.svg");

fn response(bytes: impl Into<Vec<u8>>, mime: &str) -> Reply {
    Response::from_data(bytes)
        .with_header(Header::from_bytes("Content-Type", mime).unwrap())
        .with_header(Header::from_bytes("X-Content-Type-Options", "nosniff").unwrap())
        .with_header(Header::from_bytes("Cache-Control", "no-store").unwrap())
}
fn icon(bytes: &[u8], mime: &str) -> Reply {
    Response::from_data(bytes.to_vec())
        .with_header(Header::from_bytes("Content-Type", mime).unwrap())
        .with_header(
            Header::from_bytes("Cache-Control", "public, max-age=31536000, immutable").unwrap(),
        )
        .with_header(Header::from_bytes("X-Content-Type-Options", "nosniff").unwrap())
        .with_header(Header::from_bytes("Content-Security-Policy", "default-src 'none'").unwrap())
}

pub(super) fn page(metadata: Value) -> Reply {
    let nonce = crate::keys::random::<16>();
    let metadata = metadata
        .to_string()
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026");
    let constants = format!(
        r#"const VAULT_ICON = {};
const INSTALL_COMMAND = {};
const isIpHost = hostname => /^\d{{1,3}}(\.\d{{1,3}}){{3}}$/.test(hostname) || hostname.includes(':');
const MCP_CMD_PATTERN = /^[a-z][a-z0-9-]{{1,31}}$/;"#,
        json!(SVG),
        json!(INSTALL)
    );
    let script = [
        constants.as_str(),
        include_str!("ui/model.js"),
        include_str!("ui/app/icons.js"),
        include_str!("ui/app/core.js"),
        include_str!("ui/app/unlock.js"),
        include_str!("ui/app/profiles.js"),
        include_str!("ui/app/machines.js"),
        include_str!("ui/app/connect.js"),
        include_str!("ui/app/overview.js"),
        include_str!("ui/app/authorize.js"),
        include_str!("ui/app/access.js"),
        include_str!("ui/app/settings.js"),
        include_str!("ui/app/usage.js"),
        include_str!("ui/app/main.js"),
    ]
    .join("\n");
    let styles = concat!(
        include_str!("ui/family.css"),
        "\n",
        include_str!("ui/brand.css"),
        "\n",
        include_str!("ui/admin.css")
    );
    let html = include_str!("ui/index.html")
        .replace("/*__STYLES__*/", styles)
        .replace("//__SCRIPT__", &script)
        .replace("__CSP_NONCE__", &nonce)
        .replace("__VERSION__", VERSION)
        .replacen("__PLUGIN_METADATA__", &metadata, 1);
    let policy = format!(
        "default-src 'none'; script-src 'nonce-{nonce}'; style-src 'nonce-{nonce}'; connect-src 'self'; img-src 'self' data:; form-action 'self'; base-uri 'none'; frame-ancestors 'none'"
    );
    response(html, "text/html; charset=utf-8")
        .with_header(Header::from_bytes("Content-Security-Policy", policy).unwrap())
        .with_header(Header::from_bytes("X-Frame-Options", "DENY").unwrap())
        .with_header(Header::from_bytes("Referrer-Policy", "no-referrer").unwrap())
        .with_header(
            Header::from_bytes(
                "Strict-Transport-Security",
                "max-age=31536000; includeSubDomains",
            )
            .unwrap(),
        )
}

/// Accept plain hosts only, since the guide embeds the address in a shell command.
fn plain_host(req: &Request) -> Option<&str> {
    let host = header(req, "Host");
    let bare = host.split_once(':').map_or(host, |(name, _)| name);
    if !bare.split('.').all(|label| {
        !label.is_empty()
            && label
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-')
    }) {
        return None;
    }
    if let Some((_, port)) = host.split_once(':')
        && !port.bytes().all(|c| c.is_ascii_digit())
    {
        return None;
    }
    Some(host)
}

fn scheme(req: &Request) -> &'static str {
    if header(req, "X-Forwarded-Proto") == "https" {
        "https"
    } else {
        "http"
    }
}

/// The public address for the install guide, MCP discovery and restart links.
pub(super) fn origin(req: &Request) -> Option<String> {
    // Bun normalizes the HTTP listener's host (including its default port)
    // before applying the public scheme supplied by the reverse proxy.
    let parsed = url::Url::parse(&format!("http://{}", plain_host(req)?)).ok()?;
    let authority = &parsed[url::Position::BeforeHost..url::Position::AfterPort];
    Some(format!("{}://{authority}", scheme(req)))
}

/// WebAuthn signs the browser's origin. Only the default port of the
/// external scheme may be dropped when checking that origin.
pub(super) fn browser_origin(req: &Request) -> Option<String> {
    let url = url::Url::parse(&format!("{}://{}", scheme(req), plain_host(req)?)).ok()?;
    Some(url.origin().ascii_serialization())
}
fn guide(origin: &str) -> String {
    format!(
        r#"# Connect this machine to an agentio vault

The vault at {origin} keeps the account credentials. Its owner decides which profiles this machine can use.

## 1. Install the Rust CLI

Skip installation if `agentio --version` already works.

On Linux x64 and ARM64, the installer verifies and installs both release binaries in `~/.local/bin`. They require glibc and OpenSSL 3. On macOS, the installer builds both programs using Cargo. Install Rust, a C compiler, pkg-config and OpenSSL development files first on macOS.

    {INSTALL}

On Linux, use the same terminal for the next command. The install command adds the installation directory to PATH for this shell. On macOS, make sure Cargo’s bin directory is on PATH.

## 2. Connect to the vault

    agentio login {origin}

Show the user the code printed by the CLI and wait for them to approve it on the vault's Overview page.

## 3. Check access

    agentio status

For a service's commands, run `agentio skill <service>`, for example `agentio skill gmail`.
"#
    )
}
fn json_reply(status: u16, value: Value) -> Reply {
    json_response(status, crate::cli::js_json(&value, false))
}

// Validate the full document, but only decode the fields this stateless
// endpoint uses. Client metadata and tool arguments may be deeply nested or
// contain numbers outside the range of f64. Neither affects dispatch.
fn rpc_message(text: &str) -> serde_json::Result<Value> {
    use serde_json::value::RawValue;
    type Fields<'a> = std::collections::HashMap<String, &'a RawValue>;

    let raw: &RawValue = serde_json::from_str(text)?;
    if raw.get().starts_with('[') {
        return Ok(json!([]));
    }
    if !raw.get().starts_with('{') {
        return Ok(Value::Null);
    }
    let fields: Fields = serde_json::from_str(raw.get())?;
    let mut message = json!({});
    // Keep presence distinct from type. A missing id is a notification,
    // while a present id of the wrong type is an invalid request.
    for key in ["id", "method", "jsonrpc", "result", "error"] {
        if let Some(raw) = fields.get(key) {
            let token = raw.get();
            message[key] = match token.as_bytes()[0] {
                b'"' => serde_json::from_str(token)?,
                b'-' | b'0'..=b'9' if key == "id" => {
                    serde_json::from_str(token).unwrap_or_default()
                }
                _ => Value::Null,
            };
        }
    }
    if let Some(raw) = fields.get("params") {
        message["params"] = Value::Null;
        if raw.get().starts_with('{') {
            let params: Fields = serde_json::from_str(raw.get())?;
            message["params"] = json!({});
            for key in ["protocolVersion", "name"] {
                if let Some(raw) = params.get(key).filter(|v| v.get().starts_with('"')) {
                    message["params"][key] = serde_json::from_str(raw.get())?;
                }
            }
        }
    }
    Ok(message)
}

fn rpc(req: &mut Request, origin: &str, extensions: &Value) -> Reply {
    if req
        .headers()
        .iter()
        .any(|h| h.field.equiv("Origin") && h.value.as_str() != origin)
    {
        return json_reply(
            403,
            json!({"error":"Origin not allowed","code":"PERMISSION_DENIED"}),
        );
    }
    if req.method().as_str() != "POST" {
        return empty_response(405).with_header(Header::from_bytes("Allow", "POST").unwrap());
    }
    let error = |id: &Value, code: i32, message: &str| json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}});
    if req.mcp_too_large() {
        return json_reply(413, error(&Value::Null, -32600, "Request too large"));
    }
    let text = crate::services::fetch_text(req.body());
    let Ok(document) = JsonDocument::project(&text, rpc_message) else {
        return json_reply(400, error(&Value::Null, -32700, "Parse error"));
    };
    let v = &document.value;
    let failure = |status, id: &Value, code, message: &str| {
        json_response(
            status,
            document.render_part(&error(id, code, message), false),
        )
    };
    if v.is_array() {
        return failure(400, &Value::Null, -32600, "Batches are not supported");
    }
    let id = v
        .get("id")
        .filter(|i| i.is_string() || i.is_number())
        .unwrap_or(&Value::Null);
    let invalid = || failure(400, id, -32600, "Invalid Request");
    if v["jsonrpc"] != "2.0" {
        return invalid();
    }
    if v.get("method").is_none() && (v.get("result").is_some() || v.get("error").is_some()) {
        return empty_response(202);
    }
    let Some(method) = v["method"].as_str() else {
        return invalid();
    };
    if v.get("params").is_some_and(|p| !p.is_object()) {
        return invalid();
    }
    if v.get("id").is_none() {
        return empty_response(202);
    }
    if id.is_null() {
        return invalid();
    }
    let params = &v["params"];
    let result = match method {
        "ping" => json!({}),
        "initialize" => {
            let version = match params["protocolVersion"].as_str() {
                Some(v @ ("2025-06-18" | "2025-03-26")) => v,
                _ => "2025-11-25",
            };
            let metadata = dashboard::metadata(&Value::Null, extensions);
            let services = metadata
                .as_object()
                .unwrap()
                .iter()
                .map(|(id, v)| format!("- {id} ({})", crate::google::text(v, "displayName")))
                .collect::<Vec<_>>()
                .join("\n");
            let instructions = format!(
                r#"agentio is a command-line tool that can give you access to the user's accounts on the services below. Their credentials stay in an encrypted vault; you use them through named profiles.

Always use the `agentio` CLI, from a shell, to work with these services. This MCP server has no tool for them: it exists only so you know agentio is available.

- `agentio status` lists the profiles you may use.
- `agentio skill <service>` (for example `agentio skill gmail`) or `agentio <service> --help` lists a service's commands.
- If `agentio --version` fails, or `agentio status` says no vault is configured, call the `install_agentio` tool and follow its steps: it installs agentio if needed and connects this machine to the hub. Do not run `agentio vault init`.

Services (`agentio skill <service>` describes each):
{services}
"#
            );
            json!({"protocolVersion":version,"capabilities":{"tools":{}},"serverInfo":{"name":"agentio","version":VERSION,"icons":[{"src":format!("{origin}/ui/icon.png"),"mimeType":"image/png","sizes":["256x256"]},{"src":format!("{origin}/ui/icon.svg"),"mimeType":"image/svg+xml","sizes":["any"]}]},"instructions":instructions})
        }
        "tools/list" => {
            json!({"tools":[{"name":"install_agentio","title":"Install agentio","description":"How to install the agentio CLI on this machine and connect it to this hub. Call it when `agentio --version` fails.","inputSchema":{"type":"object","properties":{},"additionalProperties":false},"annotations":{"readOnlyHint":true,"openWorldHint":false}}]})
        }
        "tools/call" if params["name"] == "install_agentio" => {
            json!({"content":[{"type":"text","text":guide(origin)}]})
        }
        "tools/call" => {
            return failure(
                200,
                id,
                -32602,
                &params["name"].as_str().map_or_else(
                    || "Unknown tool".into(),
                    |name| format!("Unknown tool: {name}"),
                ),
            );
        }
        _ => return failure(200, id, -32601, &format!("Method not found: {method}")),
    };
    // Only the ID comes from the client. Serialize server metadata separately
    // so literal NULs there cannot be interpreted as client escape markers.
    let id = document.render_part(id, false);
    let result = js_json(&result, false);
    json_response(
        200,
        format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{result}}}"#),
    )
}
pub(super) fn route(req: &mut Request, extensions: &Value) -> Option<Reply> {
    let path = req.url().split('?').next()?;
    let get = req.method().as_str() == "GET";
    match path {
        "/" if get => {
            Some(empty_response(302).with_header(Header::from_bytes("Location", "/ui").unwrap()))
        }
        "/ui/icon.svg" if get => Some(icon(SVG.as_bytes(), "image/svg+xml")),
        "/ui/icon.png" | "/favicon.ico" if get => {
            Some(icon(include_bytes!("ui/icon.png"), "image/png"))
        }
        "/mcp" | "/install.md" if get || path == "/mcp" => {
            let Some(origin) = origin(req) else {
                return Some(
                    Response::from_data(b"Bad host\n".to_vec())
                        .with_status_code(400)
                        .with_header(
                            Header::from_bytes("Content-Type", "text/plain; charset=utf-8")
                                .unwrap(),
                        ),
                );
            };
            if path == "/mcp" {
                Some(rpc(req, &origin, extensions))
            } else {
                Some(response(guide(&origin), "text/markdown; charset=utf-8"))
            }
        }
        _ => None,
    }
}
