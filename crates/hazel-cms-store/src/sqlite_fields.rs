//! What lists sort and compare fields by, and the indexes of fields with `x-cms-index`.
//!
//! SQLite uses an index on an expression only for the very same expression, and a partial one only where the query says
//! its condition word for word. So the lists and the indexes take both from here.

use std::collections::{BTreeMap, HashMap};
use std::time::Instant;

use serde_json::Value;
use sqlx::{QueryBuilder, Sqlite, SqlitePool};

use crate::sqlite::{bind_value, check_identifier};
use crate::types::*;
use crate::{Result, StoreError};

/// The fields with an index, by model.
pub(crate) type Indexed = HashMap<String, Vec<IndexedField>>;

/// What the names of these indexes start with. Then come the model, the field and the copy.
const PREFIX: &str = "hazel_field:";

/// A field's value.
pub(crate) fn value_sql(data_col: &str, field: &str) -> String {
    format!("json_extract({data_col}, '$.{field}')")
}

/// An RFC 3339 timestamp in UTC, with milliseconds, so that the order of the text is the order in time; NULL for anything
/// else. (`t` and `z` may be lowercase there, which SQLite does not read. And it reads more than dates: `now` is the
/// present, which no index can hold, and saving such an entry would fail.)
pub(crate) fn utc_sql(value: &str) -> String {
    format!("CASE WHEN {value} GLOB '[0-9][0-9][0-9][0-9]-*' THEN strftime('%Y-%m-%dT%H:%M:%fZ', upper({value})) END")
}

/// What a list sorts a field's value by (as `sort_value` has it).
pub(crate) fn key_sql(value: &str, missing: &Value, by: SortBy) -> String {
    let fallback = match missing {
        Value::Number(n) => n.to_string(),
        _ => "''".into(),
    };
    match by {
        SortBy::Value => format!("COALESCE({value}, {fallback})"),
        SortBy::Text => crate::text::sort_sql(&format!("COALESCE({value}, {fallback})")),
        SortBy::Instant => format!("COALESCE({}, '')", utc_sql(value)),
    }
}

/// Pushes what `sql` makes of a value, with the value bound.
pub(crate) fn push_of(qb: &mut QueryBuilder<Sqlite>, value: &Value, sql: impl Fn(&str) -> String) {
    for (i, part) in sql("\0").split('\0').enumerate() {
        if i > 0 {
            bind_value(qb, value);
        }
        qb.push(part);
    }
}

/// Says that the collection is `model`'s, whichever space it is of: what the model's indexes are limited to.
fn of_model(model: &str) -> String {
    format!("substr(collection, 1, instr(collection || '~', '~') - 1) = '{model}'")
}

/// So many entries are read and sorted in a few milliseconds.
const FEW: i64 = 2000;

/// A condition of a list, as an index can find it.
///
/// The index holds what a list sorts by, which is not quite what it compares: text has no case there, and entries
/// without a value have one. So the condition itself stays, and a wider one on the sort key goes with it. That one
/// follows from the condition, so it never changes what the list has.
struct Hint {
    /// The fields, each with the value it is compared with.
    parts: Vec<(IndexedField, &'static str, Value)>,
    /// Whether one of them is enough.
    any: bool,
}

impl Hint {
    fn is_on(&self, key: &SortKey) -> bool {
        !self.any && matches!(key, SortKey::Field { name, .. } if *name == self.parts[0].0.name)
    }

