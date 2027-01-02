use std::collections::BTreeMap;

use hazel_cms_core::Role;
use serde::{Deserialize, Serialize};

/// Authentication settings (the `[cms.auth]` section).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AuthConfig {
    /// OIDC providers for the built-in login (`[[cms.auth.providers]]`).
    pub providers: Vec<OidcProviderConfig>,
    /// A button "This computer" on the sign-in page, which signs in whoever presses it as an admin. Only for hazel on
    /// your own computer: it needs a `public_url` at `localhost`, and answers only requests sent there.
    pub local_sign_in: bool,
    /// Who becomes admin on first login: `"<issuer>|<subject>"`, or an email address the
    /// provider has verified.
    pub bootstrap_admins: Vec<String>,
    /// Optional: set the role from a claim of the ID token, e.g. a `groups` claim.
    pub role_from_claim: Option<RoleFromClaim>,
    /// Minutes without a request after which a session ends.
    pub session_idle_minutes: u64,
    /// Hours after login after which a session ends, however active.
    pub session_max_hours: u64,
    pub cookie_name: String,
    /// Whether the session cookie is `Secure`. Default: true unless `public_url` is `http://`.
    pub secure_cookies: Option<bool>,
    /// Require an API key with `read:public` for the public API.
    pub public_api_key_required: bool,
}

impl Default for AuthConfig {
    fn default() -> Self {
        Self {
            providers: Vec::new(),
            local_sign_in: false,
            bootstrap_admins: Vec::new(),
            role_from_claim: None,
            session_idle_minutes: 12 * 60,
            session_max_hours: 7 * 24,
            cookie_name: "hazel_session".into(),
            secure_cookies: None,
            public_api_key_required: false,
        }
    }
}

/// One OIDC provider, e.g. Pocket ID.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OidcProviderConfig {
    /// Short id used in `/auth/login?provider=<id>`.
    pub id: String,
    /// Shown on the login button.
    #[serde(default)]
    pub name: Option<String>,
    /// The issuer URL; its `/.well-known/openid-configuration` is fetched on first use.
    pub issuer: String,
    pub client_id: String,
    /// The client secret. Omit for a public client (PKCE only).
    #[serde(default)]
    pub client_secret: Option<String>,
    /// Or: the name of an environment variable holding the client secret.
    #[serde(default)]
    pub client_secret_env: Option<String>,
    #[serde(default = "default_scopes")]
    pub scopes: Vec<String>,
}

impl std::fmt::Debug for OidcProviderConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OidcProviderConfig")
            .field("id", &self.id)
            .field("issuer", &self.issuer)
            .field("client_id", &self.client_id)
            .field("client_secret", &self.client_secret.as_ref().map(|_| "<redacted>"))
            .field("client_secret_env", &self.client_secret_env)
            .field("scopes", &self.scopes)
            .finish()
    }
}

impl OidcProviderConfig {
    /// The client secret, from the config or the named environment variable.
    pub fn secret(&self) -> Result<Option<String>, String> {
        match (&self.client_secret, &self.client_secret_env) {
            (Some(s), _) => Ok(Some(s.clone())),
            (None, Some(var)) => std::env::var(var)
                .map(Some)
                .map_err(|_| format!("provider `{}`: environment variable {var} is not set", self.id)),
            (None, None) => Ok(None),
        }
    }
}

fn default_scopes() -> Vec<String> {
    vec!["openid".into(), "email".into(), "profile".into()]
}

/// Maps values of an ID token claim to roles. With several matches, the highest role wins.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoleFromClaim {
    /// The claim, e.g. `groups`. A string or an array of strings.
    pub claim: String,
    /// Claim value to role, e.g. `{ "cms-admins" = "admin", "writers" = "author" }`.
    pub map: BTreeMap<String, Role>,
}
