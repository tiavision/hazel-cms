//! The admin API (`/admin/api`): drafts, publishing and models.
//!
//! Every handler takes an [`Access`] (401 without a caller) and asks it for its [`Action`]
//! (403 when the role or API key scope does not allow it).

use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, RawQuery, State};
use axum::response::{IntoResponse, Response};
use hazel_cms_core::{Entry, FieldError, Model, merge_data, slug_is_spelled_out, slugify};
use hazel_cms_store::{
    DeriveFn, EntryDelete, EntryUpdate, Lookup, MdFn, NewEntry, SharedFields, SingletonPut, StoreError,
};
use http::{HeaderMap, HeaderValue, StatusCode, header};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use utoipa::ToSchema;

use crate::auth::{Access, Action};
use crate::body::{if_match, json_body};
use crate::entry_json::admin_entry;
use crate::error::ApiError;
use crate::listing;
use crate::locales::{LocaleParams, add_locales};
use crate::public::cached;
use crate::state::{AppState, ModelApi};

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
    /// Whether entries have a version per language.
    pub localized: bool,
    /// The languages entries of this model can have, the default first; empty unless `localized`.
    pub locales: Vec<String>,
    /// Whether each person has entries of their own that nobody else sees, unless they make one public.
    pub personal: bool,
    /// Whether each space has entries of its own: everyone's personal space and the shared ones.
    pub spaces: bool,
    /// Whether people who edit an entry at the same time share one text (`…/entries/{id}/live`): not where the entry
    /// has content blocks.
    pub live: bool,
    /// Whether the model has a preview page for drafts (`x-cms-preview-url`, public models).
    pub preview: bool,
    /// The compiled JSON Schema (draft 2020-12) of the entry data, with `x-cms-*` keywords.
    #[schema(value_type = Object)]
    pub schema: Value,
    /// Whether the model was created through this API (stored in the database), so admins can
    /// change it while the CMS runs. Models from files are changed in their file.
    pub stored: bool,
    /// The definition of a stored model, the same shape as a model file; `null` for models from
    /// files.
    #[schema(value_type = Object, nullable)]
    pub definition: Option<Value>,
    /// Changes with the definition of a stored model: send it as `If-Match` to change the one you
    /// read. `null` for models from files.
    #[schema(nullable)]
    pub version: Option<String>,
    /// With `?counts=true`: how many entries the model has, each counted once however many
    /// languages it has. Left out for models kept in people's spaces.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entries: Option<u64>,
}

#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ModelParams {
    /// Also say how many entries each model has.
    #[serde(default)]
    pub counts: bool,
}

/// What [`ModelInfo::version`] says for a definition.
pub(crate) fn definition_version(definition: &Value) -> String {
    use sha2::Digest;
    let hash = sha2::Sha256::digest(definition.to_string());
    hash[..8].iter().map(|b| format!("{b:02x}")).collect()
}

/// Fills in [`ModelInfo::entries`].
async fn count_entries(state: &AppState, items: &mut [ModelInfo]) -> Result<(), ApiError> {
    let names: Vec<String> = items
        .iter()
        .filter(|m| !m.personal && !m.spaces)
        .map(|m| m.name.clone())
        .collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let counts = state.store().count_entries(&names).await?;
    for m in items {
        m.entries = counts.get(&m.name).map(|c| c.entries);
    }
    Ok(())
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ModelList {
    pub items: Vec<ModelInfo>,
    /// The content languages, the default first; empty when none are configured.
    pub locales: Vec<String>,
}

pub(crate) fn model_info(state: &AppState, m: &Model, definition: Option<&Value>) -> ModelInfo {
    let locales = state.locales();
    ModelInfo {
        name: m.name.clone(),
        label: m.label.clone(),
        kind: m.kind.as_str().to_owned(),
        title_field: m.title_field.clone(),
        slug_field: m.slug_field.clone(),
        public: m.public,
        localized: m.localized,
        personal: m.personal,
        spaces: m.spaces,
        locales: if m.localized { locales.to_vec() } else { Vec::new() },
        live: state.live_editing() && crate::live::any_live(m),
        preview: m.public && m.has_preview(),
        schema: m.schema.clone(),
        stored: definition.is_some(),
        definition: definition.cloned(),
        version: definition.map(definition_version),
        entries: None,
    }
}

/// The admin OpenAPI spec. It names every model, so it needs a sign-in, unlike the public one.
#[utoipa::path(
    get,
    path = "/admin/api/openapi.json",
    operation_id = "getAdminOpenApi",
    tags = ["Spec"],
    responses(
        (status = 200, description = "This OpenAPI document", body = serde_json::Value),
        (status = 304, description = "Not modified"),
        (status = 401, description = "Not signed in", body = crate::error::UnauthenticatedBody),
        (status = 403, description = "Not allowed for this role or key", body = crate::error::ErrorBody),
    )
)]
pub async fn openapi(State(state): State<AppState>, access: Access, headers: HeaderMap) -> Result<Response, ApiError> {
    access.require(Action::ReadModels)?;
    let spec = state.admin_spec();
    Ok(cached(&headers, spec.json.clone(), &spec.etag))
}

/// All models the caller may read.
#[utoipa::path(
    get,
    path = "/admin/api/models",
    operation_id = "listModels",
    tags = ["Models"],
    params(ModelParams),
    responses(
        (status = 200, description = "Every model the caller may read", body = ModelList),
        (status = 400, description = "Bad query", body = crate::error::ErrorBody),
        (status = 401, description = "Not signed in", body = crate::error::UnauthenticatedBody),
        (status = 403, description = "Not allowed for this role or key", body = crate::error::ErrorBody),
    )
)]
pub async fn list_models(
    State(state): State<AppState>,
    access: Access,
    params: Result<Query<ModelParams>, QueryRejection>,
) -> Result<Json<ModelList>, ApiError> {
    access.require(Action::ReadModels)?;
    let Query(params) = params.map_err(|e| ApiError::bad_request(e.body_text()))?;
    let current = state.models();
    let mut items: Vec<ModelInfo> = state
        .readable_models(&access)
        .iter()
        .map(|m| model_info(&state, m, current.definition(&m.name)))
        .collect();
    if params.counts {
        count_entries(&state, &mut items).await?;
    }
    Ok(Json(ModelList {
        items,
        locales: state.locales().to_vec(),
    }))
}

