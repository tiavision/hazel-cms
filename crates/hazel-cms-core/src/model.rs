//! Content models: files in a models directory compiled to JSON Schema (draft 2020-12).
//!
//! A YAML model file looks like this (`models/pages.yaml`):
//!
//! ```yaml
//! label: Pages
//! kind: tree               # collection | singleton | tree
//! title_field: title
//! slug_field: slug
//! fields:
//!   title: { type: string, minLength: 1, required: true }
//!   slug: { type: string }
//!   body: { type: string, x-cms-widget: markdown }
//! ```
//!
//! Each field is a JSON Schema plus one shorthand, `required: true`. `x-cms-*` keywords pass
//! through untouched. A `*.schema.json` file is taken as the compiled schema itself, with the
//! model settings in `x-cms-*` keywords.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::validate::{FieldError, SchemaValidator};

pub const SCHEMA_DIALECT: &str = "https://json-schema.org/draft/2020-12/schema";

/// The pattern every slug matches; added to the slug field unless the model sets its own.
pub const SLUG_PATTERN: &str = "^[a-z0-9]+(?:-[a-z0-9]+)*$";

/// Names a model cannot take because they are routes of their own.
pub const RESERVED_NAMES: &[&str] = &[
    "admin",
    "auth",
    "changes",
    "collections",
    "events",
    "media",
    "models",
    "search",
    "singletons",
];

/// What a person's own space is called in URLs. Its scope is their user id.
pub const HOME_SPACE: &str = "home";

/// Joins a model's name and a space's scope in [`Model::key`]. Not allowed in model names, so the
/// key of a space never collides with a model.
const SCOPE_SEPARATOR: char = '~';

/// Whether a stored collection key (see [`Model::key`]) holds the entries of a space.
pub fn is_space_key(key: &str) -> bool {
    key.contains(SCOPE_SEPARATOR)
}

/// The scope of the space whose entries are stored under `key`; `None` outside of spaces.
pub fn scope_of_key(key: &str) -> Option<&str> {
    key.split_once(SCOPE_SEPARATOR).map(|(_, scope)| scope)
}

/// What every stored collection key of the model `name` starts with, when it is kept in spaces.
pub fn space_key_prefix(name: &str) -> String {
    format!("{name}{SCOPE_SEPARATOR}")
}

/// System columns a list can be sorted by.
pub const SYSTEM_SORT_KEYS: &[&str] = &["created_at", "updated_at", "published_at", "slug"];
pub const TREE_SORT_KEYS: &[&str] = &["path", "position"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelKind {
    Collection,
    Singleton,
    Tree,
}

impl ModelKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ModelKind::Collection => "collection",
            ModelKind::Singleton => "singleton",
            ModelKind::Tree => "tree",
        }
    }
    fn parse(s: &str) -> Option<Self> {
        match s {
            "collection" => Some(Self::Collection),
            "singleton" => Some(Self::Singleton),
            "tree" => Some(Self::Tree),
            _ => None,
        }
    }
}

/// The JSON type of a top-level field, as far as filtering and sorting care.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FieldKind {
    String,
    Number,
    Integer,
    Boolean,
    /// An array whose items are of the given scalar kind.
    Array(Box<FieldKind>),
    Other,
}

impl FieldKind {
    fn of(schema: &Value) -> FieldKind {
        let ty = match schema.get("type") {
            Some(Value::String(t)) => t.as_str(),
            _ => {
                if let Some(Value::Array(values)) = schema.get("enum")
                    && values.iter().all(Value::is_string)
                {
                    return FieldKind::String;
                }
                return FieldKind::Other;
            }
        };
        match ty {
            "string" => FieldKind::String,
            "number" => FieldKind::Number,
            "integer" => FieldKind::Integer,
            "boolean" => FieldKind::Boolean,
            "array" => match schema.get("items").map(FieldKind::of) {
                Some(k @ (FieldKind::String | FieldKind::Number | FieldKind::Integer | FieldKind::Boolean)) => {
                    FieldKind::Array(Box::new(k))
                }
                _ => FieldKind::Other,
            },
            _ => FieldKind::Other,
        }
    }

    pub fn is_scalar(&self) -> bool {
        matches!(
            self,
            FieldKind::String | FieldKind::Number | FieldKind::Integer | FieldKind::Boolean
        )
    }
}

/// A top-level field of a model.
#[derive(Debug, Clone)]
pub struct Field {
    pub name: String,
    pub kind: FieldKind,
    pub required: bool,
    pub schema: Value,
}

impl Field {
    /// Lists can sort by strings (missing values sort as empty) and by required numbers.
    pub fn sortable(&self) -> bool {
        match self.kind {
            FieldKind::String => true,
            FieldKind::Number | FieldKind::Integer | FieldKind::Boolean => self.required,
            _ => false,
        }
    }

    /// Lists can filter on scalars (equality) and arrays of scalars (membership).
    pub fn filterable(&self) -> bool {
        self.kind.is_scalar() || matches!(self.kind, FieldKind::Array(_))
    }
}

/// A compiled model.
#[derive(Debug, Clone)]
pub struct Model {
    pub name: String,
    pub label: String,
    pub kind: ModelKind,
    pub title_field: Option<String>,
    pub slug_field: Option<String>,
    /// Whether the public API serves this model (`x-cms-public`, default true).
    pub public: bool,
    /// Whether each entry has a variant per configured language (`x-cms-localized`).
    pub localized: bool,
    /// Whether each person has entries of their own that nobody else sees (`x-cms-personal`).
    pub personal: bool,
    /// Whether every space has entries of its own: each person's personal space, and the spaces
    /// people share (`x-cms-spaces`).
    pub spaces: bool,
    /// The space this is about (see [`Model::in_space`]).
    place: Option<Place>,
    pub fields: Vec<Field>,
    /// The compiled JSON Schema of the entry data.
    pub schema: Value,
    /// Where the model came from, for error messages.
    pub source: Option<PathBuf>,
    validator: Arc<SchemaValidator>,
    /// Page types (trees only): each has the shared fields plus its own. Empty: one implicit type.
    pub types: Vec<PageType>,
    /// The types allowed at the top level; `None` allows every type.
    pub root_types: Option<Vec<String>>,
    default_type: Option<String>,
}

/// The space a model is bound to.
#[derive(Debug, Clone)]
struct Place {
    scope: String,
    space: String,
    /// `<model>~<scope>`.
    key: String,
}

/// A value in entry data with its schema (see [`Model::field_values`]).
#[derive(Debug, Clone)]
pub struct FieldValue<'a> {
    /// The top-level field it is in.
    pub field: &'a str,
    /// Where it is, as a JSON Pointer into the data: `/body`, `/content/2/body`.
    pub pointer: String,
    pub schema: &'a Value,
    pub value: &'a Value,
    /// Whether it is a field of a block item (else a top-level field).
    pub in_block: bool,
}

fn is_markdown(schema: &Value) -> bool {
    schema.get("x-cms-widget").and_then(Value::as_str) == Some("markdown")
}

/// One page type of a tree model: its own fields beside the shared ones, and what may go below it.
#[derive(Debug, Clone)]
pub struct PageType {
    pub name: String,
    pub label: String,
    /// The fields only this type (and maybe others) has, in file order.
    pub fields: Vec<String>,
    /// The types allowed directly below a page of this type; `None` allows every type.
    pub children: Option<Vec<String>>,
    /// The data schema of a page of this type: shared fields plus its own.
    pub schema: Value,
    validator: Arc<SchemaValidator>,
}

/// How comments on a model's entries look (`x-cms-comments`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommentRules {
    /// The longest one, in characters.
    pub max_length: u64,
    /// The regular expression that each has to match: for apps that encrypt them.
    pub pattern: Option<String>,
}

impl Default for CommentRules {
    fn default() -> Self {
        Self {
            max_length: 10_000,
            pattern: None,
        }
    }
}

impl CommentRules {
    /// The longest that a model can ask for: encrypted text is longer than what it says.
    const LONGEST: u64 = 100_000;

