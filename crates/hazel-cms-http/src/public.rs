//! The public read API (`/api/v1`): published content only.

use std::collections::HashSet;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, RawQuery, State};
use axum::response::{IntoResponse, Response};
use hazel_cms_core::{Entry, Model};
use hazel_cms_store::Lookup;
use http::{HeaderMap, HeaderValue, StatusCode, header};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::auth::{Access, PublicAccess};
use crate::entry_json::{drop_unpublished_relations, public_entry, relation_ids};
use crate::error::ApiError;
use crate::listing;
use crate::locales::{LocaleParams, add_locales};
use crate::related::{self, add_related};
use crate::state::AppState;
use crate::wiki::{ViewOptions, decorate_for};

/// A JSON response with a strong ETag; 304 when `If-None-Match` matches.
pub(crate) fn json_with_etag(headers: &HeaderMap, value: &impl serde::Serialize) -> Response {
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
    let related = related::parse(&state, &m, true, query.as_deref())?;
    let mut parsed = listing::parse(&m, query.as_deref(), false, state.time_zone())?;
    parsed.resolve_locale(&state, &m)?;
    let page = state.store().list_entries(&parsed.query).await?;
    let sources: Vec<&hazel_cms_core::Entry> = page.items.iter().filter(|e| e.published.is_some()).collect();
    let mut items = show(&state, None, &m, &sources, parsed.fields.as_deref(), opts).await?;
    add_related(&state, None, &m, &sources, &mut items, &related, opts).await?;
    let next = page.next.map(|p| listing::encode_cursor(&parsed.sort, &p));
    Ok(json_with_etag(&headers, &json!({ "items": items, "next": next })))
}

/// Published entries (those of `sources`, in their order) as the API returns them to `reader`, or to a visitor: with
/// links that lead where they may read, and without relations to what is not published. `fields` limits the data.
///
/// Whether they may read the entries themselves is up to the caller. Of an entry of a space, a visitor does not learn
/// where it is: neither the space, nor the pages around it.
pub(crate) async fn show(
    state: &AppState,
    reader: Option<&Access>,
    m: &Model,
    sources: &[&Entry],
    fields: Option<&[String]>,
    opts: ViewOptions,
) -> Result<Vec<Value>, ApiError> {
    let mut items: Vec<Value> = sources
        .iter()
        .map(|e| public_entry(m, e, fields).expect("published"))
        .collect();
    let hide_place = reader.is_none() && m.is_scoped();
    drop_relations(state, m, &mut items, hide_place).await?;
    decorate_for(state, reader, m, sources, &mut items, opts).await?;
    add_locales(state, m, &mut items, true).await?;
    if hide_place {
        for o in items.iter_mut().filter_map(Value::as_object_mut) {
            o.remove("parent_id");
            o.remove("path");
        }
    }
    Ok(items)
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
    let chain = lp.chain(state, m)?;
    for (i, locale) in chain.iter().enumerate() {
        if let Some(e) = find(locale, lookup).await? {
            return Ok(Some((e, None)));
        }
        if let Some(a) = address
            && let Some(e) = find(locale, Lookup::OldAddress(a)).await?
        {
            // Another page that is there now, for want of a version in this language, comes before one that was.
            for next in &chain[i + 1..] {
                if let Some(now) = find(next, lookup).await?
                    && now.id != e.id
                    && find(locale, Lookup::Id(&now.id)).await?.is_none()
                {
                    return Ok(Some((now, None)));
                }
            }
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
    let related = related::parse(state, m, true, query)?;
    let show_one = async |e: &Entry, is_root: bool| {
        let mut v = show(state, None, m, &[e], None, opts).await?;
        add_related(state, None, m, &[e], &mut v, &related, opts).await?;
        let mut v = v.remove(0);
        if m.is_tree() {
            v["breadcrumbs"] = if is_root {
                json!([])
            } else {
                json!(crate::tree::breadcrumbs(state, m, &e.id, &e.locale).await?)
            };
        }
        Ok::<_, ApiError>(v)
    };
    // A preview link serves its entry's draft, never cached.
    let token = serde_urlencoded::from_str::<Vec<(String, String)>>(query.unwrap_or(""))
        .ok()
        .and_then(|pairs| pairs.into_iter().find(|(k, _)| k == "preview").map(|(_, v)| v));
    if let Some(token) = token
        && let Some(e) = crate::schedule::preview_draft(state, m, &token, lookup).await?
    {
        let mut r = axum::Json(show_one(&e, false).await?).into_response();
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
    let mut v = show_one(&e, e.published_parent_id.is_none()).await?;
    if let Some(a) = moved_from {
        v["moved_from"] = json!(a);
    }
    Ok(json_with_etag(headers, &v))
}

/// Public entries never point at unpublished ones: relations to them are dropped. With `only_public`, so are those to
/// entries of a space that are published there, but not for everyone.
async fn drop_relations(state: &AppState, m: &Model, items: &mut [Value], only_public: bool) -> Result<(), ApiError> {
    let ids = relation_ids(m, items);
    if ids.is_empty() {
        return Ok(());
    }
    let mut keep = state.store().published_ids(&ids).await?;
    if only_public {
        let mut locales = state.locales().to_vec();
        locales.push(String::new());
        let open: HashSet<String> = state
            .store()
            .get_entries(&ids, &locales)
            .await?
            .into_iter()
            .filter(|e| e.is_public || !hazel_cms_core::is_space_key(&e.collection))
            .map(|e| e.id)
            .collect();
        keep.retain(|id| open.contains(id));
    }
    for v in items {
        drop_unpublished_relations(m, v, &keep);
    }
    Ok(())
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

/// A single entry of a space that someone made public.
async fn shared(
    state: &AppState,
    headers: &HeaderMap,
    m: &Model,
    id: &str,
    query: Option<&str>,
    lp: &LocaleParams,
) -> Result<Response, ApiError> {
    let opts = ViewOptions::parse(query)?;
    let related = related::parse(state, m, true, query)?;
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
    let mut v = show(state, None, &m, &[&e], None, opts).await?;
    add_related(state, None, &m, &[&e], &mut v, &related, opts).await?;
    Ok(json_with_etag(headers, &v[0]))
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