/// One model.
#[utoipa::path(
    get,
    path = "/admin/api/models/{name}",
    operation_id = "getModel",
    tags = ["Models"],
    params(("name" = String, Path, description = "Model name"), ModelParams),
    responses(
        (status = 200, description = "The model", body = ModelInfo),
        (status = 400, description = "Bad query", body = crate::error::ErrorBody),
        (status = 401, description = "Not signed in", body = crate::error::UnauthenticatedBody),
        (status = 403, description = "Not allowed for this role or key", body = crate::error::ErrorBody),
        (status = 404, description = "No such model", body = crate::error::ErrorBody),
    )
)]
pub async fn get_model(
    State(state): State<AppState>,
    access: Access,
    Path(name): Path<String>,
    params: Result<Query<ModelParams>, QueryRejection>,
) -> Result<Json<ModelInfo>, ApiError> {
    access.require(Action::ReadModels)?;
    let Query(params) = params.map_err(|e| ApiError::bad_request(e.body_text()))?;
    let m = state
        .models()
        .get(&name)
        .cloned()
        .ok_or_else(|| ApiError::not_found(format!("no model `{name}`")))?;
    access.require(Action::Read { collection: &m.name })?;
    let m = &state.bind(&m, &access).ok_or_else(|| personal_needs_person(&name))?;
    let mut info = [model_info(&state, m, state.models().definition(&m.name))];
    if params.counts {
        count_entries(&state, &mut info).await?;
    }
    let [info] = info;
    Ok(Json(info))
}

fn personal_needs_person(name: &str) -> ApiError {
    ApiError::forbidden(
        "personal",
        format!("`{name}` is kept in people's spaces: only a signed-in person has entries there"),
    )
}

/// A collection as `access` works on it. One that is kept in spaces is bound to the space, so
/// everything done through its model reaches the entries of that space only. In a space, there are
/// no other collections.
pub(crate) fn collection_api(state: &AppState, access: &Access, name: &str) -> Result<ModelApi, ApiError> {
    let mut api = state
        .api(name)
        .filter(|a| !a.model.is_singleton())
        .ok_or_else(|| ApiError::not_found(format!("no collection `{name}`")))?;
    let here = state.bind(&api.model, access);
    api.model = match &access.space {
        Some(_) => here
            .filter(|m| m.is_scoped())
            .ok_or_else(|| ApiError::not_found(format!("this space has no collection `{name}`")))?,
        None => here.ok_or_else(|| personal_needs_person(name))?,
    };
    Ok(api)
}

/// Only a model with an address for it has entries of spaces that everyone may read.
fn may_be_shared(m: &Model) -> Result<(), ApiError> {
    if m.is_shareable() {
        return Ok(());
    }
    Err(ApiError::forbidden(
        "not_shareable",
        format!(
            "entries of `{}` cannot be made public one by one: it has no `x-cms-share-url`",
            m.name
        ),
    ))
}

/// Scheduled publishing is for the collections of the whole CMS.
pub(crate) fn may_be_scheduled(m: &Model) -> Result<(), ApiError> {
    if m.is_scoped() {
        return Err(ApiError::forbidden(
            "personal",
            format!(
                "entries of `{}` are kept in people's spaces and cannot be scheduled",
                m.name
            ),
        ));
    }
    Ok(())
}

pub(crate) fn singleton_api(state: &AppState, name: &str) -> Result<ModelApi, ApiError> {
    state
        .api(name)
        .filter(|a| a.model.is_singleton())
        .ok_or_else(|| ApiError::not_found(format!("no singleton `{name}`")))
}

/// An entry response with `ETag: "<rev>"`, so it can be sent back as `If-Match`. A localized
/// entry lists its language variants in `locales`.
pub(crate) async fn entry_response(
    state: &AppState,
    status: StatusCode,
    m: &Model,
    e: &Entry,
    location: Option<String>,
) -> Result<Response, ApiError> {
    let mut v = [admin_entry(m, e)];
    add_locales(state, m, &mut v, false).await?;
    let [v] = v;
    let mut res = (status, Json(v)).into_response();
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
    Ok(res)
}

/// Values of a localized model's shared fields in `data`, for the other variants (a shared
/// field missing from `data` is removed there too).
pub(crate) fn shared_fields(state: &AppState, m: &Model, data: &Map<String, Value>) -> SharedFields {
    let values: Map<String, Value> = m
        .shared_fields()
        .into_iter()
        .map(|f| (f.to_owned(), data.get(f).cloned().unwrap_or(Value::Null)))
        .collect();
    let mode = state.search_mode();
    let model = state.models().get(&m.name).cloned();
    let derive = model.clone().map(|m| -> DeriveFn {
        Arc::new(move |locale: &str, data: &Map<String, Value>| crate::wiki::derive(mode, &m, locale, data))
    });
    let md = model.map(|m| -> MdFn { Arc::new(move |data: &Map<String, Value>| crate::wiki::md_trees(&m, data)) });
    SharedFields { values, derive, md }
}

/// The publish that is due would put a change to this draft online unreviewed.
fn not_scheduled(e: &Entry) -> Result<(), ApiError> {
    match &e.publish_at {
        Some(at) => Err(ApiError::forbidden(
            "scheduled",
            format!("this entry is scheduled to be published at {at}; ask an editor to change it or to cancel that"),
        )),
        None => Ok(()),
    }
}

/// Refuses a move of a page that is published, in any language, to a key for drafts only: the order among its
/// siblings is not kept with the published copy, so readers would see it at once.
pub(crate) async fn check_move(state: &AppState, access: &Access, m: &Model, id: &str) -> Result<(), ApiError> {
    if !access.drafts_only(&m.name) {
        return Ok(());
    }
    let variants = state.store().entry_variants(m.key(), id).await?;
    if variants.iter().any(|v| v.published.is_some()) {
        return Err(ApiError::forbidden(
            "published",
            "this page is published, and moving it would show at once; an API key for drafts only cannot do that",
        ));
    }
    Ok(())
}

/// [`check_reach`] for a singleton, whose version in `locale` may not exist yet.
pub(crate) async fn check_singleton_reach(
    state: &AppState,
    access: &Access,
    m: &Model,
    locale: &str,
    shared: &SharedFields,
) -> Result<(), ApiError> {
    if access.check(Action::Publish { collection: &m.name }).is_ok() {
        return Ok(());
    }
    let locales = if m.localized {
        state.locales().to_vec()
    } else {
        vec![locale.to_owned()]
    };
    for l in locales {
        if let Some(e) = state.store().get_entry(m.key(), &l, Lookup::Singleton).await?
            && (l == locale || shared.apply(&e.data) != e.data)
        {
            not_scheduled(&e)?;
        }
    }
    Ok(())
}