    fn read(setting: Option<&Value>) -> Result<Option<Self>, String> {
        let object = match setting {
            None | Some(Value::Bool(true)) => return Ok(Some(Self::default())),
            Some(Value::Bool(false)) => return Ok(None),
            Some(Value::Object(o)) => o,
            Some(_) => {
                return Err("`x-cms-comments` must be true, false, or a mapping of `pattern` and `maxLength`".into());
            }
        };
        let mut rules = Self::default();
        for (key, v) in object {
            match (key.as_str(), v) {
                ("pattern", Value::String(p)) => rules.pattern = Some(p.clone()),
                ("maxLength", Value::Number(n)) if n.as_u64().is_some_and(|n| (1..=Self::LONGEST).contains(&n)) => {
                    rules.max_length = n.as_u64().unwrap_or(rules.max_length);
                }
                ("pattern", _) => return Err("`x-cms-comments`: `pattern` must be a regular expression".into()),
                ("maxLength", _) => {
                    return Err(format!(
                        "`x-cms-comments`: `maxLength` must be a number from 1 to {}",
                        Self::LONGEST
                    ));
                }
                _ => return Err(format!("`x-cms-comments`: unknown key `{key}`")),
            }
        }
        SchemaValidator::new(&rules.schema()).map_err(|e| format!("`x-cms-comments`: {e}"))?;
        Ok(Some(rules))
    }

