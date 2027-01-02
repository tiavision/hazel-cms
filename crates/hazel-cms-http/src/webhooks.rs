//! Webhooks: admin endpoints, the signing secret's encryption, and the background delivery.
//!
//! A webhook hears content events (by collection and op). [`run_webhooks`] turns new events
//! from the event log into deliveries, stored in the database before they are sent, and POSTs
//! them with an HMAC-SHA256 signature. A failed delivery is tried again with growing delays, 5
//! attempts in all. Each webhook remembers the newest event it has looked at, so nothing is
//! lost or sent twice across restarts.

use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, RawQuery, State};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Nonce};
use futures_util::StreamExt;
use hazel_cms_core::FieldError;
use hazel_cms_store::{ContentEvent, DeliveryAttempt, DeliveryStatus, Store, StoreError, Webhook, WebhookDelivery};
use hmac::{Hmac, Mac};
use http::{HeaderMap, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::Sha256;
use tokio_util::sync::CancellationToken;
use utoipa::ToSchema;

use crate::auth::{Access, Action, keys};
use crate::body::json_body;
use crate::error::ApiError;
use crate::state::AppState;

/// Attempts per delivery before it is marked failed.
pub const MAX_ATTEMPTS: i64 = 5;
/// The wait before attempts 2 to 5.
const BACKOFF: [i64; 4] = [10, 60, 5 * 60, 25 * 60];
/// How long one POST may take.
const TIMEOUT: Duration = Duration::from_secs(10);
/// Events per delivery at most.
const EVENTS_PER_DELIVERY: u32 = 100;
/// Deliveries sent at the same time.
const PARALLEL: usize = 4;
/// The ops a webhook can hear.
pub const OPS: [&str; 8] = [
    "create",
    "update",
    "move",
    "publish",
    "unpublish",
    "delete",
    "model",
    COMMENT,
];
/// A new comment. Only a webhook that names it hears of those, as they are for the people behind the site.
const COMMENT: &str = "comment";
/// What a new webhook hears when the request does not say: what a static site rebuilds on.
const DEFAULT_OPS: [&str; 4] = ["publish", "unpublish", "delete", "model"];

// --- The signing secret, encrypted at rest ---

/// The 32-byte key that encrypts webhook secrets in the database. Keep it outside the
/// database (a file or an environment variable), so a copy of the database alone does not
/// reveal the secrets.
#[derive(Clone)]
pub struct SecretKey([u8; 32]);

impl SecretKey {
    pub fn new(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// A new random key.
    pub fn generate() -> Self {
        let mut b = [0u8; 32];
        getrandom::fill(&mut b).expect("the OS random source works");
        Self(b)
    }

    /// Parses the base64 form (standard alphabet, padding optional).
    pub fn from_base64(text: &str) -> Result<Self, String> {
        let text = text.trim();
        let bytes = STANDARD
            .decode(text)
            .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(text))
            .map_err(|_| "the secret key is not base64".to_string())?;
        let arr: [u8; 32] = bytes
            .try_into()
            .map_err(|_| "the secret key must be 32 bytes (44 characters of base64)".to_string())?;
        Ok(Self(arr))
    }

    pub fn to_base64(&self) -> String {
        STANDARD.encode(self.0)
    }

    fn cipher(&self) -> ChaCha20Poly1305 {
        ChaCha20Poly1305::new((&self.0).into())
    }

    /// `v1:<base64 of nonce and ciphertext>`.
    pub(crate) fn seal(&self, plain: &str) -> String {
        let mut nonce = [0u8; 12];
        getrandom::fill(&mut nonce).expect("the OS random source works");
        let sealed = self
            .cipher()
            .encrypt(&Nonce::from(nonce), plain.as_bytes())
            .expect("encryption of a short secret does not fail");
        let mut out = nonce.to_vec();
        out.extend_from_slice(&sealed);
        format!("v1:{}", STANDARD.encode(out))
    }

    pub(crate) fn open(&self, sealed: &str) -> Option<String> {
        let bytes = STANDARD.decode(sealed.strip_prefix("v1:")?).ok()?;
        if bytes.len() < 12 {
            return None;
        }
        let (nonce, ct) = bytes.split_at(12);
        let nonce = Nonce::from(<[u8; 12]>::try_from(nonce).ok()?);
        let plain = self.cipher().decrypt(&nonce, ct).ok()?;
        String::from_utf8(plain).ok()
    }
}

impl std::fmt::Debug for SecretKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SecretKey(..)")
    }
}

/// `sha256=<hex of HMAC-SHA256(secret, body)>`, the value of `X-CMS-Signature`.
pub fn signature(secret: &str, body: &[u8]) -> String {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(secret.as_bytes()).expect("HMAC takes any key length");
    mac.update(body);
    let hex: String = mac.finalize().into_bytes().iter().map(|b| format!("{b:02x}")).collect();
    format!("sha256={hex}")
}

fn new_secret() -> String {
    format!("whsec_{}", keys::random_token(32))
}

// --- API bodies ---

