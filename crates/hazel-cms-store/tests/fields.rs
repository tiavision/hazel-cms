//! Indexes of fields: they make lists faster, and never change what a list has or its order, or whether an entry can be
//! saved.

use std::collections::BTreeMap;

use hazel_cms_store::*;
use serde_json::{Value, json};

async fn store() -> SqliteStore {
    let store = SqliteStore::memory().await.unwrap();
    store.migrate().await.unwrap();
    store
}

fn field(name: &str, missing: Value, by: SortBy) -> IndexedField {
    IndexedField {
        name: name.into(),
        missing,
        by,
    }
}

/// The fields of the entries here.
fn fields() -> Vec<IndexedField> {
    vec![
        field("starts_at", json!(""), SortBy::Instant),
        field("ends_at", json!(""), SortBy::Instant),
        field("day", json!(""), SortBy::Value),
        field("place", json!(""), SortBy::Text),
        field("price", json!(0), SortBy::Value),
        field("free", json!(0), SortBy::Value),
    ]
}

fn models(list: &[(&str, Vec<IndexedField>)]) -> BTreeMap<String, Vec<IndexedField>> {
    list.iter().map(|(m, f)| (m.to_string(), f.clone())).collect()
}

async fn index_names(store: &SqliteStore) -> Vec<String> {
    sqlx::query_scalar("SELECT name FROM sqlite_master WHERE name GLOB 'hazel_field:*' ORDER BY name")
        .fetch_all(store.pool())
        .await
        .unwrap()
}

/// Saves an entry, and publishes it with `published`.
async fn save(store: &SqliteStore, collection: &str, id: &str, locale: &str, data: Value, published: bool) {
    let derived = || Derived {
        links: vec![],
        search: None,
    };
    let e = store
        .create_entry(NewEntry {
            locale: locale.into(),
            id: id.into(),
            collection: collection.into(),
            slug: None,
            derived: derived(),
            data: data.as_object().unwrap().clone(),
            tree: false,
            parent_id: None,
            page_type: None,
            by: "ann".into(),
            at: hazel_cms_core::time::now(),
            revision: RevisionMeta::default(),
            publish: None,
        })
        .await
        .unwrap();
    if published {
        store
            .publish(Publish {
                collection: collection.into(),
                id: e.id,
                locale: locale.into(),
                expected_rev: e.rev,
                by: "ann".into(),
                at: hazel_cms_core::time::now(),
                derived: derived(),
                md: None,
                shared: Default::default(),
            })
            .await
            .unwrap();
    }
}

/// What fields can hold, also what no model allows: a draft need not be finished, and a field may have been another
/// one before.
fn odd_values() -> Vec<Value> {
    vec![
        json!("now"),
        json!("NOW"),
        json!("Now"),
        json!("now\u{0}"),
        json!(" now"),
        json!("subsec"),
        json!("subsecond"),
        json!(""),
        json!("it's"),
        json!("12:00"),
        json!("2099-99-99T00:00:00Z"),
        json!("2099-05-01"),
        json!("2099-now"),
        json!(0),
        json!(-1.5),
        json!(2460000.5),
        json!(1e300),
        json!(true),
        json!(null),
        json!([]),
        json!(["now"]),
        json!({ "now": "now" }),
    ]
}

async fn fill(store: &SqliteStore, collection: &str, locales: &[&str]) {
    let mut entries = Vec::new();
    for (i, at) in [
        "2099-05-01T09:00:00+02:00",
        "2099-05-01T07:00:00Z",
        "2099-05-01t07:00:00.000z",
        "2099-04-30T23:00:00-05:00",
        "2099-05-01T07:00:00.001Z",
        "2099-04-30T17:00:00-14:00",
        "2020-01-01T00:00:00Z",
        "2020-01-01T00:00:00Z",
    ]
    .into_iter()
    .enumerate()
    {
        let mut data = json!({
            "starts_at": at,
            "day": &at[..10],
            "place": (["Äpfel", "apfel", "Zoo", "apfel"][i % 4]),
            "price": ([0, 5, 10, -3][i % 4]),
            "free": i % 2 == 0,
        });
        if i % 3 == 1 {
            data["ends_at"] = json!("2099-06-01T00:00:00Z");
        }
        entries.push(data);
    }
    entries.push(json!({}));
    for v in odd_values() {
        entries.push(json!({ "starts_at": v, "ends_at": v, "day": v, "place": v, "price": v, "free": v }));
    }
    for (i, data) in entries.into_iter().enumerate() {
        let id = hazel_cms_core::entry::new_id();
        for (l, locale) in locales.iter().enumerate() {
            // Some are not in every language, and some not published.
            if l == 0 || i % 2 == 0 {
                save(
                    store,
                    collection,
                    &id,
                    locale,
                    data.clone(),
                    i % 5 != 4 && (l == 0 || i % 4 == 0),
                )
                .await;
            }
        }
    }
}

