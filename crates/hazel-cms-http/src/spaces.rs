//! Spaces: sets of entries and files with members of their own.
//!
//! Everyone signed in has a personal space, `home`, that is theirs alone. Shared spaces have
//! members, each with a [`SpaceRole`]. Entries of models with `personal: true` or `spaces: true`
//! are stored under a key that holds the scope of their space ([`Model::key`]), so lists, trees,
//! search and links of one space cannot reach another's, and code that knows nothing of spaces
//! finds nothing at all.
//!
//! There is one way into a space: `enter`. It looks up the caller's membership and returns an
//! [`Access`] for that space, which `AppState::bind` turns into models bound to it. The scope
//! never leaves the server: whoever could choose it could open the space.

use std::sync::Arc;

use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::{FromRequest, FromRequestParts, Path, RawQuery, Request, State};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::{Router, http};
use hazel_cms_core::{FieldError, HOME_SPACE, Model, SpaceRole};
use hazel_cms_store::{Space, SpaceData, SpaceMember, SpaceOverview, StoreError};
use http::{HeaderMap, HeaderValue, StatusCode, header};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tower::ServiceExt;
use utoipa::ToSchema;

use crate::auth::{Access, Action, Via};
use crate::body::json_body;
use crate::error::{ApiError, ErrorBody, UnauthenticatedBody, ValidationErrorBody};
use crate::state::AppState;

const PREFIX: &str = "/admin/api/spaces/";

/// The space a request is about, and what the caller may do there.
#[derive(Debug, Clone)]
pub struct SpaceAccess {
    /// [`HOME_SPACE`] for the caller's personal space.
    pub id: String,
    pub role: SpaceRole,
    pub(crate) scope: String,
}

impl SpaceAccess {
    pub fn is_home(&self) -> bool {
        self.id == HOME_SPACE
    }
}

/// An [`Access`] that is already worked out, for the handler behind a route of a space.
#[derive(Clone)]
pub(crate) struct Entered(pub Access);

fn no_space() -> ApiError {
    ApiError::not_found("no such space")
}

fn person(access: &Access) -> Result<(), ApiError> {
    if !access.is_person() {
        return Err(ApiError::forbidden(
            "personal",
            "spaces are for people; an API key reaches them only if it was made for one person",
        ));
    }
    access.require(Action::ReadModels)
}

/// What is about a space itself and its members, not what is in it, is up to people.
fn signed_in(access: &Access) -> Result<(), ApiError> {
    if access.via == Via::ApiKey {
        return Err(ApiError::forbidden(
            "personal",
            "spaces and their members are managed by signed-in people, not with an API key",
        ));
    }
    person(access)
}

impl Access {
    /// This caller in their own space.
    fn at_home(&self) -> Access {
        self.at(HOME_SPACE, &self.id, SpaceRole::Owner)
    }

    fn at(&self, id: &str, scope: &str, role: SpaceRole) -> Access {
        Access {
            space: Some(SpaceAccess {
                id: id.to_owned(),
                scope: scope.to_owned(),
                role,
            }),
            ..self.clone()
        }
    }

    /// This caller outside of any space.
    pub(crate) fn outside(&self) -> Access {
        Access {
            space: None,
            ..self.clone()
        }
    }
}

/// `access` in the space `id`. A space the caller is not in does not exist for them, whatever
/// their role in the CMS is.
pub(crate) async fn enter(state: &AppState, access: &Access, id: &str) -> Result<Access, ApiError> {
    person(access)?;
    if id == HOME_SPACE {
        return Ok(access.at_home());
    }
    let space = state.store().get_space(id).await?.ok_or_else(no_space)?;
    as_member(state, access, &space).await?.ok_or_else(no_space)
}

/// `access` in the space whose files and entries are stored under `scope`; `None` when they are
/// not in it.
pub(crate) async fn enter_scope(state: &AppState, access: &Access, scope: &str) -> Result<Option<Access>, ApiError> {
    if person(access).is_err() {
        return Ok(None);
    }
    if scope == access.id {
        return Ok(Some(access.at_home()));
    }
    match state.store().space_by_scope(scope).await? {
        Some(space) => as_member(state, access, &space).await,
        None => Ok(None),
    }
}

/// [`enter`] for a request with a body. A body can take minutes to arrive, and the caller may be taken
/// out of the space meanwhile, so it is read first and their membership is looked up again after it.
///
/// Uploads are left as they are: they have a limit of their own, and [`crate::media::upload_media`]
/// looks again itself. No other route takes a multipart form.
async fn enter_with_body(
    state: &AppState,
    access: &Access,
    id: &str,
    parts: &http::request::Parts,
    body: Body,
) -> Result<(Access, Body), Response> {
    let entered = enter(state, access, id).await.map_err(IntoResponse::into_response)?;
    let is_form = parts
        .headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim_start().to_ascii_lowercase().starts_with("multipart/"));
    if is_form || axum::body::HttpBody::is_end_stream(&body) {
        return Ok((entered, body));
    }
    let bytes = Bytes::from_request(Request::from_parts(parts.clone(), body), state)
        .await
        .map_err(IntoResponse::into_response)?;
    let entered = enter(state, access, id).await.map_err(IntoResponse::into_response)?;
    Ok((entered, bytes.into()))
}