/// A webhook. Its secret is never shown again after it is created or rotated.
#[derive(Debug, Serialize, ToSchema)]
pub struct WebhookBody {
    pub id: String,
    pub name: String,
    pub url: String,
    /// Collections it hears; empty for all.
    pub collections: Vec<String>,
    /// Ops it hears; empty for all but `comment`.
    pub ops: Vec<String>,
    /// Whether it also hears changes the public site does not see (drafts). When false, only
    /// `publish`, `unpublish`, the deletion of published entries and changes to public content
    /// types reach it.
    pub drafts: bool,
    /// A paused webhook queues nothing; deliveries already queued wait until it is active.
    pub active: bool,
    pub created_by: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct WebhookList {
    pub items: Vec<WebhookBody>,
}

/// A new webhook. Left out: all collections, ops `publish`, `unpublish`, `delete` and `model`, no
/// drafts, active.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct WebhookCreate {
    #[schema(min_length = 1, max_length = 100)]
    pub name: String,
    /// An `http` or `https` URL.
    #[schema(min_length = 1, max_length = 2000)]
    pub url: String,
    #[serde(default)]
    pub collections: Vec<String>,
    pub ops: Option<Vec<String>>,
    #[serde(default)]
    pub drafts: bool,
    pub active: Option<bool>,
}

/// A change to a webhook. Fields left out stay as they are.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct WebhookUpdate {
    #[schema(min_length = 1, max_length = 100)]
    pub name: Option<String>,
    #[schema(min_length = 1, max_length = 2000)]
    pub url: Option<String>,
    pub collections: Option<Vec<String>>,
    pub ops: Option<Vec<String>>,
    pub drafts: Option<bool>,
    pub active: Option<bool>,
}

/// A webhook with its signing secret, which is shown only here.
#[derive(Debug, Serialize, ToSchema)]
pub struct WebhookCreated {
    /// Verify `X-CMS-Signature` with it: `sha256=` and the hex HMAC-SHA256 of the raw body.
    pub secret: String,
    pub webhook: WebhookBody,
}

/// One POST to a webhook, with its retries.
#[derive(Debug, Serialize, ToSchema)]
pub struct DeliveryBody {
    pub id: String,
    pub webhook_id: String,
    /// `pending` (waiting for its next attempt), `delivered` (answered with 2xx) or `failed`
    /// (5 attempts without success).
    #[schema(pattern = "^(pending|delivered|failed)$")]
    pub status: String,
    pub attempts: i64,
    pub event_count: i64,
    #[schema(nullable)]
    pub next_attempt_at: Option<String>,
    #[schema(nullable)]
    pub last_attempt_at: Option<String>,
    /// The HTTP status of the last answer.
    #[schema(nullable)]
    pub response_status: Option<i64>,
    /// Why the last attempt failed.
    #[schema(nullable)]
    pub error: Option<String>,
    pub created_at: String,
    /// The body that is sent.
    #[schema(value_type = Object)]
    pub payload: Value,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct DeliveryList {
    pub items: Vec<DeliveryBody>,
    /// Pass as `cursor` for older deliveries; null on the last page.
    #[schema(nullable)]
    pub next: Option<String>,
}

/// The JSON body a webhook receives.
#[derive(Debug, Serialize, ToSchema)]
pub struct WebhookPayload {
    /// The webhook's id.
    pub webhook: String,
    /// The delivery's id, also in `X-CMS-Delivery`. Retries keep it, so a receiver can skip a
    /// delivery it has seen.
    pub delivery: String,
    /// True for a test sent from the admin; it has no events.
    pub test: bool,
    pub created_at: String,
    /// The changes, oldest first. Several changes made close together arrive together.
    pub events: Vec<WebhookEvent>,
}

/// One change, as a webhook receives it.
#[derive(Debug, Serialize, ToSchema)]
pub struct WebhookEvent {
    /// 0 for `comment`.
    pub seq: i64,
    pub at: String,
    /// `comment` says that someone commented on the entry; `drafts` does not matter for it. `model` says that the content type `collection` itself was created, changed or deleted: what
    /// is read from it may look different, and both OpenAPI specs are new.
    #[schema(pattern = "^(create|update|move|publish|unpublish|delete|model|comment)$")]
    pub op: String,
    pub collection: String,
    /// The entry's id; empty for `model`.
    pub id: String,
    pub rev: Option<i64>,
    /// Trees: the path after the change.
    pub path: Option<String>,
    /// Trees: the path before, when the change moved the page.
    pub old_path: Option<String>,
    /// Whether the change is visible on the public site.
    pub public: bool,
    /// The language of the changed version, for localized models; null otherwise.
    #[schema(nullable)]
    pub locale: Option<String>,
    pub by: String,
    /// Ids of other entries whose rendered output changed too (see the event streams), `"all"`,
    /// or null.
    #[schema(schema_with = crate::events::affected_schema)]
    pub affected: Option<hazel_cms_store::Affected>,
    /// Trees with page types: the page's type. Left out otherwise.
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub page_type: Option<String>,
    /// Only for `comment`: the thread it is in, and the comment itself. Left out otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
}

fn webhook_body(w: Webhook) -> WebhookBody {
    WebhookBody {
        id: w.id,
        name: w.name,
        url: w.url,
        collections: w.collections,
        ops: w.ops,
        drafts: w.drafts,
        active: w.active,
        created_by: w.created_by,
        created_at: w.created_at,
        updated_at: w.updated_at,
    }
}

fn delivery_body(d: WebhookDelivery) -> DeliveryBody {
    DeliveryBody {
        payload: serde_json::from_str(&d.payload).unwrap_or(Value::Null),
        id: d.id,
        webhook_id: d.webhook_id,
        status: d.status.as_str().to_owned(),
        attempts: d.attempts,
        event_count: d.event_count,
        next_attempt_at: d.next_attempt_at,
        last_attempt_at: d.last_attempt_at,
        response_status: d.response_status,
        error: d.error,
        created_at: d.created_at,
    }
}

fn parse_body<T: serde::de::DeserializeOwned>(headers: &HeaderMap, bytes: &Bytes) -> Result<T, ApiError> {
    let v = json_body(headers, bytes)?;
    serde_json::from_value(v).map_err(|e| ApiError::field("", e.to_string()))
}

fn secret_key(state: &AppState) -> Result<&SecretKey, ApiError> {
    state.secret_key().ok_or_else(|| {
        ApiError::unavailable(
            "webhooks_unavailable",
            "webhooks need a secret key to protect their signing secrets; set `secret_key` in the CMS config",
        )
    })
}

fn not_found(e: StoreError) -> ApiError {
    match e {
        StoreError::NotFound => ApiError::not_found("no such webhook"),
        other => other.into(),
    }
}

/// Checks the fields a create or update sets.
fn check_fields(
    state: &AppState,
    name: Option<&str>,
    url: Option<&str>,
    collections: Option<&[String]>,
    ops: Option<&[String]>,
) -> Result<(), ApiError> {
    let mut errors = Vec::new();
    if let Some(name) = name
        && (name.trim().is_empty() || name.chars().count() > 100)
    {
        errors.push(FieldError::new("/name", "give a name of 1 to 100 characters").with_code("name"));
    }
    if let Some(url) = url {
        let ok = url.len() <= 2000
            && reqwest::Url::parse(url).is_ok_and(|u| matches!(u.scheme(), "http" | "https") && u.host().is_some());
        if !ok {
            errors.push(FieldError::new("/url", "give an http or https URL").with_code("url"));
        } else if refused_host(url) {
            errors.push(FieldError::new("/url", REFUSED));
        }
    }
    for (i, c) in collections.unwrap_or_default().iter().enumerate() {
        let problem = match state.models().get(c) {
            None => format!("there is no model `{c}`"),
            Some(m) if m.is_scoped() => format!("`{c}` is kept in people's spaces; webhooks never hear about it"),
            Some(_) => continue,
        };
        errors.push(FieldError::new(format!("/collections/{i}"), problem));
    }
    for (i, op) in ops.unwrap_or_default().iter().enumerate() {
        if !OPS.contains(&op.as_str()) {
            errors.push(FieldError::new(
                format!("/ops/{i}"),
                format!("unknown op `{op}`; use {}", OPS.join(", ")),
            ));
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(ApiError::validation(errors))
    }
}

fn dedup(mut list: Vec<String>) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    list.retain(|s| seen.insert(s.clone()));
    list
}

// --- Admin endpoints ---

/// All webhooks.
#[utoipa::path(
    get,
    path = "/admin/api/webhooks",
    operation_id = "listWebhooks",
    tags = ["Webhooks"],
    responses(
        (status = 200, description = "Webhooks", body = WebhookList),
        (status = 401, description = "Not signed in", body = crate::error::UnauthenticatedBody),
        (status = 403, description = "Admins only", body = crate::error::ErrorBody),
    )
)]
pub async fn list_webhooks(State(state): State<AppState>, access: Access) -> Result<Json<WebhookList>, ApiError> {
    access.require(Action::ManageWebhooks)?;
    let items = state
        .store()
        .list_webhooks()
        .await?
        .into_iter()
        .map(webhook_body)
        .collect();
    Ok(Json(WebhookList { items }))
}