fn list(collection: &str) -> ListQuery {
    ListQuery {
        collection: collection.into(),
        locale: Some(String::new()),
        fallback: None,
        source: Source::Draft,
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
        sort: Sort {
            key: SortKey::Column("created_at".into()),
            desc: false,
        },
        limit: 100,
        after: None,
    }
}

/// Lists of every kind, page by page.
async fn lists(store: &SqliteStore) -> Vec<(String, Vec<String>)> {
    let compare = |f: &str, op, bound: Value| Compare {
        field: f.into(),
        op,
        bound,
        kind: if f.ends_with("_at") {
            CompareAs::Instant
        } else {
            CompareAs::Value
        },
    };
    let time = json!("2099-05-01T07:00:00.000Z");
    let mut conditions: Vec<(Vec<Filter>, Vec<Compare>, Option<Timeline>)> = vec![(vec![], vec![], None)];
    for (f, bound) in [
        ("starts_at", time.clone()),
        ("day", json!("2099-05-01")),
        ("price", json!(0)),
        ("price", json!(4.5)),
    ] {
        for op in [CompareOp::After, CompareOp::AtOrAfter, CompareOp::Before] {
            conditions.push((vec![], vec![compare(f, op, bound.clone())], None));
        }
    }
    conditions.push((
        vec![],
        vec![
            compare("starts_at", CompareOp::AtOrAfter, json!("2020-01-01T00:00:00Z")),
            compare("price", CompareOp::Before, json!(6)),
        ],
        None,
    ));
    for (f, v) in [
        ("place", json!("apfel")),
        ("place", json!("Äpfel")),
        ("place", json!("")),
        ("place", json!("it's")),
        ("place", json!("now")),
        ("price", json!(0)),
        ("price", json!(-1.5)),
        ("free", json!(true)),
        ("free", json!(false)),
        ("day", json!("2099-05-01")),
        ("starts_at", json!("2099-05-01T07:00:00Z")),
        ("starts_at", json!("now")),
    ] {
        let filter = Filter {
            field: f.into(),
            value: v,
            in_array: false,
        };
        conditions.push((vec![filter], vec![], None));
    }
    for past in [false, true] {
        for (start, bound) in [("starts_at", &time), ("day", &json!("2099-05-01"))] {
            for end in [None, Some(compare("ends_at", CompareOp::After, time.clone()))] {
                let start = compare(start, CompareOp::AtOrAfter, bound.clone());
                conditions.push((vec![], vec![], Some(Timeline { start, end, past })));
            }
        }
    }
    let mut out = Vec::new();
    for (collection, locales) in [
        ("shows", vec![(Some(""), None)]),
        ("shows~ann", vec![(Some(""), None)]),
        ("shows-old", vec![(Some(""), None)]),
        (
            "talks",
            vec![
                (Some("en"), None),
                (Some("de"), None),
                (Some("de"), Some("en")),
                (None, None),
            ],
        ),
    ] {
        for (locale, fallback) in locales {
            for source in [Source::Draft, Source::Published] {
                for f in fields()
                    .into_iter()
                    .filter(|f| ["starts_at", "place", "price"].contains(&&*f.name))
                {
                    for desc in [false, true] {
                        for (filters, compares, timeline) in &conditions {
                            // (To sort by text takes long in a debug build.)
                            if f.name == "place" && !(compares.is_empty() && timeline.is_none()) {
                                continue;
                            }
                            let mut q = ListQuery {
                                locale: locale.map(str::to_owned),
                                fallback: fallback.map(str::to_owned),
                                source,
                                filters: filters.clone(),
                                compares: compares.clone(),
                                timeline: timeline.clone(),
                                sort: Sort {
                                    key: SortKey::Field {
                                        name: f.name.clone(),
                                        missing: f.missing.clone(),
                                        by: f.by,
                                    },
                                    desc,
                                },
                                ..list(collection)
                            };
                            let name = format!("{q:?}");
                            let page = store.list_entries(&q).await.unwrap();
                            assert_eq!(page.next, None, "all at once");
                            let mut ids: Vec<String> = page.items.into_iter().map(|e| e.row_id).collect();
                            // And some pages. (Not to the end: the place of an array, where the model has a text, is
                            // not told by the page before.)
                            q.limit = 9;
                            for _ in 0..2 {
                                let page = store.list_entries(&q).await.unwrap();
                                ids.extend(page.items.into_iter().map(|e| e.row_id));
                                q.after = page.next;
                                if q.after.is_none() {
                                    break;
                                }
                            }
                            out.push((name, ids));
                        }
                    }
                }
            }
        }
    }
    out
}