    /// The JSON Schema of a comment's text.
    pub fn schema(&self) -> Value {
        let mut schema = json!({ "type": "string", "minLength": 1, "maxLength": self.max_length });
        // Something has to be there besides white space.
        schema["pattern"] = json!(self.pattern.as_deref().unwrap_or("\\S"));
        schema
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ModelError {
    #[error("{path}: {message}")]
    File { path: String, message: String },
    #[error("model `{model}`: {message}")]
    Invalid { model: String, message: String },
    #[error("cannot read models directory {path}: {source}")]
    Io { path: String, source: std::io::Error },
}

impl Model {
    /// Compiles a model from its file contents. `name` defaults to the file stem.
    pub fn from_yaml(default_name: &str, yaml: &str) -> Result<Model, ModelError> {
        let value: Value = serde_norway::from_str(yaml).map_err(|e| ModelError::Invalid {
            model: default_name.to_owned(),
            message: format!("invalid YAML: {e}"),
        })?;
        Self::from_definition(default_name, value)
    }

    /// Compiles a model from its definition (the parsed YAML, or a value built in code).
    pub fn from_definition(default_name: &str, def: Value) -> Result<Model, ModelError> {
        let err = |message: String| ModelError::Invalid {
            model: default_name.to_owned(),
            message,
        };
        let Value::Object(mut def) = def else {
            return Err(err("a model definition must be a mapping".into()));
        };
        let take_str = |def: &mut Map<String, Value>, key: &str| -> Result<Option<String>, ModelError> {
            match def.remove(key) {
                None | Some(Value::Null) => Ok(None),
                Some(Value::String(s)) => Ok(Some(s)),
                Some(_) => Err(err(format!("`{key}` must be a string"))),
            }
        };
        let name = take_str(&mut def, "name")?.unwrap_or_else(|| default_name.to_owned());
        let label = take_str(&mut def, "label")?.unwrap_or_else(|| name.clone());
        let description = take_str(&mut def, "description")?;
        let kind_str = take_str(&mut def, "kind")?.unwrap_or_else(|| "collection".into());
        let title_field = take_str(&mut def, "title_field")?;
        let slug_field = take_str(&mut def, "slug_field")?;
        let public = match def.remove("public") {
            None => None,
            Some(Value::Bool(b)) => Some(b),
            Some(_) => return Err(err("`public` must be true or false".into())),
        };
        let list = def.remove("list");
        let localized = match def.remove("localized") {
            None => None,
            Some(Value::Bool(b)) => Some(b),
            Some(_) => return Err(err("`localized` must be true or false".into())),
        };
        let personal = match def.remove("personal") {
            None => None,
            Some(Value::Bool(b)) => Some(b),
            Some(_) => return Err(err("`personal` must be true or false".into())),
        };
        let spaces = match def.remove("spaces") {
            None => None,
            Some(Value::Bool(b)) => Some(b),
            Some(_) => return Err(err("`spaces` must be true or false".into())),
        };
        let types_def = def.remove("types");
        let root_types = def.remove("root_types");
        let default_type = take_str(&mut def, "default_type")?;
        let fields = match def.remove("fields") {
            Some(Value::Object(f)) => f,
            Some(_) => return Err(err("`fields` must be a mapping of field name to schema".into())),
            None => return Err(err("`fields` is missing".into())),
        };

        let mut schema = Map::new();
        schema.insert("$schema".into(), json!(SCHEMA_DIALECT));
        schema.insert("title".into(), json!(label));
        if let Some(d) = description {
            schema.insert("description".into(), json!(d));
        }
        schema.insert("type".into(), json!("object"));
        let mut properties = Map::new();
        let mut required = Vec::new();
        for (fname, fschema) in fields {
            let Value::Object(mut fschema) = fschema else {
                return Err(err(format!("field `{fname}` must be a mapping")));
            };
            match fschema.remove("required") {
                None | Some(Value::Bool(false)) => {}
                Some(Value::Bool(true)) => required.push(json!(fname)),
                Some(other) => {
                    // An object field lists its own required properties as JSON Schema does.
                    fschema.insert("required".into(), other);
                }
            }
            if fschema.get("type").and_then(Value::as_str) == Some(crate::blocks::WIDGET) {
                fschema = crate::blocks::compile_field(&fname, fschema).map_err(err)?;
            }
            properties.insert(fname, Value::Object(fschema));
        }
        // Page types: their fields join the union of properties; which type owns which field, and
        // the fields each requires, go into `x-cms-types`.
        if let Some(types_def) = types_def {
            let Value::Object(types_def) = types_def else {
                return Err(err(
                    "`types` must be a mapping of type name to its label and fields".into()
                ));
            };
            let mut types = Map::new();
            for (tname, tdef) in types_def {
                let Value::Object(mut tdef) = tdef else {
                    return Err(err(format!("type `{tname}` must be a mapping")));
                };
                let tlabel = match tdef.remove("label") {
                    None => tname.clone(),
                    Some(Value::String(l)) => l,
                    Some(_) => return Err(err(format!("type `{tname}`: `label` must be a string"))),
                };
                let mut own = Vec::new();
                let mut treq = Vec::new();
                match tdef.remove("fields") {
                    None => {}
                    Some(Value::Object(tf)) => {
                        for (fname, fschema) in tf {
                            let Value::Object(mut fschema) = fschema else {
                                return Err(err(format!("type `{tname}`, field `{fname}` must be a mapping")));
                            };
                            match fschema.remove("required") {
                                None | Some(Value::Bool(false)) => {}
                                Some(Value::Bool(true)) => treq.push(json!(fname)),
                                Some(other) => {
                                    fschema.insert("required".into(), other);
                                }
                            }
                            if fschema.get("type").and_then(Value::as_str) == Some(crate::blocks::WIDGET) {
                                fschema = crate::blocks::compile_field(&fname, fschema).map_err(err)?;
                            }
                            let fschema = Value::Object(fschema);
                            match properties.get(&fname) {
                                None => {
                                    properties.insert(fname.clone(), fschema);
                                }
                                Some(existing) if *existing == fschema && !shared_field(&required, &fname, &types) => {}
                                Some(_) => {
                                    return Err(err(format!(
                                        "type `{tname}`: field `{fname}` is already a shared field or another type's field with a different schema"
                                    )));
                                }
                            }
                            own.push(json!(fname));
                        }
                    }
                    Some(_) => return Err(err(format!("type `{tname}`: `fields` must be a mapping"))),
                }
                let mut t = Map::new();
                t.insert("label".into(), json!(tlabel));
                t.insert("fields".into(), Value::Array(own));
                if !treq.is_empty() {
                    t.insert("required".into(), Value::Array(treq));
                }
                if let Some(c) = tdef.remove("children") {
                    t.insert("children".into(), c);
                }
                if let Some((k, _)) = tdef.iter().next() {
                    return Err(err(format!("type `{tname}`: unknown key `{k}`")));
                }
                types.insert(tname, Value::Object(t));
            }
            schema.insert("x-cms-types".into(), Value::Object(types));
        }
        if let Some(r) = root_types {
            schema.insert("x-cms-root-types".into(), r);
        }
        if let Some(d) = default_type {
            schema.insert("x-cms-default-type".into(), json!(d));
        }
        schema.insert("properties".into(), Value::Object(properties));
        if !required.is_empty() {
            schema.insert("required".into(), Value::Array(required));
        }
        schema.insert("additionalProperties".into(), json!(false));
        schema.insert("x-cms-kind".into(), json!(kind_str));
        if let Some(t) = title_field {
            schema.insert("x-cms-title-field".into(), json!(t));
        }
        if let Some(s) = slug_field {
            schema.insert("x-cms-slug-field".into(), json!(s));
        }
        if let Some(p) = public {
            schema.insert("x-cms-public".into(), json!(p));
        }
        if let Some(l) = localized {
            schema.insert("x-cms-localized".into(), json!(l));
        }
        if let Some(p) = personal {
            schema.insert("x-cms-personal".into(), json!(p));
        }
        if let Some(s) = spaces {
            schema.insert("x-cms-spaces".into(), json!(s));
        }
        if let Some(l) = list {
            schema.insert("x-cms-list".into(), l);
        }
        for (k, v) in def {
            if k.starts_with("x-cms-") {
                schema.insert(k, v);
            } else {
                return Err(err(format!("unknown key `{k}`")));
            }
        }
        Self::from_schema(&name, Value::Object(schema))
    }

    /// Builds a model from a compiled schema, as in a `*.schema.json` file.
    pub fn from_schema(name: &str, schema: Value) -> Result<Model, ModelError> {
        let err = |message: String| ModelError::Invalid {
            model: name.to_owned(),
            message,
        };
        if !valid_name(name) {
            return Err(err(
                "the name must start with a lowercase letter and use only a-z, 0-9, `_` and `-` (at most 63 characters)"
                    .into(),
            ));
        }
        if RESERVED_NAMES.contains(&name) {
            return Err(err(format!("`{name}` is reserved; choose another name")));
        }
        let Value::Object(mut schema) = schema else {
            return Err(err("the schema must be an object".into()));
        };
        if schema.get("type") != Some(&json!("object")) {
            return Err(err("the schema must have `type: object`".into()));
        }
        schema.entry("$schema").or_insert_with(|| json!(SCHEMA_DIALECT));
        schema.insert("x-cms-name".into(), json!(name));

        let kind_str = schema
            .get("x-cms-kind")
            .and_then(Value::as_str)
            .unwrap_or("collection")
            .to_owned();
        let kind = ModelKind::parse(&kind_str)
            .ok_or_else(|| err(format!("unknown kind `{kind_str}` (use collection, singleton or tree)")))?;
        schema.insert("x-cms-kind".into(), json!(kind.as_str()));
        let label = schema.get("title").and_then(Value::as_str).unwrap_or(name).to_owned();
        let title_field = schema
            .get("x-cms-title-field")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let slug_field = schema
            .get("x-cms-slug-field")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let personal = match schema.get("x-cms-personal") {
            None => false,
            Some(Value::Bool(b)) => *b,
            Some(_) => return Err(err("`x-cms-personal` must be true or false".into())),
        };
        if personal && kind == ModelKind::Singleton {
            return Err(err("a singleton cannot be personal; use a collection or a tree".into()));
        }
        let spaces = match schema.get("x-cms-spaces") {
            None => false,
            Some(Value::Bool(b)) => *b,
            Some(_) => return Err(err("`x-cms-spaces` must be true or false".into())),
        };
        if spaces && personal {
            return Err(err(
                "use `personal: true` (only in each person's own space) or `spaces: true` (in every space), not both"
                    .into(),
            ));
        }
        if spaces && kind == ModelKind::Singleton {
            return Err(err(
                "a singleton cannot be kept in spaces; use a collection or a tree".into()
            ));
        }
        let public = match schema.get("x-cms-public") {
            None => !personal && !spaces,
            Some(Value::Bool(true)) if spaces => {
                return Err(err("a model kept in spaces is not public; remove `public: true`".into()));
            }
            Some(Value::Bool(true)) if personal => {
                return Err(err("a personal model is never public; remove `public: true`".into()));
            }
            Some(Value::Bool(b)) => *b,
            Some(_) => return Err(err("`x-cms-public` must be true or false".into())),
        };
        let localized = match schema.get("x-cms-localized") {
            None => false,
            Some(Value::Bool(b)) => *b,
            Some(_) => return Err(err("`x-cms-localized` must be true or false".into())),
        };
        match schema.get("x-cms-revisions") {
            None => {}
            Some(Value::String(s)) if s == "all" => {}
            Some(Value::Number(n)) if n.as_u64().is_some_and(|n| n > 0) => {}
            Some(_) => return Err(err("`x-cms-revisions` must be `all` or a number of revisions".into())),
        }
        CommentRules::read(schema.get("x-cms-comments")).map_err(&err)?;
        for key in ["x-cms-url", "x-cms-missing-url", "x-cms-preview-url", "x-cms-share-url"] {
            if let Some(v) = schema.get(key)
                && !v.is_string()
            {
                return Err(err(format!("`{key}` must be a URL pattern such as `/wiki/{{path}}`")));
            }
        }
        if let Some(v) = schema.get("x-cms-templates") {
            if kind != ModelKind::Tree {
                return Err(err("`x-cms-templates` is for models of `kind: tree`".into()));
            }
            if v.as_str().is_none_or(|p| p.trim_matches('/').is_empty()) {
                return Err(err(
                    "`x-cms-templates` must be the path of the page that holds the templates, such as `/templates`"
                        .into(),
                ));
            }
        }
        if let Some(url) = schema.get("x-cms-share-url").and_then(Value::as_str) {
            if !personal && !spaces {
                return Err(err(
                    "`x-cms-share-url` is for models kept in spaces (`personal` or `spaces`); others are public with `public: true`".into(),
                ));
            }
            // The rest names the space or other pages, which visitors must not learn.
            if !url.contains("{id}") || url.contains("{space}") || url.contains("{path}") {
                return Err(err(
                    "`x-cms-share-url` must name the entry by `{id}`, such as `/s/{id}`, and may not have `{space}` or `{path}`".into(),
                ));
            }
        }
        // Without it, the pages of two spaces would have the same address.
        if spaces
            && let Some(url) = schema.get("x-cms-url").and_then(Value::as_str)
            && !url.contains("{space}")
        {
            return Err(err(
                "`x-cms-url` of a model kept in spaces must name the space, such as `/wiki/{space}/{path}`".into(),
            ));
        }

        let required: BTreeSet<String> = match schema.get("required") {
            None => BTreeSet::new(),
            Some(Value::Array(a)) => a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect(),
            Some(_) => return Err(err("`required` must be a list of field names".into())),
        };
        let Some(Value::Object(properties)) = schema.get_mut("properties") else {
            return Err(err("the schema must have `properties`".into()));
        };
        if properties.is_empty() {
            return Err(err("a model needs at least one field".into()));
        }

        let mut fields = Vec::new();
        for (fname, fschema) in properties.iter_mut() {
            if !valid_field_name(fname) {
                return Err(err(format!(
                    "field `{fname}`: names must start with a lowercase letter or `_` and use only a-z, 0-9 and `_`"
                )));
            }
            let Value::Object(f) = fschema else {
                return Err(err(format!("field `{fname}` must be a schema object")));
            };
            let probe = Value::Object(f.clone());
            if crate::blocks::is_blocks(&probe) || crate::blocks::kinds(&probe).is_some() {
                f.insert("x-cms-widget".into(), json!(crate::blocks::WIDGET));
                crate::blocks::check_field(fname, f, default_widget, valid_field_name).map_err(err)?;
            }
            if !f.contains_key("x-cms-widget")
                && let Some(w) = default_widget(f)
            {
                f.insert("x-cms-widget".into(), json!(w));
            }
            if let Some(v) = f.get("x-cms-localized")
                && !v.is_boolean()
            {
                return Err(err(format!("field `{fname}`: `x-cms-localized` must be true or false")));
            }
            match f.get("x-cms-index") {
                None | Some(Value::Bool(false)) => {}
                Some(Value::Bool(true)) => {
                    check_index(kind, fname, &probe).map_err(|m| err(format!("field `{fname}`: {m}")))?;
                }
                Some(_) => return Err(err(format!("field `{fname}`: `x-cms-index` must be true or false"))),
            }
            if Some(fname.as_str()) == slug_field.as_deref() && !f.contains_key("pattern") {
                f.insert("pattern".into(), json!(SLUG_PATTERN));
                f.entry("maxLength").or_insert(json!(120));
            }
            fields.push(Field {
                name: fname.clone(),
                kind: FieldKind::of(fschema),
                required: required.contains(fname),
                schema: fschema.clone(),
            });
        }
        for r in &required {
            if !fields.iter().any(|f| &f.name == r) {
                return Err(err(format!("`required` names `{r}`, which is not a field")));
            }
        }

        let string_field = |which: &str, f: &Option<String>| -> Result<(), ModelError> {
            if let Some(f) = f {
                match fields.iter().find(|x| &x.name == f) {
                    None => return Err(err(format!("`{which}` names `{f}`, which is not a field"))),
                    Some(x) if x.kind != FieldKind::String => {
                        return Err(err(format!("`{which}` must name a string field, and `{f}` is not one")));
                    }
                    _ => {}
                }
            }
            Ok(())
        };
        string_field("title_field", &title_field)?;
        string_field("slug_field", &slug_field)?;
        match kind {
            ModelKind::Singleton => {
                if slug_field.is_some() {
                    return Err(err("a singleton has no slug; remove `slug_field`".into()));
                }
            }
            ModelKind::Collection | ModelKind::Tree => {
                if title_field.is_none() {
                    return Err(err("`title_field` is required for collections and trees".into()));
                }
                if kind == ModelKind::Tree && slug_field.is_none() {
                    return Err(err("a tree needs `slug_field`, since paths are built from slugs".into()));
                }
            }
        }

        let (types, root_types, default_type) = compile_types(&schema, kind, &fields).map_err(err)?;
        let schema = Value::Object(schema);
        let validator = SchemaValidator::new(&crate::blocks::for_validation(&schema))
            .map(Arc::new)
            .map_err(|e| err(format!("invalid JSON Schema: {e}")))?;
        Ok(Model {
            name: name.to_owned(),
            label,
            kind,
            title_field,
            slug_field,
            public,
            localized,
            personal,
            spaces,
            place: None,
            fields,
            schema,
            source: None,
            validator,
            types,
            root_types,
            default_type,
        })
    }

    /// Whether entries belong to a space (personal or shared) instead of the whole CMS. Only a model
    /// bound by [`Model::in_space`] finds them, and lists of public entries never have them. Single
    /// ones can be made public if the model [is shareable](Model::is_shareable).
    pub fn is_scoped(&self) -> bool {
        self.personal || self.spaces
    }

    /// Whether what is published of single entries kept in spaces can be made readable by everyone
    /// (`x-cms-share-url`), instead of only by the people in the space.
    pub fn is_shareable(&self) -> bool {
        self.is_scoped() && self.schema.get("x-cms-share-url").is_some_and(Value::is_string)
    }

    /// This model with the entries of one space, when it is kept in spaces. Reads and writes go
    /// through [`Model::key`], so they reach that space only.
    ///
    /// `scope` is what the entries are stored under. It is internal: whoever could choose it could
    /// open the space. `space` is how the space is named to the outside.
    pub fn in_space(&self, scope: &str, space: &str) -> Model {
        let mut m = self.clone();
        if self.is_scoped() {
            m.place = Some(Place {
                key: space_key_prefix(&self.name) + scope,
                scope: scope.to_owned(),
                space: space.to_owned(),
            });
        }
        m
    }

    /// [`Model::in_space`] for the personal space of `user`, whose id is its scope.
    pub fn in_home_of(&self, user: &str) -> Model {
        self.in_space(user, HOME_SPACE)
    }

    /// This model in the space that has the stored collection `key`, for showing an entry of it to
    /// visitors: the space has no name here. `None` when `key` is not one of this model in a space.
    pub fn holding(&self, key: &str) -> Option<Model> {
        let scope = key.strip_prefix(&space_key_prefix(&self.name))?;
        self.is_scoped().then(|| self.in_space(scope, ""))
    }

    /// This model in the space of `other`. `None` when that space does not have it: `other` is not
    /// in one, or this is a personal model and the space is shared.
    pub fn beside(&self, other: &Model) -> Option<Model> {
        let p = other.place.as_ref()?;
        (self.spaces || (self.personal && p.space == HOME_SPACE)).then(|| self.in_space(&p.scope, &p.space))
    }

    /// The scope of the space this is bound to (see [`Model::in_space`]).
    pub fn scope(&self) -> Option<&str> {
        self.place.as_ref().map(|p| p.scope.as_str())
    }

    /// The id of the space this is bound to; [`HOME_SPACE`] for a personal one.
    pub fn space(&self) -> Option<&str> {
        self.place.as_ref().map(|p| p.space.as_str())
    }

    /// The collection its entries are stored under: the name, or in a space `<name>~<scope>`. A
    /// model kept in spaces but bound to none has its bare name, under which nothing is ever
    /// stored: code that forgets the space finds no entries rather than everyone's.
    pub fn key(&self) -> &str {
        self.place.as_ref().map_or(&self.name, |p| &p.key)
    }

    /// Whether the model has page types.
    pub fn has_types(&self) -> bool {
        !self.types.is_empty()
    }

    pub fn page_type(&self, name: &str) -> Option<&PageType> {
        self.types.iter().find(|t| t.name == name)
    }

    /// The type a new page gets when none is given: `default_type`, else the first type.
    pub fn default_type(&self) -> Option<&str> {
        self.default_type
            .as_deref()
            .or_else(|| self.types.first().map(|t| t.name.as_str()))
    }

    /// A stored type as the model sees it now: the type itself if the model still has it, else
    /// the default type (a page saved before the model had types). `None` for models without types.
    pub fn type_or_default(&self, stored: Option<&str>) -> Option<String> {
        if !self.has_types() {
            return None;
        }
        stored
            .filter(|t| self.page_type(t).is_some())
            .or_else(|| self.default_type())
            .map(str::to_owned)
    }

    /// Whether a page of type `child` may sit under a page of type `parent` (`None`: the top level).
    pub fn may_place(&self, parent: Option<&str>, child: &str) -> bool {
        let allowed = match parent {
            None => self.root_types.as_ref(),
            Some(p) => self.page_type(p).and_then(|t| t.children.as_ref()),
        };
        allowed.is_none_or(|a| a.iter().any(|t| t == child))
    }

    /// The fields a page of type `ty` has: the shared ones and the type's own. All fields when
    /// the model has no types.
    pub fn fields_for(&self, ty: Option<&str>) -> Vec<&Field> {
        if !self.has_types() {
            return self.fields.iter().collect();
        }
        let own: Vec<&str> = ty
            .and_then(|t| self.page_type(t))
            .map(|t| t.fields.iter().map(String::as_str).collect())
            .unwrap_or_default();
        self.fields
            .iter()
            .filter(|f| !self.types.iter().any(|t| t.fields.contains(&f.name)) || own.contains(&f.name.as_str()))
            .collect()
    }

    /// Removes the fields a page of type `ty` does not have (after a type change).
    pub fn drop_foreign_fields(&self, ty: Option<&str>, data: &mut Map<String, Value>) {
        if !self.has_types() {
            return;
        }
        let keep: Vec<String> = self.fields_for(ty).iter().map(|f| f.name.clone()).collect();
        data.retain(|k, _| keep.contains(k));
    }

    /// Validates data as a page of type `ty` (the whole model's schema when it has no types).
    pub fn validate_typed(&self, ty: Option<&str>, data: &Value, prefix: &str) -> Vec<FieldError> {
        if !self.has_types() {
            return self.validate(data, prefix);
        }
        match ty.and_then(|t| self.page_type(t)) {
            Some(t) => t.validator.errors(data, prefix),
            None => vec![
                FieldError::new(
                    "/type",
                    format!(
                        "choose a type: {}",
                        self.types
                            .iter()
                            .map(|t| t.name.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                )
                .with_code("enum"),
            ],
        }
    }

    pub fn field(&self, name: &str) -> Option<&Field> {
        self.fields.iter().find(|f| f.name == name)
    }

    pub fn is_tree(&self) -> bool {
        self.kind == ModelKind::Tree
    }

    pub fn is_singleton(&self) -> bool {
        self.kind == ModelKind::Singleton
    }

    /// Fields of a localized model that every language shares (`x-cms-localized: false`): a
    /// save of one variant writes them to all of them.
    pub fn shared_fields(&self) -> Vec<&str> {
        if !self.localized {
            return Vec::new();
        }
        self.fields
            .iter()
            .filter(|f| f.schema.get("x-cms-localized") == Some(&Value::Bool(false)))
            .map(|f| f.name.as_str())
            .collect()
    }

    /// Fields that lists have an index for (`x-cms-index: true`).
    pub fn indexed_fields(&self) -> impl Iterator<Item = &Field> {
        self.fields
            .iter()
            .filter(|f| f.schema.get("x-cms-index") == Some(&Value::Bool(true)))
    }

    /// Validates entry data, with error paths prefixed by `prefix` (e.g. `/data`).
    pub fn validate(&self, data: &Value, prefix: &str) -> Vec<FieldError> {
        self.validator.errors(data, prefix)
    }

    pub fn is_valid(&self, data: &Value) -> bool {
        self.validator.is_valid(data)
    }

    /// The model's name in PascalCase, used for OpenAPI component names.
    pub fn type_name(&self) -> String {
        pascal_case(&self.name)
    }

    /// Relation targets in fields of blocks: `(blocks field, kind, field, target)`.
    pub fn block_relation_targets(&self) -> Vec<(&str, &str, &str, &str)> {
        let mut out = Vec::new();
        for f in self.blocks_fields() {
            for k in crate::blocks::kinds(&f.schema).unwrap_or_default() {
                for (sub, s) in k.fields() {
                    for s in [Some(s), s.get("items")].into_iter().flatten() {
                        if let Some(t) = s.get("x-cms-relation").and_then(Value::as_str) {
                            out.push((f.name.as_str(), k.name, sub, t));
                        }
                    }
                }
            }
        }
        out
    }

    /// Relation targets named by `x-cms-relation`, on a field or on its items.
    pub fn relation_targets(&self) -> Vec<(&str, &str)> {
        let mut out = Vec::new();
        for f in &self.fields {
            for s in [Some(&f.schema), f.schema.get("items")].into_iter().flatten() {
                if let Some(t) = s.get("x-cms-relation").and_then(Value::as_str) {
                    out.push((f.name.as_str(), t));
                }
            }
        }
        out
    }

    /// Every value in the data with the schema it has there: each top-level field's value, and
    /// for blocks fields also the value of each field of each item, in data order.
    pub fn field_values<'a>(&'a self, data: &'a Map<String, Value>) -> Vec<FieldValue<'a>> {
        let mut out = Vec::new();
        for f in &self.fields {
            let Some(value) = data.get(&f.name) else { continue };
            out.push(FieldValue {
                field: &f.name,
                pointer: format!("/{}", f.name),
                schema: &f.schema,
                value,
                in_block: false,
            });
            if crate::blocks::is_blocks(&f.schema)
                && let Some(items) = value.as_array()
            {
                for (i, item) in items.iter().enumerate() {
                    let Some(kind) = crate::blocks::kind_of(&f.schema, item) else {
                        continue;
                    };
                    for (sub, schema) in kind.fields() {
                        if let Some(value) = item.get(sub) {
                            out.push(FieldValue {
                                field: &f.name,
                                pointer: format!("/{}/{i}/{sub}", f.name),
                                schema,
                                value,
                                in_block: true,
                            });
                        }
                    }
                }
            }
        }
        out
    }

    /// The Markdown strings of the data: top-level Markdown fields and those of block items.
    pub fn markdown_values<'a>(&'a self, data: &'a Map<String, Value>) -> Vec<FieldValue<'a>> {
        self.field_values(data)
            .into_iter()
            .filter(|v| is_markdown(v.schema) && v.value.is_string())
            .collect()
    }

    /// Whether entries can hold Markdown: a Markdown field, or one in a kind of block.
    pub fn has_markdown(&self) -> bool {
        !self.markdown_fields().is_empty() || !self.block_markdown_fields().is_empty()
    }

    /// The blocks fields (`x-cms-widget: blocks`).
    pub fn blocks_fields(&self) -> Vec<&Field> {
        self.fields
            .iter()
            .filter(|f| crate::blocks::is_blocks(&f.schema))
            .collect()
    }

    /// Markdown fields inside blocks: `(blocks field, kind, field)`.
    pub fn block_markdown_fields(&self) -> Vec<(&str, &str, &str)> {
        let mut out = Vec::new();
        for f in self.blocks_fields() {
            for k in crate::blocks::kinds(&f.schema).unwrap_or_default() {
                for (sub, s) in k.fields() {
                    if is_markdown(s) {
                        out.push((f.name.as_str(), k.name, sub));
                    }
                }
            }
        }
        out
    }

    /// Markdown fields (`x-cms-widget: markdown`): their `entry:` links are tracked, and the
    /// public API serves them with links rewritten and, on request, as parsed trees.
    pub fn markdown_fields(&self) -> Vec<&str> {
        self.fields
            .iter()
            .filter(|f| f.schema.get("x-cms-widget").and_then(Value::as_str) == Some("markdown"))
            .map(|f| f.name.as_str())
            .collect()
    }

    /// Fields in the search index besides the title: `(field, weight, is_markdown)`.
    pub fn search_fields(&self) -> Vec<(&str, u32, bool)> {
        self.fields
            .iter()
            .filter(|f| Some(&f.name) != self.title_field.as_ref())
            .filter_map(|f| {
                let w = crate::search::field_weight(&f.schema)?;
                let md = f.schema.get("x-cms-widget").and_then(Value::as_str) == Some("markdown");
                Some((f.name.as_str(), w, md))
            })
            .collect()
    }

    /// The site URL of an entry (`x-cms-url`, e.g. `/wiki/{path}` or `/{locale}/wiki/{path}`),
    /// with `{id}`, `{slug}`, `{path}`, `{locale}` and `{space}` filled in.
    pub fn entry_url(&self, id: &str, slug: Option<&str>, path: Option<&str>, locale: &str) -> Option<String> {
        let pattern = self.schema.get("x-cms-url").and_then(Value::as_str)?;
        Some(self.fill_space(fill_url(pattern, id, slug, path, locale)))
    }

    /// The address at which everyone can read an entry of a space once it was made public
    /// (`x-cms-share-url`, e.g. `/s/{id}`), with `{id}`, `{slug}` and `{locale}` filled in.
    pub fn share_url(&self, id: &str, slug: Option<&str>, locale: &str) -> Option<String> {
        let pattern = self.schema.get("x-cms-share-url").and_then(Value::as_str)?;
        Some(fill_url(pattern, id, slug, None, locale))
    }

    fn fill_space(&self, url: String) -> String {
        match self.space() {
            Some(space) => url.replace("{space}", space),
            None => url,
        }
    }

    /// Whether the model has a preview page (`x-cms-preview-url`).
    pub fn has_preview(&self) -> bool {
        self.schema.get("x-cms-preview-url").is_some_and(Value::is_string)
    }

    /// The page that previews a draft (`x-cms-preview-url`, e.g.
    /// `https://site.example/{path}?preview={token}`), with `{id}`, `{slug}`, `{path}`, `{locale}`
    /// and `{token}` filled in; without `{token}` in the pattern, `preview=<token>` is added to the
    /// query.
    pub fn preview_url(
        &self,
        id: &str,
        slug: Option<&str>,
        path: Option<&str>,
        locale: &str,
        token: &str,
    ) -> Option<String> {
        let pattern = self.schema.get("x-cms-preview-url").and_then(Value::as_str)?;
        let url = fill_url(pattern, id, slug, path, locale);
        Some(if url.contains("{token}") {
            url.replace("{token}", token)
        } else {
            let (base, fragment) = url.split_once('#').map_or((url.as_str(), None), |(b, f)| (b, Some(f)));
            let sep = if base.contains('?') { '&' } else { '?' };
            let mut out = format!("{base}{sep}preview={token}");
            if let Some(f) = fragment {
                out.push('#');
                out.push_str(f);
            }
            out
        })
    }

    /// Where links to a missing or unpublished entry point (`x-cms-missing-url`), with `{id}`
    /// and `{locale}` (the linking page's language).
    pub fn missing_url(&self, id: &str, locale: &str) -> Option<String> {
        let pattern = self.schema.get("x-cms-missing-url").and_then(Value::as_str)?;
        Some(self.fill_space(fill_url(pattern, id, None, None, locale)))
    }

    /// [`Model::missing_url`] for a visitor, who must not learn the id of the space: `None` when the
    /// pattern has it.
    pub fn missing_url_for_visitors(&self, id: &str, locale: &str) -> Option<String> {
        let pattern = self.schema.get("x-cms-missing-url").and_then(Value::as_str)?;
        (!pattern.contains("{space}")).then(|| fill_url(pattern, id, None, None, locale))
    }

    /// Revisions kept per entry: `x-cms-revisions: all` keeps every one (`Some(None)`), a
    /// number keeps that many; `None` uses the CMS default.
    pub fn revisions_kept(&self) -> Option<Option<u32>> {
        match self.schema.get("x-cms-revisions")? {
            Value::String(s) if s == "all" => Some(None),
            Value::Number(n) => n.as_u64().map(|n| Some(n.clamp(1, u32::MAX as u64) as u32)),
            _ => None,
        }
    }

    /// What `x-cms-comments` says about comments on entries; `None` when there are none.
    pub fn comments(&self) -> Option<CommentRules> {
        CommentRules::read(self.schema.get("x-cms-comments")).unwrap_or_default()
    }

    /// Media fields: the field, the types it accepts (`x-cms-media`, e.g. `image/*`) and whether it
    /// holds several (an array whose items carry `x-cms-media`).
    pub fn media_fields(&self) -> Vec<(&str, &str, bool)> {
        let mut out = Vec::new();
        for f in &self.fields {
            if let Some(t) = f.schema.get("x-cms-media").and_then(Value::as_str) {
                out.push((f.name.as_str(), t, false));
            } else if let Some(t) = f
                .schema
                .get("items")
                .and_then(|i| i.get("x-cms-media"))
                .and_then(Value::as_str)
            {
                out.push((f.name.as_str(), t, true));
            }
        }
        out
    }

    /// The default list sort, from `x-cms-list.sort`, else `-updated_at`.
    pub fn default_admin_sort(&self) -> String {
        self.schema
            .get("x-cms-list")
            .and_then(|l| l.get("sort"))
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| "-updated_at".into())
    }

    /// Every value `sort` accepts for this model, ascending and descending.
    pub fn sort_keys(&self) -> Vec<String> {
        let mut keys: Vec<String> = SYSTEM_SORT_KEYS.iter().map(|s| s.to_string()).collect();
        if self.is_tree() {
            keys.extend(TREE_SORT_KEYS.iter().map(|s| s.to_string()));
        }
        for f in &self.fields {
            if f.sortable() && !keys.contains(&f.name) {
                keys.push(f.name.clone());
            }
        }
        keys.iter().flat_map(|k| [k.clone(), format!("-{k}")]).collect()
    }
}

/// Whether an index of the field would serve its lists.
fn check_index(kind: ModelKind, name: &str, schema: &Value) -> Result<(), String> {
    if kind == ModelKind::Singleton {
        return Err("`x-cms-index` is for collections and trees; a singleton has no lists".into());
    }
    if !FieldKind::of(schema).is_scalar() {
        return Err("`x-cms-index` is for texts, dates, numbers and yes/no fields".into());
    }
    if SYSTEM_SORT_KEYS.contains(&name) || TREE_SORT_KEYS.contains(&name) {
        return Err(format!(
            "`x-cms-index` would not help: `sort={name}` goes by what the CMS keeps for each entry, not by the field"
        ));
    }
    Ok(())
}

fn default_widget(f: &Map<String, Value>) -> Option<&'static str> {
    if f.contains_key("x-cms-relation") {
        return Some("relation");
    }
    if f.contains_key("x-cms-media") {
        return Some("media");
    }
    if f.contains_key("enum") {
        return Some("select");
    }
    match f.get("type").and_then(Value::as_str)? {
        "string" => Some(match f.get("format").and_then(Value::as_str) {
            Some("date") => "date",
            Some("date-time") => "datetime",
            _ => "text",
        }),
        "number" | "integer" => Some("number"),
        "boolean" => Some("toggle"),
        "array" => {
            let items = f.get("items")?;
            if items.get("x-cms-relation").is_some() {
                Some("relation")
            } else if items.get("x-cms-media").is_some() {
                Some("media")
            } else if items.get("enum").is_some() {
                Some("select")
            } else if items.get("type").and_then(Value::as_str) == Some("string") {
                Some("tags")
            } else {
                None
            }
        }
        _ => None,
    }
}

fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some('a'..='z'))
        && name.len() <= 63
        && chars.all(|c| matches!(c, 'a'..='z' | '0'..='9' | '_' | '-'))
}