/// Create a webhook. Its signing secret is in this response only.
///
/// It hears changes from now on, not earlier ones.
#[utoipa::path(
    post,
    path = "/admin/api/webhooks",
    operation_id = "createWebhook",
    tags = ["Webhooks"],
    request_body = WebhookCreate,
    responses(
        (status = 201, description = "Created", body = WebhookCreated),
        (status = 400, description = "Malformed request", body = crate::error::ErrorBody),
        (status = 401, description = "Not signed in", body = crate::error::UnauthenticatedBody),
        (status = 403, description = "Admins only", body = crate::error::ErrorBody),
        (status = 415, description = "Not JSON", body = crate::error::ErrorBody),
        (status = 422, description = "Invalid body", body = crate::error::ValidationErrorBody),
        (status = 503, description = "No secret key is configured", body = crate::error::ErrorBody),
    )
)]
pub async fn create_webhook(
    State(state): State<AppState>,
    access: Access,
    headers: HeaderMap,
    bytes: Bytes,
) -> Result<Response, ApiError> {
    access.require(Action::ManageWebhooks)?;
    let body: WebhookCreate = parse_body(&headers, &bytes)?;
    let ops = body
        .ops
        .unwrap_or_else(|| DEFAULT_OPS.iter().map(|s| s.to_string()).collect());
    check_fields(
        &state,
        Some(&body.name),
        Some(&body.url),
        Some(&body.collections),
        Some(&ops),
    )?;
    let key = secret_key(&state)?;
    let secret = new_secret();
    let now = hazel_cms_core::time::now();
    let webhook = Webhook {
        id: hazel_cms_core::entry::new_id(),
        name: body.name.trim().to_owned(),
        url: body.url,
        secret: key.seal(&secret),
        collections: dedup(body.collections),
        ops: dedup(ops),
        drafts: body.drafts,
        active: body.active.unwrap_or(true),
        last_seq: state.store().event_bounds().await?.map_or(0, |(_, max)| max),
        created_by: access.id.clone(),
        created_at: now.clone(),
        updated_at: now,
    };
    state.store().create_webhook(webhook.clone()).await?;
    state
        .audit(
            &access.id,
            "webhook.create",
            None,
            Some(&webhook.id),
            Some(json!({ "url": webhook.url, "collections": webhook.collections, "ops": webhook.ops })),
        )
        .await;
    Ok((
        StatusCode::CREATED,
        Json(WebhookCreated {
            secret,
            webhook: webhook_body(webhook),
        }),
    )
        .into_response())
}