/// Keeps a caller who may not publish (an author, an API key for drafts only) within their own work. Refuses a change to
/// - a version that is scheduled: the publish that is due would put it online unreviewed;
/// - versions in other languages that belong to someone else, which shared fields, the type
///   and the place in the tree (`whole`: one of the latter two changes) also write to.
pub(crate) async fn check_reach(
    state: &AppState,
    access: &Access,
    m: &Model,
    current: &Entry,
    shared: &SharedFields,
    whole: bool,
) -> Result<(), ApiError> {
    if access.check(Action::Publish { collection: &m.name }).is_ok() {
        return Ok(());
    }
    not_scheduled(current)?;
    if !m.localized || (!whole && shared.values.is_empty()) {
        return Ok(());
    }
    for v in state.store().entry_variants(m.key(), &current.id).await? {
        if v.row_id == current.row_id || (!whole && shared.apply(&v.data) == v.data) {
            continue;
        }
        let update = Action::Update {
            collection: &m.name,
            owner: &v.created_by,
        };
        if access.check(update).is_err() {
            return Err(ApiError::forbidden(
                "shared_with_others",
                format!(
                    "this also changes the `{}` version, which belongs to someone else; ask an editor",
                    v.locale
                ),
            ));
        }
        not_scheduled(&v)?;
    }
    Ok(())
}

pub(crate) fn store_error(m: &Model, e: StoreError) -> ApiError {
    match e {
        StoreError::Conflict(current) => ApiError::conflict(admin_entry(m, &current)),
        StoreError::Duplicate(_) => {
            let field = m.slug_field.as_deref().unwrap_or("slug");
            let msg = if m.is_tree() {
                "another page under the same parent already uses this slug"
            } else {
                "another entry already uses this slug"
            };
            ApiError::coded_field(format!("/data/{field}"), "taken", msg)
        }
        other => other.into(),
    }
}

/// Fills an empty slug from the title, and reads the slug back.
///
/// A title without a letter or digit for it (emoji, another script, punctuation) gives a slug that is
/// only approximate, at worst `page` or `entry`. [`free_slug`] keeps those apart.
pub(crate) fn ensure_slug(m: &Model, data: &mut Map<String, Value>) -> Result<Option<String>, ApiError> {
    let Some(slug_field) = &m.slug_field else {
        return Ok(None);
    };
    let current = data.get(slug_field).and_then(Value::as_str).unwrap_or("");
    if current.is_empty() {
        let title = title_of(m, data);
        let mut slug = slugify(title);
        if slug.is_empty() {
            if title.trim().is_empty() {
                return Err(ApiError::field(
                    format!("/data/{slug_field}"),
                    "enter a slug; none could be made from the title",
                ));
            }
            slug = if m.is_tree() { "page" } else { "entry" }.to_owned();
        }
        data.insert(slug_field.clone(), Value::String(slug));
    }
    Ok(data.get(slug_field).and_then(Value::as_str).map(str::to_owned))
}

fn title_of<'a>(m: &Model, data: &'a Map<String, Value>) -> &'a str {
    m.title_field
        .as_ref()
        .and_then(|t| data.get(t))
        .and_then(Value::as_str)
        .unwrap_or("")
}

/// [`ensure_slug`] for a new entry. A slug that is only approximate gets a number when another
/// entry there has it (`page-2`): the titles may well differ, and nobody chose the slug. A slug
/// that was given or is in the title's own letters is refused by the store when it is taken.
async fn free_slug(
    state: &AppState,
    m: &Model,
    locale: &str,
    parent_id: Option<&str>,
    data: &mut Map<String, Value>,
) -> Result<Option<String>, ApiError> {
    let given = m
        .slug_field
        .as_ref()
        .and_then(|f| data.get(f))
        .and_then(Value::as_str)
        .is_some_and(|s| !s.is_empty());
    let slug = ensure_slug(m, data)?;
    let (Some(field), Some(base)) = (&m.slug_field, &slug) else {
        return Ok(slug);
    };
    if given || !slug_is_spelled_out(title_of(m, data)) {
        return Ok(slug);
    }
    let above = match parent_id.filter(|_| m.is_tree()) {
        Some(id) => match state.store().get_entry(m.key(), locale, Lookup::Id(id)).await? {
            Some(Entry { path: Some(p), .. }) => format!("{p}/"),
            // No such parent: creating the entry says so.
            _ => return Ok(slug),
        },
        None => String::new(),
    };
    for n in 1..=MAX_NUMBERED {
        let slug = numbered(m, base, n);
        let path = format!("{above}{slug}");
        let at = if m.is_tree() {
            Lookup::Path(&path)
        } else {
            Lookup::Slug(&slug)
        };
        if state.store().get_entry(m.key(), locale, at).await?.is_none() {
            data.insert(field.clone(), Value::String(slug.clone()));
            return Ok(Some(slug));
        }
    }
    Ok(slug)
}

/// `slug` with the number `n`, from 2 on. It is cut where the slug field would not take it with the number.
pub(crate) fn numbered(m: &Model, slug: &str, n: u32) -> String {
    if n == 1 {
        return slug.to_owned();
    }
    let number = format!("-{n}");
    let max = m
        .slug_field
        .as_ref()
        .and_then(|f| m.field(f)?.schema.get("maxLength")?.as_u64())
        .map_or(usize::MAX, |max| usize::try_from(max).unwrap_or(usize::MAX));
    let cut: String = slug.chars().take(max.saturating_sub(number.len())).collect();
    match cut.trim_end_matches('-') {
        // No room for a number: the check of the entry, or the next save, says so.
        "" => format!("{slug}{number}"),
        cut => format!("{cut}{number}"),
    }
}

/// How many entries with the same spelled-out slug get a number.
const MAX_NUMBERED: u32 = 200;

pub(crate) fn check(m: &Model, data: &Map<String, Value>) -> Result<(), ApiError> {
    let errors: Vec<FieldError> = m.validate(&Value::Object(data.clone()), "/data");
    if errors.is_empty() {
        Ok(())
    } else {
        Err(ApiError::validation(errors))
    }
}

/// The edit summary of a save (`message`), trimmed; empty is none.
pub(crate) fn take_message(body: &mut Value) -> Option<String> {
    body.get_mut("message")
        .map(Value::take)
        .and_then(|v| v.as_str().map(|s| s.trim().to_owned()))
        .filter(|s| !s.is_empty())
}

fn take_object(body: &mut Value, key: &str) -> Map<String, Value> {
    match body.get_mut(key).map(Value::take) {
        Some(Value::Object(o)) => o,
        _ => Map::new(),
    }
}

