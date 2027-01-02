//! Who is calling, and what they may do.
//!
//! An admin request is authenticated in this order: an API key (`Authorization: Bearer`), the
//! host's [`Identity`](crate::Identity) when the CMS is embedded, else the session cookie of
//! the built-in OIDC login. Every admin handler then asks [`Access::require`] for its
//! [`Action`]; the rules are in [`Access::check`] and are tested as a matrix.

pub mod config;
pub mod keys;
pub mod local;
#[cfg(feature = "oidc")]
pub mod oidc;

use std::collections::HashSet;
use std::sync::Arc;

use axum::extract::FromRequestParts;
use hazel_cms_core::{Models, Role, SpaceRole};
use http::request::Parts;
use http::{HeaderMap, Method};
use serde_json::json;

use crate::error::ApiError;
use crate::spaces::{Entered, SpaceAccess};
use crate::state::AppState;

pub use config::{AuthConfig, OidcProviderConfig, RoleFromClaim};

/// The issuer recorded for principals that a host app's `Identity` supplies.
pub const HOST_ISSUER: &str = "host";

/// The header the admin API requires on state-changing requests made with a session (CSRF).
pub const CSRF_HEADER: &str = "x-cms-request";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Via {
    Session,
    ApiKey,
    Host,
}

impl Via {
    pub fn as_str(self) -> &'static str {
        match self {
            Via::Session => "session",
            Via::ApiKey => "api_key",
            Via::Host => "host",
        }
    }
}

/// The authenticated caller of an admin endpoint.
#[derive(Debug, Clone)]
pub struct Access {
    /// Recorded as `created_by` / `updated_by`: the user id, the host principal id, or
    /// `key:<id>`. A key that acts for a person has that person's id.
    pub id: String,
    /// The CMS user row, when there is one. With an API key: the person it acts for.
    pub user_id: Option<String>,
    pub name: Option<String>,
    pub email: Option<String>,
    pub via: Via,
    pub role: Option<Role>,
    /// Limits an editor, author or viewer; `None` means all collections.
    pub collections: Option<Vec<String>>,
    /// Scopes of an API key.
    pub scopes: Vec<String>,
    /// The space this request is about, with the caller's role there. `None` outside of one, where
    /// entries and files kept in spaces are those of the caller's personal space.
    pub space: Option<SpaceAccess>,
    /// The models kept in spaces, for which the role in the space decides.
    pub(crate) in_spaces: Arc<SpaceModels>,
}

/// The names of the models kept in spaces.
#[derive(Debug, Default)]
pub(crate) struct SpaceModels {
    all: HashSet<String>,
    /// Those that shared spaces have too, not only personal ones (`spaces: true`).
    shared: HashSet<String>,
}

impl SpaceModels {
    pub(crate) fn of(models: &Models) -> Self {
        let mut out = Self::default();
        for m in models.iter().filter(|m| m.is_scoped()) {
            out.all.insert(m.name.clone());
            if m.spaces {
                out.shared.insert(m.name.clone());
            }
        }
        out
    }
}

/// Something a caller wants to do.
#[derive(Debug, Clone, Copy)]
pub enum Action<'a> {
    ReadModels,
    /// List or read entries (drafts included) of a collection or singleton.
    Read {
        collection: &'a str,
    },
    Create {
        collection: &'a str,
    },
    /// Save a draft. `owner` is the entry's `created_by`.
    Update {
        collection: &'a str,
        owner: &'a str,
    },
    Delete {
        collection: &'a str,
        owner: &'a str,
        published: bool,
    },
    Publish {
        collection: &'a str,
    },
    /// Save a singleton's draft.
    EditSingleton {
        collection: &'a str,
    },
    ManageUsers,
    ManageKeys,
    ReadAudit,
    /// Make a preview link: whoever has it sees the draft, signed in or not.
    Preview {
        collection: &'a str,
    },
    /// Write a comment on an entry, and change or delete one's own. Whoever has a role may.
    Comment {
        collection: &'a str,
    },
    /// See the media library and files of unpublished media. Which files a caller limited to some
    /// collections sees is up to [`Access::sees_all_media`].
    ReadMedia,
    UploadMedia,
    /// Change alt text or filename. `owner` is the uploader.
    EditMedia {
        owner: &'a str,
    },
    DeleteMedia {
        owner: &'a str,
    },
    /// Webhooks and their delivery log (admins only).
    ManageWebhooks,
    /// Create, change and delete content types stored in the database (admins, and API keys
    /// with `manage:models`).
    ManageModels,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Denied {
    /// Signed in, but no role assigned yet.
    NoRole,
    Forbidden,
}

