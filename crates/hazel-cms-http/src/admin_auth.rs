//! Admin endpoints about people and machines: `/me`, users and roles, API keys, audit log.

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, RawQuery, State};
use axum::response::{IntoResponse, Response};
use hazel_cms_core::{FieldError, Models, Role};
use hazel_cms_store::{ApiKey, AuditEntry, Store, User};
use http::{HeaderMap, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;

use crate::auth::{Access, Action, Via, keys, me_json};
use crate::body::json_body;
use crate::error::{ApiError, ErrorBody, UnauthenticatedBody};
use crate::state::AppState;

/// Who is calling.
#[derive(Debug, Serialize, ToSchema)]
pub struct MeBody {
    /// The user id, the host principal id, or `key:<id>`.
    pub id: String,
    #[schema(nullable)]
    pub name: Option<String>,
    #[schema(nullable)]
    pub email: Option<String>,
    /// `session`, `api_key` or `host`.
    pub via: String,
    /// `admin`, `editor` or `author`; null until an admin assigns one.
    #[schema(nullable)]
    pub role: Option<String>,
    /// The collections an editor or author is limited to; null for all.
    #[schema(nullable)]
    pub collections: Option<Vec<String>>,
    /// Scopes of an API key; empty otherwise.
    pub scopes: Vec<String>,
    /// For a host's sign-in: where the Sign out button posts a form (`Identity::logout_url`).
    /// Null for OIDC sessions (they sign out at `/auth/logout`), API keys, and hosts without one.
    #[schema(nullable)]
    pub sign_out_url: Option<String>,
    /// For a host's sign-in: a link back to the host's own pages (`Identity::back_link`).
    #[schema(nullable)]
    pub back_link: Option<BackLinkBody>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct BackLinkBody {
    pub label: String,
    pub url: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct UserBody {
    pub id: String,
    pub issuer: String,
    pub subject: String,
    #[schema(nullable)]
    pub email: Option<String>,
    #[schema(nullable)]
    pub name: Option<String>,
    #[schema(nullable)]
    pub role: Option<String>,
    #[schema(nullable)]
    pub collections: Option<Vec<String>>,
    pub created_at: String,
    #[schema(nullable)]
    pub last_seen_at: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct UserList {
    pub items: Vec<UserBody>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum RoleName {
    Admin,
    Editor,
    Author,
    Viewer,
}

impl From<RoleName> for Role {
    fn from(r: RoleName) -> Role {
        match r {
            RoleName::Admin => Role::Admin,
            RoleName::Editor => Role::Editor,
            RoleName::Author => Role::Author,
            RoleName::Viewer => Role::Viewer,
        }
    }
}

/// A change to a user's access. Fields left out stay as they are.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct UserUpdate {
    /// The role, or null to take access away.
    #[serde(default, deserialize_with = "present")]
    #[schema(nullable)]
    pub role: Option<Option<RoleName>>,
    /// Limit an editor, author or viewer to these collections, or null for all.
    #[serde(default, deserialize_with = "present")]
    #[schema(nullable)]
    pub collections: Option<Option<Vec<String>>>,
}

/// Tells a field set to null apart from a field left out.
fn present<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Option<T>>, D::Error> {
    Option::<T>::deserialize(d).map(Some)
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ApiKeyBody {
    pub id: String,
    pub name: String,
    /// The start of the key, `hazel_<prefix>_…`, to recognise it.
    pub prefix: String,
    pub scopes: Vec<String>,
    /// The user it acts for: it has their role, and reaches the spaces they are in. Null for a key of nobody's.
    #[schema(nullable)]
    pub user_id: Option<String>,
    pub created_by: String,
    pub created_at: String,
    #[schema(nullable)]
    pub last_used_at: Option<String>,
    #[schema(nullable)]
    pub revoked_at: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ApiKeyList {
    pub items: Vec<ApiKeyBody>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ApiKeyCreate {
    #[schema(min_length = 1, max_length = 100)]
    pub name: String,
    /// `read:public`, `read:drafts`, `write:*`, `write:media` (upload and manage media),
    /// `write:<collection>`, `draft:*`, `draft:<collection>` or `draft:media` (save drafts and add files, but neither publish
    /// nor delete), `comment:*` or `comment:<collection>` (read with drafts, and comment), or `manage:models`.
    #[schema(min_items = 1)]
    pub scopes: Vec<String>,
}

/// A new key. `key` is shown only here; store it now.
#[derive(Debug, Serialize, ToSchema)]
pub struct ApiKeyCreated {
    pub key: String,
    pub api_key: ApiKeyBody,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AuditEntryBody {
    pub seq: i64,
    pub at: String,
    pub actor: String,
    /// e.g. `entry.publish`, `user.update`, `api_key.create`, `login`.
    pub action: String,
    #[schema(nullable)]
    pub collection: Option<String>,
    #[schema(nullable)]
    pub target_id: Option<String>,
    #[schema(value_type = Option<Object>, nullable)]
    pub detail: Option<Value>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AuditList {
    pub items: Vec<AuditEntryBody>,
    /// Pass as `before` for older entries; null at the start of the log.
    #[schema(nullable)]
    pub next: Option<String>,
}

fn user_body(u: User) -> UserBody {
    UserBody {
        id: u.id,
        issuer: u.issuer,
        subject: u.subject,
        email: u.email,
        name: u.name,
        role: u.role.map(|r| r.as_str().to_owned()),
        collections: u.collections,
        created_at: u.created_at,
        last_seen_at: u.last_seen_at,
    }
}

fn key_body(k: ApiKey) -> ApiKeyBody {
    ApiKeyBody {
        id: k.id,
        name: k.name,
        prefix: format!("{}{}_", keys::KEY_START, k.prefix),
        scopes: k.scopes,
        user_id: k.user_id,
        created_by: k.created_by,
        created_at: k.created_at,
        last_used_at: k.last_used_at,
        revoked_at: k.revoked_at,
    }
}

fn parse_body<T: serde::de::DeserializeOwned>(headers: &HeaderMap, bytes: &Bytes) -> Result<T, ApiError> {
    let v = json_body(headers, bytes)?;
    serde_json::from_value(v).map_err(|e| ApiError::field("", e.to_string()))
}

/// The caller.
#[utoipa::path(
    get,
    path = "/admin/api/me",
    operation_id = "getMe",
    tags = ["Access"],
    responses(
        (status = 200, description = "The caller, with role or scopes", body = MeBody),
        (status = 401, description = "Not signed in", body = UnauthenticatedBody),
    )
)]
pub async fn me(State(state): State<AppState>, access: Access) -> Json<Value> {
    let mut body = me_json(&access);
    let host = match access.via {
        Via::Host => state.identity(),
        Via::Session | Via::ApiKey => None,
    };
    let back = host.as_ref().and_then(|i| i.back_link(access.role));
    body["sign_out_url"] = json!(host.as_ref().and_then(|i| i.logout_url()));
    body["back_link"] = json!(back.map(|b| BackLinkBody {
        label: b.label,
        url: b.url
    }));
    Json(body)
}

/// Everyone who has signed in.
#[utoipa::path(
    get,
    path = "/admin/api/users",
    operation_id = "listUsers",
    tags = ["Access"],
    responses(
        (status = 200, description = "Users", body = UserList),
        (status = 401, description = "Not signed in", body = UnauthenticatedBody),
        (status = 403, description = "Admins only", body = ErrorBody),
    )
)]
pub async fn list_users(State(state): State<AppState>, access: Access) -> Result<Json<UserList>, ApiError> {
    access.require(Action::ManageUsers)?;
    let items = state.store().list_users().await?.into_iter().map(user_body).collect();
    Ok(Json(UserList { items }))
}

/// Assign a role, or limit it to some collections.
#[utoipa::path(
    patch,
    path = "/admin/api/users/{id}",
    operation_id = "updateUser",
    tags = ["Access"],
    params(("id" = String, Path)),
    request_body = UserUpdate,
    responses(
        (status = 200, description = "The user", body = UserBody),
        (status = 400, description = "Malformed request", body = ErrorBody),
        (status = 401, description = "Not signed in", body = UnauthenticatedBody),
        (status = 403, description = "Admins only", body = ErrorBody),
        (status = 404, description = "No such user", body = ErrorBody),
        (status = 409, description = "It would leave the CMS without an admin", body = crate::error::ConflictBody),
        (status = 415, description = "Not JSON", body = ErrorBody),
        (status = 422, description = "Invalid body", body = crate::error::ValidationErrorBody),
    )
)]
pub async fn update_user(
    State(state): State<AppState>,
    access: Access,
    Path(id): Path<String>,
    headers: HeaderMap,
    bytes: Bytes,
) -> Result<Json<UserBody>, ApiError> {
    access.require(Action::ManageUsers)?;
    let body: UserUpdate = parse_body(&headers, &bytes)?;
    let current = state
        .store()
        .get_user(&id)
        .await?
        .ok_or_else(|| ApiError::not_found("no such user"))?;
    let role = match body.role {
        Some(r) => r.map(Role::from),
        None => current.role,
    };
    let collections = match body.collections {
        Some(c) => c,
        None => current.collections,
    };
    if let Some(list) = &collections {
        let errors: Vec<FieldError> = list
            .iter()
            .enumerate()
            .filter(|(_, c)| state.models().get(c).is_none())
            .map(|(i, c)| FieldError::new(format!("/collections/{i}"), format!("there is no model `{c}`")))
            .collect();
        if !errors.is_empty() {
            return Err(ApiError::validation(errors));
        }
    }
    let user = state.store().set_user_role(&id, role, collections.clone()).await?;
    state.access_changed();
    state
        .audit(
            &access.id,
            "user.update",
            None,
            Some(&id),
            Some(json!({ "role": role.map(Role::as_str), "collections": collections })),
        )
        .await;
    Ok(Json(user_body(user)))
}

/// Remove a user and end their sessions. They can sign in again, without a role.
///
/// Their personal space and the shared spaces nobody else is in go with them, which cannot be
/// undone: while there is anything in these, the request is refused with 409 `personal_entries`
/// unless `force=true`. While they are the only owner of a space that others are in, it is refused
/// with 409 `owns_spaces`: give the space another owner first.
#[utoipa::path(
    delete,
    path = "/admin/api/users/{id}",
    operation_id = "deleteUser",
    tags = ["Access"],
    params(
        ("id" = String, Path),
        ("force" = Option<bool>, Query, description = "Also delete the entries and files that only the user can see."),
    ),
    responses(
        (status = 204, description = "Deleted"),
        (status = 400, description = "Bad query", body = ErrorBody),
        (status = 401, description = "Not signed in", body = UnauthenticatedBody),
        (status = 403, description = "Admins only", body = ErrorBody),
        (status = 404, description = "No such user", body = ErrorBody),
        (status = 409, description = "It would leave the CMS without an admin, the user is the only owner of a space others are in, or has personal entries or media", body = ErrorBody),
    )
)]
pub async fn delete_user(
    State(state): State<AppState>,
    access: Access,
    Path(id): Path<String>,
    RawQuery(query): RawQuery,
) -> Result<StatusCode, ApiError> {
    access.require(Action::ManageUsers)?;
    let pairs: Vec<(String, String)> = serde_urlencoded::from_str(query.as_deref().unwrap_or(""))
        .map_err(|_| ApiError::bad_request("malformed query string"))?;
    let force = match pairs.iter().find(|(k, _)| k == "force").map(|(_, v)| v.as_str()) {
        None | Some("false") => false,
        Some("true") => true,
        Some(_) => return Err(ApiError::bad_request("`force` is `true` or `false`")),
    };
    let user = state
        .store()
        .get_user(&id)
        .await?
        .ok_or_else(|| ApiError::not_found("no such user"))?;
    // A host's people act under the host's id, everyone else under their user id.
    let owner = user.acts_as();
    let held = state.store().person_spaces(owner).await?;
    if !held.blocking.is_empty() {
        return Err(crate::spaces::owns_spaces(&held.blocking));
    }
    let (entries, media) = (held.entries, held.media);
    if entries + media > 0 && !force {
        return Err(ApiError {
            status: StatusCode::CONFLICT,
            body: json!({
                "code": "personal_entries",
                "message": format!(
                    "this user has personal content ({entries} entries, {media} files), which would be deleted with them; send `force=true` to delete it"
                ),
            }),
        });
    }
    crate::spaces::delete_user(&state, owner).await.map_err(|e| match e {
        hazel_cms_store::StoreError::NotFound => ApiError::not_found("no such user"),
        other => other.into(),
    })?;
    state.audit(&access.id, "user.delete", None, Some(&id), None).await;
    Ok(StatusCode::NO_CONTENT)
}

/// All API keys, revoked ones included. Secrets are never shown again.
#[utoipa::path(
    get,
    path = "/admin/api/api-keys",
    operation_id = "listApiKeys",
    tags = ["Access"],
    responses(
        (status = 200, description = "API keys", body = ApiKeyList),
        (status = 401, description = "Not signed in", body = UnauthenticatedBody),
        (status = 403, description = "Admins only", body = ErrorBody),
    )
)]
pub async fn list_api_keys(State(state): State<AppState>, access: Access) -> Result<Json<ApiKeyList>, ApiError> {
    access.require(Action::ManageKeys)?;
    let items = state.store().list_api_keys().await?.into_iter().map(key_body).collect();
    Ok(Json(ApiKeyList { items }))
}