pub async fn list_entries(
    State(state): State<AppState>,
    access: Access,
    Path(name): Path<String>,
    RawQuery(query): RawQuery,
) -> Result<Json<Value>, ApiError> {
    let api = collection_api(&state, &access, &name)?;
    let m = &api.model;
    access.require(Action::Read { collection: &m.name })?;
    let mut parsed = listing::parse(m, query.as_deref(), true, state.time_zone())?;
    parsed.resolve_locale(&state, m)?;
    let drafts = access.sees_drafts();
    if !drafts {
        parsed.query.source = hazel_cms_store::Source::Published;
        // They see when it was published as `updated_at`; when the draft was saved is not for them.
        if let hazel_cms_store::SortKey::Column(c) = &mut parsed.query.sort.key
            && c == "updated_at"
        {
            *c = "published_at".to_owned();
        }
    }
    let page = state.store().list_entries(&parsed.query).await?;
    let mut items: Vec<Value> = page
        .items
        .iter()
        .filter_map(|e| {
            let shown = if drafts { e.clone() } else { e.as_published()? };
            let mut v = admin_entry(m, &shown);
            // Each item's own cursor: the page after it. Lets a client page from any row.
            let pos = hazel_cms_store::Position {
                value: hazel_cms_store::sort_value(e, &parsed.query.sort.key, parsed.query.source),
                id: e.row_id.clone(),
            };
            v["cursor"] = json!(listing::encode_cursor(&parsed.sort, &pos));
            if let Some(fields) = &parsed.fields {
                v["data"] = Value::Object(
                    shown
                        .data
                        .iter()
                        .filter(|(k, _)| fields.contains(k))
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect(),
                );
            }
            Some(v)
        })
        .collect();
    add_locales(&state, m, &mut items, false).await?;
    if !drafts {
        hide_draft_locales(&mut items);
    }
    let next = page.next.map(|p| listing::encode_cursor(&parsed.sort, &p));
    Ok(Json(json!({ "items": items, "next": next })))
}

pub async fn create_entry(
    State(state): State<AppState>,
    access: Access,
    Path(name): Path<String>,
    lp: LocaleParams,
    AndPublish(and_publish): AndPublish,
    headers: HeaderMap,
    bytes: Bytes,
) -> Result<Response, ApiError> {
    let api = collection_api(&state, &access, &name)?;
    let m = &api.model;
    access.require(Action::Create { collection: &m.name })?;
    if and_publish {
        access.require(Action::Publish { collection: &m.name })?;
    }
    let locale = lp.resolve(&state, m)?;
    let mut body = json_body(&headers, &bytes)?;
    let errors = api.create.errors(&body, "");
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }
    let mut data = take_object(&mut body, "data");
    let message = take_message(&mut body);
    let parent_id = body.get("parent_id").and_then(Value::as_str).map(str::to_owned);
    let requested = crate::page_types::requested(m, &body)?;
    let at = if requested.is_some() { "/type" } else { "/parent_id" };
    let page_type = requested.or_else(|| m.default_type().map(str::to_owned));
    crate::page_types::check_place(&state, m, parent_id.as_deref(), &locale, page_type.as_deref(), at).await?;
    let slug = free_slug(&state, m, &locale, parent_id.as_deref(), &mut data).await?;
    crate::page_types::check(m, page_type.as_deref(), &data)?;
    crate::media::check_media_fields(&state, m, &data).await?;
    crate::wiki::prepare_save(&state, Some(&access), m, &locale, &mut data).await?;
    crate::media::check_media_reach(&state, &access, &data).await?;
    let (derived, publish) = derive_to_save(&state, m, &locale, &data, and_publish, false).await?;
    let id = hazel_cms_core::entry::new_id();
    let e = state
        .store()
        .create_entry(NewEntry {
            id: id.clone(),
            locale: locale.clone(),
            collection: m.key().to_owned(),
            slug,
            data,
            tree: m.is_tree(),
            parent_id,
            page_type,
            by: access.id.clone(),
            at: hazel_cms_core::time::now(),
            revision: state.revision_meta(m, &access, message),
            derived,
            publish,
        })
        .await
        .map_err(|e| store_error(m, e))?;
    state
        .audit(&access.id, "entry.create", Some(&m.name), Some(&e.id), None)
        .await;
    audit_published_too(&state, m, &e, and_publish, &access.id).await;
    let location = state.url(&format!("{}/{id}", crate::spaces::entries_path(m)));
    entry_response(&state, StatusCode::CREATED, m, &e, Some(location)).await
}

fn not_translated(locale: &str, have: &[String]) -> ApiError {
    ApiError {
        status: StatusCode::NOT_FOUND,
        body: json!({
            "code": "not_translated",
            "message": format!("this entry has no `{locale}` version yet; it exists in: {}", have.join(", ")),
            "locales": have,
        }),
    }
}

/// An entry's variant in `locale`. A localized entry that exists in other languages only is a
/// 404 with the code `not_translated` and the languages it has.
pub(crate) async fn load(state: &AppState, m: &Model, id: &str, locale: &str) -> Result<Entry, ApiError> {
    if let Some(e) = state.store().get_entry(m.key(), locale, Lookup::Id(id)).await? {
        return Ok(e);
    }
    if m.localized {
        let have: Vec<String> = state
            .store()
            .entry_variants(m.key(), id)
            .await?
            .into_iter()
            .map(|e| e.locale)
            .collect();
        if !have.is_empty() {
            return Err(not_translated(locale, &have));
        }
    }
    Err(ApiError::not_found("no such entry"))
}

/// [`load`] for someone who reads the entry: without its draft, for those who do not see any (see
/// [`Access::sees_drafts`]). Then it is not found while nothing of it is published.
pub(crate) async fn load_to_read(
    state: &AppState,
    access: &Access,
    m: &Model,
    id: &str,
    locale: &str,
) -> Result<Entry, ApiError> {
    if access.sees_drafts() {
        return load(state, m, id, locale).await;
    }
    let variants = state.store().entry_variants(m.key(), id).await?;
    let published: Vec<Entry> = variants.iter().filter_map(Entry::as_published).collect();
    let have: Vec<String> = published.iter().map(|e| e.locale.clone()).collect();
    match published.into_iter().find(|e| e.locale == locale) {
        Some(e) => Ok(e),
        None if m.localized && !have.is_empty() => Err(not_translated(locale, &have)),
        None => Err(ApiError::not_found("no such entry")),
    }
}

pub async fn get_entry(
    State(state): State<AppState>,
    access: Access,
    Path((name, id)): Path<(String, String)>,
    lp: LocaleParams,
) -> Result<Response, ApiError> {
    let api = collection_api(&state, &access, &name)?;
    access.require(Action::Read {
        collection: &api.model.name,
    })?;
    let locale = lp.resolve(&state, &api.model)?;
    let e = load_to_read(&state, &access, &api.model, &id, &locale).await?;
    if access.sees_drafts() {
        return entry_response(&state, StatusCode::OK, &api.model, &e, None).await;
    }
    let mut v = [admin_entry(&api.model, &e)];
    add_locales(&state, &api.model, &mut v, false).await?;
    hide_draft_locales(&mut v);
    let [v] = v;
    Ok(Json(v).into_response())
}