async fn as_member(state: &AppState, access: &Access, space: &Space) -> Result<Option<Access>, ApiError> {
    let Some(member) = state.store().space_member(&space.id, &access.id).await? else {
        return Ok(None);
    };
    // The other members see people by the name they had when they were last here.
    if access.via != Via::ApiKey
        && let Some(name) = access.name.as_deref()
        && member.name.as_deref() != Some(name)
    {
        state.store().set_member_name(&access.id, name).await?;
    }
    Ok(Some(access.at(&space.id, &space.scope, member.role)))
}

/// Every model kept in spaces, once for each space the caller is in.
pub(crate) async fn models_of_all(state: &AppState, access: &Access) -> Result<Vec<Arc<Model>>, ApiError> {
    if person(access).is_err() {
        return Ok(vec![]);
    }
    let mut out = state.readable_models(&access.at_home());
    if out.is_empty() {
        return Ok(out);
    }
    for (s, role) in state.store().list_spaces(&access.id).await? {
        out.extend(state.readable_models(&access.at(&s.id, &s.scope, role)));
    }
    Ok(out)
}

/// Where someone may read: a model, bound to its space if it is kept in one.
pub(crate) struct Readable {
    pub model: Arc<Model>,
    /// The id and name of the shared space.
    pub space: Option<(String, String)>,
    pub drafts: bool,
}

/// Everything that `access` may read, in every space they are in.
pub(crate) async fn places_of(state: &AppState, access: &Access) -> Result<Vec<Readable>, ApiError> {
    let of = |access: &Access, space: Option<(String, String)>| {
        let drafts = access.sees_drafts();
        let models = state.readable_models(access);
        models.into_iter().map(move |model| Readable {
            model,
            space: space.clone(),
            drafts,
        })
    };
    // Without a space, what is kept in them is the caller's own.
    let mut out: Vec<Readable> = of(&access.outside(), None).collect();
    if person(access).is_ok() {
        for (s, role) in state.store().list_spaces(&access.id).await? {
            out.extend(of(&access.at(&s.id, &s.scope, role), Some((s.id, s.name))));
        }
    }
    Ok(out)
}

// Routes of a space ----------------------------------------------------------------------------

/// `/admin/api/spaces/{space}/collections/…`: the routes of `/admin/api/collections/…` (`inner`)
/// for the entries of one space.
pub(crate) async fn collections(state: AppState, inner: Router, req: Request) -> Response {
    let (mut parts, body) = req.into_parts();
    let access = match Access::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(e) => return e.into_response(),
    };
    let Some((id, rest)) = parts
        .uri
        .path()
        .strip_prefix(PREFIX)
        .and_then(|p| p.split_once("/collections/"))
    else {
        return crate::error::fallback().await.into_response();
    };
    let (access, body) = match enter_with_body(&state, &access, id, &parts, body).await {
        Ok(entered) => entered,
        Err(res) => return res,
    };
    let query = parts.uri.query().map(|q| format!("?{q}")).unwrap_or_default();
    let Ok(uri) = format!("/admin/api/collections/{rest}{query}").parse::<http::Uri>() else {
        return crate::error::fallback().await.into_response();
    };
    let mut inside = Request::new(body);
    *inside.method_mut() = parts.method;
    *inside.uri_mut() = uri;
    *inside.headers_mut() = parts.headers;
    // What a WebSocket takes the connection over with.
    if let Some(upgrade) = parts.extensions.remove::<hyper::upgrade::OnUpgrade>() {
        inside.extensions_mut().insert(upgrade);
    }
    // Nothing else is passed on: the path parameters of this route are not those of the other.
    inside.extensions_mut().insert(Entered(access));
    match inner.oneshot(inside).await {
        Ok(res) => res,
        Err(e) => match e {},
    }
}

/// `?space=…` on the routes of a collection and on lists that cover every one: takes the parameter
/// off, and answers for that space.
pub(crate) async fn space_parameter(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let query = req.uri().query().unwrap_or("");
    let is_space = |pair: &&str| pair.split('=').next() == Some("space");
    let asked: Vec<&str> = query.split('&').filter(is_space).collect();
    let Some(last) = asked.last() else {
        return next.run(req).await;
    };
    let id = serde_urlencoded::from_str::<Vec<(String, String)>>(last)
        .ok()
        .and_then(|mut p| p.pop())
        .map(|(_, v)| v)
        .unwrap_or_default();
    if asked.len() > 1 || id.is_empty() {
        return ApiError::bad_request("`space` names one space").into_response();
    }
    let rest: Vec<&str> = query.split('&').filter(|p| !is_space(p)).collect();
    let uri = if rest.is_empty() {
        req.uri().path().to_owned()
    } else {
        format!("{}?{}", req.uri().path(), rest.join("&"))
    };
    let (mut parts, body) = req.into_parts();
    let access = match Access::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(e) => return e.into_response(),
    };
    let (access, body) = match enter_with_body(&state, &access, &id, &parts, body).await {
        Ok(entered) => entered,
        Err(res) => return res,
    };
    parts.extensions.insert(Entered(access));
    match uri.parse() {
        Ok(u) => parts.uri = u,
        Err(_) => return ApiError::bad_request("malformed query string").into_response(),
    }
    next.run(Request::from_parts(parts, body)).await
}

