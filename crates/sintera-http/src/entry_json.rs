//! How entries look in API responses.

use serde_json::{Map, Value, json};
use sintera_core::{Entry, Model};

/// An entry in the admin API: draft data plus every system column.
pub fn admin_entry(model: &Model, e: &Entry) -> Value {
    let mut o = Map::new();
    o.insert("id".into(), json!(e.id));
    o.insert("collection".into(), json!(e.collection));
    if model.localized {
        o.insert("locale".into(), json!(e.locale));
    }
    if !model.is_singleton() {
        o.insert("slug".into(), json!(e.slug));
    }
    o.insert("status".into(), json!(e.status.as_str()));
    o.insert("changed".into(), json!(e.has_unpublished_changes()));
    o.insert("rev".into(), json!(e.rev));
    if model.is_tree() {
        o.insert("parent_id".into(), json!(e.parent_id));
        o.insert("position".into(), json!(e.position));
        o.insert("path".into(), json!(e.path));
    }
    if model.has_types() {
        o.insert("type".into(), json!(model.type_or_default(e.page_type.as_deref())));
    }
    o.insert("data".into(), Value::Object(e.data.clone()));
    o.insert("created_by".into(), json!(e.created_by));
    o.insert("updated_by".into(), json!(e.updated_by));
    o.insert("created_at".into(), json!(e.created_at));
    o.insert("updated_at".into(), json!(e.updated_at));
    o.insert("published_at".into(), json!(e.published_at));
    Value::Object(o)
}

/// An entry in the public API: the published copy only. `None` if it was never published.
/// `fields` limits `data` to the named fields.
pub fn public_entry(model: &Model, e: &Entry, fields: Option<&[String]>) -> Option<Value> {
    let published = e.published.as_ref()?;
    let data: Map<String, Value> = match fields {
        Some(fields) => published
            .iter()
            .filter(|(k, _)| fields.contains(k))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
        None => published.clone(),
    };
    let mut o = Map::new();
    o.insert("id".into(), json!(e.id));
    o.insert("collection".into(), json!(e.collection));
    if model.localized {
        o.insert("locale".into(), json!(e.locale));
    }
    // The slug, parent and path it was published with, not the draft's.
    if !model.is_singleton() {
        o.insert("slug".into(), json!(e.published_slug));
    }
    o.insert("rev".into(), json!(e.published_rev.unwrap_or(e.rev)));
    o.insert("published_at".into(), json!(e.published_at));
    if model.is_tree() {
        o.insert("parent_id".into(), json!(e.published_parent_id));
        o.insert("path".into(), json!(e.published_path));
    }
    if model.has_types() {
        o.insert(
            "type".into(),
            json!(model.type_or_default(e.published_page_type.as_deref().or(e.page_type.as_deref()))),
        );
    }
    o.insert("data".into(), Value::Object(data));
    Some(Value::Object(o))
}

/// The relation ids in public entries' data, for [`drop_unpublished_relations`].
pub fn relation_ids(model: &Model, entries: &[Value]) -> Vec<String> {
    let fields: Vec<&str> = model.relation_targets().into_iter().map(|(f, _)| f).collect();
    let mut ids = Vec::new();
    for e in entries {
        for f in &fields {
            match e["data"].get(*f) {
                Some(Value::String(id)) => ids.push(id.clone()),
                Some(Value::Array(list)) => ids.extend(list.iter().filter_map(Value::as_str).map(str::to_owned)),
                _ => {}
            }
        }
    }
    ids.sort();
    ids.dedup();
    ids
}

/// Removes relations to entries that are not published: a single relation field is left out,
/// a list keeps only the published ids.
pub fn drop_unpublished_relations(model: &Model, entry: &mut Value, published: &std::collections::HashSet<String>) {
    let Some(data) = entry.get_mut("data").and_then(Value::as_object_mut) else {
        return;
    };
    for (f, _) in model.relation_targets() {
        match data.get_mut(f) {
            Some(Value::String(id)) if !published.contains(id.as_str()) => {
                data.remove(f);
            }
            Some(Value::Array(list)) => list.retain(|v| v.as_str().is_some_and(|id| published.contains(id))),
            _ => {}
        }
    }
}