fn rank(r: Role) -> u8 {
    match r {
        Role::Admin => 4,
        Role::Editor => 3,
        Role::Author => 2,
        Role::Viewer => 1,
    }
}

impl Action<'_> {
    /// The collection or singleton it is about.
    fn collection(&self) -> Option<&str> {
        use Action::*;
        match self {
            Read { collection }
            | Comment { collection }
            | Create { collection }
            | Update { collection, .. }
            | Delete { collection, .. }
            | Publish { collection }
            | EditSingleton { collection }
            | Preview { collection } => Some(collection),
            _ => None,
        }
    }
}

/// The highest of several roles.
pub fn highest(roles: impl IntoIterator<Item = Role>) -> Option<Role> {
    roles.into_iter().max_by_key(|r| rank(*r))
}

impl Access {
    fn in_scope(&self, collection: &str) -> bool {
        self.collections
            .as_ref()
            .is_none_or(|c| c.iter().any(|x| x == collection))
    }

    fn has_scope(&self, scope: &str) -> bool {
        self.scopes.iter().any(|s| s == scope)
    }

    fn can_write_with_key(&self, collection: &str) -> bool {
        self.has_scope("write:*") || self.has_scope(&format!("write:{collection}"))
    }

    /// Whether a key may save drafts of a collection: it may write it, or only its drafts (`draft:`).
    fn can_draft_with_key(&self, collection: &str) -> bool {
        self.can_write_with_key(collection)
            || self.has_scope("draft:*")
            || self.has_scope(&format!("draft:{collection}"))
    }

    /// Whether a key may comment on a collection: it may save drafts there, or only comment (`comment:`).
    fn can_comment_with_key(&self, collection: &str) -> bool {
        self.can_draft_with_key(collection)
            || self.has_scope("comment:*")
            || self.has_scope(&format!("comment:{collection}"))
    }

    fn adds_something_with_key(&self) -> bool {
        self.scopes
            .iter()
            .any(|s| ["write:", "draft:", "comment:"].iter().any(|p| s.starts_with(p)))
    }

    fn uploads_with_key(&self) -> bool {
        ["write:*", "write:media", "draft:*", "draft:media"]
            .iter()
            .any(|s| self.has_scope(s))
    }

    /// Whether this is a key that saves drafts of a collection and must not change what readers see.
    pub(crate) fn drafts_only(&self, collection: &str) -> bool {
        self.via == Via::ApiKey && !self.can_write_with_key(collection)
    }

    /// Whether the caller's role is `least` or above. `None`: any role does.
    pub(crate) fn has_role(&self, least: Option<Role>) -> bool {
        self.role.is_some_and(|r| rank(r) >= least.map_or(0, rank))
    }

