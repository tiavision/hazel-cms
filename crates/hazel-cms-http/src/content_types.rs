//! Content types created and changed while the CMS runs (`PUT` and `DELETE
//! /admin/api/models/{name}`).
//!
//! Models from files (or given in code) stay as they are; these are stored in the database. A
//! change is checked against the content that exists before it is saved: only changes that leave
//! every entry valid are made. `migrate` in the body says what happens to content on the way:
//! fields to rename, to remove with what they hold, and values to fill in ([`Migrate`]).
//! Everything else is refused with a sentence that says why. Once saved, the API, both OpenAPI specs (with a new ETag) and the admin
//! follow at once.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::response::{IntoResponse, Response};
use hazel_cms_core::{Entry, FieldError, Model, Models};
use hazel_cms_store::{
    ListQuery, MigrationReport, ModelMigration, RevisionToRewrite, RewriteEntryFn, RewriteRevisionFn, RewriteTypedFn,
    RewrittenEntry, RewrittenRevision, Sort, SortKey, Source, StoreError, StoredModel, TypedText,
};
use http::{HeaderMap, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use utoipa::{IntoParams, ToSchema};

use crate::admin::{ModelInfo, definition_version, model_info};
use crate::auth::{Access, Action};
use crate::body::{json_body, only_new};
use crate::error::ApiError;
use crate::state::AppState;
use crate::wiki::{derive, derive_and_md};

/// What a change to a content type does, or would do with `dry_run`.
#[derive(Debug, Serialize, ToSchema)]
pub struct ModelChange {
    /// Whether nothing was saved (`?dry_run=true`).
    pub dry_run: bool,
    /// Whether the content type is new.
    pub created: bool,
    /// What changes, one sentence each. Empty when the definition is the same.
    pub changes: Vec<String>,
    /// The same changes in the same order, for a program that says them in its own words.
    pub details: Vec<ModelChangeDetail>,
    /// How many entries the content type has (every language and state).
    pub entries: u64,
    /// The content type as it is (or would be) after the change.
    pub model: ModelInfo,
}

/// One change of [`ModelChange::changes`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, ToSchema)]
pub struct ModelChangeDetail {
    /// The content type: `created`, `label` (another label, `from` the old one), `public`, `not_public`, `shareable`,
    /// `not_shareable`, `localized`. A field: `field_added`, `field_label` (another label, `from` the old one),
    /// `field_renamed` (`name` is new, `from` the old one), `field_changed`, `field_required`, `field_optional`,
    /// `field_filled` (in `entries` entries), `field_removed` (with what `entries` entries hold in it). A page type:
    /// `type_added`, `type_removed`. Else `order` (only the order of the fields), `settings`, or `history_dropped`
    /// (`entries` older versions lose content of an earlier field).
    pub code: String,
    /// The field or page type.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// What people call the content type, the field or the page type.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entries: Option<u64>,
}

/// 422: the definition is not valid, or the change is not possible with the content there is. `changes` and `details`
/// are there when only the content stands in the way.
#[derive(Debug, Serialize, ToSchema)]
pub struct ModelRefused {
    /// Always `validation_failed`.
    pub code: String,
    pub message: String,
    /// `code` is `no_value` when `entries` entries have nothing in a field that is required (`migrate.fill`),
    /// `holds_content` when they have something in a field that is gone (`migrate.remove`), `fixed` for what cannot
    /// change, or a keyword of JSON Schema (`maxLength`) that what `entries` entries hold does not meet.
    pub errors: Vec<crate::error::FieldErrorBody>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub changes: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<Vec<ModelChangeDetail>>,
}

/// A change in a sentence, and for programs.
struct Change {
    sentence: String,
    detail: ModelChangeDetail,
}

impl Change {
    fn new(code: &str, sentence: impl Into<String>) -> Self {
        Self {
            sentence: sentence.into(),
            detail: ModelChangeDetail {
                code: code.to_owned(),
                ..ModelChangeDetail::default()
            },
        }
    }
    fn of(mut self, name: &str, label: &str) -> Self {
        self.detail.name = Some(name.to_owned());
        self.detail.label = Some(label.to_owned());
        self
    }
    fn was(mut self, from: &str) -> Self {
        self.detail.from = Some(from.to_owned());
        self
    }
    fn entries(mut self, n: u64) -> Self {
        self.detail.entries = Some(n);
        self
    }
}

fn told(changes: Vec<Change>) -> (Vec<String>, Vec<ModelChangeDetail>) {
    changes.into_iter().map(|c| (c.sentence, c.detail)).unzip()
}

/// What a change does to the content there is. Applied to drafts, published copies and the
/// history in one transaction with the new definition.
#[derive(Debug, Default, Clone, Serialize, Deserialize, ToSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Migrate {
    /// Fields that get another name, old to new. Their content moves along, in the history too.
    pub rename: BTreeMap<String, String>,
    /// Fields to remove although entries hold content in them. Older versions keep it.
    pub remove: Vec<String>,
    /// Values for entries that have none in a field, by the field's (new) name.
    #[schema(value_type = Object)]
    pub fill: Map<String, Value>,
}