#[tokio::test]
async fn an_index_changes_no_list() {
    let store = store().await;
    for (collection, locales) in [
        ("shows", &[""][..]),
        ("shows~ann", &[""]),
        ("shows-old", &[""]),
        ("talks", &["en", "de"]),
    ] {
        fill(&store, collection, locales).await;
    }
    let before = lists(&store).await;
    let empty = before.iter().filter(|(_, ids)| ids.is_empty()).count();
    assert!(empty * 2 < before.len(), "{empty} of {} lists are empty", before.len());

    let all = models(&[("shows", fields()), ("talks", fields())]);
    // One for the drafts and one for the published copies.
    assert_eq!(store.index_fields(&all).await.unwrap(), 24);
    for (with, without) in lists(&store).await.into_iter().zip(before) {
        assert_eq!(with, without);
    }
}

#[tokio::test]
async fn whatever_a_field_holds_can_be_saved_and_indexed() {
    // There before the index, and saved with it.
    for first in [true, false] {
        let store = store().await;
        if first {
            fill(&store, "shows", &[""]).await;
        }
        let indexes = store.index_fields(&models(&[("shows", fields())])).await.unwrap();
        assert_eq!(indexes, 12);
        if !first {
            fill(&store, "shows", &[""]).await;
        }
        let check: String = sqlx::query_scalar("PRAGMA integrity_check")
            .fetch_one(store.pool())
            .await
            .unwrap();
        assert_eq!(check, "ok");
    }
}

#[tokio::test]
async fn indexes_follow_the_fields() {
    let store = store().await;
    fill(&store, "shows", &[""]).await;
    let place = || field("place", json!(""), SortBy::Text);
    let price = || field("price", json!(0), SortBy::Value);
    let index = async |list: &[(&str, Vec<IndexedField>)]| store.index_fields(&models(list)).await.unwrap();

    assert_eq!(
        index(&[("shows", vec![place(), price()]), ("show", vec![place()])]).await,
        6
    );
    assert_eq!(
        index(&[("shows", vec![place(), price()]), ("show", vec![place()])]).await,
        0
    );
    // A field without it, and a model that is gone.
    assert_eq!(index(&[("shows", vec![price()]), ("talks", vec![])]).await, 4);
    assert_eq!(
        index_names(&store).await,
        ["hazel_field:shows:price:data", "hazel_field:shows:price:published"]
    );
    // A field that is a text now.
    assert_eq!(
        index(&[("shows", vec![field("price", json!(""), SortBy::Text)])]).await,
        4
    );
    assert_eq!(index_names(&store).await.len(), 2);
    assert_eq!(index(&[]).await, 2);
    assert_eq!(index_names(&store).await, [""; 0]);
}

