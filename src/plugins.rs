//! Shared service host. A remote command and a local command resolve the same
//! profile and invoke the same handler. Credentials are fetched only on use.
use crate::{
    cli::*, elastic, memory, profiles, remote::Hub, secrets, services, store::Store, vault,
};
use serde_json::Value;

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
    pub fn data_mut(&mut self) -> &mut Value {
        match self {
            Self::Local(store) => &mut store.data,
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
fn read_only_error(service: &str, profile: &str, op: &str, remote: bool) -> Error {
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

type Setup = fn(&mut dyn profiles::Target, &Args) -> Result<()>;
type Validate = fn(&str, &Value) -> Result<String>;
type Handler = fn(&Context<'_>) -> Result<()>;
pub type Reauthenticate = fn(&Args, &str, &Value) -> Result<Value>;
pub struct Plugin {
    pub id: &'static str,
    setup: Option<Setup>,
    handler: Handler,
    pub validate: Validate,
    pub reauthenticate: Option<Reauthenticate>,
    pub refresh: Option<fn(&Value, crate::lifecycle::Refresh) -> Result<Option<Value>>>,
    /// Credentials returned to a scoped agent must omit refresh material.
    pub private_fields: &'static [&'static str],
}
impl Plugin {
    const fn with_renewal(mut self, renew: Reauthenticate) -> Self {
        self.reauthenticate = Some(renew);
        self
    }
    const fn atlassian(id: &'static str) -> Self {
        Self {
            id,
            setup: Some(crate::atlassian::setup),
            validate: crate::atlassian::validate,
            handler: crate::atlassian::run,
            refresh: Some(crate::atlassian::refresh),
            reauthenticate: Some(crate::atlassian::renew),
            private_fields: &["refreshToken"],
        }
    }

    const fn new(
        id: &'static str,
        setup: Option<Setup>,
        handler: Handler,
        validate: Validate,
    ) -> Self {
        Self {
            id,
            setup,
            validate,
            handler,
            refresh: None,
            reauthenticate: None,
            private_fields: &[],
        }
    }
    const fn google(id: &'static str, handler: Handler) -> Self {
        Self {
            id,
            handler,
            setup: Some(crate::google::setup),
            validate: crate::google::validate,
            private_fields: &["refreshToken", "refresh_token"],
            refresh: Some(crate::google::refresh),
            reauthenticate: Some(crate::google::renew),
        }
    }
    pub fn public_credentials(&self, credentials: &Value) -> Value {
        let mut out = credentials.clone();
        if let Some(fields) = out.as_object_mut() {
            for key in self.private_fields {
                fields.remove(*key);
            }
        }
        out
    }
}
pub static REGISTRY: &[Plugin] = &[
    Plugin {
        id: "falco",
        setup: Some(crate::falco::setup),
        handler: crate::falco::run,
        validate: crate::falco::validate,
        refresh: Some(crate::falco::refresh),
        reauthenticate: Some(crate::falco::renew),
        private_fields: &["refreshToken"],
    },
    Plugin {
        id: "revolut",
        setup: Some(crate::revolut::setup),
        handler: crate::revolut::run,
        validate: crate::revolut::validate,
        refresh: Some(crate::revolut::refresh),
        reauthenticate: Some(|a, id, c| crate::revolut::signin(c, Some(id), a.has("no-browser"))),
        private_fields: &["refreshToken", "privateKey"],
    },
    Plugin::new(
        "picsi",
        Some(crate::picsi::setup),
        crate::picsi::run,
        crate::picsi::validate,
    )
    .with_renewal(|a, _, _| crate::picsi::signin(a)),
    Plugin::new(
        "kite",
        Some(crate::kite::setup),
        crate::kite::run,
        crate::kite::validate,
    )
    .with_renewal(crate::kite::renew),
    Plugin {
        id: "spotify",
        setup: Some(crate::spotify::setup),
        handler: crate::spotify::run,
        refresh: Some(crate::spotify::refresh),
        reauthenticate: Some(crate::spotify::renew),
        validate: crate::spotify::validate,
        private_fields: &["refreshToken"],
    },
    Plugin {
        id: "claude",
        setup: Some(crate::claude::setup),
        handler: crate::claude::run,
        refresh: Some(crate::claude::refresh),
        reauthenticate: Some(crate::claude::renew),
        validate: crate::claude::validate,
        private_fields: &["refreshToken"],
    },
    Plugin::new(
        "github",
        Some(crate::github::setup),
        crate::github::uninstall,
        crate::github::validate,
    )
    .with_renewal(crate::github::renew),
    Plugin::new(
        "recommand",
        Some(crate::recommand::setup),
        crate::recommand::run,
        crate::recommand::validate,
    ),
    Plugin::new(
        "higgsfield",
        Some(crate::higgsfield::setup),
        crate::higgsfield::run,
        crate::higgsfield::validate,
    ),
    Plugin::atlassian("jira"),
    Plugin::atlassian("confluence"),
    Plugin {
        id: "dropbox",
        setup: Some(crate::dropbox::setup),
        validate: crate::dropbox::validate,
        handler: crate::dropbox::run,
        refresh: Some(crate::dropbox::refresh),
        reauthenticate: Some(crate::dropbox::renew),
        private_fields: &["refreshToken"],
    },
    Plugin {
        id: "chatgpt",
        setup: Some(crate::ask::chatgpt::setup),
        validate: crate::ask::validate,
        handler: crate::ask::chatgpt,
        refresh: Some(crate::ask::chatgpt::refresh),
        reauthenticate: Some(crate::ask::chatgpt::renew),
        private_fields: &["refreshToken"],
    },
    Plugin::new(
        "jev",
        Some(crate::ask::setup),
        crate::ask::evaluate,
        crate::ask::validate,
    ),
    Plugin::new(
        "discourse",
        Some(crate::discourse::setup),
        crate::discourse::run,
        crate::discourse::validate,
    ),
    Plugin::new(
        "pagerio",
        Some(crate::pagerio::setup),
        crate::pagerio::run,
        crate::pagerio::validate,
    ),
    Plugin::new(
        "elastic",
        Some(elastic::setup),
        elastic::run,
        crate::elastic::validate,
    ),
    Plugin::google("gcal", crate::google::calendar::run),
    Plugin::google("gchat", crate::google::chat::run),
    Plugin::google("gdrive", crate::google::files::run),
    Plugin::google("gdocs", crate::google::files::run),
    Plugin::google("gsheets", crate::google::files::run),
    Plugin::google("gslides", crate::google::files::run),
    Plugin::google("gscript", crate::google::files::run),
    Plugin::google("gmail", crate::google::gmail::run),
    Plugin::google("gtasks", crate::google::tasks::run),
    Plugin::new(
        "memory",
        Some(memory::setup),
        memory::run,
        crate::services::validate,
    ),
    Plugin::new(
        "metube",
        Some(crate::metube::setup),
        crate::metube::run,
        crate::metube::validate,
    ),
    Plugin::new(
        "notes",
        Some(services::setup_notes),
        services::run,
        crate::services::validate,
    ),
    Plugin::new(
        "sql",
        Some(crate::sql::setup),
        crate::sql::run,
        crate::sql::validate,
    ),
    Plugin::new(
        "slack",
        Some(crate::slack::setup),
        crate::slack::run,
        crate::slack::validate,
    ),
];
pub fn lookup(id: &str) -> Option<&'static Plugin> {
    REGISTRY.iter().find(|p| p.id == id)
}
pub fn setup(store: &mut Store, a: &Args, svc: &str) -> Result<()> {
    if svc == "secrets" {
        return profiles::run(store, a, svc, "add", false);
    }
    configure(store, a, svc)
}
pub fn configure(store: &mut dyn profiles::Target, a: &Args, svc: &str) -> Result<()> {
    if svc == "secrets" {
        profiles::add(store, a, svc, "default", serde_json::json!({"values":{}}))?;
        return Ok(());
    }
    let f = lookup(svc).and_then(|p| p.setup).ok_or_else(|| {
        invalid(format!(
            "Profile setup for {svc} is unavailable in this build"
        ))
    })?;
    f(store, a)
}
pub fn dispatch(mut backend: Backend, a: &Args) -> Result<()> {
    let svc = a.path[0].as_str();
    let plugin = lookup(svc);
    if svc != "secrets" && plugin.is_none() {
        return Err(invalid(format!(
            "No native handler for {}",
            a.path.join(" ")
        )));
    }
    let entry = profiles::resolve(backend.data(), svc, a)?;
    let id = vault::name(entry)
        .ok_or_else(|| config("Malformed profile"))?
        .to_owned();
    let mut read_only = entry["readOnly"] == true;
    if let Backend::Local(store) = &backend {
        crate::usage::local(store, svc, &id, a)
    }
    if let Backend::Remote(hub, data) = &mut backend {
        let response = hub.credentials(svc, &id, a)?;
        read_only |= response["readOnly"] == true;
        if !response["credentials"].is_object() {
            return Err(config("Invalid credentials from hub"));
        }
        data["credentials"][svc][&id] = response["credentials"].clone();
    }
    let remote = matches!(&backend, Backend::Remote(..));
    if svc == "secrets" {
        if read_only {
            let action = match a.path[1].as_str() {
                "set" => Some("set a secret"),
                "import" => Some("import secrets"),
                "unset" => Some("remove a secret"),
                _ => None,
            };
            if let Some(action) = action {
                return Err(read_only_error(svc, &id, action, remote));
            }
        }
        return secrets::run(backend, a, &a.path[1]);
    }
    let plugin = plugin.unwrap();
    if let Backend::Local(store) = &mut backend {
        crate::lifecycle::update(
            store,
            svc,
            &id,
            &Value::Null,
            crate::lifecycle::Refresh::Local,
        )?;
    }
    let credentials = backend.data()["credentials"][svc][&id].clone();
    if !credentials.is_object() {
        return Err(Error("NOT_FOUND", "No credentials stored".into()));
    }
    let ctx = Context {
        remote,
        args: a,
        service: svc,
        profile: &id,
        credentials: &credentials,
        read_only,
    };
    if svc == "github" && ctx.op() == "install" {
        ctx.writable("install secrets")?;
        let Backend::Local(store) = &backend else {
            return Err(config(
                "Installing GitHub Actions secrets requires a local vault",
            ));
        };
        let (key, encrypted) = vault::github_export(&store.data)?;
        drop(backend);
        return crate::github::install(&ctx, &key, &encrypted);
    }
    // Network calls and long-running commands must not hold the vault writer lock.
    drop(backend);
    (plugin.handler)(&ctx)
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
