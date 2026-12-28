//! The public read API (`/api/v1`): published content only.

use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, RawQuery, State};
use axum::response::{IntoResponse, Response};
use hazel_cms_core::{Entry, Model};
use hazel_cms_store::Lookup;
use http::{HeaderMap, HeaderValue, StatusCode, header};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::auth::PublicAccess;
use crate::entry_json::{drop_unpublished_relations, public_entry, relation_ids};
use crate::error::ApiError;
use crate::listing;
use crate::locales::{LocaleParams, add_locales};
use crate::state::AppState;
use crate::wiki::{ViewOptions, decorate};

/// A JSON response with a strong ETag; 304 when `If-None-Match` matches.
pub(crate) fn json_with_etag(headers: &HeaderMap, value: &Value) -> Response {
    let body = serde_json::to_vec(value).expect("JSON serializes");
    let digest = Sha256::digest(&body);
    let etag = format!(
        "\"{}\"",
        digest.iter().take(10).map(|b| format!("{b:02x}")).collect::<String>()
    );
    cached(headers, body.into(), &etag)
}

pub(crate) fn cached(headers: &HeaderMap, body: axum::body::Bytes, etag: &str) -> Response {
    let matches = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .map(|v| {
            v.split(',')
                .any(|t| t.trim() == etag || t.trim() == "*" || t.trim().strip_prefix("W/") == Some(etag))
        })
        .unwrap_or(false);
    let etag_value = HeaderValue::from_str(etag).expect("ETag is ASCII");
    if matches {
        return (StatusCode::NOT_MODIFIED, [(header::ETAG, etag_value)]).into_response();
    }
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, HeaderValue::from_static("application/json")),
            (header::ETAG, etag_value),
        ],
        Body::from(body),
    )
        .into_response()
}

pub(crate) fn public_model(state: &AppState, name: &str) -> Result<Arc<Model>, ApiError> {
    state
        .models()
        .get(name)
        .filter(|m| m.public)
        .cloned()
        .ok_or_else(|| ApiError::not_found(format!("no public collection `{name}`")))
}

/// The public OpenAPI spec.
#[utoipa::path(
    get,
    path = "/api/v1/openapi.json",
    operation_id = "getPublicOpenApi",
    tags = ["Spec"],
    responses(
        (status = 200, description = "This OpenAPI document", body = serde_json::Value),
        (status = 304, description = "Not modified"),
    )
)]
pub async fn openapi(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let spec = state.public_spec();
    cached(&headers, spec.json.clone(), &spec.etag)
}

/// `GET /api/v1/{collection}`: a page of a collection, or a singleton.
pub async fn collection(
    State(state): State<AppState>,
    _access: PublicAccess,
    Path(name): Path<String>,
    RawQuery(query): RawQuery,
    lp: LocaleParams,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let m = public_model(&state, &name)?;
    let opts = ViewOptions::parse(query.as_deref())?;
    if m.is_singleton() {
        return one(&state, &headers, &m, Lookup::Singleton, query.as_deref(), &lp).await;
    }
    let mut parsed = listing::parse(&m, query.as_deref(), false, state.time_zone())?;
    parsed.resolve_locale(&state, &m)?;
    let page = state.store().list_entries(&parsed.query).await?;
    let sources: Vec<&hazel_cms_core::Entry> = page.items.iter().filter(|e| e.published.is_some()).collect();
    let items: Vec<Value> = sources
        .iter()
        .filter_map(|e| public_entry(&m, e, parsed.fields.as_deref()))
        .collect();
    let mut items = with_published_relations(&state, &m, items).await?;
    decorate(&state, &m, &sources, &mut items, opts).await?;
    add_locales(&state, &m, &mut items, true).await?;
    let next = page.next.map(|p| listing::encode_cursor(&parsed.sort, &p));
    Ok(json_with_etag(&headers, &json!({ "items": items, "next": next })))
}

