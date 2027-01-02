//! An entry's history (`…/revisions`): list, read one, restore one as the new draft.
//!
//! Every save records the new draft as a revision. Reading history needs the same right as
//! reading the entry (who sees no drafts gets the published revisions only); restoring is a save, so it needs the right to save the entry.

use axum::Json;
use axum::extract::{Path, RawQuery, State};
use axum::response::Response;
use hazel_cms_core::{Entry, Model};
use hazel_cms_store::{EntryUpdate, Revision, SingletonPut};
use http::{HeaderMap, StatusCode};
use serde_json::{Value, json};

use crate::admin::{
    check, collection_api, ensure_slug, entry_response, load, load_singleton, load_to_read, singleton_api, store_error,
};
use crate::auth::{Access, Action};
use crate::body::if_match;
use crate::entry_json::admin_entry;
use crate::error::ApiError;
use crate::state::AppState;

const DEFAULT_LIMIT: u32 = 20;
const MAX_LIMIT: u32 = 100;

/// A revision in a list: who saved it and when, without its data.
fn summary(r: &Revision, current: &Entry) -> Value {
    json!({
        "rev": r.rev,
        "created_by": r.created_by,
        "by_name": r.by_name,
        "also_by": r.also_by,
        "created_at": r.created_at,
        "published": r.published,
        "current": r.rev == current.rev,
        "live": current.published.is_some() && current.published_rev == Some(r.rev),
        "message": r.message,
    })
}

/// One revision with its data.
fn full(m: &Model, r: &Revision, current: &Entry) -> Value {
    let mut v = summary(r, current);
    if !m.is_singleton() {
        v["slug"] = json!(r.slug);
    }
    if m.is_tree() {
        v["parent_id"] = json!(r.parent_id);
    }
    if m.has_types() {
        v["type"] = json!(m.type_or_default(r.page_type.as_deref()));
    }
    v["data"] = Value::Object(r.data.clone());
    v
}

fn parse_rev(text: &str) -> Result<i64, ApiError> {
    text.parse::<i64>()
        .ok()
        .filter(|n| *n >= 1)
        .ok_or_else(|| ApiError::not_found("no such revision"))
}

fn page_params(query: Option<&str>) -> Result<(u32, Option<i64>), ApiError> {
    let pairs: Vec<(String, String)> =
        serde_urlencoded::from_str(query.unwrap_or("")).map_err(|_| ApiError::bad_request("malformed query string"))?;
    let mut limit = DEFAULT_LIMIT;
    let mut before = None;
    for (k, v) in pairs {
        match k.as_str() {
            "limit" => {
                limit = v
                    .parse::<u32>()
                    .ok()
                    .filter(|n| (1..=MAX_LIMIT).contains(n))
                    .ok_or_else(|| {
                        ApiError::bad_request(format!("`limit` must be a whole number from 1 to {MAX_LIMIT}"))
                    })?;
            }
            "before" => {
                before = Some(
                    v.parse::<i64>()
                        .ok()
                        .filter(|n| *n >= 1)
                        .ok_or_else(|| ApiError::bad_request("`before` must be a revision number"))?,
                );
            }
            _ => {}
        }
    }
    Ok((limit, before))
}

async fn list(
    state: &AppState,
    m: &Model,
    current: &Entry,
    drafts: bool,
    query: Option<&str>,
) -> Result<Json<Value>, ApiError> {
    let (limit, before) = page_params(query)?;
    let mut rows = state
        .store()
        .list_revisions(m.key(), &current.id, &current.locale, !drafts, before, limit + 1)
        .await?;
    let next = if rows.len() > limit as usize {
        rows.truncate(limit as usize);
        rows.last().map(|r| r.rev)
    } else {
        None
    };
    let items: Vec<Value> = rows.iter().map(|r| summary(r, current)).collect();
    Ok(Json(json!({ "items": items, "next": next })))
}

async fn one(state: &AppState, m: &Model, current: &Entry, rev: i64) -> Result<Revision, ApiError> {
    state
        .store()
        .get_revision(m.key(), &current.id, &current.locale, rev)
        .await?
        .ok_or_else(|| no_revision(rev))
}