/// Creates an API key and returns its secret, which is stored only as a hash. With `user`, the id of a user's
/// row, it acts for that person, and reaches what is in their spaces. No API offers that: an admin has no
/// business in other people's spaces.
pub async fn issue_api_key(
    store: &dyn Store,
    models: &Models,
    name: &str,
    scopes: Vec<String>,
    user: Option<String>,
    created_by: &str,
) -> Result<(ApiKey, String), ApiError> {
    let name = name.trim();
    let mut errors = Vec::new();
    if name.is_empty() || name.chars().count() > 100 {
        errors.push(FieldError::new("/name", "give a name of 1 to 100 characters"));
    }
    if let Err(e) = keys::check_scopes(&scopes, models, user.is_some()) {
        errors.push(FieldError::new("/scopes", e));
    }
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }
    let (prefix, secret, full) = keys::generate();
    let key = ApiKey {
        id: hazel_cms_core::entry::new_id(),
        name: name.to_owned(),
        prefix,
        secret_hash: keys::sha256_hex(&secret),
        scopes,
        user_id: user,
        created_by: created_by.to_owned(),
        created_at: hazel_cms_core::time::now(),
        last_used_at: None,
        revoked_at: None,
    };
    store.create_api_key(key.clone()).await?;
    Ok((key, full))
}

