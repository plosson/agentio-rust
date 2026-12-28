//! Shared service host. A remote command and a local command resolve the same
//! profile and invoke the same handler. Credentials are fetched only on use.
mod description;
pub(crate) mod github_vault;
use crate::google::text;
use crate::profiles::Detail;
use crate::{cli::*, elastic, memory, notes, profiles, remote::Hub, secrets, store::Store, vault};
pub(crate) use description::Description;
use serde_json::Value;
use std::path::Path;

pub enum Backend {
    Local(Store),
    Remote(Hub, Value),
}
impl Backend {
    pub fn data(&self) -> &Value {
        match self {
            Self::Local(store) => &store.data,
            Self::Remote(_, v) => v,
        }
    }
}
pub struct Context<'a> {
    pub args: &'a Args,
    pub service: &'a str,
    pub profile: &'a str,
    pub credentials: &'a Value,
    pub read_only: bool,
    pub remote: bool,
}
pub(crate) fn read_only_error(service: &str, profile: &str, op: &str, remote: bool) -> Error {
    let suggestion = if remote {
        "The profile or the key is read-only on the vault hub; change it there".to_string()
    } else {
        format!(
            "To modify this profile's access: agentio {service} profile update --profile {profile} --no-read-only"
        )
    };
    Error(
        "PERMISSION_DENIED",
        format!("Cannot {op}: profile \"{profile}\" is read-only\nSuggestion: {suggestion}"),
    )
}
impl Context<'_> {
    pub fn writable(&self, op: &str) -> Result<()> {
        if self.read_only {
            return Err(read_only_error(self.service, self.profile, op, self.remote));
        }
        Ok(())
    }
    pub fn op(&self) -> String {
        self.args.path[1..].join(" ")
    }
}

type Setup = fn(&Args) -> Result<profiles::SetupResult>;
type Validate = fn(&str, &Value) -> Result<String>;
/// Text summaries omit empty strings. Optional values preserve a plugin's
/// exact JSON label, including explicit null and the empty string.
pub(crate) enum Validator {
    /// A count or label derived from stored data without I/O or refresh.
    StoredSummary(fn(&Value) -> String),
    Summary(Validate),
    Optional(fn(&str, &Value) -> Result<Option<Value>>),
}
impl Validator {
    pub fn check(&self, id: &str, c: &Value) -> Result<Option<Value>> {
        match self {
            Self::StoredSummary(summary) => Ok(Some(Value::String(summary(c)))),
            Self::Summary(check) => check(id, c).map(|s| (!s.is_empty()).then(|| Value::String(s))),
            Self::Optional(check) => check(id, c),
        }
    }
}
type Handler = fn(&Context<'_>) -> Result<()>;
pub type Reauthenticate = fn(&Args, &str, &Value) -> Result<Value>;
enum CommandHandler {
    Service(Handler),
    GithubVault,
    // A profile editor validates input before obtaining credentials and
    // writes the resulting profile back through its original backend.
    Profile(fn(Backend, &Args) -> Result<()>),
}
pub struct Plugin {
    pub id: &'static str,
    setup: Setup,
    prepare: Option<fn(&mut Args) -> Result<()>>,
    pub(crate) listing: Option<Detail>,
    pub(crate) describe: Option<fn(&Value) -> Description>,
    handler: CommandHandler,
    pub(crate) validate: Validator,
    pub reauthenticate: Option<Reauthenticate>,
    pub refresh: Option<fn(&Value, crate::lifecycle::Refresh) -> Result<Option<Value>>>,
    /// Credentials returned to a scoped agent must omit refresh material.
    pub private_fields: &'static [&'static str],
}
impl Plugin {
    const fn with_prepare(mut self, prepare: fn(&mut Args) -> Result<()>) -> Self {
        self.prepare = Some(prepare);
        self
    }

