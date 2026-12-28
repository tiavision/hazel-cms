//! The reading view: pages ready to show to a signed-in person, whether or not their collection is
//! public. A site calls it with the session of the person it shows the page to.

use axum::Json;
use axum::extract::{Path, RawQuery, State};
use hazel_cms_store::Lookup;
use serde_json::{Value, json};

use crate::admin::collection_api;
use crate::auth::{Access, Action};
use crate::error::ApiError;
use crate::locales::LocaleParams;
use crate::public::{find_published, path_param, show};
use crate::related::{self, add_related};
use crate::state::AppState;
use crate::tree::breadcrumbs;
use crate::wiki::ViewOptions;

/// `GET /admin/api/collections/{collection}/by-path?path=guides/setup`: a page of a tree the
/// caller may read.
///
/// It is the published copy for everyone, as the public API shows one, also for who may edit the page:
/// they learn from `changed` that there is more in the draft. Links lead to the published pages of every
/// collection the caller may read, and in a space to those of that space. So do the entries in `related`.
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
    let related = related::parse(&state, m, false, query.as_deref())?;
    let path = path_param(query.as_deref())?;
    let found = find_published(&state, m, Lookup::PublishedPath(&path), &lp).await?;
    let (e, moved_from) = found.ok_or_else(|| ApiError::not_found("no published page at this path"))?;
    let mut v = show(&state, Some(&access), m, &[&e], None, opts).await?;
    add_related(&state, Some(&access), m, &[&e], &mut v, &related, opts).await?;
    let mut v = v.remove(0);
    v["breadcrumbs"] = json!(breadcrumbs(&state, m, &e.id, &e.locale).await?);
    if let Some(a) = moved_from {
        v["moved_from"] = json!(a);
    }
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
    Ok(Json(v))
}
