//! Content blocks: a field holding a list of typed items, each item one of several kinds with
//! its own fields.
//!
//! In a YAML model a blocks field names its kinds:
//!
//! ```yaml
//! fields:
//!   content:
//!     type: blocks
//!     maxItems: 20
//!     blocks:
//!       hero: { label: Hero, fields: { heading: { type: string, required: true }, image: { type: string, x-cms-media: image/* } } }
//!       text: { label: Text, fields: { body: { type: string, x-cms-widget: markdown } } }
//! ```
//!
//! It compiles to plain JSON Schema: an array whose `items` are a `oneOf` of one object schema per
//! kind, told apart by a `type` constant (`{ "type": "hero", "heading": "…" }`), with
//! `x-cms-widget: blocks` on the field and `x-cms-block: <kind>` on each kind. Items hold no
//! blocks themselves (no nested sections). A `*.schema.json` model can write that shape directly.
//!
//! Validation does not use the `oneOf` as it stands: an item that fails it would get one error
//! ("not valid under any of the schemas"). [`for_validation`] rewrites it so an item is checked
//! against the schema of its own kind, and errors point at the item's field.

use serde_json::{Map, Value, json};

/// The widget name of a blocks field (`x-cms-widget`).
pub const WIDGET: &str = "blocks";

/// The key of an item that names its kind.
pub const KIND_KEY: &str = "type";

/// One kind of item of a blocks field.
#[derive(Debug, Clone, Copy)]
pub struct BlockKind<'a> {
    pub name: &'a str,
    pub label: &'a str,
    /// The kind's object schema (with the `type` constant among its properties).
    pub schema: &'a Value,
}

impl<'a> BlockKind<'a> {
    /// The kind's fields besides `type`, in file order, with their schemas.
    pub fn fields(&self) -> impl Iterator<Item = (&'a str, &'a Value)> + use<'a> {
        self.schema
            .get("properties")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .filter(|(k, _)| k.as_str() != KIND_KEY)
            .map(|(k, v)| (k.as_str(), v))
    }
}

/// Whether a field schema is a blocks field.
pub fn is_blocks(field: &Value) -> bool {
    field.get("x-cms-widget").and_then(Value::as_str) == Some(WIDGET)
}

/// The kinds of a blocks field, in file order; `None` when the schema is not of the blocks shape
/// (an array whose `items` are a `oneOf` of objects, each with a string `type` constant).
pub fn kinds(field: &Value) -> Option<Vec<BlockKind<'_>>> {
    if field.get("type").and_then(Value::as_str) != Some("array") {
        return None;
    }
    let variants = field.get("items")?.get("oneOf")?.as_array()?;
    if variants.is_empty() {
        return None;
    }
    variants
        .iter()
        .map(|v| {
            let name = v.get("properties")?.get(KIND_KEY)?.get("const")?.as_str()?;
            let label = v.get("title").and_then(Value::as_str).unwrap_or(name);
            Some(BlockKind { name, label, schema: v })
        })
        .collect()
}

/// The kind an item names, if the field has it.
pub fn kind_of<'a>(field: &'a Value, item: &Value) -> Option<BlockKind<'a>> {
    let name = item.get(KIND_KEY)?.as_str()?;
    kinds(field)?.into_iter().find(|k| k.name == name)
}