/// Leaves of the languages of entries those that are published, for who does not see drafts.
fn hide_draft_locales(items: &mut [Value]) {
    for v in items {
        if let Some(locales) = v.get_mut("locales").and_then(Value::as_array_mut) {
            locales.retain(|l| l["status"] == "published");
            for l in locales {
                l["changed"] = json!(false);
            }
        }
    }
}

/// Body of `POST …/entries/{id}/translations`.
#[derive(Debug, serde::Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct TranslateBody {
    /// The language of the new variant.
    pub locale: String,
    /// The language to copy the draft from (default: the default language, else any).
    #[serde(default)]
    pub from: Option<String>,
}

/// Starts a localized entry's variant in another language as a copy of an existing variant's
/// draft (same slug, parent and type), to be translated and published on its own.
pub async fn translate_entry(
    State(state): State<AppState>,
    access: Access,
    Path((name, id)): Path<(String, String)>,
    headers: HeaderMap,
    bytes: Bytes,
) -> Result<Response, ApiError> {
    let api = collection_api(&state, &access, &name)?;
    let m = &api.model;
    access.require(Action::Create { collection: &m.name })?;
    if !m.localized {
        return Err(ApiError::not_found(format!("`{}` is not localized", m.name)));
    }
    let body = json_body(&headers, &bytes)?;
    if !body.is_object() {
        return Err(ApiError::field("", "the body must be an object"));
    }
    let body: TranslateBody =
        serde_json::from_value(body).map_err(|e| ApiError::field("", format!("invalid body: {e}")))?;
    if !state.locales().contains(&body.locale) {
        return Err(ApiError::field(
            "/locale",
            format!(
                "`{}` is not one of the languages: {}",
                body.locale,
                state.locales().join(", ")
            ),
        ));
    }
    let variants = state.store().entry_variants(m.key(), &id).await?;
    if variants.is_empty() {
        return Err(ApiError::not_found("no such entry"));
    }
    if variants.iter().any(|v| v.locale == body.locale) {
        return Err(ApiError::field(
            "/locale",
            format!("this entry already has a `{}` version", body.locale),
        ));
    }
    let source = match &body.from {
        Some(f) => variants
            .iter()
            .find(|v| &v.locale == f)
            .ok_or_else(|| ApiError::field("/from", format!("this entry has no `{f}` version")))?,
        None => variants
            .iter()
            .find(|v| v.locale == state.default_locale())
            .unwrap_or(&variants[0]),
    };
    let mut data = source.data.clone();
    let page_type = m.type_or_default(source.page_type.as_deref());
    crate::page_types::check_place(
        &state,
        m,
        source.parent_id.as_deref(),
        &body.locale,
        page_type.as_deref(),
        "/locale",
    )
    .await?;
    let slug = ensure_slug(m, &mut data)?;
    crate::wiki::prepare_save(&state, Some(&access), m, &body.locale, &mut data).await?;
    let derived = crate::wiki::derive(state.search_mode(), m, &body.locale, &data);
    let e = state
        .store()
        .create_entry(NewEntry {
            id: id.clone(),
            locale: body.locale.clone(),
            collection: m.key().to_owned(),
            slug,
            data,
            tree: m.is_tree(),
            parent_id: source.parent_id.clone(),
            page_type,
            by: access.id.clone(),
            at: hazel_cms_core::time::now(),
            revision: state.revision_meta(m, &access, Some(format!("Translated from {}", source.locale))),
            derived,
            publish: None,
        })
        .await
        .map_err(|e| match e {
            StoreError::ParentNotFound => ApiError::field(
                "/locale",
                format!(
                    "the parent page has no `{}` version yet; translate it first",
                    body.locale
                ),
            ),
            e => store_error(m, e),
        })?;
    state
        .audit(
            &access.id,
            "entry.translate",
            Some(&m.name),
            Some(&e.id),
            Some(json!({ "locale": e.locale, "from": source.locale })),
        )
        .await;
    let location = state.url(&format!("{}/{id}?locale={}", crate::spaces::entries_path(m), e.locale));
    entry_response(&state, StatusCode::CREATED, m, &e, Some(location)).await
}

pub async fn update_entry(
    State(state): State<AppState>,
    access: Access,
    Path((name, id)): Path<(String, String)>,
    lp: LocaleParams,
    AndPublish(and_publish): AndPublish,
    headers: HeaderMap,
    bytes: Bytes,
) -> Result<Response, ApiError> {
    let api = collection_api(&state, &access, &name)?;
    let m = &api.model;
    access.require(Action::Read { collection: &m.name })?;
    let expected = if_match(&headers)?;
    let mut body = json_body(&headers, &bytes)?;
    let errors = api.patch.errors(&body, "");
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }
    let locale = lp.resolve(&state, m)?;
    let current = load(&state, m, &id, &locale).await?;
    access.require(Action::Update {
        collection: &m.name,
        owner: &current.created_by,
    })?;
    if and_publish {
        access.require(Action::Publish { collection: &m.name })?;
    }
    crate::spaces::require_revision(m, expected)?;
    if let Some(rev) = expected
        && rev != current.rev
    {
        return Err(ApiError::conflict(admin_entry(m, &current)));
    }
    let mut data = current.data.clone();
    merge_data(&mut data, take_object(&mut body, "data"));
    let message = take_message(&mut body);
    let parent_id = if m.is_tree() {
        body.as_object()
            .and_then(|o| o.get("parent_id"))
            .map(|v| v.as_str().map(str::to_owned))
    } else {
        None
    };
    let page_type = crate::page_types::requested(m, &body)?;
    let save = Save {
        data,
        parent_id,
        page_type,
        message,
        also_by: Vec::new(),
        publish: and_publish,
    };
    let e = save_draft(&state, &access, m, &current, save).await?;
    entry_response(&state, StatusCode::OK, m, &e, None).await
}

/// A new state of an entry's draft.
pub(crate) struct Save {
    /// Every field.
    pub data: Map<String, Value>,
    /// Where a page moves to; `None` leaves it where it is.
    pub parent_id: Option<Option<String>>,
    /// `None` leaves the type.
    pub page_type: Option<String>,
    pub message: Option<String>,
    /// Who else typed it (live editing).
    pub also_by: Vec<String>,
    /// Publishes it, too. The caller has checked that `access` may.
    pub publish: bool,
}

