//! The admin API (`/admin/api`): drafts, publishing and models.
//!
//! M1 has no role checks yet: with an `Identity` configured every signed-in principal may do
//! everything; without one, callers act as `anonymous`. Roles arrive in M2.

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, RawQuery, State};
use axum::response::{IntoResponse, Response};
use http::{HeaderMap, HeaderValue, StatusCode, header};
use serde::Serialize;
use serde_json::{Map, Value, json};
use sintera_core::{Entry, FieldError, Model, merge_data, slugify};
use sintera_store::{EntryUpdate, Lookup, NewEntry, SingletonPut, StoreError};
use utoipa::ToSchema;

use crate::body::{if_match, json_body};
use crate::entry_json::admin_entry;
use crate::error::{ApiError, UnauthenticatedBody};
use crate::listing;
use crate::public::cached;
use crate::state::{Actor, AppState, ModelApi};

/// A model as the admin UI reads it.
#[derive(Debug, Serialize, ToSchema)]
pub struct ModelInfo {
    pub name: String,
    pub label: String,
    #[schema(example = "collection")]
    /// `collection`, `singleton` or `tree`.
    pub kind: String,
    #[schema(nullable)]
    pub title_field: Option<String>,
    #[schema(nullable)]
    pub slug_field: Option<String>,
    /// Whether the public API serves this model.
    pub public: bool,
    /// The compiled JSON Schema (draft 2020-12) of the entry data, with `x-cms-*` keywords.
    #[schema(value_type = Object)]
    pub schema: Value,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ModelList {
    pub items: Vec<ModelInfo>,
}

fn model_info(m: &Model) -> ModelInfo {
    ModelInfo {
        name: m.name.clone(),
        label: m.label.clone(),
        kind: m.kind.as_str().to_owned(),
        title_field: m.title_field.clone(),
        slug_field: m.slug_field.clone(),
        public: m.public,
        schema: m.schema.clone(),
    }
}

/// The admin OpenAPI spec.
#[utoipa::path(
    get,
    path = "/admin/api/openapi.json",
    operation_id = "getAdminOpenApi",
    tags = ["Spec"],
    responses(
        (status = 200, description = "This OpenAPI document", body = serde_json::Value),
        (status = 304, description = "Not modified"),
    )
)]
pub async fn openapi(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let spec = state.admin_spec();
    cached(&headers, spec.json.clone(), &spec.etag)
}

/// All models.
#[utoipa::path(
    get,
    path = "/admin/api/models",
    operation_id = "listModels",
    tags = ["Models"],
    responses(
        (status = 200, description = "Every model", body = ModelList),
        (status = 401, description = "Not signed in", body = UnauthenticatedBody),
    )
)]
pub async fn list_models(State(state): State<AppState>, _actor: Actor) -> Json<ModelList> {
    Json(ModelList {
        items: state.models().iter().map(|m| model_info(m)).collect(),
    })
}

/// One model.
#[utoipa::path(
    get,
    path = "/admin/api/models/{name}",
    operation_id = "getModel",
    tags = ["Models"],
    params(("name" = String, Path, description = "Model name")),
    responses(
        (status = 200, description = "The model", body = ModelInfo),
        (status = 401, description = "Not signed in", body = UnauthenticatedBody),
        (status = 404, description = "No such model", body = crate::error::ErrorBody),
    )
)]
pub async fn get_model(
    State(state): State<AppState>,
    _actor: Actor,
    Path(name): Path<String>,
) -> Result<Json<ModelInfo>, ApiError> {
    let m = state
        .models()
        .get(&name)
        .ok_or_else(|| ApiError::not_found(format!("no model `{name}`")))?;
    Ok(Json(model_info(m)))
}

fn collection_api<'a>(state: &'a AppState, name: &str) -> Result<&'a ModelApi, ApiError> {
    state
        .api(name)
        .filter(|a| !a.model.is_singleton())
        .ok_or_else(|| ApiError::not_found(format!("no collection `{name}`")))
}

fn singleton_api<'a>(state: &'a AppState, name: &str) -> Result<&'a ModelApi, ApiError> {
    state
        .api(name)
        .filter(|a| a.model.is_singleton())
        .ok_or_else(|| ApiError::not_found(format!("no singleton `{name}`")))
}

/// An entry response with `ETag: "<rev>"`, so it can be sent back as `If-Match`.
fn entry_response(status: StatusCode, m: &Model, e: &Entry, location: Option<String>) -> Response {
    let mut res = (status, Json(admin_entry(m, e))).into_response();
    let h = res.headers_mut();
    h.insert(
        header::ETAG,
        HeaderValue::from_str(&format!("\"{}\"", e.rev)).expect("ASCII"),
    );
    if let Some(l) = location
        && let Ok(v) = HeaderValue::from_str(&l)
    {
        h.insert(header::LOCATION, v);
    }
    res
}