/// A published entry in the first language of the request that has one. An address nothing is published at any more
/// leads to the entry that was there last, wherever it is now; then the address is returned, too.
pub(crate) async fn find_published<'a>(
    state: &AppState,
    m: &Model,
    lookup: Lookup<'a>,
    lp: &LocaleParams,
) -> Result<Option<(Entry, Option<&'a str>)>, ApiError> {
    let address = match lookup {
        Lookup::PublishedPath(a) | Lookup::PublishedSlug(a) => Some(a),
        _ => None,
    };
    let find = async |locale: &str, lookup: Lookup<'_>| {
        let found = state.store().get_entry(m.key(), locale, lookup).await?;
        Ok::<_, ApiError>(found.filter(|e| e.published.is_some()))
    };
    for locale in lp.chain(state, m)? {
        if let Some(e) = find(&locale, lookup).await? {
            return Ok(Some((e, None)));
        }
        if let Some(a) = address
            && let Some(e) = find(&locale, Lookup::OldAddress(a)).await?
        {
            return Ok(Some((e, Some(a))));
        }
    }
    Ok(None)
}

async fn one(
    state: &AppState,
    headers: &HeaderMap,
    m: &Model,
    lookup: Lookup<'_>,
    query: Option<&str>,
    lp: &LocaleParams,
) -> Result<Response, ApiError> {
    let opts = ViewOptions::parse(query)?;
    // A preview link serves its entry's draft, never cached.
    let token = serde_urlencoded::from_str::<Vec<(String, String)>>(query.unwrap_or(""))
        .ok()
        .and_then(|pairs| pairs.into_iter().find(|(k, _)| k == "preview").map(|(_, v)| v));
    if let Some(token) = token
        && let Some(e) = crate::schedule::preview_draft(state, m, &token, lookup).await?
    {
        let v = public_entry(m, &e, None).expect("a preview has a published copy");
        let [mut v] = with_published_relations(state, m, [v]).await?;
        decorate(state, m, &[&e], std::slice::from_mut(&mut v), opts).await?;
        if m.is_tree() {
            v["breadcrumbs"] =
                serde_json::to_value(crate::tree::breadcrumbs(state, m, &e.id, &e.locale).await?).expect("serializes");
        }
        add_locales(state, m, std::slice::from_mut(&mut v), true).await?;
        let mut r = axum::Json(v).into_response();
        r.headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("private, no-store"));
        return Ok(r);
    }
    // The requested language, then (with `fallback=true`) the default one.
    let found = find_published(state, m, lookup, lp).await?;
    let (e, moved_from) = found.ok_or_else(|| {
        ApiError::not_found(if m.is_singleton() {
            "not published"
        } else {
            "no such published entry"
        })
    })?;
    let v = public_entry(m, &e, None).expect("published");
    let [mut v] = with_published_relations(state, m, [v]).await?;
    decorate(state, m, &[&e], std::slice::from_mut(&mut v), opts).await?;
    if m.is_tree() {
        let id = v["id"].as_str().unwrap_or_default().to_owned();
        v["breadcrumbs"] =
            serde_json::to_value(crate::tree::breadcrumbs(state, m, &id, &e.locale).await?).expect("serializes");
    }
    add_locales(state, m, std::slice::from_mut(&mut v), true).await?;
    if let Some(a) = moved_from {
        v["moved_from"] = json!(a);
    }
    Ok(json_with_etag(headers, &v))
}

/// Public entries never point at unpublished ones: relations to them are dropped.
pub(crate) async fn with_published_relations<C>(state: &AppState, m: &Model, mut entries: C) -> Result<C, ApiError>
where
    C: AsMut<[Value]>,
{
    let ids = relation_ids(m, entries.as_mut());
    if ids.is_empty() {
        return Ok(entries);
    }
    let published = state.store().published_ids(&ids).await?;
    for e in entries.as_mut() {
        drop_unpublished_relations(m, e, &published);
    }
    Ok(entries)
}

pub async fn by_id(
    State(state): State<AppState>,
    _access: PublicAccess,
    Path((name, id)): Path<(String, String)>,
    RawQuery(query): RawQuery,
    lp: LocaleParams,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    if let Some(m) = state.models().get(&name).filter(|m| m.is_shareable()).cloned() {
        return shared(&state, &headers, &m, &id, query.as_deref(), &lp).await;
    }
    let m = public_model(&state, &name)?;
    if m.is_singleton() {
        return Err(ApiError::not_found("a singleton has no entries by id"));
    }
    one(&state, &headers, &m, Lookup::Id(&id), query.as_deref(), &lp).await
}

