//! Recent changes (`GET /admin/api/changes`): what happened to content lately, across every
//! collection the caller may read, newest first.
//!
//! Read from the event log, so it goes back as far as `event_retention_days`. Changes in a
//! space are in the lists of those in it only.

use std::collections::HashMap;

use axum::Json;
use axum::extract::{RawQuery, State};
use hazel_cms_store::{ChangesOf, RecentChange};
use serde::Serialize;
use utoipa::ToSchema;

use crate::auth::{Access, Action};
use crate::error::ApiError;
use crate::events::{collection_names, wanted_models};
use crate::state::AppState;

const DEFAULT_LIMIT: u32 = 50;
const MAX_LIMIT: u32 = 100;

/// One change to an entry.
#[derive(Debug, Serialize, ToSchema)]
pub struct ChangeBody {
    /// Increases with every change; also the `id` of the same change in `/admin/api/events`.
    pub seq: i64,
    pub at: String,
    /// `create`, `update`, `move` (another parent, slug or place among its siblings), `publish`,
    /// `unpublish` or `delete`.
    #[schema(pattern = "^(create|update|move|publish|unpublish|delete)$")]
    pub op: String,
    pub collection: String,
    /// The entry's id.
    pub id: String,
    /// The entry's title now; for a deleted entry, the title it had. Null when it has none.
    #[schema(nullable)]
    pub title: Option<String>,
    /// Trees: the page's path after the change.
    #[schema(nullable)]
    pub path: Option<String>,
    /// Trees: the path before a `move`; the same as `path` when only its place among its
    /// siblings changed.
    #[schema(nullable)]
    pub old_path: Option<String>,
    /// The revision the change saved or published.
    #[schema(nullable)]
    pub rev: Option<i64>,
    /// Who made the change.
    pub by: String,
    /// Their display name, when it is known.
    #[schema(nullable)]
    pub by_name: Option<String>,
    /// The edit summary of a save.
    #[schema(nullable)]
    pub message: Option<String>,
    /// Whether the entry still exists.
    pub exists: bool,
    /// Localized models: the language of the changed version. Left out otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ChangeList {
    pub items: Vec<ChangeBody>,
    /// Pass as `before` for older changes; null when there are none.
    #[schema(nullable)]
    pub next: Option<i64>,
}

struct ChangesQuery {
    collections: Option<Vec<String>>,
    before: Option<i64>,
    limit: u32,
}

fn parse(query: Option<&str>) -> Result<ChangesQuery, ApiError> {
    let pairs: Vec<(String, String)> =
        serde_urlencoded::from_str(query.unwrap_or("")).map_err(|_| ApiError::bad_request("malformed query string"))?;
    let mut q = ChangesQuery {
        collections: None,
        before: None,
        limit: DEFAULT_LIMIT,
    };
    for (k, v) in pairs {
        match k.as_str() {
            "collections" => q.collections.get_or_insert_default().extend(collection_names(&v)),
            "before" => {
                q.before = Some(
                    v.parse::<i64>()
                        .ok()
                        .filter(|n| *n >= 1)
                        .ok_or_else(|| ApiError::bad_request("`before` must be the `seq` of a change"))?,
                );
            }
            "limit" => {
                q.limit = v
                    .parse::<u32>()
                    .ok()
                    .filter(|n| (1..=MAX_LIMIT).contains(n))
                    .ok_or_else(|| {
                        ApiError::bad_request(format!("`limit` must be a whole number from 1 to {MAX_LIMIT}"))
                    })?;
            }
            "direction" if v == "first" || v == "next" => {}
            "direction" => return Err(ApiError::bad_request("`direction` is first or next")),
            _ => {}
        }
    }
    Ok(q)
}

/// Recent changes to content the caller may read, drafts included, newest first.
///
/// Goes back as far as the event log (`event_retention_days`).
#[utoipa::path(
    get,
    path = "/admin/api/changes",
    operation_id = "listChanges",
    tags = ["Events"],
    params(
        ("collections" = Option<String>, Query, description = "Comma-separated collection or singleton names. Default: all the caller may read."),
        ("space" = Option<String>, Query, description = "Changes in this space only. Without it: the shared collections and the caller's personal space."),
        ("before" = Option<i64>, Query, minimum = 1, description = "Only changes older than this `seq` (the `next` of the previous page)."),
        ("direction" = Option<String>, Query, description = "Sent by the admin UI's pager; the list only goes back, by `before`.", pattern = "^(first|next)$"),
        ("limit" = Option<u32>, Query, minimum = 1, maximum = 100, description = "Default 50."),
    ),
    responses(
        (status = 200, description = "Changes, newest first", body = ChangeList),
        (status = 400, description = "Bad query", body = crate::error::ErrorBody),
        (status = 401, description = "Not signed in", body = crate::error::UnauthenticatedBody),
        (status = 403, description = "A named collection is not readable for the caller", body = crate::error::ErrorBody),
        (status = 404, description = "No such collection or space", body = crate::error::ErrorBody),
    )
)]
pub async fn list_changes(
    State(state): State<AppState>,
    access: Access,
    RawQuery(query): RawQuery,
) -> Result<Json<ChangeList>, ApiError> {
    let q = parse(query.as_deref())?;
    access.require(Action::ReadModels)?;
    let models = wanted_models(&state, &access, q.collections)?;
    let names: HashMap<&str, &str> = models.iter().map(|m| (m.key(), m.name.as_str())).collect();
    let of: Vec<ChangesOf<'_>> = models
        .iter()
        .map(|m| ChangesOf {
            collection: m.key(),
            title_field: m.title_field.as_deref(),
        })
        .collect();
    let mut rows = state
        .store()
        .recent_changes(&of, !access.sees_drafts(), q.before, q.limit + 1)
        .await?;
    let next = if rows.len() > q.limit as usize {
        rows.truncate(q.limit as usize);
        rows.last().map(|r| r.event.seq)
    } else {
        None
    };
    // A host's users are known by the names they saved with: use one for all their changes.
    let mut people: HashMap<String, String> = rows
        .iter()
        .filter_map(|r| Some((r.event.by.clone(), r.by_name.clone()?)))
        .collect();
    if let Some(name) = &access.name {
        people.insert(access.id.clone(), name.clone());
    }
    let items = rows
        .into_iter()
        .filter_map(
            |RecentChange {
                 event: e,
                 title,
                 exists,
                 by_name,
                 message,
             }| {
                Some(ChangeBody {
                    collection: (*names.get(e.collection.as_str())?).to_owned(),
                    by_name: by_name.or_else(|| people.get(&e.by).cloned()),
                    seq: e.seq,
                    at: e.at,
                    op: e.op,
                    id: e.entry_id,
                    title,
                    path: e.path,
                    old_path: e.old_path,
                    rev: e.rev,
                    by: e.by,
                    message,
                    exists,
                    locale: e.locale,
                })
            },
        )
        .collect();
    Ok(Json(ChangeList { items, next }))
}