impl Migrate {
    fn is_empty(&self) -> bool {
        self.rename.is_empty() && self.remove.is_empty() && self.fill.is_empty()
    }

    /// A field's name after the change.
    fn renamed<'a>(&'a self, name: &'a str) -> &'a str {
        self.rename.get(name).map_or(name, String::as_str)
    }

    /// Instructions that make no sense for this change.
    fn problems(&self, old: Option<&Model>, new: &Model) -> Vec<FieldError> {
        let mut p = Vec::new();
        let before = old.map(field_schemas).unwrap_or_default();
        let after = field_schemas(new);
        let mut targets = HashSet::new();
        for (from, to) in &self.rename {
            let message = if !before.contains_key(from) {
                format!("there is no field `{from}` to rename")
            } else if !after.contains_key(to) {
                format!("`{from}` becomes `{to}`, but the definition has no field `{to}`")
            } else if after.contains_key(from) && !self.rename.values().any(|t| t == from) {
                format!("`{from}` becomes `{to}`, but the definition still has `{from}`")
            } else if before.contains_key(to) && !self.rename.contains_key(to) {
                format!("`{from}` cannot become `{to}`: there is a field of that name already")
            } else if !targets.insert(to) {
                format!("two fields cannot both become `{to}`")
            } else {
                continue;
            };
            p.push(FieldError::new(format!("/migrate/rename/{from}"), message));
        }
        for name in &self.remove {
            let message = if !before.contains_key(name) {
                format!("there is no field `{name}` to remove")
            } else if self.rename.contains_key(name) {
                format!("`{name}` is renamed; it cannot be removed too")
            } else if after.contains_key(name) {
                format!("`{name}` is to be removed, but the definition still has it")
            } else {
                continue;
            };
            p.push(FieldError::new("/migrate/remove", message));
        }
        for (name, value) in &self.fill {
            let message = match after.get(name) {
                _ if old.is_none() => "a new content type has no entries to fill in".to_owned(),
                None => format!("there is no field `{name}` to fill in"),
                Some(_) if value.is_null() => format!("give a value for `{name}`"),
                Some(_) if new.slug_field.as_deref() == Some(name) => {
                    format!("`{name}` is different for every entry; it cannot be filled in for all")
                }
                Some(s)
                    if signature(s)
                        .keys()
                        .any(|k| k.ends_with("/x-cms-relation") || k.ends_with("/x-cms-media")) =>
                {
                    format!("`{name}` links to an entry or a file; choose it in each entry")
                }
                Some(_) => continue,
            };
            p.push(FieldError::new(format!("/migrate/fill/{name}"), message));
        }
        p
    }

