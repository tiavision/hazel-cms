//! The reading view: pages ready to show to a signed-in person, whether or not their collection is
//! public. A site calls it with the session of the person it shows the page to.

use axum::Json;
use axum::extract::{Path, RawQuery, State};
use hazel_cms_core::Model;
use hazel_cms_store::{Lookup, Source};
use serde_json::{Value, json};

use crate::admin::collection_api;
use crate::auth::{Access, Action};
use crate::entry_json::{admin_entry, public_entry};
use crate::error::ApiError;
use crate::locales::{LocaleParams, add_locales};
use crate::public::{path_param, with_published_relations};
use crate::state::AppState;
use crate::tree::{Breadcrumb, breadcrumbs};
use crate::wiki::{ViewOptions, decorate_for, md_trees};

/// `GET /admin/api/collections/{collection}/by-path?path=guides/setup`: a page of a tree the
/// caller may read.
///
/// Of a shared tree it is the published copy, as the public API shows one, and links lead to the
/// published pages of every collection the caller may read. Of a personal tree it is the caller's
/// own page as it is now, since those are never published.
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
    let page = if m.personal {
        own_page(&state, &access, m, &path, opts, &lp).await?
    } else {
        published_page(&state, &access, m, &path, opts, &lp).await?
    };
    Ok(Json(page))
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
    Ok(v)
}

async fn own_page(
    state: &AppState,
    access: &Access,
    m: &Model,
    path: &str,
    opts: ViewOptions,
    lp: &LocaleParams,
) -> Result<Value, ApiError> {
    let mut found = None;
    for locale in lp.chain(state, m)? {
        found = state.store().get_entry(m.key(), &locale, Lookup::Path(path)).await?;
        if found.is_some() {
            break;
        }
    }
    let mut e = found.ok_or_else(|| ApiError::not_found("you have no page at this path"))?;
    // Trees of the Markdown are stored on publish; a personal page is never published.
    e.published_md = opts.md.then(|| md_trees(m, &e.data)).flatten();
    let mut v = [admin_entry(m, &e)];
    decorate_for(state, Some(access), m, &[&e], &mut v, opts).await?;
    add_locales(state, m, &mut v, false).await?;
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
    Ok(v)
}
