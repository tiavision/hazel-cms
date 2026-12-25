//! Tree collections: navigation (`/tree`), children, breadcrumbs and moves.

use std::collections::HashMap;

use axum::body::Bytes;
use axum::extract::{Path, RawQuery, State};
use axum::response::Response;
use hazel_cms_core::Model;
use hazel_cms_store::{EntryMove, Source, StoreError, TreeNode};
use http::{HeaderMap, StatusCode};
use serde::Serialize;
use serde_json::{Value, json};
use utoipa::ToSchema;

use crate::admin::{collection_api, entry_response, load, store_error};
use crate::auth::{Access, Action, PublicAccess};
use crate::body::{if_match, json_body};
use crate::entry_json::public_entry;
use crate::error::ApiError;
use crate::listing;
use crate::locales::{LocaleParams, add_locales};
use crate::public::{json_with_etag, public_model};
use crate::state::AppState;

/// The deepest `depth` a tree request may ask for.
pub const MAX_TREE_DEPTH: u32 = 64;

/// One page in a navigation tree.
#[derive(Debug, Serialize, ToSchema)]
pub struct TreeNodeBody {
    pub id: String,
    /// The parent shown in this tree: the nearest published ancestor in the public API.
    #[schema(nullable)]
    pub parent_id: Option<String>,
    #[schema(nullable)]
    pub title: Option<String>,
    pub slug: String,
    /// Slugs from the root joined by `/`.
    pub path: String,
    /// Sort key among siblings.
    pub position: String,
    /// 1 for the pages right below the root of the request.
    pub depth: u32,
    /// How many child pages it has, also below the requested depth.
    pub children: u32,
    /// The page type, for trees with page types.
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub page_type: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct TreeBody {
    /// Pages in tree order (a parent before its children, siblings by position).
    pub items: Vec<TreeNodeBody>,
}

/// One page in the admin tree: drafts included.
#[derive(Debug, Serialize, ToSchema)]
pub struct AdminTreeNodeBody {
    pub id: String,
    #[schema(nullable)]
    pub parent_id: Option<String>,
    #[schema(nullable)]
    pub title: Option<String>,
    pub slug: String,
    pub path: String,
    pub position: String,
    pub depth: u32,
    pub children: u32,
    /// `draft` or `published`.
    pub status: String,
    /// Whether a published copy exists.
    pub published: bool,
    /// Whether the draft differs from the published copy.
    pub changed: bool,
    /// Models with `x-cms-share-url`: whether everyone can read what is published of it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub public: Option<bool>,
    /// The page type, for trees with page types.
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub page_type: Option<String>,
    /// Localized models: the language shown. The tree is shared by every language; a page
    /// without a version in the language asked for shows in the default one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AdminTreeBody {
    pub items: Vec<AdminTreeNodeBody>,
}

/// An ancestor of a page, for breadcrumbs.
#[derive(Debug, Serialize, ToSchema)]
pub struct Breadcrumb {
    pub id: String,
    #[schema(nullable)]
    pub title: Option<String>,
    pub path: String,
}

/// Where to move a page.
#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MoveBody {
    pub parent_id: Option<String>,
    #[serde(default)]
    pub after: Option<String>,
}

/// The JSON Schema of [`MoveBody`] (written out: `parent_id` is required but may be null).
pub fn move_body_schema() -> Value {
    json!({
        "type": "object",
        "required": ["parent_id"],
        "properties": {
            "parent_id": { "type": ["string", "null"], "description": "The new parent, or null for the top level." },
            "after": { "type": ["string", "null"], "description": "The sibling to place it after; null or left out for the first place." },
        },
        "additionalProperties": false,
    })
}

struct TreeQuery {
    root: Option<String>,
    depth: u32,
    /// Admin tree: only published pages, as they were published.
    published: bool,
}