fn valid_field_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some('a'..='z' | '_'))
        && name.len() <= 63
        && chars.all(|c| matches!(c, 'a'..='z' | '0'..='9' | '_'))
}

impl PageType {
    /// The type's name in PascalCase, for generated type names.
    pub fn type_name(&self) -> String {
        pascal_case(&self.name)
    }
}

/// `content_blocks` → `ContentBlocks`, for generated type names.
pub fn pascal_case(name: &str) -> String {
    name.split(['_', '-'])
        .filter(|p| !p.is_empty())
        .map(|p| {
            let mut c = p.chars();
            match c.next() {
                Some(f) => f.to_ascii_uppercase().to_string() + c.as_str(),
                None => String::new(),
            }
        })
        .collect()
}

fn fill_url(pattern: &str, id: &str, slug: Option<&str>, path: Option<&str>, locale: &str) -> String {
    let mut url = pattern
        .replace("{id}", id)
        .replace("{slug}", slug.unwrap_or(id))
        .replace("{path}", path.or(slug).unwrap_or(id));
    if url.contains("{locale}") {
        url = url.replace("{locale}", locale);
        // An entry without a language leaves no empty segment behind.
        while url.contains("//") && !url.contains("://") {
            url = url.replace("//", "/");
        }
    }
    url
}

