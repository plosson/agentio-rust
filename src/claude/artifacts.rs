mod display;
use display::{display, list_item};
mod input;
pub(crate) use input::prepare;
mod transport;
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
    fn info(&mut self, slug: &str) -> Result<Value> {
        let info = summary(&self.call("get_artifact", json!({"slug":slug}))?)?;
        if ["title", "slug", "version"]
            .iter()
            .any(|k| !info[*k].is_string())
        {
            return Err(error(
                "Claude artifacts returned incomplete artifact metadata",
            ));
        }
        Ok(info)
    }
    fn list(&mut self, a: &Args, tools: bool) -> Result<Value> {
        let limit = input::limit(a)?;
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
        if let Some(s) = a.get("cursor").filter(|s| !s.is_empty()) {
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
                return Err(error(if tools {
                    "Claude artifacts repeated a tool-list cursor"
                } else {
                    "Claude artifacts repeated a list cursor"
                }));
            }
            let page = if tools {
                self.rpc("tools/list", args.clone())?
            } else {
                summary(&self.call("list_artifacts", args.clone())?)?
            };
            let entries = page[key]
                .as_array()
                .filter(|rows| tools || rows.iter().all(Value::is_object))
                .ok_or_else(|| {
                    error(if tools {
                        "Claude artifacts returned no tool list"
                    } else {
                        "Claude artifacts returned an invalid artifact list"
                    })
                })?;
            if !tools && !page[next].is_null() && !page[next].is_string() {
                return Err(error("Claude artifacts returned an invalid list cursor"));
            }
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
                        .ok_or_else(|| {
                            error("The artifact service did not identify its document envelope")
                        })?;
                    let parts = items(&result, "content")
                        .iter()
                        .filter(|x| x["type"] == "text")
                        .filter_map(|x| {
                            text(x, "text")
                                .strip_prefix(&format!("<{tag}>"))?
                                .strip_suffix(&format!("</{tag}>"))
                        })
                        .collect::<Vec<_>>();
                    let [part] = parts.as_slice() else {
                        return Err(error(
                            "The artifact document envelope is incomplete or ambiguous",
                        ));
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
                        return Err(error(
                            "Claude artifacts returned inconsistent document pagination; no partial file was saved",
                        ));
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
            .ok_or_else(|| {
                error("Claude artifacts did not return the complete index.html resource")
            })?;
        let mut resources = items(&result, "content")
            .iter()
            .filter(|x| x["type"] == "resource" && x["resource"]["uri"] == file["uri"]);
        let resource = &resources.next().ok_or_else(|| {
            error("Claude artifacts did not return the complete index.html resource")
        })?["resource"];
        if resources.next().is_some() {
            return Err(error(
                "Claude artifacts did not return the complete index.html resource",
            ));
        }
        let data = if let Some(blob) = resource["blob"].as_str() {
            STANDARD
                .decode(blob)
                .map_err(|_| error("Claude artifacts returned invalid base64 data"))?
        } else {
            resource["text"]
                .as_str()
                .ok_or_else(|| error("Claude artifacts returned no file bytes"))?
                .as_bytes()
                .to_vec()
        };
        if file["size"]
            .as_u64()
            .is_some_and(|n| n != data.len() as u64)
        {
            return Err(error(
                "The downloaded artifact size does not match the server; no partial file was saved",
            ));
        }
        Ok(data)
    }
    fn write(&mut self, a: &Args, op: &str) -> Result<Value> {
        let mut args = json!({});
        let raw = a
            .get("artifact-input")
            .ok_or_else(|| invalid("Missing artifact input"))?;
        if op == "edit" {
            args["edits"] = serde_json::from_str(raw)
                .map_err(|_| invalid("The edits input is not valid JSON"))?;
        } else {
            args["content"] = raw.into()
        }
        if let Some(title) = a.get("title") {
            args["title"] = title.trim().into()
        }
        if let Some(path) = a.get("path") {
            args["path"] = path.into()
        }
        if let Some(label) = a.get("label") {
            args["label"] = label.into()
        }
        if op == "create" {
            let icon = a.get("icon").unwrap_or("document").trim();
            if icon.is_empty() {
                return Err(invalid("Artifact icon must not be empty"));
            }
            args["icon"] = icon.into()
        } else {
            let version = required(a, "base-version")?;
            let info = self.info(a.arg(0)?)?;
            if revision(text(&info, "version"))? != revision(version)? {
                return Err(error(
                    "The artifact has changed since the supplied base version; nothing was published\nSuggestion: Read the current document before making changes and use its version with --base-version",
                ));
            }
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
                _ => {
                    return Err(error(
                        "The artifact service did not confirm the current visibility; nothing was published",
                    ));
                }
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
fn revision(s: &str) -> Result<&str> {
    if s.is_empty() {
        return Err(error("The artifact service returned no version"));
    }
    Ok(s.strip_suffix("#part").unwrap_or(s))
}
fn same_version(v: &Value, base: &str) -> Result<()> {
    if revision(text(v, "version"))? != revision(base)? {
        return Err(error(
            "The artifact changed while downloading; retry to read a single version",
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
        .ok_or_else(|| error("The artifact service returned no JSON summary"))
}
pub(super) fn run(ctx: &Context) -> Result<()> {
    let token = text(ctx.credentials, "token");
    if !matches!(text(ctx.credentials, "kind"), "account" | "oauth")
        || !token.starts_with("sk-ant-oat")
    {
        return Err(Error(
            "AUTH_FAILED",
            format!(
                "Claude artifacts require an account OAuth token\nSuggestion: {}",
                transport::AUTH_HELP
            ),
        ));
    }
    let url = "https://api.anthropic.com/api/artifacts/mcp";
    #[cfg(test)]
    let fixture = std::env::var("ARTIFACT_FIXTURE").ok();
    #[cfg(test)]
    let url = fixture
        .as_deref()
        .filter(|s| s.starts_with("http://127.0.0.1:"))
        .unwrap_or(url);
    execute(ctx, &mut Client { url, token, id: 0 })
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

                if op == "get" {
                    if !a.has("json") {
                        std::io::stdout().write_all(&data)?;
                        return Ok(());
                    }
                    info["html"] = String::from_utf8_lossy(&data).as_ref().into();
                    info["bytes"] = data.len().into();
                } else {
                    let path = std::path::absolute(required(a, "output")?)?;
                    if !a.has("force") && path.exists() {
                        return Err(invalid(
                            "The destination already exists\nSuggestion: Choose another file, or pass --force to replace it",
                        ));
                    }
                    crate::store::private(&path, &data, !a.has("force")).map_err(|_| {
                        config(format!("Cannot save the artifact to {}", path.display()))
                    })?;
                    info["path"] = json!(path);
                    info["bytes"] = data.len().into();
                    info["sha256"] = format!("{:x}", Sha256::digest(&data)).into()
                }
            }
            info
        }
        "files" => summary(&client.call("list_files", json!({"slug":a.arg(0)?}))?)?,
        "delete" => {
            ctx.writable("delete artifacts")?;
            let info = client.info(a.arg(0)?)?;
            if a.get("confirm-title") != info["title"].as_str() {
                return Err(invalid(
                    "The confirmation title does not match the artifact's current title\nSuggestion: Read its title with agentio claude artifacts info, then pass --confirm-title with that exact title",
                ));
            }
            let reply = client.call(
                "delete_artifact",
                json!({"slug":info["slug"],"artifact_title":info["title"]}),
            )?;
            json!({"slug":info["slug"],"title":info["title"],"deleted":true,"result":reply["content"]})
        }
        "create" | "update" | "edit" => {
            ctx.writable(&format!("{op} artifacts"))?;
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
                println!("{}", list_item(r))
            }
            crate::google::opt(&result, "next_cursor", "Next cursor");
            if result["search_incomplete"] == true {
                eprintln!("The service marked this search incomplete.")
            }
        }
        "fetch" => println!(
            "{} saved to {} ({} bytes)",
            display(t("title")),
            t("path"),
            result["bytes"]
        ),
        "delete" => println!("Deleted {} ({})", display(t("title")), t("slug")),
        "info" => println!(
            "{}\n  ID: {}\n  Version: {}\n  Visibility: {}\n  {}",
            display(t("title")),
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
        let mut args = Args::parse(
            &crate::catalog::load(),
            &[&["claude", "artifacts"][..], &argv].concat(),
        )
        .unwrap();
        prepare(&mut args).unwrap();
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

#[test]
#[ignore = "subprocess entry point for tests/artifact-cli.ts"]
fn fixture() {
    let args: Vec<String> = serde_json::from_str(&std::env::var("ARTIFACT_CASE").unwrap()).unwrap();
    assert_eq!(&args[..2], ["claude", "artifacts"]);
    println!("BEGIN OUTPUT");
    crate::cli_main(&args.iter().map(String::as_str).collect::<Vec<_>>());
    std::process::exit(0)
}

#[test]
#[ignore = "requires Docker and the Bun reference"]
fn compare_bun_artifact_cli() {
    assert!(
        Command::new("bun")
            .arg("tests/artifact-cli.ts")
            .env("RUST_TEST_BIN", std::env::current_exe().unwrap())
            .status()
            .unwrap()
            .success()
    )
}
