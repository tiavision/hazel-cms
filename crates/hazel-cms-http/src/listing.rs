//! List query parameters: `limit`, `cursor`, `sort`, `fields`, `filter[field]`,
//! `filter[field][after]`, `filter[field][before]`, `upcoming`, `past`, `status`, `q`.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hazel_cms_core::{EntryStatus, FieldKind, Model};
use hazel_cms_store::{
    Compare, CompareAs, CompareOp, Content, Filter, IndexedField, ListQuery, Position, SYSTEM_COLUMNS, Search, Sort,
    SortBy, SortKey, Source, Timeline,
};
use serde_json::{Value, json};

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
fn type_filter(model: &Model, v: &str) -> Result<hazel_cms_store::TypeFilter, ApiError> {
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
    Ok(hazel_cms_store::TypeFilter {
        with_untyped: model.default_type().is_some_and(|d| types.iter().any(|t| t == d)),
        known: model.types.iter().map(|t| t.name.clone()).collect(),
        types,
    })
}

/// Parses a list request. `zone` is the CMS's time zone: what `today` means.
pub fn parse(model: &Model, raw: Option<&str>, admin: bool, zone: &jiff::tz::TimeZone) -> Result<ParsedList, ApiError> {
    let clock = Clock::new(zone);
    let pairs: Vec<(String, String)> =
        serde_urlencoded::from_str(raw.unwrap_or("")).map_err(|_| ApiError::bad_request("malformed query string"))?;
    let mut limit = DEFAULT_LIMIT;
    let mut cursor = None;
    let mut sort = None;
    let mut fields = None;
    let mut md = false;
    let mut status = None;
    let mut scheduled = false;
    let mut filters = Vec::new();
    let mut compares = Vec::new();
    let mut timeline: Option<Timeline> = None;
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
            // (`ViewOptions` checks it.)
            "md" if !admin => md = true,
            "links" if admin => {
                links = match v.as_str() {
                    "broken" => Some(hazel_cms_store::LinkFilter::Broken),
                    "orphans" => Some(hazel_cms_store::LinkFilter::Orphans),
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
            "upcoming" | "past" => {
                if timeline.is_some() {
                    return Err(ApiError::bad_request("use one of `upcoming` and `past`, once"));
                }
                timeline = Some(parse_timeline(model, &k, &v, &clock)?);
            }
            _ => {
                if let Some(inner) = k.strip_prefix("filter[").and_then(|r| r.strip_suffix(']')) {
                    match inner.split_once("][") {
                        Some((name, op)) => compares.push(compare(model, name, op, &v, &clock)?),
                        None => filters.push(filter(model, inner, &v)?),
                    }
                }
            }
        }
    }

    let default_sort = if admin {
        model.default_admin_sort()
    } else {
        "-published_at".to_owned()
    };
    // Upcoming entries come soonest first, past ones latest first, unless asked otherwise.
    let default_sort = match &timeline {
        Some(t) if sort.is_none() => format!("{}{}", if t.past { "-" } else { "" }, t.start.field),
        _ => default_sort,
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
        let (missing, by) = sorted_by(f);
        SortKey::Field {
            name: key_name.to_owned(),
            missing,
            by,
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
            content: Content::Shown {
                fields: fields.clone(),
                md,
            },
            status,
            scheduled,
            filters,
            compares,
            timeline,
            search,
            sort: Sort { key, desc },
            limit,
            after,
        },
        fields,
        sort: sort_str,
    })
}

/// What a list sorts a field by, and where entries without a value go.
fn sorted_by(f: &hazel_cms_core::model::Field) -> (Value, SortBy) {
    match (&f.kind, ordered(f)) {
        (_, Some(Ordered::DateTime)) => (json!(""), SortBy::Instant),
        (_, Some(Ordered::Date)) => (json!(""), SortBy::Value),
        (FieldKind::String, _) => (json!(""), SortBy::Text),
        _ => (json!(0), SortBy::Value),
    }
}

/// Has the store index the fields with `x-cms-index`, and drop the indexes of others. Call it whenever the models
/// changed. It fails nothing: without an index, lists are only slower.
pub async fn index_fields(state: &crate::state::AppState) {
    let models = state
        .models()
        .iter()
        .map(|m| {
            let fields = m.indexed_fields().map(|f| {
                let (missing, by) = sorted_by(f);
                IndexedField {
                    name: f.name.clone(),
                    missing,
                    by,
                }
            });
            (m.name.clone(), fields.collect())
        })
        .collect();
    if let Err(e) = state.store().index_fields(&models).await {
        tracing::warn!(error = %e, "could not update the indexes of fields; lists work, but slower");
    }
}