/// Drops relations to entries of the space that are published there, but not for everyone.
async fn drop_private_relations(state: &AppState, m: &Model, v: &mut Value) -> Result<(), ApiError> {
    let ids = relation_ids(m, std::slice::from_ref(v));
    if ids.is_empty() {
        return Ok(());
    }
    let mut locales = state.locales().to_vec();
    locales.push(String::new());
    let open = state
        .store()
        .get_entries(&ids, &locales)
        .await?
        .into_iter()
        .filter(|e| e.is_public || !hazel_cms_core::is_space_key(&e.collection))
        .map(|e| e.id)
        .collect();
    drop_unpublished_relations(m, v, &open);
    Ok(())
}

/// A single entry of a space that someone made public. It says nothing of where it is: neither the
/// space, nor the pages around it.
async fn shared(
    state: &AppState,
    headers: &HeaderMap,
    m: &Model,
    id: &str,
    query: Option<&str>,
    lp: &LocaleParams,
) -> Result<Response, ApiError> {
    let opts = ViewOptions::parse(query)?;
    let ids = [id.to_owned()];
    let mut found = None;
    for locale in lp.chain(state, m)? {
        found = state
            .store()
            .get_entries(&ids, std::slice::from_ref(&locale))
            .await?
            .into_iter()
            .find(|e| e.locale == locale && e.is_public && e.published.is_some())
            .and_then(|e| Some((m.holding(&e.collection)?, e)));
        if found.is_some() {
            break;
        }
    }
    let (m, e) = found.ok_or_else(|| ApiError::not_found("no such published entry"))?;
    let v = public_entry(&m, &e, None).expect("published");
    let [mut v] = with_published_relations(state, &m, [v]).await?;
    drop_private_relations(state, &m, &mut v).await?;
    decorate(state, &m, &[&e], std::slice::from_mut(&mut v), opts).await?;
    add_locales(state, &m, std::slice::from_mut(&mut v), true).await?;
    if let Some(o) = v.as_object_mut() {
        o.remove("parent_id");
        o.remove("path");
    }
    Ok(json_with_etag(headers, &v))
}

pub async fn by_slug(
    State(state): State<AppState>,
    _access: PublicAccess,
    Path((name, slug)): Path<(String, String)>,
    RawQuery(query): RawQuery,
    lp: LocaleParams,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let m = public_model(&state, &name)?;
    if m.is_singleton() || m.is_tree() || m.slug_field.is_none() {
        return Err(ApiError::not_found(format!("`{name}` has no lookup by slug")));
    }
    one(
        &state,
        &headers,
        &m,
        Lookup::PublishedSlug(&slug),
        query.as_deref(),
        &lp,
    )
    .await
}

pub async fn by_path(
    State(state): State<AppState>,
    _access: PublicAccess,
    Path(name): Path<String>,
    RawQuery(query): RawQuery,
    lp: LocaleParams,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let m = public_model(&state, &name)?;
    if !m.is_tree() {
        return Err(ApiError::not_found(format!("`{name}` is not a tree")));
    }
    let path = path_param(query.as_deref())?;
    one(
        &state,
        &headers,
        &m,
        Lookup::PublishedPath(&path),
        query.as_deref(),
        &lp,
    )
    .await
}

/// The page path in `?path=`, without slashes around it.
pub(crate) fn path_param(query: Option<&str>) -> Result<String, ApiError> {
    let pairs: Vec<(String, String)> =
        serde_urlencoded::from_str(query.unwrap_or("")).map_err(|_| ApiError::bad_request("malformed query string"))?;
    pairs
        .into_iter()
        .find(|(k, _)| k == "path")
        .map(|(_, v)| v.trim_matches('/').to_owned())
        .ok_or_else(|| ApiError::bad_request("`path` is required, e.g. `?path=guides/setup`"))
}