fn tree_query(raw: Option<&str>) -> Result<TreeQuery, ApiError> {
    let pairs: Vec<(String, String)> =
        serde_urlencoded::from_str(raw.unwrap_or("")).map_err(|_| ApiError::bad_request("malformed query string"))?;
    let mut q = TreeQuery {
        root: None,
        depth: MAX_TREE_DEPTH,
        published: false,
    };
    for (k, v) in pairs {
        match k.as_str() {
            "root" if !v.trim_matches('/').is_empty() => q.root = Some(v.trim_matches('/').to_owned()),
            "depth" => {
                q.depth = v
                    .parse::<u32>()
                    .ok()
                    .filter(|d| (1..=MAX_TREE_DEPTH).contains(d))
                    .ok_or_else(|| {
                        ApiError::bad_request(format!("`depth` must be a whole number from 1 to {MAX_TREE_DEPTH}"))
                    })?;
            }
            "published" => {
                q.published = match v.as_str() {
                    "true" => true,
                    "false" => false,
                    _ => return Err(ApiError::bad_request("`published` is `true` or `false`")),
                }
            }
            _ => {}
        }
    }
    Ok(q)
}

/// A tree laid out for output: `(node, depth, child count)` in tree order.
pub(crate) struct Layout<'a> {
    pub rows: Vec<(&'a TreeNode, Option<&'a str>, u32, u32)>,
}

/// Lays out `nodes` below `root` (an id or a path; the top level when `None`), `depth` levels
/// deep. With `published_only`, pages never published are left out and their children hang
/// from the nearest published ancestor.
pub(crate) fn layout<'a>(
    nodes: &'a [TreeNode],
    root: Option<&str>,
    depth: u32,
    published_only: bool,
) -> Result<Layout<'a>, ApiError> {
    let by_id: HashMap<&str, &TreeNode> = nodes.iter().map(|n| (n.id.as_str(), n)).collect();
    let visible = |n: &TreeNode| !published_only || n.published;
    // The parent each visible page hangs from.
    let effective_parent = |n: &'a TreeNode| -> Option<&'a str> {
        let mut p = n.parent_id.as_deref();
        let mut guard = 0;
        while let Some(id) = p {
            match by_id.get(id) {
                Some(pn) if visible(pn) => return Some(id),
                Some(pn) if guard < 256 => {
                    p = pn.parent_id.as_deref();
                    guard += 1;
                }
                _ => return None,
            }
        }
        None
    };
    let mut children: HashMap<Option<&str>, Vec<&TreeNode>> = HashMap::new();
    let mut parents: HashMap<&str, Option<&str>> = HashMap::new();
    for n in nodes.iter().filter(|n| visible(n)) {
        let p = effective_parent(n);
        parents.insert(n.id.as_str(), p);
        children.entry(p).or_default().push(n);
    }
    for list in children.values_mut() {
        list.sort_by(|a, b| a.position.cmp(&b.position).then(a.id.cmp(&b.id)));
    }
    let start: Option<&str> = match root {
        None => None,
        Some(r) => {
            let found = by_id
                .get(r)
                .copied()
                .or_else(|| nodes.iter().find(|n| n.path == r))
                .filter(|n| visible(n))
                .ok_or_else(|| ApiError::not_found("no such page for `root`"))?;
            Some(found.id.as_str())
        }
    };
    let mut rows = Vec::new();
    let mut stack: Vec<(&TreeNode, u32)> = children
        .get(&start)
        .map(|l| l.iter().rev().map(|n| (*n, 1)).collect())
        .unwrap_or_default();
    while let Some((n, d)) = stack.pop() {
        let kids = children.get(&Some(n.id.as_str()));
        rows.push((n, parents[n.id.as_str()], d, kids.map_or(0, |k| k.len() as u32)));
        if d < depth
            && let Some(kids) = kids
        {
            stack.extend(kids.iter().rev().map(|k| (*k, d + 1)));
        }
    }
    Ok(Layout { rows })
}

fn tree_model(state: &AppState, name: &str) -> Result<std::sync::Arc<Model>, ApiError> {
    let m = public_model(state, name)?;
    if !m.is_tree() {
        return Err(ApiError::not_found(format!("`{name}` is not a tree")));
    }
    Ok(m)
}