/// So many entries match that they are read in order, and a page is full before all are read.
#[tokio::test]
async fn an_index_changes_no_list_of_many_entries() {
    let store = store().await;
    sqlx::query(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 5000), \
           d AS (SELECT i, json_object('place', iif(i % 50, 'Hall', 'Garden'), 'price', i % 7, \
             'starts_at', strftime('%Y-%m-%dT%H:%M:%SZ', 1577836800 + i * 7919 % 5000 / 3 * 86400, 'unixepoch'), \
             'ends_at', iif(i % 3, NULL, '2022-05-01T00:00:00+02:00')) AS data FROM n) \
         INSERT INTO hazel_entries (id, entry_id, locale, collection, status, data, published, rev, created_by, \
           updated_by, created_at, updated_at) \
         SELECT 'e' || i, 'e' || i, '', 'shows', 'published', data, iif(i % 4, data, NULL), 1, 'ann', 'ann', i % 9, \
           i % 11 FROM d",
    )
    .execute(store.pool())
    .await
    .unwrap();
    let compare = |field: &str, op| Compare {
        field: field.into(),
        op,
        bound: json!("2022-01-01T00:00:00Z"),
        kind: CompareAs::Instant,
    };
    let timeline = |past, end| {
        Some(Timeline {
            start: compare("starts_at", CompareOp::AtOrAfter),
            end,
            past,
        })
    };
    let ends = || Some(compare("ends_at", CompareOp::After));
    let mut queries = Vec::new();
    for source in [Source::Draft, Source::Published] {
        for key in ["starts_at", "place", "price", "updated_at"] {
            for desc in [false, true] {
                for place in [None, Some("Hall"), Some("Garden")] {
                    for (compares, timeline) in [
                        (vec![], None),
                        (vec![compare("starts_at", CompareOp::Before)], None),
                        (vec![], timeline(false, None)),
                        (vec![], timeline(false, ends())),
                        (vec![], timeline(true, ends())),
                    ] {
                        let filter = place.map(|p| Filter {
                            field: "place".into(),
                            value: json!(p),
                            in_array: false,
                        });
                        let key = match fields().into_iter().find(|f| f.name == key) {
                            Some(IndexedField { name, missing, by }) => SortKey::Field { name, missing, by },
                            None => SortKey::Column(key.into()),
                        };
                        queries.push(ListQuery {
                            source,
                            filters: filter.into_iter().collect(),
                            compares,
                            timeline,
                            sort: Sort { key, desc },
                            ..list("shows")
                        });
                    }
                }
            }
        }
    }
    let two_pages = async |q: &ListQuery| {
        let first = store.list_entries(q).await.unwrap();
        let mut ids: Vec<String> = first.items.into_iter().map(|e| e.row_id).collect();
        if let Some(after) = first.next {
            let next = ListQuery {
                after: Some(after),
                ..q.clone()
            };
            ids.extend(
                store
                    .list_entries(&next)
                    .await
                    .unwrap()
                    .items
                    .into_iter()
                    .map(|e| e.row_id),
            );
        }
        ids
    };
    let mut before = Vec::new();
    for q in &queries {
        before.push(two_pages(q).await);
    }
    assert!(before.iter().filter(|ids| ids.len() == 200).count() > 100);
    store.index_fields(&models(&[("shows", fields())])).await.unwrap();
    for (q, without) in queries.iter().zip(before) {
        assert_eq!(two_pages(q).await, without, "{q:?}");
    }
}

/// Another index has the name, so this one cannot be made.
#[tokio::test]
async fn lists_work_without_an_index_that_cannot_be_made() {
    let store = store().await;
    fill(&store, "shows", &[""]).await;
    sqlx::query("CREATE TABLE \"hazel_field:shows:price:data\" (x)")
        .execute(store.pool())
        .await
        .unwrap();
    let by_price = ListQuery {
        sort: Sort {
            key: SortKey::Field {
                name: "price".into(),
                missing: json!(0),
                by: SortBy::Value,
            },
            desc: false,
        },
        ..list("shows")
    };
    let prices = async || {
        let page = store.list_entries(&by_price).await.unwrap();
        page.items.into_iter().map(|e| e.row_id).collect::<Vec<_>>()
    };
    let before = prices().await;
    assert_eq!(store.index_fields(&models(&[("shows", fields())])).await.unwrap(), 11);
    assert_eq!(prices().await, before);
}

/// A connection of the pool may not have heard yet that another one dropped the index.
#[tokio::test]
async fn an_index_is_made_anew_when_its_field_changes_whichever_connection_does_it() {
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(&dir.path().join("cms.db")).await.unwrap();
    store.migrate().await.unwrap();
    for round in 0..20 {
        let day = IndexedField {
            name: "day".into(),
            missing: json!(""),
            by: if round % 2 == 0 { SortBy::Text } else { SortBy::Value },
        };
        let models = BTreeMap::from([("shows".to_owned(), vec![day])]);
        let changed = store.index_fields(&models).await.unwrap();
        assert_eq!(changed, if round == 0 { 2 } else { 4 }, "round {round}");
        // All connections know the indexes there are now.
        let mut all = vec![];
        for _ in 0..4 {
            let mut c = store.pool().acquire().await.unwrap();
            sqlx::query("SELECT count(*) FROM hazel_entries")
                .execute(&mut *c)
                .await
                .unwrap();
            all.push(c);
        }
    }
}