impl ParsedList {
    /// Checks the `locale` against the configured ones and limits the list to that language
    /// (the default when none was asked for).
    pub fn resolve_locale(&mut self, state: &crate::state::AppState, model: &Model) -> Result<String, ApiError> {
        let locale = state.locale_for(model, self.locale.as_deref())?;
        if self.fallback && !locale.is_empty() {
            self.query.fallback = Some(state.default_locale());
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

/// What `now` and `today` mean for one request, in the CMS's time zone.
struct Clock {
    now: String,
    today: String,
    start_of_today: String,
    zone: jiff::tz::TimeZone,
}

impl Clock {
    fn new(zone: &jiff::tz::TimeZone) -> Self {
        let now = jiff::Timestamp::now().to_zoned_datetime(zone.clone());
        let start = now.start_of_day().map(|z| z.timestamp()).unwrap_or(now.timestamp());
        Self {
            now: instant(now.timestamp()),
            today: now.date().to_string(),
            start_of_today: instant(start),
            zone: zone.clone(),
        }
    }
}

/// A point in time as hazel-cms writes timestamps: `2026-01-22T09:00:00.000Z`.
fn instant(t: jiff::Timestamp) -> String {
    t.strftime("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

/// How a field can be compared with `after` and `before`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ordered {
    Number,
    Date,
    DateTime,
}

pub(crate) fn ordered(field: &hazel_cms_core::model::Field) -> Option<Ordered> {
    match field.kind {
        FieldKind::Number | FieldKind::Integer => Some(Ordered::Number),
        FieldKind::String => match field.schema.get("format").and_then(Value::as_str) {
            Some("date") => Some(Ordered::Date),
            Some("date-time") => Some(Ordered::DateTime),
            _ => None,
        },
        _ => None,
    }
}

/// `filter[name][after]` or `filter[name][before]`.
fn compare(model: &Model, name: &str, op: &str, raw: &str, clock: &Clock) -> Result<Compare, ApiError> {
    let op = match op {
        "after" => CompareOp::After,
        "before" => CompareOp::Before,
        _ => {
            return Err(ApiError::bad_request(format!(
                "`filter[{name}][{op}]`: use `[after]` or `[before]`"
            )));
        }
    };
    let field = model
        .field(name)
        .ok_or_else(|| ApiError::bad_request(format!("cannot filter by `{name}`")))?;
    let kind = ordered(field).ok_or_else(|| {
        ApiError::bad_request(format!(
            "cannot compare `{name}`: `after` and `before` work on numbers, dates and dates with a time"
        ))
    })?;
    let side = if op == CompareOp::After { "after" } else { "before" };
    let bad = |what: &str| ApiError::bad_request(format!("`filter[{name}][{side}]`: `{raw}` is not {what}"));
    let (bound, kind) = match kind {
        Ordered::Number => {
            let n = raw
                .parse::<f64>()
                .ok()
                .filter(|n| n.is_finite())
                .ok_or_else(|| bad("a number"))?;
            let v = if n.fract() == 0.0 && n.abs() < 9e15 {
                json!(n as i64)
            } else {
                json!(n)
            };
            (v, CompareAs::Value)
        }
        Ordered::Date => {
            let d = match raw {
                "today" | "now" => clock.today.clone(),
                _ => raw
                    .parse::<jiff::civil::Date>()
                    .map_err(|_| bad("a date such as `2026-12-24`, `today` or `now`"))?
                    .to_string(),
            };
            (json!(d), CompareAs::Value)
        }
        Ordered::DateTime => {
            let t = match raw {
                "now" => clock.now.clone(),
                "today" => clock.start_of_today.clone(),
                _ => {
                    let what = "a time such as `2026-12-24T18:00:00Z`, a date, `now` or `today`";
                    if let Ok(t) = raw.parse::<jiff::Timestamp>() {
                        instant(t)
                    } else {
                        let d = raw.parse::<jiff::civil::Date>().map_err(|_| bad(what))?;
                        let z = d.to_zoned_datetime(clock.zone.clone()).map_err(|_| bad(what))?;
                        instant(z.timestamp())
                    }
                }
            };
            (json!(t), CompareAs::Instant)
        }
    };
    Ok(Compare {
        field: name.to_owned(),
        op,
        bound,
        kind,
    })
}

/// `upcoming=start[,end]` or `past=start[,end]`. An entry is upcoming until its end, when it has
/// one; otherwise until the end of the day it starts on (in the CMS's time zone).
fn parse_timeline(model: &Model, key: &str, raw: &str, clock: &Clock) -> Result<Timeline, ApiError> {
    let names: Vec<&str> = raw.split(',').collect();
    if names.is_empty() || names.len() > 2 || names.iter().any(|n| n.is_empty()) {
        return Err(ApiError::bad_request(format!(
            "`{key}`: name the start field, and optionally the end field, e.g. `starts_at,ends_at`"
        )));
    }
    let date_field = |name: &str| {
        model
            .field(name)
            .and_then(|f| ordered(f).filter(|k| *k != Ordered::Number))
            .ok_or_else(|| ApiError::bad_request(format!("`{key}`: `{name}` is not a date field of {}", model.name)))
    };
    let start = match date_field(names[0])? {
        Ordered::Date => Compare {
            field: names[0].to_owned(),
            op: CompareOp::AtOrAfter,
            bound: json!(clock.today),
            kind: CompareAs::Value,
        },
        _ => Compare {
            field: names[0].to_owned(),
            op: CompareOp::AtOrAfter,
            bound: json!(clock.start_of_today),
            kind: CompareAs::Instant,
        },
    };
    let end = match names.get(1) {
        None => None,
        Some(name) => Some(match date_field(name)? {
            Ordered::Date => Compare {
                field: (*name).to_owned(),
                op: CompareOp::AtOrAfter,
                bound: json!(clock.today),
                kind: CompareAs::Value,
            },
            _ => Compare {
                field: (*name).to_owned(),
                op: CompareOp::After,
                bound: json!(clock.now),
                kind: CompareAs::Instant,
            },
        }),
    };
    Ok(Timeline {
        start,
        end,
        past: key == "past",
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