    const fn with_description(mut self, describe: fn(&Value) -> Description) -> Self {
        self.describe = Some(describe);
        self
    }
    const fn with_listing(mut self, detail: Detail) -> Self {
        self.listing = Some(detail);
        self
    }

    const fn with_renewal(mut self, renew: Reauthenticate) -> Self {
        self.reauthenticate = Some(renew);
        self
    }
    const fn atlassian(id: &'static str) -> Self {
        Self {
            id,
            setup: crate::atlassian::setup,
            prepare: Some(crate::atlassian::prepare),
            listing: Some(Detail::Field("siteUrl")),
            describe: Some(|c| Description::link(text(c, "siteUrl"))),
            validate: Validator::Optional(crate::atlassian::validate),
            handler: CommandHandler::Service(crate::atlassian::run),
            refresh: Some(crate::atlassian::refresh),
            reauthenticate: Some(crate::atlassian::renew),
            private_fields: &["refreshToken"],
        }
    }

    const fn new(id: &'static str, setup: Setup, handler: Handler, validate: Validate) -> Self {
        Self::with_validator(id, setup, handler, Validator::Summary(validate))
    }
    const fn with_validator(
        id: &'static str,
        setup: Setup,
        handler: Handler,
        validate: Validator,
    ) -> Self {
        Self {
            id,
            setup,
            prepare: None,
            listing: None,
            describe: None,
            validate,
            handler: CommandHandler::Service(handler),
            refresh: None,
            reauthenticate: None,
            private_fields: &[],
        }
    }
    const fn google_snake(id: &'static str, handler: Handler) -> Self {
        Self {
            refresh: Some(crate::google::refresh_snake),
            ..Self::google(id, handler)
        }
    }
    const fn google(id: &'static str, handler: Handler) -> Self {
        Self {
            id,
            handler: CommandHandler::Service(handler),
            setup: crate::google::setup,
            prepare: None,
            listing: Some(Detail::Field("email")),
            describe: Some(|c| Description::account(text(c, "email"))),
            validate: Validator::Optional(crate::google::validate),
            private_fields: &["refreshToken", "refresh_token"],
            refresh: Some(crate::google::refresh_camel),
            reauthenticate: Some(crate::google::renew),
        }
    }
    pub fn public_credentials(&self, credentials: &Value) -> Value {
        if self.refresh.is_none() {
            return credentials.clone();
        }
        let mut out = crate::lifecycle::credential_fields(credentials).into_owned();
        if let Some(fields) = out.as_object_mut() {
            for key in self.private_fields {
                fields.remove(*key);
            }
        }
        out
    }
}

// A session owns live state in the daemon. It never uses the ordinary
// credential dispatch path or exposes its credentials to a remote CLI.
pub struct Session {
    pub id: &'static str,
    pub run: fn(&Path, &Args, Option<Hub>) -> Result<()>,
    pub health: fn(&Path, &str, Option<&Hub>) -> crate::remote::HubResult<Value>,
    pub edit: fn(&Path, &str, Option<&str>) -> Result<()>,
}

pub enum Service {
    Profile(Plugin),
    Stateless {
        id: &'static str,
        run: fn(&Args, &str) -> Result<()>,
    },
    Session(Session),
}
impl Service {
    pub fn id(&self) -> &'static str {
        match self {
            Self::Profile(p) => p.id,
            Self::Stateless { id, .. } => id,
            Self::Session(s) => s.id,
        }
    }
    pub fn addable(&self) -> bool {
        !matches!(self, Self::Stateless { .. })
    }
}

fn prepare_prompt(a: &mut Args) -> Result<()> {
    if a.path.get(1).is_some_and(|op| op == "ask") {
        crate::ask::prepare(a)?;
    }
    Ok(())
}