// Operations -----------------------------------------------------------------------------------

/// What went wrong with a change to a space or its members.
#[derive(Debug, thiserror::Error)]
pub enum SpaceError {
    #[error("no such space")]
    NoSpace,
    #[error("this person is not in the space")]
    NotMember,
    #[error("this person is in the space already")]
    AlreadyMember,
    #[error("the space would have no owner left; make someone else an owner first")]
    LastOwner,
    #[error("give a name of 1 to 100 characters")]
    BadName,
    #[error("this CMS has no content type that is kept in shared spaces (`spaces: true`)")]
    NoModels,
    #[error(transparent)]
    Store(#[from] StoreError),
}

impl From<SpaceError> for ApiError {
    fn from(e: SpaceError) -> Self {
        let message = e.to_string();
        match e {
            SpaceError::NoSpace => no_space(),
            SpaceError::NotMember => ApiError::not_found(message),
            SpaceError::AlreadyMember => ApiError::plain(StatusCode::CONFLICT, "already_member", message),
            SpaceError::LastOwner => ApiError::plain(StatusCode::CONFLICT, "last_owner", message),
            SpaceError::NoModels => ApiError::plain(StatusCode::CONFLICT, "no_space_models", message),
            SpaceError::BadName => ApiError::coded_field("/name", "name", message),
            SpaceError::Store(e) => e.into(),
        }
    }
}

fn space_name(name: &str) -> Result<String, SpaceError> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 100 || name.chars().any(char::is_control) {
        return Err(SpaceError::BadName);
    }
    Ok(name.to_owned())
}

fn member_error(e: StoreError) -> SpaceError {
    match e {
        StoreError::LastOwner => SpaceError::LastOwner,
        StoreError::NotFound => SpaceError::NotMember,
        StoreError::Duplicate(_) => SpaceError::AlreadyMember,
        e => SpaceError::Store(e),
    }
}

/// Creates a shared space that `owner` owns. A person's id is the CMS user id, or for a host's
/// own `Identity` the principal's id.
pub async fn create(state: &AppState, name: &str, owner: &str, owner_name: Option<&str>) -> Result<Space, SpaceError> {
    let name = space_name(name)?;
    if !state.models().iter().any(|m| m.spaces) {
        return Err(SpaceError::NoModels);
    }
    let at = hazel_cms_core::time::now();
    let space = Space {
        id: hazel_cms_core::entry::new_id(),
        scope: format!("s-{}", crate::auth::keys::random_token(24)),
        name,
        created_by: owner.to_owned(),
        created_at: at.clone(),
        updated_at: at.clone(),
    };
    let member = SpaceMember {
        user_id: owner.to_owned(),
        role: SpaceRole::Owner,
        name: owner_name.map(str::to_owned),
        added_by: owner.to_owned(),
        added_at: at,
    };
    state.store().create_space(&space, &member).await?;
    state
        .audit(
            owner,
            "space.create",
            None,
            Some(&space.id),
            Some(json!({ "name": space.name })),
        )
        .await;
    Ok(space)
}

/// Gives a shared space another name.
pub async fn rename(state: &AppState, space: &str, name: &str) -> Result<Space, SpaceError> {
    let name = space_name(name)?;
    state
        .store()
        .rename_space(space, &name, &hazel_cms_core::time::now())
        .await
        .map_err(|e| match e {
            StoreError::NotFound => SpaceError::NoSpace,
            e => e.into(),
        })
}

/// Deletes a shared space with everything in it, for good. `by` is who the audit log names.
pub async fn delete(state: &AppState, space: &str, by: &str) -> Result<SpaceData, SpaceError> {
    let space = state.store().get_space(space).await?.ok_or(SpaceError::NoSpace)?;
    let gone = state.store().delete_space(&space.scope).await?;
    state.access_changed();
    delete_files(state, &gone).await;
    state
        .audit(
            by,
            "space.delete",
            None,
            Some(&space.id),
            Some(json!({ "name": space.name, "entries": gone.entries, "media": gone.media })),
        )
        .await;
    Ok(gone)
}

/// Adds a person to a shared space.
pub async fn add_member(
    state: &AppState,
    space: &str,
    user: &str,
    name: Option<&str>,
    role: SpaceRole,
    by: &str,
) -> Result<SpaceMember, SpaceError> {
    let member = SpaceMember {
        user_id: user.to_owned(),
        role,
        name: name.map(str::to_owned),
        added_by: by.to_owned(),
        added_at: hazel_cms_core::time::now(),
    };
    state
        .store()
        .add_space_member(space, &member)
        .await
        .map_err(|e| match e {
            StoreError::NotFound => SpaceError::NoSpace,
            e => member_error(e),
        })?;
    audit_owner(state, by, space, user, false, role == SpaceRole::Owner).await;
    Ok(member)
}

