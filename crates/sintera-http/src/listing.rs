//! List query parameters: `limit`, `cursor`, `sort`, `fields`, `filter[field]`, `status`, `q`.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};
use sintera_core::{EntryStatus, FieldKind, Model};
use sintera_store::{Filter, ListQuery, Position, SYSTEM_COLUMNS, Search, Sort, SortKey, Source};

use crate::error::ApiError;

pub const DEFAULT_LIMIT: u32 = 20;
pub const MAX_LIMIT: u32 = 100;

pub struct ParsedList {
    pub query: ListQuery,
    /// The `locale` asked for, checked by [`ParsedList::resolve_locale`].
    pub locale: Option<String>,
    /// `fallback=true`: entries missing in `locale` in the default language.
    pub fallback: bool,
    pub fields: Option<Vec<String>>,
    pub sort: String,
}

/// Parses a list request. `admin` enables the `status` parameter and draft data.
/// `type=a,b`: pages of those types. Pages stored without a known type count as the default type.
fn type_filter(model: &Model, v: &str) -> Result<sintera_store::TypeFilter, ApiError> {
    let types: Vec<String> = v.split(',').map(str::to_owned).collect();
    if let Some(t) = types.iter().find(|t| model.page_type(t).is_none()) {
        return Err(ApiError::bad_request(format!(
            "`type`: `{t}` is not a type of {}; use one of: {}",
            model.name,
            model
                .types
                .iter()
                .map(|t| t.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )));
    }
    Ok(sintera_store::TypeFilter {
        with_untyped: model.default_type().is_some_and(|d| types.iter().any(|t| t == d)),
        known: model.types.iter().map(|t| t.name.clone()).collect(),
        types,
    })
}

pub fn parse(model: &Model, raw: Option<&str>, admin: bool) -> Result<ParsedList, ApiError> {
    let pairs: Vec<(String, String)> =
        serde_urlencoded::from_str(raw.unwrap_or("")).map_err(|_| ApiError::bad_request("malformed query string"))?;
    let mut limit = DEFAULT_LIMIT;
    let mut cursor = None;
    let mut sort = None;
    let mut fields = None;
    let mut status = None;
    let mut scheduled = false;
    let mut filters = Vec::new();
    let mut search = None;
    let mut links = None;
    let mut page_types = None;
    let mut locale = None;
    let mut fallback = false;
    for (k, v) in pairs {
        match k.as_str() {
            "limit" => {
                limit = v
                    .parse::<u32>()
                    .ok()
                    .filter(|n| (1..=MAX_LIMIT).contains(n))
                    .ok_or_else(|| {
                        ApiError::bad_request(format!("`limit` must be a whole number from 1 to {MAX_LIMIT}"))
                    })?;
            }
            "cursor" if !v.is_empty() => cursor = Some(v),
            "cursor" => {}
            "sort" => sort = Some(v),
            "fields" => {
                let list: Vec<String> = v.split(',').map(str::to_owned).collect();
                for f in &list {
                    if model.field(f).is_none() {
                        return Err(ApiError::bad_request(format!(
                            "`fields`: `{f}` is not a field of {}",
                            model.name
                        )));
                    }
                }
                fields = Some(list);
            }
            "q" if admin && !v.trim().is_empty() => {
                let field = model
                    .title_field
                    .clone()
                    .ok_or_else(|| ApiError::bad_request(format!("{} has no title field to search", model.name)))?;
                search = Some(Search {
                    field,
                    text: v.trim().to_owned(),
                });
            }
            "q" if admin => {}
            "links" if admin => {
                links = match v.as_str() {
                    "broken" => Some(sintera_store::LinkFilter::Broken),
                    "orphans" => Some(sintera_store::LinkFilter::Orphans),
                    _ => return Err(ApiError::bad_request("`links` must be `broken` or `orphans`")),
                };
            }
            "locale" if model.localized => locale = Some(v),
            "fallback" if model.localized => {
                fallback = match v.as_str() {
                    "true" => true,
                    "false" => false,
                    _ => return Err(ApiError::bad_request("`fallback` is `true` or `false`")),
                };
            }
            "type" if model.has_types() => page_types = Some(type_filter(model, &v)?),
            "status" if admin => match v.as_str() {
                "draft" => status = Some(EntryStatus::Draft),
                "published" => status = Some(EntryStatus::Published),
                "scheduled" => scheduled = true,
                _ => {
                    return Err(ApiError::bad_request(
                        "`status` must be `draft`, `published` or `scheduled`",
                    ));
                }
            },
            _ => {
                if let Some(name) = k.strip_prefix("filter[").and_then(|r| r.strip_suffix(']')) {
                    filters.push(filter(model, name, &v)?);
                }
            }
        }
    }

    let default_sort = if admin {
        model.default_admin_sort()
    } else {
        "-published_at".to_owned()
    };
    let keys = model.sort_keys();
    let sort_str = match sort {
        Some(s) if keys.contains(&s) => s,
        Some(s) => {
            return Err(ApiError::bad_request(format!(
                "cannot sort by `{s}`; use one of: {}",
                keys.join(", ")
            )));
        }
        None if keys.contains(&default_sort) => default_sort,
        None => "-updated_at".to_owned(),
    };
    let (desc, key_name) = match sort_str.strip_prefix('-') {
        Some(k) => (true, k),
        None => (false, sort_str.as_str()),
    };
    let key = if SYSTEM_COLUMNS.contains(&key_name) {
        SortKey::Column(key_name.to_owned())
    } else {
        let f = model.field(key_name).expect("sort keys name fields");
        let missing = match f.kind {
            FieldKind::String => json!(""),
            _ => json!(0),
        };
        SortKey::Field {
            name: key_name.to_owned(),
            missing,
        }
    };
    let after = cursor.map(|c| decode_cursor(&c, &sort_str)).transpose()?;
    Ok(ParsedList {
        locale,
        fallback,
        query: ListQuery {
            locale: None,
            fallback: None,
            parent: None,
            links,
            page_types,
            collection: model.key().to_owned(),
            source: if admin { Source::Draft } else { Source::Published },
            status,
            scheduled,
            filters,
            search,
            sort: Sort { key, desc },
            limit,
            after,
        },
        fields,
        sort: sort_str,
    })
}

impl ParsedList {
    /// Checks the `locale` against the configured ones and limits the list to that language
    /// (the default when none was asked for).
    pub fn resolve_locale(&mut self, state: &crate::state::AppState, model: &Model) -> Result<String, ApiError> {
        let locale = state.locale_for(model, self.locale.as_deref())?;
        if self.fallback && !locale.is_empty() {
            self.query.fallback = Some(state.default_locale().to_owned());
        }
        self.query.locale = Some(locale.clone());
        Ok(locale)
    }
}

fn filter(model: &Model, name: &str, raw: &str) -> Result<Filter, ApiError> {
    let field = model
        .field(name)
        .filter(|f| f.filterable())
        .ok_or_else(|| ApiError::bad_request(format!("cannot filter by `{name}`")))?;
    let (kind, in_array) = match &field.kind {
        FieldKind::Array(k) => (k.as_ref(), true),
        k => (k, false),
    };
    let bad = || ApiError::bad_request(format!("`filter[{name}]`: `{raw}` is not a valid value"));
    let value = match kind {
        FieldKind::String => json!(raw),
        FieldKind::Integer => json!(raw.parse::<i64>().map_err(|_| bad())?),
        FieldKind::Number => {
            let n = raw.parse::<f64>().map_err(|_| bad())?;
            if !n.is_finite() {
                return Err(bad());
            }
            // Whole numbers compare as integers, as SQLite stores them.
            if n.fract() == 0.0 && n.abs() < 9e15 {
                json!(n as i64)
            } else {
                json!(n)
            }
        }
        FieldKind::Boolean => match raw {
            "true" => json!(true),
            "false" => json!(false),
            _ => return Err(bad()),
        },
        _ => return Err(bad()),
    };
    Ok(Filter {
        field: name.to_owned(),
        value,
        in_array,
    })
}

/// Cursors are opaque to clients: base64url of `[sort, value, id]`.
pub fn encode_cursor(sort: &str, pos: &Position) -> String {
    URL_SAFE_NO_PAD.encode(serde_json::to_vec(&json!([sort, pos.value, pos.id])).expect("serializes"))
}

fn decode_cursor(cursor: &str, sort: &str) -> Result<Position, ApiError> {
    let bad = || ApiError::bad_request("`cursor` is not valid; start again without it");
    let bytes = URL_SAFE_NO_PAD.decode(cursor).map_err(|_| bad())?;
    let v: Value = serde_json::from_slice(&bytes).map_err(|_| bad())?;
    match v.as_array().map(Vec::as_slice) {
        Some(
            [
                Value::String(s),
                value @ (Value::String(_) | Value::Number(_)),
                Value::String(id),
            ],
        ) => {
            if s != sort {
                return Err(ApiError::bad_request("`cursor` belongs to a different `sort`"));
            }
            Ok(Position {
                value: value.clone(),
                id: id.clone(),
            })
        }
        _ => Err(bad()),
    }
}
