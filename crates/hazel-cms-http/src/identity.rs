use async_trait::async_trait;
use hazel_cms_core::Role;

/// Who is making a request, as an identity source reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Principal {
    /// A stable id, unique within the identity source (for OIDC: `issuer|subject`).
    pub id: String,
    pub name: Option<String>,
    pub email: Option<String>,
    /// Roles, if the identity source decides them. `None` means the CMS's own role table
    /// decides (from M2).
    pub roles: Option<Vec<Role>>,
}

/// Where [`Identity::back_link`] leads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackLink {
    /// What the link says: "Back to the shop".
    pub label: String,
    /// A path on this origin, or a full address.
    pub url: String,
}

impl Principal {
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: None,
            email: None,
            roles: None,
        }
    }
}

/// Where the CMS learns who is calling the admin API.
///
/// The standalone binary uses OIDC (from M2). A host app that embeds the CMS implements this
/// trait over its own sessions: login and logout stay the host's.
#[async_trait]
pub trait Identity: Send + Sync + 'static {
    /// The principal behind a request, or `None` when nobody is signed in.
    async fn principal(&self, parts: &http::request::Parts) -> Option<Principal>;

    /// Where to send someone who is not signed in. Named in the 401 body, so sinter's re-auth
    /// can redirect there and retry.
    fn login_url(&self) -> Option<String> {
        None
    }

    /// Where someone signs out. The admin's Sign out button submits a plain form there with
    /// `POST`, so the host can end its session, clear its cookie and redirect. `None` (the
    /// default) shows no button: signing out is up to the host.
    fn logout_url(&self) -> Option<String> {
        None
    }

    /// The person who signs in with this email address, to add them to a space by it. Return
    /// someone only if you know that the address is theirs: whoever it is can then read the space.
    /// Upper and lower case should not matter. `None` (the default) finds nobody.
    async fn find_person(&self, email: &str) -> Option<Principal> {
        let _ = email;
        None
    }

    /// A link at the top of the admin's menu, back to the app that embeds it. `role` is the
    /// role of whoever is signed in, for a place that not everybody may go to. `None` (the
    /// default) shows no link.
    fn back_link(&self, role: Option<Role>) -> Option<BackLink> {
        let _ = role;
        None
    }
}