/// Changes what a member may do.
pub async fn set_role(
    state: &AppState,
    space: &str,
    user: &str,
    role: SpaceRole,
    by: &str,
) -> Result<SpaceMember, SpaceError> {
    let was_owner = is_owner(state, space, user).await?;
    let member = state
        .store()
        .set_space_role(space, user, role)
        .await
        .map_err(member_error)?;
    state.access_changed();
    audit_owner(state, by, space, user, was_owner, role == SpaceRole::Owner).await;
    Ok(member)
}

/// Takes a person out of a shared space. Their pages stay.
pub async fn remove_member(state: &AppState, space: &str, user: &str, by: &str) -> Result<(), SpaceError> {
    let was_owner = is_owner(state, space, user).await?;
    state
        .store()
        .remove_space_member(space, user)
        .await
        .map_err(member_error)?;
    state.access_changed();
    audit_owner(state, by, space, user, was_owner, false).await;
    Ok(())
}

async fn is_owner(state: &AppState, space: &str, user: &str) -> Result<bool, StoreError> {
    let member = state.store().space_member(space, user).await?;
    Ok(member.is_some_and(|m| m.role == SpaceRole::Owner))
}

/// Records who becomes an owner of a space and who stops being one. The audit log is for admins, who
/// may know the owners of a space but not its other members, so it says nothing of those.
async fn audit_owner(state: &AppState, by: &str, space: &str, user: &str, was: bool, is: bool) {
    let action = match (was, is) {
        (false, true) => "space.owner.add",
        (true, false) => "space.owner.remove",
        _ => return,
    };
    let detail = json!({ "user": user });
    state.audit(by, action, None, Some(space), Some(detail)).await;
}

/// Deletes the personal space of `user`: their own entries and files. They stay in shared spaces.
pub async fn delete_personal(state: &AppState, user: &str) -> Result<SpaceData, StoreError> {
    let gone = state.store().delete_space(user).await?;
    state.access_changed();
    delete_files(state, &gone).await;
    Ok(gone)
}

/// Deletes what the CMS has of a person: their account, their personal space, the spaces nobody
/// else is in, and their place in the others. `StoreError::LastOwner` while others are in a space
/// that only they own.
pub async fn delete_user(state: &AppState, user: &str) -> Result<SpaceData, StoreError> {
    let store = state.store();
    if !store.person_spaces(user).await?.blocking.is_empty() {
        return Err(StoreError::LastOwner);
    }
    let account = match store.find_user(crate::auth::HOST_ISSUER, user).await? {
        Some(u) => Some(u),
        // The row of a host's person has an id that nothing of theirs is stored under.
        None => store
            .get_user(user)
            .await?
            .filter(|u| u.issuer != crate::auth::HOST_ISSUER),
    };
    // First: it is refused for the last admin.
    if let Some(u) = account {
        store.delete_user(&u.id).await?;
    }
    let gone = store.delete_person(user).await?;
    state.access_changed();
    delete_files(state, &gone).await;
    Ok(gone)
}

async fn delete_files(state: &AppState, gone: &SpaceData) {
    for hash in &gone.unused_hashes {
        crate::media::delete_file(state, hash).await;
    }
}

// The API --------------------------------------------------------------------------------------

/// A role in a space, for the specs.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum SpaceRoleName {
    Owner,
    Editor,
    Viewer,
}

impl From<SpaceRole> for SpaceRoleName {
    fn from(r: SpaceRole) -> Self {
        match r {
            SpaceRole::Owner => Self::Owner,
            SpaceRole::Editor => Self::Editor,
            SpaceRole::Viewer => Self::Viewer,
        }
    }
}

impl From<SpaceRoleName> for SpaceRole {
    fn from(r: SpaceRoleName) -> Self {
        match r {
            SpaceRoleName::Owner => Self::Owner,
            SpaceRoleName::Editor => Self::Editor,
            SpaceRoleName::Viewer => Self::Viewer,
        }
    }
}

/// A space.
#[derive(Debug, Serialize, ToSchema)]
pub struct SpaceBody {
    /// `home` for the caller's personal space.
    pub id: String,
    /// Empty for the personal space.
    pub name: String,
    /// Whether it is the caller's personal space, which nobody can be added to.
    pub personal: bool,
    /// What the caller may do: `viewer` reads, `editor` also changes entries and files, `owner`
    /// also manages the space and its members. Null for an admin who is not in the space.
    #[schema(nullable)]
    pub role: Option<SpaceRoleName>,
    /// Null for the personal space.
    #[schema(nullable)]
    pub created_at: Option<String>,
    /// How many people are in it, who owns it and how much it holds. Only with `all=true`, and for
    /// one space when an admin who is not in it asks.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<SpaceSize>,
}