fn no_revision(rev: i64) -> ApiError {
    ApiError::not_found(format!("no revision {rev} (it may have been pruned)"))
}

pub async fn list_entry_revisions(
    State(state): State<AppState>,
    access: Access,
    Path((name, id)): Path<(String, String)>,
    lp: crate::locales::LocaleParams,
    RawQuery(query): RawQuery,
) -> Result<Json<Value>, ApiError> {
    let api = collection_api(&state, &access, &name)?;
    access.require(Action::Read {
        collection: &api.model.name,
    })?;
    let locale = lp.resolve(&state, &api.model)?;
    let current = load_to_read(&state, &access, &api.model, &id, &locale).await?;
    list(&state, &api.model, &current, access.sees_drafts(), query.as_deref()).await
}

pub async fn get_entry_revision(
    State(state): State<AppState>,
    access: Access,
    Path((name, id, rev)): Path<(String, String, String)>,
    lp: crate::locales::LocaleParams,
) -> Result<Json<Value>, ApiError> {
    let rev = parse_rev(&rev)?;
    let api = collection_api(&state, &access, &name)?;
    access.require(Action::Read {
        collection: &api.model.name,
    })?;
    let locale = lp.resolve(&state, &api.model)?;
    let current = load_to_read(&state, &access, &api.model, &id, &locale).await?;
    let r = one(&state, &api.model, &current, rev).await?;
    if !access.sees_drafts() && !r.published {
        return Err(no_revision(rev));
    }
    Ok(Json(full(&api.model, &r, &current)))
}

/// An older version may hold fields the model has lost since (the history keeps their content):
/// they are left out of what is restored.
pub(crate) fn drop_removed_fields(m: &Model, page_type: Option<&str>, data: &mut serde_json::Map<String, Value>) {
    let fields = m.fields_for(page_type);
    data.retain(|k, _| fields.iter().any(|f| f.name == *k));
}

/// Restores a revision's data as a new draft. The page stays where it is in the tree; its
/// slug comes back with the data. The published copy is untouched until the next publish.
pub async fn restore_entry_revision(
    State(state): State<AppState>,
    access: Access,
    Path((name, id, rev)): Path<(String, String, String)>,
    lp: crate::locales::LocaleParams,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let rev = parse_rev(&rev)?;
    let api = collection_api(&state, &access, &name)?;
    let m = &api.model;
    access.require(Action::Read { collection: &m.name })?;
    let expected = if_match(&headers)?;
    let current = load(&state, m, &id, &lp.resolve(&state, m)?).await?;
    access.require(Action::Update {
        collection: &m.name,
        owner: &current.created_by,
    })?;
    crate::spaces::require_revision(m, expected)?;
    if let Some(e) = expected
        && e != current.rev
    {
        return Err(ApiError::conflict(admin_entry(m, &current)));
    }
    let r = one(&state, m, &current, rev).await?;
    let mut data = r.data;
    let page_type = m.type_or_default(r.page_type.as_deref().or(current.page_type.as_deref()));
    if page_type != m.type_or_default(current.page_type.as_deref()) {
        crate::page_types::check_place(
            &state,
            m,
            current.parent_id.as_deref(),
            &current.locale,
            page_type.as_deref(),
            "/type",
        )
        .await?;
        crate::page_types::check_children(&state, m, &current.id, &current.locale, page_type.as_deref()).await?;
    }
    drop_removed_fields(m, page_type.as_deref(), &mut data);
    let slug = ensure_slug(m, &mut data)?;
    // The model may have changed since: the old data must still be valid.
    crate::page_types::check(m, page_type.as_deref(), &data)?;
    crate::media::check_media_fields(&state, m, &data).await?;
    let derived = crate::wiki::derive(state.search_mode(), m, &current.locale, &data);
    let shared = crate::admin::shared_fields(&state, m, &data);
    let whole = page_type != m.type_or_default(current.page_type.as_deref());
    crate::admin::check_reach(&state, &access, m, &current, &shared, whole).await?;
    let retyped = crate::page_types::retype_others(&state, m, &current, page_type.as_deref(), &data).await?;
    let e = state
        .store()
        .update_entry(EntryUpdate {
            retyped,
            collection: m.key().to_owned(),
            locale: current.locale.clone(),
            shared,
            id,
            expected_rev: Some(current.rev),
            data,
            slug,
            tree: m.is_tree(),
            parent_id: None,
            page_type,
            by: access.id.clone(),
            at: hazel_cms_core::time::now(),
            revision: state.revision_meta(m, &access, Some(format!("Restored revision {rev}"))),
            derived,
            publish: None,
        })
        .await
        .map_err(|e| store_error(m, e))?;
    state
        .audit(
            &access.id,
            "entry.restore",
            Some(&m.name),
            Some(&e.id),
            Some(json!({ "from": rev, "rev": e.rev })),
        )
        .await;
    entry_response(&state, StatusCode::OK, m, &e, None).await
}