/// One webhook.
#[utoipa::path(
    get,
    path = "/admin/api/webhooks/{id}",
    operation_id = "getWebhook",
    tags = ["Webhooks"],
    params(("id" = String, Path)),
    responses(
        (status = 200, description = "The webhook", body = WebhookBody),
        (status = 401, description = "Not signed in", body = crate::error::UnauthenticatedBody),
        (status = 403, description = "Admins only", body = crate::error::ErrorBody),
        (status = 404, description = "No such webhook", body = crate::error::ErrorBody),
    )
)]
pub async fn get_webhook(
    State(state): State<AppState>,
    access: Access,
    Path(id): Path<String>,
) -> Result<Json<WebhookBody>, ApiError> {
    access.require(Action::ManageWebhooks)?;
    let w = state
        .store()
        .get_webhook(&id)
        .await?
        .ok_or_else(|| ApiError::not_found("no such webhook"))?;
    Ok(Json(webhook_body(w)))
}

/// Change a webhook. A paused webhook that is turned on again hears changes from then on.
#[utoipa::path(
    patch,
    path = "/admin/api/webhooks/{id}",
    operation_id = "updateWebhook",
    tags = ["Webhooks"],
    params(("id" = String, Path)),
    request_body = WebhookUpdate,
    responses(
        (status = 200, description = "The webhook", body = WebhookBody),
        (status = 400, description = "Malformed request", body = crate::error::ErrorBody),
        (status = 401, description = "Not signed in", body = crate::error::UnauthenticatedBody),
        (status = 403, description = "Admins only", body = crate::error::ErrorBody),
        (status = 404, description = "No such webhook", body = crate::error::ErrorBody),
        (status = 415, description = "Not JSON", body = crate::error::ErrorBody),
        (status = 422, description = "Invalid body", body = crate::error::ValidationErrorBody),
    )
)]
pub async fn update_webhook(
    State(state): State<AppState>,
    access: Access,
    Path(id): Path<String>,
    headers: HeaderMap,
    bytes: Bytes,
) -> Result<Json<WebhookBody>, ApiError> {
    access.require(Action::ManageWebhooks)?;
    let body: WebhookUpdate = parse_body(&headers, &bytes)?;
    check_fields(
        &state,
        body.name.as_deref(),
        body.url.as_deref(),
        body.collections.as_deref(),
        body.ops.as_deref(),
    )?;
    let mut w = state
        .store()
        .get_webhook(&id)
        .await?
        .ok_or_else(|| ApiError::not_found("no such webhook"))?;
    if let Some(name) = body.name {
        w.name = name.trim().to_owned();
    }
    if let Some(url) = body.url {
        w.url = url;
    }
    if let Some(c) = body.collections {
        w.collections = dedup(c);
    }
    if let Some(ops) = body.ops {
        w.ops = dedup(ops);
    }
    if let Some(d) = body.drafts {
        w.drafts = d;
    }
    if let Some(active) = body.active {
        if active && !w.active {
            // Resume from now: a paused webhook does not catch up on what it missed.
            w.last_seq = state.store().event_bounds().await?.map_or(0, |(_, max)| max);
        }
        w.active = active;
    }
    w.updated_at = hazel_cms_core::time::now();
    let w = state.store().update_webhook(w).await.map_err(not_found)?;
    state
        .audit(
            &access.id,
            "webhook.update",
            None,
            Some(&w.id),
            Some(json!({ "url": w.url, "collections": w.collections, "ops": w.ops, "drafts": w.drafts, "active": w.active })),
        )
        .await;
    state.wake_webhooks();
    Ok(Json(webhook_body(w)))
}

/// Delete a webhook and its delivery log. Queued deliveries are dropped.
#[utoipa::path(
    delete,
    path = "/admin/api/webhooks/{id}",
    operation_id = "deleteWebhook",
    tags = ["Webhooks"],
    params(("id" = String, Path)),
    responses(
        (status = 204, description = "Deleted"),
        (status = 401, description = "Not signed in", body = crate::error::UnauthenticatedBody),
        (status = 403, description = "Admins only", body = crate::error::ErrorBody),
        (status = 404, description = "No such webhook", body = crate::error::ErrorBody),
    )
)]
pub async fn delete_webhook(
    State(state): State<AppState>,
    access: Access,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    access.require(Action::ManageWebhooks)?;
    state.store().delete_webhook(&id).await.map_err(not_found)?;
    state.audit(&access.id, "webhook.delete", None, Some(&id), None).await;
    Ok(StatusCode::NO_CONTENT)
}

