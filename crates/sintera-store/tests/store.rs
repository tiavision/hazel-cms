//! The storage test suite. It runs against the `Store` trait, so another backend can reuse it
//! by adding its own `#[tokio::test]` that calls each function.

use serde_json::{Map, Value, json};
use sintera_core::EntryStatus;
use sintera_store::*;

fn obj(v: Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}

fn new_entry(collection: &str, slug: &str, data: Value, tree: bool, parent: Option<&str>) -> NewEntry {
    NewEntry {
        id: sintera_core::entry::new_id(),
        collection: collection.into(),
        slug: Some(slug.into()),
        data: obj(data),
        tree,
        parent_id: parent.map(str::to_owned),
        by: "tester".into(),
        at: sintera_core::time::now(),
    }
}

fn update(e: &sintera_core::Entry, data: Value, slug: &str, parent: Option<Option<&str>>) -> EntryUpdate {
    EntryUpdate {
        collection: e.collection.clone(),
        id: e.id.clone(),
        expected_rev: Some(e.rev),
        data: obj(data),
        slug: Some(slug.into()),
        tree: e.path.is_some(),
        parent_id: parent.map(|p| p.map(str::to_owned)),
        by: "tester".into(),
        at: sintera_core::time::now(),
    }
}

async fn crud(store: &dyn Store) {
    let e = store
        .create_entry(new_entry("posts", "hello", json!({"title": "Hello"}), false, None))
        .await
        .unwrap();
    assert_eq!(e.rev, 1);
    assert_eq!(e.status, EntryStatus::Draft);
    assert_eq!(e.path, None);

    let found = store.get_entry("posts", Lookup::Slug("hello")).await.unwrap().unwrap();
    assert_eq!(found.id, e.id);
    assert!(
        store.get_entry("other", Lookup::Id(&e.id)).await.unwrap().is_none(),
        "scoped to its collection"
    );

    let dup = store
        .create_entry(new_entry("posts", "hello", json!({"title": "Again"}), false, None))
        .await;
    assert!(matches!(dup, Err(StoreError::Duplicate("slug"))), "{dup:?}");
    // Same slug in another collection is fine.
    store
        .create_entry(new_entry("news", "hello", json!({"title": "Hi"}), false, None))
        .await
        .unwrap();

    let saved = store
        .update_entry(update(&e, json!({"title": "Hello 2"}), "hello", None))
        .await
        .unwrap();
    assert_eq!(saved.rev, 2);
    assert_eq!(saved.data["title"], "Hello 2");

    // A stale revision conflicts and carries the current entry.
    match store
        .update_entry(update(&e, json!({"title": "stale"}), "hello", None))
        .await
    {
        Err(StoreError::Conflict(current)) => assert_eq!(current.rev, 2),
        other => panic!("expected a conflict, got {other:?}"),
    }

    let published = store
        .publish_entry("posts", &e.id, 2, "tester", &sintera_core::time::now())
        .await
        .unwrap();
    assert_eq!(published.status, EntryStatus::Published);
    assert_eq!(published.published.as_ref().unwrap()["title"], "Hello 2");
    assert!(!published.has_unpublished_changes());
    let edited = store
        .update_entry(update(&published, json!({"title": "Hello 3"}), "hello", None))
        .await
        .unwrap();
    assert!(edited.has_unpublished_changes());
    assert_eq!(
        edited.published.as_ref().unwrap()["title"],
        "Hello 2",
        "saving leaves the published copy"
    );
    assert!(matches!(
        store.publish_entry("posts", &e.id, 2, "tester", "x").await,
        Err(StoreError::Conflict(_))
    ));

    let un = store.unpublish_entry("posts", &e.id, "tester", "x").await.unwrap();
    assert_eq!(un.status, EntryStatus::Draft);
    assert!(un.published.is_none());

    assert!(matches!(
        store.delete_entry("posts", &e.id, Some(1)).await,
        Err(StoreError::Conflict(_))
    ));
    store.delete_entry("posts", &e.id, Some(3)).await.unwrap();
    assert!(store.get_entry("posts", Lookup::Id(&e.id)).await.unwrap().is_none());
    assert!(matches!(
        store.delete_entry("posts", &e.id, None).await,
        Err(StoreError::NotFound)
    ));
}