fn store_error(m: &Model, e: StoreError) -> ApiError {
    match e {
        StoreError::Conflict(current) => ApiError::conflict(admin_entry(m, &current)),
        StoreError::Duplicate(_) => {
            let field = m.slug_field.as_deref().unwrap_or("slug");
            let msg = if m.is_tree() {
                "another page under the same parent already uses this slug"
            } else {
                "another entry already uses this slug"
            };
            ApiError::field(format!("/data/{field}"), msg)
        }
        other => other.into(),
    }
}

/// Fills an empty slug from the title, and reads the slug back.
fn ensure_slug(m: &Model, data: &mut Map<String, Value>) -> Result<Option<String>, ApiError> {
    let Some(slug_field) = &m.slug_field else {
        return Ok(None);
    };
    let current = data.get(slug_field).and_then(Value::as_str).unwrap_or("");
    if current.is_empty() {
        let title = m
            .title_field
            .as_ref()
            .and_then(|t| data.get(t))
            .and_then(Value::as_str)
            .unwrap_or("");
        let slug = slugify(title);
        if slug.is_empty() {
            return Err(ApiError::field(
                format!("/data/{slug_field}"),
                "enter a slug; none could be made from the title",
            ));
        }
        data.insert(slug_field.clone(), Value::String(slug));
    }
    Ok(data.get(slug_field).and_then(Value::as_str).map(str::to_owned))
}

fn check(m: &Model, data: &Map<String, Value>) -> Result<(), ApiError> {
    let errors: Vec<FieldError> = m.validate(&Value::Object(data.clone()), "/data");
    if errors.is_empty() {
        Ok(())
    } else {
        Err(ApiError::validation(errors))
    }
}

fn take_object(body: &mut Value, key: &str) -> Map<String, Value> {
    match body.get_mut(key).map(Value::take) {
        Some(Value::Object(o)) => o,
        _ => Map::new(),
    }
}

pub async fn list_entries(
    State(state): State<AppState>,
    _actor: Actor,
    Path(name): Path<String>,
    RawQuery(query): RawQuery,
) -> Result<Json<Value>, ApiError> {
    let api = collection_api(&state, &name)?;
    let m = &api.model;
    let parsed = listing::parse(m, query.as_deref(), true)?;
    let page = state.store().list_entries(&parsed.query).await?;
    let items: Vec<Value> = page
        .items
        .iter()
        .map(|e| {
            let mut v = admin_entry(m, e);
            if let Some(fields) = &parsed.fields {
                v["data"] = Value::Object(
                    e.data
                        .iter()
                        .filter(|(k, _)| fields.contains(k))
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect(),
                );
            }
            v
        })
        .collect();
    let next = page.next.map(|p| listing::encode_cursor(&parsed.sort, &p));
    Ok(Json(json!({ "items": items, "next": next })))
}

pub async fn create_entry(
    State(state): State<AppState>,
    Actor(actor): Actor,
    Path(name): Path<String>,
    headers: HeaderMap,
    bytes: Bytes,
) -> Result<Response, ApiError> {
    let api = collection_api(&state, &name)?;
    let m = &api.model;
    let mut body = json_body(&headers, &bytes)?;
    let errors = api.create.errors(&body, "");
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }
    let mut data = take_object(&mut body, "data");
    let parent_id = body.get("parent_id").and_then(Value::as_str).map(str::to_owned);
    let slug = ensure_slug(m, &mut data)?;
    check(m, &data)?;
    let id = sintera_core::entry::new_id();
    let e = state
        .store()
        .create_entry(NewEntry {
            id: id.clone(),
            collection: m.name.clone(),
            slug,
            data,
            tree: m.is_tree(),
            parent_id,
            by: actor.id,
            at: sintera_core::time::now(),
        })
        .await
        .map_err(|e| store_error(m, e))?;
    let location = state.url(&format!("/admin/api/collections/{}/entries/{id}", m.name));
    Ok(entry_response(StatusCode::CREATED, m, &e, Some(location)))
}

async fn load(state: &AppState, m: &Model, id: &str) -> Result<Entry, ApiError> {
    state
        .store()
        .get_entry(&m.name, Lookup::Id(id))
        .await?
        .ok_or_else(|| ApiError::not_found("no such entry"))
}

pub async fn get_entry(
    State(state): State<AppState>,
    _actor: Actor,
    Path((name, id)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    let api = collection_api(&state, &name)?;
    let e = load(&state, &api.model, &id).await?;
    Ok(entry_response(StatusCode::OK, &api.model, &e, None))
}

pub async fn update_entry(
    State(state): State<AppState>,
    Actor(actor): Actor,
    Path((name, id)): Path<(String, String)>,
    headers: HeaderMap,
    bytes: Bytes,
) -> Result<Response, ApiError> {
    let api = collection_api(&state, &name)?;
    let m = &api.model;
    let expected = if_match(&headers)?;
    let mut body = json_body(&headers, &bytes)?;
    let errors = api.patch.errors(&body, "");
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }
    let current = load(&state, m, &id).await?;
    if let Some(rev) = expected
        && rev != current.rev
    {
        return Err(ApiError::conflict(admin_entry(m, &current)));
    }
    let mut data = current.data.clone();
    merge_data(&mut data, take_object(&mut body, "data"));
    let parent_id = if m.is_tree() {
        body.as_object()
            .and_then(|o| o.get("parent_id"))
            .map(|v| v.as_str().map(str::to_owned))
    } else {
        None
    };
    let slug = ensure_slug(m, &mut data)?;
    check(m, &data)?;
    let e = state
        .store()
        .update_entry(EntryUpdate {
            collection: m.name.clone(),
            id,
            // Without If-Match, still refuse to overwrite a save that landed since we loaded.
            expected_rev: Some(current.rev),
            data,
            slug,
            tree: m.is_tree(),
            parent_id,
            by: actor.id,
            at: sintera_core::time::now(),
        })
        .await
        .map_err(|e| store_error(m, e))?;
    Ok(entry_response(StatusCode::OK, m, &e, None))
}