/// Replace the signing secret. The old one stops working at once; the new one is in this
/// response only.
#[utoipa::path(
    post,
    path = "/admin/api/webhooks/{id}/secret",
    operation_id = "rotateWebhookSecret",
    tags = ["Webhooks"],
    params(("id" = String, Path)),
    responses(
        (status = 200, description = "The new secret", body = WebhookCreated),
        (status = 401, description = "Not signed in", body = crate::error::UnauthenticatedBody),
        (status = 403, description = "Admins only", body = crate::error::ErrorBody),
        (status = 404, description = "No such webhook", body = crate::error::ErrorBody),
        (status = 503, description = "No secret key is configured", body = crate::error::ErrorBody),
    )
)]
pub async fn rotate_secret(
    State(state): State<AppState>,
    access: Access,
    Path(id): Path<String>,
) -> Result<Json<WebhookCreated>, ApiError> {
    access.require(Action::ManageWebhooks)?;
    let key = secret_key(&state)?;
    let mut w = state
        .store()
        .get_webhook(&id)
        .await?
        .ok_or_else(|| ApiError::not_found("no such webhook"))?;
    let secret = new_secret();
    w.secret = key.seal(&secret);
    w.updated_at = hazel_cms_core::time::now();
    let w = state.store().update_webhook(w).await.map_err(not_found)?;
    state
        .audit(&access.id, "webhook.rotate_secret", None, Some(&id), None)
        .await;
    Ok(Json(WebhookCreated {
        secret,
        webhook: webhook_body(w),
    }))
}

/// A webhook's deliveries, newest first.
#[utoipa::path(
    get,
    path = "/admin/api/webhooks/{id}/deliveries",
    operation_id = "listWebhookDeliveries",
    tags = ["Webhooks"],
    params(
        ("id" = String, Path),
        ("limit" = Option<u32>, Query, minimum = 1, maximum = 100),
        ("cursor" = Option<String>, Query, description = "The `next` value of the previous page", pattern = "^[0-9A-Z]{26}$"),
        ("direction" = Option<String>, Query, description = "Sent by the admin UI's pager; lists only go forward, by `cursor`.", pattern = "^(first|next)$"),
    ),
    responses(
        (status = 200, description = "Deliveries", body = DeliveryList),
        (status = 400, description = "Bad query", body = crate::error::ErrorBody),
        (status = 401, description = "Not signed in", body = crate::error::UnauthenticatedBody),
        (status = 403, description = "Admins only", body = crate::error::ErrorBody),
        (status = 404, description = "No such webhook", body = crate::error::ErrorBody),
    )
)]
pub async fn list_deliveries(
    State(state): State<AppState>,
    access: Access,
    Path(id): Path<String>,
    RawQuery(query): RawQuery,
) -> Result<Json<DeliveryList>, ApiError> {
    access.require(Action::ManageWebhooks)?;
    let pairs: Vec<(String, String)> = serde_urlencoded::from_str(query.as_deref().unwrap_or(""))
        .map_err(|_| ApiError::bad_request("malformed query string"))?;
    let mut limit = 20u32;
    let mut cursor = None;
    for (k, v) in pairs {
        match k.as_str() {
            "limit" => {
                limit = v
                    .parse()
                    .ok()
                    .filter(|n| (1..=100).contains(n))
                    .ok_or_else(|| ApiError::bad_request("`limit` is 1 to 100"))?;
            }
            "cursor" => {
                if v.len() != 26 || !v.chars().all(|c| c.is_ascii_digit() || c.is_ascii_uppercase()) {
                    return Err(ApiError::bad_request("`cursor` is not valid"));
                }
                cursor = Some(v);
            }
            "direction" if v == "first" || v == "next" => {}
            "direction" => return Err(ApiError::bad_request("`direction` is first or next")),
            _ => return Err(ApiError::bad_request(format!("unknown query parameter `{k}`"))),
        }
    }
    if state.store().get_webhook(&id).await?.is_none() {
        return Err(ApiError::not_found("no such webhook"));
    }
    let mut rows = state
        .store()
        .list_webhook_deliveries(&id, cursor.as_deref(), limit + 1)
        .await?;
    let next = (rows.len() > limit as usize).then(|| {
        rows.truncate(limit as usize);
        rows.last().map(|d| d.id.clone())
    });
    Ok(Json(DeliveryList {
        items: rows.into_iter().map(delivery_body).collect(),
        next: next.flatten(),
    }))
}

/// Send a test delivery (`"test": true`, no events) now.
#[utoipa::path(
    post,
    path = "/admin/api/webhooks/{id}/test",
    operation_id = "testWebhook",
    tags = ["Webhooks"],
    params(("id" = String, Path)),
    responses(
        (status = 202, description = "Queued; it is sent within moments", body = DeliveryBody),
        (status = 401, description = "Not signed in", body = crate::error::UnauthenticatedBody),
        (status = 403, description = "Admins only", body = crate::error::ErrorBody),
        (status = 404, description = "No such webhook", body = crate::error::ErrorBody),
    )
)]
pub async fn test_webhook(
    State(state): State<AppState>,
    access: Access,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    access.require(Action::ManageWebhooks)?;
    let w = state
        .store()
        .get_webhook(&id)
        .await?
        .ok_or_else(|| ApiError::not_found("no such webhook"))?;
    let delivery = new_delivery(&w.id, vec![], true);
    state.store().add_webhook_delivery(delivery.clone()).await?;
    state.wake_webhooks();
    Ok((StatusCode::ACCEPTED, Json(delivery_body(delivery))).into_response())
}