/// Compiles a YAML `type: blocks` field (its other keys, `required` already taken) to JSON Schema.
/// Each kind's fields take the `required: true` shorthand, as top-level fields do.
pub fn compile_field(field_name: &str, mut def: Map<String, Value>) -> Result<Map<String, Value>, String> {
    let at = |m: String| format!("field `{field_name}`: {m}");
    def.remove("type");
    let kinds_def = match def.remove("blocks") {
        Some(Value::Object(k)) if !k.is_empty() => k,
        Some(Value::Object(_)) | None => {
            return Err(at(
                "`type: blocks` needs `blocks`, a mapping of kind name to its label and fields".into(),
            ));
        }
        Some(_) => {
            return Err(at(
                "`blocks` must be a mapping of kind name to its label and fields".into()
            ));
        }
    };
    if def.contains_key("items") {
        return Err(at("a blocks field takes `blocks`, not `items`".into()));
    }
    let mut variants = Vec::new();
    for (kname, kdef) in kinds_def {
        let Value::Object(mut kdef) = kdef else {
            return Err(at(format!("block `{kname}` must be a mapping")));
        };
        let label = match kdef.remove("label") {
            None => kname.clone(),
            Some(Value::String(l)) => l,
            Some(_) => return Err(at(format!("block `{kname}`: `label` must be a string"))),
        };
        let mut properties = Map::new();
        properties.insert(KIND_KEY.into(), json!({ "const": kname }));
        let mut required = vec![json!(KIND_KEY)];
        match kdef.remove("fields") {
            None => {}
            Some(Value::Object(fields)) => {
                for (fname, fschema) in fields {
                    let Value::Object(mut fschema) = fschema else {
                        return Err(at(format!("block `{kname}`, field `{fname}` must be a mapping")));
                    };
                    match fschema.remove("required") {
                        None | Some(Value::Bool(false)) => {}
                        Some(Value::Bool(true)) => required.push(json!(fname)),
                        Some(other) => {
                            fschema.insert("required".into(), other);
                        }
                    }
                    if fschema.get("type").and_then(Value::as_str) == Some(WIDGET) {
                        return Err(at(format!(
                            "block `{kname}`, field `{fname}`: blocks cannot hold blocks (no nested sections)"
                        )));
                    }
                    properties.insert(fname, Value::Object(fschema));
                }
            }
            Some(_) => return Err(at(format!("block `{kname}`: `fields` must be a mapping"))),
        }
        let mut variant = Map::new();
        variant.insert("title".into(), json!(label));
        variant.insert("type".into(), json!("object"));
        for (k, v) in kdef {
            if k.starts_with("x-cms-") || k == "description" {
                variant.insert(k, v);
            } else {
                return Err(at(format!("block `{kname}`: unknown key `{k}`")));
            }
        }
        variant.insert("x-cms-block".into(), json!(kname));
        variant.insert("properties".into(), Value::Object(properties));
        variant.insert("required".into(), Value::Array(required));
        variant.insert("additionalProperties".into(), json!(false));
        variants.push(Value::Object(variant));
    }
    let mut out = Map::new();
    out.insert("type".into(), json!("array"));
    out.insert("x-cms-widget".into(), json!(WIDGET));
    out.insert("items".into(), json!({ "oneOf": variants }));
    out.extend(def);
    Ok(out)
}

/// Checks a compiled blocks field and fills in what the admin reads (each item field's default
/// widget). `default_widget` and `valid_name` are the model's own rules for top-level fields.
pub(crate) fn check_field(
    field_name: &str,
    field: &mut Map<String, Value>,
    default_widget: impl Fn(&Map<String, Value>) -> Option<&'static str>,
    valid_name: impl Fn(&str) -> bool,
) -> Result<(), String> {
    let at = |m: String| format!("field `{field_name}`: {m}");
    let names: Vec<String> = match kinds(&Value::Object(field.clone())) {
        Some(k) => k.iter().map(|k| k.name.to_owned()).collect(),
        None => {
            return Err(at(
                "a blocks field is an array whose `items` are a `oneOf` of objects, each with a `type` constant naming its kind"
                    .into(),
            ));
        }
    };
    for (i, n) in names.iter().enumerate() {
        if !valid_name(n) {
            return Err(at(format!("block `{n}`: kind names use a-z, 0-9 and `_`")));
        }
        if names[..i].contains(n) {
            return Err(at(format!("block `{n}` is defined more than once")));
        }
    }
    let variants = field
        .get_mut("items")
        .and_then(|i| i.get_mut("oneOf"))
        .and_then(Value::as_array_mut)
        .expect("checked by kinds()");
    for (variant, kname) in variants.iter_mut().zip(&names) {
        let Value::Object(v) = variant else {
            unreachable!("checked by kinds()")
        };
        v.entry("x-cms-block").or_insert_with(|| json!(kname));
        // An item always names its kind.
        match v.entry("required").or_insert_with(|| json!([])) {
            Value::Array(r) if r.iter().any(|x| x == KIND_KEY) => {}
            Value::Array(r) => r.insert(0, json!(KIND_KEY)),
            _ => return Err(at(format!("block `{kname}`: `required` must be a list of field names"))),
        }
        let Some(Value::Object(props)) = v.get_mut("properties") else {
            unreachable!("checked by kinds()")
        };
        for (sub, s) in props.iter_mut() {
            if sub == KIND_KEY {
                continue;
            }
            if !valid_name(sub) {
                return Err(at(format!(
                    "block `{kname}`, field `{sub}`: names must start with a lowercase letter or `_` and use only a-z, 0-9 and `_`"
                )));
            }
            let Value::Object(s) = s else {
                return Err(at(format!("block `{kname}`, field `{sub}` must be a schema object")));
            };
            if is_blocks(&Value::Object(s.clone())) || kinds(&Value::Object(s.clone())).is_some() {
                return Err(at(format!(
                    "block `{kname}`, field `{sub}`: blocks cannot hold blocks (no nested sections)"
                )));
            }
            if !s.contains_key("x-cms-widget")
                && let Some(w) = default_widget(s)
            {
                s.insert("x-cms-widget".into(), json!(w));
            }
        }
    }
    Ok(())
}

