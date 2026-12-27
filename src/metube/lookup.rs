use super::*;

/// Each polling response is a new snapshot. A server key takes precedence
/// over any short ID and the first matching queue entry wins.
#[derive(Default)]
pub(super) struct Lookup<'a> {
    keys: HashMap<Option<&'a Value>, &'a Value>,
    ids: HashMap<Option<&'a Value>, Option<&'a Value>>,
    null_row: bool,
}

// Separate JSON responses cannot share object or array identity.
pub(super) fn comparable(key: Option<&Value>) -> bool {
    !key.is_some_and(|v| v.is_array() || v.is_object())
}

impl<'a> Lookup<'a> {
    pub fn new(rows: &'a [Value]) -> Self {
        let mut index = Self::default();
        for row in rows {
            // Bun searches keys with Array.find. A null row matters only
            // when the search reaches it, before the fallback scan by ID.
            if row.is_null() {
                index.null_row = true;
                break;
            }
            if comparable(row.get("url")) {
                index.keys.entry(row.get("url")).or_insert(row);
            }
            if !comparable(row.get("id")) {
                continue;
            }
            index
                .ids
                .entry(row.get("id"))
                .and_modify(|v| *v = None)
                .or_insert(Some(row));
        }
        index
    }

    pub fn by_key(&self, key: &ServerKey) -> Result<Option<&'a Value>> {
        if let Some(row) = self.keys.get(&key.as_ref()) {
            return Ok(Some(*row));
        }
        if self.null_row {
            return Err(js_missing_object(Some(&Value::Null), "d.url"));
        }
        Ok(None)
    }

    pub fn resolve(&self, key: &ServerKey) -> Result<Value> {
        if let Some(row) = self.by_key(key)? {
            return Ok(row.clone());
        }
        match self.ids.get(&key.as_ref()) {
            Some(Some(row)) => Ok((*row).clone()),
            Some(None) => Err(invalid(format!(
                "Several downloads have the id {}\nSuggestion: Use its key instead (agentio metube list)",
                key_label(key)
            ))),
            _ => Err(Error(
                "NOT_FOUND",
                format!(
                    "No download {} on the server\nSuggestion: agentio metube list",
                    key_label(key)
                ),
            )),
        }
    }
}

#[test]
fn large_playlist_resolves_in_request_order() {
    let rows = (0..10000)
        .map(|id| json!({"url":format!("key-{id}"),"id":format!("id-{id}")}))
        .collect::<Vec<_>>();
    let index = Lookup::new(&rows);
    for id in (0..rows.len()).rev() {
        let key = Some(json!(format!("key-{id}")));
        let short = Some(json!(format!("id-{id}")));
        assert_eq!(index.by_key(&key).unwrap(), Some(&rows[id]));
        assert_eq!(index.resolve(&short).unwrap(), rows[id]);
    }
}
