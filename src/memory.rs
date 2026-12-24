use crate::{cli::*, services::request};
use aes_gcm::aead::{OsRng, rand_core::RngCore};
use percent_encoding::{NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

fn group(s: &str) -> Result<&str> {
    let s = s.trim();
    if s.is_empty()
        || !s
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(invalid("Invalid group name"));
    }
    Ok(s)
}
fn source(e: &Value) -> Value {
    let mut out = json!({"ref":null,"url":null});
    for item in e["source_description"]
        .as_str()
        .unwrap_or("")
        .split_whitespace()
    {
        if let Some(r) = item.strip_prefix("ref:") {
            out["ref"] = percent_decode_str(r).decode_utf8_lossy().to_string().into();
        }
        if let Some(url) = item.strip_prefix("url:") {
            out["url"] = url.into();
        }
    }
    out
}
fn episode(e: &Value) -> Value {
    let src = source(e);
    let raw = e["content"].as_str().unwrap_or("");
    let text = raw
        .split_once("): ")
        .filter(|(p, _)| {
            ["(user", "(assistant", "(system"]
                .iter()
                .any(|suffix| p.ends_with(suffix))
        })
        .map_or(raw, |(_, v)| v);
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
fn count(a: &Args, key: &str, default: usize, max: usize) -> Result<usize> {
    match a.get(key) {
        None => Ok(default),
        Some(s) => s
            .parse::<usize>()
            .ok()
            .filter(|n| (1..=max).contains(n))
            .ok_or_else(|| invalid(format!("Invalid --{key}"))),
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
pub fn setup(store: &mut dyn crate::profiles::Target, a: &Args) -> Result<()> {
    let base = a
        .get("url")
        .ok_or_else(|| invalid("Missing --url"))?
        .trim_end_matches('/');
    crate::keys::origin(base)?;
    let token = if a.has("token-stdin") {
        std::io::read_to_string(std::io::stdin())?.trim().to_owned()
    } else {
        std::env::var("AGENTIO_MEMORY_TOKEN").unwrap_or_default()
    };
    if token.is_empty() {
        return Err(invalid("Use --token-stdin or set AGENTIO_MEMORY_TOKEN"));
    }
    if request(
        "GET",
        &format!("{base}/healthcheck"),
        Some(&token),
        Value::Null,
    )?["status"]
        != "healthy"
    {
        return Err(config("Invalid Graphiti health response"));
    }
    let uri = base
        .parse::<ureq::http::Uri>()
        .map_err(|_| invalid("Invalid URL"))?;
    let host = uri.host().ok_or_else(|| invalid("Missing hostname"))?;
    let default = {
        if host.parse::<std::net::IpAddr>().is_ok() {
            host
        } else {
            host.split('.').next().unwrap_or(host)
        }
    };
    let mut creds = json!({"baseUrl":base,"token":token});
    if let Some(g) = a.get("group") {
        creds["defaultGroup"] = group(g)?.into();
    }
    let mut info = format!("Connected to Graphiti at {}", uri.authority().unwrap());
    if let Some(g) = creds["defaultGroup"].as_str() {
        match (Client {
            base,
            token: &token,
        })
        .episodes(g, 1)
        {
            Ok(episodes) => info.push_str(&format!(
                ", default group {g}{}",
                if episodes.is_empty() {
                    " (empty so far)"
                } else {
                    ""
                }
            )),
            Err(e) if e.0 == "AUTH_FAILED" => return Err(e),
            Err(e) => eprintln!(
                "Warning: the server answers, but listing group {g} failed: {}",
                e.1
            ),
        }
    }
    crate::profiles::add(store, a, "memory", default, creds, Some(&info))?;
    Ok(())
}
struct Client<'a> {
    base: &'a str,
    token: &'a str,
}
impl Client<'_> {
    fn call(&self, method: &str, path: &str, payload: Value) -> Result<Value> {
        request(
            method,
            &format!("{}{path}", self.base.trim_end_matches('/')),
            Some(self.token),
            payload,
        )
    }
    fn episodes(&self, g: &str, n: usize) -> Result<Vec<Value>> {
        let v = self.call("GET", &format!("/episodes/{g}?last_n={n}"), Value::Null)?;
        v.as_array()
            .cloned()
            .ok_or_else(|| Error("API_ERROR", "Expected an episode list".into()))
    }
    fn forget(&self, g: &str, r: &str, scan: usize, a: &Args) -> Result<Value> {
        let selected = self
            .episodes(g, scan)?
            .into_iter()
            .filter(|e| source(e)["ref"] == r)
            .collect::<Vec<_>>();
        if !selected.is_empty() && !a.has("yes") {
            return Err(invalid("Pass --yes to confirm deletion"));
        }
        let ids = selected
            .iter()
            .filter_map(|e| e["uuid"].as_str())
            .collect::<Vec<_>>();
        let mut seen = HashSet::new();
        let mut remove = vec![];
        let mut keep = vec![];
        if !a.has("keep-facts") {
            for edge in selected
                .iter()
                .flat_map(|e| e["entity_edges"].as_array().into_iter().flatten())
                .filter_map(Value::as_str)
            {
                if !seen.insert(edge) {
                    continue;
                }
                let path = format!(
                    "/entity-edge/{}",
                    utf8_percent_encode(edge, NON_ALPHANUMERIC)
                );
                let fact = match self.call("GET", &path, Value::Null) {
                    Err(Error("NOT_FOUND", _)) => continue,
                    v => v?,
                };
                if fact["episodes"].as_array().is_some_and(|eps| {
                    eps.iter()
                        .all(|e| e.as_str().is_some_and(|id| ids.contains(&id)))
                }) {
                    remove.push(edge);
                } else {
                    keep.push(edge);
                }
            }
        }
        for (resource, items) in [("entity-edge", &remove), ("episode", &ids)] {
            for id in items {
                let path = format!("/{resource}/{}", utf8_percent_encode(id, NON_ALPHANUMERIC));
                match self.call("DELETE", &path, Value::Null) {
                    Ok(_) | Err(Error("NOT_FOUND", _)) => {}
                    Err(e) => return Err(e),
                }
            }
        }
        Ok(
            json!({"ref":r,"group":g,"deletedEpisodes":ids,"deletedFacts":remove,"keptFacts":keep,"failed":[]}),
        )
    }
}
pub fn run(ctx: &crate::plugins::Context<'_>) -> Result<()> {
    let a = ctx.args;
    let operation = ctx.op();
    let op = operation.as_str();
    let c = ctx.credentials;
    if matches!(op, "add" | "forget") {
        ctx.writable(op)?;
    }
    let client = Client {
        base: c["baseUrl"]
            .as_str()
            .ok_or_else(|| config("Missing server URL"))?,
        token: c["token"].as_str().ok_or_else(|| config("Missing token"))?,
    };
    let groups = if let Some(ids) = a.flags.get("group") {
        ids.iter().map(|s| group(s)).collect::<Result<Vec<_>>>()?
    } else {
        c["defaultGroup"]
            .as_str()
            .map(group)
            .transpose()?
            .into_iter()
            .collect()
    };
    let g = groups.first().copied().unwrap_or("");
    if g.is_empty() && op != "search" {
        return Err(invalid("Specify --group"));
    }
    let scan = count(a, "scan", 1000, 10000)?;
    let limit = count(
        a,
        "limit",
        if op == "search" { 10 } else { 20 },
        if op == "episodes" { 10000 } else { 200 },
    )?;
    let r = a.get("ref").map(str::trim);
    if r == Some("") {
        return Err(invalid("Empty reference"));
    }
    let output = match op {
        "add" => {
            let r = r.ok_or_else(|| invalid("Missing --ref"))?;
            let url = a.get("url");
            if let Some(u) = url {
                crate::keys::origin(u)?;
            }
            let text = match a.get("text") {
                Some("-") | None => std::io::read_to_string(std::io::stdin())?,
                Some(s) => s.into(),
            };
            if text.trim().is_empty() {
                return Err(invalid("Nothing to remember"));
            }
            let uuid = uuid();
            let name = a
                .get("name")
                .map(str::to_owned)
                .unwrap_or_else(|| format!("ref:{r}"));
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
            let desc = format!(
                "ref:{}{}",
                utf8_percent_encode(r, ESC),
                url.map(|s| format!(" url:{s}")).unwrap_or_default()
            );
            let mut msg = json!({"uuid":uuid,"name":name,"content":text.trim(),"role_type":"user","role":null,"source_description":desc});
            if let Some(t) = a.get("time") {
                msg["timestamp"] = chrono::DateTime::parse_from_rfc3339(t)
                    .map_err(|_| invalid("Invalid time"))?
                    .to_utc()
                    .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
                    .into();
            }
            client.call("POST", "/messages", json!({"group_id":g,"messages":[msg]}))?;
            json!({"uuid":uuid,"name":name,"group":g,"ref":r,"url":url,"source_description":desc,"queued":true})
        }
        "forget" => client.forget(g, r.ok_or_else(|| invalid("Missing --ref"))?, scan, a)?,
        "episodes" => {
            let eps = client
                .episodes(g, if r.is_some() { scan.max(limit) } else { limit })?
                .iter()
                .map(episode)
                .filter(|e| r.is_none_or(|v| e["ref"] == v))
                .take(limit)
                .collect::<Vec<_>>();
            json!({"episodes":eps})
        }
        "search" | "entity" => {
            let query = a.arg(0)?.trim();
            if query.is_empty() {
                return Err(invalid("Empty query"));
            }
            let max = if op == "entity" { limit.max(20) } else { limit };
            let res=client.call("POST","/search",json!({"group_ids":(!groups.is_empty()).then_some(&groups),"query":query,"max_facts":max}))?;
            let mut facts = res["facts"].as_array().cloned().unwrap_or_default();
            let mut node = None;
            if op == "entity" {
                let needle = query.to_lowercase();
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
                    s(&e["name"]),
                    s(&e["uuid"]),
                    s(&e["group"]),
                    ref_line(e)
                );
                if let Some(v) = e["valid_at"].as_str() {
                    println!("  Valid at: {v}");
                }
                let text = s(&e["text"]);
                let mut snippet = text.chars().take(200).collect::<String>();
                if snippet.len() != text.len() {
                    snippet.push('…');
                }
                println!(
                    "  Text: {}\n",
                    snippet.split_whitespace().collect::<Vec<_>>().join(" ")
                );
            }
        }
        "forget" => println!(
            "Forgot ref {} in group {g}\n  Episodes deleted: {}\n  Facts deleted: {}",
            s(&output["ref"]),
            output["deletedEpisodes"].as_array().unwrap().len(),
            output["deletedFacts"].as_array().unwrap().len()
        ),
        _ => {
            let facts = output["facts"].as_array().unwrap();
            if facts.is_empty() {
                println!("No facts found");
            } else {
                println!("Facts ({})\n", facts.len());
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
                for src in f["sources"].as_array().unwrap() {
                    println!("  From: {}", ref_line(src));
                }
                println!();
            }
        }
    }
    Ok(())
}
