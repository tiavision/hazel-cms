//! How entries look in API responses.

use hazel_cms_core::{Entry, Model};
use serde_json::{Map, Value, json};

/// An entry in the admin API: draft data plus every system column.
pub fn admin_entry(model: &Model, e: &Entry) -> Value {
    let mut o = Map::new();
    o.insert("id".into(), json!(e.id));
    o.insert("collection".into(), json!(model.name));
    if model.localized {
        o.insert("locale".into(), json!(e.locale));
    }
    if !model.is_singleton() {
        o.insert("slug".into(), json!(e.slug));
    }
    o.insert("status".into(), json!(e.status.as_str()));
    o.insert("changed".into(), json!(e.has_unpublished_changes()));
    if model.is_shareable() {
        o.insert("public".into(), json!(e.is_public && e.published.is_some()));
    }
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
    o.insert("publish_at".into(), json!(e.publish_at));
    o.insert("unpublish_at".into(), json!(e.unpublish_at));
    o.insert("schedule_failed".into(), json!(e.schedule_failed));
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
    o.insert("collection".into(), json!(model.name));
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
    let empty = serde_json::Map::new();
    let mut ids = Vec::new();
    for e in entries {
        let data = e["data"].as_object().unwrap_or(&empty);
        for v in relation_values(model, data) {
            match v.value {
                Value::String(id) => ids.push(id.clone()),
                Value::Array(list) => ids.extend(list.iter().filter_map(Value::as_str).map(str::to_owned)),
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
    let spots: Vec<String> = relation_values(model, data).into_iter().map(|v| v.pointer).collect();
    for pointer in spots {
        // A single relation is left out: of the data, or of its block item.
        let (parent, key) = pointer.rsplit_once('/').expect("pointers start with /");
        let drop_it = match crate::wiki::data_at_mut(data, &pointer) {
            Some(Value::String(id)) => !published.contains(id.as_str()),
            Some(Value::Array(list)) => {
                list.retain(|v| v.as_str().is_some_and(|id| published.contains(id)));
                false
            }
            _ => false,
        };
        if drop_it {
            if parent.is_empty() {
                data.remove(key);
            } else if let Some(Value::Object(item)) = crate::wiki::data_at_mut(data, parent) {
                item.remove(key);
            }
        }
    }
}

/// The relation values of the data: relation fields, and relation fields of block items.
fn relation_values<'a>(
    model: &'a Model,
    data: &'a serde_json::Map<String, Value>,
) -> Vec<hazel_cms_core::FieldValue<'a>> {
    model
        .field_values(data)
        .into_iter()
        .filter(|v| {
            [Some(v.schema), v.schema.get("items")]
                .into_iter()
                .flatten()
                .any(|s| s.get("x-cms-relation").is_some())
        })
        .collect()
}