/// Create an API key. The key is in this response only.
#[utoipa::path(
    post,
    path = "/admin/api/api-keys",
    operation_id = "createApiKey",
    tags = ["Access"],
    request_body = ApiKeyCreate,
    responses(
        (status = 201, description = "Created", body = ApiKeyCreated),
        (status = 400, description = "Malformed request", body = ErrorBody),
        (status = 401, description = "Not signed in", body = UnauthenticatedBody),
        (status = 403, description = "Admins only", body = ErrorBody),
        (status = 415, description = "Not JSON", body = ErrorBody),
        (status = 422, description = "Invalid body", body = crate::error::ValidationErrorBody),
    )
)]
pub async fn create_api_key(
    State(state): State<AppState>,
    access: Access,
    headers: HeaderMap,
    bytes: Bytes,
) -> Result<Response, ApiError> {
    access.require(Action::ManageKeys)?;
    let body: ApiKeyCreate = parse_body(&headers, &bytes)?;
    let (key, secret) = issue_api_key(
        state.store().as_ref(),
        &state.models(),
        &body.name,
        body.scopes,
        None,
        &access.id,
    )
    .await?;
    state
        .audit(
            &access.id,
            "api_key.create",
            None,
            Some(&key.id),
            Some(json!({ "scopes": key.scopes })),
        )
        .await;
    Ok((
        StatusCode::CREATED,
        Json(ApiKeyCreated {
            key: secret,
            api_key: key_body(key),
        }),
    )
        .into_response())
}

