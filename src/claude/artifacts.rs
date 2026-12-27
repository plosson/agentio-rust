mod display;
use display::{display, list_item};
mod input;
pub(crate) use input::prepare;
mod transport;
use super::*;
use base64::{
    Engine, alphabet,
    engine::general_purpose::{GeneralPurpose, PAD},
};

// Bun checks standard alphabet and padding, then decodes like Buffer.from.
// The unused bits of the final character do not contribute to the bytes.
const RESOURCE_BASE64: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    PAD.with_decode_allow_trailing_bits(true),
);
use std::collections::HashSet;
use std::io::{Read, Seek, Write};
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
                if js_truthy(&page["search_incomplete"]) {
                    out["search_incomplete"] = page["search_incomplete"].clone()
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
    fn read(&mut self, info: &Value, dest: &mut impl Write) -> Result<()> {
        let slug = &info["slug"];
        let result = match self.call("read_file", json!({"slug":slug,"paths":["index.html"]})) {
            Ok(v) => v,
            Err(Error("FILE_TOOL_FAILED", _)) => {
                let mut offset = 1;
                loop {
                    let result =
                        self.call("read_artifact", json!({"slug":slug,"offset":offset}))?;
                    let meta = summary(&result)?;
                    same_version(&meta, text(info, "version"))?;
                    let notice = js_label(&meta["notice"]);
                    let tag = document_tag(&notice).ok_or_else(|| {
                        error("The artifact service did not identify its document envelope")
                    })?;
                    let open = format!("<{tag}>");
                    let close = format!("</{tag}>");
                    let parts = items(&result, "content")
                        .iter()
                        .filter(|x| x["type"] == "text")
                        .filter_map(|x| text(x, "text").strip_prefix(&open)?.strip_suffix(&close))
                        .collect::<Vec<_>>();
                    let [part] = parts.as_slice() else {
                        return Err(error(
                            "The artifact document envelope is incomplete or ambiguous",
                        ));
                    };
                    dest.write_all(part.as_bytes())?;
                    if meta["next_offset"].is_null() {
                        return Ok(());
                    }
                    let next = offset + part.matches('\n').count();
                    if next <= offset
                        || !part.ends_with('\n')
                        || meta["next_offset"].as_f64() != Some(next as f64)
                    {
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
            .find(|f| f["path"] == "index.html")
            .ok_or_else(|| {
                error("Claude artifacts did not return the complete index.html resource")
            })?;
        let mut resources = items(&result, "content")
            .iter()
            .filter(|x| x["type"] == "resource" && same_uri(&x["resource"], file));
        let resource = &resources.next().ok_or_else(|| {
            error("Claude artifacts did not return the complete index.html resource")
        })?["resource"];
        if resources.next().is_some() {
            return Err(error(
                "Claude artifacts did not return the complete index.html resource",
            ));
        }
        if resource.is_null() {
            return Err(Error::required("value"));
        }
        let data = if let Some(blob) = resource["blob"].as_str() {
            RESOURCE_BASE64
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
            .as_f64()
            .is_some_and(|n| n != data.len() as f64)
        {
            return Err(error(
                "The downloaded artifact size does not match the server; no partial file was saved",
            ));
        }
        dest.write_all(&data)?;
        Ok(())
    }
    fn write(&mut self, a: &Args, op: &str) -> Result<Value> {
        let mut args = json!({});
        if a.prepared.is_null() {
            return Err(invalid("Missing artifact input"));
        }
        if op != "create" {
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
        args[if op == "edit" { "edits" } else { "content" }] = a.prepared.clone();
        if let Some(title) = a.get("title") {
            args["title"] = title.trim_matches(js_space).into()
        }
        if op == "create" {
            let icon = a.get("icon").unwrap_or("document").trim_matches(js_space);
            if icon.is_empty() {
                return Err(invalid("Artifact icon must not be empty"));
            }
            args["icon"] = icon.into()
        }
        for field in ["label", "path"] {
            if let Some(value) = a.get(field) {
                args[field] = value.into();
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
// Only the named transport envelope is removed. An unrelated mention of
// another tag earlier in the notice must not hide the document.
fn document_tag(notice: &str) -> Option<&str> {
    const PREFIX: &str = "untrusted-document-";
    notice.match_indices("tag named ").find_map(|(i, label)| {
        if i > 0 && matches!(notice.as_bytes()[i-1], b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_')
        {
            return None;
        }
        let tail = &notice[i + label.len()..];
        let suffix = tail.strip_prefix(PREFIX)?;
        let n = suffix
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || *b == b'-')
            .count();
        let tag = tail[..PREFIX.len() + n].trim_end_matches('-');
        (tag.len() > PREFIX.len() && tail.as_bytes().get(tag.len()) != Some(&b'_')).then_some(tag)
    })
}
fn required<'a>(a: &'a Args, k: &str) -> Result<&'a str> {
    a.get(k)
        .map(|s| s.trim_matches(js_space))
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
// Bun compares independently parsed URI values with ===. Objects and arrays
// cannot share identity, and a missing field is distinct from explicit null.
fn same_uri(resource: &Value, file: &Value) -> bool {
    match (resource.get("uri"), file.get("uri")) {
        (Some(Value::Object(_) | Value::Array(_)), _) => false,
        (Some(Value::Number(a)), Some(Value::Number(b))) => a.as_f64() == b.as_f64(),
        (a, b) => a == b,
    }
}
fn summary(v: &Value) -> Result<Value> {
    items(v, "content")
        .iter()
        .filter(|x| x["type"] == "text")
        .find_map(|x| {
            crate::cli::parse_bounded(text(x, "text").as_bytes())
                .ok()
                .filter(Value::is_object)
        })
        .ok_or_else(|| error("The artifact service returned no JSON summary"))
}
// The whole document has passed revision, pagination and size checks
// before we open the destination. Like writeFile, --force truncates the
// existing file so its permissions and hard links remain intact.
fn save(path: &std::path::Path, mut data: impl Read, force: bool) -> Result<(u64, String)> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut write = || -> std::io::Result<(u64, String)> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .create_new(!force)
            .truncate(force)
            .mode(0o600)
            .open(path)?;
        let mut hash = Sha256::new();
        let mut bytes = 0;
        let mut buf = [0; 32768];
        loop {
            let n = data.read(&mut buf)?;
            if n == 0 {
                return Ok((bytes, format!("{:x}", hash.finalize())));
            }
            file.write_all(&buf[..n])?;
            hash.update(&buf[..n]);
            bytes += n as u64;
        }
    };
    write().map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            invalid("The destination already exists\nSuggestion: Choose another file, or pass --force to replace it")
        } else {
            config(format!("Cannot save the artifact to {}", path.display()))
        }
    })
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
                if op == "get" && a.has("json") {
                    let mut data = Vec::new();
                    client.read(&info, &mut data)?;
                    let bytes = data.len();
                    info["html"] = String::from_utf8(data)
                        .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
                        .into();
                    info["bytes"] = bytes.into();
                } else {
                    // A late revision or offset mismatch must not leak a prefix
                    // to stdout or truncate a --force destination.
                    let mut data = tempfile::spooled_tempfile(1024 * 1024);
                    client.read(&info, &mut data)?;
                    data.rewind()?;
                    if op == "get" {
                        std::io::copy(&mut data, &mut std::io::stdout().lock())?;
                        return Ok(());
                    }
                    let path = paths::resolve(
                        a.get("output").ok_or_else(|| invalid("Missing --output"))?,
                    )?;
                    let (bytes, hash) = save(&path, data, a.has("force"))?;
                    info["path"] = json!(path);
                    info["bytes"] = bytes.into();
                    info["sha256"] = hash.into();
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
        println!("{}", js_json(&out, false));
        return Ok(());
    }
    let t = |k| text(&result, k);
    let label = |row: &Value, k: &str, default: &str| {
        row.get(k)
            .filter(|v| !v.is_null())
            .map(js_label)
            .unwrap_or_else(|| default.into())
    };
    match op {
        "tools" => {
            for r in items(&result, "tools") {
                println!("{}: {}", js_field(r, "name"), label(r, "description", ""))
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
            if js_truthy(&result["search_incomplete"]) {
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
            label(&result, "read", "unknown"),
            label(&result, "url", "")
        ),
        _ => println!("{}", js_json(&result, true)),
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
    let mut data = Vec::new();
    client.read(&info, &mut data).unwrap();
    assert_eq!(data, b"hello");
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
