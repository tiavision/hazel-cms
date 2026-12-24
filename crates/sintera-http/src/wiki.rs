//! Wiki support: `entry:` links and `[[Page]]` links on save, what a save derives (links,
//! search text, parsed Markdown), links in public responses, backlinks, search and reindexing.

use std::collections::HashMap;

use axum::Json;
use axum::extract::{Path, RawQuery, State};
use axum::response::Response;
use http::HeaderMap;
use serde::Serialize;
use serde_json::{Map, Value, json};
use sintera_core::markdown::{self, EntryRef};
use sintera_core::search::{SearchMode, Snippet, field_text};
use sintera_core::{Entry, Model};
use sintera_store::{Derived, LinkRow, Lookup, SearchDoc, SearchQuery, Source};
use utoipa::ToSchema;

use crate::auth::{Access, Action, PublicAccess};
use crate::error::ApiError;
use crate::public::{json_with_etag, public_model};
use crate::state::AppState;

// Saving -----------------------------------------------------------------------------------------

/// The title of an entry's data (draft or published), when the model has a string title.
pub(crate) fn title_of(m: &Model, data: &Map<String, Value>) -> Option<String> {
    m.title_field
        .as_ref()
        .and_then(|t| data.get(t))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// Collections a `[[Title]]` can point to: every collection with a title field, the saving
/// model's own first.
fn link_collections<'a>(state: &'a AppState, own: &'a Model) -> Vec<(&'a str, &'a str)> {
    let mut out: Vec<(&str, &str)> = Vec::new();
    let mut push = |m: &'a Model| {
        if let (false, Some(t)) = (m.is_singleton(), m.title_field.as_deref())
            && !out.iter().any(|(c, _)| *c == m.name)
        {
            out.push((m.name.as_str(), t));
        }
    };
    push(own);
    for m in state.models().iter() {
        push(m);
    }
    out
}

/// What a typed `[[target]]` resolves to: `Ok(None)` when nothing matches.
async fn resolve_wiki_link(state: &AppState, m: &Model, target: &str) -> Result<Option<Entry>, Vec<Entry>> {
    let store = state.store();
    // A path in a tree: the saving model's tree first, then any other tree.
    let path = target.trim_matches('/');
    if !path.is_empty()
        && path
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '/')
    {
        let mut trees: Vec<&Model> = state
            .models()
            .iter()
            .map(|m| m.as_ref())
            .filter(|x| x.is_tree())
            .collect();
        trees.sort_by_key(|x| x.name != m.name);
        for t in trees {
            if let Ok(Some(e)) = store.get_entry(&t.name, Lookup::Path(path)).await {
                return Ok(Some(e));
            }
        }
    }
    let found = store
        .find_by_title(&link_collections(state, m), target)
        .await
        .unwrap_or_default();
    // Matches in the saving model win over matches elsewhere.
    let own: Vec<Entry> = found.iter().filter(|e| e.collection == m.name).cloned().collect();
    let pick = if own.is_empty() { found } else { own };
    match pick.len() {
        0 => Ok(None),
        1 => Ok(pick.into_iter().next()),
        _ => Err(pick),
    }
}

