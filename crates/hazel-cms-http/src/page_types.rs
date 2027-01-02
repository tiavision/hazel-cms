//! Page types (M9): which type a page is, and where a type may go in the tree.

use hazel_cms_core::{Entry, FieldError, Model};
use hazel_cms_store::{Lookup, Retyped, Source};
use serde_json::{Map, Value};

use crate::error::ApiError;
use crate::state::AppState;

/// The `type` a request body names, if any. 422 for a model without types or an unknown type.
pub(crate) fn requested(m: &Model, body: &Value) -> Result<Option<String>, ApiError> {
    match body.get("type") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(t)) if m.page_type(t).is_some() => Ok(Some(t.clone())),
        Some(_) if !m.has_types() => Err(ApiError::field("/type", "this collection has no page types")),
        Some(_) => Err(ApiError::field(
            "/type",
            format!(
                "unknown type; choose one of: {}",
                m.types.iter().map(|t| t.name.as_str()).collect::<Vec<_>>().join(", ")
            ),
        )),
    }
}

/// The type of the page `parent_id` (its draft), or `None` for the top level.
async fn parent_type(
    state: &AppState,
    m: &Model,
    parent_id: Option<&str>,
    locale: &str,
) -> Result<Option<String>, ApiError> {
    let Some(p) = parent_id else { return Ok(None) };
    // The tree is shared by every language: the parent's version in this language, else in
    // the default one, else any. A missing parent is reported by the store as a field error.
    for l in state.locale_chain(locale) {
        if let Some(e) = state.store().get_entry(m.key(), &l, Lookup::Id(p)).await? {
            return Ok(m.type_or_default(e.page_type.as_deref()));
        }
    }
    if let Some(e) = state.store().get_entry(m.key(), locale, Lookup::Id(p)).await? {
        return Ok(m.type_or_default(e.page_type.as_deref()));
    }
    Ok(state
        .store()
        .entry_variants(m.key(), p)
        .await?
        .into_iter()
        .next()
        .and_then(|e| m.type_or_default(e.page_type.as_deref())))
}

/// 422 (at `at`) unless a page of type `ty` may sit under `parent_id` (`None`: the top level).
pub(crate) async fn check_place(
    state: &AppState,
    m: &Model,
    parent_id: Option<&str>,
    locale: &str,
    ty: Option<&str>,
    at: &str,
) -> Result<(), ApiError> {
    let Some(ty) = ty.filter(|_| m.has_types()) else {
        return Ok(());
    };
    let parent = parent_type(state, m, parent_id, locale).await?;
    if m.may_place(parent.as_deref(), ty) {
        return Ok(());
    }
    let label = |t: &str| m.page_type(t).map_or(t.to_owned(), |x| x.label.clone());
    let msg = match &parent {
        None => format!("a {} cannot be a top-level page", label(ty)),
        Some(p) => format!("a {} cannot go under a {}", label(ty), label(p)),
    };
    Err(ApiError::field(at, msg))
}

/// 422 unless every child of `id` may stay under a page of type `ty` (after a type change).
pub(crate) async fn check_children(
    state: &AppState,
    m: &Model,
    id: &str,
    locale: &str,
    ty: Option<&str>,
) -> Result<(), ApiError> {
    let Some(ty) = ty.filter(|_| m.has_types()) else {
        return Ok(());
    };
    let nodes = state
        .store()
        .tree_nodes(m.key(), &state.locale_chain(locale), Source::Draft, None)
        .await?;
    for n in nodes.iter().filter(|n| n.parent_id.as_deref() == Some(id)) {
        let child = m.type_or_default(n.page_type.as_deref()).unwrap_or_default();
        if !m.may_place(Some(ty), &child) {
            return Err(ApiError::field(
                "/type",
                format!("its child page `{}` (a {child}) cannot go under this type", n.path),
            ));
        }
    }
    Ok(())
}

/// Validates data as a page of type `ty`.
pub(crate) fn check(m: &Model, ty: Option<&str>, data: &Map<String, Value>) -> Result<(), ApiError> {
    let errors: Vec<FieldError> = m.validate_typed(ty, &Value::Object(data.clone()), "/data");
    if errors.is_empty() {
        Ok(())
    } else {
        Err(ApiError::validation(errors))
    }
}

/// A page has one type in every language. When `e` changes to type `ty` (saved with `data`),
/// returns its other language versions' drafts as the new type: fields the type lacks go (their
/// revisions keep them), and fields it has that a version lacks are copied from `data`.
pub(crate) async fn retype_others(
    state: &AppState,
    m: &Model,
    e: &Entry,
    ty: Option<&str>,
    data: &Map<String, Value>,
) -> Result<Vec<Retyped>, ApiError> {
    if !m.has_types() || m.type_or_default(e.page_type.as_deref()).as_deref() == ty {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for v in state.store().entry_variants(m.key(), &e.id).await? {
        if v.row_id == e.row_id {
            continue;
        }
        let mut d = v.data.clone();
        m.drop_foreign_fields(ty, &mut d);
        for f in m.fields_for(ty) {
            if !d.contains_key(&f.name)
                && let Some(x) = data.get(&f.name)
            {
                d.insert(f.name.clone(), x.clone());
            }
        }
        if let Some(err) = m
            .validate_typed(ty, &Value::Object(d.clone()), "/data")
            .into_iter()
            .next()
        {
            return Err(ApiError::field(
                "/type",
                format!(
                    "the `{}` version does not fit this type ({} at {}); every language has the same type",
                    v.locale, err.message, err.path
                ),
            ));
        }
        out.push(Retyped {
            row_id: v.row_id.clone(),
            rev: v.rev,
            derived: crate::wiki::derive(state.search_mode(), m, &v.locale, &d),
            data: d,
        });
    }
    Ok(out)
}