/// What an admin sees of a space they are not in.
#[derive(Debug, Serialize, ToSchema)]
pub struct SpaceSize {
    pub owners: Vec<MemberBody>,
    pub members: u64,
    pub entries: u64,
    pub media: u64,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SpaceList {
    pub items: Vec<SpaceBody>,
    /// Whether the caller may create a space.
    pub can_create: bool,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SpaceWrite {
    #[schema(min_length = 1, max_length = 100)]
    pub name: String,
}

/// Someone in a space.
#[derive(Debug, Serialize, ToSchema)]
pub struct MemberBody {
    /// The person's id: `created_by` of what they write.
    pub id: String,
    /// Their name when they were last in the space, or were added to it.
    #[schema(nullable)]
    pub name: Option<String>,
    pub role: SpaceRoleName,
    pub added_at: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct MemberList {
    pub items: Vec<MemberBody>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct MemberAdd {
    /// The whole address the person signs in with. Upper and lower case are the same.
    #[schema(min_length = 3, max_length = 320)]
    pub email: String,
    pub role: SpaceRoleName,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct MemberUpdate {
    pub role: SpaceRoleName,
}

/// 409 on delete: the space still has entries or files.
#[derive(Debug, Serialize, ToSchema)]
pub struct SpaceNotEmptyBody {
    /// Always `space_not_empty`.
    pub code: String,
    pub message: String,
    pub entries: u64,
    pub media: u64,
}

fn member_body(m: SpaceMember) -> MemberBody {
    MemberBody {
        id: m.user_id,
        name: m.name,
        role: m.role.into(),
        added_at: m.added_at,
    }
}

fn space_body(s: Space, role: Option<SpaceRole>) -> SpaceBody {
    SpaceBody {
        id: s.id,
        name: s.name,
        personal: false,
        role: role.map(Into::into),
        created_at: Some(s.created_at),
        size: None,
    }
}

fn home_body() -> SpaceBody {
    SpaceBody {
        id: HOME_SPACE.into(),
        name: String::new(),
        personal: true,
        role: Some(SpaceRoleName::Owner),
        created_at: None,
        size: None,
    }
}

fn overview_body(o: SpaceOverview, role: Option<SpaceRole>) -> SpaceBody {
    SpaceBody {
        size: Some(SpaceSize {
            owners: o.owners.into_iter().map(member_body).collect(),
            members: o.members,
            entries: o.entries,
            media: o.media,
        }),
        ..space_body(o.space, role)
    }
}

fn parse<T: serde::de::DeserializeOwned>(headers: &HeaderMap, bytes: &Bytes) -> Result<T, ApiError> {
    let v = json_body(headers, bytes)?;
    serde_json::from_value(v).map_err(|e| ApiError::field("", e.to_string()))
}

fn flag(query: Option<&str>, name: &str) -> Result<bool, ApiError> {
    let pairs: Vec<(String, String)> =
        serde_urlencoded::from_str(query.unwrap_or("")).map_err(|_| ApiError::bad_request("malformed query string"))?;
    match pairs.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str()) {
        None | Some("false") => Ok(false),
        Some("true") => Ok(true),
        Some(_) => Err(ApiError::bad_request(format!("`{name}` is `true` or `false`"))),
    }
}

/// A shared space as the caller has it: their role, or `None` for an admin who is not in it. A
/// 404 for everyone else.
async fn shared(state: &AppState, access: &Access, id: &str) -> Result<(Space, Option<SpaceRole>), ApiError> {
    signed_in(access)?;
    if id == HOME_SPACE {
        return Err(ApiError::forbidden(
            "personal",
            "your personal space is yours alone: it cannot be shared, renamed or deleted",
        ));
    }
    let space = state.store().get_space(id).await?.ok_or_else(no_space)?;
    let role = as_member(state, access, &space)
        .await?
        .and_then(|a| a.space)
        .map(|s| s.role);
    if role.is_none() && access.check(Action::ManageUsers).is_err() {
        return Err(no_space());
    }
    Ok((space, role))
}

fn owners_only(role: Option<SpaceRole>) -> Result<(), ApiError> {
    match role {
        Some(SpaceRole::Owner) => Ok(()),
        _ => Err(ApiError::forbidden(
            "forbidden",
            "only an owner of the space may do this",
        )),
    }
}

/// The spaces the caller is in, their personal one first.
///
/// With `all=true`, for admins: every shared space of the CMS, with its owners and size but nothing
/// of what is in it.
#[utoipa::path(
    get,
    path = "/admin/api/spaces",
    operation_id = "listSpaces",
    tags = ["Spaces"],
    params(("all" = Option<bool>, Query, description = "Every shared space (admins only)")),
    responses(
        (status = 200, description = "Spaces", body = SpaceList),
        (status = 400, description = "Bad query", body = ErrorBody),
        (status = 401, description = "Not signed in", body = UnauthenticatedBody),
        (status = 403, description = "Not a person, no role, or not an admin", body = ErrorBody),
    )
)]
pub async fn list_spaces(
    State(state): State<AppState>,
    access: Access,
    RawQuery(query): RawQuery,
) -> Result<Json<SpaceList>, ApiError> {
    person(&access)?;
    let all = flag(query.as_deref(), "all")?;
    let mine = state.store().list_spaces(&access.id).await?;
    let items = if all {
        access.require(Action::ManageUsers)?;
        let role = |id: &str| mine.iter().find(|(s, _)| s.id == id).map(|(_, r)| *r);
        let spaces = state.store().shared_spaces().await?;
        spaces
            .into_iter()
            .map(|o| {
                let role = role(&o.space.id);
                overview_body(o, role)
            })
            .collect()
    } else {
        std::iter::once(home_body())
            .chain(mine.into_iter().map(|(s, r)| space_body(s, Some(r))))
            .collect()
    };
    Ok(Json(SpaceList {
        items,
        can_create: may_create(&state, &access),
    }))
}

fn may_create(state: &AppState, access: &Access) -> bool {
    access.via != Via::ApiKey && state.models().iter().any(|m| m.spaces) && access.has_role(state.space_creators())
}

/// Create a shared space. The caller becomes its owner.
#[utoipa::path(
    post,
    path = "/admin/api/spaces",
    operation_id = "createSpace",
    tags = ["Spaces"],
    request_body = SpaceWrite,
    responses(
        (status = 201, description = "Created", body = SpaceBody,
         headers(("Location" = String, description = "The new space"))),
        (status = 400, description = "Not JSON", body = ErrorBody),
        (status = 401, description = "Not signed in", body = UnauthenticatedBody),
        (status = 403, description = "Not a person, or a role that may not create spaces", body = ErrorBody),
        (status = 409, description = "No content type is kept in shared spaces", body = ErrorBody),
        (status = 415, description = "The body is not JSON", body = ErrorBody),
        (status = 422, description = "Invalid name", body = ValidationErrorBody),
    )
)]
pub async fn create_space(
    State(state): State<AppState>,
    access: Access,
    headers: HeaderMap,
    bytes: Bytes,
) -> Result<Response, ApiError> {
    signed_in(&access)?;
    if !access.has_role(state.space_creators()) {
        return Err(ApiError::forbidden(
            "forbidden",
            "your role does not allow creating spaces",
        ));
    }
    let body: SpaceWrite = parse(&headers, &bytes)?;
    let space = create(&state, &body.name, &access.id, access.name.as_deref()).await?;
    let location = state.url(&format!("/admin/api/spaces/{}", space.id));
    let mut res = (StatusCode::CREATED, Json(space_body(space, Some(SpaceRole::Owner)))).into_response();
    if let Ok(v) = HeaderValue::from_str(&location) {
        res.headers_mut().insert(header::LOCATION, v);
    }
    Ok(res)
}

