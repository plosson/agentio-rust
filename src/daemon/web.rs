//! Public discovery routes. Only static plugin metadata is available here.
//! In particular the MCP bootstrap tool never opens or enumerates the vault.
use super::*;
use admin::header;
use std::io::{Cursor, Read};

type Reply = Response<Cursor<Vec<u8>>>;
const INSTALL: &str = "cargo install --locked --git https://github.com/plosson/agentio-rust.git agentio agentio-session";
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

fn page(extensions: &Value) -> Reply {
    let nonce = crate::keys::random::<16>();
    let metadata = dashboard::services(&Value::Null, extensions)["services"]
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

/// The public hub address used by the install guide, WebAuthn and restart links.
/// Accept plain hosts only and canonicalize case and default ports as browsers do.
pub(super) fn origin(req: &Request) -> Option<String> {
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
        && (port.len() > 5
            || !port.bytes().all(|c| c.is_ascii_digit())
            || port.parse::<u16>().is_err())
    {
        return None;
    }
    let scheme = if header(req, "X-Forwarded-Proto") == "https" {
        "https"
    } else {
        "http"
    };
    Some(
        url::Url::parse(&format!("{scheme}://{host}"))
            .ok()?
            .origin()
            .ascii_serialization(),
    )
}
fn guide(origin: &str) -> String {
    format!(
        r#"# Connect this machine to an agentio vault

The vault at {origin} keeps the account credentials. Its owner decides which profiles this machine can use.

## 1. Install the Rust CLI

If `agentio --version` already works, skip this step. On macOS or Linux, install Rust, Cargo, pkg-config and the OpenSSL development files. Then install the CLI and its session worker together

    {INSTALL}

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
    response(value.to_string(), "application/json; charset=utf-8").with_status_code(status)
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
    let empty = |status: u16| response(vec![], "application/json").with_status_code(status);
    if req.method().as_str() != "POST" {
        return empty(405).with_header(Header::from_bytes("Allow", "POST").unwrap());
    }
    let failure = |status: u16, id: &Value, code: i32, message: &str| {
        json_reply(
            status,
            json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}}),
        )
    };
    let mut bytes = vec![];
    if req.as_reader().take(65537).read_to_end(&mut bytes).is_err() || bytes.len() > 65536 {
        return failure(413, &Value::Null, -32600, "Request too large");
    }
    // Match TextDecoder before JSON.parse, including a leading UTF-8 BOM.
    let text = String::from_utf8_lossy(&bytes);
    let Ok(v) = serde_json::from_str::<Value>(text.strip_prefix('\u{feff}').unwrap_or(&text))
    else {
        return failure(400, &Value::Null, -32700, "Parse error");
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
        return empty(202);
    }
    let Some(method) = v["method"].as_str() else {
        return invalid();
    };
    if v.get("params").is_some_and(|p| !p.is_object()) {
        return invalid();
    }
    if v.get("id").is_none() {
        return empty(202);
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
            let metadata = dashboard::services(&Value::Null, extensions);
            let services = metadata["services"]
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
    json_reply(200, json!({"jsonrpc":"2.0","id":id,"result":result}))
}
pub(super) fn route(req: &mut Request, extensions: &Value) -> Option<Reply> {
    let path = req.url().split('?').next()?;
    let get = req.method().as_str() == "GET";
    match path {
        "/" if get => Some(
            response(vec![], "text/plain")
                .with_status_code(302)
                .with_header(Header::from_bytes("Location", "/ui").unwrap()),
        ),
        "/ui" | "/ui/" if get => Some(page(extensions)),
        "/ui/icon.svg" if get => Some(icon(SVG.as_bytes(), "image/svg+xml")),
        "/ui/icon.png" | "/favicon.ico" if get => {
            Some(icon(include_bytes!("ui/icon.png"), "image/png"))
        }
        "/mcp" | "/install.md" if get || path == "/mcp" => {
            let Some(origin) = origin(req) else {
                return Some(
                    response("Bad host\n", "text/plain; charset=utf-8").with_status_code(400),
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
