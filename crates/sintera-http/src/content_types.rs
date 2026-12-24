//! Content types created and changed while the CMS runs (`PUT` and `DELETE
//! /admin/api/models/{name}`).
//!
//! Models from files (or given in code) stay as they are; these are stored in the database. A
//! change is checked against the content that exists before it is saved: only changes that leave
//! every entry valid, and that need nothing rebuilt, are made. Everything else is refused with a
//! sentence that says why. Once saved, the API, both OpenAPI specs (with a new ETag) and the admin
//! follow at once.

use std::collections::{BTreeMap, HashMap};

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::response::{IntoResponse, Response};
use http::{HeaderMap, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sintera_core::{FieldError, Model, Models};
use sintera_store::{ListQuery, Sort, SortKey, Source, StoredModel};
use utoipa::{IntoParams, ToSchema};

use crate::admin::{ModelInfo, model_info};
use crate::auth::{Access, Action};
use crate::body::json_body;
use crate::error::ApiError;
use crate::state::AppState;

/// What a change to a content type does, or would do with `dry_run`.
#[derive(Debug, Serialize, ToSchema)]
pub struct ModelChange {
    /// Whether nothing was saved (`?dry_run=true`).
    pub dry_run: bool,
    /// Whether the content type is new.
    pub created: bool,
    /// What changes, one sentence each. Empty when the definition is the same.
    pub changes: Vec<String>,
    /// How many entries the content type has (every language and state).
    pub entries: u64,
    /// The content type as it is (or would be) after the change.
    pub model: ModelInfo,
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct ChangeParams {
    /// Check the change and say what it would do, without saving it.
    #[serde(default)]
    pub dry_run: bool,
}

/// Create or change a content type.
///
/// The body is the model's definition, the same shape as a model file (`label`, `kind`,
/// `title_field`, `slug_field`, `fields`, ...). Models from files cannot be changed here (409
/// `defined_in_file`). For now a change must keep every existing entry valid and must not touch
/// what is built from stored content: a field's relation, media types, Markdown or search
/// settings, the kind, the title and slug fields, languages, or the page type rules of a tree with
/// pages. Anything else is refused with 422.
#[utoipa::path(
    put,
    path = "/admin/api/models/{name}",
    operation_id = "putModel",
    tags = ["Models"],
    params(("name" = String, Path, description = "Model name"), ChangeParams),
    request_body(content = Object, description = "The model definition, as in a model file"),
    responses(
        (status = 200, description = "Changed (or, with dry_run, what would change)", body = ModelChange),
        (status = 201, description = "Created", body = ModelChange),
        (status = 401, description = "Not signed in", body = crate::error::UnauthenticatedBody),
        (status = 403, description = "Admins and keys with `manage:models` only", body = crate::error::ErrorBody),
        (status = 409, description = "The model is defined in a file", body = crate::error::ErrorBody),
        (status = 415, description = "Not JSON", body = crate::error::ErrorBody),
        (status = 422, description = "Invalid definition, or a change that is not possible yet", body = crate::error::ValidationErrorBody),
    )
)]
pub async fn put_model(
    State(state): State<AppState>,
    access: Access,
    Path(name): Path<String>,
    Query(params): Query<ChangeParams>,
    headers: HeaderMap,
    bytes: Bytes,
) -> Result<Response, ApiError> {
    access.require(Action::ManageModels)?;
    let mut definition = json_body(&headers, &bytes)?;
    let Value::Object(def) = &mut definition else {
        return Err(ApiError::field("", "the body must be a model definition (an object)"));
    };
    match def.get("name") {
        None => {}
        Some(Value::String(n)) if *n == name => {
            def.remove("name");
        }
        Some(_) => {
            return Err(ApiError::field(
                "/name",
                format!("leave `name` out, or make it `{name}`"),
            ));
        }
    }
    if def.get("personal") == Some(&Value::Bool(true)) {
        return Err(ApiError::field(
            "/personal",
            "personal content types can only be defined in a model file for now",
        ));
    }

    let _guard = state.lock_model_changes().await;
    let current = state.models();
    let old = current.get(&name).cloned();
    if old.is_some() && !current.is_stored(&name) {
        return Err(defined_in_file(&name));
    }
    let new = Model::from_definition(&name, definition.clone()).map_err(model_error)?;
    if new.name != name {
        return Err(ApiError::field(
            "/name",
            format!("leave `name` out, or make it `{name}`"),
        ));
    }

    let mut list: Vec<Model> = current
        .iter()
        .filter(|m| m.name != name)
        .map(|m| m.as_ref().clone())
        .collect();
    list.push(new.clone());
    let models = Models::new(list).map_err(model_error)?;
    let mut stored = current.definitions().clone();
    stored.insert(name.clone(), definition.clone());

    let (changes, entries) = match &old {
        None => (created_sentences(&new), 0),
        Some(old) => {
            let mut problems = structural_problems(old, &new);
            let entries = count_and_check(&state, old, &new, &mut problems).await?;
            if !problems.is_empty() {
                return Err(ApiError::validation(problems));
            }
            (change_sentences(old, &new), entries)
        }
    };

    let info = model_info(&new, state.locales(), Some(&definition));
    // Compile what the change would serve, so a dry run fails exactly where saving would.
    let prepared = state
        .prepare_models(models, stored)
        .map_err(|e| ApiError::field("", e))?;
    if params.dry_run {
        return Ok(Json(ModelChange {
            dry_run: true,
            created: old.is_none(),
            changes,
            entries,
            model: info,
        })
        .into_response());
    }
    if old.is_some() && changes.is_empty() {
        return Ok(Json(ModelChange {
            dry_run: false,
            created: false,
            changes,
            entries,
            model: info,
        })
        .into_response());
    }

    let now = sintera_core::time::now();
    state
        .store()
        .put_model(StoredModel {
            name: name.clone(),
            definition: definition.clone(),
            created_by: access.id.clone(),
            created_at: now.clone(),
            updated_by: access.id.clone(),
            updated_at: now,
        })
        .await?;
    state.install_models(prepared);
    state
        .audit(
            &access.id,
            if old.is_none() { "model.create" } else { "model.update" },
            None,
            Some(&name),
            Some(json!({ "changes": changes })),
        )
        .await;
    tracing::info!(model = %name, created = old.is_none(), "content type saved");
    let status = if old.is_none() {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((
        status,
        Json(ModelChange {
            dry_run: false,
            created: old.is_none(),
            changes,
            entries,
            model: info,
        }),
    )
        .into_response())
}

/// Delete a content type that has no entries.
///
/// Only content types created through this API, and only while no entry of them exists and no
/// other content type relates to them.
#[utoipa::path(
    delete,
    path = "/admin/api/models/{name}",
    operation_id = "deleteModel",
    tags = ["Models"],
    params(("name" = String, Path, description = "Model name")),
    responses(
        (status = 204, description = "Deleted"),
        (status = 401, description = "Not signed in", body = crate::error::UnauthenticatedBody),
        (status = 403, description = "Admins and keys with `manage:models` only", body = crate::error::ErrorBody),
        (status = 404, description = "No such model", body = crate::error::ErrorBody),
        (status = 409, description = "Defined in a file, has entries, or another type relates to it", body = crate::error::ErrorBody),
    )
)]
pub async fn delete_model(
    State(state): State<AppState>,
    access: Access,
    Path(name): Path<String>,
) -> Result<Response, ApiError> {
    access.require(Action::ManageModels)?;
    let _guard = state.lock_model_changes().await;
    let current = state.models();
    let Some(old) = current.get(&name).cloned() else {
        return Err(ApiError::not_found(format!("no model `{name}`")));
    };
    if !current.is_stored(&name) {
        return Err(defined_in_file(&name));
    }
    let mut none = Vec::new();
    let entries = count_and_check(&state, &old, &old, &mut none).await?;
    if entries > 0 {
        return Err(refused(
            "has_entries",
            format!(
                "`{name}` still has {entries} {}; delete {} first",
                if entries == 1 { "entry" } else { "entries" },
                if entries == 1 { "it" } else { "them" }
            ),
        ));
    }
    let list: Vec<Model> = current
        .iter()
        .filter(|m| m.name != name)
        .map(|m| m.as_ref().clone())
        .collect();
    let models = Models::new(list).map_err(|e| refused("in_use", e.to_string()))?;
    let mut stored = current.definitions().clone();
    stored.remove(&name);
    let prepared = state.prepare_models(models, stored).map_err(ApiError::internal)?;
    state.store().delete_model(&name).await?;
    state.install_models(prepared);
    state.audit(&access.id, "model.delete", None, Some(&name), None).await;
    tracing::info!(model = %name, "content type deleted");
    Ok(StatusCode::NO_CONTENT.into_response())
}

