//! The trash (`…/collections/{collection}/trash`): deleted entries, which come back with their history or are deleted
//! for good.
//!
//! Whoever may delete an entry may also find it here, restore it and delete it for good. What is here is nowhere else:
//! not in lists, search, links or the public API.

use std::collections::HashSet;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, RawQuery, State};
use axum::response::Response;
use hazel_cms_core::Model;
use hazel_cms_store::{StoreError, TrashQuery, TrashRestore, Trashed};
use http::{HeaderMap, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use utoipa::ToSchema;

use crate::admin::{collection_api, ensure_slug, entry_response, store_error};
use crate::auth::{Access, Action};
use crate::error::ApiError;
use crate::state::AppState;

const DEFAULT_LIMIT: u32 = 50;
const MAX_LIMIT: u32 = 100;

/// How many slugs with a number are tried when that of a restored entry is taken.
const MAX_NUMBERED: u32 = 200;

/// A deleted entry, or a deleted language version of one.
#[derive(Debug, Serialize, ToSchema)]
pub struct TrashItem {
    /// Names it in the trash; not the entry's id.
    pub id: String,
    pub entry_id: String,
    /// The language of the deleted version. Left out when the entry was not localized.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
    #[schema(nullable)]
    pub title: Option<String>,
    #[schema(nullable)]
    pub slug: Option<String>,
    /// Trees: its path when it was deleted.
    #[schema(nullable)]
    pub path: Option<String>,
    /// Trees: whether the page it was under is gone. Restored, it goes to the top level then.
    pub parent_missing: bool,
    /// Whether it was published. It comes back as a draft all the same.
    pub was_published: bool,
    pub created_by: String,
    pub deleted_by: String,
    /// Their display name, when it is known.
    #[schema(nullable)]
    pub deleted_by_name: Option<String>,
    pub deleted_at: String,
    /// When it is deleted for good (`trash_days`); null when that never happens by itself.
    #[schema(nullable)]
    pub purge_at: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct TrashList {
    pub items: Vec<TrashItem>,
    /// Pass as `before` for what was deleted earlier; null when there is nothing.
    #[schema(nullable)]
    pub next: Option<String>,
}

/// Body of `POST …/trash/{id}/restore`, which may be left out.
#[derive(Debug, Default, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RestoreBody {
    /// Trees: the page to put it under, or null for the top level. Default: where it was, or the top level when that
    /// page is gone.
    #[serde(default, deserialize_with = "given")]
    #[schema(value_type = Option<String>, nullable)]
    pub parent_id: Option<Option<String>>,
}

/// Tells `null` from a field that is left out.
fn given<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Option<String>>, D::Error> {
    Option::<String>::deserialize(d).map(Some)
}

/// Whose items the caller may handle: everyone's (`None`), or only what they created themselves and never published.
fn reach(access: &Access, m: &Model) -> Result<Option<String>, ApiError> {
    let delete = |owner, published| Action::Delete {
        collection: &m.name,
        owner,
        published,
    };
    if access.check(delete("", true)).is_ok() {
        return Ok(None);
    }
    access.require(delete(&access.id, false))?;
    Ok(Some(access.id.clone()))
}

fn page_params(query: Option<&str>) -> Result<(u32, Option<String>), ApiError> {
    let pairs: Vec<(String, String)> =
        serde_urlencoded::from_str(query.unwrap_or("")).map_err(|_| ApiError::bad_request("malformed query string"))?;
    let (mut limit, mut before) = (DEFAULT_LIMIT, None);
    for (k, v) in pairs {
        match k.as_str() {
            "limit" => {
                limit = v.parse().ok().filter(|n| (1..=MAX_LIMIT).contains(n)).ok_or_else(|| {
                    ApiError::bad_request(format!("`limit` must be a whole number from 1 to {MAX_LIMIT}"))
                })?;
            }
            "before" => before = Some(v),
            // Sent by the admin UI's pager.
            "direction" if v == "first" || v == "next" => {}
            "direction" => return Err(ApiError::bad_request("`direction` is first or next")),
            _ => {}
        }
    }
    Ok((limit, before))
}

pub async fn list_trash(
    State(state): State<AppState>,
    access: Access,
    Path(name): Path<String>,
    RawQuery(query): RawQuery,
) -> Result<Json<TrashList>, ApiError> {
    let api = collection_api(&state, &access, &name)?;
    let m = &api.model;
    access.require(Action::Read { collection: &m.name })?;
    let unpublished_of = reach(&access, m)?;
    let (limit, before) = page_params(query.as_deref())?;
    let mut rows = state
        .store()
        .list_trash(&TrashQuery {
            collection: m.key().to_owned(),
            unpublished_of,
            before,
            limit: limit + 1,
        })
        .await?;
    let next = if rows.len() > limit as usize {
        rows.truncate(limit as usize);
        rows.last().map(|r| r.id.clone())
    } else {
        None
    };
    // Which of the entries and their parents exist.
    let mut ids: Vec<String> = rows
        .iter()
        .filter(|r| r.parent_id.is_some())
        .flat_map(|r| [Some(r.entry_id.clone()), r.parent_id.clone()])
        .flatten()
        .collect();
    ids.sort();
    ids.dedup();
    let there: HashSet<String> = if m.is_tree() && !ids.is_empty() {
        let found = state.store().get_entries(&ids, &state.locales()).await?;
        found
            .into_iter()
            .filter(|e| e.collection == m.key())
            .map(|e| e.id)
            .collect()
    } else {
        HashSet::new()
    };
    let items = rows
        .into_iter()
        .map(|r| TrashItem {
            // Another language that is there still has its place.
            parent_missing: m.is_tree()
                && r.parent_id.as_ref().is_some_and(|p| !there.contains(p))
                && !there.contains(&r.entry_id),
            purge_at: state.purge_at(&r.deleted_at),
            id: r.id,
            entry_id: r.entry_id,
            locale: Some(r.locale).filter(|l| !l.is_empty()),
            title: r.title,
            slug: r.slug,
            path: r.path,
            was_published: r.was_published,
            created_by: r.created_by,
            deleted_by: r.deleted_by,
            deleted_by_name: r.deleted_by_name,
            deleted_at: r.deleted_at,
        })
        .collect();
    Ok(Json(TrashList { items, next }))
}

/// Something in the trash, for someone who may handle it.
async fn find(
    state: &AppState,
    access: &Access,
    m: &Model,
    id: &str,
) -> Result<(Trashed, Map<String, Value>), ApiError> {
    access.require(Action::Read { collection: &m.name })?;
    reach(access, m)?;
    let (item, data) = state.store().get_trashed(m.key(), id).await?.ok_or_else(not_there)?;
    access.require(Action::Delete {
        collection: &m.name,
        owner: &item.created_by,
        published: item.was_published,
    })?;
    Ok((item, data))
}

fn not_there() -> ApiError {
    ApiError::not_found("this is not in the trash (any more)")
}

/// The language a version comes back in: whether entries have one, and which there are, may have changed.
fn locale_of(state: &AppState, m: &Model, item: &Trashed) -> Result<String, ApiError> {
    if !m.localized {
        return Ok(String::new());
    }
    if item.locale.is_empty() {
        return Ok(state.default_locale());
    }
    if state.locales().contains(&item.locale) {
        return Ok(item.locale.clone());
    }
    Err(ApiError::field(
        "/locale",
        format!("`{}` is not one of the languages any more", item.locale),
    ))
}

/// Brings an entry back as a draft, under its own id. It fits the content type as it is now, and gets a slug with a
/// number when another entry has taken its own.
pub async fn restore(
    State(state): State<AppState>,
    access: Access,
    Path((name, id)): Path<(String, String)>,
    headers: HeaderMap,
    bytes: Bytes,
) -> Result<Response, ApiError> {
    let api = collection_api(&state, &access, &name)?;
    let m = &api.model;
    let (item, mut data) = find(&state, &access, m, &id).await?;
    access.require(Action::Create { collection: &m.name })?;
    let body: RestoreBody = if bytes.is_empty() {
        RestoreBody::default()
    } else {
        let body = crate::body::json_body(&headers, &bytes)?;
        if !body.is_object() {
            return Err(ApiError::field("", "the body must be an object"));
        }
        serde_json::from_value(body).map_err(|e| ApiError::field("", format!("invalid body: {e}")))?
    };
    if body.parent_id.is_some() && !m.is_tree() {
        return Err(ApiError::field("/parent_id", format!("`{}` is not a tree", m.name)));
    }
    let locale = locale_of(&state, m, &item)?;
    let others = state.store().entry_variants(m.key(), &item.entry_id).await?;
    if others.iter().any(|e| e.locale == locale) {
        return Err(StoreError::Exists.into());
    }

    let (page_type, parent_id) = match others.first() {
        // It joins the other languages: in their place, with their type and what they share.
        Some(other) => {
            for f in m.shared_fields() {
                match other.data.get(f) {
                    Some(v) => data.insert(f.to_owned(), v.clone()),
                    None => data.remove(f),
                };
            }
            (m.type_or_default(other.page_type.as_deref()), other.parent_id.clone())
        }
        None => {
            let page_type = m.type_or_default(item.page_type.as_deref());
            let parent_id = match body.parent_id {
                Some(p) => p,
                None => match &item.parent_id {
                    Some(p) if m.is_tree() && !state.store().entry_variants(m.key(), p).await?.is_empty() => {
                        Some(p.clone())
                    }
                    _ => None,
                },
            };
            crate::page_types::check_place(
                &state,
                m,
                parent_id.as_deref(),
                &locale,
                page_type.as_deref(),
                "/parent_id",
            )
            .await?;
            (page_type, parent_id)
        }
    };
    crate::revisions::drop_removed_fields(m, page_type.as_deref(), &mut data);
    let slug = ensure_slug(m, &mut data)?;
    crate::page_types::check(m, page_type.as_deref(), &data)?;

    let mut n = 1;
    let e = loop {
        let slug = slug
            .as_ref()
            .map(|s| if n == 1 { s.clone() } else { format!("{s}-{n}") });
        if let (Some(f), Some(s)) = (&m.slug_field, &slug) {
            data.insert(f.clone(), json!(s));
        }
        let restored = state
            .store()
            .restore_entry(TrashRestore {
                collection: m.key().to_owned(),
                id: item.id.clone(),
                locale: locale.clone(),
                slug,
                derived: crate::wiki::derive(state.search_mode(), m, &locale, &data),
                data: data.clone(),
                tree: m.is_tree(),
                parent_id: parent_id.clone(),
                page_type: page_type.clone(),
                by: access.id.clone(),
                at: hazel_cms_core::time::now(),
                revision: state.revision_meta(m, &access, Some("Restored from the trash".into())),
            })
            .await;
        match restored {
            Err(StoreError::Duplicate(_)) if n < MAX_NUMBERED => n += 1,
            Err(StoreError::NotFound) => return Err(not_there()),
            done => break done.map_err(|e| store_error(m, e))?,
        }
    };
    let details = match &e.locale {
        l if l.is_empty() => json!({ "rev": e.rev }),
        l => json!({ "rev": e.rev, "locale": l }),
    };
    state
        .audit(&access.id, "trash.restore", Some(&m.name), Some(&e.id), Some(details))
        .await;
    entry_response(&state, StatusCode::OK, m, &e, None).await
}

pub async fn delete_trashed(
    State(state): State<AppState>,
    access: Access,
    Path((name, id)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    let api = collection_api(&state, &access, &name)?;
    let m = &api.model;
    let (item, _) = find(&state, &access, m, &id).await?;
    match state.store().delete_trashed(m.key(), &item.id).await {
        Err(StoreError::NotFound) => return Err(not_there()),
        done => done?,
    }
    let details = (!item.locale.is_empty()).then(|| json!({ "locale": item.locale }));
    state
        .audit(&access.id, "trash.delete", Some(&m.name), Some(&item.entry_id), details)
        .await;
    Ok(StatusCode::NO_CONTENT)
}

/// Deletes for good what has been in the trash for longer than the settings say. Returns how many.
pub async fn prune_trash(state: &AppState) -> Result<u64, StoreError> {
    let days = std::time::Duration::from_secs(u64::from(state.trash_days()) * 86_400);
    match hazel_cms_core::time::ago(days) {
        Some(before) if !days.is_zero() => state.store().prune_trash(&before).await,
        _ => Ok(0),
    }
}