// Keep the upstream registration order independent of the order in which
// profiles happen to be stored in a vault.
pub static REGISTRY: &[Service] = &[
    Service::Profile(Plugin {
        id: "chatgpt",
        describe: Some(description::chatgpt),
        setup: crate::ask::chatgpt::setup,
        prepare: Some(prepare_prompt),
        listing: None,
        validate: Validator::Optional(crate::ask::validate),
        handler: CommandHandler::Service(crate::ask::chatgpt),
        refresh: Some(crate::ask::chatgpt::refresh),
        reauthenticate: Some(crate::ask::chatgpt::renew),
        private_fields: &["refreshToken"],
    }),
    Service::Profile(Plugin {
        id: "claude",
        describe: Some(description::claude),
        setup: crate::claude::setup,
        prepare: Some(|a| {
            prepare_prompt(a)?;
            crate::claude::prepare(a)
        }),
        listing: None,
        handler: CommandHandler::Service(crate::claude::run),
        refresh: Some(crate::claude::refresh),
        reauthenticate: Some(crate::claude::renew),
        validate: Validator::Optional(crate::claude::validate),
        private_fields: &["refreshToken"],
    }),
    Service::Profile(Plugin::atlassian("confluence")),
    Service::Profile(
        Plugin::new(
            "discourse",
            crate::discourse::setup,
            crate::discourse::run,
            crate::discourse::validate,
        )
        .with_description(|c| Description::both(text(c, "username"), text(c, "baseUrl")))
        .with_listing(Detail::Field("baseUrl"))
        .with_prepare(|a| {
            if a.path == ["discourse", "get"] {
                crate::discourse::topic_id(a)?;
            }
            Ok(())
        }),
    ),
    Service::Profile(Plugin {
        id: "dropbox",
        describe: Some(|c| description::fallback(c, "email", "name")),
        setup: crate::dropbox::setup,
        prepare: None,
        listing: Some(Detail::Field("email")),
        validate: Validator::Summary(crate::dropbox::validate),
        handler: CommandHandler::Service(crate::dropbox::run),
        refresh: Some(crate::dropbox::refresh),
        reauthenticate: Some(crate::dropbox::renew),
        private_fields: &["refreshToken"],
    }),
    Service::Profile(
        Plugin::new(
            "elastic",
            elastic::setup,
            elastic::run,
            crate::elastic::validate,
        )
        .with_description(description::elastic)
        .with_prepare(crate::elastic::prepare),
    ),
    Service::Profile(Plugin {
        id: "falco",
        describe: Some(description::falco),
        setup: crate::falco::setup,
        prepare: Some(crate::falco::prepare),
        listing: Some(Detail::Falco),
        handler: CommandHandler::Service(crate::falco::run),
        validate: Validator::Summary(crate::falco::validate),
        refresh: Some(crate::falco::refresh),
        reauthenticate: Some(crate::falco::renew),
        private_fields: &["refreshToken"],
    }),
    Service::Profile(
        Plugin::google_snake("gcal", crate::google::calendar::run)
            .with_prepare(crate::google::calendar::prepare),
    ),
    Service::Profile(
        Plugin::google("gchat", crate::google::chat::run)
            .with_listing(Detail::Chat)
            .with_prepare(crate::google::chat::prepare),
    ),
    Service::Profile(
        Plugin::google("gdocs", crate::google::files::run)
            .with_prepare(crate::google::files::prepare),
    ),
    Service::Profile(
        Plugin::google("gdrive", crate::google::files::run)
            .with_listing(Detail::Drive)
            .with_prepare(crate::google::files::prepare),
    ),
    Service::Profile(Plugin {
        id: "github",
        setup: crate::github::setup,
        handler: CommandHandler::GithubVault,
        validate: Validator::Optional(crate::github::validate),
        describe: Some(description::github),
        listing: Some(Detail::Github),
        reauthenticate: Some(crate::github::renew),
        refresh: None,
        private_fields: &[],
        prepare: Some(|a| {
            if matches!(
                a.path.get(1).map(String::as_str),
                Some("install" | "uninstall")
            ) {
                github_vault::repository(a)?;
            }
            Ok(())
        }),
    }),
    Service::Profile(
        Plugin::google_snake("gmail", crate::google::gmail::run)
            .with_prepare(crate::google::gmail::prepare),
    ),
    Service::Profile(
        Plugin::google("gsheets", crate::google::files::run)
            .with_prepare(crate::google::files::prepare),
    ),
    Service::Profile(
        Plugin::google("gslides", crate::google::files::run)
            .with_prepare(crate::google::files::prepare),
    ),
    Service::Profile(
        Plugin::google("gscript", crate::google::files::run)
            .with_prepare(crate::google::files::prepare),
    ),
    Service::Profile(
        Plugin::google_snake("gtasks", crate::google::tasks::run)
            .with_prepare(crate::google::tasks::prepare),
    ),
    Service::Profile(
        Plugin::new(
            "jev",
            crate::jev::setup,
            crate::jev::run,
            crate::jev::validate,
        )
        .with_description(|c| Description::account(text(c, "model")))
        .with_prepare(crate::jev::prepare),
    ),
    Service::Profile(Plugin::atlassian("jira")),
    Service::Profile(
        Plugin::with_validator(
            "kite",
            crate::kite::setup,
            crate::kite::run,
            Validator::Optional(crate::kite::validate),
        )
        .with_description(|c| Description::both(text(c, "email"), text(c, "baseUrl")))
        .with_prepare(crate::kite::prepare)
        .with_listing(Detail::Field("baseUrl"))
        .with_renewal(crate::kite::renew),
    ),
    Service::Profile(
        Plugin::new("memory", memory::setup, memory::run, memory::validate)
            .with_description(description::base_url)
            .with_listing(Detail::Memory)
            .with_prepare(crate::memory::prepare),
    ),
    Service::Profile(
        Plugin::new(
            "metube",
            crate::metube::setup,
            crate::metube::run,
            crate::metube::validate,
        )
        .with_description(|c| Description::both(text(c, "username"), text(c, "url")))
        .with_prepare(|a| crate::metube::prepare(a)),
    ),
    Service::Profile(
        Plugin::new(
            "higgsfield",
            crate::higgsfield::setup,
            crate::higgsfield::run,
            crate::higgsfield::validate,
        )
        .with_description(description::higgsfield)
        .with_prepare(|a| crate::higgsfield::validate_args(a)),
    ),
    Service::Profile(
        Plugin::new("notes", notes::setup, notes::run, notes::validate)
            .with_description(description::base_url)
            .with_listing(Detail::Field("baseUrl"))
            .with_prepare(crate::notes::prepare),
    ),
    Service::Profile(
        Plugin::new(
            "pagerio",
            crate::pagerio::setup,
            crate::pagerio::run,
            crate::pagerio::validate,
        )
        .with_prepare(|a| crate::pagerio::prepare(a)),
    ),
    Service::Profile(
        Plugin::new(
            "picsi",
            crate::picsi::setup,
            crate::picsi::run,
            crate::picsi::validate,
        )
        .with_description(|c| {
            Description::account(text(
                c,
                if js_truthy(&c["email"]) {
                    "email"
                } else {
                    "name"
                },
            ))
        })
        .with_renewal(|a, _, _| crate::picsi::signin(a))
        .with_prepare(|a| crate::picsi::prepare(a)),
    ),
    Service::Profile(
        Plugin::new(
            "recommand",
            crate::recommand::setup,
            crate::recommand::run,
            crate::recommand::validate,
        )
        .with_description(description::recommand)
        .with_listing(Detail::Recommand)
        .with_prepare(crate::recommand::prepare),
    ),
    Service::Profile(Plugin {
        id: "revolut",
        describe: None,
        setup: crate::revolut::setup,
        prepare: Some(|a| crate::revolut::prepare(a)),
        listing: Some(Detail::Revolut),
        handler: CommandHandler::Service(crate::revolut::run),
        validate: Validator::Summary(crate::revolut::validate),
        refresh: Some(crate::revolut::refresh),
        reauthenticate: Some(|a, id, c| crate::revolut::signin(c, Some(id), a.has("no-browser"))),
        private_fields: &["refreshToken", "privateKey"],
    }),
    Service::Stateless {
        id: "rss",
        run: crate::rss::run,
    },
    Service::Profile(Plugin {
        id: "secrets",
        describe: Some(|c| Description::account(secrets::count(c))),
        setup: secrets::setup,
        prepare: Some(secrets::prepare),
        listing: None,
        handler: CommandHandler::Profile(secrets::run),
        validate: Validator::StoredSummary(secrets::count),
        refresh: None,
        reauthenticate: None,
        private_fields: &[],
    }),
    Service::Profile(
        Plugin::new(
            "slack",
            crate::slack::setup,
            crate::slack::run,
            crate::slack::validate,
        )
        .with_description(description::slack)
        .with_listing(Detail::Slack)
        .with_prepare(crate::slack::prepare),
    ),
    Service::Profile(Plugin {
        id: "spotify",
        describe: Some(|c| description::fallback(c, "displayName", "userId")),
        setup: crate::spotify::setup,
        prepare: None,
        listing: Some(Detail::Spotify),
        handler: CommandHandler::Service(crate::spotify::run),
        refresh: Some(crate::spotify::refresh),
        reauthenticate: Some(crate::spotify::renew),
        validate: Validator::Optional(crate::spotify::validate),
        private_fields: &["refreshToken"],
    }),
    Service::Profile(
        Plugin::with_validator(
            "sql",
            crate::sql::setup,
            crate::sql::run,
            Validator::Optional(crate::sql::validate),
        )
        .with_description(|c| Description::account(text(c, "displayName")))
        .with_listing(Detail::Field("displayName"))
        .with_prepare(|a| {
            if a.path == ["sql", "query"] {
                crate::sql::prepare(a)
            } else {
                Ok(())
            }
        }),
    ),
    Service::Session(Session {
        id: "whatsapp",
        run: crate::whatsapp::run,
        health: crate::whatsapp::health,
        edit: crate::whatsapp::edit_profile,
    }),
];
/// Safe mode skips CLI discovery of plugins from disk, a vault or a hub.
pub(crate) fn safe_mode() -> bool {
    std::env::var("AGENTIO_SAFE_MODE").as_deref() == Ok("1")
}