/// Prepares Markdown fields for saving: `[[Page]]` links that match exactly one entry become
/// `entry:` links, and the slug hints of `entry:` links are refreshed. An ambiguous `[[…]]`
/// is a 422 that names the candidates.
pub(crate) async fn prepare_save(state: &AppState, m: &Model, data: &mut Map<String, Value>) -> Result<(), ApiError> {
    for field in m.markdown_fields() {
        let Some(Value::String(source)) = data.get(field) else {
            continue;
        };
        let mut source = source.clone();
        // [[Title]] and [[path]], last first so earlier ranges stay valid.
        let mut wiki = markdown::wiki_links(&source);
        wiki.reverse();
        for w in wiki {
            match resolve_wiki_link(state, m, &w.target).await {
                Ok(Some(e)) => {
                    let label = markdown::escape_label(&w.label);
                    let href = markdown::entry_href(&e.id, e.slug.as_deref());
                    source.replace_range(w.range.clone(), &format!("[{label}]({href})"));
                }
                Ok(None) => {}
                Err(many) => {
                    let names: Vec<String> = many
                        .iter()
                        .take(5)
                        .map(|e| {
                            format!(
                                "{} ({})",
                                e.path.clone().or(e.slug.clone()).unwrap_or(e.id.clone()),
                                e.collection
                            )
                        })
                        .collect();
                    return Err(ApiError::field(
                        format!("/data/{field}"),
                        format!(
                            "`[[{}]]` matches more than one page: {}. Link the one you mean with the link picker, or write its path.",
                            w.target,
                            names.join(", ")
                        ),
                    ));
                }
            }
        }
        // Hints follow the target's current slug.
        let refs = markdown::entry_refs(&source);
        if !refs.is_empty() {
            let ids: Vec<String> = unique(refs.iter().map(|r| r.id.clone()));
            let targets: HashMap<String, Entry> = state
                .store()
                .get_entries(&ids)
                .await?
                .into_iter()
                .map(|e| (e.id.clone(), e))
                .collect();
            source = markdown::rewrite_entry_refs(&source, |r| {
                let t = targets.get(&r.id)?;
                let href = markdown::entry_href(&r.id, t.slug.as_deref());
                (source_slice(r) != href).then_some(href)
            });
        }
        data.insert(field.to_owned(), Value::String(source));
    }
    Ok(())
}

fn source_slice(r: &EntryRef) -> String {
    markdown::entry_href(&r.id, r.hint.as_deref())
}

fn unique(ids: impl Iterator<Item = String>) -> Vec<String> {
    let mut v: Vec<String> = ids.collect();
    v.sort();
    v.dedup();
    v
}

/// What a copy of the data derives: its outgoing links and its search document.
pub(crate) fn derive(mode: SearchMode, m: &Model, data: &Map<String, Value>) -> Derived {
    let mut links = Vec::new();
    for field in m.markdown_fields() {
        if let Some(Value::String(s)) = data.get(field) {
            links.extend(markdown::entry_refs(s).into_iter().map(|r| LinkRow {
                target_id: r.id,
                field: field.to_owned(),
            }));
        }
    }
    for (field, _) in m.relation_targets() {
        match data.get(field) {
            Some(Value::String(id)) => links.push(LinkRow {
                target_id: id.clone(),
                field: field.to_owned(),
            }),
            Some(Value::Array(ids)) => links.extend(ids.iter().filter_map(Value::as_str).map(|id| LinkRow {
                target_id: id.to_owned(),
                field: field.to_owned(),
            })),
            _ => {}
        }
    }
    let search = (!m.is_singleton()).then(|| {
        let title = title_of(m, data).unwrap_or_default();
        let (mut lead, mut body) = (Vec::new(), Vec::new());
        for (field, weight, md) in m.search_fields() {
            if let Some(v) = data.get(field) {
                let text = field_text(v, md);
                if !text.is_empty() {
                    if weight >= 2 { &mut lead } else { &mut body }.push(text);
                }
            }
        }
        let (lead, body) = (lead.join("\n\n"), body.join("\n\n"));
        SearchDoc {
            title_idx: mode.index_text(&title),
            lead_idx: mode.index_text(&lead),
            body_idx: mode.index_text(&body),
            title,
            lead,
            body,
        }
    });
    Derived { links, search }
}

/// The Markdown fields of the data as parsed trees, as stored with the published copy.
pub(crate) fn md_trees(m: &Model, data: &Map<String, Value>) -> Option<String> {
    let fields: Map<String, Value> = m
        .markdown_fields()
        .into_iter()
        .filter_map(|f| match data.get(f) {
            Some(Value::String(s)) => Some((f.to_owned(), markdown::tree(s))),
            _ => None,
        })
        .collect();
    if fields.is_empty() {
        return None;
    }
    Some(json!({ "parser": markdown::PARSER_VERSION, "fields": fields }).to_string())
}

// Public responses ---------------------------------------------------------------------------

/// Options of public entry responses: `?links=raw` and `?md=tree`.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ViewOptions {
    pub raw_links: bool,
    pub md: bool,
}