/// The nodes of a tree as they were published, for [`layout`] with `published_only`.
async fn published_nodes(state: &AppState, m: &Model, lp: &LocaleParams) -> Result<Vec<TreeNode>, ApiError> {
    // The tree is shared by every language: read it with the default language's pages, which
    // keep its shape but show only with `fallback=true`.
    let locale = lp.resolve(state, m)?;
    let shown = lp.chain(state, m)?;
    let mut nodes = state
        .store()
        .tree_nodes(
            m.key(),
            &state.locale_chain(&locale),
            Source::Published,
            m.title_field.as_deref(),
        )
        .await?;
    for n in nodes
        .iter_mut()
        .filter(|n| !n.locale.is_empty() && !shown.contains(&n.locale))
    {
        n.published = false;
    }
    Ok(nodes)
}

/// `GET /api/v1/{collection}/tree`
pub async fn public_tree(
    State(state): State<AppState>,
    _access: PublicAccess,
    Path(name): Path<String>,
    RawQuery(query): RawQuery,
    lp: LocaleParams,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let m = tree_model(&state, &name)?;
    let q = tree_query(query.as_deref())?;
    let nodes = published_nodes(&state, &m, &lp).await?;
    let l = layout(&nodes, q.root.as_deref(), q.depth, true)?;
    let items: Vec<TreeNodeBody> = l
        .rows
        .into_iter()
        .map(|(n, parent, depth, children)| TreeNodeBody {
            id: n.id.clone(),
            parent_id: parent.map(str::to_owned),
            title: n.title.clone(),
            slug: n.slug.clone(),
            path: n.path.clone(),
            position: n.position.clone(),
            depth,
            children,
            page_type: m.type_or_default(n.page_type.as_deref()),
        })
        .collect();
    Ok(json_with_etag(&headers, &json!(TreeBody { items })))
}

/// `GET /api/v1/{collection}/{id}/children`: a page of the published children, by position.
pub async fn public_children(
    State(state): State<AppState>,
    _access: PublicAccess,
    Path((name, id)): Path<(String, String)>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let m = tree_model(&state, &name)?;
    let raw = query.unwrap_or_default();
    // Siblings come in their order unless the client sorts otherwise.
    let raw = if raw.split('&').any(|p| p.starts_with("sort=")) {
        raw
    } else if raw.is_empty() {
        "sort=position".to_owned()
    } else {
        format!("{raw}&sort=position")
    };
    let mut parsed = listing::parse(&m, Some(&raw), false, state.time_zone())?;
    let locale = parsed.resolve_locale(&state, &m)?;
    let parent = state
        .store()
        .get_entry(m.key(), &locale, hazel_cms_store::Lookup::Id(&id))
        .await?
        .filter(|e| e.published.is_some())
        .ok_or_else(|| ApiError::not_found("no such published entry"))?;
    parsed.query.parent = Some(parent.id);
    let opts = crate::wiki::ViewOptions::parse(Some(&raw))?;
    let page = state.store().list_entries(&parsed.query).await?;
    let sources: Vec<&hazel_cms_core::Entry> = page.items.iter().filter(|e| e.published.is_some()).collect();
    let items: Vec<Value> = sources
        .iter()
        .filter_map(|e| public_entry(&m, e, parsed.fields.as_deref()))
        .collect();
    let mut items = crate::public::with_published_relations(&state, &m, items).await?;
    crate::wiki::decorate(&state, &m, &sources, &mut items, opts).await?;
    add_locales(&state, &m, &mut items, true).await?;
    let next = page.next.map(|p| listing::encode_cursor(&parsed.sort, &p));
    Ok(json_with_etag(&headers, &json!({ "items": items, "next": next })))
}

/// The published ancestors of a published page, root first.
pub(crate) async fn breadcrumbs(
    state: &AppState,
    m: &Model,
    id: &str,
    locale: &str,
) -> Result<Vec<Breadcrumb>, ApiError> {
    let up = state
        .store()
        .ancestors(
            m.key(),
            id,
            &state.locale_chain(locale),
            Source::Published,
            m.title_field.as_deref(),
        )
        .await?;
    Ok(up
        .into_iter()
        .filter(|n| n.published)
        .map(|n| Breadcrumb {
            id: n.id,
            title: n.title,
            path: n.path,
        })
        .collect())
}

