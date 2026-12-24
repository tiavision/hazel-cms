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
#[derive(Debug)]
pub struct Model {
    pub name: String,
    pub label: String,
    pub kind: ModelKind,
    pub title_field: Option<String>,
    pub slug_field: Option<String>,
    /// Whether the public API serves this model (`x-cms-public`, default true).
    pub public: bool,
    pub fields: Vec<Field>,
    /// The compiled JSON Schema of the entry data.
    pub schema: Value,
    /// Where the model came from, for error messages.
    pub source: Option<PathBuf>,
    validator: SchemaValidator,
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
            properties.insert(fname, Value::Object(fschema));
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
        let public = match schema.get("x-cms-public") {
            None => true,
            Some(Value::Bool(b)) => *b,
            Some(_) => return Err(err("`x-cms-public` must be true or false".into())),
        };
        match schema.get("x-cms-revisions") {
            None => {}
            Some(Value::String(s)) if s == "all" => {}
            Some(Value::Number(n)) if n.as_u64().is_some_and(|n| n > 0) => {}
            Some(_) => return Err(err("`x-cms-revisions` must be `all` or a number of revisions".into())),
        }
        for key in ["x-cms-url", "x-cms-missing-url"] {
            if let Some(v) = schema.get(key)
                && !v.is_string()
            {
                return Err(err(format!("`{key}` must be a URL pattern such as `/wiki/{{path}}`")));
            }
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
            if !f.contains_key("x-cms-widget")
                && let Some(w) = default_widget(f)
            {
                f.insert("x-cms-widget".into(), json!(w));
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

        let schema = Value::Object(schema);
        let validator = SchemaValidator::new(&schema).map_err(|e| err(format!("invalid JSON Schema: {e}")))?;
        Ok(Model {
            name: name.to_owned(),
            label,
            kind,
            title_field,
            slug_field,
            public,
            fields,
            schema,
            source: None,
            validator,
        })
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

    /// The site URL of an entry (`x-cms-url`, e.g. `/wiki/{path}`), with `{id}`, `{slug}`
    /// and `{path}` filled in.
    pub fn entry_url(&self, id: &str, slug: Option<&str>, path: Option<&str>) -> Option<String> {
        let pattern = self.schema.get("x-cms-url").and_then(Value::as_str)?;
        Some(fill_url(pattern, id, slug, path))
    }

    /// Where links to a missing or unpublished entry point (`x-cms-missing-url`), with `{id}`.
    pub fn missing_url(&self, id: &str) -> Option<String> {
        let pattern = self.schema.get("x-cms-missing-url").and_then(Value::as_str)?;
        Some(fill_url(pattern, id, None, None))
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

fn pascal_case(name: &str) -> String {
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

fn fill_url(pattern: &str, id: &str, slug: Option<&str>, path: Option<&str>) -> String {
    pattern
        .replace("{id}", id)
        .replace("{slug}", slug.unwrap_or(id))
        .replace("{path}", path.or(slug).unwrap_or(id))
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
            for (field, target) in m.relation_targets() {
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
        if models.is_empty() {
            return Err(ModelError::File {
                path: dir.display().to_string(),
                message: "no model files (*.yaml, *.yml, *.schema.json) found".into(),
            });
        }
        Models::new(models)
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
