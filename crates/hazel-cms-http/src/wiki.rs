//! Wiki support: `entry:` links and `[[Page]]` links on save, what a save derives (links,
//! search text, parsed Markdown), links in public responses, backlinks, search and reindexing.

use std::collections::HashMap;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, RawQuery, State};
use axum::response::Response;
use hazel_cms_core::markdown::{self, EntryRef};
use hazel_cms_core::search::{SearchMode, Snippet, field_text};
use hazel_cms_core::{Entry, Model};
use hazel_cms_store::{Derived, LinkRow, Lookup, SearchDoc, SearchFallback, SearchPart, SearchQuery, Source};
use http::HeaderMap;
use serde::Serialize;
use serde_json::{Map, Value, json};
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

/// The models a page of `own` may link to, `own` first: every shared one, and for a page in a space
/// also those of that space. A shared page never picks up anything of a page in a space.
/// Collections that `reader` may not read are left out (`None`: the operator, on the command line).
fn linkable(state: &AppState, reader: Option<&Access>, own: &Model) -> Vec<Arc<Model>> {
    let mut out: Vec<Arc<Model>> = state
        .models()
        .iter()
        .filter(|m| reader.is_none_or(|a| a.may_read(&m.name)))
        .filter_map(|m| {
            if m.is_scoped() {
                m.beside(own).map(Arc::new)
            } else {
                Some(m.clone())
            }
        })
        .collect();
    out.sort_by_key(|m| m.name != own.name);
    out
}

/// The variants a link from a page in `locale` may point at in model `target`: none for a
/// model that is not localized, else that language, then the default.
pub(crate) fn target_locales(state: &AppState, target: &Model, locale: &str) -> Vec<String> {
    if target.localized {
        state.locale_chain(locale)
    } else {
        vec![String::new()]
    }
}

/// What a typed `[[target]]` resolves to: `Ok(None)` when nothing matches.
async fn resolve_wiki_link(
    state: &AppState,
    m: &Model,
    models: &[Arc<Model>],
    locale: &str,
    target: &str,
) -> Result<Option<Entry>, Vec<Entry>> {
    let store = state.store();
    // A path in a tree: the saving model's tree first, then any other tree.
    let path = target.trim_matches('/');
    if !path.is_empty()
        && path
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '/')
    {
        for t in models.iter().filter(|x| x.is_tree()) {
            for l in target_locales(state, t, locale) {
                if let Ok(Some(e)) = store.get_entry(t.key(), &l, Lookup::Path(path)).await {
                    return Ok(Some(e));
                }
            }
        }
    }
    let titled: Vec<(&str, &str)> = models
        .iter()
        .filter(|x| !x.is_singleton())
        .filter_map(|x| Some((x.key(), x.title_field.as_deref()?)))
        .collect();
    let found = store
        .find_by_title(&titled, target, &state.locale_chain(locale))
        .await
        .unwrap_or_default();
    // Matches in the saving model win over matches elsewhere.
    let own: Vec<Entry> = found.iter().filter(|e| e.collection == m.key()).cloned().collect();
    let pick = if own.is_empty() { found } else { own };
    match pick.len() {
        0 => Ok(None),
        1 => Ok(pick.into_iter().next()),
        _ => Err(pick),
    }
}

/// Prepares Markdown fields for saving: `[[Page]]` links that match exactly one entry become
/// `entry:` links, and the slug hints of `entry:` links are refreshed. An ambiguous `[[…]]`
/// is a 422 that names the candidates. Only collections `reader` may read are looked at.
pub(crate) async fn prepare_save(
    state: &AppState,
    reader: Option<&Access>,
    m: &Model,
    locale: &str,
    data: &mut Map<String, Value>,
) -> Result<(), ApiError> {
    let spots: Vec<String> = m.markdown_values(data).into_iter().map(|v| v.pointer).collect();
    let models = linkable(state, reader, m);
    for pointer in spots {
        let Some(Value::String(source)) = data_at(data, &pointer) else {
            continue;
        };
        let mut source = source.clone();
        // [[Title]] and [[path]], last first so earlier ranges stay valid.
        let mut wiki = markdown::wiki_links(&source);
        wiki.reverse();
        for w in wiki {
            match resolve_wiki_link(state, m, &models, locale, &w.target).await {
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
                                models
                                    .iter()
                                    .find(|x| x.key() == e.collection)
                                    .map_or("", |x| x.name.as_str())
                            )
                        })
                        .collect();
                    return Err(ApiError::field(
                        format!("/data{pointer}"),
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
                .get_entries(&ids, &state.locale_chain(locale))
                .await?
                .into_iter()
                // What the caller may not read gives nothing away, not even its slug.
                .filter(|e| models.iter().any(|x| x.key() == e.collection))
                .map(|e| (e.id.clone(), e))
                .collect();
            source = markdown::rewrite_entry_refs(&source, |r| {
                let t = targets.get(&r.id)?;
                let href = markdown::entry_href(&r.id, t.slug.as_deref());
                (source_slice(r) != href).then_some(href)
            });
        }
        if let Some(v) = data_at_mut(data, &pointer) {
            *v = Value::String(source);
        }
    }
    Ok(())
}