    /// Applies the change to entry data. An older version (`current` false) keeps removed
    /// fields and gets nothing filled in. Returns whether content of an earlier field gave way
    /// to a renamed one, which only older versions can hold.
    fn apply(&self, new: &Model, page_type: Option<&str>, data: &mut Map<String, Value>, current: bool) -> bool {
        let moved: Vec<(&String, Value)> = self
            .rename
            .iter()
            .filter_map(|(from, to)| Some((to, data.remove(from)?)))
            .collect();
        let mut dropped = false;
        for to in self.rename.values() {
            dropped |= data.remove(to).is_some_and(|v| !v.is_null());
        }
        for (to, v) in moved {
            data.insert(to.clone(), v);
        }
        if current {
            for name in &self.remove {
                data.remove(name);
            }
            let ty = new.type_or_default(page_type);
            for f in new.fields_for(ty.as_deref()) {
                if let Some(v) = self.fill.get(&f.name)
                    && data.get(&f.name).is_none_or(Value::is_null)
                {
                    data.insert(f.name.clone(), v.clone());
                }
            }
        }
        dropped
    }
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ChangeParams {
    /// Check the change and say what it would do, without saving it.
    #[serde(default)]
    pub dry_run: bool,
}

/// Create or change a content type.
///
/// The body is the model's definition, the same shape as a model file (`label`, `kind`,
/// `title_field`, `slug_field`, `fields`, ...). Models from files cannot be changed here (409
/// `defined_in_file`). `migrate` beside the definition says what happens to existing content:
/// `{"rename": {"venue": "place"}, "remove": ["seats"], "fill": {"price": 0}}`. After that,
/// every entry (draft and published copy) must fit the new definition, or the change is refused,
/// naming the fields. For now a change must not touch
/// what is built from stored content: a field's relation, media types, Markdown or search
/// settings, the title and slug fields, or the page type rules of a tree. While the type has no
/// entries, and none in the trash, all of these can change. The kind never can. Anything else is
/// refused with 422.
///
/// `If-None-Match: *` only creates (409 `exists`). `If-Match` with the `version` you read only
/// changes that one (409 `changed`).
///
/// `localized` can be turned on: the entries there are become the default language's versions.
/// Mark fields that every language shares (`x-cms-localized: false`) in the same change; later,
/// a field can only stop being shared.
#[utoipa::path(
    put,
    path = "/admin/api/models/{name}",
    operation_id = "putModel",
    tags = ["Models"],
    params(("name" = String, Path, description = "Model name"), ChangeParams),
    request_body(content = Object, description = "The model definition, as in a model file, and optionally `migrate` (see `Migrate`)"),
    responses(
        (status = 200, description = "Changed (or, with dry_run, what would change)", body = ModelChange),
        (status = 201, description = "Created", body = ModelChange),
        (status = 400, description = "Bad query", body = crate::error::ErrorBody),
        (status = 401, description = "Not signed in", body = crate::error::UnauthenticatedBody),
        (status = 403, description = "Admins and keys with `manage:models` only", body = crate::error::ErrorBody),
        (status = 409, description = "The model is defined in a file, exists already (`If-None-Match: *`), or is not the version of `If-Match` any more", body = crate::error::ErrorBody),
        (status = 415, description = "Not JSON", body = crate::error::ErrorBody),
        (status = 422, description = "Invalid definition, or a change that is not possible yet", body = ModelRefused),
    )
)]
pub async fn put_model(
    State(state): State<AppState>,
    access: Access,
    Path(name): Path<String>,
    params: Result<Query<ChangeParams>, QueryRejection>,
    headers: HeaderMap,
    bytes: Bytes,
) -> Result<Response, ApiError> {
    access.require(Action::ManageModels)?;
    let Query(params) = params.map_err(|e| ApiError::bad_request(e.body_text()))?;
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
    let migrate: Migrate = match def.remove("migrate") {
        None => Migrate::default(),
        Some(v) => serde_json::from_value(v).map_err(|e| ApiError::field("/migrate", e.to_string()))?,
    };
    for key in ["personal", "spaces"] {
        if def.get(key) == Some(&Value::Bool(true)) {
            return Err(ApiError::field(
                format!("/{key}"),
                "content types kept in people's spaces can only be defined in a model file for now",
            ));
        }
    }

    let guard = state.lock_model_changes().await;
    let current = state.models();
    let old = current.get(&name).cloned();
    if old.is_some() && !current.is_stored(&name) {
        return Err(defined_in_file(&name));
    }
    if only_new(&headers)? && old.is_some() {
        return Err(refused("exists", format!("there is a content type `{name}` already")));
    }
    if let Some(wanted) = headers.get(http::header::IF_MATCH) {
        let now = current.definition(&name).map(definition_version);
        if now.is_none_or(|v| wanted.as_bytes().trim_ascii() != format!("\"{v}\"").as_bytes()) {
            return Err(refused(
                "changed",
                format!("`{name}` was changed by someone else meanwhile; read it again"),
            ));
        }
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

    let mut problems = migrate.problems(old.as_deref(), &new);
    if new.localized && state.locales().is_empty() {
        problems.push(FieldError::new(
            "/localized",
            "there are no languages yet: set them with `PUT /admin/api/locales` (or `[cms] locales`)",
        ));
    }
    if !problems.is_empty() {
        return Err(ApiError::validation(problems));
    }
    let (mut changes, entries) = match &old {
        None => (vec![creation(&new)], 0),
        Some(old) => {
            let held = state.store().count_entries(&[old.key()]).await?;
            let empty = held.values().all(|c| c.entries == 0 && c.trashed == 0);
            problems.extend(structural_problems(old, &new, &migrate, empty));
            let content = check_content(&state, old, &new, &migrate, &mut problems).await?;
            let changes = list_changes(old, &new, &migrate, &content);
            if !problems.is_empty() {
                let mut refused = ApiError::validation(problems);
                let (changes, details) = told(changes);
                refused.body["changes"] = json!(changes);
                refused.body["details"] = json!(details);
                return Err(refused);
            }
            (changes, content.variants)
        }
    };

    let info = model_info(&state, &new, Some(&definition));
    // Compile what the change would serve, so a dry run fails exactly where saving would.
    let prepared = state
        .prepare_models(models, stored)
        .map_err(|e| ApiError::field("", e))?;
    let answer = |changes, dry_run| {
        let (changes, details) = told(changes);
        ModelChange {
            dry_run,
            created: old.is_none(),
            changes,
            details,
            entries,
            model: info,
        }
    };
    if old.is_some() && changes.is_empty() {
        return Ok(Json(answer(changes, params.dry_run)).into_response());
    }

    let now = hazel_cms_core::time::now();
    let model = StoredModel {
        name: name.clone(),
        definition: definition.clone(),
        created_by: access.id.clone(),
        created_at: now.clone(),
        updated_by: access.id.clone(),
        updated_at: now,
    };
    // A type that has a version per language from now on: its entries are the default language's.
    let localizes = new.localized && old.as_ref().is_some_and(|m| !m.localized);
    let public = new.public || old.as_ref().is_some_and(|m| m.public);
    // Searched by several languages' rules, an entry that gets a language is indexed anew by those of that one.
    let rewrites = !migrate.is_empty() || (localizes && state.search_mode().goes_by_language());
    let migration = rewrites.then(|| ModelMigration {
        commit: !params.dry_run,
        public,
        typed: old
            .as_ref()
            .filter(|_| !migrate.is_empty())
            .map(|old| retype(old, &new, &migrate)),
        ..migration(&state, &new, &migrate, model.clone())
    });
    if params.dry_run {
        if let Some(migration) = migration {
            let report = state.store().migrate_model(migration).await?;
            changes.extend(dropped(report));
        }
        return Ok(Json(answer(changes, true)).into_response());
    }

    // On a task of its own: a caller that hangs up must not leave the content rewritten and
    // the old models served.
    let task = tokio::spawn({
        let (state, name) = (state.clone(), name.clone());
        async move {
            let _guard = guard;
            let _paused = crate::live::pause(&state, &name).await?;
            let report = match migration {
                Some(m) => state.store().migrate_model(m).await?,
                None => {
                    state.store().put_model(model, public).await?;
                    MigrationReport::default()
                }
            };
            if localizes {
                // Stopped before this, the next start does it.
                state
                    .store()
                    .normalize_locales(&name, true, &state.default_locale())
                    .await?;
            }
            state.install_models(prepared);
            crate::index_fields(&state).await;
            Ok::<_, StoreError>(report)
        }
    });
    let report = task.await.map_err(|e| ApiError::internal(e.to_string()))??;
    changes.extend(dropped(report));
    let sentences: Vec<&str> = changes.iter().map(|c| c.sentence.as_str()).collect();
    let detail = if migrate.is_empty() {
        json!({ "changes": sentences })
    } else {
        json!({ "changes": sentences, "migrate": migrate })
    };
    state
        .audit(
            &access.id,
            if old.is_none() { "model.create" } else { "model.update" },
            None,
            Some(&name),
            Some(detail),
        )
        .await;
    tracing::info!(model = %name, created = old.is_none(), rewritten = report.entries, "content type saved");
    let status = if old.is_none() {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((status, Json(answer(changes, false))).into_response())
}

/// The change as the store carries it out: the same rewrite the check went through. Not committed
/// unless the caller says so.
fn migration(state: &AppState, new: &Model, migrate: &Migrate, model: StoredModel) -> ModelMigration {
    let mode = state.search_mode();
    let default_locale = state.default_locale();
    let shared = Arc::new((new.clone(), migrate.clone()));
    let entry: RewriteEntryFn = {
        let shared = shared.clone();
        Arc::new(move |e: &Entry| {
            let (new, migrate) = &*shared;
            // Entries of a type that has a version per language from now on are in the default one.
            let locale = if new.localized && e.locale.is_empty() {
                &default_locale
            } else {
                &e.locale
            };
            let mut data = e.data.clone();
            migrate.apply(new, e.page_type.as_deref(), &mut data, true);
            let published = e.published.clone().map(|mut p| {
                migrate.apply(new, e.published_page_type.as_deref(), &mut p, true);
                let (derived, md) = derive_and_md(mode, new, locale, &p);
                (p, derived, md)
            });
            RewrittenEntry {
                draft: derive(mode, new, locale, &data),
                data,
                published,
            }
        })
    };
    let revision: RewriteRevisionFn = Arc::new(move |r: &RevisionToRewrite| {
        let (new, migrate) = &*shared;
        let mut data = r.data.clone();
        let mut dropped = migrate.apply(new, r.page_type.as_deref(), &mut data, false);
        if r.current && !migrate.fill.is_empty() {
            // The version that is the draft (or online) now shows what was filled in.
            let fill = Migrate {
                fill: migrate.fill.clone(),
                ..Migrate::default()
            };
            dropped |= fill.apply(new, r.page_type.as_deref(), &mut data, true);
        }
        RewrittenRevision { data, dropped }
    });
    ModelMigration {
        model,
        entry,
        revision,
        typed: None,
        renamed: migrate.rename.clone(),
        commit: false,
        public: false,
    }
}

/// What [`migration`] does to what people typed since the last version.
fn retype(old: &Arc<Model>, new: &Model, migrate: &Migrate) -> RewriteTypedFn {
    let (old, new, migrate) = (old.clone(), new.clone(), migrate.clone());
    Arc::new(move |kept: TypedText| {
        crate::live::retyped(&old, &new, kept, |page_type, data| {
            migrate.apply(&new, page_type, data, true);
        })
    })
}

fn dropped(r: MigrationReport) -> Option<Change> {
    (r.dropped > 0).then(|| {
        let sentence = format!(
            "{} in the history {} content of an earlier field with the new name; it is dropped there",
            count(r.dropped, "older version", "older versions"),
            if r.dropped == 1 { "holds" } else { "hold" }
        );
        Change::new("history_dropped", sentence).entries(r.dropped)
    })
}

fn count(n: u64, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// Delete a content type that has no entries.
///
/// Only content types created through this API, and only while no entry of them exists and no
/// other content type relates to them. What the trash holds of them is deleted for good.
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
    let guard = state.lock_model_changes().await;
    let current = state.models();
    let Some(old) = current.get(&name).cloned() else {
        return Err(ApiError::not_found(format!("no model `{name}`")));
    };
    if !current.is_stored(&name) {
        return Err(defined_in_file(&name));
    }
    let entries = check_content(&state, &old, &old, &Migrate::default(), &mut Vec::new())
        .await?
        .variants;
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
    let task = tokio::spawn({
        let (state, name, by, public) = (state.clone(), name.clone(), access.id.clone(), old.public);
        async move {
            let _guard = guard;
            state.store().delete_model(&name, &by, public).await?;
            state.install_models(prepared);
            crate::index_fields(&state).await;
            Ok::<_, StoreError>(())
        }
    });
    task.await.map_err(|e| ApiError::internal(e.to_string()))??;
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

fn model_error(e: hazel_cms_core::ModelError) -> ApiError {
    let message = match e {
        hazel_cms_core::ModelError::Invalid { message, .. } => message,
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
/// links are built from. While the type is `empty`, nothing is built from its fields yet.
fn structural_problems(old: &Model, new: &Model, migrate: &Migrate, empty: bool) -> Vec<FieldError> {
    let mut p = Vec::new();
    let mut not_yet = |path: &str, what: &str| {
        p.push(FieldError::new(path, format!("{what} cannot be changed yet")).with_code("fixed"));
    };
    if old.kind != new.kind {
        not_yet("/kind", "the kind");
    }
    if old.localized && !new.localized {
        not_yet("/localized", "that entries have a version per language");
    }
    if old.personal != new.personal {
        not_yet("/personal", "whether the content type is personal");
    }
    if old.spaces != new.spaces {
        not_yet("/spaces", "whether the content type is kept in spaces");
    }
    if empty {
        return p;
    }
    let named = |f: &Option<String>| f.as_deref().map(|f| migrate.renamed(f).to_owned());
    if named(&old.title_field) != new.title_field {
        not_yet("/title_field", "the title field");
    }
    if named(&old.slug_field) != new.slug_field {
        not_yet("/slug_field", "the slug field");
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
    let mut names: Vec<&String> = before.keys().collect();
    names.sort();
    for old_name in names {
        let name = migrate.renamed(old_name);
        // Without its old name, a field that isn't renamed is removed, not the one that took it.
        if name == old_name && migrate.rename.values().any(|t| t == name) {
            continue;
        }
        let Some(schema) = after.get(name) else { continue };
        if signature(&before[old_name]) != signature(schema) {
            p.push(
                FieldError::new(
                    format!("/fields/{name}"),
                    format!(
                        "`{name}`: what it links to, the files it takes, Markdown and search cannot be changed yet"
                    ),
                )
                .with_code("fixed"),
            );
        }
        // From shared to one per language is fine: every version has the value already. The other
        // way, versions could differ, unless there is only one of each entry yet.
        let shared = |s: &Value| s.get("x-cms-localized") == Some(&Value::Bool(false));
        if old.localized && shared(schema) && !shared(&before[old_name]) {
            p.push(
                FieldError::new(
                    format!("/fields/{name}"),
                    format!("`{name}` can differ between languages already, so it cannot be shared by them any more"),
                )
                .with_code("fixed"),
            );
        }
    }
    p
}

/// What [`check_content`] found.
#[derive(Default)]
struct Content {
    /// Entries, every language counted.
    variants: u64,
    /// Entries that hold content in a field `migrate` removes, by field.
    removed: BTreeMap<String, u64>,
    /// Entries that get a value filled in, by field.
    filled: BTreeMap<String, u64>,
}

/// Counts the entries of `old` and checks what each becomes (its draft and its published copy, in
/// every language) against `new`. Problems say how many entries would no longer fit, by field.
async fn check_content(
    state: &AppState,
    old: &Model,
    new: &Model,
    migrate: &Migrate,
    problems: &mut Vec<FieldError>,
) -> Result<Content, ApiError> {
    let mut variants = 0u64;
    // By field and whether it has no value: the code and message of the first, and the entries.
    let mut misfits: BTreeMap<(String, bool), (String, String, HashSet<String>)> = BTreeMap::new();
    let mut removed: BTreeMap<String, HashSet<String>> = BTreeMap::new();
    let mut filled: BTreeMap<String, HashSet<String>> = BTreeMap::new();
    let has = |data: &Map<String, Value>, field: &str| data.get(field).is_some_and(|v| !v.is_null());
    let mut query = ListQuery {
        locale: None,
        fallback: None,
        parent: None,
        links: None,
        page_types: None,
        collection: old.key().to_owned(),
        source: Source::Draft,
        content: hazel_cms_store::Content::Whole,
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
            variants += 1;
            let copies = [
                Some((&e.data, e.page_type.as_deref())),
                e.published.as_ref().map(|p| (p, e.published_page_type.as_deref())),
            ];
            for (before, ty) in copies.into_iter().flatten() {
                for f in migrate.remove.iter().filter(|f| has(before, f)) {
                    removed.entry(f.clone()).or_default().insert(e.id.clone());
                }
                let mut data = before.clone();
                migrate.apply(new, ty, &mut data, true);
                for f in migrate.fill.keys() {
                    let old_name = migrate
                        .rename
                        .iter()
                        .find(|(_, to)| *to == f)
                        .map_or(f, |(from, _)| from);
                    if has(&data, f) && !has(before, old_name) {
                        filled.entry(f.clone()).or_default().insert(e.id.clone());
                    }
                }
                let ty = new.type_or_default(ty);
                let fields = new.fields_for(ty.as_deref());
                let mut explained = false;
                let mut misfit = |field: &str, code: &str, message: String| {
                    let slot = misfits
                        .entry((field.to_owned(), code == "no_value"))
                        .or_insert_with(|| (code.to_owned(), message, HashSet::new()));
                    slot.2.insert(e.id.clone());
                };
                for (k, v) in &data {
                    if !v.is_null() && !fields.iter().any(|f| f.name == *k) {
                        misfit(k, "holds_content", format!("`{k}` is not a field any more"));
                        explained = true;
                    }
                }
                for f in fields.iter().filter(|f| f.required && !has(&data, &f.name)) {
                    misfit(
                        &f.name,
                        "no_value",
                        "it has no value, and the field is required (`migrate.fill` can fill one in)".into(),
                    );
                    explained = true;
                }
                for err in new.validate_typed(ty.as_deref(), &Value::Object(data), "") {
                    let field = err.path.trim_start_matches('/').split('/').next().unwrap_or("");
                    if field.is_empty() && explained {
                        continue;
                    }
                    misfit(field, err.code.as_deref().unwrap_or("misfit"), err.message.clone());
                }
            }
        }
        match page.next {
            Some(next) => query.after = Some(next),
            None => break,
        }
    }
    let after = field_schemas(new);
    let before = field_schemas(old);
    for ((field, _), (code, message, ids)) in misfits {
        let n = ids.len() as u64;
        let entries = count(n, "entry", "entries");
        let (path, message) = if field.is_empty() {
            (String::new(), format!("{entries} would no longer fit: {message}"))
        } else if before.contains_key(&field) && !after.contains_key(&field) {
            (
                format!("/fields/{field}"),
                format!(
                    "`{field}` still holds content in {entries}; name it in `migrate.remove` to remove it with \
                     its content, or in `migrate.rename` to rename it"
                ),
            )
        } else {
            (
                format!("/fields/{field}"),
                format!("{entries} would no longer fit `{field}`: {message}"),
            )
        };
        problems.push(FieldError::new(path, message).with_code(code).with_entries(n));
    }
    let sizes = |m: BTreeMap<String, HashSet<String>>| m.into_iter().map(|(k, v)| (k, v.len() as u64)).collect();
    Ok(Content {
        variants,
        removed: sizes(removed),
        filled: sizes(filled),
    })
}

/// What people call a field, when its schema says.
fn label_of(schema: &Value) -> Option<&str> {
    schema
        .get("x-cms-label")
        .or_else(|| schema.get("title"))
        .and_then(Value::as_str)
}

fn field_label(schema: &Value, name: &str) -> String {
    label_of(schema).map_or_else(|| format!("`{name}`"), |l| format!("“{l}” ({name})"))
}

fn creation(new: &Model) -> Change {
    let n = new.fields.len();
    let sentence = format!(
        "New content type “{}” ({}), a {}, with {n} field{}",
        new.label,
        new.name,
        new.kind.as_str(),
        if n == 1 { "" } else { "s" }
    );
    Change::new("created", sentence).of(&new.name, &new.label)
}

/// The fields of a model in their order, those of the page types after the shared ones.
fn field_order(m: &Model) -> Vec<String> {
    let mut v: Vec<String> = m.fields.iter().map(|f| f.name.clone()).collect();
    for f in m.types.iter().flat_map(|t| &t.fields) {
        if !v.contains(f) {
            v.push(f.clone());
        }
    }
    v
}

fn list_changes(old: &Model, new: &Model, migrate: &Migrate, content: &Content) -> Vec<Change> {
    let mut out = Vec::new();
    if old.label != new.label {
        let sentence = format!("Renamed from “{}” to “{}”", old.label, new.label);
        out.push(Change::new("label", sentence).of(&new.name, &new.label).was(&old.label));
    }
    if old.public != new.public {
        out.push(if new.public {
            Change::new("public", "The public API now serves it")
        } else {
            Change::new("not_public", "The public API no longer serves it")
        });
    }
    if old.is_shareable() != new.is_shareable() {
        out.push(if new.is_shareable() {
            Change::new("shareable", "People can make single entries readable by everyone")
        } else {
            Change::new(
                "not_shareable",
                "Entries that people made readable by everyone no longer are",
            )
        });
    }
    if new.localized && !old.localized {
        let sentence = if content.variants == 0 {
            "Entries have a version per language"
        } else {
            "Entries have a version per language; those there are become the default language’s"
        };
        out.push(Change::new("localized", sentence).entries(content.variants));
    }
    let before = field_schemas(old);
    let after = field_schemas(new);
    // The fields as they were, under the names they have now.
    let was: HashMap<&str, (&str, &Value)> = before
        .iter()
        .map(|(k, v)| (migrate.renamed(k), (k.as_str(), v)))
        .collect();
    for name in field_order(new) {
        let schema = &after[&name];
        let label = field_label(schema, &name);
        let plain = label_of(schema).unwrap_or(&name);
        let of = |code: &str, sentence: String| Change::new(code, sentence).of(&name, plain);
        let filled = content.filled.get(&name).map(|n| {
            let sentence = format!(
                "{label} is filled in for {} without a value",
                count(*n, "entry", "entries")
            );
            of("field_filled", sentence).entries(*n)
        });
        let Some((old_name, old_schema)) = was.get(name.as_str()) else {
            out.push(of("field_added", format!("New field {label}")));
            out.extend(filled);
            continue;
        };
        if *old_name != name {
            let sentence = format!(
                "Field {} is now {label}, with its content",
                field_label(old_schema, old_name)
            );
            out.push(of("field_renamed", sentence).was(old_name));
        }
        let old_plain = label_of(old_schema).unwrap_or(old_name);
        let relabelled = old_plain != plain && label_of(schema).is_some();
        if relabelled && *old_name == name {
            let sentence = format!("Field {} is now called “{plain}”", field_label(old_schema, old_name));
            out.push(of("field_label", sentence).was(old_plain));
        }
        let rest = |s: &Value| {
            let mut s = s.clone();
            if let Some(o) = s.as_object_mut().filter(|_| relabelled) {
                o.remove("x-cms-label");
                o.remove("title");
            }
            s
        };
        if *old_name == name && rest(old_schema) != rest(schema) {
            out.push(of("field_changed", format!("Field {label} changed")));
        }
        let required = |m: &Model, f: &str| m.field(f).is_some_and(|f| f.required);
        if required(old, old_name) != required(new, &name) {
            out.push(if required(new, &name) {
                of("field_required", format!("{label} is now required"))
            } else {
                of("field_optional", format!("{label} is no longer required"))
            });
        }
        out.extend(filled);
    }
    for name in field_order(old) {
        if migrate.rename.contains_key(&name) || after.contains_key(&name) {
            continue;
        }
        let label = field_label(&before[&name], &name);
        let held = content.removed.get(&name).copied().unwrap_or(0);
        let sentence = if held > 0 {
            format!(
                "Field {label} removed, with its content in {} (older versions in the history keep it)",
                count(held, "entry", "entries")
            )
        } else {
            format!("Field {label} removed (no entry used it)")
        };
        let plain = label_of(&before[&name]).unwrap_or(&name);
        out.push(Change::new("field_removed", sentence).of(&name, plain).entries(held));
    }
    for t in &new.types {
        if old.page_type(&t.name).is_none() {
            let sentence = format!("New page type “{}” ({})", t.label, t.name);
            out.push(Change::new("type_added", sentence).of(&t.name, &t.label));
        }
    }
    for t in &old.types {
        if new.page_type(&t.name).is_none() {
            let sentence = format!("Page type “{}” ({}) removed (no page had it)", t.label, t.name);
            out.push(Change::new("type_removed", sentence).of(&t.name, &t.label));
        }
    }
    if out.is_empty() && field_order(old) != field_order(new) {
        out.push(Change::new("order", "Fields in a new order"));
    }
    if out.is_empty() && old.schema != new.schema {
        out.push(Change::new("settings", "Settings changed"));
    }
    out
}

/// A stored content type as a model file (YAML), to keep in a models directory.
///
/// Put into a models directory, the file takes the place of the stored type at the next start, as
/// long as the two say the same. Its entries stay.
#[utoipa::path(
    get,
    path = "/admin/api/models/{name}/file",
    operation_id = "getModelFile",
    tags = ["Models"],
    params(("name" = String, Path, description = "Model name")),
    responses(
        (status = 200, description = "The model file", content_type = "application/yaml", body = String),
        (status = 401, description = "Not signed in", body = crate::error::UnauthenticatedBody),
        (status = 403, description = "Admins and keys with `manage:models` only", body = crate::error::ErrorBody),
        (status = 404, description = "No such model", body = crate::error::ErrorBody),
        (status = 409, description = "The model is defined in a file", body = crate::error::ErrorBody),
    )
)]
pub async fn model_file(
    State(state): State<AppState>,
    access: Access,
    Path(name): Path<String>,
) -> Result<Response, ApiError> {
    access.require(Action::ManageModels)?;
    let current = state.models();
    if current.get(&name).is_none() {
        return Err(ApiError::not_found(format!("no model `{name}`")));
    }
    let definition = current.definition(&name).ok_or_else(|| defined_in_file(&name))?;
    let yaml = serde_norway::to_string(definition).map_err(|e| ApiError::internal(e.to_string()))?;
    let headers = [
        (http::header::CONTENT_TYPE, "application/yaml; charset=utf-8".to_owned()),
        // Model names are a-z, 0-9, `_` and `-`.
        (
            http::header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{name}.yaml\""),
        ),
    ];
    Ok((headers, yaml).into_response())
}