pub async fn list_singleton_revisions(
    State(state): State<AppState>,
    access: Access,
    Path(name): Path<String>,
    lp: crate::locales::LocaleParams,
    RawQuery(query): RawQuery,
) -> Result<Json<Value>, ApiError> {
    let api = singleton_api(&state, &name)?;
    access.require(Action::Read {
        collection: &api.model.name,
    })?;
    let current = load_singleton(&state, &api.model, &lp.resolve(&state, &api.model)?).await?;
    list(&state, &api.model, &current, true, query.as_deref()).await
}

pub async fn get_singleton_revision(
    State(state): State<AppState>,
    access: Access,
    Path((name, rev)): Path<(String, String)>,
    lp: crate::locales::LocaleParams,
) -> Result<Json<Value>, ApiError> {
    let rev = parse_rev(&rev)?;
    let api = singleton_api(&state, &name)?;
    access.require(Action::Read {
        collection: &api.model.name,
    })?;
    let current = load_singleton(&state, &api.model, &lp.resolve(&state, &api.model)?).await?;
    let r = one(&state, &api.model, &current, rev).await?;
    Ok(Json(full(&api.model, &r, &current)))
}

pub async fn restore_singleton_revision(
    State(state): State<AppState>,
    access: Access,
    Path((name, rev)): Path<(String, String)>,
    lp: crate::locales::LocaleParams,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let rev = parse_rev(&rev)?;
    let api = singleton_api(&state, &name)?;
    let m = &api.model;
    access.require(Action::EditSingleton { collection: &m.name })?;
    let expected = if_match(&headers)?;
    let current = load_singleton(&state, m, &lp.resolve(&state, m)?).await?;
    if let Some(e) = expected
        && e != current.rev
    {
        return Err(ApiError::conflict(admin_entry(m, &current)));
    }
    let mut r = one(&state, m, &current, rev).await?;
    drop_removed_fields(m, None, &mut r.data);
    check(m, &r.data)?;
    crate::media::check_media_fields(&state, m, &r.data).await?;
    let derived = crate::wiki::derive(state.search_mode(), m, &current.locale, &r.data);
    let shared = crate::admin::shared_fields(&state, m, &r.data);
    crate::admin::check_singleton_reach(&state, &access, m, &current.locale, &shared).await?;
    let (e, _) = state
        .store()
        .put_singleton(SingletonPut {
            collection: m.key().to_owned(),
            locale: current.locale.clone(),
            shared,
            expected_rev: Some(current.rev),
            data: r.data,
            by: access.id.clone(),
            at: hazel_cms_core::time::now(),
            revision: state.revision_meta(m, &access, Some(format!("Restored revision {rev}"))),
            derived,
            publish: None,
        })
        .await
        .map_err(|e| store_error(m, e))?;
    state
        .audit(
            &access.id,
            "singleton.restore",
            Some(&m.name),
            Some(&e.id),
            Some(json!({ "from": rev, "rev": e.rev })),
        )
        .await;
    entry_response(&state, StatusCode::OK, m, &e, None).await
}