pub async fn delete_entry(
    State(state): State<AppState>,
    _actor: Actor,
    Path((name, id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    let api = collection_api(&state, &name)?;
    let expected = if_match(&headers)?;
    state
        .store()
        .delete_entry(&api.model.name, &id, expected)
        .await
        .map_err(|e| store_error(&api.model, e))?;
    Ok(StatusCode::NO_CONTENT)
}

async fn publish(state: &AppState, m: &Model, e: Entry, expected: Option<i64>, by: &str) -> Result<Response, ApiError> {
    if let Some(rev) = expected
        && rev != e.rev
    {
        return Err(ApiError::conflict(admin_entry(m, &e)));
    }
    check(m, &e.data)?;
    let e = state
        .store()
        .publish_entry(&m.name, &e.id, e.rev, by, &sintera_core::time::now())
        .await
        .map_err(|err| store_error(m, err))?;
    Ok(entry_response(StatusCode::OK, m, &e, None))
}

pub async fn publish_entry(
    State(state): State<AppState>,
    Actor(actor): Actor,
    Path((name, id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let api = collection_api(&state, &name)?;
    let expected = if_match(&headers)?;
    let e = load(&state, &api.model, &id).await?;
    publish(&state, &api.model, e, expected, &actor.id).await
}

pub async fn unpublish_entry(
    State(state): State<AppState>,
    Actor(actor): Actor,
    Path((name, id)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    let api = collection_api(&state, &name)?;
    let e = state
        .store()
        .unpublish_entry(&api.model.name, &id, &actor.id, &sintera_core::time::now())
        .await
        .map_err(|e| store_error(&api.model, e))?;
    Ok(entry_response(StatusCode::OK, &api.model, &e, None))
}

async fn load_singleton(state: &AppState, m: &Model) -> Result<Entry, ApiError> {
    state
        .store()
        .get_entry(&m.name, Lookup::Singleton)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("`{}` has not been saved yet", m.name)))
}

pub async fn get_singleton(
    State(state): State<AppState>,
    _actor: Actor,
    Path(name): Path<String>,
) -> Result<Response, ApiError> {
    let api = singleton_api(&state, &name)?;
    let e = load_singleton(&state, &api.model).await?;
    Ok(entry_response(StatusCode::OK, &api.model, &e, None))
}

pub async fn put_singleton(
    State(state): State<AppState>,
    Actor(actor): Actor,
    Path(name): Path<String>,
    headers: HeaderMap,
    bytes: Bytes,
) -> Result<Response, ApiError> {
    let api = singleton_api(&state, &name)?;
    let m = &api.model;
    let expected = if_match(&headers)?;
    let mut body = json_body(&headers, &bytes)?;
    let errors = api.put.errors(&body, "");
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }
    let data = take_object(&mut body, "data");
    check(m, &data)?;
    let (e, created) = state
        .store()
        .put_singleton(SingletonPut {
            collection: m.name.clone(),
            expected_rev: expected,
            data,
            by: actor.id,
            at: sintera_core::time::now(),
        })
        .await
        .map_err(|e| store_error(m, e))?;
    Ok(entry_response(
        if created { StatusCode::CREATED } else { StatusCode::OK },
        m,
        &e,
        None,
    ))
}

pub async fn publish_singleton(
    State(state): State<AppState>,
    Actor(actor): Actor,
    Path(name): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let api = singleton_api(&state, &name)?;
    let expected = if_match(&headers)?;
    let e = load_singleton(&state, &api.model).await?;
    publish(&state, &api.model, e, expected, &actor.id).await
}

pub async fn unpublish_singleton(
    State(state): State<AppState>,
    Actor(actor): Actor,
    Path(name): Path<String>,
) -> Result<Response, ApiError> {
    let api = singleton_api(&state, &name)?;
    let e = load_singleton(&state, &api.model).await?;
    let e = state
        .store()
        .unpublish_entry(&api.model.name, &e.id, &actor.id, &sintera_core::time::now())
        .await
        .map_err(|err| store_error(&api.model, err))?;
    Ok(entry_response(StatusCode::OK, &api.model, &e, None))
}