    /// What decides in a space, for what is kept in spaces: the caller's role there. Their role in
    /// the CMS is only the way in, so a viewer writes in their personal space, and an admin gets
    /// nothing extra. `None`: this is not about a space.
    fn check_in_space(&self, action: &Action<'_>) -> Option<bool> {
        use Action::*;
        let space_role = self.space.as_ref().map(|s| s.role);
        match action {
            ReadMedia => space_role.map(|_| self.reaches_space_files()),
            UploadMedia | EditMedia { .. } | DeleteMedia { .. } => {
                space_role.map(|r| r >= SpaceRole::Editor && self.reaches_space_files())
            }
            other => {
                let collection = other.collection().filter(|c| self.in_spaces.all.contains(*c))?;
                let reach = self.role == Some(Role::Admin) || self.in_scope(collection);
                // Without a space it is the personal one.
                let role = space_role.unwrap_or(SpaceRole::Owner);
                Some(reach && (matches!(other, Read { .. } | Comment { .. }) || role >= SpaceRole::Editor))
            }
        }
    }

    /// Whether the caller sees drafts where they may read. Those who only read in a shared space get what was
    /// published there: entries, lists, search, history and files alike.
    pub(crate) fn sees_drafts(&self) -> bool {
        self.space.as_ref().is_none_or(|s| s.role >= SpaceRole::Editor)
    }

    /// Whether the limit to some collections leaves the caller the files of the space this is about: it
    /// has to include a collection of that space. What is in their personal space is theirs anyway.
    fn reaches_space_files(&self) -> bool {
        self.role == Some(Role::Admin)
            || self.space.as_ref().is_some_and(SpaceAccess::is_home)
            || self.in_spaces.shared.iter().any(|c| self.in_scope(c))
    }

    /// The permission rules.
    pub fn check(&self, action: Action<'_>) -> Result<(), Denied> {
        use Action::*;
        if self.via == Via::ApiKey {
            let ok = match action {
                // A key that may write or comment on a collection may also read it.
                ReadModels | ReadMedia => self.has_scope("read:drafts") || self.adds_something_with_key(),
                Read { collection } => self.has_scope("read:drafts") || self.can_comment_with_key(collection),
                Preview { collection } => self.has_scope("read:drafts") || self.can_draft_with_key(collection),
                Comment { collection } => self.can_comment_with_key(collection),
                Create { collection } | Update { collection, .. } | EditSingleton { collection } => {
                    self.can_draft_with_key(collection)
                }
                Delete { collection, .. } | Publish { collection } => self.can_write_with_key(collection),
                ManageUsers | ManageKeys | ReadAudit | ManageWebhooks => false,
                ManageModels => self.has_scope("manage:models"),
                // A new file changes nothing that readers see.
                UploadMedia => self.uploads_with_key(),
                EditMedia { .. } | DeleteMedia { .. } => self.has_scope("write:*") || self.has_scope("write:media"),
            };
            if !ok {
                return Err(Denied::Forbidden);
            }
            // One that acts for a person may do what its scopes and that person's role both allow.
            if !self.is_person() {
                return Ok(());
            }
        }
        let Some(role) = self.role else {
            return Err(Denied::NoRole);
        };
        if let Some(ok) = self.check_in_space(&action) {
            return if ok { Ok(()) } else { Err(Denied::Forbidden) };
        }
        if role == Role::Admin {
            return Ok(());
        }
        let ok = match action {
            ReadModels => true,
            ManageUsers | ManageKeys | ReadAudit | ManageWebhooks | ManageModels => false,
            ReadMedia => true,
            Read { collection } | Comment { collection } => self.in_scope(collection),
            // A viewer only reads.
            _ if role == Role::Viewer => false,
            Preview { collection } => self.in_scope(collection),
            UploadMedia => true,
            EditMedia { .. } | DeleteMedia { .. } if role == Role::Editor => true,
            EditMedia { owner } | DeleteMedia { owner } => owner == self.id,
            Create { collection } | EditSingleton { collection } | Publish { collection } if role == Role::Editor => {
                self.in_scope(collection)
            }
            Update { collection, .. } | Delete { collection, .. } if role == Role::Editor => self.in_scope(collection),
            // Authors: create, and edit or delete their own unpublished work.
            Create { collection } => self.in_scope(collection),
            Update { collection, owner } => self.in_scope(collection) && owner == self.id,
            Delete {
                collection,
                owner,
                published,
            } => self.in_scope(collection) && owner == self.id && !published,
            Publish { .. } | EditSingleton { .. } => false,
        };
        if ok { Ok(()) } else { Err(Denied::Forbidden) }
    }