/// `GET /admin/api/collections/{collection}/tree`: every page, drafts included, or with
/// `published=true` the published ones as the public API would list them. Those who only read in a shared
/// space always get these.
pub async fn admin_tree(
    State(state): State<AppState>,
    access: Access,
    Path(name): Path<String>,
    RawQuery(query): RawQuery,
    lp: LocaleParams,
) -> Result<axum::Json<AdminTreeBody>, ApiError> {
    let api = collection_api(&state, &access, &name)?;
    let m = &api.model;
    access.require(Action::Read { collection: &m.name })?;
    if !m.is_tree() {
        return Err(ApiError::not_found(format!("`{name}` is not a tree")));
    }
    let mut q = tree_query(query.as_deref())?;
    q.published |= !access.sees_drafts();
    let nodes = if q.published {
        published_nodes(&state, m, &lp).await?
    } else {
        let locale = lp.resolve(&state, m)?;
        state
            .store()
            .tree_nodes(
                m.key(),
                &state.locale_chain(&locale),
                Source::Draft,
                m.title_field.as_deref(),
            )
            .await?
    };
    let l = layout(&nodes, q.root.as_deref(), q.depth, q.published)?;
    let items = l
        .rows
        .into_iter()
        .map(|(n, parent, depth, children)| AdminTreeNodeBody {
            id: n.id.clone(),
            parent_id: parent.map(str::to_owned),
            title: n.title.clone(),
            slug: n.slug.clone(),
            path: n.path.clone(),
            position: n.position.clone(),
            depth,
            children,
            status: n.status.clone(),
            published: n.published,
            changed: n.changed && access.sees_drafts(),
            public: m.is_shareable().then_some(n.is_public),
            page_type: m.type_or_default(n.page_type.as_deref()),
            locale: m.localized.then(|| n.locale.clone()),
        })
        .collect();
    Ok(axum::Json(AdminTreeBody { items }))
}

/// `POST /admin/api/collections/{collection}/entries/{id}/move`
pub async fn move_entry(
    State(state): State<AppState>,
    access: Access,
    Path((name, id)): Path<(String, String)>,
    lp: LocaleParams,
    headers: HeaderMap,
    bytes: Bytes,
) -> Result<Response, ApiError> {
    let api = collection_api(&state, &access, &name)?;
    let m = &api.model;
    access.require(Action::Read { collection: &m.name })?;
    if !m.is_tree() {
        return Err(ApiError::not_found(format!("`{name}` is not a tree")));
    }
    let expected = if_match(&headers)?;
    let body = json_body(&headers, &bytes)?;
    if body.get("parent_id").is_none() {
        return Err(ApiError::validation(vec![hazel_cms_core::FieldError {
            path: "/parent_id".into(),
            message: "give the new parent's id, or null for the top level".into(),
        }]));
    }
    let mv: MoveBody = serde_json::from_value(body).map_err(|e| {
        ApiError::validation(vec![hazel_cms_core::FieldError {
            path: String::new(),
            message: format!("the body must be {{\"parent_id\": …, \"after\": …}}: {e}"),
        }])
    })?;
    let locale = lp.resolve(&state, m)?;
    let current = load(&state, m, &id, &locale).await?;
    access.require(Action::Update {
        collection: &m.name,
        owner: &current.created_by,
    })?;
    crate::admin::check_reach(&state, &access, m, &current, &Default::default(), true).await?;
    if mv.parent_id != current.parent_id {
        let ty = m.type_or_default(current.page_type.as_deref());
        crate::page_types::check_place(&state, m, mv.parent_id.as_deref(), &locale, ty.as_deref(), "/parent_id")
            .await?;
    }
    let e = state
        .store()
        .move_entry(EntryMove {
            collection: m.key().to_owned(),
            id: id.clone(),
            locale,
            expected_rev: expected,
            parent_id: mv.parent_id.clone(),
            after: mv.after.clone(),
            by: access.id.clone(),
            at: hazel_cms_core::time::now(),
            revision: state.revision_meta(m, &access, None),
        })
        .await
        .map_err(|err| match err {
            StoreError::NotASibling => ApiError::field("/after", "not a page under the new parent"),
            other => store_error(m, other),
        })?;
    state
        .audit(
            &access.id,
            "entry.move",
            Some(&m.name),
            Some(&id),
            Some(json!({ "parent_id": mv.parent_id, "after": mv.after })),
        )
        .await;
    entry_response(&state, StatusCode::OK, m, &e, None).await
}