/// Checks and saves a draft as a new revision of `current`, which must be as it is stored. The caller has checked that
/// `access` may update the entry.
pub(crate) async fn save_draft(
    state: &AppState,
    access: &Access,
    m: &Model,
    current: &Entry,
    save: Save,
) -> Result<Entry, ApiError> {
    let Save {
        mut data,
        parent_id,
        page_type,
        message,
        also_by,
        publish: and_publish,
    } = save;
    let old_type = m.type_or_default(current.page_type.as_deref());
    let page_type = page_type.or_else(|| old_type.clone());
    if page_type != old_type {
        // Fields the new type lacks go; the revision before keeps them.
        m.drop_foreign_fields(page_type.as_deref(), &mut data);
        crate::page_types::check_children(state, m, &current.id, &current.locale, page_type.as_deref()).await?;
    }
    if page_type != old_type || parent_id.is_some() {
        let parent = match &parent_id {
            Some(p) => p.clone(),
            None => current.parent_id.clone(),
        };
        let at = if page_type != old_type { "/type" } else { "/parent_id" };
        crate::page_types::check_place(state, m, parent.as_deref(), &current.locale, page_type.as_deref(), at).await?;
    }
    let slug = ensure_slug(m, &mut data)?;
    crate::page_types::check(m, page_type.as_deref(), &data)?;
    crate::media::check_media_fields(state, m, &data).await?;
    crate::wiki::prepare_save(state, Some(access), m, &current.locale, &mut data).await?;
    crate::media::check_media_reach(state, access, &data).await?;
    let (derived, publish) = derive_to_save(state, m, &current.locale, &data, and_publish, current.is_public).await?;
    let shared = shared_fields(state, m, &data);
    let moved = parent_id.as_ref().is_some_and(|p| *p != current.parent_id);
    check_reach(state, access, m, current, &shared, moved || page_type != old_type).await?;
    if moved {
        check_move(state, access, m, &current.id).await?;
    }
    let retyped = crate::page_types::retype_others(state, m, current, page_type.as_deref(), &data).await?;
    let e = state
        .store()
        .update_entry(EntryUpdate {
            page_type,
            locale: current.locale.clone(),
            shared,
            retyped,
            collection: m.key().to_owned(),
            id: current.id.clone(),
            // Without If-Match, still refuse to overwrite a save that landed since we loaded.
            expected_rev: Some(current.rev),
            data,
            slug,
            tree: m.is_tree(),
            parent_id,
            by: access.id.clone(),
            at: hazel_cms_core::time::now(),
            revision: hazel_cms_store::RevisionMeta {
                also_by,
                ..state.revision_meta(m, access, message)
            },
            derived,
            publish,
        })
        .await
        .map_err(|e| store_error(m, e))?;
    state
        .audit(
            &access.id,
            "entry.update",
            Some(&m.name),
            Some(&e.id),
            Some(json!({ "rev": e.rev })),
        )
        .await;
    audit_published_too(state, m, &e, and_publish, &access.id).await;
    Ok(e)
}

/// 409 on delete: other entries link to this one. Send `?force=true` to delete anyway.
#[derive(Debug, Serialize, ToSchema)]
pub struct EntryLinkedBody {
    /// Always `entry_linked`.
    pub code: String,
    pub message: String,
    pub backlinks: Vec<crate::wiki::AdminBacklinkBody>,
}