impl ViewOptions {
    pub fn parse(raw: Option<&str>) -> Result<ViewOptions, ApiError> {
        let pairs: Vec<(String, String)> = serde_urlencoded::from_str(raw.unwrap_or(""))
            .map_err(|_| ApiError::bad_request("malformed query string"))?;
        let mut o = ViewOptions::default();
        for (k, v) in pairs {
            match (k.as_str(), v.as_str()) {
                ("links", "raw") => o.raw_links = true,
                ("links", "") => {}
                ("links", _) => return Err(ApiError::bad_request("`links` takes only `raw`")),
                ("md", "tree") => o.md = true,
                ("md", "") => {}
                ("md", _) => return Err(ApiError::bad_request("`md` takes only `tree`")),
                _ => {}
            }
        }
        Ok(o)
    }
}

/// Where a link points, as public responses describe it.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct LinkInfo {
    /// The site URL (from the target model's `x-cms-url`), or for a missing or unpublished
    /// target the source model's `x-cms-missing-url`; null when the model sets none.
    #[schema(nullable)]
    pub url: Option<String>,
    /// The published title; null when the target is missing or unpublished.
    #[schema(nullable)]
    pub title: Option<String>,
    /// Whether the target is published.
    pub exists: bool,
}

/// Link targets as the public sees them.
async fn public_targets(
    state: &AppState,
    source: &Model,
    ids: Vec<String>,
) -> Result<HashMap<String, LinkInfo>, ApiError> {
    let found: HashMap<String, Entry> = if ids.is_empty() {
        HashMap::new()
    } else {
        state
            .store()
            .get_entries(&ids)
            .await?
            .into_iter()
            .map(|e| (e.id.clone(), e))
            .collect()
    };
    Ok(ids
        .into_iter()
        .map(|id| {
            let info = found
                .get(&id)
                .and_then(|e| {
                    let tm = state.models().get(&e.collection).filter(|m| m.public)?;
                    let published = e.published.as_ref()?;
                    Some(LinkInfo {
                        url: tm.entry_url(&e.id, e.published_slug.as_deref(), e.published_path.as_deref()),
                        title: title_of(tm, published),
                        exists: true,
                    })
                })
                .unwrap_or_else(|| LinkInfo {
                    url: source.missing_url(&id),
                    title: None,
                    exists: false,
                });
            (id, info)
        })
        .collect())
}

/// Adds `links` (and with `?md=tree`, `md`) to public entries of a model with Markdown fields,
/// and rewrites `entry:` hrefs to site URLs unless `?links=raw`. `sources` are the entries the
/// values were made from, in the same order.
pub(crate) async fn decorate(
    state: &AppState,
    m: &Model,
    sources: &[&Entry],
    values: &mut [Value],
    opts: ViewOptions,
) -> Result<(), ApiError> {
    let fields = m.markdown_fields();
    if fields.is_empty() {
        return Ok(());
    }
    let mut per_entry: Vec<Vec<String>> = Vec::with_capacity(values.len());
    for v in values.iter() {
        let mut ids = Vec::new();
        for f in &fields {
            if let Some(Value::String(s)) = v["data"].get(*f) {
                ids.extend(markdown::entry_refs(s).into_iter().map(|r| r.id));
            }
        }
        per_entry.push(unique(ids.into_iter()));
    }
    let all = unique(per_entry.iter().flatten().cloned());
    let targets = public_targets(state, m, all).await?;
    let url_for = |id: &str| targets.get(id).and_then(|t| t.url.clone());
    for ((v, ids), src) in values.iter_mut().zip(&per_entry).zip(sources) {
        let links: Map<String, Value> = ids
            .iter()
            .filter_map(|id| Some((id.clone(), serde_json::to_value(targets.get(id)?).ok()?)))
            .collect();
        if !opts.raw_links
            && let Some(data) = v.get_mut("data").and_then(Value::as_object_mut)
        {
            for f in &fields {
                if let Some(Value::String(s)) = data.get_mut(*f) {
                    *s = markdown::rewrite_entry_refs(s, |r| url_for(&r.id));
                }
            }
        }
        v["links"] = Value::Object(links);
        if opts.md {
            let mut md = src
                .published_md
                .as_deref()
                .and_then(|s| serde_json::from_str::<Value>(s).ok())
                .and_then(|mut v| v.get_mut("fields").map(Value::take))
                .unwrap_or_else(|| json!({}));
            // Only the fields the response kept (`fields=`).
            if let (Some(o), Some(data)) = (md.as_object_mut(), v["data"].as_object()) {
                o.retain(|k, _| data.contains_key(k));
                if !opts.raw_links {
                    for tree in o.values_mut() {
                        markdown::map_tree_links(tree, &mut |link| {
                            let Some(url) = link.get("url").and_then(Value::as_str) else {
                                return;
                            };
                            if let Some((id, frag)) = markdown::parse_entry_url(url)
                                && let Some(u) = url_for(id)
                            {
                                link.insert("url".into(), Value::String(format!("{u}{frag}")));
                            }
                        });
                    }
                }
            }
            v["md"] = md;
        }
    }
    Ok(())
}