/// The value at a JSON Pointer into entry data (`/body`, `/content/2/body`).
pub(crate) fn data_at<'a>(data: &'a Map<String, Value>, pointer: &str) -> Option<&'a Value> {
    let rest = pointer.strip_prefix('/')?;
    let (first, rest) = rest.split_once('/').map_or((rest, ""), |(a, b)| (a, b));
    let v = data.get(first)?;
    if rest.is_empty() {
        Some(v)
    } else {
        v.pointer(&format!("/{rest}"))
    }
}

/// The value at a JSON Pointer into entry data, to change it.
pub(crate) fn data_at_mut<'a>(data: &'a mut Map<String, Value>, pointer: &str) -> Option<&'a mut Value> {
    let rest = pointer.strip_prefix('/')?;
    let (first, rest) = rest.split_once('/').map_or((rest, ""), |(a, b)| (a, b));
    let v = data.get_mut(first)?;
    if rest.is_empty() {
        Some(v)
    } else {
        v.pointer_mut(&format!("/{rest}"))
    }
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

/// What a copy of the data derives: its outgoing links and its search document. `locale` is the language of the entry's
/// version, empty for a model that is not localized.
pub(crate) fn derive(mode: SearchMode, m: &Model, locale: &str, data: &Map<String, Value>) -> Derived {
    derive_with(mode, m, locale, data, &Map::new())
}

/// [`derive`] and [`md_trees`] of the same data, whose Markdown is parsed once for both.
pub(crate) fn derive_and_md(
    mode: SearchMode,
    m: &Model,
    locale: &str,
    data: &Map<String, Value>,
) -> (Derived, Option<String>) {
    let trees = trees(m, data);
    (derive_with(mode, m, locale, data, &trees), stored_trees(trees))
}

/// [`derive`], with the [`trees`] of Markdown fields where there are some already.
fn derive_with(
    mode: SearchMode,
    m: &Model,
    locale: &str,
    data: &Map<String, Value>,
    trees: &Map<String, Value>,
) -> Derived {
    let mut links = Vec::new();
    for v in m.markdown_values(data) {
        if let Value::String(s) = v.value {
            links.extend(markdown::entry_refs(s).into_iter().map(|r| LinkRow {
                target_id: r.id,
                field: v.field.to_owned(),
            }));
        }
    }
    // Relations in block items count as links of their blocks field.
    for v in m.field_values(data).into_iter().filter(|v| v.in_block) {
        let rel = [Some(v.schema), v.schema.get("items")]
            .into_iter()
            .flatten()
            .any(|s| s.get("x-cms-relation").is_some());
        if !rel {
            continue;
        }
        match v.value {
            Value::String(id) => links.push(LinkRow {
                target_id: id.clone(),
                field: v.field.to_owned(),
            }),
            Value::Array(ids) => links.extend(ids.iter().filter_map(Value::as_str).map(|id| LinkRow {
                target_id: id.to_owned(),
                field: v.field.to_owned(),
            })),
            _ => {}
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
        let title = title_of(m, data);
        let title_field = m.title_field.clone().filter(|_| title.is_some());
        let title = title.unwrap_or_default();
        let (mut lead, mut body) = (Vec::new(), Vec::new());
        for (field, weight, md) in m.search_fields() {
            if let Some(v) = data.get(field) {
                let text = match (m.field(field), trees.get(field)) {
                    (Some(f), _) if hazel_cms_core::blocks::is_blocks(&f.schema) => {
                        hazel_cms_core::blocks::search_text(&f.schema, v)
                    }
                    (_, Some(tree)) if md => markdown::node_text(tree),
                    _ => field_text(v, md),
                };
                if !text.is_empty() {
                    if weight >= 2 { &mut lead } else { &mut body }.push(text);
                }
            }
        }
        let (lead, body) = (lead.join("\n\n"), body.join("\n\n"));
        let mode = mode.for_locale(locale);
        SearchDoc {
            title_idx: mode.index_text(&title),
            lead_idx: mode.index_text(&lead),
            body_idx: mode.index_text(&body),
            title,
            title_field,
            lead,
            body,
        }
    });
    Derived { links, search }
}

/// The Markdown fields of the data as parsed trees, as stored with the published copy.
pub(crate) fn md_trees(m: &Model, data: &Map<String, Value>) -> Option<String> {
    stored_trees(trees(m, data))
}

fn stored_trees(fields: Map<String, Value>) -> Option<String> {
    if fields.is_empty() {
        return None;
    }
    let mut md = json!({ "parser": markdown::PARSER_VERSION });
    md["fields"] = Value::Object(fields);
    // (Not `to_string` of the value, which is slower.)
    Some(serde_json::to_string(&md).expect("JSON serializes"))
}