/// Shared syntax for plugin identifiers and command path segments.
pub(crate) fn identifier(id: &str) -> bool {
    id.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Names owned by the application, including legacy names without help pages.
pub(crate) fn reserved(id: &str) -> bool {
    matches!(
        id,
        "config"
            | "daemon"
            | "docs"
            | "doctor"
            | "key"
            | "login"
            | "logout"
            | "mcp"
            | "plugin"
            | "profile"
            | "reauth"
            | "setup"
            | "skill"
            | "status"
            | "update"
            | "vault"
    )
}

pub fn find(id: &str) -> Option<&'static Service> {
    REGISTRY.iter().find(|s| s.id() == id)
}
pub fn lookup(id: &str) -> Option<&'static Plugin> {
    match find(id)? {
        Service::Profile(p) => Some(p),
        _ => None,
    }
}
pub fn session(id: &str) -> Option<&'static Session> {
    match find(id)? {
        Service::Session(s) => Some(s),
        _ => None,
    }
}
pub fn prepare(a: &mut Args) -> Result<()> {
    if let Some(prepare) = a
        .path
        .first()
        .and_then(|id| lookup(id))
        .and_then(|p| p.prepare)
    {
        prepare(a)?;
    }
    Ok(())
}
pub fn configure(a: &Args, svc: &str) -> Result<profiles::SetupResult> {
    let f = lookup(svc).map(|p| p.setup).ok_or_else(|| {
        invalid(format!(
            "Profile setup for {svc} is unavailable in this build"
        ))
    })?;
    f(a)
}
pub(crate) fn no_credentials(svc: &str, id: &str) -> Error {
    Error(
        "AUTH_FAILED",
        format!(
            "No credentials found for {svc} profile \"{id}\"\nSuggestion: Run: agentio {svc} profile add --profile {id}"
        ),
    )
}
pub fn dispatch(backend: Backend, a: &Args) -> Result<()> {
    let svc = a.path[0].as_str();
    let plugin = lookup(svc)
        .ok_or_else(|| invalid(format!("No native handler for {}", a.path.join(" "))))?;
    match plugin.handler {
        CommandHandler::Profile(run) => run(backend, a),
        CommandHandler::GithubVault => with_context(backend, a, github_vault::run),
        CommandHandler::Service(run) => with_context(backend, a, |backend, ctx| {
            // Network calls and long-running commands must not hold the vault writer lock.
            drop(backend);
            run(ctx)
        }),
    }
}