/// One space (`home`: the caller's personal space).
#[utoipa::path(
    get,
    path = "/admin/api/spaces/{space}",
    operation_id = "getSpace",
    tags = ["Spaces"],
    params(("space" = String, Path)),
    responses(
        (status = 200, description = "The space", body = SpaceBody),
        (status = 401, description = "Not signed in", body = UnauthenticatedBody),
        (status = 403, description = "Not a person, or no role", body = ErrorBody),
        (status = 404, description = "No such space, or the caller is not in it", body = ErrorBody),
    )
)]
pub async fn get_space(
    State(state): State<AppState>,
    access: Access,
    Path(id): Path<String>,
) -> Result<Json<SpaceBody>, ApiError> {
    signed_in(&access)?;
    if id == HOME_SPACE {
        return Ok(Json(home_body()));
    }
    let (space, role) = shared(&state, &access, &id).await?;
    if role.is_some() {
        return Ok(Json(space_body(space, role)));
    }
    let members = state.store().space_members(&space.id).await?;
    let (entries, media) = state.store().count_space(&space.scope).await?;
    Ok(Json(overview_body(
        SpaceOverview {
            members: members.len() as u64,
            owners: members.into_iter().filter(|m| m.role == SpaceRole::Owner).collect(),
            entries,
            media,
            space,
        },
        None,
    )))
}

/// Rename a shared space (owners).
#[utoipa::path(
    patch,
    path = "/admin/api/spaces/{space}",
    operation_id = "updateSpace",
    tags = ["Spaces"],
    params(("space" = String, Path)),
    request_body = SpaceWrite,
    responses(
        (status = 200, description = "Renamed", body = SpaceBody),
        (status = 400, description = "Not JSON", body = ErrorBody),
        (status = 401, description = "Not signed in", body = UnauthenticatedBody),
        (status = 403, description = "Not an owner, or a personal space", body = ErrorBody),
        (status = 404, description = "No such space, or the caller is not in it", body = ErrorBody),
        (status = 415, description = "The body is not JSON", body = ErrorBody),
        (status = 422, description = "Invalid name", body = ValidationErrorBody),
    )
)]
pub async fn update_space(
    State(state): State<AppState>,
    access: Access,
    Path(id): Path<String>,
    headers: HeaderMap,
    bytes: Bytes,
) -> Result<Json<SpaceBody>, ApiError> {
    let (space, role) = shared(&state, &access, &id).await?;
    owners_only(role)?;
    let body: SpaceWrite = parse(&headers, &bytes)?;
    let space = rename(&state, &space.id, &body.name).await?;
    Ok(Json(space_body(space, role)))
}