/// Moves an entry (or its version in one language) to the trash, see [`crate::trash`].
pub async fn delete_entry(
    State(state): State<AppState>,
    access: Access,
    Path((name, id)): Path<(String, String)>,
    RawQuery(query): RawQuery,
    lp: LocaleParams,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    let api = collection_api(&state, &access, &name)?;
    let m = &api.model;
    access.require(Action::Read { collection: &m.name })?;
    let expected = if_match(&headers)?;
    let locale = lp.resolve(&state, m)?;
    let current = load(&state, m, &id, &locale).await?;
    access.require(Action::Delete {
        collection: &m.name,
        owner: &current.created_by,
        published: current.published.is_some(),
    })?;
    let pairs: Vec<(String, String)> = serde_urlencoded::from_str(query.as_deref().unwrap_or(""))
        .map_err(|_| ApiError::bad_request("malformed query string"))?;
    let mut force = false;
    for (k, v) in &pairs {
        if k == "force" {
            force = match v.as_str() {
                "true" => true,
                "false" => false,
                _ => return Err(ApiError::bad_request("`force` is `true` or `false`")),
            };
        }
    }
    // Links fall back to the default language, so deleting another language's version breaks none.
    let last = !m.localized || locale == state.default_locale() || {
        state.store().entry_variants(m.key(), &id).await?.len() <= 1
    };
    if !force && last {
        let backlinks = crate::wiki::admin_backlinks_of(&state, &access, &id, "", false).await?;
        if !backlinks.is_empty() {
            let n = backlinks.len();
            return Err(ApiError {
                status: StatusCode::CONFLICT,
                body: json!(EntryLinkedBody {
                    code: "entry_linked".into(),
                    message: format!(
                        "{n} {} to this entry; their links will break. Send `force=true` to delete anyway",
                        if n == 1 { "entry links" } else { "entries link" }
                    ),
                    backlinks,
                }),
            });
        }
    }
    // What people typed and nobody saved goes to the trash with it.
    crate::live::keep_one(&state, &current).await?;
    state
        .store()
        .delete_entry(EntryDelete {
            collection: m.key().to_owned(),
            id: id.clone(),
            locale: locale.clone(),
            expected_rev: expected,
            by: access.id.clone(),
            by_name: access.name.clone(),
            at: hazel_cms_core::time::now(),
        })
        .await
        .map_err(|e| store_error(m, e))?;
    state
        .audit(
            &access.id,
            "entry.delete",
            Some(&m.name),
            Some(&id),
            (!locale.is_empty()).then(|| json!({ "locale": locale })),
        )
        .await;
    if m.is_scoped() && current.is_public && current.published.is_some() {
        let details = (!locale.is_empty()).then(|| json!({ "locale": locale }));
        state
            .audit_public(&access.id, "entry.delete", Some(&m.name), Some(&id), details)
            .await;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// `?publish=true` on a save: publishes it, too.
pub struct AndPublish(bool);

impl<S: Send + Sync> axum::extract::FromRequestParts<S> for AndPublish {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut http::request::Parts, _state: &S) -> Result<Self, Self::Rejection> {
        let pairs: Vec<(String, String)> = serde_urlencoded::from_str(parts.uri.query().unwrap_or(""))
            .map_err(|_| ApiError::bad_request("malformed query string"))?;
        match pairs.iter().find(|(k, _)| k == "publish").map(|(_, v)| v.as_str()) {
            None | Some("false") => Ok(Self(false)),
            Some("true") => Ok(Self(true)),
            Some(_) => Err(ApiError::bad_request("`publish` is `true` or `false`")),
        }
    }
}

/// What the data of a save derives. For one that publishes, too, this checks what [`publish_now`] checks, before
/// anything is saved, and gives the save what it needs for it.
async fn derive_to_save(
    state: &AppState,
    m: &Model,
    locale: &str,
    data: &Map<String, Value>,
    and_publish: bool,
    is_public: bool,
) -> Result<(hazel_cms_store::Derived, Option<hazel_cms_store::PublishWith>), ApiError> {
    if !and_publish {
        return Ok((crate::wiki::derive(state.search_mode(), m, locale, data), None));
    }
    check(m, data)?;
    if is_public {
        crate::media::check_shared_files_are_public(state, m, data).await?;
    }
    let (derived, md) = crate::wiki::derive_and_md(state.search_mode(), m, locale, data);
    let shared = shared_fields(state, m, data);
    Ok((derived, Some(hazel_cms_store::PublishWith { md, shared })))
}

/// Records the publish of a save that published, too.
async fn audit_published_too(state: &AppState, m: &Model, e: &Entry, and_publish: bool, by: &str) {
    if and_publish {
        let details = json!({ "rev": e.rev, "locale": e.locale });
        audit_published(state, "entry.publish", m, &e.id, e.is_public, by, Some(details)).await;
    }
}

async fn publish(state: &AppState, m: &Model, e: Entry, expected: Option<i64>, by: &str) -> Result<Response, ApiError> {
    let e = publish_now(state, m, e, expected, by, None).await?;
    entry_response(state, StatusCode::OK, m, &e, None).await
}

/// Publishes a version's draft (as it is at `expected`, when given). `scheduled` names when a
/// scheduled publish was due, for the audit log.
pub(crate) async fn publish_now(
    state: &AppState,
    m: &Model,
    e: Entry,
    expected: Option<i64>,
    by: &str,
    scheduled: Option<&str>,
) -> Result<Entry, ApiError> {
    if let Some(rev) = expected
        && rev != e.rev
    {
        return Err(ApiError::conflict(admin_entry(m, &e)));
    }
    check(m, &e.data)?;
    if e.is_public {
        crate::media::check_shared_files_are_public(state, m, &e.data).await?;
    }
    let (derived, md) = crate::wiki::derive_and_md(state.search_mode(), m, &e.locale, &e.data);
    let e = state
        .store()
        .publish(hazel_cms_store::Publish {
            collection: m.key().to_owned(),
            id: e.id.clone(),
            locale: e.locale.clone(),
            expected_rev: e.rev,
            by: by.to_owned(),
            at: hazel_cms_core::time::now(),
            derived,
            md,
            shared: shared_fields(state, m, &e.data),
        })
        .await
        .map_err(|err| store_error(m, err))?;
    let details = match scheduled {
        Some(at) => json!({ "rev": e.rev, "locale": e.locale, "scheduled": at }),
        None => json!({ "rev": e.rev, "locale": e.locale }),
    };
    audit_published(state, "entry.publish", m, &e.id, e.is_public, by, Some(details)).await;
    Ok(e)
}

async fn unpublish(state: &AppState, m: &Model, id: &str, locale: &str, by: &str) -> Result<Response, ApiError> {
    let e = unpublish_now(state, m, id, locale, by, None).await?;
    entry_response(state, StatusCode::OK, m, &e, None).await
}

/// Unpublishes a version; `scheduled` as for [`publish_now`].
pub(crate) async fn unpublish_now(
    state: &AppState,
    m: &Model,
    id: &str,
    locale: &str,
    by: &str,
    scheduled: Option<&str>,
) -> Result<Entry, ApiError> {
    let was_public = m.is_scoped() && load(state, m, id, locale).await?.is_public;
    let e = state
        .store()
        .unpublish_entry(m.key(), id, locale, by, &hazel_cms_core::time::now())
        .await
        .map_err(|err| store_error(m, err))?;
    let details = scheduled.map(|at| json!({ "locale": locale, "scheduled": at }));
    audit_published(state, "entry.unpublish", m, id, was_public, by, details).await;
    Ok(e)
}

/// Records a publish or unpublish. In a space that is the matter of the people in it, unless everyone may
/// read the entry (`is_public`).
async fn audit_published(
    state: &AppState,
    action: &str,
    m: &Model,
    id: &str,
    is_public: bool,
    by: &str,
    details: Option<Value>,
) {
    if m.is_scoped() && is_public {
        state.audit_public(by, action, Some(&m.name), Some(id), details).await;
    } else {
        state.audit(by, action, Some(&m.name), Some(id), details).await;
    }
}

/// Ends that everyone may read an entry of a space, whoever may do what there. Its people keep what is
/// published. Returns whether it was public.
pub async fn stop_sharing(state: &AppState, id: &str, by: &str) -> Result<bool, hazel_cms_store::StoreError> {
    let _guard = state.lock_content().await;
    let mut locales = state.locales().to_vec();
    locales.push(String::new());
    // One entry has one collection, so any of its versions names it.
    let Some(e) = state.store().get_entries(&[id.to_owned()], &locales).await?.pop() else {
        return Ok(false);
    };
    let Some(m) = state.models().iter().find_map(|m| m.holding(&e.collection)) else {
        return Ok(false);
    };
    set_public(state, &m, id, false, by).await
}

async fn set_public(
    state: &AppState,
    m: &Model,
    id: &str,
    public: bool,
    by: &str,
) -> Result<bool, hazel_cms_store::StoreError> {
    let changed = state.store().set_public(m.key(), id, public).await?;
    if changed {
        let action = if public { "entry.share" } else { "entry.unshare" };
        state.audit_public(by, action, Some(&m.name), Some(id), None).await;
    }
    Ok(changed)
}

/// `POST …/entries/{id}/share`: everyone may read what is published of the entry, now and later, at the
/// model's `x-cms-share-url`.
pub async fn share_entry(
    State(state): State<AppState>,
    access: Access,
    Path((name, id)): Path<(String, String)>,
    lp: LocaleParams,
) -> Result<Response, ApiError> {
    let api = collection_api(&state, &access, &name)?;
    let m = &api.model;
    access.require(Action::Publish { collection: &m.name })?;
    may_be_shared(m)?;
    let locale = lp.resolve(&state, m)?;
    load(&state, m, &id, &locale).await?;
    let mut published = false;
    for v in state.store().entry_variants(m.key(), &id).await? {
        if let Some(data) = &v.published {
            published = true;
            crate::media::check_shared_files_are_public(&state, m, data).await?;
        }
    }
    if !published {
        return Err(ApiError {
            status: StatusCode::CONFLICT,
            body: json!({
                "code": "not_published",
                "message": "publish it first: everyone gets to see what is published, and nothing is yet",
            }),
        });
    }
    set_public(&state, m, &id, true, &access.id).await?;
    let e = load(&state, m, &id, &locale).await?;
    entry_response(&state, StatusCode::OK, m, &e, None).await
}

/// `POST …/entries/{id}/unshare`: only the people in the space may read it again. Always possible, also when
/// the model has lost its address for public entries.
pub async fn unshare_entry(
    State(state): State<AppState>,
    access: Access,
    Path((name, id)): Path<(String, String)>,
    lp: LocaleParams,
) -> Result<Response, ApiError> {
    let api = collection_api(&state, &access, &name)?;
    let m = &api.model;
    access.require(Action::Publish { collection: &m.name })?;
    if !m.is_scoped() {
        may_be_shared(m)?;
    }
    let locale = lp.resolve(&state, m)?;
    load(&state, m, &id, &locale).await?;
    set_public(&state, m, &id, false, &access.id).await?;
    let e = load(&state, m, &id, &locale).await?;
    entry_response(&state, StatusCode::OK, m, &e, None).await
}

pub async fn publish_entry(
    State(state): State<AppState>,
    access: Access,
    Path((name, id)): Path<(String, String)>,
    lp: LocaleParams,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let api = collection_api(&state, &access, &name)?;
    access.require(Action::Publish {
        collection: &api.model.name,
    })?;
    let expected = if_match(&headers)?;
    crate::spaces::require_revision(&api.model, expected)?;
    let locale = lp.resolve(&state, &api.model)?;
    let e = load(&state, &api.model, &id, &locale).await?;
    publish(&state, &api.model, e, expected, &access.id).await
}

pub async fn unpublish_entry(
    State(state): State<AppState>,
    access: Access,
    Path((name, id)): Path<(String, String)>,
    lp: LocaleParams,
) -> Result<Response, ApiError> {
    let api = collection_api(&state, &access, &name)?;
    access.require(Action::Publish {
        collection: &api.model.name,
    })?;
    let locale = lp.resolve(&state, &api.model)?;
    unpublish(&state, &api.model, &id, &locale, &access.id).await
}

pub(crate) async fn load_singleton(state: &AppState, m: &Model, locale: &str) -> Result<Entry, ApiError> {
    state
        .store()
        .get_entry(m.key(), locale, Lookup::Singleton)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("`{}` has not been saved yet", m.name)))
}