fn with_context(
    mut backend: Backend,
    a: &Args,
    run: impl FnOnce(Backend, &Context<'_>) -> Result<()>,
) -> Result<()> {
    let svc = a.path[0].as_str();
    let entry = profiles::resolve(backend.data(), svc, a)?;
    let id = vault::name(entry)
        .ok_or_else(|| config("Malformed profile"))?
        .to_owned();
    let mut read_only = entry["readOnly"] == true;
    if let Backend::Local(store) = &backend {
        crate::usage::local(store, svc, &id, a)
    }
    if let Backend::Remote(hub, data) = &mut backend {
        let response = hub
            .strict_credentials(svc, &id, a)
            .map_err(|e| e.command_error(a))?;
        read_only |= response["readOnly"] == true;
        if !response["credentials"].is_object() {
            return Err(config("Invalid credentials from hub"));
        }
        data["credentials"][svc][&id] = response["credentials"].clone();
    }
    let remote = matches!(&backend, Backend::Remote(..));
    if let Backend::Local(store) = &mut backend {
        crate::lifecycle::update(
            store,
            svc,
            &id,
            &Value::Null,
            crate::lifecycle::Refresh::Local,
        )?;
        read_only |= crate::lifecycle::read_only(&store.data, svc, &id)?;
    }
    let credentials = backend.data()["credentials"][svc][&id].clone();
    if !credentials.is_object() {
        return Err(no_credentials(svc, &id));
    }
    let ctx = Context {
        remote,
        args: a,
        service: svc,
        profile: &id,
        credentials: &credentials,
        read_only,
    };
    run(backend, &ctx)
}

#[test]
fn renewal_hooks_match_registered_service_capabilities() {
    for (id, p) in crate::catalog::load()["plugins"].as_object().unwrap() {
        assert_eq!(
            lookup(id).and_then(|p| p.reauthenticate).is_some(),
            p["admin"]["reauth"] == true,
            "{id}"
        );
    }
}

#[test]
fn registry_matches_bun_plugin_order_and_contracts() {
    let cat = crate::catalog::load();
    let expected = cat["plugins"]
        .as_object()
        .unwrap()
        .iter()
        .filter(|(_, plugin)| plugin["admin"].is_object())
        .map(|(id, _)| id.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        REGISTRY.iter().map(Service::id).collect::<Vec<_>>(),
        expected
    );
    let mut ids = std::collections::HashSet::new();
    for service in REGISTRY {
        let id = service.id();
        assert!(ids.insert(id) && !reserved(id), "{id}");
        let admin = &cat["plugins"][id]["admin"];
        assert_eq!(service.addable(), admin["addable"] == true, "{id}");
        assert_eq!(session(id).is_some(), admin["session"] == true, "{id}");
        if let Some(profile) = lookup(id) {
            assert!(
                profile.refresh.is_none() || !profile.private_fields.is_empty(),
                "{id}"
            );
        }
    }
}