    fn push(&self, qb: &mut QueryBuilder<Sqlite>, model: &str, data_col: &str) {
        qb.push(if self.any { " AND (" } else { "" });
        for (i, (f, op, bound)) in self.parts.iter().enumerate() {
            match (self.any, i) {
                (false, _) => qb.push(" AND ("),
                // (An index is found for each only when each says what it is limited to.)
                (true, 0) => qb.push(format!("({} AND ", limits(model, data_col))),
                (true, _) => qb.push(format!(" OR ({} AND ", limits(model, data_col))),
            };
            qb.push(key_sql(&value_sql(data_col, &f.name), &f.missing, f.by))
                .push(format!(" {op} "));
            push_of(qb, bound, |v| key_sql(v, &f.missing, f.by));
            qb.push(")");
        }
        qb.push(if self.any { ")" } else { "" });
    }
}

/// How a list goes about the indexes of its model's fields. Whatever it says, the list is the same.
#[derive(Default)]
pub(crate) struct Plan {
    model: String,
    hints: Vec<Hint>,
    /// What the list is sorted by has an index.
    pub sorted: bool,
    /// The entries are found first and then sorted, instead of looked for in their order.
    pub find_first: bool,
}

impl Plan {
    /// SQLite knows nothing about the values, and would rather go through the entries in order until the page is full.
    /// That is right where many match, and reads the whole collection where few do. So those are counted, as far as it
    /// matters.
    pub async fn new(pool: &SqlitePool, query: &ListQuery, data_col: &str, fields: &[IndexedField]) -> Result<Self> {
        // (The pages below another are few, and have an index of their own.)
        if fields.is_empty() || query.parent.is_some() {
            return Ok(Self::default());
        }
        let model = query.collection.split('~').next().unwrap_or_default().to_owned();
        let mut hints = hints(query, fields);
        let sorted = matches!(&query.sort.key, SortKey::Field { name, .. } if fields.iter().any(|f| f.name == *name));
        let in_order =
            sorted || matches!(&query.sort.key, SortKey::Column(c) if !["slug", "path", "position"].contains(&&**c));
        let mut find_first = false;
        if in_order {
            for i in 0..hints.len() {
                if hints[i].is_on(&query.sort.key) {
                    continue;
                }
                let mut qb = QueryBuilder::new("SELECT COUNT(*) FROM (SELECT 1 FROM hazel_entries WHERE collection = ");
                qb.push_bind(query.collection.clone());
                qb.push(format!(" AND {}", limits(&model, data_col)));
                hints[i].push(&mut qb, &model, data_col);
                qb.push(format!(" LIMIT {FEW})"));
                let found: i64 = qb.build_query_scalar().fetch_one(pool).await?;
                if found < FEW {
                    hints = vec![hints.swap_remove(i)];
                    find_first = true;
                    break;
                }
            }
            if !find_first {
                hints.retain(|h| h.is_on(&query.sort.key));
            }
        }
        Ok(Self {
            model,
            hints,
            sorted,
            find_first,
        })
    }

    /// Adds to a list's conditions what lets SQLite find its entries by an index.
    pub fn push(&self, qb: &mut QueryBuilder<Sqlite>, data_col: &str) {
        if self.hints.is_empty() && !self.sorted {
            return;
        }
        qb.push(format!(" AND {}", of_model(&self.model)));
        for h in &self.hints {
            h.push(qb, &self.model, data_col);
        }
    }
}

/// The conditions of a list that an index helps with, those on the same field as one.
fn hints(query: &ListQuery, fields: &[IndexedField]) -> Vec<Hint> {
    let field = |name: &str| fields.iter().find(|f| f.name == name).cloned();
    let compared = |c: &Compare| {
        field(&c.field).filter(|f| {
            matches!(
                (c.kind, f.by),
                (CompareAs::Value, SortBy::Value) | (CompareAs::Instant, SortBy::Instant)
            )
        })
    };
    let mut out: Vec<Hint> = Vec::new();
    let mut add = |f: IndexedField, op: &'static str, bound: &Value| {
        let part = (f, op, bound.clone());
        match out.iter_mut().find(|h| h.parts[0].0 == part.0) {
            Some(h) => h.parts.push(part),
            None => out.push(Hint {
                parts: vec![part],
                any: false,
            }),
        }
    };
    for f in query.filters.iter().filter(|f| !f.in_array) {
        if let Some(i) = field(&f.field) {
            add(i, "=", &f.value);
        }
    }
    for c in &query.compares {
        if let Some(i) = compared(c) {
            add(i, c.op.sql(), &c.bound);
        }
    }
    if let Some(t) = &query.timeline
        && let Some(start) = compared(&t.start)
    {
        match &t.end {
            None => add(start, if t.past { "<" } else { t.start.op.sql() }, &t.start.bound),
            // Upcoming by their end, or by their start. (Past ones come latest first, so a page of them is soon full.)
            Some(end) if !t.past => {
                if let Some(i) = compared(end) {
                    out.push(Hint {
                        parts: vec![
                            (i, end.op.sql(), end.bound.clone()),
                            (start, t.start.op.sql(), t.start.bound.clone()),
                        ],
                        any: true,
                    });
                }
            }
            Some(_) => {}
        }
    }
    out
}

