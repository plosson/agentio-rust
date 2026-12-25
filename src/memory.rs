use crate::{
    cli::*,
    google::{items, text},
};
use aes_gcm::aead::{OsRng, rand_core::RngCore};
use percent_encoding::{NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

mod client;
mod forget;
mod input;
use client::Client;
pub use input::prepare;
use input::{count, group};

fn reason(e: &Error) -> &str {
    e.1.split("\nSuggestion: ").next().unwrap_or_default()
}
fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}
fn snippet(s: &str, n: usize) -> String {
    let mut units = s.encode_utf16();
    let mut out = String::from_utf16_lossy(&units.by_ref().take(n).collect::<Vec<_>>());
    if units.next().is_some() {
        out.push('…')
    }
    out
}
fn encode(r: &str) -> String {
    const ESC: &percent_encoding::AsciiSet = &NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'.')
        .remove(b'_')
        .remove(b'~')
        .remove(b'!')
        .remove(b'\'')
        .remove(b'(')
        .remove(b')')
        .remove(b'*');
    utf8_percent_encode(r, ESC).to_string()
}
fn source(e: &Value) -> Value {
    let desc = text(e, "source_description");
    let field = |key: &str| {
        desc.split_whitespace()
            .find_map(|s| s.strip_prefix(key).filter(|v| !v.is_empty()))
    };
    let reference = field("ref:").map(|s| {
        let valid = s.match_indices('%').all(|(i, _)| {
            s.as_bytes()
                .get(i + 1..i + 3)
                .is_some_and(|bytes| bytes.iter().all(u8::is_ascii_hexdigit))
        });
        if valid && let Ok(decoded) = percent_decode_str(s).decode_utf8() {
            return decoded.into_owned();
        }
        s.to_owned()
    });
    json!({"ref":reference,"url":field("url:")})
}
fn episode(e: &Value) -> Value {
    let src = source(e);
    let raw = text(e, "content");
    let text = raw
        .split_once('(')
        .filter(|(p, _)| !p.contains(['\n', ')']))
        .and_then(|(_, tail)| {
            ["user): ", "assistant): ", "system): "]
                .iter()
                .find_map(|s| tail.strip_prefix(s))
        })
        .unwrap_or(raw);
    json!({"uuid":e["uuid"],"name":e["name"],"group":e["group_id"],"ref":src["ref"],"url":src["url"],"text":text,"created_at":e["created_at"],"valid_at":e["valid_at"],"source_description":e["source_description"].as_str().unwrap_or("")})
}
fn ref_line(s: &Value) -> String {
    let mut parts = vec![];
    if let Some(r) = s["ref"].as_str() {
        parts.push(format!("ref {r}"));
    }
    if let Some(u) = s["url"].as_str() {
        parts.push(u.into());
    }
    if parts.is_empty() {
        "(unknown source)".into()
    } else {
        parts.join(" ")
    }
}
pub(crate) fn uuid() -> String {
    let mut bytes = [0u8; 16];
    OsRng.fill_bytes(&mut bytes);
    bytes[6] = (bytes[6] & 15) | 64;
    bytes[8] = (bytes[8] & 63) | 128;
    let h = format!("{:032x}", u128::from_be_bytes(bytes));
    format!(
        "{}-{}-{}-{}-{}",
        &h[..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..]
    )
}
fn piped() -> Result<String> {
    use std::io::IsTerminal;
    if std::io::stdin().is_terminal() {
        return Ok(String::new());
    }
    Ok(std::io::read_to_string(std::io::stdin())?.trim().to_owned())
}
pub fn setup(store: &mut dyn crate::profiles::Target, a: &Args) -> Result<()> {
    let token = if a.has("token-stdin") {
        let t = piped()?;
        if t.is_empty() {
            return Err(invalid(
                "--token-stdin reads the token from stdin, but nothing was piped in",
            ));
        }
        Some(t)
    } else if a.path.first().is_some_and(|p| p == "memory") {
        std::env::var("AGENTIO_MEMORY_TOKEN")
            .ok()
            .filter(|t| !t.is_empty())
    } else {
        None
    };
    let raw = match a.get("url") {
        Some(s) => s.to_owned(),
        None => {
            eprintln!("For example https://graphiti.example.com");
            prompt("? Graphiti server URL", false)?
        }
    };
    let base = server_answer("Graphiti server URL", &raw)?;
    let token = match token {
        Some(t) => t,
        None => {
            eprintln!("The token the proxy in front of the Graphiti server checks");
            prompt("? Bearer token", true)?
        }
    };
    if token.trim().is_empty() {
        return Err(invalid("Bearer token is required"));
    }
    let mut creds = json!({"baseUrl":base,"token":token.trim()});
    if let Some(g) = a.get("group") {
        creds["defaultGroup"] = group(g, "--group")?.into();
    } else if !a.has("url") {
        eprintln!(
            "The namespace used when a command has no --group, such as famille; leave empty for none"
        );
        let g = prompt("? Default group", false)?;
        if !g.is_empty() {
            creds["defaultGroup"] = group(&g, "The default group")?.into()
        }
    }
    let api = Client::new(&creds)?;
    api.health()?;
    let uri = url::Url::parse(&base).map_err(|_| invalid("Invalid URL"))?;
    let host = uri.host_str().ok_or_else(|| invalid("Missing hostname"))?;
    let default = if host.contains(':') || host.parse::<std::net::IpAddr>().is_ok() {
        host
    } else {
        host.split('.').next().unwrap_or(host)
    };
    let mut info = format!(
        "Connected to Graphiti at {}",
        &uri[url::Position::BeforeHost..url::Position::AfterPort]
    );
    if let Some(g) = creds["defaultGroup"].as_str() {
        match api.episodes(g, 1) {
            Ok(eps) => info.push_str(&format!(
                ", default group {g}{}",
                if eps.is_empty() {
                    " (empty so far)"
                } else {
                    ""
                }
            )),
            Err(e) if e.0 == "AUTH_FAILED" => return Err(e),
            Err(e) => eprintln!(
                "Warning: the server answers, but listing group {g} failed: {}",
                reason(&e)
            ),
        }
    }
    crate::profiles::add(store, a, "memory", default, creds, Some(&info))?;
    Ok(())
}
pub fn validate(_: &str, c: &Value) -> Result<String> {
    let api = Client::new(c)?;
    api.health()?;
    Ok(api.base.into())
}
pub fn run(ctx: &crate::plugins::Context<'_>) -> Result<()> {
    let a = ctx.args;
    let operation = ctx.op();
    let op = operation.as_str();
    let c = ctx.credentials;
    match op {
        "add" => ctx.writable("add to memory")?,
        "forget" => ctx.writable("forget a document")?,
        _ => (),
    }
    let client = Client::new(c)?;
    let mut groups = Vec::new();
    if op == "search"
        && let Some(ids) = a.flags.get("group")
    {
        for id in ids {
            let id = group(id, "--group")?;
            if !groups.contains(&id) {
                groups.push(id)
            }
        }
    } else if let Some(id) = a.get("group").or_else(|| c["defaultGroup"].as_str()) {
        groups.push(group(id, "--group")?)
    }
    let g = groups.first().copied().unwrap_or("");
    if g.is_empty() && op != "search" {
        return Err(invalid(
            "No group given and the profile has no default group\nSuggestion: Pass --group <id>, or add the profile again with --group <id>",
        ));
    }
    let scan = count(a, "scan", 1000, 10000)?;
    let limit = count(
        a,
        "limit",
        if op == "search" { 10 } else { 20 },
        if op == "episodes" { 10000 } else { 200 },
    )?;
    let r = a.get("ref");
    let output = match op {
        "add" => {
            let r = r.ok_or_else(|| invalid("Missing --ref"))?;
            let url = a.get("url");
            let text = match a.get("text") {
                Some("-") | None => piped()?,
                Some(s) if s.trim().is_empty() => return Err(invalid("--text cannot be empty")),
                Some(s) => s.into(),
            };
            if text.is_empty() {
                return Err(invalid(
                    "Nothing to remember\nSuggestion: Pass --text \"...\", or pipe the text on stdin",
                ));
            }
            let uuid = uuid();
            let name = a
                .get("name")
                .map(str::to_owned)
                .unwrap_or_else(|| format!("ref:{r}"));
            let desc = format!(
                "ref:{}{}",
                encode(r),
                url.map(|s| format!(" url:{s}")).unwrap_or_default()
            );
            let mut msg = json!({"uuid":uuid,"name":name,"content":text.trim(),"role_type":"user","role":null,"source_description":desc});
            if let Some(t) = a.get("time") {
                msg["timestamp"] = t.into();
            }
            client.call("POST", "/messages", json!({"group_id":g,"messages":[msg]}))?;
            json!({"uuid":uuid,"name":name,"group":g,"ref":r,"url":url,"source_description":desc,"queued":true})
        }
        "forget" => return client.forget(g, r.ok_or_else(|| invalid("Missing --ref"))?, scan, a),
        "episodes" => {
            let eps = client
                .episodes(g, if r.is_some() { scan.max(limit) } else { limit })?
                .iter()
                .map(episode)
                .filter(|e| r.is_none_or(|v| e["ref"] == v))
                .take(if r.is_some() { limit } else { usize::MAX })
                .collect::<Vec<_>>();
            json!({"episodes":eps})
        }
        "search" | "entity" => {
            let query = a.arg(0)?;
            let max = if op == "entity" { limit.max(20) } else { limit };
            let res=client.call("POST","/search",json!({"group_ids":(!groups.is_empty()).then_some(&groups),"query":query,"max_facts":max}))?;
            let mut facts = res["facts"].as_array().cloned().unwrap_or_default();
            let mut node = None;
            if op == "entity" {
                let needle = query.trim().to_lowercase();
                let mentions = |e: &Value| {
                    ["fact", "name"]
                        .iter()
                        .any(|k| e[k].as_str().unwrap_or("").to_lowercase().contains(&needle))
                };
                facts.retain(mentions);
                let mut counts = serde_json::Map::new();
                for f in &facts {
                    for k in ["source_node_uuid", "target_node_uuid"] {
                        if let Some(n) = f[k].as_str() {
                            let total = counts.get(n).and_then(Value::as_u64).unwrap_or(0) + 1;
                            counts.insert(n.into(), total.into());
                        }
                    }
                }
                node = counts
                    .iter()
                    .rev()
                    .max_by_key(|(_, n)| n.as_u64())
                    .map(|(n, _)| n.clone());
                if let Some(ref n) = node {
                    let more=client.call("POST","/get-memory",json!({"group_id":g,"max_facts":limit,"center_node_uuid":n,"messages":[{"content":query,"role_type":"user","role":null}]}))?;
                    let mut seen = HashSet::new();
                    facts = more["facts"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .chain(&facts)
                        .filter(|f| {
                            f["source_node_uuid"] == *n
                                || f["target_node_uuid"] == *n
                                || mentions(f)
                        })
                        .filter(|f| seen.insert(f["uuid"].clone()))
                        .take(limit)
                        .cloned()
                        .collect();
                }
            }
            let mut known = HashMap::new();
            if facts
                .iter()
                .any(|f| f["episodes"].as_array().is_some_and(|v| !v.is_empty()))
            {
                for grp in groups {
                    for e in client.episodes(grp, scan)? {
                        if let Some(id) = e["uuid"].as_str() {
                            known.insert(id.to_owned(), source(&e));
                        }
                    }
                }
            }
            for f in &mut facts {
                if !f["episodes"].is_array() {
                    f["episodes"] = json!([]);
                }
                let refs = f["episodes"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|e| {
                        let s = known.get(e.as_str().unwrap_or("")).unwrap_or(&Value::Null);
                        json!({"episode":e,"ref":s["ref"],"url":s["url"]})
                    })
                    .collect::<Vec<_>>();
                f["sources"] = json!(refs);
            }
            if op == "entity" {
                json!({"entity":query,"group":g,"node":node,"facts":facts})
            } else {
                json!({"facts":facts})
            }
        }
        _ => return Err(invalid("Unknown memory command")),
    };
    if a.has("json") {
        println!("{output:#}");
        return Ok(());
    }
    let s = |v: &Value| v.as_str().unwrap_or("").to_owned();
    match op {
        "add" => println!(
            "Queued for Graphiti to extract facts\n  Episode: {}\n  Group: {g}\n  Source: {}\nFacts appear in search once the server has processed it, usually within a minute.",
            s(&output["uuid"]),
            ref_line(&output)
        ),
        "episodes" => {
            let eps = output["episodes"].as_array().unwrap();
            if eps.is_empty() {
                println!("No episodes found");
            } else {
                println!("Episodes ({})\n", eps.len());
            }
            for e in eps {
                println!(
                    "{}\n  Episode: {}\n  Group: {}\n  Source: {}",
                    e["name"]
                        .as_str()
                        .filter(|n| !n.is_empty())
                        .unwrap_or("(unnamed)"),
                    s(&e["uuid"]),
                    s(&e["group"]),
                    ref_line(e)
                );
                if let Some(v) = e["valid_at"].as_str().filter(|v| !v.is_empty()) {
                    println!("  Valid at: {v}");
                }
                let mut space = false;
                let compact = snippet(text(e, "text"), 200)
                    .chars()
                    .filter_map(|ch| {
                        let prev = space;
                        space = ch.is_whitespace();
                        if !space {
                            Some(ch)
                        } else if prev {
                            None
                        } else {
                            Some(' ')
                        }
                    })
                    .collect::<String>();
                println!("  Text: {compact}\n");
            }
        }
        "entity" | "search" => {
            let facts = items(&output, "facts");
            if op == "entity" {
                let entity = text(&output, "entity");
                let n = facts.len();
                if n == 0 {
                    println!("No facts about \"{entity}\" in group {g}");
                    return Ok(());
                }
                println!("{entity}: {n} fact{} in group {g}", plural(n));
                if let Some(node) = output["node"].as_str() {
                    println!("  Node: {node}")
                }
                println!();
            } else if facts.is_empty() {
                println!("No facts found");
            } else {
                println!("Facts ({})\n", facts.len())
            }
            for f in facts {
                println!(
                    "{}\n  Fact: {}{}",
                    s(&f["fact"]),
                    s(&f["uuid"]),
                    f["name"]
                        .as_str()
                        .filter(|n| !n.is_empty())
                        .map(|n| format!(" ({n})"))
                        .unwrap_or_default()
                );
                if !text(f, "valid_at").is_empty() || !text(f, "invalid_at").is_empty() {
                    println!(
                        "  Valid: {} → {}",
                        f["valid_at"].as_str().unwrap_or("?"),
                        f["invalid_at"].as_str().unwrap_or("now")
                    )
                }
                for src in items(f, "sources") {
                    let suffix = if src["ref"].is_null() {
                        format!(" (episode {})", text(src, "episode"))
                    } else {
                        String::new()
                    };
                    println!("  From: {}{suffix}", ref_line(src))
                }
                println!();
            }
        }
        _ => unreachable!(),
    }
    Ok(())
}