/// The set of models a CMS serves, with a revision hash over all of them.
#[derive(Debug, Clone)]
pub struct Models {
    models: Vec<Arc<Model>>,
    revision: String,
}

impl Models {
    /// Checks a set of models together (unique names, relation targets) and hashes them.
    pub fn new(mut models: Vec<Model>) -> Result<Models, ModelError> {
        models.sort_by(|a, b| a.name.cmp(&b.name));
        for pair in models.windows(2) {
            if pair[0].name == pair[1].name {
                return Err(ModelError::Invalid {
                    model: pair[0].name.clone(),
                    message: "defined more than once".into(),
                });
            }
        }
        for m in &models {
            let in_blocks = m
                .block_relation_targets()
                .into_iter()
                .map(|(f, k, sub, t)| (format!("{f}` (block `{k}`, field `{sub}"), t));
            let targets: Vec<(String, &str)> = m
                .relation_targets()
                .into_iter()
                .map(|(f, t)| (f.to_owned(), t))
                .chain(in_blocks)
                .collect();
            for (field, target) in targets {
                match models.iter().find(|x| x.name == target) {
                    None => {
                        return Err(ModelError::Invalid {
                            model: m.name.clone(),
                            message: format!("field `{field}` relates to `{target}`, which is not a model"),
                        });
                    }
                    Some(t) if t.is_singleton() => {
                        return Err(ModelError::Invalid {
                            model: m.name.clone(),
                            message: format!(
                                "field `{field}` relates to the singleton `{target}`; relations point to collections"
                            ),
                        });
                    }
                    Some(t) if t.is_scoped() && !m.is_scoped() => {
                        return Err(ModelError::Invalid {
                            model: m.name.clone(),
                            message: format!(
                                "field `{field}` relates to `{target}`, whose entries are kept in spaces that not everyone can see"
                            ),
                        });
                    }
                    Some(t) if t.personal && m.spaces => {
                        return Err(ModelError::Invalid {
                            model: m.name.clone(),
                            message: format!(
                                "field `{field}` relates to the personal model `{target}`, which shared spaces do not have"
                            ),
                        });
                    }
                    _ => {}
                }
            }
        }
        let mut hasher = Sha256::new();
        for m in &models {
            hasher.update(m.name.as_bytes());
            hasher.update([0]);
            hasher.update(serde_json::to_vec(&m.schema).expect("schema serializes"));
            hasher.update([0]);
        }
        let digest = hasher.finalize();
        let revision = digest.iter().take(8).map(|b| format!("{b:02x}")).collect();
        Ok(Models {
            models: models.into_iter().map(Arc::new).collect(),
            revision,
        })
    }

