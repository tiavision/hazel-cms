//! Scheduled publishing and preview links (M14).
//!
//! A schedule sits on a language version: `publish_at` publishes the draft as it is then,
//! `unpublish_at` takes the published copy down; both run as the user who set them, through the
//! same code as the buttons (events, webhooks, revisions, audit). [`run`] checks every
//! [`CHECK_EVERY`]; [`publish_due`] runs what is due now.
//!
//! A preview token lets the public API serve one version's draft for [`PREVIEW_SECONDS`]
//! (`?preview=<token>` on its single-entry reads). Only the token's SHA-256 is stored.

use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use hazel_cms_core::{Entry, Model};
use hazel_cms_store::{Lookup, PreviewGrant, Schedule, ScheduleOp};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use crate::admin::{collection_api, entry_response, load, load_singleton, singleton_api, store_error};
use crate::auth::{Access, Action};
use crate::body::json_body;
use crate::error::ApiError;
use crate::locales::LocaleParams;
use crate::state::AppState;

/// How long a preview link works.
pub const PREVIEW_SECONDS: i64 = 3600;

/// How often [`run`] looks for due schedules.
pub const CHECK_EVERY: Duration = Duration::from_secs(30);

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduleBody {
    #[serde(default)]
    pub publish_at: Option<String>,
    #[serde(default)]
    pub unpublish_at: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct PreviewBody {
    pub token: String,
    pub url: Option<String>,
    pub expires_at: String,
}

/// A timestamp from a client, in the stored form (UTC, milliseconds).
fn normalize(field: &str, v: Option<String>) -> Result<Option<String>, ApiError> {
    match v {
        None => Ok(None),
        Some(s) => hazel_cms_core::time::parse(&s)
            .map(|t| Some(hazel_cms_core::time::format(t)))
            .ok_or_else(|| {
                ApiError::field(
                    format!("/{field}"),
                    "a date and time with a time zone, such as `2026-12-24T09:00:00Z`",
                )
            }),
    }
}

async fn set_schedule(
    state: &AppState,
    m: &Model,
    e: Entry,
    body: ScheduleBody,
    by: &str,
) -> Result<Response, ApiError> {
    crate::admin::may_be_scheduled(m)?;
    let publish_at = normalize("publish_at", body.publish_at)?;
    let unpublish_at = normalize("unpublish_at", body.unpublish_at)?;
    if let (Some(p), Some(u)) = (&publish_at, &unpublish_at)
        && u <= p
    {
        return Err(ApiError::coded_field(
            "/unpublish_at",
            "too_early",
            "must be after `publish_at`",
        ));
    }
    let e = state
        .store()
        .set_schedule(&Schedule {
            collection: m.key().to_owned(),
            id: e.id.clone(),
            locale: e.locale.clone(),
            publish_at: publish_at.clone(),
            unpublish_at: unpublish_at.clone(),
            by: by.to_owned(),
        })
        .await
        .map_err(|err| store_error(m, err))?;
    state
        .audit(
            by,
            "entry.schedule",
            Some(&m.name),
            Some(&e.id),
            Some(json!({ "locale": e.locale, "publish_at": publish_at, "unpublish_at": unpublish_at })),
        )
        .await;
    entry_response(state, StatusCode::OK, m, &e, None).await
}

fn schedule_body(headers: &HeaderMap, bytes: &Bytes) -> Result<ScheduleBody, ApiError> {
    let body = json_body(headers, bytes)?;
    if !body.is_object() {
        return Err(ApiError::field("", "the body must be an object"));
    }
    serde_json::from_value(body).map_err(|e| ApiError::field("", format!("invalid body: {e}")))
}

/// `PUT /admin/api/collections/{collection}/entries/{id}/schedule`
pub async fn schedule_entry(
    State(state): State<AppState>,
    access: Access,
    Path((name, id)): Path<(String, String)>,
    lp: LocaleParams,
    headers: HeaderMap,
    bytes: Bytes,
) -> Result<Response, ApiError> {
    let api = collection_api(&state, &access, &name)?;
    access.require(Action::Publish {
        collection: &api.model.name,
    })?;
    let body = schedule_body(&headers, &bytes)?;
    let locale = lp.resolve(&state, &api.model)?;
    let e = load(&state, &api.model, &id, &locale).await?;
    set_schedule(&state, &api.model, e, body, &access.id).await
}

/// `PUT /admin/api/singletons/{name}/schedule`
pub async fn schedule_singleton(
    State(state): State<AppState>,
    access: Access,
    Path(name): Path<String>,
    lp: LocaleParams,
    headers: HeaderMap,
    bytes: Bytes,
) -> Result<Response, ApiError> {
    let api = singleton_api(&state, &name)?;
    access.require(Action::Publish {
        collection: &api.model.name,
    })?;
    let body = schedule_body(&headers, &bytes)?;
    let locale = lp.resolve(&state, &api.model)?;
    let e = load_singleton(&state, &api.model, &locale).await?;
    set_schedule(&state, &api.model, e, body, &access.id).await
}

fn token_hash(token: &str) -> String {
    Sha256::digest(token.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

async fn preview(state: &AppState, m: &Model, e: Entry, by: &str) -> Result<Response, ApiError> {
    if !m.public {
        return Err(ApiError::field(
            "",
            format!("`{}` is not served by the public API, so it has no preview", m.name),
        ));
    }
    let mut raw = [0u8; 32];
    getrandom::fill(&mut raw).map_err(|_| ApiError::internal("no randomness"))?;
    let token = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw);
    let expires_at = hazel_cms_core::time::from_now(PREVIEW_SECONDS);
    state
        .store()
        .create_preview(
            &token_hash(&token),
            &PreviewGrant {
                collection: m.key().to_owned(),
                entry_id: e.id.clone(),
                locale: e.locale.clone(),
                created_by: by.to_owned(),
                expires_at: expires_at.clone(),
            },
            &hazel_cms_core::time::now(),
        )
        .await?;
    let url = m.preview_url(&e.id, e.slug.as_deref(), e.path.as_deref(), &e.locale, &token);
    Ok((StatusCode::CREATED, axum::Json(PreviewBody { token, url, expires_at })).into_response())
}

/// `POST /admin/api/collections/{collection}/entries/{id}/preview`
pub async fn preview_entry(
    State(state): State<AppState>,
    access: Access,
    Path((name, id)): Path<(String, String)>,
    lp: LocaleParams,
) -> Result<Response, ApiError> {
    let api = collection_api(&state, &access, &name)?;
    access.require(Action::Preview {
        collection: &api.model.name,
    })?;
    let locale = lp.resolve(&state, &api.model)?;
    let e = load(&state, &api.model, &id, &locale).await?;
    preview(&state, &api.model, e, &access.id).await
}

/// `POST /admin/api/singletons/{name}/preview`
pub async fn preview_singleton(
    State(state): State<AppState>,
    access: Access,
    Path(name): Path<String>,
    lp: LocaleParams,
) -> Result<Response, ApiError> {
    let api = singleton_api(&state, &name)?;
    access.require(Action::Preview {
        collection: &api.model.name,
    })?;
    let locale = lp.resolve(&state, &api.model)?;
    let e = load_singleton(&state, &api.model, &locale).await?;
    preview(&state, &api.model, e, &access.id).await
}

/// The draft a `?preview=` token grants for a public read of `m` by `lookup`, if the lookup
/// finds the granted entry (by id, or by its draft or published slug or path). A token that is
/// unknown, expired or for another model is a 403.
pub(crate) async fn preview_draft(
    state: &AppState,
    m: &Model,
    token: &str,
    lookup: Lookup<'_>,
) -> Result<Option<Entry>, ApiError> {
    let grant = state
        .store()
        .get_preview(&token_hash(token), &hazel_cms_core::time::now())
        .await?
        .filter(|g| g.collection == m.key())
        .ok_or_else(|| ApiError {
            status: StatusCode::FORBIDDEN,
            body: json!({ "code": "invalid_preview", "message": "this preview link is unknown or has expired" }),
        })?;
    let Some(e) = state
        .store()
        .get_entry(m.key(), &grant.locale, Lookup::Id(&grant.entry_id))
        .await?
    else {
        return Ok(None);
    };
    let matches = match lookup {
        Lookup::Id(id) => id == e.id,
        Lookup::Slug(s) | Lookup::PublishedSlug(s) => {
            Some(s) == e.slug.as_deref() || Some(s) == e.published_slug.as_deref()
        }
        Lookup::Path(p) | Lookup::PublishedPath(p) => {
            Some(p) == e.path.as_deref() || Some(p) == e.published_path.as_deref()
        }
        Lookup::OldAddress(_) => false,
        Lookup::Singleton => true,
    };
    Ok(matches.then(|| as_published(m, e)))
}

/// A version with its draft in place of the published copy, for a preview.
fn as_published(m: &Model, mut e: Entry) -> Entry {
    e.published = Some(e.data.clone());
    e.published_rev = Some(e.rev);
    e.published_slug = e.slug.clone();
    e.published_parent_id = e.parent_id.clone();
    e.published_path = e.path.clone();
    e.published_page_type = e.page_type.clone();
    // Markdown trees are parsed on publish; a preview parses them now.
    e.published_md = crate::wiki::md_trees(m, &e.data);
    if e.published_at.is_none() {
        e.published_at = Some(e.updated_at.clone());
    }
    e
}

/// Publishes and unpublishes what is due now; returns how many ran. Failures (a draft that no
/// longer validates) are logged and noted on the entry, and the schedule is dropped.
pub async fn publish_due(state: &AppState) -> usize {
    let mut done = 0;
    loop {
        let due = match state.store().take_due(&hazel_cms_core::time::now(), 100).await {
            Ok(d) => d,
            Err(e) => {
                tracing::error!(error = %e, "could not read due schedules");
                return done;
            }
        };
        if due.is_empty() {
            return done;
        }
        for d in due {
            let _guard = state.lock_content().await;
            let Some(m) = state.models().get(&d.collection).cloned() else {
                continue;
            };
            let result = match d.op {
                ScheduleOp::Publish => match state
                    .store()
                    .get_entry(m.key(), &d.locale, Lookup::Id(&d.entry_id))
                    .await
                {
                    Ok(Some(e)) => crate::admin::publish_now(state, &m, e, None, &d.by, Some(&d.at))
                        .await
                        .map(|_| ()),
                    Ok(None) => Err(ApiError::not_found("no such entry")),
                    Err(e) => Err(e.into()),
                },
                ScheduleOp::Unpublish => {
                    crate::admin::unpublish_now(state, &m, &d.entry_id, &d.locale, &d.by, Some(&d.at))
                        .await
                        .map(|_| ())
                }
            };
            match result {
                Ok(()) => done += 1,
                Err(e) => {
                    tracing::warn!(
                        collection = %d.collection, entry = %d.entry_id, locale = %d.locale, op = ?d.op,
                        error = %e.body, "a scheduled change failed and was dropped"
                    );
                    // The editor shows it: whoever planned it does not read the log.
                    let why = json!({
                        "op": match d.op {
                            ScheduleOp::Publish => "publish",
                            ScheduleOp::Unpublish => "unpublish",
                        },
                        "at": d.at,
                        "message": e.body["message"].as_str().unwrap_or("failed"),
                        "errors": e.body["errors"].as_array().cloned().unwrap_or_default(),
                    });
                    if let Err(e) = state.store().schedule_failed(&d, &why).await {
                        tracing::error!(error = %e, "could not note that a scheduled change failed");
                    }
                }
            }
        }
    }
}

/// Runs due schedules every [`CHECK_EVERY`] until `shutdown`.
pub async fn run(state: AppState, shutdown: CancellationToken) {
    let mut tick = tokio::time::interval(CHECK_EVERY);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = shutdown.cancelled() => return,
            _ = tick.tick() => {
                publish_due(&state).await;
            }
        }
    }
}