fn refused(code: &str, message: String) -> ApiError {
    ApiError {
        status: StatusCode::CONFLICT,
        body: json!({ "code": code, "message": message }),
    }
}

fn defined_in_file(name: &str) -> ApiError {
    refused(
        "defined_in_file",
        format!("`{name}` is defined in a model file; change it there and restart"),
    )
}

fn model_error(e: sintera_core::ModelError) -> ApiError {
    let message = match e {
        sintera_core::ModelError::Invalid { message, .. } => message,
        other => other.to_string(),
    };
    ApiError::field("", message)
}

/// What is built from a field's stored values (links, media use, Markdown trees, the search
/// index), wherever it sits in the field's schema. Two schemas with the same signature can
/// differ in labels, help, limits and the like without anything having to be rebuilt.
fn signature(schema: &Value) -> BTreeMap<String, Value> {
    fn walk(v: &Value, at: &str, out: &mut BTreeMap<String, Value>) {
        match v {
            Value::Object(map) => {
                for (k, x) in map {
                    let here = format!("{at}/{k}");
                    match k.as_str() {
                        "x-cms-relation" | "x-cms-media" | "x-cms-search" => {
                            out.insert(here, x.clone());
                        }
                        "x-cms-widget" if x == "markdown" => {
                            out.insert(here, x.clone());
                        }
                        _ => walk(x, &here, out),
                    }
                }
            }
            Value::Array(items) => {
                for (i, x) in items.iter().enumerate() {
                    walk(x, &format!("{at}/{i}"), out);
                }
            }
            _ => {}
        }
    }
    let mut out = BTreeMap::new();
    walk(schema, "", &mut out);
    out
}

