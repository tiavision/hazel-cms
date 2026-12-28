//! `?related=author,topics`: the entries that relation fields point to, beside the entry (`related.author`).
//!
//! Someone gets a related entry only if they could read it on its own, and as they would read it there.

use std::collections::HashMap;

use hazel_cms_core::{Entry, Model, Models};
use serde_json::{Map, Value};

use crate::auth::Access;
use crate::error::ApiError;
use crate::public::show;
use crate::state::AppState;
use crate::wiki::{ViewOptions, published_variants, readable_targets};

/// Where a relation field leads: `(field, field of a block, target model)`.
pub(crate) type Relation<'a> = (&'a str, Option<&'a str>, &'a Model);

/// The relations of `m` that can lead somewhere: for visitors (`public`), those to entries that visitors may read.
pub(crate) fn relations<'a>(models: &'a Models, m: &'a Model, public: bool) -> Vec<Relation<'a>> {
    let top = m.relation_targets().into_iter().map(|(f, t)| (f, None, t));
    let blocks = m.block_relation_targets().into_iter();
    top.chain(blocks.map(|(f, _, sub, t)| (f, Some(sub), t)))
        .filter_map(|(f, sub, t)| Some((f, sub, models.get(t)?.as_ref())))
        .filter(|(_, _, t)| !public || t.public || (m.is_scoped() && t.is_shareable()))
        .collect()
}

/// The fields `related` takes: those of [`relations`], a blocks field for the relations in its items.
pub(crate) fn related_fields<'a>(models: &'a Models, m: &'a Model, public: bool) -> Vec<&'a str> {
    let mut out: Vec<&str> = Vec::new();
    for (f, _, _) in relations(models, m, public) {
        if !out.contains(&f) {
            out.push(f);
        }
    }
    out
}

/// The fields named by `related=` in a query string.
pub(crate) fn parse(state: &AppState, m: &Model, public: bool, raw: Option<&str>) -> Result<Vec<String>, ApiError> {
    let pairs: Vec<(String, String)> =
        serde_urlencoded::from_str(raw.unwrap_or("")).map_err(|_| ApiError::bad_request("malformed query string"))?;
    let Some((_, v)) = pairs.into_iter().rev().find(|(k, _)| k == "related") else {
        return Ok(vec![]);
    };
    let models = state.models();
    let known = related_fields(&models, m, public);
    v.split(',')
        .map(|f| {
            if known.contains(&f) {
                return Ok(f.to_owned());
            }
            let of = if public { "public entries" } else { "entries" };
            Err(ApiError::bad_request(if known.is_empty() {
                format!("`related`: {} has no fields that relate to {of}", m.name)
            } else {
                format!(
                    "`related`: `{f}` is not a field of {} that relates to {of}; use: {}",
                    m.name,
                    known.join(", ")
                )
            }))
        })
        .collect()
}

/// A relation value in an entry's data.
struct Spot {
    field: String,
    /// In a blocks field: the item and its field.
    at: Option<(usize, String)>,
    target: String,
    ids: Vec<String>,
    list: bool,
}

fn spots(m: &Model, data: &Map<String, Value>, fields: &[String]) -> Vec<Spot> {
    m.field_values(data)
        .into_iter()
        .filter(|v| fields.iter().any(|f| f == v.field))
        .filter_map(|v| {
            let target = [Some(v.schema), v.schema.get("items")]
                .into_iter()
                .flatten()
                .find_map(|s| s.get("x-cms-relation")?.as_str())?;
            let at = if v.in_block {
                // `/steps/2/page`
                let mut parts = v.pointer.splitn(4, '/').skip(2);
                Some((parts.next()?.parse().ok()?, parts.next()?.to_owned()))
            } else {
                None
            };
            let (ids, list) = match v.value {
                Value::String(id) => (vec![id.clone()], false),
                Value::Array(ids) => (ids.iter().filter_map(Value::as_str).map(str::to_owned).collect(), true),
                _ => return None,
            };
            Some(Spot {
                field: v.field.to_owned(),
                at,
                target: target.to_owned(),
                ids,
                list,
            })
        })
        .collect()
}

/// Adds `related` to published entries of `m`: for each of `fields` the entries it points to, in the language of the
/// entry or else the default one. What `reader` (`None`: a visitor) may not read is left out. `sources` are the
/// entries the values were made from, in the same order.
pub(crate) async fn add_related(
    state: &AppState,
    reader: Option<&Access>,
    m: &Model,
    sources: &[&Entry],
    values: &mut [Value],
    fields: &[String],
    opts: ViewOptions,
) -> Result<(), ApiError> {
    if fields.is_empty() {
        return Ok(());
    }
    let empty = Map::new();
    let wanted: Vec<Vec<Spot>> = values
        .iter()
        .map(|v| spots(m, v["data"].as_object().unwrap_or(&empty), fields))
        .collect();
    let mut ids_by_locale: HashMap<&str, Vec<String>> = HashMap::new();
    for (spots, source) in wanted.iter().zip(sources) {
        let ids = ids_by_locale.entry(&source.locale).or_default();
        ids.extend(spots.iter().flat_map(|s| s.ids.iter().cloned()));
    }

    // By language and id: the collection, and the entry as shown.
    let mut shown: HashMap<(&str, String), (String, Value)> = HashMap::new();
    let targets = readable_targets(state, reader, m);
    for (locale, mut ids) in ids_by_locale {
        ids.sort();
        ids.dedup();
        let found = published_variants(state, &ids, locale).await?;
        for t in &targets {
            let open = |e: &&Entry| e.collection == t.key() && (reader.is_some() || !t.is_scoped() || e.is_public);
            let entries: Vec<&Entry> = found.values().filter(open).collect();
            if entries.is_empty() {
                continue;
            }
            let items = show(state, reader, t, &entries, None, opts).await?;
            for (e, item) in entries.iter().zip(items) {
                shown.insert((locale, e.id.clone()), (t.name.clone(), item));
            }
        }
    }

    for ((v, spots), source) in values.iter_mut().zip(wanted).zip(sources) {
        let mut related = Map::new();
        // A blocks field has a list beside its items: an object of the entries, or null when there are none.
        for f in m.blocks_fields().into_iter().filter(|f| fields.contains(&f.name)) {
            if let Some(items) = v["data"].get(&f.name).and_then(Value::as_array) {
                related.insert(f.name.clone(), Value::Array(vec![Value::Null; items.len()]));
            }
        }
        for s in spots {
            let mut entries = s.ids.into_iter().filter_map(|id| {
                let (collection, item) = shown.get(&(source.locale.as_str(), id))?;
                (*collection == s.target).then(|| item.clone())
            });
            let value = if s.list {
                Value::Array(entries.collect())
            } else if let Some(e) = entries.next() {
                e
            } else {
                continue;
            };
            match s.at {
                None => {
                    related.insert(s.field, value);
                }
                Some((i, sub)) => {
                    if let Some(item) = related.get_mut(&s.field).and_then(|l| l.get_mut(i)) {
                        item[sub] = value;
                    }
                }
            }
        }
        v["related"] = Value::Object(related);
    }
    Ok(())
}
