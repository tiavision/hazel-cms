//! The reading view: pages ready to show to a signed-in person, whether or not their collection is
//! public. A site calls it with the session of the person it shows the page to.

use axum::Json;
use axum::extract::{Path, RawQuery, State};
use hazel_cms_core::Model;
use hazel_cms_store::Lookup;
use serde_json::{Value, json};

use crate::admin::collection_api;
use crate::auth::{Access, Action};
use crate::entry_json::public_entry;
use crate::error::ApiError;
use crate::locales::{LocaleParams, add_locales};
use crate::public::{path_param, with_published_relations};
use crate::state::AppState;
use crate::tree::breadcrumbs;
use crate::wiki::{ViewOptions, decorate_for};

/// `GET /admin/api/collections/{collection}/by-path?path=guides/setup`: a page of a tree the
/// caller may read.
///
/// It is the published copy for everyone, as the public API shows one, also for who may edit the page:
/// they learn from `changed` that there is more in the draft. Links lead to the published pages of every
/// collection the caller may read, and in a space to those of that space.
pub async fn by_path(
    State(state): State<AppState>,
    access: Access,
    Path(name): Path<String>,
    RawQuery(query): RawQuery,
    lp: LocaleParams,
) -> Result<Json<Value>, ApiError> {
    let api = collection_api(&state, &access, &name)?;
    let m = &api.model;
    access.require(Action::Read { collection: &m.name })?;
    if !m.is_tree() {
        return Err(ApiError::not_found(format!("`{name}` is not a tree")));
    }
    let opts = ViewOptions::parse(query.as_deref())?;
    let path = path_param(query.as_deref())?;
    Ok(Json(published_page(&state, &access, m, &path, opts, &lp).await?))
}

async fn published_page(
    state: &AppState,
    access: &Access,
    m: &Model,
    path: &str,
    opts: ViewOptions,
    lp: &LocaleParams,
) -> Result<Value, ApiError> {
    let mut found = None;
    for locale in lp.chain(state, m)? {
        found = state
            .store()
            .get_entry(m.key(), &locale, Lookup::PublishedPath(path))
            .await?
            .filter(|e| e.published.is_some());
        if found.is_some() {
            break;
        }
    }
    let e = found.ok_or_else(|| ApiError::not_found("no published page at this path"))?;
    let v = public_entry(m, &e, None).expect("published");
    let mut v = with_published_relations(state, m, [v]).await?;
    decorate_for(state, Some(access), m, &[&e], &mut v, opts).await?;
    add_locales(state, m, &mut v, true).await?;
    let [mut v] = v;
    v["breadcrumbs"] = json!(breadcrumbs(state, m, &e.id, &e.locale).await?);
    let edit = Action::Update {
        collection: &m.name,
        owner: &e.created_by,
    };
    if access.check(edit).is_ok() {
        v["changed"] = json!(e.has_unpublished_changes());
    }
    if m.is_shareable() {
        v["public"] = json!(e.is_public);
    }
    Ok(v)
}