/// The condition of a model's indexes on one copy of the data.
fn limits(model: &str, data_col: &str) -> String {
    match data_col {
        "published" => format!("{} AND published IS NOT NULL", of_model(model)),
        _ => of_model(model),
    }
}

/// The indexes of a model's field: name and statement, for the drafts and for the published copies.
fn statements(model: &str, field: &IndexedField) -> Result<[(String, String); 2]> {
    let ok = !model.is_empty()
        && model
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_');
    if !ok {
        return Err(StoreError::Corrupt(format!("invalid model name `{model}`")));
    }
    check_identifier(&field.name)?;
    Ok(["data", "published"].map(|col| {
        let name = format!("{PREFIX}{model}:{}:{col}", field.name);
        let sql = format!(
            "CREATE INDEX \"{name}\" ON hazel_entries (collection, {}, id) WHERE {}",
            key_sql(&value_sql(col, &field.name), &field.missing, field.by),
            limits(model, col)
        );
        (name, sql)
    }))
}

/// Makes the indexes of these fields and drops all others, and returns the fields that have theirs and how many indexes
/// changed. One that cannot be made is logged and left out: the lists are the same without it, only slower.
pub(crate) async fn sync(
    pool: &SqlitePool,
    writer: &tokio::sync::Mutex<()>,
    models: &BTreeMap<String, Vec<IndexedField>>,
) -> Result<(Indexed, usize)> {
    let mut have: HashMap<String, String> =
        sqlx::query_as("SELECT name, sql FROM sqlite_master WHERE type = 'index' AND substr(name, 1, length(?1)) = ?1")
            .bind(PREFIX)
            .fetch_all(pool)
            .await?
            .into_iter()
            .collect();
    let mut wanted = Vec::new();
    for (model, fields) in models {
        for f in fields {
            wanted.push((model, f, statements(model, f)?));
        }
    }
    let mut changed = 0;
    let is_wanted =
        |name: &String, sql: &mut String| wanted.iter().flat_map(|w| &w.2).any(|(n, s)| n == name && s == sql);
    let gone: Vec<String> = have
        .extract_if(|name, sql| !is_wanted(name, sql))
        .map(|(name, _)| name)
        .collect();
    for name in gone {
        let _turn = writer.lock().await;
        match run(pool, format!("DROP INDEX IF EXISTS \"{name}\"")).await {
            Ok(()) => changed += 1,
            Err(e) => tracing::warn!(index = %name, error = %e, "could not drop the index of a field"),
        }
    }
    let mut indexed = Indexed::new();
    for (model, field, indexes) in wanted {
        let mut complete = true;
        for (name, sql) in indexes {
            if have.contains_key(&name) {
                continue;
            }
            // Other saves get their turn between two indexes.
            let _turn = writer.lock().await;
            tracing::info!(index = %name, "indexing a field; with many entries this takes some seconds, and saves wait");
            let start = Instant::now();
            match run(pool, sql).await {
                Ok(()) => {
                    changed += 1;
                    tracing::info!(index = %name, ms = start.elapsed().as_millis() as u64, "indexed the field");
                }
                Err(e) => {
                    complete = false;
                    tracing::warn!(index = %name, error = %e, "could not index a field; its lists work, but slower");
                }
            }
        }
        if complete {
            indexed.entry(model.clone()).or_default().push(field.clone());
        }
    }
    Ok((indexed, changed))
}