/// Delete a shared space with its entries, their history and its files (owners and admins). This
/// cannot be undone.
///
/// While there is anything in it, the request is refused with 409 `space_not_empty`, which says how
/// much there is, unless `force=true`.
#[utoipa::path(
    delete,
    path = "/admin/api/spaces/{space}",
    operation_id = "deleteSpace",
    tags = ["Spaces"],
    params(
        ("space" = String, Path),
        ("force" = Option<bool>, Query, description = "Also delete what is in it."),
    ),
    responses(
        (status = 204, description = "Deleted"),
        (status = 400, description = "Bad query", body = ErrorBody),
        (status = 401, description = "Not signed in", body = UnauthenticatedBody),
        (status = 403, description = "Neither an owner nor an admin, or a personal space", body = ErrorBody),
        (status = 404, description = "No such space, or the caller is not in it", body = ErrorBody),
        (status = 409, description = "It still has entries or files", body = SpaceNotEmptyBody),
    )
)]
pub async fn delete_space(
    State(state): State<AppState>,
    access: Access,
    Path(id): Path<String>,
    RawQuery(query): RawQuery,
) -> Result<StatusCode, ApiError> {
    let (space, role) = shared(&state, &access, &id).await?;
    if access.check(Action::ManageUsers).is_err() {
        owners_only(role)?;
    }
    if !flag(query.as_deref(), "force")? {
        let (entries, media) = state.store().count_space(&space.scope).await?;
        if entries + media > 0 {
            return Err(ApiError {
                status: StatusCode::CONFLICT,
                body: json!(SpaceNotEmptyBody {
                    code: "space_not_empty".into(),
                    message: format!(
                        "this space has {entries} entries and {media} files, which would be deleted with it; send `force=true` to delete them"
                    ),
                    entries,
                    media,
                }),
            });
        }
    }
    delete(&state, &space.id, &access.id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Who is in a shared space. An admin who is not in it sees its owners only.
#[utoipa::path(
    get,
    path = "/admin/api/spaces/{space}/members",
    operation_id = "listSpaceMembers",
    tags = ["Spaces"],
    params(("space" = String, Path)),
    responses(
        (status = 200, description = "Members, in the order they were added", body = MemberList),
        (status = 401, description = "Not signed in", body = UnauthenticatedBody),
        (status = 403, description = "A personal space, not a person, or no role", body = ErrorBody),
        (status = 404, description = "No such space, or the caller is not in it", body = ErrorBody),
    )
)]
pub async fn list_members(
    State(state): State<AppState>,
    access: Access,
    Path(id): Path<String>,
) -> Result<Json<MemberList>, ApiError> {
    let (space, role) = shared(&state, &access, &id).await?;
    let mut members = state.store().space_members(&space.id).await?;
    if role.is_none() {
        members.retain(|m| m.role == SpaceRole::Owner);
    }
    Ok(Json(MemberList {
        items: members.into_iter().map(member_body).collect(),
    }))
}

/// Add a person to a shared space by their email address (owners).
///
/// The person must have signed in before, with an address that their login provider has verified.
/// An admin who is not in the space can only add an owner, for a space whose owner is gone; someone
/// who is in it already becomes an owner then.
#[utoipa::path(
    post,
    path = "/admin/api/spaces/{space}/members",
    operation_id = "addSpaceMember",
    tags = ["Spaces"],
    params(("space" = String, Path)),
    request_body = MemberAdd,
    responses(
        (status = 201, description = "Added", body = MemberBody),
        (status = 400, description = "Not JSON", body = ErrorBody),
        (status = 401, description = "Not signed in", body = UnauthenticatedBody),
        (status = 403, description = "Not an owner, or a personal space", body = ErrorBody),
        (status = 404, description = "No such space (`not_found`), or nobody with this address (`person_not_found`)", body = ErrorBody),
        (status = 409, description = "They are in the space already", body = ErrorBody),
        (status = 415, description = "The body is not JSON", body = ErrorBody),
        (status = 422, description = "Invalid body", body = ValidationErrorBody),
    )
)]
pub async fn add_space_member(
    State(state): State<AppState>,
    access: Access,
    Path(id): Path<String>,
    headers: HeaderMap,
    bytes: Bytes,
) -> Result<Response, ApiError> {
    let (space, role) = shared(&state, &access, &id).await?;
    if role.is_some() {
        owners_only(role)?;
    }
    let body: MemberAdd = parse(&headers, &bytes)?;
    let new_role = SpaceRole::from(body.role);
    if role.is_none() && new_role != SpaceRole::Owner {
        return Err(ApiError::forbidden(
            "forbidden",
            "you are not in this space; as an admin you can only give it another owner",
        ));
    }
    let email = body.email.trim();
    if email.chars().count() > 320 || !email.contains('@') {
        return Err(ApiError::validation(vec![FieldError::new(
            "/email",
            "enter a whole email address",
        )]));
    }
    let (user, name) = find_person(&state, email).await?.ok_or_else(|| {
        ApiError::plain(
            StatusCode::NOT_FOUND,
            "person_not_found",
            "nobody with this email address has signed in here, or the address is not verified",
        )
    })?;
    let member = match add_member(&state, &space.id, &user, name.as_deref(), new_role, &access.id).await {
        // The admin does not see who is in the space.
        Err(SpaceError::AlreadyMember) if role.is_none() => {
            set_role(&state, &space.id, &user, new_role, &access.id).await?
        }
        other => other?,
    };
    Ok((StatusCode::CREATED, Json(member_body(member))).into_response())
}