    /// [`Access::check`] as an API error.
    pub fn require(&self, action: Action<'_>) -> Result<(), ApiError> {
        self.check(action).map_err(|d| match d {
            Denied::NoRole => ApiError::forbidden("no_access", "you are signed in but have no role yet; ask an admin"),
            Denied::Forbidden if self.space.is_some() => {
                ApiError::forbidden("forbidden", "your role in this space does not allow this")
            }
            Denied::Forbidden => ApiError::forbidden("forbidden", "your role does not allow this"),
        })
    }

    /// Whether this is a person, who can be in spaces, or an API key that acts for one. Other keys belong to
    /// nobody.
    pub fn is_person(&self) -> bool {
        self.via != Via::ApiKey || self.user_id.is_some()
    }

    /// Whether the caller sees every shared file. Someone limited to some collections sees their
    /// own uploads and the files those collections use, and so does an API key that only writes
    /// some.
    pub fn sees_all_media(&self) -> bool {
        let key = self.via != Via::ApiKey
            || ["read:drafts", "write:*", "write:media", "draft:*"]
                .iter()
                .any(|s| self.has_scope(s));
        key && (!self.is_person() || self.role == Some(Role::Admin) || self.collections.is_none())
    }

    /// Whether the caller may read a collection at all (lists of models are filtered by it).
    pub fn may_read(&self, collection: &str) -> bool {
        self.check(Action::Read { collection }).is_ok()
    }
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    let v = headers.get(http::header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = v.split_once(' ')?;
    scheme.eq_ignore_ascii_case("bearer").then(|| token.trim())
}

/// The value of a cookie.
pub fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(http::header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v)
}

/// Resolves an API key, or fails with 401.
pub(crate) async fn key_access(state: &AppState, token: &str) -> Result<Access, ApiError> {
    let invalid = || ApiError::unauthenticated_with("invalid_api_key", "the API key is not valid", None);
    let (prefix, secret) = keys::parse(token).ok_or_else(invalid)?;
    let key = state.store().find_api_key(prefix).await?.ok_or_else(invalid)?;
    if key.revoked_at.is_some() || !keys::constant_time_eq(&keys::sha256_hex(secret), &key.secret_hash) {
        return Err(invalid());
    }
    let now = hazel_cms_core::time::now();
    if key
        .last_used_at
        .as_deref()
        .is_none_or(|t| t < hazel_cms_core::time::from_now(-60).as_str())
    {
        state.store().touch_api_key(&key.id, &now).await?;
    }
    if let Some(id) = &key.user_id {
        let user = state.store().get_user(id).await?.ok_or_else(invalid)?;
        return Ok(Access {
            // Histories show both: whose spaces it writes in, and that it was not they who typed.
            name: Some(match user.name.as_deref().or(user.email.as_deref()) {
                Some(person) => format!("{person} ({})", key.name),
                None => key.name,
            }),
            id: user.acts_as().to_owned(),
            user_id: Some(user.id),
            email: user.email,
            via: Via::ApiKey,
            role: user.role,
            collections: user.collections,
            scopes: key.scopes,
            space: None,
            in_spaces: state.space_models(),
        });
    }
    Ok(Access {
        id: format!("key:{}", key.id),
        user_id: None,
        name: Some(key.name),
        email: None,
        via: Via::ApiKey,
        role: None,
        collections: None,
        scopes: key.scopes,
        space: None,
        in_spaces: state.space_models(),
    })
}

