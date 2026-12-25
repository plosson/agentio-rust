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
    fn detail(&self, format: Detail, svc: &str, id: &str, a: &Args) -> Result<String> {
        match self {
            Self::Local(store) => {
                crate::usage::local(store, svc, id, a);
                Ok(format.render(&store.data["credentials"][svc][id]))
            }
            Self::Remote(hub) => match hub.credentials(svc, id, a) {
                Ok(grant) => Ok(format.render(&grant["credentials"])),
                // A listing uses a non-strict credential read. --strict only
                // changes the exit status after all rows have been printed.
                Err(Error("NOT_FOUND", _)) => Ok(format.render(&Value::Null)),
                Err(e) => Err(e),
            },
        }
    }
}

pub fn list(svc: &str, a: &Args, entries: &[Value], source: Listing<'_>) -> Result<()> {
    if entries.is_empty() {
        println!(
            "No {} profiles configured.\nRun: agentio {svc} profile add",
            display_name(svc)
        );
        return Ok(());
    }
    let mut sorted: Vec<_> = entries
        .iter()
        .map(|e| {
            name(e)
                .map(|id| (id, e))
                .ok_or_else(|| config("Malformed profile"))
        })
        .collect::<Result<_>>()?;
    sorted.sort_by(|a, b| compare_names(a.0, b.0));
    let mut failures = vec![];
    let format = crate::plugins::lookup(svc).and_then(|plugin| plugin.listing);
    // Overlap hub reads without retaining grants or spawning one thread per
    // profile in large vaults. Local reads stay serial for the usage store.
    for batch in sorted.chunks(16) {
        let results = match format {
            None => batch.iter().map(|_| Ok(String::new())).collect::<Vec<_>>(),
            Some(format) if matches!(source, Listing::Remote(_)) && batch.len() > 1 => {
                std::thread::scope(|scope| {
                    let jobs = batch
                        .iter()
                        .map(|(id, _)| scope.spawn(|| source.detail(format, svc, id, a)))
                        .collect::<Vec<_>>();
                    jobs.into_iter()
                        .map(|job| job.join().expect("profile listing worker"))
                        .collect()
                })
            }
            Some(format) => batch
                .iter()
                .map(|(id, _)| source.detail(format, svc, id, a))
                .collect(),
        };
        for (&(id, e), result) in batch.iter().zip(results) {
            let ro = if e["readOnly"] == true {
                " [read-only]"
            } else {
                ""
            };
            let desc = description_suffix(e);
            let extra = match result {
                Ok(info) => info,
                Err(error) => {
                    failures.push((error.0, id));
                    format!(" - ERROR {}: {}", error.0, error.message())
                }
            };
            println!("{id}{ro}{extra}{desc}");
        }
    }
    if a.has("strict") && !failures.is_empty() {
        let names = failures
            .iter()
            .map(|(_, id)| *id)
            .collect::<Vec<_>>()
            .join(", ");
        return Err(Error(
            failures[0].0,
            format!(
                "{} of {} {svc} profiles failed: {names}\nSuggestion: Run: agentio profile reauth {svc} <name>",
                failures.len(),
                entries.len()
            ),
        ));
    }
    Ok(())
}