/// The id and name of whoever signs in with `email`.
async fn find_person(state: &AppState, email: &str) -> Result<Option<(String, Option<String>)>, ApiError> {
    if let Some(identity) = state.identity() {
        return Ok(identity.find_person(email).await.map(|p| (p.id, p.name)));
    }
    Ok(state.store().find_user_by_email(email).await?.map(|u| (u.id, u.name)))
}

/// Change what a member may do (owners). The last owner stays one.
#[utoipa::path(
    patch,
    path = "/admin/api/spaces/{space}/members/{user}",
    operation_id = "updateSpaceMember",
    tags = ["Spaces"],
    params(("space" = String, Path), ("user" = String, Path)),
    request_body = MemberUpdate,
    responses(
        (status = 200, description = "Changed", body = MemberBody),
        (status = 400, description = "Not JSON", body = ErrorBody),
        (status = 401, description = "Not signed in", body = UnauthenticatedBody),
        (status = 403, description = "Not an owner, or a personal space", body = ErrorBody),
        (status = 404, description = "No such space or member", body = ErrorBody),
        (status = 409, description = "The space would have no owner left", body = ErrorBody),
        (status = 415, description = "The body is not JSON", body = ErrorBody),
        (status = 422, description = "Invalid body", body = ValidationErrorBody),
    )
)]
pub async fn update_member(
    State(state): State<AppState>,
    access: Access,
    Path((id, user)): Path<(String, String)>,
    headers: HeaderMap,
    bytes: Bytes,
) -> Result<Json<MemberBody>, ApiError> {
    let (space, role) = shared(&state, &access, &id).await?;
    owners_only(role)?;
    let body: MemberUpdate = parse(&headers, &bytes)?;
    let member = set_role(&state, &space.id, &user, body.role.into(), &access.id).await?;
    Ok(Json(member_body(member)))
}

/// Take a person out of a shared space (owners), or leave it (everyone, with their own id). Their
/// pages stay. The last owner cannot leave.
#[utoipa::path(
    delete,
    path = "/admin/api/spaces/{space}/members/{user}",
    operation_id = "removeSpaceMember",
    tags = ["Spaces"],
    params(("space" = String, Path), ("user" = String, Path)),
    responses(
        (status = 204, description = "Removed"),
        (status = 401, description = "Not signed in", body = UnauthenticatedBody),
        (status = 403, description = "Not an owner, or a personal space", body = ErrorBody),
        (status = 404, description = "No such space or member", body = ErrorBody),
        (status = 409, description = "The space would have no owner left", body = ErrorBody),
    )
)]
pub async fn remove_space_member(
    State(state): State<AppState>,
    access: Access,
    Path((id, user)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    let (space, role) = shared(&state, &access, &id).await?;
    if role.is_none() || user != access.id {
        owners_only(role)?;
    }
    remove_member(&state, &space.id, &user, &access.id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// In a shared space, a save must say which revision it changes: two people editing the same page
/// is ordinary there, and the second must not overwrite the first unasked.
pub(crate) fn require_revision(m: &Model, expected: Option<i64>) -> Result<(), ApiError> {
    if expected.is_none() && m.space().is_some_and(|s| s != HOME_SPACE) {
        return Err(ApiError::plain(
            StatusCode::PRECONDITION_REQUIRED,
            "revision_required",
            "in a shared space, send the revision you are changing as `If-Match` (the `ETag` of the entry)",
        ));
    }
    Ok(())
}

/// Where the entries of a bound model are, below the base path.
pub(crate) fn entries_path(m: &Model) -> String {
    match m.space() {
        Some(s) if s != HOME_SPACE => format!("{PREFIX}{s}/collections/{}/entries", m.name),
        _ => format!("/admin/api/collections/{}/entries", m.name),
    }
}

/// `owns_spaces`: why an account cannot be deleted.
pub(crate) fn owns_spaces(spaces: &[Space]) -> ApiError {
    let names: Vec<&str> = spaces.iter().map(|s| s.name.as_str()).collect();
    let list: Vec<Value> = spaces.iter().map(|s| json!({ "id": s.id, "name": s.name })).collect();
    ApiError {
        status: StatusCode::CONFLICT,
        body: json!({
            "code": "owns_spaces",
            "message": format!(
                "this user is the only owner of spaces that others are in ({}); give them another owner or delete them first",
                names.join(", ")
            ),
            "spaces": list,
        }),
    }
}
