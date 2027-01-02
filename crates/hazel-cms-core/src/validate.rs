use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One validation failure, located by a JSON Pointer into the request body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldError {
    pub path: String,
    pub message: String,
    /// What is wrong, for a program that says it in its own words: the schema's keyword (`maxLength`), or a
    /// word such as `taken`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// For a change to a content type: how many entries it concerns.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entries: Option<u64>,
}

impl FieldError {
    pub fn new(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            message: message.into(),
            code: None,
            entries: None,
        }
    }

    pub fn with_code(mut self, code: impl Into<String>) -> Self {
        self.code = Some(code.into());
        self
    }

    pub fn with_entries(mut self, entries: u64) -> Self {
        self.entries = Some(entries);
        self
    }
}

/// A compiled JSON Schema (draft 2020-12) with format checks on.
pub struct SchemaValidator {
    inner: jsonschema::Validator,
}

impl std::fmt::Debug for SchemaValidator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SchemaValidator")
    }
}

impl SchemaValidator {
    pub fn new(schema: &Value) -> Result<Self, String> {
        let inner = jsonschema::options()
            .with_draft(jsonschema::Draft::Draft202012)
            .should_validate_formats(true)
            .build(schema)
            .map_err(|e| e.to_string())?;
        Ok(Self { inner })
    }

    /// All errors, with each path prefixed by `prefix` (e.g. `/data`).
    pub fn errors(&self, instance: &Value, prefix: &str) -> Vec<FieldError> {
        let mut out: Vec<FieldError> = self
            .inner
            .iter_errors(instance)
            .map(|e| {
                let keyword = e.schema_path().to_string();
                let keyword = keyword.rsplit('/').next().unwrap_or_default().to_owned();
                FieldError::new(format!("{prefix}{}", e.instance_path()), e.to_string()).with_code(keyword)
            })
            .collect();
        out.sort_by(|a, b| a.path.cmp(&b.path));
        out.dedup();
        out
    }

    pub fn is_valid(&self, instance: &Value) -> bool {
        self.inner.is_valid(instance)
    }
}