pub async fn get_singleton(
    State(state): State<AppState>,
    access: Access,
    Path(name): Path<String>,
    lp: LocaleParams,
) -> Result<Response, ApiError> {
    let api = singleton_api(&state, &name)?;
    access.require(Action::Read {
        collection: &api.model.name,
    })?;
    let locale = lp.resolve(&state, &api.model)?;
    let e = load_singleton(&state, &api.model, &locale).await?;
    entry_response(&state, StatusCode::OK, &api.model, &e, None).await
}

pub async fn put_singleton(
    State(state): State<AppState>,
    access: Access,
    Path(name): Path<String>,
    lp: LocaleParams,
    AndPublish(and_publish): AndPublish,
    headers: HeaderMap,
    bytes: Bytes,
) -> Result<Response, ApiError> {
    let api = singleton_api(&state, &name)?;
    let m = &api.model;
    access.require(Action::EditSingleton { collection: &m.name })?;
    if and_publish {
        access.require(Action::Publish { collection: &m.name })?;
    }
    let locale = lp.resolve(&state, m)?;
    let expected = if_match(&headers)?;
    let mut body = json_body(&headers, &bytes)?;
    let errors = api.put.errors(&body, "");
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }
    let data = take_object(&mut body, "data");
    let message = take_message(&mut body);
    let (e, created) = save_singleton(&state, &access, m, &locale, expected, data, message, and_publish).await?;
    entry_response(
        &state,
        if created { StatusCode::CREATED } else { StatusCode::OK },
        m,
        &e,
        None,
    )
    .await
}

/// Checks and saves the draft of a singleton, and says whether it is new. The caller has checked that `access` may edit it, and
/// publish it with `and_publish`.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn save_singleton(
    state: &AppState,
    access: &Access,
    m: &Model,
    locale: &str,
    expected: Option<i64>,
    mut data: Map<String, Value>,
    message: Option<String>,
    and_publish: bool,
) -> Result<(Entry, bool), ApiError> {
    check(m, &data)?;
    crate::media::check_media_fields(state, m, &data).await?;
    crate::wiki::prepare_save(state, Some(access), m, locale, &mut data).await?;
    crate::media::check_media_reach(state, access, &data).await?;
    let (derived, publish) = derive_to_save(state, m, locale, &data, and_publish, false).await?;
    let shared = shared_fields(state, m, &data);
    check_singleton_reach(state, access, m, locale, &shared).await?;
    let (e, created) = state
        .store()
        .put_singleton(SingletonPut {
            collection: m.key().to_owned(),
            locale: locale.to_owned(),
            shared,
            expected_rev: expected,
            data,
            by: access.id.clone(),
            at: hazel_cms_core::time::now(),
            revision: state.revision_meta(m, access, message),
            derived,
            publish,
        })
        .await
        .map_err(|e| store_error(m, e))?;
    state
        .audit(
            &access.id,
            "singleton.put",
            Some(&m.name),
            Some(&e.id),
            Some(json!({ "rev": e.rev })),
        )
        .await;
    audit_published_too(state, m, &e, and_publish, &access.id).await;
    Ok((e, created))
}

pub async fn publish_singleton(
    State(state): State<AppState>,
    access: Access,
    Path(name): Path<String>,
    lp: LocaleParams,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let api = singleton_api(&state, &name)?;
    access.require(Action::Publish {
        collection: &api.model.name,
    })?;
    let expected = if_match(&headers)?;
    let locale = lp.resolve(&state, &api.model)?;
    let e = load_singleton(&state, &api.model, &locale).await?;
    publish(&state, &api.model, e, expected, &access.id).await
}

pub async fn unpublish_singleton(
    State(state): State<AppState>,
    access: Access,
    Path(name): Path<String>,
    lp: LocaleParams,
) -> Result<Response, ApiError> {
    let api = singleton_api(&state, &name)?;
    access.require(Action::Publish {
        collection: &api.model.name,
    })?;
    let locale = lp.resolve(&state, &api.model)?;
    let e = load_singleton(&state, &api.model, &locale).await?;
    unpublish(&state, &api.model, &e.id, &locale, &access.id).await
}
