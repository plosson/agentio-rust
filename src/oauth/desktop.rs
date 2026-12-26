//! Public desktop app registrations, distinct from a user's OAuth grants.
use crate::cli::{Result, config};

pub(crate) struct DesktopApp {
    provider: &'static str,
    purpose: &'static str,
    bundled: Option<(&'static str, &'static str)>,
}

impl DesktopApp {
    const fn new(
        provider: &'static str,
        purpose: &'static str,
        id: Option<&'static str>,
        secret: Option<&'static str>,
    ) -> Self {
        let bundled = match (id, secret) {
            (None, None) => None,
            (Some(id), Some(secret)) if !id.is_empty() && !secret.is_empty() => Some((id, secret)),
            _ => panic!("A bundled desktop OAuth client requires both a nonempty ID and secret"),
        };
        Self {
            provider,
            purpose,
            bundled,
        }
    }

    pub(crate) fn registration(&self) -> Result<(String, String)> {
        let id = format!("AGENTIO_{}_CLIENT_ID", self.provider);
        let secret = format!("AGENTIO_{}_CLIENT_SECRET", self.provider);
        // Never combine a user's client ID with the distributor's secret or
        // vice versa. An explicit but incomplete override is a configuration error.
        let pair = (std::env::var_os(&id), std::env::var_os(&secret));
        if pair == (None, None)
            && let Some((id, secret)) = self.bundled
        {
            return Ok((id.into(), secret.into()));
        }
        let required = |value: Option<std::ffi::OsString>, name| {
            value
                .and_then(|s| s.into_string().ok())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| config(format!("Set {name} for {}", self.purpose)))
        };
        Ok((required(pair.0, id)?, required(pair.1, secret)?))
    }
}

pub(crate) const GOOGLE: DesktopApp = DesktopApp::new(
    "GOOGLE",
    "the Google desktop OAuth client",
    option_env!("AGENTIO_BUNDLE_GOOGLE_CLIENT_ID"),
    option_env!("AGENTIO_BUNDLE_GOOGLE_CLIENT_SECRET"),
);
pub(crate) const GITHUB: DesktopApp = DesktopApp::new(
    "GITHUB",
    "GitHub OAuth",
    option_env!("AGENTIO_BUNDLE_GITHUB_CLIENT_ID"),
    option_env!("AGENTIO_BUNDLE_GITHUB_CLIENT_SECRET"),
);
pub(crate) const ATLASSIAN: DesktopApp = DesktopApp::new(
    "ATLASSIAN",
    "Atlassian OAuth",
    option_env!("AGENTIO_BUNDLE_ATLASSIAN_CLIENT_ID"),
    option_env!("AGENTIO_BUNDLE_ATLASSIAN_CLIENT_SECRET"),
);
