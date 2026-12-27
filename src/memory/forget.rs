use super::*;
use std::io::IsTerminal;

struct Plan {
    episodes: Vec<String>,
    facts: Vec<String>,
    kept: Vec<String>,
}

fn path(kind: &str, id: &str) -> Result<String> {
    if matches!(id, "" | "." | "..") {
        return Err(Error("API_ERROR", "Invalid Graphiti identifier".into()));
    }
    let resource = if kind == "fact" {
        "entity-edge"
    } else {
        "episode"
    };
    Ok(format!("/{resource}/{}", encode(id)))
}

impl Client<'_> {
    fn plan(&self, g: &str, r: &str, scan: usize, keep_facts: bool) -> Result<Plan> {
        let mut plan = Plan {
            episodes: vec![],
            facts: vec![],
            kept: vec![],
        };
        let mut edges = Vec::new();
        let mut seen = HashSet::new();
        let fields: Fields = &[
            ("uuid", Keep),
            ("group_id", Keep),
            ("content", Keep),
            ("source_description", Keep),
            ("entity_edges", Keep),
        ];
        for row in self.episodes(g, scan, fields)? {
            if row.is_null() {
                return Err(Error(
                    "UNKNOWN_ERROR",
                    "null is not an object (evaluating 'e.source_description')".into(),
                ));
            }
            if source(&row)["ref"] != r {
                continue;
            }
            episode_content(&row)?;
            if row["group_id"] != g {
                return Err(Error(
                    "API_ERROR",
                    "Graphiti returned an episode from another group".into(),
                ));
            }
            let id = text(&row, "uuid");
            path("episode", id)?;
            plan.episodes.push(id.into());
            if !keep_facts {
                // Array.flatMap in the reference also keeps a single edge
                // supplied as a string. Inspect it before dropping the only
                // episode that lets us find the fact by document reference.
                let edges_field = &row["entity_edges"];
                let ids = match edges_field {
                    Value::Null => &[][..],
                    Value::Array(values) => values.as_slice(),
                    Value::String(_) => std::slice::from_ref(edges_field),
                    _ => return Err(Error("API_ERROR", "Invalid Graphiti identifier".into())),
                };
                for value in ids {
                    let edge = value
                        .as_str()
                        .ok_or_else(|| Error("API_ERROR", "Invalid Graphiti identifier".into()))?;
                    if seen.insert(edge.to_owned()) {
                        edges.push(edge.to_owned())
                    }
                }
            }
        }
        let forgotten: HashSet<_> = plan.episodes.iter().map(String::as_str).collect();
        for edge in edges {
            let fact = match self.call(
                "GET",
                &path("fact", &edge)?,
                Value::Null,
                Object(&[("uuid", Keep), ("episodes", Keep)]),
            ) {
                Err(Error("NOT_FOUND", _)) => continue,
                result => result?,
            };
            if !fact.is_object() || fact.get("uuid").is_some_and(|id| id != &edge) {
                return Err(Error(
                    "API_ERROR",
                    "Graphiti returned an unexpected fact while planning deletion".into(),
                ));
            }
            if items(&fact, "episodes")
                .iter()
                .all(|v| v.as_str().is_some_and(|id| forgotten.contains(id)))
            {
                plan.facts.push(edge)
            } else {
                plan.kept.push(edge)
            }
        }
        Ok(plan)
    }
    pub fn forget(&self, g: &str, r: &str, scan: usize, a: &Args) -> Result<()> {
        let plan = self.plan(g, r, scan, a.has("keep-facts"))?;
        if !plan.episodes.is_empty() && !a.has("yes") {
            let n = plan.episodes.len();
            let m = plan.facts.len();
            let facts = if m == 0 {
                String::new()
            } else {
                format!(" and {m} fact{} extracted only from them", plural(m))
            };
            let question = format!(
                "Forget {n} episode{} for ref {r} in group {g}{facts}?",
                plural(n)
            );
            if !std::io::stdin().is_terminal() {
                return Err(invalid(format!(
                    "{question} Not confirmed\nSuggestion: Pass --yes to forget without a question"
                )));
            }
            if !crate::cli::confirm(&question)? {
                eprintln!("Cancelled");
                return Ok(());
            }
        }
        let mut episodes = vec![];
        let mut facts = vec![];
        let mut failed = vec![];
        // The episodes are the only way to discover edges by document ref.
        for (kind, ids, done) in [
            ("fact", plan.facts, &mut facts),
            ("episode", plan.episodes, &mut episodes),
        ] {
            for id in ids {
                match self.call("DELETE", &path(kind, &id)?, Value::Null, Acknowledgement) {
                    Ok(_) | Err(Error("NOT_FOUND", _)) => done.push(id),
                    Err(e) if e.0 == "AUTH_FAILED" => return Err(e),
                    Err(e) => failed.push(json!({"uuid":id,"kind":kind,"error":e.message()})),
                }
            }
        }
        let n = failed.len();
        if a.has("json") {
            println!(
                "{:#}",
                json!({"ref":r,"group":g,"deletedEpisodes":episodes,"deletedFacts":facts,"keptFacts":plan.kept,"failed":failed})
            );
        } else if episodes.is_empty() && failed.is_empty() {
            println!("Nothing to forget for ref {r} in group {g}");
        } else {
            println!(
                "Forgot ref {r} in group {g}\n  Episodes deleted: {}\n  Facts deleted: {}",
                episodes.len(),
                facts.len()
            );
            if !plan.kept.is_empty() {
                println!(
                    "  Facts kept (other documents support them): {}",
                    plan.kept.len()
                )
            }
            for f in failed {
                println!(
                    "  Failed {} {}: {}",
                    text(&f, "kind"),
                    text(&f, "uuid"),
                    text(&f, "error")
                )
            }
        }
        if n > 0 {
            return Err(Error(
                "API_ERROR",
                format!(
                    "{n} deletion{} failed\nSuggestion: Run the same command again to retry",
                    plural(n)
                ),
            ));
        }
        Ok(())
    }
}