/// The parsed trees by field. A blocks field's trees are a list beside its items: for each item, an object of its Markdown
/// fields' trees, or null when it has none (`md.content[2].body`).
fn trees(m: &Model, data: &Map<String, Value>) -> Map<String, Value> {
    let mut fields: Map<String, Value> = m
        .markdown_fields()
        .into_iter()
        .filter_map(|f| match data.get(f) {
            Some(Value::String(s)) => Some((f.to_owned(), markdown::tree(s))),
            _ => None,
        })
        .collect();
    for f in m.blocks_fields() {
        let Some(Value::Array(items)) = data.get(&f.name) else {
            continue;
        };
        let mut any = false;
        let trees: Vec<Value> = items
            .iter()
            .map(|item| {
                let Some(kind) = hazel_cms_core::blocks::kind_of(&f.schema, item) else {
                    return Value::Null;
                };
                let t: Map<String, Value> = kind
                    .fields()
                    .filter(|(_, s)| s.get("x-cms-widget").and_then(Value::as_str) == Some("markdown"))
                    .filter_map(|(sub, _)| Some((sub.to_owned(), markdown::tree(item.get(sub)?.as_str()?))))
                    .collect();
                if t.is_empty() {
                    Value::Null
                } else {
                    any = true;
                    Value::Object(t)
                }
            })
            .collect();
        if any {
            fields.insert(f.name.clone(), Value::Array(trees));
        }
    }
    fields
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
                ("links", _) => return Err(ApiError::bad_request("`links` takes only `raw`")),
                ("md", "tree") => o.md = true,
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

/// The published variants of entries, as a page in `locale` links to them: that language,
/// else the default one (entries that are not localized always match).
pub(crate) async fn published_variants(
    state: &AppState,
    ids: &[String],
    locale: &str,
) -> Result<HashMap<String, Entry>, ApiError> {
    let mut found: HashMap<String, Entry> = HashMap::new();
    let mut chain = state.locale_chain(locale);
    if chain.is_empty() {
        chain.push(String::new());
    }
    for l in chain {
        let rest: Vec<String> = ids.iter().filter(|id| !found.contains_key(*id)).cloned().collect();
        if rest.is_empty() {
            break;
        }
        for e in state.store().get_entries(&rest, std::slice::from_ref(&l)).await? {
            if e.published.is_some() {
                found.insert(e.id.clone(), e);
            }
        }
    }
    Ok(found)
}

/// Link targets as the public sees them from a page in `locale`: published pages of public
/// collections. For a signed-in `reader` also those of every other collection they may read, and
/// from a page in a space, the other pages of that space. Without a reader, a page in a space
/// leads to those of its space that were made public too, at their public address.
async fn link_targets(
    state: &AppState,
    reader: Option<&Access>,
    source: &Model,
    ids: Vec<String>,
    locale: &str,
) -> Result<HashMap<String, LinkInfo>, ApiError> {
    let found = if ids.is_empty() {
        HashMap::new()
    } else {
        published_variants(state, &ids, locale).await?
    };
    let own = match reader {
        Some(reader) => own_targets(state, reader, source, &found),
        None => shared_targets(state, source, &found),
    };
    let missing = |id: &str| match reader {
        None if source.is_scoped() => source.missing_url_for_visitors(id, locale),
        _ => source.missing_url(id, locale),
    };
    Ok(ids
        .into_iter()
        .map(|id| {
            if let Some(info) = own.get(&id) {
                return (id, info.clone());
            }
            let info = found
                .get(&id)
                .and_then(|e| {
                    let open = |m: &Model| m.public || reader.is_some_and(|a| a.may_read(&m.name));
                    let tm = state.models().get(&e.collection).filter(|m| open(m)).cloned()?;
                    let published = e.published.as_ref()?;
                    Some(LinkInfo {
                        url: tm.entry_url(
                            &e.id,
                            e.published_slug.as_deref(),
                            e.published_path.as_deref(),
                            &e.locale,
                        ),
                        title: title_of(&tm, published),
                        exists: true,
                    })
                })
                .unwrap_or_else(|| LinkInfo {
                    url: missing(&id),
                    title: None,
                    exists: false,
                });
            (id, info)
        })
        .collect())
}

/// The models with the entries of the space of `source` of which single ones can be public; none outside of spaces.
fn shareable_beside(state: &AppState, source: &Model) -> Vec<Model> {
    let Some(scope) = source.scope() else {
        return vec![];
    };
    state
        .models()
        .iter()
        .filter(|m| m.is_shareable())
        .filter_map(|m| m.holding(&(hazel_cms_core::space_key_prefix(&m.name) + scope)))
        .collect()
}

/// The models whose published entries `reader` may read from an entry of `source`, the same ones links lead to. For a
/// visitor (`None`), entries of the space of `source` count only if they are public themselves.
pub(crate) fn readable_targets(state: &AppState, reader: Option<&Access>, source: &Model) -> Vec<Arc<Model>> {
    let mut out = match reader {
        Some(_) => linkable(state, reader, source),
        None => shareable_beside(state, source).into_iter().map(Arc::new).collect(),
    };
    for m in state.models().iter().filter(|m| m.public) {
        if !out.iter().any(|o| o.key() == m.key()) {
            out.push(m.clone());
        }
    }
    out
}

/// Of the published entries `found`, those in the space of `source`, as visitors see them.
fn shared_targets(state: &AppState, source: &Model, found: &HashMap<String, Entry>) -> HashMap<String, LinkInfo> {
    let models = shareable_beside(state, source);
    found
        .iter()
        .filter(|(_, e)| e.is_public)
        .filter_map(|(id, e)| {
            let m = models.iter().find(|m| m.key() == e.collection)?;
            let info = LinkInfo {
                url: m.share_url(id, e.published_slug.as_deref(), &e.locale),
                title: title_of(m, e.published.as_ref()?),
                exists: true,
            };
            Some((id.clone(), info))
        })
        .collect()
}

/// Of the published entries `found`, those in the space of `source`, when `reader` may read their collection.
/// Nothing for a shared `source`.
fn own_targets(
    state: &AppState,
    reader: &Access,
    source: &Model,
    found: &HashMap<String, Entry>,
) -> HashMap<String, LinkInfo> {
    if source.scope().is_none() {
        return HashMap::new();
    }
    let models = linkable(state, Some(reader), source);
    found
        .iter()
        .filter_map(|(id, e)| {
            let m = models.iter().find(|m| m.is_scoped() && m.key() == e.collection)?;
            let info = LinkInfo {
                url: m.entry_url(id, e.published_slug.as_deref(), e.published_path.as_deref(), &e.locale),
                title: title_of(m, e.published.as_ref()?),
                exists: true,
            };
            Some((id.clone(), info))
        })
        .collect()
}

/// Adds `links` (and with `?md=tree`, `md`) to published entries of a model with Markdown fields,
/// and rewrites `entry:` hrefs to site URLs unless `?links=raw`. `sources` are the entries the
/// values were made from, in the same order. Links lead to all that `reader`, or a visitor, may read.
pub(crate) async fn decorate_for(
    state: &AppState,
    reader: Option<&Access>,
    m: &Model,
    sources: &[&Entry],
    values: &mut [Value],
    opts: ViewOptions,
) -> Result<(), ApiError> {
    if !m.has_markdown() {
        return Ok(());
    }
    let empty = Map::new();
    let mut per_entry: Vec<Vec<String>> = Vec::with_capacity(values.len());
    let mut spots: Vec<Vec<String>> = Vec::with_capacity(values.len());
    for v in values.iter() {
        let data = v["data"].as_object().unwrap_or(&empty);
        let mut ids = Vec::new();
        let mut here = Vec::new();
        for mv in m.markdown_values(data) {
            if let Value::String(s) = mv.value {
                ids.extend(markdown::entry_refs(s).into_iter().map(|r| r.id));
            }
            here.push(mv.pointer);
        }
        per_entry.push(unique(ids.into_iter()));
        spots.push(here);
    }
    // Links resolve in each page's own language (a list may mix languages with `fallback`).
    let mut by_locale: HashMap<&str, HashMap<String, LinkInfo>> = HashMap::new();
    for l in unique(sources.iter().map(|s| s.locale.clone())) {
        let ids = unique(
            per_entry
                .iter()
                .zip(sources)
                .filter(|(_, s)| s.locale == l)
                .flat_map(|(ids, _)| ids.iter().cloned()),
        );
        let targets = link_targets(state, reader, m, ids, &l).await?;
        let key = sources.iter().find(|s| s.locale == l).map_or("", |s| s.locale.as_str());
        by_locale.insert(key, targets);
    }
    let no_targets = HashMap::new();
    for (((v, ids), src), here) in values.iter_mut().zip(&per_entry).zip(sources).zip(&spots) {
        let targets = by_locale.get(src.locale.as_str()).unwrap_or(&no_targets);
        let url_for = |id: &str| targets.get(id).and_then(|t| t.url.clone());
        // What is left of an `entry:` link keeps no `~hint` for visitors of a page in a space: it is
        // made of the name of a page that may not be public.
        let bare = |id: &str| (reader.is_none() && m.is_scoped()).then(|| format!("entry:{id}"));
        let href_for = |id: &str| (!opts.raw_links).then(|| url_for(id)).flatten().or_else(|| bare(id));
        let links: Map<String, Value> = ids
            .iter()
            .filter_map(|id| Some((id.clone(), serde_json::to_value(targets.get(id)?).ok()?)))
            .collect();
        if let Some(data) = v.get_mut("data").and_then(Value::as_object_mut) {
            for pointer in here {
                if let Some(Value::String(s)) = data_at_mut(data, pointer) {
                    *s = markdown::rewrite_entry_refs(s, |r| href_for(&r.id));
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
                // A blocks field's value is a list of objects of trees.
                let trees = o.values_mut().flat_map(|t| match t {
                    Value::Array(items) => items
                        .iter_mut()
                        .filter_map(Value::as_object_mut)
                        .flat_map(|x| x.values_mut())
                        .collect::<Vec<_>>(),
                    t => vec![t],
                });
                for tree in trees {
                    markdown::map_tree_links(tree, &mut |link| {
                        let Some(url) = link.get("url").and_then(Value::as_str) else {
                            return;
                        };
                        if let Some((id, frag)) = markdown::parse_entry_url(url)
                            && let Some(u) = href_for(id)
                        {
                            link.insert("url".into(), Value::String(format!("{u}{frag}")));
                        }
                    });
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
    /// The language of the linking page, for localized models.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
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
    lp: crate::locales::LocaleParams,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let m = public_model(&state, &name)?;
    if m.is_singleton() {
        return Err(ApiError::not_found("a singleton has no entries by id"));
    }
    let locale = lp.resolve(&state, &m)?;
    state
        .store()
        .get_entry(m.key(), &locale, Lookup::Id(&id))
        .await?
        .filter(|e| e.published.is_some())
        .ok_or_else(|| ApiError::not_found("no such published entry"))?;
    // Pages in this language (and in no language) that link here.
    let links = state
        .store()
        .backlinks(
            &id,
            "published",
            Some(&locale).filter(|l| !l.is_empty()).map(|l| l.as_str()),
        )
        .await?;
    let ids: Vec<String> = links.iter().map(|l| l.source_id.clone()).collect();
    let entries = backlink_sources(&state, &ids, &locale).await?;
    let items: Vec<BacklinkBody> = links
        .into_iter()
        .filter_map(|l| {
            let e = entries.get(&(l.source_id.clone(), l.locale.clone()))?;
            let sm = state.models().get(&e.collection).filter(|m| m.public).cloned()?;
            let published = e.published.as_ref()?;
            Some(BacklinkBody {
                id: e.id.clone(),
                collection: e.collection.clone(),
                title: title_of(&sm, published),
                path: e.published_path.clone(),
                url: sm.entry_url(
                    &e.id,
                    e.published_slug.as_deref(),
                    e.published_path.as_deref(),
                    &e.locale,
                ),
                fields: l.fields,
            })
        })
        .collect();
    Ok(json_with_etag(&headers, &json!(BacklinkList { items })))
}

/// The linking variants named by backlinks: the source entries in `locale` and in no language.
async fn backlink_sources(
    state: &AppState,
    ids: &[String],
    locale: &str,
) -> Result<HashMap<(String, String), Entry>, ApiError> {
    let locales: Vec<String> = if locale.is_empty() {
        state.locales().to_vec()
    } else {
        vec![locale.to_owned()]
    };
    let mut out = HashMap::new();
    for l in locales.iter().map(String::as_str).chain([""]) {
        for e in state.store().get_entries(ids, &[l.to_owned()]).await? {
            if e.locale == l {
                out.insert((e.id.clone(), e.locale.clone()), e);
            }
        }
    }
    Ok(out)
}

/// Backlinks of the drafts, or the published copies, filtered to collections the caller may read. With a `locale`, only links
/// from pages in that language (and in none); without, from every language.
pub(crate) async fn admin_backlinks_of(
    state: &AppState,
    access: &Access,
    id: &str,
    locale: &str,
    published: bool,
) -> Result<Vec<AdminBacklinkBody>, ApiError> {
    let links = state
        .store()
        .backlinks(
            id,
            if published { "published" } else { "draft" },
            Some(locale).filter(|l| !l.is_empty()),
        )
        .await?;
    let ids: Vec<String> = links.iter().map(|l| l.source_id.clone()).collect();
    let entries = backlink_sources(state, &ids, locale).await?;
    let readable = state.readable_models(access);
    Ok(links
        .into_iter()
        .filter_map(|l| {
            let e = entries.get(&(l.source_id.clone(), l.locale.clone()))?;
            let sm = readable.iter().find(|m| m.key() == e.collection)?;
            let shown = if published { &e.as_published()? } else { e };
            Some(AdminBacklinkBody {
                id: e.id.clone(),
                collection: sm.name.clone(),
                title: title_of(sm, &shown.data),
                path: shown.path.clone(),
                locale: Some(e.locale.clone()).filter(|l| !l.is_empty()),
                fields: l.fields,
                status: e.status.as_str().to_owned(),
            })
        })
        .collect())
}

/// `published=true` or `false` in a query string.
fn published_param(query: Option<&str>) -> Result<bool, ApiError> {
    let pairs: Vec<(String, String)> =
        serde_urlencoded::from_str(query.unwrap_or("")).map_err(|_| ApiError::bad_request("malformed query string"))?;
    match pairs.iter().find(|(k, _)| k == "published").map(|(_, v)| v.as_str()) {
        None | Some("false") => Ok(false),
        Some("true") => Ok(true),
        Some(_) => Err(ApiError::bad_request("`published` is `true` or `false`")),
    }
}

/// `GET /admin/api/collections/{collection}/entries/{id}/backlinks`
#[utoipa::path(
    get,
    path = "/admin/api/collections/{collection}/entries/{id}/backlinks",
    operation_id = "listEntryBacklinks",
    tags = ["Links"],
    params(
        ("collection" = String, Path),
        ("id" = String, Path),
        ("published" = Option<bool>, Query, description = "`true`: published entries that link here, as they were published. Always so for who only reads in a shared space."),
    ),
    responses(
        (status = 200, description = "Entries whose drafts link here", body = AdminBacklinkList),
        (status = 400, description = "Bad query", body = crate::error::ErrorBody),
        (status = 401, description = "Not signed in", body = crate::error::UnauthenticatedBody),
        (status = 403, description = "Not allowed", body = crate::error::ErrorBody),
        (status = 404, description = "No such entry", body = crate::error::ErrorBody),
    )
)]
pub async fn admin_backlinks(
    State(state): State<AppState>,
    access: Access,
    Path((name, id)): Path<(String, String)>,
    lp: crate::locales::LocaleParams,
    RawQuery(query): RawQuery,
) -> Result<Json<AdminBacklinkList>, ApiError> {
    let api = crate::admin::collection_api(&state, &access, &name)?;
    access.require(Action::Read {
        collection: &api.model.name,
    })?;
    let locale = lp.resolve(&state, &api.model)?;
    crate::admin::load_to_read(&state, &access, &api.model, &id, &locale).await?;
    let published = !access.sees_drafts() || published_param(query.as_deref())?;
    Ok(Json(AdminBacklinkList {
        items: admin_backlinks_of(&state, &access, &id, &locale, published).await?,
    }))
}

// Where links lead, for the editor -----------------------------------------------------------------

/// The most ids that `GET /admin/api/linked` takes.
pub const MAX_LINKED: usize = 100;

/// The entry that an `entry:` link leads to, as the admin sees it.
#[derive(Debug, Serialize, ToSchema)]
pub struct AdminLinkedBody {
    pub id: String,
    pub collection: String,
    #[schema(nullable)]
    pub title: Option<String>,
    /// Trees: the page's path.
    #[schema(nullable)]
    pub path: Option<String>,
    /// The language the entry is named in, for localized models.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AdminLinkedList {
    pub items: Vec<AdminLinkedBody>,
}

/// The entries with these ids, whatever their collection: what the `entry:` links of a text lead to. Those that do not
/// exist, or that the caller may not read, are left out.
#[utoipa::path(
    get,
    path = "/admin/api/linked",
    operation_id = "listLinkedEntries",
    tags = ["Links"],
    params(
        ("ids" = String, Query, pattern = "^[0-9A-Za-z]+(,[0-9A-Za-z]+){0,99}$", description = "Comma-separated ids of entries, 100 at most."),
        ("locale" = Option<String>, Query, description = "The language of the titles (localized models). An entry without it is named in the default language, or else in one it has."),
        ("space" = Option<String>, Query, description = "The space that links to collections kept in spaces lead into. Without it: the caller's personal space."),
    ),
    responses(
        (status = 200, description = "The entries", body = AdminLinkedList),
        (status = 404, description = "No such space", body = crate::error::ErrorBody),
        (status = 400, description = "No ids, too many, or what is none", body = crate::error::ErrorBody),
        (status = 401, description = "Not signed in", body = crate::error::UnauthenticatedBody),
        (status = 403, description = "Not allowed", body = crate::error::ErrorBody),
    )
)]
pub async fn admin_linked(
    State(state): State<AppState>,
    access: Access,
    RawQuery(query): RawQuery,
) -> Result<Json<AdminLinkedList>, ApiError> {
    access.require(Action::ReadModels)?;
    let pairs: HashMap<String, String> = serde_urlencoded::from_str(query.as_deref().unwrap_or(""))
        .map_err(|_| ApiError::bad_request("malformed query string"))?;
    let ids: Vec<String> = pairs
        .get("ids")
        .map_or("", String::as_str)
        .split(',')
        .map(str::to_owned)
        .collect();
    let is_id = |id: &String| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric());
    if ids.len() > MAX_LINKED || !ids.iter().all(is_id) {
        return Err(ApiError::bad_request(format!(
            "`ids` must be 1 to {MAX_LINKED} ids of entries, with commas between them"
        )));
    }
    let locale = pairs.get("locale").map_or("", String::as_str);
    // The first that an entry has names it.
    let mut locales = state.locale_chain(locale);
    locales.extend(state.locales().iter().cloned());
    locales.push(String::new());
    // A page in a space also links to the collections that all share.
    let models: Vec<Arc<Model>> = state
        .models()
        .iter()
        .filter(|m| !m.is_singleton() && access.may_read(&m.name))
        .filter_map(|m| state.bind(m, &access))
        .collect();
    let mut found: HashMap<String, AdminLinkedBody> = HashMap::new();
    for l in locales {
        let rest: Vec<String> = ids.iter().filter(|id| !found.contains_key(*id)).cloned().collect();
        if rest.is_empty() {
            break;
        }
        for e in state.store().get_entries(&rest, std::slice::from_ref(&l)).await? {
            let Some(m) = models.iter().find(|m| m.key() == e.collection) else {
                continue;
            };
            // Who only reads in a space sees what is published there.
            let shown = if m.is_scoped() && !access.sees_drafts() {
                e.as_published()
            } else {
                Some(e)
            };
            if let Some(e) = shown {
                let body = AdminLinkedBody {
                    id: e.id.clone(),
                    collection: m.name.clone(),
                    title: title_of(m, &e.data),
                    path: e.path.clone(),
                    locale: Some(e.locale.clone()).filter(|l| !l.is_empty()),
                };
                found.insert(e.id, body);
            }
        }
    }
    let items = unique(ids.into_iter())
        .iter()
        .filter_map(|id| found.remove(id))
        .collect();
    Ok(Json(AdminLinkedList { items }))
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
    /// The language it is in. Left out where the model has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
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
    /// The language it is in. Left out where the model has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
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
    locale: Option<String>,
    fallback: bool,
}

fn search_params(raw: Option<&str>) -> Result<SearchParams, ApiError> {
    let pairs: Vec<(String, String)> =
        serde_urlencoded::from_str(raw.unwrap_or("")).map_err(|_| ApiError::bad_request("malformed query string"))?;
    let mut p = SearchParams {
        q: String::new(),
        collections: Vec::new(),
        limit: 20,
        offset: 0,
        locale: None,
        fallback: false,
    };
    for (k, v) in pairs {
        match k.as_str() {
            "q" => p.q = v,
            "locale" if !v.is_empty() => p.locale = Some(v),
            "fallback" => {
                p.fallback = match v.as_str() {
                    "true" => true,
                    "false" => false,
                    _ => return Err(ApiError::bad_request("`fallback` is `true` or `false`")),
                }
            }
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
fn best_snippet(mode: SearchMode, hit: &hazel_cms_store::SearchHit, q: &str) -> SnippetBody {
    let mode = mode.for_locale(&hit.locale);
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

/// What to look for in `models`. Entries with a language are looked up by its rules, those without by the rules of every
/// language there is.
fn search_parts(mode: SearchMode, q: &str, locale: &str, models: &[Arc<Model>]) -> Vec<SearchPart> {
    let mut parts: Vec<SearchPart> = Vec::new();
    for m in models {
        let Some(expr) = mode.for_locale(if m.localized { locale } else { "" }).match_expr(q) else {
            continue;
        };
        match parts.iter_mut().find(|x| x.expr == expr) {
            Some(x) => x.collections.push(m.key().to_owned()),
            None => parts.push(SearchPart {
                expr,
                collections: vec![m.key().to_owned()],
            }),
        }
    }
    parts
}

/// The entries of hits, by id and language: with `fallback`, a page of them can mix languages.
type Found = HashMap<(String, String), Entry>;

async fn run_search(
    state: &AppState,
    p: &SearchParams,
    models: &[Arc<Model>],
    published: bool,
) -> Result<(Vec<hazel_cms_store::SearchHit>, Option<String>, Found), ApiError> {
    let mode = state.search_mode();
    // One language (and entries in no language): the default unless asked.
    let locale = match &p.locale {
        Some(l) if state.locales().contains(l) => l.clone(),
        Some(l) => {
            return Err(ApiError::bad_request(format!(
                "`locale`: `{l}` is not one of the languages: {}",
                state.locales().join(", ")
            )));
        }
        None => state.default_locale(),
    };
    let parts = search_parts(mode, &p.q, &locale, models);
    let default = state.default_locale();
    let fallback = (p.fallback && default != locale).then(|| {
        let localized: Vec<Arc<Model>> = models.iter().filter(|m| m.localized).cloned().collect();
        SearchFallback {
            parts: search_parts(mode, &p.q, &default, &localized),
            locale: default,
        }
    });
    if parts.is_empty() && fallback.as_ref().is_none_or(|f| f.parts.is_empty()) {
        return Ok((vec![], None, Found::new()));
    }
    let mut hits = state
        .store()
        .search(&SearchQuery {
            parts,
            state: if published { "published" } else { "draft" },
            locale: Some(locale.clone()),
            fallback,
            limit: p.limit + 1,
            offset: p.offset,
        })
        .await?;
    let next = (hits.len() > p.limit as usize).then(|| (p.offset + p.limit).to_string());
    hits.truncate(p.limit as usize);
    // Each in the language it was found in: a version in the other one can be there as a draft.
    let mut ids: HashMap<&str, Vec<String>> = HashMap::new();
    for h in &hits {
        ids.entry(&h.locale).or_default().push(h.entry_id.clone());
    }
    let mut entries = Found::new();
    for (locale, ids) in ids {
        let of = state.store().get_entries(&ids, &[locale.to_owned()]).await?;
        entries.extend(of.into_iter().map(|e| ((e.id.clone(), e.locale.clone()), e)));
    }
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
    let names = chosen(all, &p.collections)?;
    let models: Vec<Arc<Model>> = state
        .models()
        .iter()
        .filter(|m| names.contains(&m.name))
        .cloned()
        .collect();
    let (hits, next, entries) = run_search(&state, &p, &models, true).await?;
    let mode = state.search_mode();
    let items: Vec<SearchResultBody> = hits
        .into_iter()
        .filter_map(|h| {
            let e = entries.get(&(h.entry_id.clone(), h.locale.clone()))?;
            let m = state.models().get(&e.collection).cloned()?;
            Some(SearchResultBody {
                url: m.entry_url(
                    &e.id,
                    e.published_slug.as_deref(),
                    e.published_path.as_deref(),
                    &e.locale,
                ),
                path: e.published_path.clone(),
                snippet: best_snippet(mode, &h, &p.q),
                locale: Some(h.locale).filter(|l| !l.is_empty()),
                id: h.entry_id,
                collection: h.collection,
                title: h.title,
            })
        })
        .collect();
    Ok(json_with_etag(&headers, &json!(SearchResults { items, next })))
}

/// Search the collections the caller may read: their drafts, or what is published.
#[utoipa::path(
    get,
    path = "/admin/api/search",
    operation_id = "searchEntries",
    tags = ["Links"],
    params(
        ("q" = String, Query, description = "Words to find; each matches as a prefix (or a stem, or a substring, as configured)."),
        ("collections" = Option<String>, Query, description = "Comma-separated collections; all readable ones when left out."),
        ("locale" = Option<String>, Query, description = "The language to search (localized models); the default language when left out."),
        ("fallback" = Option<bool>, Query, description = "`true` also finds entries that have no version in `locale`, in the default language."),
        ("published" = Option<bool>, Query, description = "`true` searches what is published instead of the drafts, as for a site. Always so for who only reads in a shared space."),
        ("space" = Option<String>, Query, description = "Search this space only. Without it: the shared collections and the caller's personal space."),
        ("limit" = Option<u32>, Query, minimum = 1, maximum = 50),
        ("cursor" = Option<String>, Query, description = "The `next` of the previous page."),
    ),
    responses(
        (status = 200, description = "Entries that match, best first", body = AdminSearchResults),
        (status = 404, description = "No such space", body = crate::error::ErrorBody),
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
    let mut readable = state.readable_models(&access);
    readable.retain(|m| !m.is_singleton());
    let names = chosen(readable.iter().map(|m| m.name.clone()).collect(), &p.collections)?;
    let chosen: Vec<Arc<Model>> = readable.iter().filter(|m| names.contains(&m.name)).cloned().collect();
    let published = !access.sees_drafts() || published_param(query.as_deref())?;
    let (hits, next, entries) = run_search(&state, &p, &chosen, published).await?;
    let mode = state.search_mode();
    let items = hits
        .into_iter()
        .filter_map(|h| {
            let e = entries.get(&(h.entry_id.clone(), h.locale.clone()))?;
            let m = readable.iter().find(|m| m.key() == e.collection)?;
            Some(AdminSearchResultBody {
                path: if published {
                    e.published_path.clone()
                } else {
                    e.path.clone()
                },
                status: e.status.as_str().to_owned(),
                snippet: best_snippet(mode, &h, &p.q),
                locale: Some(h.locale).filter(|l| !l.is_empty()),
                id: h.entry_id,
                collection: m.name.clone(),
                title: h.title,
            })
        })
        .collect();
    Ok(Json(AdminSearchResults { items, next }))
}

// Reindexing ----------------------------------------------------------------------------------

/// Every model as its entries are stored: one kept in spaces once for each space with entries in it.
pub async fn stored_models(state: &AppState) -> Result<Vec<Arc<Model>>, hazel_cms_store::StoreError> {
    let mut out = Vec::new();
    for m in state.models().iter() {
        if m.is_scoped() {
            let prefix = hazel_cms_core::space_key_prefix(&m.name);
            for key in state.store().space_keys(&prefix).await? {
                let scope = &key[prefix.len()..];
                out.push(Arc::new(match state.store().space_by_scope(scope).await? {
                    Some(space) => m.in_space(scope, &space.id),
                    None => m.in_home_of(scope),
                }));
            }
        } else {
            out.push(m.clone());
        }
    }
    Ok(out)
}

/// Rebuilds what every entry derives (links, search rows, parsed Markdown) from its data.
/// Returns the number of entries.
pub async fn reindex(state: &AppState) -> Result<usize, hazel_cms_store::StoreError> {
    let mut n = 0;
    for m in stored_models(state).await? {
        n += reindex_model(state, &m).await?;
    }
    Ok(n)
}

/// As [`reindex`], for the entries of one model as it is stored.
pub async fn reindex_model(state: &AppState, m: &Model) -> Result<usize, hazel_cms_store::StoreError> {
    let mode = state.search_mode();
    let mut n = 0;
    let mut after = None;
    loop {
        let page = state
            .store()
            .list_entries(&hazel_cms_store::ListQuery {
                collection: m.key().to_owned(),
                locale: None,
                fallback: None,
                source: Source::Draft,
                content: hazel_cms_store::Content::Whole,
                status: None,
                scheduled: false,
                filters: vec![],
                compares: vec![],
                timeline: None,
                search: None,
                links: None,
                page_types: None,
                parent: None,
                sort: hazel_cms_store::Sort {
                    key: hazel_cms_store::SortKey::Column("created_at".into()),
                    desc: false,
                },
                limit: 100,
                after: after.clone(),
            })
            .await?;
        for e in &page.items {
            let draft = derive(mode, m, &e.locale, &e.data);
            let published = e.published.as_ref().map(|p| derive_and_md(mode, m, &e.locale, p));
            state
                .store()
                .set_derived(
                    m.key(),
                    &e.id,
                    &e.locale,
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
    Ok(n)
}