/// Send a delivery again, from its first attempt.
#[utoipa::path(
    post,
    path = "/admin/api/webhooks/{id}/deliveries/{delivery}/retry",
    operation_id = "retryWebhookDelivery",
    tags = ["Webhooks"],
    params(("id" = String, Path), ("delivery" = String, Path)),
    responses(
        (status = 202, description = "Queued again", body = DeliveryBody),
        (status = 401, description = "Not signed in", body = crate::error::UnauthenticatedBody),
        (status = 403, description = "Admins only", body = crate::error::ErrorBody),
        (status = 404, description = "No such delivery", body = crate::error::ErrorBody),
    )
)]
pub async fn retry_delivery(
    State(state): State<AppState>,
    access: Access,
    Path((id, delivery)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    access.require(Action::ManageWebhooks)?;
    let missing = || ApiError::not_found("no such delivery");
    let d = state
        .store()
        .get_webhook_delivery(&delivery)
        .await?
        .ok_or_else(missing)?;
    if d.webhook_id != id {
        return Err(missing());
    }
    let d = state
        .store()
        .retry_webhook_delivery(&delivery, &hazel_cms_core::time::now())
        .await?;
    state.wake_webhooks();
    Ok((StatusCode::ACCEPTED, Json(delivery_body(d))).into_response())
}

// --- Delivery ---

fn new_delivery(webhook_id: &str, events: Vec<WebhookEvent>, test: bool) -> WebhookDelivery {
    let id = hazel_cms_core::entry::new_id();
    let now = hazel_cms_core::time::now();
    let event_count = events.len() as i64;
    let payload = WebhookPayload {
        webhook: webhook_id.to_owned(),
        delivery: id.clone(),
        test,
        created_at: now.clone(),
        events,
    };
    WebhookDelivery {
        id,
        webhook_id: webhook_id.to_owned(),
        payload: serde_json::to_string(&payload).expect("payload serializes"),
        event_count,
        status: DeliveryStatus::Pending,
        attempts: 0,
        next_attempt_at: Some(now.clone()),
        last_attempt_at: None,
        response_status: None,
        error: None,
        created_at: now,
    }
}

/// Queues a delivery for each webhook that hears of comments on `collection`. The text is not in it.
pub(crate) async fn comments_added(state: &AppState, collection: &str, comments: &[&hazel_cms_store::Comment]) {
    let queue = async {
        let mut any = false;
        for w in state.store().list_webhooks().await? {
            let here = w.collections.is_empty() || w.collections.iter().any(|n| n == collection);
            if !w.active || !here || !w.ops.iter().any(|o| o == COMMENT) {
                continue;
            }
            let event = |c: &&hazel_cms_store::Comment| WebhookEvent {
                seq: 0,
                at: c.created_at.clone(),
                op: COMMENT.to_owned(),
                collection: collection.to_owned(),
                id: c.entry_id.clone(),
                rev: None,
                path: None,
                old_path: None,
                public: false,
                locale: Some(c.locale.clone()).filter(|l| !l.is_empty()),
                by: c.created_by.clone(),
                affected: None,
                page_type: None,
                thread: Some(c.thread_id.clone()),
                comment: Some(c.id.clone()),
            };
            let delivery = new_delivery(&w.id, comments.iter().map(event).collect(), false);
            state.store().add_webhook_delivery(delivery).await?;
            any = true;
        }
        Ok::<_, StoreError>(any)
    };
    match queue.await {
        Ok(true) => state.wake_webhooks(),
        Ok(false) => {}
        // The comment is there; only the webhook does not hear of it.
        Err(e) => tracing::warn!(error = %e, "could not queue a webhook delivery for a comment"),
    }
}

/// What [`queue_webhook_events`] did.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Queued {
    /// Deliveries queued.
    pub deliveries: usize,
    /// When some events wait for the debounce window to pass: how long until the next look.
    pub wait: Option<Duration>,
}

/// Turns the events each active webhook has not looked at yet into queued deliveries.
///
/// Events closer together than `debounce` go out as one delivery: the newest event a webhook
/// wants must be `debounce` old before its delivery is queued. A steady stream of changes
/// still sends at least every ten windows, and a full batch goes out at once.
pub async fn queue_webhook_events(store: &dyn Store, debounce: Duration) -> Result<Queued, StoreError> {
    let mut out = Queued::default();
    let age = |at: &str| hazel_cms_core::time::age(at).unwrap_or(Duration::MAX);
    for w in store.list_webhooks().await? {
        if !w.active {
            continue;
        }
        let mut last = w.last_seq;
        loop {
            let batch = store.events_after(last, EVENTS_PER_DELIVERY).await?;
            let Some(end) = batch.last().map(|e| e.seq) else {
                break;
            };
            let wanted: Vec<&ContentEvent> = batch.iter().filter(|e| w.wants(e)).collect();
            let full = batch.len() >= EVENTS_PER_DELIVERY as usize;
            if !full
                && !debounce.is_zero()
                && let (Some(first), Some(newest)) = (wanted.first(), wanted.last())
            {
                let quiet = age(&newest.at);
                let waited = age(&first.at);
                let longest = debounce.saturating_mul(10);
                if quiet < debounce && waited < longest {
                    let next = (debounce - quiet).min(longest - waited);
                    out.wait = Some(out.wait.map_or(next, |w| w.min(next)));
                    break;
                }
            }
            let events: Vec<WebhookEvent> = wanted
                .into_iter()
                .map(|e| WebhookEvent {
                    seq: e.seq,
                    at: e.at.clone(),
                    op: e.op.clone(),
                    collection: e.collection.clone(),
                    id: e.entry_id.clone(),
                    rev: e.rev,
                    path: e.path.clone(),
                    old_path: e.old_path.clone(),
                    public: e.public,
                    locale: e.locale.clone(),
                    by: e.by.clone(),
                    affected: e.affected.clone(),
                    page_type: e.page_type.clone(),
                    thread: None,
                    comment: None,
                })
                .collect();
            let delivery = (!events.is_empty()).then(|| new_delivery(&w.id, events, false));
            out.deliveries += usize::from(delivery.is_some());
            match store.queue_webhook_events(&w.id, end, delivery).await {
                Ok(()) => {}
                // Deleted meanwhile.
                Err(StoreError::NotFound) => break,
                Err(e) => return Err(e),
            }
            last = end;
        }
    }
    Ok(out)
}