    /// Loads every `*.yaml`, `*.yml` and `*.schema.json` file in `dir` (not recursive).
    pub fn load_dir(dir: &Path) -> Result<Models, ModelError> {
        let models = Self::read_dir(dir)?;
        if models.is_empty() {
            return Err(ModelError::File {
                path: dir.display().to_string(),
                message: "no model files (*.yaml, *.yml, *.schema.json) found".into(),
            });
        }
        Models::new(models)
    }

    /// Reads every model file in a directory, without checking them together. An empty
    /// directory gives an empty list.
    pub fn read_dir(dir: &Path) -> Result<Vec<Model>, ModelError> {
        let io = |source| ModelError::Io {
            path: dir.display().to_string(),
            source,
        };
        let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)
            .map_err(io)?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.is_file())
            .collect();
        paths.sort();
        let mut models = Vec::new();
        for path in paths {
            let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_owned();
            let file_err = |message: String| ModelError::File {
                path: path.display().to_string(),
                message,
            };
            let (stem, is_json) = if let Some(s) = file_name.strip_suffix(".schema.json") {
                (s.to_owned(), true)
            } else if let Some(s) = file_name
                .strip_suffix(".yaml")
                .or_else(|| file_name.strip_suffix(".yml"))
            {
                (s.to_owned(), false)
            } else {
                continue;
            };
            let text = std::fs::read_to_string(&path).map_err(|e| file_err(e.to_string()))?;
            let mut model = if is_json {
                let value: Value = serde_json::from_str(&text).map_err(|e| file_err(format!("invalid JSON: {e}")))?;
                Model::from_schema(&stem, value)
            } else {
                Model::from_yaml(&stem, &text)
            }
            .map_err(|e| file_err(e.to_string()))?;
            model.source = Some(path.clone());
            models.push(model);
        }
        Ok(models)
    }

    pub fn get(&self, name: &str) -> Option<&Arc<Model>> {
        self.models.iter().find(|m| m.name == name)
    }

    pub fn iter(&self) -> impl Iterator<Item = &Arc<Model>> {
        self.models.iter()
    }

    pub fn len(&self) -> usize {
        self.models.len()
    }

    pub fn is_empty(&self) -> bool {
        self.models.is_empty()
    }

    /// A short hash over every compiled model; changes whenever any model changes.
    pub fn revision(&self) -> &str {
        &self.revision
    }
}