/// The schema as the validator uses it: each blocks field's `oneOf` becomes a check of the
/// item's `type` followed by the schema of that kind alone, so errors name the item's field
/// (`/content/2/heading`) instead of the whole item.
pub fn for_validation(schema: &Value) -> Value {
    let mut out = schema.clone();
    if let Some(Value::Object(props)) = out.get_mut("properties") {
        for field in props.values_mut() {
            if !is_blocks(field) {
                continue;
            }
            let Some(kinds) = kinds(field) else { continue };
            let names: Vec<&str> = kinds.iter().map(|k| k.name).collect();
            let branches: Vec<Value> = kinds
                .iter()
                .map(|k| {
                    json!({
                        "if": { "properties": { KIND_KEY: { "const": k.name } }, "required": [KIND_KEY] },
                        "then": k.schema,
                    })
                })
                .collect();
            let items = json!({
                "type": "object",
                "required": [KIND_KEY],
                "properties": { KIND_KEY: { "enum": names } },
                "allOf": branches,
            });
            field["items"] = items;
        }
    }
    out
}

/// The text of a blocks value for the search index: each item's string fields (Markdown as plain
/// text) and lists of strings, in order.
pub fn search_text(field: &Value, value: &Value) -> String {
    let Some(items) = value.as_array() else {
        return String::new();
    };
    let mut parts = Vec::new();
    for item in items {
        let Some(kind) = kind_of(field, item) else { continue };
        for (name, schema) in kind.fields() {
            let md = schema.get("x-cms-widget").and_then(Value::as_str) == Some("markdown");
            if schema.get("x-cms-media").is_some() || schema.get("x-cms-relation").is_some() {
                continue;
            }
            if let Some(v) = item.get(name) {
                let text = crate::search::field_text(v, md);
                if !text.is_empty() {
                    parts.push(text);
                }
            }
        }
    }
    parts.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compiled() -> Value {
        let def: Value = serde_norway::from_str(
            r#"
type: blocks
maxItems: 5
blocks:
  hero: { label: Hero, fields: { heading: { type: string, required: true }, image: { type: string, x-cms-media: image/* } } }
  text: { fields: { body: { type: string, x-cms-widget: markdown } } }
"#,
        )
        .unwrap();
        let Value::Object(def) = def else { unreachable!() };
        Value::Object(compile_field("content", def).unwrap())
    }

    #[test]
    fn compiles_to_one_of() {
        let f = compiled();
        assert_eq!(f["type"], "array");
        assert_eq!(f["x-cms-widget"], "blocks");
        assert_eq!(f["maxItems"], 5);
        let k = kinds(&f).unwrap();
        assert_eq!(k.iter().map(|k| k.name).collect::<Vec<_>>(), ["hero", "text"]);
        assert_eq!(k[0].label, "Hero");
        assert_eq!(k[1].label, "text");
        assert_eq!(k[0].schema["required"], json!(["type", "heading"]));
        assert_eq!(k[0].schema["additionalProperties"], json!(false));
        assert_eq!(k[0].fields().map(|(n, _)| n).collect::<Vec<_>>(), ["heading", "image"]);
    }

    #[test]
    fn refuses_nesting_and_bad_definitions() {
        let bad = |y: &str| {
            let Value::Object(d) = serde_norway::from_str::<Value>(y).unwrap() else {
                unreachable!()
            };
            compile_field("content", d).unwrap_err()
        };
        assert!(bad("type: blocks").contains("needs `blocks`"));
        assert!(
            bad("{ type: blocks, blocks: { a: { fields: { b: { type: blocks, blocks: { c: {} } } } } } }")
                .contains("nested")
        );
        assert!(bad("{ type: blocks, blocks: { a: { colour: red } } }").contains("unknown key `colour`"));
    }

    #[test]
    fn validates_items_by_kind() {
        let schema = json!({ "type": "object", "properties": { "content": compiled() } });
        let v = crate::SchemaValidator::new(&for_validation(&schema)).unwrap();
        let errs = |data: Value| v.errors(&data, "/data").into_iter().map(|e| e.path).collect::<Vec<_>>();
        assert!(errs(json!({ "content": [{ "type": "hero", "heading": "Hi" }, { "type": "text" }] })).is_empty());
        assert_eq!(
            errs(json!({ "content": [{ "type": "hero", "heading": 3 }] })),
            ["/data/content/0/heading"]
        );
        assert_eq!(
            errs(json!({ "content": [{ "type": "video" }] })),
            ["/data/content/0/type"]
        );
        assert_eq!(errs(json!({ "content": [{ "body": "x" }] })), ["/data/content/0"]);
        // A field of another kind is not allowed.
        assert_eq!(
            errs(json!({ "content": [{ "type": "text", "heading": "x" }] })),
            ["/data/content/0"]
        );
    }

    #[test]
    fn search_text_reads_item_fields() {
        let f = compiled();
        let v = json!([{ "type": "hero", "heading": "Welcome", "image": "m1" }, { "type": "text", "body": "Some *bold* words" }]);
        assert_eq!(search_text(&f, &v), "Welcome\n\nSome bold words");
    }
}