/// The wait before the attempt after `attempts` failed ones; `None` when they are used up.
pub fn backoff(attempts: i64) -> Option<Duration> {
    if attempts >= MAX_ATTEMPTS {
        return None;
    }
    let i = usize::try_from(attempts - 1).unwrap_or(0).min(BACKOFF.len() - 1);
    Some(Duration::from_secs(BACKOFF[i] as u64))
}

const REFUSED: &str = "webhooks are not sent to link-local addresses";

/// Addresses no webhook receiver has: link-local ones, where cloud machines find their metadata
/// service and its credentials. Other private networks are fine, a receiver may well be there.
fn refused_ip(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v4) => v4.is_link_local(),
        // fd00:ec2::254 is the metadata service of AWS on IPv6.
        IpAddr::V6(v6) => v6.is_unicast_link_local() || v6 == Ipv6Addr::new(0xfd00, 0xec2, 0, 0, 0, 0, 0, 0x254),
    }
}

/// Whether a URL names such an address itself; names are checked by [`Resolver`].
fn refused_host(url: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(url) else {
        return false;
    };
    let host = url.host_str().unwrap_or("");
    host.trim_matches(['[', ']']).parse().is_ok_and(refused_ip)
}

/// Looks names up as usual, without the addresses [`refused_ip`] names.
struct Resolver;

