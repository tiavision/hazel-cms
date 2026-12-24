//! How entries look in API responses.

use serde_json::{Map, Value, json};
use sintera_core::{Entry, Model};

/// An entry in the admin API: draft data plus every system column.
pub fn admin_entry(model: &Model, e: &Entry) -> Value {
    let mut o = Map::new();
    o.insert("id".into(), json!(e.id));
    o.insert("collection".into(), json!(e.collection));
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
    if !model.is_singleton() {
        o.insert("slug".into(), json!(e.slug));
    }
    o.insert("rev".into(), json!(e.published_rev.unwrap_or(e.rev)));
    o.insert("published_at".into(), json!(e.published_at));
    if model.is_tree() {
        o.insert("parent_id".into(), json!(e.parent_id));
        o.insert("path".into(), json!(e.path));
    }
    o.insert("data".into(), Value::Object(data));
    Some(Value::Object(o))
}