/// Every field schema of a model by name: the shared fields and each page type's own.
fn field_schemas(m: &Model) -> HashMap<String, Value> {
    let mut out: HashMap<String, Value> = m.fields.iter().map(|f| (f.name.clone(), f.schema.clone())).collect();
    for t in &m.types {
        if let Some(props) = t.schema.get("properties").and_then(Value::as_object) {
            for (k, v) in props {
                out.entry(k.clone()).or_insert_with(|| v.clone());
            }
        }
    }
    out
}

/// What may not change yet, whatever the content: the parts the store, the search index and
/// links are built from.
fn structural_problems(old: &Model, new: &Model) -> Vec<FieldError> {
    let mut p = Vec::new();
    let mut not_yet = |path: &str, what: &str| {
        p.push(FieldError::new(path, format!("{what} cannot be changed yet")));
    };
    if old.kind != new.kind {
        not_yet("/kind", "the kind");
    }
    if old.title_field != new.title_field {
        not_yet("/title_field", "the title field");
    }
    if old.slug_field != new.slug_field {
        not_yet("/slug_field", "the slug field");
    }
    if old.localized != new.localized {
        not_yet("/localized", "whether entries have a version per language");
    }
    if old.personal != new.personal {
        not_yet("/personal", "whether the content type is personal");
    }
    if old.default_type() != new.default_type() && old.has_types() {
        not_yet("/default_type", "the default page type");
    }
    if old.root_types != new.root_types {
        not_yet("/root_types", "which page types go at the top");
    }
    for t in &old.types {
        match new.page_type(&t.name) {
            Some(n) if n.children != t.children => not_yet(
                &format!("/types/{}/children", t.name),
                "which page types go below another",
            ),
            _ => {}
        }
    }
    if old.has_types() != new.has_types() {
        not_yet("/types", "whether pages have types");
    }
    let before = field_schemas(old);
    let after = field_schemas(new);
    let mut names: Vec<&String> = before.keys().filter(|k| after.contains_key(*k)).collect();
    names.sort();
    for name in names {
        if signature(&before[name]) != signature(&after[name]) {
            p.push(FieldError::new(
                format!("/fields/{name}"),
                format!("`{name}`: what it links to, the files it takes, Markdown and search cannot be changed yet"),
            ));
        }
    }
    p
}

