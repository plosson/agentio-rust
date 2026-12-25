use super::*;
use std::collections::HashSet;
use std::io::Write;
fn error(s: &str) -> Error {
    Error("API_ERROR", s.into())
}
struct Client<'a> {
    url: &'a str,
    token: &'a str,
    id: u64,
}
impl Client<'_> {
    fn rpc(&mut self, method: &str, params: Value) -> Result<Value> {
        self.id += 1;
        let client: ureq::Agent = ureq::Agent::config_builder()
            .max_redirects(0)
            .timeout_global(Some(std::time::Duration::from_secs(30)))
            .http_status_as_error(false)
            .build()
            .into();
        let mut r=client.post(self.url).header("Authorization",format!("Bearer {}",self.token)).header("User-Agent","claude-code/2.1.346 (cli)").header("Accept","application/json, text/event-stream").header("MCP-Protocol-Version","2025-11-25").send_json(json!({"jsonrpc":"2.0","id":self.id,"method":method,"params":params})).map_err(|_|Error("NETWORK_ERROR","Cannot confirm the artifact request. Check the current version before retrying a write.".into()))?;
        if !r.status().is_success() {
            return Err(Error(
                match r.status().as_u16() {
                    401 | 403 => "AUTH_FAILED",
                    429 => "RATE_LIMITED",
                    404 => "NOT_FOUND",
                    _ => "API_ERROR",
                },
                format!("Claude artifacts answered HTTP {}", r.status()),
            ));
        }
        let raw = r
            .body_mut()
            .with_config()
            .limit(40 * 1024 * 1024)
            .read_to_string()
            .map_err(|_| error("Incomplete artifact response"))?;
        let payload = serde_json::from_str::<Value>(&raw)
            .ok()
            .or_else(|| {
                raw.replace("\r\n", "\n").split("\n\n").find_map(|event| {
                    let data = event
                        .lines()
                        .filter_map(|line| line.strip_prefix("data:").map(str::trim_start))
                        .collect::<Vec<_>>()
                        .join("\n");
                    serde_json::from_str::<Value>(&data)
                        .ok()
                        .filter(|v| v["id"] == self.id)
                })
            })
            .ok_or_else(|| error("Invalid MCP response"))?;
        if payload["id"] != self.id || !payload["result"].is_object() {
            return Err(error("Claude artifacts returned no matching MCP result"));
        }
        Ok(payload["result"].clone())
    }
    fn call(&mut self, tool: &str, args: Value) -> Result<Value> {
        let result = self.rpc("tools/call", json!({"name":tool,"arguments":args}))?;
        if !result["content"].is_array() {
            return Err(error("Missing artifact content"));
        }
        if result["isError"] == true {
            let msg = items(&result, "content")
                .iter()
                .map(|x| text(x, "text"))
                .collect::<String>();
            let code = if msg.contains("HTTP 401") || msg.contains("HTTP 403") {
                "AUTH_FAILED"
            } else if msg.contains("HTTP 429") {
                "RATE_LIMITED"
            } else if tool == "read_file" {
                "FILE_TOOL_FAILED"
            } else {
                "API_ERROR"
            };
            return Err(Error(code, format!("Claude artifact tool {tool} failed")));
        }
        Ok(result)
    }
    fn info(&mut self, slug: &str) -> Result<Value> {
        let info = summary(&self.call("get_artifact", json!({"slug":slug}))?)?;
        if ["title", "slug", "version"]
            .iter()
            .any(|k| !info[*k].is_string())
            || text(&info, "version").is_empty()
        {
            return Err(error("Incomplete artifact metadata"));
        }
        Ok(info)
    }
    fn list(&mut self, a: &Args, tools: bool) -> Result<Value> {
        let limit = a
            .get("limit")
            .unwrap_or("50")
            .parse::<u64>()
            .ok()
            .filter(|n| (1..=100).contains(n))
            .ok_or_else(|| invalid("Artifact page size must be an integer from 1 to 100"))?;
        let mut args = if tools {
            json!({})
        } else {
            json!({"paged":true,"limit":limit})
        };
        if let Some(q) = a.get("query").or_else(|| a.pos.first().map(String::as_str)) {
            args["query"] = q.into()
        }
        if a.has("shared-only") {
            args["shared_only"] = true.into()
        }
        if let Some(s) = a.get("cursor") {
            args["cursor"] = s.into()
        }
        let (key, next) = if tools {
            ("tools", "nextCursor")
        } else {
            ("artifacts", "next_cursor")
        };
        let mut out = Value::Null;
        let mut rows = vec![];
        let mut seen = HashSet::new();
        loop {
            if let Some(s) = args["cursor"].as_str()
                && !seen.insert(s.to_owned())
            {
                return Err(error("Repeated cursor"));
            }
            let page = if tools {
                self.rpc("tools/list", args.clone())?
            } else {
                summary(&self.call("list_artifacts", args.clone())?)?
            };
            let entries = page[key]
                .as_array()
                .ok_or_else(|| error("Invalid artifact list"))?;
            rows.extend_from_slice(entries);
            if out.is_null() {
                out = page.clone()
            } else {
                if let Some(c) = page.get(next) {
                    out[next] = c.clone()
                } else {
                    out.as_object_mut().unwrap().shift_remove(next);
                }
                if page["search_incomplete"] == true {
                    out["search_incomplete"] = true.into()
                }
            }
            if !tools && !a.has("all") || text(&page, next).is_empty() {
                break;
            }
            args["cursor"] = page[next].clone();
        }
        if tools {
            return Ok(json!({"tools":rows}));
        }
        out[key] = rows.into();
        Ok(out)
    }
    fn read(&mut self, info: &Value) -> Result<Vec<u8>> {
        let slug = &info["slug"];
        let result = match self.call("read_file", json!({"slug":slug,"paths":["index.html"]})) {
            Ok(v) => v,
            Err(Error("FILE_TOOL_FAILED", _)) => {
                let mut buf = Vec::new();
                let mut offset = 1;
                loop {
                    let result =
                        self.call("read_artifact", json!({"slug":slug,"offset":offset}))?;
                    let meta = summary(&result)?;
                    same_version(&meta, text(info, "version"))?;
                    let tag = text(&meta, "notice")
                        .split_once("tag named ")
                        .map(|(_, s)| {
                            s.split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
                                .next()
                                .unwrap_or("")
                        })
                        .filter(|s| s.starts_with("untrusted-document-"))
                        .ok_or_else(|| error("Missing document envelope"))?;
                    let parts = items(&result, "content")
                        .iter()
                        .filter_map(|x| {
                            text(x, "text")
                                .strip_prefix(&format!("<{tag}>"))?
                                .strip_suffix(&format!("</{tag}>"))
                        })
                        .collect::<Vec<_>>();
                    let [part] = parts.as_slice() else {
                        return Err(error("Incomplete or ambiguous document envelope"));
                    };
                    if buf.len() + part.len() > 16 * 1024 * 1024 {
                        return Err(error("Artifact exceeds 16 MiB"));
                    }
                    buf.extend_from_slice(part.as_bytes());
                    if meta["next_offset"].is_null() {
                        return Ok(buf);
                    }
                    let next = offset + part.matches('\n').count();
                    if next <= offset || !part.ends_with('\n') || meta["next_offset"] != next {
                        return Err(error("Inconsistent document pagination"));
                    }
                    offset = next;
                }
            }
            Err(e) => return Err(e),
        };
        let meta = summary(&result)?;
        same_version(&meta, text(info, "version"))?;
        let file = items(&meta, "files")
            .iter()
            .find(|f| f["path"] == "index.html" && f["uri"].is_string())
            .ok_or_else(|| error("Missing index.html"))?;
        let mut resources = items(&result, "content")
            .iter()
            .filter(|x| x["type"] == "resource" && x["resource"]["uri"] == file["uri"]);
        let resource = &resources.next().ok_or_else(|| error("Missing resource"))?["resource"];
        if resources.next().is_some() {
            return Err(error("Ambiguous resource"));
        }
        let data = if let Some(blob) = resource["blob"].as_str() {
            STANDARD.decode(blob).map_err(|_| error("Invalid base64"))?
        } else {
            resource["text"]
                .as_str()
                .ok_or_else(|| error("Missing file bytes"))?
                .as_bytes()
                .to_vec()
        };
        if file["size"]
            .as_u64()
            .is_some_and(|n| n != data.len() as u64)
        {
            return Err(error("Artifact size mismatch"));
        }
        Ok(data)
    }
    fn write(&mut self, a: &Args, op: &str) -> Result<Value> {
        let mut args = json!({});
        if op == "edit" {
            if a.has("title") && a.has("path") {
                return Err(invalid("--path cannot be combined with --title"));
            }
            let v = serde_json::from_str::<Value>(&services::input(required(a, "edits")?)?)
                .map_err(|_| invalid("Invalid edits JSON"))?;
            let edits = v
                .as_array()
                .filter(|v| (1..=64).contains(&v.len()))
                .ok_or_else(|| invalid("Expected 1–64 edits"))?;
            if edits.iter().any(|e| {
                text(e, "old_text").is_empty()
                    || !e["new_text"].is_string()
                    || e.as_object().is_none_or(|o| o.len() != 2)
            }) || edits
                .iter()
                .map(|e| text(e, "old_text").len())
                .sum::<usize>()
                > 65536
            {
                return Err(invalid("Invalid artifact edits"));
            }
            args["edits"] = v;
        } else {
            let html = services::input(required(a, "file")?)?;
            let valid = html.trim_start().split_once('>').is_some_and(|(s, _)| {
                let mut parts = s.split_whitespace();
                parts
                    .next()
                    .is_some_and(|s| s.eq_ignore_ascii_case("<!doctype"))
                    && parts.next().is_some_and(|s| s.eq_ignore_ascii_case("html"))
            });
            if !valid || html.len() > 16 * 1024 * 1024 {
                return Err(invalid(
                    "Expected a complete HTML document up to 16 MiB beginning with <!DOCTYPE html>",
                ));
            }
            args["content"] = html.into();
        }
        for k in ["title", "path"] {
            if a.has(k) {
                args[k] = required(a, k)?.into()
            }
        }
        if let Some(label) = a.get("label") {
            args["label"] = label.into()
        }
        if op == "create" {
            args["title"] = required(a, "title")?.into();
            args["icon"] = if a.has("icon") {
                required(a, "icon")?
            } else {
                "document"
            }
            .into()
        } else {
            let version = required(a, "base-version")?;
            if op == "update" && version.ends_with("#part") {
                return Err(invalid(
                    "A partial-document version cannot replace the whole page",
                ));
            }
            let info = self.info(a.arg(0)?)?;
            same_version(&info, version)?;
            args["slug"] = info["slug"].clone();
            args["base_version"] = version.into();
            match text(&info, "read") {
                "owner" => (),
                visibility @ ("users" | "org" | "public") => {
                    args["shared_live"] = visibility.into();
                    if visibility == "public" {
                        args["artifact_title"] = info["title"].clone()
                    }
                }
                _ => return Err(error("Cannot verify current artifact visibility")),
            }
        }
        let result = self.call(
            if op == "edit" {
                "edit_version"
            } else {
                "publish_version"
            },
            args,
        )?;
        Ok(summary(&result).unwrap_or_else(|_| json!({"content":result["content"]})))
    }
}
fn required<'a>(a: &'a Args, k: &str) -> Result<&'a str> {
    a.get(k)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| invalid(format!("Missing --{k}")))
}
fn same_version(v: &Value, base: &str) -> Result<()> {
    let version = text(v, "version");
    if version.is_empty() || version.trim_end_matches("#part") != base.trim_end_matches("#part") {
        return Err(error(
            "The artifact changed. Read the current document before retrying.",
        ));
    }
    Ok(())
}
fn summary(v: &Value) -> Result<Value> {
    items(v, "content")
        .iter()
        .filter(|x| x["type"] == "text")
        .find_map(|x| {
            serde_json::from_str::<Value>(text(x, "text"))
                .ok()
                .filter(Value::is_object)
        })
        .ok_or_else(|| error("Missing artifact summary"))
}
pub(super) fn run(ctx: &Context) -> Result<()> {
    let token = text(ctx.credentials, "token");
    if !matches!(text(ctx.credentials, "kind"), "account" | "oauth")
        || !token.starts_with("sk-ant-oat")
    {
        return Err(Error(
            "AUTH_FAILED",
            "Claude artifacts require an account OAuth token".into(),
        ));
    }
    execute(
        ctx,
        &mut Client {
            url: "https://api.anthropic.com/api/artifacts/mcp",
            token,
            id: 0,
        },
    )
}
fn execute(ctx: &Context, client: &mut Client) -> Result<()> {
    let a = ctx.args;
    let op = a.path[2].as_str();
    let mut result = match op {
        "tools" | "list" | "search" => client.list(a, op == "tools")?,
        "get" | "fetch" | "info" => {
            let mut info = client.info(a.arg(0)?)?;
            if op != "info" {
                let data = client.read(&info)?;
                info["bytes"] = data.len().into();
                if op == "get" {
                    if !a.has("json") {
                        std::io::stdout().write_all(&data)?;
                        return Ok(());
                    }
                    info["html"] = String::from_utf8_lossy(&data).as_ref().into()
                } else {
                    let path = std::path::absolute(required(a, "output")?)?;
                    if !a.has("force") && path.exists() {
                        return Err(invalid("The destination already exists"));
                    }
                    crate::store::private(&path, &data, !a.has("force"))?;
                    info["path"] = json!(path);
                    info["sha256"] = format!("{:x}", Sha256::digest(&data)).into()
                }
            }
            info
        }
        "files" => summary(&client.call("list_files", json!({"slug":a.arg(0)?}))?)?,
        "delete" => {
            ctx.writable("delete artifact")?;
            let info = client.info(a.arg(0)?)?;
            if a.get("confirm-title") != info["title"].as_str() {
                return Err(invalid(
                    "The confirmation title does not match the artifact's current title",
                ));
            }
            let reply = client.call(
                "delete_artifact",
                json!({"slug":info["slug"],"artifact_title":info["title"]}),
            )?;
            json!({"slug":info["slug"],"title":info["title"],"deleted":true,"result":reply["content"]})
        }
        "create" | "update" | "edit" => {
            ctx.writable("publish artifact")?;
            client.write(a, op)?
        }
        _ => return Err(invalid("Unknown artifact command")),
    };
    if a.has("json") {
        let mut out = json!({"v":1});
        out.as_object_mut()
            .unwrap()
            .append(result.as_object_mut().unwrap());
        println!("{out}");
        return Ok(());
    }
    let t = |k| text(&result, k);
    match op {
        "tools" => {
            for r in items(&result, "tools") {
                println!("{}: {}", text(r, "name"), text(r, "description"))
            }
        }
        "list" | "search" => {
            if items(&result, "artifacts").is_empty() {
                println!("No artifacts")
            }
            for r in items(&result, "artifacts") {
                println!("{}", text(r, "title"));
                for k in ["description", "slug", "url"] {
                    if !text(r, k).is_empty() {
                        println!("  {}", text(r, k))
                    }
                }
            }
            crate::google::opt(&result, "next_cursor", "Next cursor");
            if result["search_incomplete"] == true {
                eprintln!("The service marked this search incomplete.")
            }
        }
        "fetch" => println!(
            "{} saved to {} ({} bytes)",
            t("title"),
            t("path"),
            result["bytes"]
        ),
        "delete" => println!("Deleted {} ({})", t("title"), t("slug")),
        "info" => println!(
            "{}\n  ID: {}\n  Version: {}\n  Visibility: {}\n  {}",
            t("title"),
            t("slug"),
            t("version"),
            result["read"].as_str().unwrap_or("unknown"),
            t("url")
        ),
        _ => println!("{result:#}"),
    }
    Ok(())
}
#[test]
fn guarded_writes_and_complete_files() {
    use tiny_http::{Response, Server};
    let server = Server::http("127.0.0.1:0").unwrap();
    let base = format!("http://{}", server.server_addr());
    let worker = std::thread::spawn(move || {
        for (i, tool) in [
            "get_artifact",
            "get_artifact",
            "get_artifact",
            "publish_version",
            "get_artifact",
            "read_file",
        ]
        .into_iter()
        .enumerate()
        {
            let mut req = server
                .recv_timeout(std::time::Duration::from_secs(3))
                .unwrap()
                .unwrap();
            let v: Value = serde_json::from_reader(req.as_reader()).unwrap();
            assert_eq!(v["params"]["name"], tool);
            let summary = match tool {
                "publish_version" => {
                    let args = &v["params"]["arguments"];
                    assert_eq!(args["shared_live"], "public");
                    assert_eq!(args["artifact_title"], "Current");
                    assert_eq!(args["base_version"], "v2");
                    json!({"written":true})
                }
                "read_file" => {
                    json!({"version":"v2","files":[{"path":"index.html","size":5,"uri":"test:1"}]})
                }
                _ => json!({"slug":"example","version":"v2","title":"Current","read":"public"}),
            };
            let mut content = vec![json!({"type":"text","text":summary.to_string()})];
            if tool == "read_file" {
                content.push(json!({"type":"resource","resource":{"uri":"test:1","text":"hello"}}))
            }
            let reply = json!({"jsonrpc":"2.0","id":i+1,"result":{"content":content}});
            req.respond(Response::from_string(format!("data: {reply}\n\n")))
                .unwrap();
        }
    });
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("input.html");
    std::fs::write(&file, "<!DOCTYPE html><p>Fixture</p>").unwrap();
    let mut client = Client {
        url: &base,
        token: "fixture",
        id: 0,
    };
    for (i, argv) in [
        vec!["delete", "example", "--confirm-title", "Wrong"],
        vec![
            "update",
            "example",
            "--base-version",
            "v1",
            "--file",
            file.to_str().unwrap(),
        ],
        vec![
            "update",
            "example",
            "--base-version",
            "v2",
            "--file",
            file.to_str().unwrap(),
        ],
    ]
    .into_iter()
    .enumerate()
    {
        let args = Args::parse(
            &crate::catalog::load(),
            &[&["claude", "artifacts"][..], &argv].concat(),
        )
        .unwrap();
        let ctx = Context {
            remote: false,
            args: &args,
            credentials: &Value::Null,
            service: "claude",
            profile: "demo",
            read_only: false,
        };
        let result = execute(&ctx, &mut client);
        assert_eq!(result.is_ok(), i == 2, "{result:?}")
    }
    let info = client.info("example").unwrap();
    assert_eq!(client.read(&info).unwrap(), b"hello");
    worker.join().unwrap();
}
