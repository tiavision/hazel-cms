//! Personal collections: what a person owns, apart from the collections everyone shares.
//!
//! Each person's entries of a personal model are stored under a key of their own
//! ([`hazel_cms_core::Model::key`]), so lists, trees, search and links of one person cannot reach another's, and
//! code that knows nothing of owners finds nothing at all.

use axum::Json;
use axum::extract::{Path, RawQuery, State};
use hazel_cms_store::{Lookup, PersonalData, Source, StoreError};
use serde_json::{Value, json};

use crate::admin::collection_api;
use crate::auth::{Access, Action};
use crate::entry_json::admin_entry;
use crate::error::ApiError;
use crate::locales::{LocaleParams, add_locales};
use crate::state::AppState;
use crate::tree::Breadcrumb;
use crate::wiki::{ViewOptions, decorate_for, md_trees};

/// `GET /admin/api/collections/{collection}/by-path?path=guides/setup`: one of the caller's own
/// pages, ready to show. A site calls it with the session of the person it shows the page to.
///
/// The entry, with what the public API adds to a published one: `links`, `breadcrumbs` and
/// (`?md=tree`) `md`, and `entry:` links as site URLs (unless `?links=raw`). Links to the
/// person's other personal pages lead to them as they are now; links to shared entries lead to
/// their published copies.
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
    if !m.personal || !m.is_tree() {
        return Err(ApiError::not_found(format!(
            "`{name}` is not a personal tree; look up shared pages with /api/v1/{name}/by-path"
        )));
    }
    let opts = ViewOptions::parse(query.as_deref())?;
    let path = crate::public::path_param(query.as_deref())?;
    let mut found = None;
    for locale in lp.chain(&state, m)? {
        found = state.store().get_entry(m.key(), &locale, Lookup::Path(&path)).await?;
        if found.is_some() {
            break;
        }
    }
    let mut e = found.ok_or_else(|| ApiError::not_found("you have no page at this path"))?;
    // Trees of the Markdown are stored on publish; a personal page is never published.
    e.published_md = opts.md.then(|| md_trees(m, &e.data)).flatten();
    let mut v = [admin_entry(m, &e)];
    decorate_for(&state, Some(&access), m, &[&e], &mut v, opts).await?;
    add_locales(&state, m, &mut v, false).await?;
    let [mut v] = v;
    let up = state
        .store()
        .ancestors(
            m.key(),
            &e.id,
            &state.locale_chain(&e.locale),
            Source::Draft,
            m.title_field.as_deref(),
        )
        .await?;
    let up: Vec<Breadcrumb> = up
        .into_iter()
        .map(|n| Breadcrumb {
            id: n.id,
            title: n.title,
            path: n.path,
        })
        .collect();
    v["breadcrumbs"] = json!(up);
    Ok(Json(v))
}

/// Deletes the personal entries and media of `owner` (see [`crate::auth::Access::owner`]), with
/// the files nothing else uses.
pub async fn delete_personal(state: &AppState, owner: &str) -> Result<PersonalData, StoreError> {
    let gone = state.store().delete_personal(owner).await?;
    for hash in &gone.unused_hashes {
        if let Some(blobs) = state.blobs()
            && let Err(e) = blobs.delete(hash).await
        {
            tracing::warn!(error = %e, %hash, "could not delete a media file");
        }
        crate::images::delete_variants(state, hash).await;
    }
    Ok(gone)
}