async fn tree(store: &dyn Store) {
    let guides = store
        .create_entry(new_entry("pages", "guides", json!({"title": "Guides"}), true, None))
        .await
        .unwrap();
    assert_eq!(guides.path.as_deref(), Some("guides"));
    let setup = store
        .create_entry(new_entry(
            "pages",
            "setup",
            json!({"title": "Setup"}),
            true,
            Some(&guides.id),
        ))
        .await
        .unwrap();
    assert_eq!(setup.path.as_deref(), Some("guides/setup"));
    let linux = store
        .create_entry(new_entry(
            "pages",
            "linux",
            json!({"title": "Linux"}),
            true,
            Some(&setup.id),
        ))
        .await
        .unwrap();
    assert_eq!(linux.path.as_deref(), Some("guides/setup/linux"));
    let mac = store
        .create_entry(new_entry(
            "pages",
            "mac",
            json!({"title": "Mac"}),
            true,
            Some(&setup.id),
        ))
        .await
        .unwrap();
    assert!(linux.position < mac.position, "appended after its sibling");

    // Slugs are unique among siblings only.
    let other = store
        .create_entry(new_entry("pages", "setup", json!({"title": "Setup"}), true, None))
        .await
        .unwrap();
    assert_eq!(other.path.as_deref(), Some("setup"));
    let dup = store
        .create_entry(new_entry(
            "pages",
            "setup",
            json!({"title": "x"}),
            true,
            Some(&guides.id),
        ))
        .await;
    assert!(matches!(dup, Err(StoreError::Duplicate("path"))), "{dup:?}");

    let missing = store
        .create_entry(new_entry("pages", "x", json!({"title": "x"}), true, Some("01NOPE")))
        .await;
    assert!(matches!(missing, Err(StoreError::ParentNotFound)));

    // Renaming rewrites the whole subtree.
    let renamed = store
        .update_entry(update(&setup, json!({"title": "Install"}), "install", None))
        .await
        .unwrap();
    assert_eq!(renamed.path.as_deref(), Some("guides/install"));
    let l = store
        .get_entry("pages", Lookup::Path("guides/install/linux"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(l.id, linux.id);
    assert!(
        store
            .get_entry("pages", Lookup::Path("guides/setup/linux"))
            .await
            .unwrap()
            .is_none()
    );

    // Moving under its own descendant is refused.
    let cycle = store
        .update_entry(update(
            &guides,
            json!({"title": "Guides"}),
            "guides",
            Some(Some(&linux.id)),
        ))
        .await;
    assert!(matches!(cycle, Err(StoreError::Cycle)), "{cycle:?}");
    let self_parent = store
        .update_entry(update(
            &guides,
            json!({"title": "Guides"}),
            "guides",
            Some(Some(&guides.id)),
        ))
        .await;
    assert!(matches!(self_parent, Err(StoreError::Cycle)));

    // Moving to the root.
    let moved = store
        .update_entry(update(&renamed, json!({"title": "Install"}), "install", Some(None)))
        .await
        .unwrap();
    assert_eq!(moved.path.as_deref(), Some("install"));
    assert_eq!(moved.parent_id, None);
    assert!(
        store
            .get_entry("pages", Lookup::Path("install/mac"))
            .await
            .unwrap()
            .is_some()
    );

    // A page with children cannot be deleted.
    assert!(matches!(
        store.delete_entry("pages", &moved.id, None).await,
        Err(StoreError::HasChildren)
    ));
}

async fn lists(store: &dyn Store) {
    for (i, (title, tags)) in [
        ("Alpha", vec!["a"]),
        ("Bravo", vec!["a", "b"]),
        ("Charlie", vec![]),
        ("Delta", vec!["b"]),
        ("Echo", vec!["a"]),
    ]
    .into_iter()
    .enumerate()
    {
        let e = store
            .create_entry(new_entry(
                "items",
                &title.to_lowercase(),
                json!({"title": title, "n": i, "tags": tags}),
                false,
                None,
            ))
            .await
            .unwrap();
        if i % 2 == 0 {
            store
                .publish_entry("items", &e.id, 1, "t", &format!("2026-12-0{}T00:00:00.000Z", i + 1))
                .await
                .unwrap();
        }
    }
    let base = ListQuery {
        collection: "items".into(),
        source: Source::Draft,
        status: None,
        filters: vec![],
        sort: Sort {
            key: SortKey::Field {
                name: "title".into(),
                missing: json!(""),
            },
            desc: false,
        },
        limit: 2,
        after: None,
    };
    // Paginate through all five by title.
    let mut titles = vec![];
    let mut q = base.clone();
    loop {
        let page = store.list_entries(&q).await.unwrap();
        titles.extend(page.items.iter().map(|e| e.data["title"].as_str().unwrap().to_owned()));
        match page.next {
            Some(next) => q.after = Some(next),
            None => break,
        }
    }
    assert_eq!(titles, ["Alpha", "Bravo", "Charlie", "Delta", "Echo"]);

    // Descending by a number field.
    let q = ListQuery {
        sort: Sort {
            key: SortKey::Field {
                name: "n".into(),
                missing: json!(0),
            },
            desc: true,
        },
        limit: 3,
        ..base.clone()
    };
    let page = store.list_entries(&q).await.unwrap();
    let ns: Vec<_> = page.items.iter().map(|e| e.data["n"].as_i64().unwrap()).collect();
    assert_eq!(ns, [4, 3, 2]);
    let page2 = store
        .list_entries(&ListQuery {
            after: page.next,
            ..q.clone()
        })
        .await
        .unwrap();
    let ns: Vec<_> = page2.items.iter().map(|e| e.data["n"].as_i64().unwrap()).collect();
    assert_eq!(ns, [1, 0]);
    assert!(page2.next.is_none());

    // Published only, newest first.
    let q = ListQuery {
        source: Source::Published,
        sort: Sort {
            key: SortKey::Column("published_at".into()),
            desc: true,
        },
        limit: 10,
        ..base.clone()
    };
    let titles: Vec<_> = store
        .list_entries(&q)
        .await
        .unwrap()
        .items
        .iter()
        .map(|e| e.data["title"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(titles, ["Echo", "Charlie", "Alpha"]);

    // Filters: equality and array membership.
    let q = ListQuery {
        filters: vec![Filter {
            field: "tags".into(),
            value: json!("b"),
            in_array: true,
        }],
        limit: 10,
        ..base.clone()
    };
    let titles: Vec<_> = store
        .list_entries(&q)
        .await
        .unwrap()
        .items
        .iter()
        .map(|e| e.data["title"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(titles, ["Bravo", "Delta"]);
    let q = ListQuery {
        filters: vec![Filter {
            field: "n".into(),
            value: json!(3),
            in_array: false,
        }],
        limit: 10,
        ..base.clone()
    };
    assert_eq!(store.list_entries(&q).await.unwrap().items.len(), 1);
    let q = ListQuery {
        status: Some(EntryStatus::Published),
        limit: 10,
        ..base.clone()
    };
    assert_eq!(store.list_entries(&q).await.unwrap().items.len(), 3);
}

async fn singletons(store: &dyn Store) {
    assert!(store.get_entry("settings", Lookup::Singleton).await.unwrap().is_none());
    let put = |data: Value, rev: Option<i64>| SingletonPut {
        collection: "settings".into(),
        expected_rev: rev,
        data: obj(data),
        by: "t".into(),
        at: sintera_core::time::now(),
    };
    let (e, created) = store
        .put_singleton(put(json!({"site_title": "A"}), None))
        .await
        .unwrap();
    assert!(created);
    let (e2, created) = store
        .put_singleton(put(json!({"site_title": "B"}), Some(e.rev)))
        .await
        .unwrap();
    assert!(!created);
    assert_eq!(e2.id, e.id);
    assert_eq!(e2.rev, 2);
    assert!(matches!(
        store.put_singleton(put(json!({}), Some(1))).await,
        Err(StoreError::Conflict(_))
    ));
}

async fn sqlite() -> SqliteStore {
    let s = SqliteStore::memory().await.unwrap();
    s.migrate().await.unwrap();
    s
}

#[tokio::test]
async fn sqlite_crud() {
    crud(&sqlite().await).await;
}

#[tokio::test]
async fn sqlite_tree() {
    tree(&sqlite().await).await;
}

#[tokio::test]
async fn sqlite_lists() {
    lists(&sqlite().await).await;
}

#[tokio::test]
async fn sqlite_singletons() {
    singletons(&sqlite().await).await;
}

#[tokio::test]
async fn sqlite_migrations_use_their_own_table_and_are_idempotent() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cms.db");
    let s = SqliteStore::open(&path).await.unwrap();
    s.migrate().await.unwrap();
    s.migrate().await.unwrap();
    let tables: Vec<String> = sqlx::query_scalar("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
        .fetch_all(s.pool())
        .await
        .unwrap();
    assert!(tables.contains(&MIGRATIONS_TABLE.to_string()), "{tables:?}");
    assert!(!tables.iter().any(|t| t == "_sqlx_migrations"), "{tables:?}");
    for t in &tables {
        assert!(t.starts_with("sintera_"), "unprefixed table {t}");
    }
    let mode: String = sqlx::query_scalar("PRAGMA journal_mode")
        .fetch_one(s.pool())
        .await
        .unwrap();
    assert_eq!(mode, "wal");
}