/// Counts the entries of `old` and checks each against `new` (drafts and published copies, in
/// every language). Problems name the first few entries that would no longer fit.
async fn count_and_check(
    state: &AppState,
    old: &Model,
    new: &Model,
    problems: &mut Vec<FieldError>,
) -> Result<u64, ApiError> {
    let mut count = 0u64;
    let mut misfits: BTreeMap<String, (String, u64)> = BTreeMap::new();
    for source in [Source::Draft, Source::Published] {
        let mut query = ListQuery {
            locale: None,
            fallback: None,
            parent: None,
            links: None,
            page_types: None,
            collection: old.key().to_owned(),
            source,
            status: None,
            scheduled: false,
            filters: vec![],
            compares: vec![],
            timeline: None,
            search: None,
            sort: Sort {
                key: SortKey::Column("created_at".into()),
                desc: false,
            },
            limit: 500,
            after: None,
        };
        loop {
            let page = state.store().list_entries(&query).await?;
            for e in &page.items {
                let (data, ty) = match source {
                    Source::Draft => {
                        count += 1;
                        (Value::Object(e.data.clone()), e.page_type.as_deref())
                    }
                    Source::Published => match &e.published {
                        Some(p) => (Value::Object(p.clone()), e.published_page_type.as_deref()),
                        None => continue,
                    },
                };
                let ty = new.type_or_default(ty);
                let fields = new.fields_for(ty.as_deref());
                let mut explained = false;
                let mut misfit = |field: &str, message: String| {
                    let slot = misfits.entry(field.to_owned()).or_insert_with(|| (message, 0));
                    slot.1 += 1;
                };
                if let Value::Object(map) = &data {
                    for (k, v) in map {
                        if !v.is_null() && !fields.iter().any(|f| f.name == *k) {
                            misfit(k, format!("`{k}` is not a field any more"));
                            explained = true;
                        }
                    }
                    for f in fields.iter().filter(|f| f.required) {
                        if map.get(&f.name).is_none_or(Value::is_null) {
                            misfit(&f.name, "it has no value, and the field is required".into());
                            explained = true;
                        }
                    }
                }
                for err in new.validate_typed(ty.as_deref(), &data, "") {
                    let field = err
                        .path
                        .trim_start_matches('/')
                        .split('/')
                        .next()
                        .unwrap_or("")
                        .to_owned();
                    if field.is_empty() && explained {
                        continue;
                    }
                    misfit(&field, err.message.clone());
                }
            }
            match page.next {
                Some(next) => query.after = Some(next),
                None => break,
            }
        }
    }
    let removed: Vec<String> = field_schemas(old)
        .into_keys()
        .filter(|k| !field_schemas(new).contains_key(k))
        .collect();
    for (field, (message, n)) in misfits {
        let entries = if n == 1 {
            "1 entry".to_owned()
        } else {
            format!("{n} entries")
        };
        let (path, message) = if field.is_empty() {
            ("".to_owned(), format!("{entries} would no longer fit: {message}"))
        } else if removed.contains(&field) {
            (
                format!("/fields/{field}"),
                format!(
                    "`{field}` still holds content in {entries}; removing a field with content is not possible yet"
                ),
            )
        } else {
            (
                format!("/fields/{field}"),
                format!("{entries} would no longer fit `{field}`: {message}"),
            )
        };
        problems.push(FieldError::new(path, message));
    }
    // Draft and published copies of the same entry count once.
    Ok(count)
}

fn field_label(schema: &Value, name: &str) -> String {
    schema
        .get("x-cms-label")
        .or_else(|| schema.get("title"))
        .and_then(Value::as_str)
        .map(|l| format!("“{l}” ({name})"))
        .unwrap_or_else(|| format!("`{name}`"))
}

fn created_sentences(new: &Model) -> Vec<String> {
    let n = new.fields.len();
    vec![format!(
        "New content type “{}” ({}), a {}, with {n} field{}",
        new.label,
        new.name,
        new.kind.as_str(),
        if n == 1 { "" } else { "s" }
    )]
}

fn change_sentences(old: &Model, new: &Model) -> Vec<String> {
    let mut out = Vec::new();
    if old.label != new.label {
        out.push(format!("Renamed from “{}” to “{}”", old.label, new.label));
    }
    if old.public != new.public {
        out.push(if new.public {
            "The public API now serves it".to_owned()
        } else {
            "The public API no longer serves it".to_owned()
        });
    }
    let before = field_schemas(old);
    let after = field_schemas(new);
    let order = |m: &Model| -> Vec<String> {
        let mut v: Vec<String> = m.fields.iter().map(|f| f.name.clone()).collect();
        for t in &m.types {
            for f in &t.fields {
                if !v.contains(f) {
                    v.push(f.clone());
                }
            }
        }
        v
    };
    for name in order(new) {
        match before.get(&name) {
            None => out.push(format!("New field {}", field_label(&after[&name], &name))),
            Some(b) if *b != after[&name] => out.push(format!("Field {} changed", field_label(&after[&name], &name))),
            _ => {}
        }
    }
    for name in order(old) {
        if !after.contains_key(&name) {
            out.push(format!(
                "Field {} removed (no entry used it)",
                field_label(&before[&name], &name)
            ));
        }
    }
    for t in &new.types {
        if old.page_type(&t.name).is_none() {
            out.push(format!("New page type “{}” ({})", t.label, t.name));
        }
    }
    for t in &old.types {
        if new.page_type(&t.name).is_none() {
            out.push(format!("Page type “{}” ({}) removed (no page had it)", t.label, t.name));
        }
    }
    if order(old) != order(new) && out.is_empty() {
        out.push("Fields in a new order".to_owned());
    }
    if out.is_empty() && old.schema != new.schema {
        out.push("Settings changed".to_owned());
    }
    out
}