impl reqwest::dns::Resolve for Resolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        Box::pin(async move {
            let all = tokio::net::lookup_host((name.as_str(), 0)).await?;
            let ok: Vec<SocketAddr> = all.filter(|a| !refused_ip(a.ip())).collect();
            if ok.is_empty() {
                return Err(REFUSED.into());
            }
            Ok(Box::new(ok.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

/// The HTTP client webhooks are sent with: no redirects, a 10 second timeout, and no link-local
/// addresses.
///
/// # Panics
///
/// Without any certificates on the system to check secure connections with.
pub fn http_client() -> reqwest::Client {
    build_client().expect("the HTTP client builds")
}

/// Why there is no HTTP client: nearly always, the system has no certificates.
pub(crate) fn no_client(e: &reqwest::Error) -> String {
    let why = std::error::Error::source(e).map_or_else(|| e.to_string(), ToString::to_string);
    format!("no secure connections can be made ({why}); is the package ca-certificates installed?")
}

fn build_client() -> reqwest::Result<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(TIMEOUT)
        .connect_timeout(TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .dns_resolver(Arc::new(Resolver))
        .user_agent(concat!("hazel-cms/", env!("CARGO_PKG_VERSION")))
        .build()
}

async fn attempt(state: &AppState, client: &reqwest::Client, d: WebhookDelivery) {
    let store = state.store();
    let Ok(Some(w)) = store.get_webhook(&d.webhook_id).await else {
        return;
    };
    let result: Result<i64, (Option<i64>, String)> = async {
        let key = state
            .secret_key()
            .ok_or((None, "no secret key is configured".to_string()))?;
        let secret = key.open(&w.secret).ok_or((
            None,
            "the signing secret cannot be read with this secret key; rotate it".to_string(),
        ))?;
        if refused_host(&w.url) {
            return Err((None, REFUSED.to_string()));
        }
        let body = d.payload.clone().into_bytes();
        let mut res = client
            .post(&w.url)
            .header(http::header::CONTENT_TYPE, "application/json")
            .header("X-CMS-Delivery", &d.id)
            .header("X-CMS-Webhook", &w.id)
            .header("X-CMS-Signature", signature(&secret, &body))
            .body(body)
            .send()
            .await
            .map_err(|e| (None, describe(&e)))?;
        let status = res.status();
        if status.is_success() {
            return Ok(i64::from(status.as_u16()));
        }
        // The start is enough, however much the receiver sends.
        let mut start = Vec::new();
        while start.len() < 1200
            && let Ok(Some(chunk)) = res.chunk().await
        {
            start.extend_from_slice(&chunk[..chunk.len().min(1200)]);
        }
        let snippet: String = String::from_utf8_lossy(&start).chars().take(300).collect();
        let reason = status.canonical_reason().unwrap_or("");
        let msg = if snippet.trim().is_empty() {
            format!("HTTP {} {reason}", status.as_u16())
        } else {
            format!("HTTP {} {reason}: {}", status.as_u16(), snippet.trim())
        };
        Err((Some(i64::from(status.as_u16())), msg))
    }
    .await;
    let now = hazel_cms_core::time::now();
    let outcome = match result {
        Ok(code) => DeliveryAttempt {
            at: now,
            status: DeliveryStatus::Delivered,
            next_attempt_at: None,
            response_status: Some(code),
            error: None,
        },
        Err((code, error)) => {
            let next = backoff(d.attempts + 1);
            DeliveryAttempt {
                at: now,
                status: if next.is_some() {
                    DeliveryStatus::Pending
                } else {
                    DeliveryStatus::Failed
                },
                next_attempt_at: next.map(|n| hazel_cms_core::time::from_now(n.as_secs() as i64)),
                response_status: code,
                error: Some(error),
            }
        }
    };
    if outcome.status != DeliveryStatus::Delivered {
        tracing::info!(webhook = %w.id, delivery = %d.id, error = ?outcome.error, "webhook delivery failed");
    }
    if let Err(e) = store.record_webhook_attempt(&d.id, outcome).await {
        tracing::warn!(error = %e, "could not record a webhook attempt");
    }
}

fn describe(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        "timed out after 10 seconds".into()
    } else if e.is_connect() {
        "could not connect".into()
    } else {
        // reqwest's own message, without the URL (which may hold credentials).
        let text = e.to_string();
        match e.url() {
            Some(u) => text.replace(u.as_str(), "the URL"),
            None => text,
        }
    }
}

/// Sends every delivery that is due. Returns how many were tried.
pub async fn deliver_due(state: &AppState, client: &reqwest::Client) -> Result<usize, StoreError> {
    let mut tried = 0;
    loop {
        let due = state
            .store()
            .due_webhook_deliveries(&hazel_cms_core::time::now(), 20)
            .await?;
        if due.is_empty() {
            return Ok(tried);
        }
        tried += due.len();
        futures_util::stream::iter(due)
            .for_each_concurrent(PARALLEL, |d| attempt(state, client, d))
            .await;
    }
}

/// Queues and sends webhook deliveries until `shutdown` is cancelled: when content changes,
/// when an admin tests or retries a delivery, and when a retry is due. `hazel_cms::Cms::run`
/// runs it. An attempt cut short by shutdown is made again on the next start.
pub async fn run_webhooks(state: AppState, shutdown: CancellationToken) {
    let client = match build_client() {
        Ok(c) => c,
        Err(e) => {
            tracing::error!("webhooks are not sent: {}", no_client(&e));
            return shutdown.cancelled().await;
        }
    };
    let mut changes = state.store().changes();
    let wake = state.webhook_wake();
    loop {
        let debounced = match queue_webhook_events(state.store().as_ref(), state.webhook_debounce()).await {
            Ok(q) => q.wait,
            Err(e) => {
                tracing::warn!(error = %e, "could not queue webhook deliveries");
                None
            }
        };
        tokio::select! {
            _ = shutdown.cancelled() => return,
            r = deliver_due(&state, &client) => if let Err(e) = r {
                tracing::warn!(error = %e, "could not send webhook deliveries");
            },
        }
        let retry = match state.store().next_webhook_attempt().await {
            Ok(Some(at)) => hazel_cms_core::time::seconds_until(&at).clamp(1, 60) as u64,
            _ => 60,
        };
        let wait = Duration::from_secs(retry).min(debounced.map_or(Duration::MAX, |d| d + Duration::from_millis(5)));
        tokio::select! {
            _ = shutdown.cancelled() => return,
            _ = wake.notified() => {}
            _ = tokio::time::sleep(wait) => {}
            changed = changes.changed() => if changed.is_err() {
                shutdown.cancelled().await;
                return;
            },
        }
    }
}

/// Shared by [`AppState`]: wakes [`run_webhooks`].
pub(crate) type Wake = Arc<tokio::sync::Notify>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_round_trip() {
        let key = SecretKey::generate();
        let sealed = key.seal("whsec_abc");
        assert!(sealed.starts_with("v1:"));
        assert_eq!(key.open(&sealed).as_deref(), Some("whsec_abc"));
        assert_eq!(SecretKey::generate().open(&sealed), None);
        let again = SecretKey::from_base64(&key.to_base64()).unwrap();
        assert_eq!(again.open(&sealed).as_deref(), Some("whsec_abc"));
        assert!(SecretKey::from_base64("c2hvcnQ=").is_err());
    }

    #[test]
    fn signature_matches_a_known_value() {
        // RFC 4231 test case 2.
        assert_eq!(
            signature("Jefe", b"what do ya want for nothing?"),
            "sha256=5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn link_local_receivers_are_refused() {
        for url in [
            "http://169.254.169.254/latest/meta-data",
            "http://2852039166/", // the same address as a number
            "http://[::ffff:169.254.169.254]/",
            "http://[fe80::1]/",
            "http://[fd00:ec2::254]/",
        ] {
            assert!(refused_host(url), "{url}");
        }
        for url in [
            "http://127.0.0.1:9000/",
            "http://10.0.0.5/",
            "http://[::1]/",
            "https://example.com/",
        ] {
            assert!(!refused_host(url), "{url}");
        }
    }

    #[test]
    fn backoff_grows_then_stops() {
        assert_eq!(backoff(1), Some(Duration::from_secs(10)));
        assert_eq!(backoff(4), Some(Duration::from_secs(1500)));
        assert_eq!(backoff(5), None);
    }
}