// Backlinks -----------------------------------------------------------------------------------

/// An entry that links to another.
#[derive(Debug, Serialize, ToSchema)]
pub struct BacklinkBody {
    pub id: String,
    pub collection: String,
    #[schema(nullable)]
    pub title: Option<String>,
    /// Trees: the page's path.
    #[schema(nullable)]
    pub path: Option<String>,
    /// The site URL (`x-cms-url` of its model), if it has one.
    #[schema(nullable)]
    pub url: Option<String>,
    /// The fields the links are in.
    pub fields: Vec<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct BacklinkList {
    pub items: Vec<BacklinkBody>,
}

/// An entry that links to another, as the admin sees it (drafts included).
#[derive(Debug, Serialize, ToSchema)]
pub struct AdminBacklinkBody {
    pub id: String,
    pub collection: String,
    #[schema(nullable)]
    pub title: Option<String>,
    #[schema(nullable)]
    pub path: Option<String>,
    pub fields: Vec<String>,
    /// `draft` or `published`.
    pub status: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AdminBacklinkList {
    pub items: Vec<AdminBacklinkBody>,
}

/// `GET /api/v1/{collection}/{id}/backlinks`: published entries that link here.
pub async fn public_backlinks(
    State(state): State<AppState>,
    _access: PublicAccess,
    Path((name, id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let m = public_model(&state, &name)?;
    if m.is_singleton() {
        return Err(ApiError::not_found("a singleton has no entries by id"));
    }
    state
        .store()
        .get_entry(&m.name, Lookup::Id(&id))
        .await?
        .filter(|e| e.published.is_some())
        .ok_or_else(|| ApiError::not_found("no such published entry"))?;
    let links = state.store().backlinks(&id, "published").await?;
    let ids: Vec<String> = links.iter().map(|l| l.source_id.clone()).collect();
    let entries: HashMap<String, Entry> = state
        .store()
        .get_entries(&ids)
        .await?
        .into_iter()
        .map(|e| (e.id.clone(), e))
        .collect();
    let items: Vec<BacklinkBody> = links
        .into_iter()
        .filter_map(|l| {
            let e = entries.get(&l.source_id)?;
            let sm = state.models().get(&e.collection).filter(|m| m.public)?;
            let published = e.published.as_ref()?;
            Some(BacklinkBody {
                id: e.id.clone(),
                collection: e.collection.clone(),
                title: title_of(sm, published),
                path: e.published_path.clone(),
                url: sm.entry_url(&e.id, e.published_slug.as_deref(), e.published_path.as_deref()),
                fields: l.fields,
            })
        })
        .collect();
    Ok(json_with_etag(&headers, &json!(BacklinkList { items })))
}

/// Draft backlinks, filtered to collections the caller may read.
pub(crate) async fn admin_backlinks_of(
    state: &AppState,
    access: &Access,
    id: &str,
) -> Result<Vec<AdminBacklinkBody>, ApiError> {
    let links = state.store().backlinks(id, "draft").await?;
    let ids: Vec<String> = links.iter().map(|l| l.source_id.clone()).collect();
    let entries: HashMap<String, Entry> = state
        .store()
        .get_entries(&ids)
        .await?
        .into_iter()
        .map(|e| (e.id.clone(), e))
        .collect();
    Ok(links
        .into_iter()
        .filter_map(|l| {
            let e = entries.get(&l.source_id)?;
            if !access.may_read(&e.collection) {
                return None;
            }
            let sm = state.models().get(&e.collection)?;
            Some(AdminBacklinkBody {
                id: e.id.clone(),
                collection: e.collection.clone(),
                title: title_of(sm, &e.data),
                path: e.path.clone(),
                fields: l.fields,
                status: e.status.as_str().to_owned(),
            })
        })
        .collect())
}

/// `GET /admin/api/collections/{collection}/entries/{id}/backlinks`
#[utoipa::path(
    get,
    path = "/admin/api/collections/{collection}/entries/{id}/backlinks",
    operation_id = "listEntryBacklinks",
    tags = ["Links"],
    params(("collection" = String, Path), ("id" = String, Path)),
    responses(
        (status = 200, description = "Entries whose drafts link here", body = AdminBacklinkList),
        (status = 401, description = "Not signed in", body = crate::error::UnauthenticatedBody),
        (status = 403, description = "Not allowed", body = crate::error::ErrorBody),
        (status = 404, description = "No such entry", body = crate::error::ErrorBody),
    )
)]
pub async fn admin_backlinks(
    State(state): State<AppState>,
    access: Access,
    Path((name, id)): Path<(String, String)>,
) -> Result<Json<AdminBacklinkList>, ApiError> {
    let api = crate::admin::collection_api(&state, &name)?;
    access.require(Action::Read {
        collection: &api.model.name,
    })?;
    crate::admin::load(&state, &api.model, &id).await?;
    Ok(Json(AdminBacklinkList {
        items: admin_backlinks_of(&state, &access, &id).await?,
    }))
}

// Search ----------------------------------------------------------------------------------------

/// The longest snippet, in characters.
const SNIPPET_CHARS: usize = 160;
pub const MAX_SEARCH_LIMIT: u32 = 50;

#[derive(Debug, Serialize, ToSchema)]
pub struct SnippetBody {
    /// Plain text, never HTML.
    pub text: String,
    /// `[start, end]` of each match in `text`, in UTF-16 code units (JavaScript string
    /// indices).
    #[schema(value_type = Vec<Vec<u32>>)]
    pub highlights: Vec<[usize; 2]>,
    /// `text` cut at the matches, for templates.
    pub parts: Vec<SnippetPartBody>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SnippetPartBody {
    pub text: String,
    /// Whether this part matched the query.
    pub hit: bool,
}

impl From<Snippet> for SnippetBody {
    fn from(s: Snippet) -> Self {
        SnippetBody {
            text: s.text,
            highlights: s.highlights,
            parts: s
                .parts
                .into_iter()
                .map(|p| SnippetPartBody {
                    text: p.text,
                    hit: p.hit,
                })
                .collect(),
        }
    }
}

/// One search result.
#[derive(Debug, Serialize, ToSchema)]
pub struct SearchResultBody {
    pub id: String,
    pub collection: String,
    pub title: String,
    #[schema(nullable)]
    pub path: Option<String>,
    /// The site URL (`x-cms-url`), if the model has one.
    #[schema(nullable)]
    pub url: Option<String>,
    pub snippet: SnippetBody,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SearchResults {
    pub items: Vec<SearchResultBody>,
    /// Pass as `cursor` for more results; null on the last page.
    #[schema(nullable)]
    pub next: Option<String>,
}

/// A search result in the admin: drafts, with their status.
#[derive(Debug, Serialize, ToSchema)]
pub struct AdminSearchResultBody {
    pub id: String,
    pub collection: String,
    pub title: String,
    #[schema(nullable)]
    pub path: Option<String>,
    pub status: String,
    pub snippet: SnippetBody,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AdminSearchResults {
    pub items: Vec<AdminSearchResultBody>,
    #[schema(nullable)]
    pub next: Option<String>,
}

struct SearchParams {
    q: String,
    collections: Vec<String>,
    limit: u32,
    offset: u32,
}

fn search_params(raw: Option<&str>) -> Result<SearchParams, ApiError> {
    let pairs: Vec<(String, String)> =
        serde_urlencoded::from_str(raw.unwrap_or("")).map_err(|_| ApiError::bad_request("malformed query string"))?;
    let mut p = SearchParams {
        q: String::new(),
        collections: Vec::new(),
        limit: 20,
        offset: 0,
    };
    for (k, v) in pairs {
        match k.as_str() {
            "q" => p.q = v,
            "collections" => {
                p.collections = v
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect()
            }
            "limit" => {
                p.limit = v
                    .parse()
                    .ok()
                    .filter(|n| (1..=MAX_SEARCH_LIMIT).contains(n))
                    .ok_or_else(|| {
                        ApiError::bad_request(format!("`limit` must be a whole number from 1 to {MAX_SEARCH_LIMIT}"))
                    })?
            }
            "cursor" if !v.is_empty() => {
                p.offset = v
                    .parse()
                    .ok()
                    .filter(|n| *n <= 10_000)
                    .ok_or_else(|| ApiError::bad_request("`cursor` is not valid; start again without it"))?
            }
            _ => {}
        }
    }
    if p.q.trim().is_empty() {
        return Err(ApiError::bad_request("`q` is required"));
    }
    if p.q.chars().count() > 200 {
        return Err(ApiError::bad_request("`q` is longer than 200 characters"));
    }
    Ok(p)
}

/// A snippet of the best text of a hit; the start of the text when nothing in it matches
/// (the match was in the title).
fn best_snippet(mode: SearchMode, hit: &sintera_store::SearchHit, q: &str) -> SnippetBody {
    for text in [&hit.body, &hit.lead] {
        if let Some(s) = mode.snippet(text, q, SNIPPET_CHARS) {
            return s.into();
        }
    }
    let base = if hit.lead.is_empty() { &hit.body } else { &hit.lead };
    let mut text: String = base.chars().take(SNIPPET_CHARS).collect();
    if text.len() < base.len() {
        if let Some(i) = text.rfind(char::is_whitespace) {
            text.truncate(i);
        }
        text.push('…');
    }
    SnippetBody {
        parts: if text.is_empty() {
            vec![]
        } else {
            vec![SnippetPartBody {
                text: text.clone(),
                hit: false,
            }]
        },
        text,
        highlights: vec![],
    }
}

async fn run_search(
    state: &AppState,
    p: &SearchParams,
    collections: Vec<String>,
    published: bool,
) -> Result<(Vec<sintera_store::SearchHit>, Option<String>, HashMap<String, Entry>), ApiError> {
    let mode = state.search_mode();
    let Some(expr) = mode.match_expr(&p.q) else {
        return Ok((vec![], None, HashMap::new()));
    };
    if collections.is_empty() {
        return Ok((vec![], None, HashMap::new()));
    }
    let mut hits = state
        .store()
        .search(&SearchQuery {
            expr,
            collections,
            state: if published { "published" } else { "draft" },
            limit: p.limit + 1,
            offset: p.offset,
        })
        .await?;
    let next = (hits.len() > p.limit as usize).then(|| (p.offset + p.limit).to_string());
    hits.truncate(p.limit as usize);
    let ids: Vec<String> = hits.iter().map(|h| h.entry_id.clone()).collect();
    let entries = state
        .store()
        .get_entries(&ids)
        .await?
        .into_iter()
        .map(|e| (e.id.clone(), e))
        .collect();
    Ok((hits, next, entries))
}

fn chosen(all: Vec<String>, asked: &[String]) -> Result<Vec<String>, ApiError> {
    if asked.is_empty() {
        return Ok(all);
    }
    for c in asked {
        if !all.contains(c) {
            return Err(ApiError::bad_request(format!(
                "`collections`: no searchable collection `{c}`"
            )));
        }
    }
    Ok(asked.to_vec())
}

/// `GET /api/v1/search`
pub async fn public_search(
    State(state): State<AppState>,
    _access: PublicAccess,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let p = search_params(query.as_deref())?;
    let all: Vec<String> = state
        .models()
        .iter()
        .filter(|m| m.public && !m.is_singleton())
        .map(|m| m.name.clone())
        .collect();
    let collections = chosen(all, &p.collections)?;
    let (hits, next, entries) = run_search(&state, &p, collections, true).await?;
    let mode = state.search_mode();
    let items: Vec<SearchResultBody> = hits
        .into_iter()
        .filter_map(|h| {
            let e = entries.get(&h.entry_id)?;
            let m = state.models().get(&e.collection)?;
            Some(SearchResultBody {
                url: m.entry_url(&e.id, e.published_slug.as_deref(), e.published_path.as_deref()),
                path: e.published_path.clone(),
                snippet: best_snippet(mode, &h, &p.q),
                id: h.entry_id,
                collection: h.collection,
                title: h.title,
            })
        })
        .collect();
    Ok(json_with_etag(&headers, &json!(SearchResults { items, next })))
}

/// Search drafts in the collections the caller may read.
#[utoipa::path(
    get,
    path = "/admin/api/search",
    operation_id = "searchEntries",
    tags = ["Links"],
    params(
        ("q" = String, Query, description = "Words to find; each matches as a prefix (or a stem, or a substring, as configured)."),
        ("collections" = Option<String>, Query, description = "Comma-separated collections; all readable ones when left out."),
        ("limit" = Option<u32>, Query, minimum = 1, maximum = 50),
        ("cursor" = Option<String>, Query, description = "The `next` of the previous page."),
    ),
    responses(
        (status = 200, description = "Drafts that match, best first", body = AdminSearchResults),
        (status = 400, description = "No query, or a bad parameter", body = crate::error::ErrorBody),
        (status = 401, description = "Not signed in", body = crate::error::UnauthenticatedBody),
        (status = 403, description = "Not allowed", body = crate::error::ErrorBody),
    )
)]
pub async fn admin_search(
    State(state): State<AppState>,
    access: Access,
    RawQuery(query): RawQuery,
) -> Result<Json<AdminSearchResults>, ApiError> {
    access.require(Action::ReadModels)?;
    let p = search_params(query.as_deref())?;
    let all: Vec<String> = state
        .models()
        .iter()
        .filter(|m| !m.is_singleton() && access.may_read(&m.name))
        .map(|m| m.name.clone())
        .collect();
    let collections = chosen(all, &p.collections)?;
    let (hits, next, entries) = run_search(&state, &p, collections, false).await?;
    let mode = state.search_mode();
    let items = hits
        .into_iter()
        .filter_map(|h| {
            let e = entries.get(&h.entry_id)?;
            Some(AdminSearchResultBody {
                path: e.path.clone(),
                status: e.status.as_str().to_owned(),
                snippet: best_snippet(mode, &h, &p.q),
                id: h.entry_id,
                collection: h.collection,
                title: h.title,
            })
        })
        .collect();
    Ok(Json(AdminSearchResults { items, next }))
}

// Reindexing ----------------------------------------------------------------------------------

/// Rebuilds what every entry derives (links, search rows, parsed Markdown) from its data.
/// Returns the number of entries.
pub async fn reindex(state: &AppState) -> Result<usize, sintera_store::StoreError> {
    let mode = state.search_mode();
    let mut n = 0;
    for m in state.models().iter() {
        let mut after = None;
        loop {
            let page = state
                .store()
                .list_entries(&sintera_store::ListQuery {
                    collection: m.name.clone(),
                    source: Source::Draft,
                    status: None,
                    filters: vec![],
                    search: None,
                    links: None,
                    parent: None,
                    sort: sintera_store::Sort {
                        key: sintera_store::SortKey::Column("created_at".into()),
                        desc: false,
                    },
                    limit: 100,
                    after: after.clone(),
                })
                .await?;
            for e in &page.items {
                let draft = derive(mode, m, &e.data);
                let published = e.published.as_ref().map(|p| (derive(mode, m, p), md_trees(m, p)));
                state
                    .store()
                    .set_derived(
                        &m.name,
                        &e.id,
                        &draft,
                        published.as_ref().map(|(d, md)| (d, md.as_deref())),
                    )
                    .await?;
                n += 1;
            }
            match page.next {
                Some(p) => after = Some(p),
                None => break,
            }
        }
    }
    Ok(n)
}