pub(crate) async fn host_access(state: &AppState, principal: crate::Principal) -> Result<Access, ApiError> {
    let (role, collections, user_id) = match &principal.roles {
        Some(roles) => (highest(roles.iter().copied()), None, None),
        None => {
            // The CMS's role table decides. Record the principal so an admin can assign a role.
            let user = match state.store().find_user(HOST_ISSUER, &principal.id).await? {
                Some(u) => {
                    if u.last_seen_at
                        .as_deref()
                        .is_none_or(|t| t < hazel_cms_core::time::from_now(-60).as_str())
                    {
                        state.store().touch_user(&u.id, &hazel_cms_core::time::now()).await?;
                    }
                    u
                }
                None => {
                    state
                        .store()
                        .upsert_user(
                            HOST_ISSUER,
                            &principal.id,
                            principal.email.as_deref(),
                            // The host finds its people itself (`Identity::find_person`).
                            false,
                            principal.name.as_deref(),
                            &hazel_cms_core::time::now(),
                        )
                        .await?
                }
            };
            (user.role, user.collections, Some(user.id))
        }
    };
    Ok(Access {
        id: principal.id,
        user_id,
        name: principal.name,
        email: principal.email,
        via: Via::Host,
        role,
        collections,
        scopes: Vec::new(),
        space: None,
        in_spaces: state.space_models(),
    })
}

async fn session_access(state: &AppState, parts: &Parts) -> Result<Option<Access>, ApiError> {
    let auth = state.auth();
    let Some(token) = cookie(&parts.headers, &auth.config.cookie_name) else {
        return Ok(None);
    };
    let hash = keys::sha256_hex(token);
    let Some(session) = state.store().get_session(&hash).await? else {
        return Ok(None);
    };
    // Such a session ends with the setting: a database that moves online brings none along.
    if session.provider == local::ID && !(auth.config.local_sign_in && local::is_from_here(parts)) {
        return Ok(None);
    }
    let now = hazel_cms_core::time::now();
    let idle_limit = hazel_cms_core::time::from_now(-(auth.config.session_idle_minutes as i64) * 60);
    if session.expires_at < now || session.last_seen_at < idle_limit {
        state.store().delete_session(&hash).await?;
        return Ok(None);
    }
    let Some(user) = state.store().get_user(&session.user_id).await? else {
        return Ok(None);
    };
    if session.last_seen_at < hazel_cms_core::time::from_now(-60) {
        state.store().touch_session(&hash, &now).await?;
        state.store().touch_user(&user.id, &now).await?;
    }
    Ok(Some(Access {
        id: user.id.clone(),
        user_id: Some(user.id),
        name: user.name,
        email: user.email,
        via: Via::Session,
        role: user.role,
        collections: user.collections,
        scopes: Vec::new(),
        space: None,
        in_spaces: state.space_models(),
    }))
}

fn is_safe(method: &Method) -> bool {
    matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS)
}

impl FromRequestParts<AppState> for Access {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        // A route of a space has worked it out already.
        if let Some(Entered(access)) = parts.extensions.get() {
            return Ok(access.clone());
        }
        if let Some(token) = bearer(&parts.headers) {
            return key_access(state, token).await;
        }
        let access = if let Some(identity) = state.identity() {
            match identity.principal(parts).await {
                Some(p) => host_access(state, p).await?,
                None => return Err(ApiError::unauthenticated(state.login_url())),
            }
        } else {
            match session_access(state, parts).await? {
                Some(a) => a,
                None => return Err(ApiError::unauthenticated(state.login_url())),
            }
        };
        // Cookies ride along with cross-site requests; a custom header cannot.
        if !is_safe(&parts.method) && parts.headers.get(CSRF_HEADER).and_then(|v| v.to_str().ok()) != Some("1") {
            return Err(ApiError::forbidden(
                "csrf_header_missing",
                "state-changing requests need the header `X-CMS-Request: 1`",
            ));
        }
        Ok(access)
    }
}

/// Access to the public API: open, unless `public_api_key_required` is set.
pub(crate) struct PublicAccess;

