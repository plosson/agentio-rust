use super::*;

/// A service explicitly opts into reading a credential to decorate a listing.
/// This is separate from the metadata visible in the owner's dashboard.
#[derive(Clone, Copy)]
pub(crate) enum Detail {
    Field(&'static str),
    Github,
    Chat,
    Drive,
    Memory,
    Recommand,
    Revolut,
    Spotify,
    Falco,
    Slack,
}

impl Detail {
    fn render(self, c: &Value) -> String {
        // Some plugins test the field, others test only the grant itself.
        // Keep missing, null, empty and numeric labels distinct as in JS.
        let field = |key| js_field(c, key);
        let has = |key: &str| js_truthy(&c[key]);
        let suffix = match self {
            Self::Github if has("username") => return format!(" ({})", field("username")),
            Self::Chat => if c["type"] == "webhook" {
                "webhook"
            } else {
                "oauth"
            }
            .into(),
            Self::Drive if js_truthy(c) => format!(
                "{} ({})",
                field("email"),
                if c["accessLevel"] == "full" {
                    "full"
                } else {
                    "read-only"
                }
            ),
            Self::Field(key) if has(key) => field(key),
            Self::Memory if has("baseUrl") => {
                let mut label = field("baseUrl");
                if has("defaultGroup") {
                    label.push_str(&format!(" (group {})", field("defaultGroup")));
                }
                label
            }
            Self::Recommand | Self::Revolut if js_truthy(c) => {
                let mut label = field("environment");
                if matches!(self, Self::Recommand) && has("teamName") {
                    label.push_str(&format!(" · {}", field("teamName")));
                }
                label
            }
            Self::Spotify if has("displayName") => field("displayName"),
            Self::Spotify if has("userId") => field("userId"),
            Self::Falco if js_truthy(c) => format!(
                "{} ({})",
                field("userEmail"),
                field(if c["organizationName"].is_null() {
                    "organizationId"
                } else {
                    "organizationName"
                })
            ),
            Self::Slack if c["type"] == "token" => {
                let team = if c["teamName"].is_null() {
                    "user token".into()
                } else {
                    field("teamName")
                };
                format!("{team} (token)")
            }
            Self::Slack if has("channelName") => format!("#{}", field("channelName")),
            Self::Slack => "webhook".into(),
            _ => return String::new(),
        };
        format!(" - {suffix}")
    }
}
pub(crate) enum Listing<'a> {
    Local(&'a Store),
    Remote(&'a crate::remote::Hub),
}

impl Listing<'_> {
    fn detail(
        &self,
        format: Detail,
        svc: &str,
        id: &str,
        a: &Args,
    ) -> crate::remote::HubResult<String> {
        match self {
            Self::Local(store) => {
                crate::usage::local(store, svc, id, a);
                Ok(format.render(&store.data["credentials"][svc][id]))
            }
            Self::Remote(hub) => match hub.credentials(svc, id, a) {
                Ok(grant) => Ok(format.render(&grant["credentials"])),
                // A listing uses a non-strict credential read. --strict only
                // changes the exit status after all rows have been printed.
                Err(e) if e.code == "NOT_FOUND" => Ok(format.render(&Value::Null)),
                Err(e) => Err(e),
            },
        }
    }
}

// Both list commands sort with a.name.localeCompare(b.name). A legacy
// value in the first position is coerced as an argument, while later names
// must provide the method. A singleton never invokes the comparator.
pub(crate) fn sorted_profiles(entries: &[Value]) -> Result<Vec<(String, &Value)>> {
    let mut rows = Vec::with_capacity(entries.len());
    for (index, entry) in entries.iter().enumerate() {
        if entry.is_null() {
            return Err(Error(
                "UNKNOWN_ERROR",
                "Cannot destructure property 'name' from null or undefined value".into(),
            ));
        }
        let name = crate::vault::name_value(entry);
        if index > 0 {
            match name {
                None | Some(Value::Null) => return Err(js_missing_object(name, "a.name.localeCompare")),
                Some(Value::String(_)) => {}
                _ => return Err(Error("UNKNOWN_ERROR", "a.name.localeCompare is not a function. (In 'a.name.localeCompare(b.name)', 'a.name.localeCompare' is undefined)".into())),
            }
        }
        rows.push((
            name.map(js_label).unwrap_or_else(|| "undefined".into()),
            entry,
        ));
    }
    rows.sort_by(|a, b| compare_names(&a.0, &b.0));
    Ok(rows)
}

pub fn list(svc: &str, a: &Args, entries: &[Value], source: Listing<'_>) -> Result<()> {
    if entries.is_empty() {
        println!(
            "No {} profiles configured.\nRun: agentio {svc} profile add",
            display_name(svc)
        );
        return Ok(());
    }
    let sorted = sorted_profiles(entries)?;
    let mut failures = vec![];
    let format = crate::plugins::lookup(svc).and_then(|plugin| plugin.listing);
    // Keep local usage writes serial. Only the rendered strings and errors
    // survive each remote read, never the grants themselves.
    let results = match format {
        None => sorted.iter().map(|_| Ok(String::new())).collect(),
        Some(format) if matches!(source, Listing::Remote(_)) => {
            crate::remote::ordered_reads(&sorted, |(id, _)| source.detail(format, svc, id, a))
        }
        Some(format) => sorted
            .iter()
            .map(|(id, _)| source.detail(format, svc, id, a))
            .collect(),
    };
    for ((id, e), result) in sorted.iter().zip(results) {
        let ro = read_only_marker(e);
        let desc = description_suffix(e)?;
        let extra = match result {
            Ok(info) => info,
            Err(error) => {
                failures.push((error.code, id.as_str()));
                format!(" - ERROR {}: {}", error.code, error.detail)
            }
        };
        println!("{id}{ro}{extra}{desc}");
    }
    if a.has("strict") && !failures.is_empty() {
        let names = failures
            .iter()
            .map(|(_, id)| *id)
            .collect::<Vec<_>>()
            .join(", ");
        return Err(Error(
            // The aggregate is a labelled CLI error even if the original
            // credential read threw an ordinary exception.
            match failures[0].0 {
                "UNKNOWN_ERROR" => Error::LABELLED_UNKNOWN,
                code => code,
            },
            format!(
                "{} of {} {svc} profiles failed: {names}\nSuggestion: Run: agentio profile reauth {svc} <name>",
                failures.len(),
                entries.len()
            ),
        ));
    }
    Ok(())
}