/// Revoke an API key. It stops working at once.
#[utoipa::path(
    delete,
    path = "/admin/api/api-keys/{id}",
    operation_id = "revokeApiKey",
    tags = ["Access"],
    params(("id" = String, Path)),
    responses(
        (status = 204, description = "Revoked"),
        (status = 401, description = "Not signed in", body = UnauthenticatedBody),
        (status = 403, description = "Admins only", body = ErrorBody),
        (status = 404, description = "No such key", body = ErrorBody),
    )
)]
pub async fn revoke_api_key(
    State(state): State<AppState>,
    access: Access,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    access.require(Action::ManageKeys)?;
    state
        .store()
        .revoke_api_key(&id, &hazel_cms_core::time::now())
        .await
        .map_err(|e| match e {
            hazel_cms_store::StoreError::NotFound => ApiError::not_found("no such API key"),
            other => other.into(),
        })?;
    state.audit(&access.id, "api_key.revoke", None, Some(&id), None).await;
    Ok(StatusCode::NO_CONTENT)
}

/// The audit log, newest first.
#[utoipa::path(
    get,
    path = "/admin/api/audit",
    operation_id = "listAudit",
    tags = ["Access"],
    params(
        ("limit" = Option<u32>, Query, minimum = 1, maximum = 100),
        ("before" = Option<String>, Query, description = "The `next` value of the previous page", pattern = "^[0-9]{1,18}$"),
    ),
    responses(
        (status = 200, description = "Audit entries", body = AuditList),
        (status = 400, description = "Bad query", body = ErrorBody),
        (status = 401, description = "Not signed in", body = UnauthenticatedBody),
        (status = 403, description = "Admins only", body = ErrorBody),
    )
)]
pub async fn list_audit(
    State(state): State<AppState>,
    access: Access,
    RawQuery(query): RawQuery,
) -> Result<Json<AuditList>, ApiError> {
    access.require(Action::ReadAudit)?;
    let pairs: Vec<(String, String)> = serde_urlencoded::from_str(query.as_deref().unwrap_or(""))
        .map_err(|_| ApiError::bad_request("malformed query string"))?;
    let mut limit = 50;
    let mut before = None;
    for (k, v) in pairs {
        match k.as_str() {
            "limit" => {
                limit = v
                    .parse::<u32>()
                    .ok()
                    .filter(|n| (1..=100).contains(n))
                    .ok_or_else(|| ApiError::bad_request("`limit` must be 1 to 100"))?
            }
            "before" => {
                before = Some(
                    v.parse::<i64>()
                        .ok()
                        .filter(|n| *n >= 0)
                        .ok_or_else(|| ApiError::bad_request("bad `before`"))?,
                )
            }
            _ => {}
        }
    }
    let rows = state.store().list_audit(before, limit + 1).await?;
    let more = rows.len() > limit as usize;
    let items: Vec<AuditEntryBody> = rows
        .into_iter()
        .take(limit as usize)
        .map(|e: AuditEntry| AuditEntryBody {
            seq: e.seq,
            at: e.at,
            actor: e.actor,
            action: e.action,
            collection: e.collection,
            target_id: e.target_id,
            detail: e.detail,
        })
        .collect();
    let next = if more {
        items.last().map(|e| e.seq.to_string())
    } else {
        None
    };
    Ok(Json(AuditList { items, next }))
}
