use super::*;

// Bun includes the failing expression in both stderr and JSON errors.
// Keep the diagnostic independent of request values and credentials.
fn malformed_list(path: &str) -> Error {
    let fields = if path == "/search" {
        "{ group_ids: groups, query, max_facts: maxFacts }"
    } else {
        r#"{
        group_id: group,
        max_facts: maxFacts,
        center_node_uuid: centerNode,
        messages: [{ content: query, role_type: "user", role: null }]
      }"#
    };
    let expression = format!(
        r#"((await this.request("POST", "{path}", {{
      body: {fields},
      retry: !0
    }})).facts ?? []).map"#
    );
    Error(
        "UNKNOWN_ERROR",
        format!(
            "{expression} is not a function. (In '{expression}(normaliseFact)', '{expression}' is undefined)"
        ),
    )
}

// Normalize before grouping or looking up sources. Graphiti may omit
// episodes on facts that were not extracted from a stored document.
impl Client<'_> {
    fn facts(&self, path: &str, body: Value) -> Result<Vec<Value>> {
        // Search output spreads the full fact, including provider extensions.
        let mut response = self.call("POST", path, body, Object(&[("facts", Output)]))?;
        let rows = match response
            .get_mut("facts")
            .map(Value::take)
            .unwrap_or_default()
        {
            Value::Null => return Ok(vec![]),
            Value::Array(rows) => rows,
            _ => return Err(malformed_list(path)),
        };
        rows.into_iter()
            .map(|row| {
                let mut fact = match row {
                    Value::Null => {
                        return Err(Error(
                            "UNKNOWN_ERROR",
                            "null is not an object (evaluating 'fact.episodes')".into(),
                        ));
                    }
                    Value::Object(_) => row,
                    Value::String(s) => s
                        .chars()
                        .enumerate()
                        .map(|(i, c)| (i.to_string(), json!(c)))
                        .collect(),
                    Value::Array(a) => a
                        .into_iter()
                        .enumerate()
                        .map(|(i, v)| (i.to_string(), v))
                        .collect(),
                    _ => json!({}),
                };
                if !fact["episodes"].is_array() {
                    fact["episodes"] = json!([]);
                }
                Ok(fact)
            })
            .collect()
    }
}

fn mentions(fact: &Value, needle: &str) -> Result<bool> {
    for key in ["fact", "name"] {
        let Some(value) = fact[key].as_str() else {
            let method = format!("fact.{key}.toLowerCase");
            let message = if fact[key].is_null() {
                let raw = js_field(fact, key);
                format!("{raw} is not an object (evaluating '{method}')")
            } else {
                format!("{method} is not a function. (In '{method}()', '{method}' is undefined)")
            };
            return Err(Error("UNKNOWN_ERROR", message));
        };
        if value.to_lowercase().contains(needle) {
            return Ok(true);
        }
    }
    Ok(false)
}

// The first node encountered wins a tie. Missing properties in a sparse
// response are distinct from explicit nulls, as with JavaScript Map keys.
fn center(candidates: &[Value]) -> Option<&Value> {
    let mut counts = HashMap::new();
    for row in candidates {
        for key in ["source_node_uuid", "target_node_uuid"] {
            *counts.entry(JsKey(row.get(key))).or_insert(0usize) += 1;
        }
    }
    candidates
        .iter()
        .flat_map(|row| [row.get("source_node_uuid"), row.get("target_node_uuid")])
        .rev()
        .max_by_key(|id| counts[&JsKey(*id)])
        .flatten()
}

impl Client<'_> {
    fn entity(
        &self,
        query: &str,
        group: &str,
        limit: usize,
        rows: Vec<Value>,
    ) -> Result<(Option<Value>, Vec<Value>)> {
        let needle = query.trim_matches(js_space).to_lowercase();
        let mut candidates = Vec::new();
        for row in rows {
            if mentions(&row, &needle)? {
                candidates.push(row);
            }
        }
        if candidates.is_empty() {
            return Ok((Some(Value::Null), candidates));
        }
        let node = center(&candidates);
        let mut request = json!({"group_id":group,"max_facts":limit});
        if let Some(id) = node {
            request["center_node_uuid"] = id.clone();
        }
        request["messages"] = json!([{"content":query,"role_type":"user","role":null}]);
        let around = self.facts("/get-memory", request)?;
        let mut seen = HashSet::new();
        let mut selected = Vec::new();
        for fact in around.iter().chain(&candidates) {
            let id = JsKey(fact.get("uuid"));
            if seen.contains(&id) {
                continue;
            }
            if JsKey(fact.get("source_node_uuid")) == JsKey(node)
                || JsKey(fact.get("target_node_uuid")) == JsKey(node)
                || mentions(fact, &needle)?
            {
                seen.insert(id);
                if selected.len() < limit {
                    selected.push(fact.clone());
                }
            }
        }
        Ok((node.cloned(), selected))
    }

    pub(super) fn lookup(
        &self,
        query: &str,
        groups: &[&str],
        limit: usize,
        scan: usize,
        entity: bool,
    ) -> Result<Value> {
        let request = json!({
            "group_ids":(!groups.is_empty()).then_some(groups),
            "query":query,
            "max_facts":if entity { limit.max(20) } else { limit },
        });
        let rows = self.facts("/search", request)?;
        let (mut output, mut rows) = if entity {
            let (node, rows) = self.entity(query, groups[0], limit, rows)?;
            let mut result = json!({"entity":query,"group":groups[0]});
            if let Some(id) = node {
                result["node"] = id;
            }
            (result, rows)
        } else {
            (json!({}), rows)
        };
        let mut sources = Vec::new();
        if rows.iter().any(|f| !items(f, "episodes").is_empty()) {
            for group in groups {
                for e in
                    self.episodes(group, scan, &[("uuid", Keep), ("source_description", Keep)])?
                {
                    if e.is_null() {
                        return Err(Error(
                            "UNKNOWN_ERROR",
                            "null is not an object (evaluating 'episode.uuid')".into(),
                        ));
                    }
                    if let Some(id) = e.get("uuid") {
                        sources.push((id.clone(), source(&e)));
                    }
                }
            }
        }
        let known: HashMap<_, _> = sources
            .iter()
            .map(|(id, info)| (JsKey(Some(id)), info))
            .collect();
        for f in &mut rows {
            f["sources"] = items(f, "episodes")
                .iter()
                .map(|e| {
                    let s = known.get(&JsKey(Some(e))).copied().unwrap_or(&Value::Null);
                    json!({"episode":e,"ref":s["ref"],"url":s["url"]})
                })
                .collect();
        }
        output["facts"] = Value::Array(rows);
        Ok(output)
    }
}