async fn run(pool: &SqlitePool, sql: String) -> Result<()> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    // A connection notices only when it reads that another one dropped an index; until then it says that there is one of
    // that name already.
    sqlx::query("SELECT COUNT(*) FROM sqlite_master")
        .execute(&mut *tx)
        .await?;
    sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::{SqliteStore, Store};

    fn compare(field: &str, op: CompareOp) -> Compare {
        Compare {
            field: field.into(),
            op,
            bound: json!("2099-05-01T07:00:00.000Z"),
            kind: CompareAs::Instant,
        }
    }

    fn later_page(collection: &str, locale: &str, key: SortKey) -> ListQuery {
        ListQuery {
            collection: collection.into(),
            locale: Some(locale.into()),
            fallback: None,
            source: Source::Published,
            content: Content::Whole,
            status: None,
            scheduled: false,
            filters: vec![],
            compares: vec![],
            timeline: None,
            search: None,
            links: None,
            page_types: None,
            parent: None,
            sort: Sort { key, desc: true },
            limit: 20,
            after: Some(Position {
                value: json!("2099-05-01T07:00:00.000Z"),
                id: "x".into(),
            }),
        }
    }

    /// How SQLite finds the entries of a list.
    async fn plan(store: &SqliteStore, query: &ListQuery) -> String {
        let rows: Vec<(i64, i64, i64, String)> = store
            .list_query("EXPLAIN QUERY PLAN ", query, &store.plan(query).await.unwrap())
            .unwrap()
            .build_query_as()
            .fetch_all(store.pool())
            .await
            .unwrap();
        rows.into_iter().map(|r| r.3).collect::<Vec<_>>().join("\n")
    }

    /// The order of public lists unless asked otherwise.
    #[tokio::test]
    async fn later_pages_by_date_of_publication_skip_the_ones_before() {
        let store = SqliteStore::memory().await.unwrap();
        store.migrate().await.unwrap();
        let p = plan(&store, &later_page("shows", "", SortKey::Column("published_at".into()))).await;
        let index = "USING INDEX hazel_entries_published_at (collection=? AND <expr><?)";
        assert!(p.contains(index), "{p}");
    }

    async fn indexed() -> (SqliteStore, [IndexedField; 4]) {
        let store = SqliteStore::memory().await.unwrap();
        store.migrate().await.unwrap();
        let fields = [
            ("starts_at", json!(""), SortBy::Instant),
            ("ends_at", json!(""), SortBy::Instant),
            ("place", json!(""), SortBy::Text),
            ("price", json!(0), SortBy::Value),
        ]
        .map(|(name, missing, by)| IndexedField {
            name: name.into(),
            missing,
            by,
        });
        let models = BTreeMap::from([("shows".to_owned(), fields.to_vec())]);
        assert_eq!(store.index_fields(&models).await.unwrap(), 8);
        (store, fields)
    }

    #[tokio::test]
    async fn lists_use_the_indexes() {
        let (store, fields) = indexed().await;
        for (collection, locale) in [("shows", ""), ("shows~ann", ""), ("shows", "de")] {
            for (source, copy) in [(Source::Draft, "data"), (Source::Published, "published")] {
                for f in &fields {
                    let index = format!("hazel_field:shows:{}:{copy}", f.name);
                    for desc in [false, true] {
                        let key = SortKey::Field {
                            name: f.name.clone(),
                            missing: f.missing.clone(),
                            by: f.by,
                        };
                        let mut next = later_page(collection, locale, key);
                        next.source = source;
                        next.sort.desc = desc;
                        next.fallback = (locale == "de").then(|| "en".into());
                        let first = ListQuery {
                            after: None,
                            ..next.clone()
                        };
                        // In order, so only the page is read.
                        let p = plan(&store, &first).await;
                        assert!(p.contains(&format!("USING INDEX {index} (collection=?)")), "{p}");
                        assert!(!p.contains("ORDER BY"), "{p}");

                        let p = plan(&store, &next).await;
                        let side = if desc { "<" } else { ">" };
                        assert!(
                            p.contains(&format!("USING INDEX {index} (collection=? AND <expr>{side}?)")),
                            "{p}"
                        );
                        assert!(!p.contains("ORDER BY"), "{p}");

                        let by_date = |compares, filters, timeline| ListQuery {
                            compares,
                            filters,
                            timeline,
                            sort: Sort {
                                key: SortKey::Column("updated_at".into()),
                                desc,
                            },
                            ..first.clone()
                        };
                        let filter = Filter {
                            field: f.name.clone(),
                            value: json!("x"),
                            in_array: false,
                        };
                        let p = plan(&store, &by_date(vec![], vec![filter], None)).await;
                        assert!(
                            p.contains(&format!("USING INDEX {index} (collection=? AND <expr>=?)")),
                            "{p}"
                        );
                        if f.by != SortBy::Instant {
                            continue;
                        }
                        let range = vec![
                            compare(&f.name, CompareOp::AtOrAfter),
                            compare(&f.name, CompareOp::Before),
                        ];
                        for q in [
                            by_date(range.clone(), vec![], None),
                            ListQuery {
                                compares: range,
                                ..first.clone()
                            },
                        ] {
                            let p = plan(&store, &q).await;
                            let range = format!("USING INDEX {index} (collection=? AND <expr>>? AND <expr><?)");
                            assert!(p.contains(&range), "{p}");
                        }
                        for past in [false, true] {
                            let timeline = Timeline {
                                start: compare(&f.name, CompareOp::AtOrAfter),
                                end: None,
                                past,
                            };
                            let p = plan(&store, &by_date(vec![], vec![], Some(timeline))).await;
                            let side = if past { "<" } else { ">" };
                            assert!(
                                p.contains(&format!("USING INDEX {index} (collection=? AND <expr>{side}?)")),
                                "{p}"
                            );
                        }
                    }
                }
            }
        }
    }

    /// Few entries are found and sorted; where there are many, a page is soon full when they are read in order.
    #[tokio::test]
    async fn a_list_is_read_in_order_when_many_entries_match() {
        let (store, fields) = indexed().await;
        sqlx::query(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 2100) \
             INSERT INTO hazel_entries (id, entry_id, locale, collection, status, data, rev, created_by, updated_by, \
               created_at, updated_at) \
             SELECT 'e' || i, 'e' || i, '', 'shows', 'draft', json_object('place', iif(i < 2050, 'Hall', 'Garden'), \
               'starts_at', '2020-01-01T00:00:00Z', 'ends_at', iif(i < 2050, '2020-01-01', '2100-01-01')), 1, 'ann', \
               'ann', '', '' FROM n",
        )
        .execute(store.pool())
        .await
        .unwrap();
        let key = |i: usize| SortKey::Field {
            name: fields[i].name.clone(),
            missing: fields[i].missing.clone(),
            by: fields[i].by,
        };
        for after in [true, false] {
            let mut by_start = later_page("shows", "", key(0));
            by_start.source = Source::Draft;
            by_start.after = by_start.after.filter(|_| after);
            let at = |place: &str| ListQuery {
                filters: vec![Filter {
                    field: "place".into(),
                    value: json!(place),
                    in_array: false,
                }],
                ..by_start.clone()
            };
            let p = plan(&store, &at("Hall")).await;
            assert!(
                p.contains("USING INDEX hazel_field:shows:starts_at:data (collection=?"),
                "{p}"
            );
            assert!(!p.contains("ORDER BY"), "{p}");
            let garden = "USING INDEX hazel_field:shows:place:data (collection=? AND <expr>=?)";
            let p = plan(&store, &at("Garden")).await;
            assert!(p.contains(garden), "{p}");
            // An order without an index leaves no choice.
            let mut by_slug = at("Hall");
            by_slug.sort.key = SortKey::Column("slug".into());
            let p = plan(&store, &by_slug).await;
            assert!(p.contains(garden), "{p}");

            // Upcoming by the end, or by the start.
            let upcoming = ListQuery {
                timeline: Some(Timeline {
                    start: compare("starts_at", CompareOp::AtOrAfter),
                    end: Some(compare("ends_at", CompareOp::After)),
                    past: false,
                }),
                ..by_start
            };
            let p = plan(&store, &upcoming).await;
            for f in ["starts_at", "ends_at"] {
                let index = format!("USING INDEX hazel_field:shows:{f}:data (collection=? AND <expr>>?)");
                assert!(p.contains(&index), "{p}");
            }
        }
    }
}