impl FromRequestParts<AppState> for PublicAccess {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        if !state.auth().config.public_api_key_required {
            return Ok(PublicAccess);
        }
        let token = bearer(&parts.headers)
            .ok_or_else(|| ApiError::unauthenticated_with("api_key_required", "this API needs an API key", None))?;
        let access = key_access(state, token).await?;
        if access.scopes.iter().any(|s| s == "read:public") {
            Ok(PublicAccess)
        } else {
            Err(ApiError::forbidden(
                "forbidden",
                "the API key lacks the scope read:public",
            ))
        }
    }
}

/// The JSON shape of a caller, for `/admin/api/me`.
pub fn me_json(a: &Access) -> serde_json::Value {
    json!({
        "id": a.id,
        "name": a.name,
        "email": a.email,
        "via": a.via.as_str(),
        "role": a.role.map(Role::as_str),
        "collections": a.collections,
        "scopes": a.scopes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person(role: Option<Role>, collections: Option<&[&str]>) -> Access {
        Access {
            id: "me".into(),
            user_id: Some("me".into()),
            name: None,
            email: None,
            via: Via::Session,
            role,
            collections: collections.map(|c| c.iter().map(|s| s.to_string()).collect()),
            scopes: vec![],
            space: None,
            in_spaces: Arc::new(SpaceModels {
                all: HashSet::from(["wiki".to_owned(), "notes".to_owned()]),
                shared: HashSet::from(["wiki".to_owned()]),
            }),
        }
    }

    fn key(scopes: &[&str]) -> Access {
        Access {
            via: Via::ApiKey,
            role: None,
            user_id: None,
            scopes: scopes.iter().map(|s| s.to_string()).collect(),
            ..person(None, None)
        }
    }

    #[test]
    fn rules() {
        use Action::*;
        let pages = "pages";
        let own = Update {
            collection: pages,
            owner: "me",
        };
        let other = Update {
            collection: pages,
            owner: "you",
        };
        let del_own = Delete {
            collection: pages,
            owner: "me",
            published: false,
        };
        let del_own_pub = Delete {
            collection: pages,
            owner: "me",
            published: true,
        };
        let cases: Vec<(Access, Action, bool)> = vec![
            (person(Some(Role::Admin), None), ManageUsers, true),
            (person(Some(Role::Editor), None), ManageUsers, false),
            (person(Some(Role::Editor), None), Publish { collection: pages }, true),
            (
                person(Some(Role::Editor), Some(&["posts"])),
                Publish { collection: pages },
                false,
            ),
            (
                person(Some(Role::Editor), Some(&["posts"])),
                Read { collection: pages },
                false,
            ),
            (person(Some(Role::Editor), None), other, true),
            (person(Some(Role::Author), None), Create { collection: pages }, true),
            (person(Some(Role::Author), None), own, true),
            (person(Some(Role::Author), None), other, false),
            (person(Some(Role::Author), None), del_own, true),
            (person(Some(Role::Author), None), del_own_pub, false),
            (person(Some(Role::Author), None), Publish { collection: pages }, false),
            (
                person(Some(Role::Author), None),
                EditSingleton { collection: "settings" },
                false,
            ),
            (person(Some(Role::Author), None), Read { collection: "settings" }, true),
            (person(Some(Role::Viewer), None), Read { collection: pages }, true),
            (
                person(Some(Role::Viewer), Some(&["posts"])),
                Read { collection: pages },
                false,
            ),
            (person(Some(Role::Viewer), None), ReadModels, true),
            (person(Some(Role::Viewer), None), ReadMedia, true),
            (person(Some(Role::Viewer), None), Create { collection: pages }, false),
            (person(Some(Role::Viewer), None), own, false),
            (person(Some(Role::Viewer), None), del_own, false),
            (person(Some(Role::Viewer), None), Publish { collection: pages }, false),
            (person(Some(Role::Viewer), None), Preview { collection: pages }, false),
            (
                person(Some(Role::Viewer), None),
                EditSingleton { collection: pages },
                false,
            ),
            (person(Some(Role::Viewer), None), UploadMedia, false),
            (person(Some(Role::Viewer), None), EditMedia { owner: "me" }, false),
            (person(Some(Role::Viewer), None), DeleteMedia { owner: "me" }, false),
            (person(Some(Role::Viewer), None), ManageUsers, false),
            (person(Some(Role::Author), None), Preview { collection: pages }, true),
            (key(&["read:drafts"]), Read { collection: pages }, true),
            (key(&["read:drafts"]), Create { collection: pages }, false),
            (key(&["write:pages"]), Read { collection: pages }, true),
            (key(&["write:pages"]), Read { collection: "settings" }, false),
            (key(&["write:pages"]), Publish { collection: pages }, true),
            (key(&["write:pages"]), Publish { collection: "posts" }, false),
            (key(&["write:*"]), EditSingleton { collection: "settings" }, true),
            (key(&["write:*", "read:drafts"]), ManageKeys, false),
            (key(&["draft:pages"]), ReadModels, true),
            (key(&["draft:pages"]), Read { collection: pages }, true),
            (key(&["draft:pages"]), Read { collection: "posts" }, false),
            (key(&["draft:pages"]), Create { collection: pages }, true),
            (key(&["draft:pages"]), Create { collection: "posts" }, false),
            (key(&["draft:pages"]), other, true),
            (key(&["draft:pages"]), del_own, false),
            (key(&["draft:pages"]), Publish { collection: pages }, false),
            (key(&["draft:*"]), Create { collection: "posts" }, true),
            (key(&["draft:*"]), EditSingleton { collection: "settings" }, true),
            (key(&["draft:*"]), Publish { collection: "settings" }, false),
            (key(&["draft:*"]), del_own, false),
            (key(&["draft:*"]), UploadMedia, true),
            (key(&["draft:media"]), UploadMedia, true),
            (key(&["draft:media"]), EditMedia { owner: "me" }, false),
            (key(&["draft:pages"]), UploadMedia, false),
            (key(&["draft:*"]), DeleteMedia { owner: "me" }, false),
            (key(&["draft:*"]), ManageModels, false),
            (key(&["comment:pages"]), ReadModels, true),
            (key(&["comment:pages"]), Read { collection: pages }, true),
            (key(&["comment:pages"]), Read { collection: "posts" }, false),
            (key(&["comment:pages"]), Comment { collection: pages }, true),
            (key(&["comment:pages"]), Comment { collection: "posts" }, false),
            (key(&["comment:*"]), Comment { collection: "posts" }, true),
            (key(&["comment:*"]), Preview { collection: pages }, false),
            (key(&["comment:*"]), Create { collection: pages }, false),
            (key(&["comment:*"]), own, false),
            (key(&["comment:*"]), EditSingleton { collection: "settings" }, false),
            (key(&["comment:*"]), Publish { collection: pages }, false),
            (key(&["comment:*"]), del_own, false),
            (key(&["comment:*"]), UploadMedia, false),
            (key(&["read:drafts"]), Comment { collection: pages }, false),
            // The wider of two scopes counts.
            (key(&["draft:*", "write:pages"]), Publish { collection: pages }, true),
            (key(&["draft:*", "write:pages"]), Publish { collection: "posts" }, false),
        ];
        // A key that acts for someone does what it and they may do.
        let for_person = |scopes: &[&str], role| Access {
            role,
            user_id: Some("me".into()),
            ..key(scopes)
        };
        let author = Some(Role::Author);
        let cases = cases.into_iter().chain([
            (for_person(&["draft:*"], author), own, true),
            (for_person(&["draft:*"], author), other, false),
            (for_person(&["draft:*"], author), del_own, false),
            (for_person(&["draft:*"], Some(Role::Viewer)), own, false),
            (for_person(&["draft:*"], Some(Role::Viewer)), UploadMedia, false),
            (for_person(&["draft:*"], None), own, false),
            (
                for_person(&["comment:*"], Some(Role::Viewer)),
                Comment { collection: pages },
                true,
            ),
            (for_person(&["comment:*"], Some(Role::Admin)), own, false),
            (for_person(&["comment:*"], None), Comment { collection: pages }, false),
            (for_person(&["read:drafts"], Some(Role::Admin)), own, false),
            (
                for_person(&["read:drafts", "write:*"], Some(Role::Admin)),
                ManageUsers,
                false,
            ),
            (for_person(&["write:*"], author), Publish { collection: pages }, false),
        ]);
        for (who, action, allowed) in cases {
            assert_eq!(
                who.check(action).is_ok(),
                allowed,
                "{:?} {:?} {:?}",
                who.role,
                who.scopes,
                action
            );
        }
        assert_eq!(person(None, None).check(ReadModels), Err(Denied::NoRole));
    }

    #[test]
    fn rules_in_spaces() {
        use Action::*;
        let wiki = "wiki";
        let at = |role: Option<Role>, limit: Option<&[&str]>, space: Option<SpaceRole>| Access {
            space: space.map(|role| SpaceAccess {
                id: "s".into(),
                role,
                scope: "x".into(),
            }),
            ..person(role, limit)
        };
        let read = Read { collection: wiki };
        let write = Update {
            collection: wiki,
            owner: "you",
        };
        let cases = [
            // The personal space, for every role.
            (at(Some(Role::Viewer), None, None), write, true),
            (at(Some(Role::Author), None, None), Create { collection: wiki }, true),
            (at(Some(Role::Viewer), None, None), UploadMedia, false),
            (at(Some(Role::Viewer), None, Some(SpaceRole::Owner)), UploadMedia, true),
            // A shared one: the role there decides, not the one in the CMS.
            (at(Some(Role::Admin), None, Some(SpaceRole::Viewer)), read, true),
            (at(Some(Role::Admin), None, Some(SpaceRole::Viewer)), write, false),
            (
                at(Some(Role::Admin), None, Some(SpaceRole::Viewer)),
                DeleteMedia { owner: "me" },
                false,
            ),
            (at(Some(Role::Viewer), None, Some(SpaceRole::Editor)), write, true),
            (
                at(Some(Role::Viewer), None, Some(SpaceRole::Editor)),
                Delete {
                    collection: wiki,
                    owner: "you",
                    published: false,
                },
                true,
            ),
            // The limit to some collections stays.
            (
                at(Some(Role::Editor), Some(&["pages"]), Some(SpaceRole::Owner)),
                read,
                false,
            ),
            (at(Some(Role::Editor), Some(&["pages"]), None), read, false),
            // For files too, unless it includes a collection that shared spaces have.
            (
                at(Some(Role::Editor), Some(&["pages"]), Some(SpaceRole::Owner)),
                ReadMedia,
                false,
            ),
            (
                at(Some(Role::Editor), Some(&["notes"]), Some(SpaceRole::Owner)),
                UploadMedia,
                false,
            ),
            (
                at(Some(Role::Editor), Some(&["pages", "wiki"]), Some(SpaceRole::Editor)),
                DeleteMedia { owner: "you" },
                true,
            ),
            (
                at(Some(Role::Admin), Some(&["pages"]), Some(SpaceRole::Viewer)),
                ReadMedia,
                true,
            ),
            // Nothing else changes.
            (
                at(Some(Role::Viewer), None, None),
                Create { collection: "pages" },
                false,
            ),
            (at(Some(Role::Viewer), None, Some(SpaceRole::Owner)), ManageUsers, false),
        ];
        for (who, action, allowed) in cases {
            assert_eq!(
                who.check(action).is_ok(),
                allowed,
                "{:?} {:?} {action:?}",
                who.role,
                who.space
            );
        }
        assert_eq!(at(None, None, None).check(read), Err(Denied::NoRole));
    }
}