/// Whether `name` is a shared field: in `required` at the top, or owned by no type yet.
fn shared_field(required: &[Value], name: &str, types: &Map<String, Value>) -> bool {
    required.iter().any(|r| r == name)
        || !types
            .values()
            .any(|t| t["fields"].as_array().is_some_and(|f| f.iter().any(|x| x == name)))
}

type CompiledTypes = (Vec<PageType>, Option<Vec<String>>, Option<String>);

/// Reads `x-cms-types`, `x-cms-root-types` and `x-cms-default-type` and compiles a schema per type.
fn compile_types(schema: &Map<String, Value>, kind: ModelKind, fields: &[Field]) -> Result<CompiledTypes, String> {
    let names = |v: &Value, what: &str| -> Result<Vec<String>, String> {
        v.as_array()
            .and_then(|a| {
                a.iter()
                    .map(|x| x.as_str().map(str::to_owned))
                    .collect::<Option<Vec<_>>>()
            })
            .ok_or_else(|| format!("{what} must be a list of type names"))
    };
    let Some(types_v) = schema.get("x-cms-types") else {
        if schema.contains_key("x-cms-root-types") || schema.contains_key("x-cms-default-type") {
            return Err("`root_types` and `default_type` need `types`".into());
        }
        return Ok((vec![], None, None));
    };
    if kind != ModelKind::Tree {
        return Err("page types (`types`) are for tree models only".into());
    }
    let Value::Object(types_v) = types_v else {
        return Err("`x-cms-types` must be a mapping".into());
    };
    if types_v.is_empty() {
        return Err("`types` needs at least one type".into());
    }
    let known: Vec<&String> = types_v.keys().collect();
    let check_known = |list: &[String], what: &str| -> Result<(), String> {
        match list.iter().find(|t| !known.contains(t)) {
            Some(t) => Err(format!("{what} names `{t}`, which is not a type")),
            None => Ok(()),
        }
    };
    let owned: BTreeSet<String> = types_v
        .values()
        .filter_map(|t| t["fields"].as_array())
        .flatten()
        .filter_map(|f| f.as_str().map(str::to_owned))
        .collect();
    let top_required: Vec<Value> = schema
        .get("required")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut out = Vec::new();
    for (tname, t) in types_v {
        if !valid_field_name(tname) {
            return Err(format!("type `{tname}`: names use a-z, 0-9 and `_`"));
        }
        let own = names(&t["fields"], &format!("type `{tname}`: `fields`"))?;
        for f in &own {
            if !fields.iter().any(|x| &x.name == f) {
                return Err(format!(
                    "type `{tname}` names field `{f}`, which is not in `properties`"
                ));
            }
        }
        let children = match t.get("children") {
            None | Some(Value::Null) => None,
            Some(c) => {
                let c = names(c, &format!("type `{tname}`: `children`"))?;
                check_known(&c, &format!("type `{tname}`: `children`"))?;
                Some(c)
            }
        };
        let mut ts = schema.clone();
        ts.remove("x-cms-types");
        ts.remove("x-cms-root-types");
        ts.remove("x-cms-default-type");
        if let Some(Value::Object(props)) = ts.get_mut("properties") {
            props.retain(|k, _| !owned.contains(k) || own.contains(k));
        }
        let mut req = top_required.clone();
        req.extend(t.get("required").and_then(Value::as_array).cloned().unwrap_or_default());
        if req.is_empty() {
            ts.remove("required");
        } else {
            ts.insert("required".into(), Value::Array(req));
        }
        let label = t.get("label").and_then(Value::as_str).unwrap_or(tname).to_owned();
        ts.insert("title".into(), json!(label));
        let ts = Value::Object(ts);
        let validator = SchemaValidator::new(&crate::blocks::for_validation(&ts))
            .map(Arc::new)
            .map_err(|e| format!("type `{tname}`: invalid JSON Schema: {e}"))?;
        out.push(PageType {
            name: tname.clone(),
            label,
            fields: own,
            children,
            schema: ts,
            validator,
        });
    }
    let root_types = match schema.get("x-cms-root-types") {
        None | Some(Value::Null) => None,
        Some(r) => {
            let r = names(r, "`root_types`")?;
            check_known(&r, "`root_types`")?;
            Some(r)
        }
    };
    let default_type = match schema.get("x-cms-default-type") {
        None | Some(Value::Null) => None,
        Some(Value::String(d)) => {
            check_known(std::slice::from_ref(d), "`default_type`")?;
            Some(d.clone())
        }
        Some(_) => return Err("`default_type` must be a type name".into()),
    };
    Ok((out, root_types, default_type))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGES: &str = r#"
label: Pages
kind: tree
title_field: title
slug_field: slug
fields:
  title: { type: string, minLength: 1, required: true }
  slug: { type: string }
  body: { type: string, x-cms-widget: markdown }
  tags: { type: array, items: { type: string } }
  meta:
    type: object
    required: [a]
    properties: { a: { type: string } }
"#;

    #[test]
    fn preview_urls() {
        let with = |pattern: &str| {
            let yaml = format!("{PAGES}x-cms-preview-url: \"{pattern}\"\n");
            Model::from_yaml("pages", &yaml).unwrap()
        };
        let m = with("https://site.example/{path}?preview={token}");
        assert!(m.has_preview());
        assert_eq!(
            m.preview_url("E1", Some("b"), Some("a/b"), "", "T0K").unwrap(),
            "https://site.example/a/b?preview=T0K"
        );
        let m = with("https://site.example/{locale}/{slug}?x=1#top");
        assert_eq!(
            m.preview_url("E1", Some("b"), None, "de", "T0K").unwrap(),
            "https://site.example/de/b?x=1&preview=T0K#top"
        );
        assert!(!Model::from_yaml("pages", PAGES).unwrap().has_preview());
    }

    #[test]
    fn compiles_yaml() {
        let m = Model::from_yaml("pages", PAGES).unwrap();
        assert_eq!(m.kind, ModelKind::Tree);
        assert_eq!(m.schema["required"], json!(["title"]));
        assert_eq!(m.schema["additionalProperties"], json!(false));
        assert_eq!(m.schema["properties"]["slug"]["pattern"], json!(SLUG_PATTERN));
        assert_eq!(m.schema["properties"]["title"]["x-cms-widget"], json!("text"));
        assert_eq!(m.schema["properties"]["body"]["x-cms-widget"], json!("markdown"));
        assert_eq!(m.schema["properties"]["meta"]["required"], json!(["a"]));
        assert_eq!(
            m.field("tags").unwrap().kind,
            FieldKind::Array(Box::new(FieldKind::String))
        );
        assert_eq!(m.type_name(), "Pages");
        // Field order follows the file.
        let names: Vec<_> = m.fields.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["title", "slug", "body", "tags", "meta"]);
    }

    const TYPED: &str = r#"
kind: tree
title_field: title
slug_field: slug
fields:
  title: { type: string, required: true }
  slug: { type: string }
types:
  page: { label: Page, fields: { body: { type: string, x-cms-widget: markdown } } }
  runbook:
    label: Runbook
    fields: { owner: { type: string, required: true }, body: { type: string, x-cms-widget: markdown } }
    children: [runbook]
root_types: [page, runbook]
default_type: page
"#;

    #[test]
    fn page_types() {
        let m = Model::from_yaml("docs", TYPED).unwrap();
        assert!(m.has_types());
        assert_eq!(m.default_type(), Some("page"));
        let names = |ty: Option<&str>| m.fields_for(ty).iter().map(|f| f.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(Some("page")), ["title", "slug", "body"]);
        assert_eq!(names(Some("runbook")), ["title", "slug", "body", "owner"]);
        assert!(
            m.validate_typed(Some("page"), &json!({"title": "A", "body": "x"}), "/data")
                .is_empty()
        );
        let e = m.validate_typed(Some("page"), &json!({"title": "A", "owner": "x"}), "/data");
        assert!(!e.is_empty(), "owner is a runbook field");
        assert!(
            !m.validate_typed(Some("runbook"), &json!({"title": "A"}), "/data")
                .is_empty()
        );
        assert_eq!(m.validate_typed(Some("nope"), &json!({}), "/data")[0].path, "/type");
        assert!(m.may_place(None, "runbook"));
        assert!(m.may_place(Some("page"), "runbook"));
        assert!(!m.may_place(Some("runbook"), "page"));
        let mut d = json!({"title": "A", "owner": "x", "body": "b"})
            .as_object()
            .unwrap()
            .clone();
        m.drop_foreign_fields(Some("page"), &mut d);
        assert_eq!(Value::Object(d), json!({"title": "A", "body": "b"}));
        // The union schema still knows every field, for lists and search.
        assert!(m.field("owner").is_some());
        let bad = TYPED.replace("children: [runbook]", "children: [chapter]");
        assert!(Model::from_yaml("docs", &bad).is_err());
        let flat = TYPED.replace("kind: tree", "kind: collection");
        assert!(Model::from_yaml("docs", &flat).is_err());
    }

    #[test]
    fn validates_with_paths() {
        let m = Model::from_yaml("pages", PAGES).unwrap();
        assert!(m.validate(&json!({"title": "Hi"}), "/data").is_empty());
        let errs = m.validate(&json!({"title": "", "slug": "Not A Slug", "nope": 1}), "/data");
        let paths: Vec<_> = errs.iter().map(|e| e.path.as_str()).collect();
        assert!(paths.contains(&"/data/title"), "{errs:?}");
        assert!(paths.contains(&"/data/slug"), "{errs:?}");
        assert!(paths.contains(&"/data"), "{errs:?}"); // additional property
    }

    #[test]
    fn rejects_bad_models() {
        let bad = [
            (
                "tree without slug",
                "kind: tree\ntitle_field: t\nfields: { t: { type: string } }",
            ),
            ("missing title field", "fields: { t: { type: string } }"),
            ("title not a field", "title_field: x\nfields: { t: { type: string } }"),
            ("title not a string", "title_field: t\nfields: { t: { type: integer } }"),
            (
                "unknown key",
                "title_field: t\ncolour: red\nfields: { t: { type: string } }",
            ),
            (
                "bad kind",
                "kind: blob\ntitle_field: t\nfields: { t: { type: string } }",
            ),
            ("bad field name", "title_field: T\nfields: { T: { type: string } }"),
        ];
        for (what, yaml) in bad {
            assert!(Model::from_yaml("x", yaml).is_err(), "{what} should fail");
        }
        assert!(Model::from_yaml("events", "title_field: t\nfields: { t: { type: string } }").is_err());
    }

    #[test]
    fn spaces() {
        let m = |extra: &str| {
            Model::from_yaml(
                "wiki",
                &format!(
                    "kind: tree\ntitle_field: t\nslug_field: s\nfields: {{ t: {{ type: string }}, s: {{ type: string }} }}\n{extra}"
                ),
            )
        };
        let wiki = m("spaces: true\nx-cms-url: '/w/{space}/{path}'").unwrap();
        assert!(wiki.is_scoped() && !wiki.public && !wiki.personal);
        assert_eq!(wiki.key(), "wiki");
        let team = wiki.in_space("secret", "01A");
        assert_eq!((team.key(), team.space()), ("wiki~secret", Some("01A")));
        assert_eq!(team.entry_url("1", None, Some("a/b"), ""), Some("/w/01A/a/b".into()));
        let own = m("personal: true").unwrap();
        assert!(own.beside(&team).is_none(), "shared spaces have no personal models");
        assert_eq!(own.beside(&wiki.in_home_of("ann")).unwrap().key(), "wiki~ann");
        assert!(wiki.beside(&wiki).is_none());
        for bad in [
            "spaces: true\npersonal: true",
            "spaces: true\npublic: true",
            "spaces: 1",
            "spaces: true\nx-cms-url: '/w/{path}'",
        ] {
            assert!(m(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn templates_are_below_a_page_of_a_tree() {
        let m = |extra: &str| {
            Model::from_yaml(
                "wiki",
                &format!(
                    "title_field: t\nslug_field: s\nfields: {{ t: {{ type: string }}, s: {{ type: string }} }}\n{extra}"
                ),
            )
        };
        assert!(m("kind: tree\nx-cms-templates: /team/templates").is_ok());
        for bad in [
            "x-cms-templates: /templates",
            "kind: tree\nx-cms-templates: true",
            "kind: tree\nx-cms-templates: /",
        ] {
            assert!(m(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn an_index_is_for_fields_that_lists_sort_and_compare() {
        let m = |field: &str, extra: &str| {
            Model::from_yaml(
                "shows",
                &format!("title_field: t\nfields: {{ t: {{ type: string }}, {field} }}\n{extra}"),
            )
        };
        for ok in [
            "at: { type: string, format: date-time, x-cms-index: true }",
            "price: { type: number, x-cms-index: true }",
            "sold_out: { type: boolean, x-cms-index: true }",
            "state: { enum: [a, b], x-cms-index: true }",
        ] {
            assert_eq!(m(ok, "").unwrap().indexed_fields().count(), 1, "{ok}");
        }
        let off = m("tags: { type: array, x-cms-index: false }", "").unwrap();
        assert_eq!(off.indexed_fields().count(), 0);
        for bad in [
            "at: { type: string, x-cms-index: yes please }",
            "tags: { type: array, items: { type: string }, x-cms-index: true }",
            "place: { type: object, x-cms-index: true }",
            "slug: { type: string, x-cms-index: true }",
            "position: { type: integer, x-cms-index: true }",
        ] {
            let e = m(bad, "").unwrap_err().to_string();
            assert!(e.contains("field `") && e.contains("x-cms-index"), "{bad}: {e}");
        }
        assert!(m("n: { type: integer, x-cms-index: true }", "kind: singleton").is_err());
    }

    #[test]
    fn checks_relations_across_models() {
        let a = Model::from_yaml(
            "a",
            "title_field: t\nfields: { t: { type: string }, b: { type: string, x-cms-relation: nope } }",
        )
        .unwrap();
        assert!(Models::new(vec![a]).is_err());
    }

    #[test]
    fn revision_changes_with_models() {
        let one = Models::new(vec![Model::from_yaml("pages", PAGES).unwrap()]).unwrap();
        let two = Models::new(vec![
            Model::from_yaml("pages", &PAGES.replace("Pages", "Wiki")).unwrap(),
        ])
        .unwrap();
        assert_ne!(one.revision(), two.revision());
        assert_eq!(one.revision().len(), 16);
    }

    #[test]
    fn loads_repo_models() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../models");
        let models = Models::load_dir(&dir).unwrap();
        assert!(models.get("pages").unwrap().is_tree());
        assert!(models.get("settings").unwrap().is_singleton());
    }

    #[test]
    fn loads_schema_json() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("notes.schema.json"),
            r#"{"type":"object","title":"Notes","x-cms-title-field":"t","properties":{"t":{"type":"string"}}}"#,
        )
        .unwrap();
        let models = Models::load_dir(dir.path()).unwrap();
        let notes = models.get("notes").unwrap();
        assert_eq!(notes.label, "Notes");
        assert_eq!(notes.kind, ModelKind::Collection);
    }
}
