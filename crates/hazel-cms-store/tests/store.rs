//! The storage test suite. It runs against the `Store` trait, so another backend can reuse it
//! by adding its own `#[tokio::test]` that calls each function.

use hazel_cms_core::EntryStatus;
use hazel_cms_store::*;
use serde_json::{Map, Value, json};

fn obj(v: Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}

fn new_entry(collection: &str, slug: &str, data: Value, tree: bool, parent: Option<&str>) -> NewEntry {
    NewEntry {
        locale: String::new(),
        id: hazel_cms_core::entry::new_id(),
        collection: collection.into(),
        slug: Some(slug.into()),
        data: obj(data),
        tree,
        parent_id: parent.map(str::to_owned),
        page_type: None,
        by: "tester".into(),
        at: hazel_cms_core::time::now(),
        revision: RevisionMeta::default(),
        derived: Default::default(),
        publish: None,
    }
}

fn deletion(collection: &str, id: &str, expected_rev: Option<i64>, by: &str, at: &str) -> EntryDelete {
    EntryDelete {
        collection: collection.into(),
        id: id.into(),
        locale: String::new(),
        expected_rev,
        by: by.into(),
        by_name: None,
        at: at.into(),
    }
}

fn update(e: &hazel_cms_core::Entry, data: Value, slug: &str, parent: Option<Option<&str>>) -> EntryUpdate {
    EntryUpdate {
        shared: Default::default(),
        retyped: Vec::new(),
        locale: String::new(),
        collection: e.collection.clone(),
        id: e.id.clone(),
        expected_rev: Some(e.rev),
        data: obj(data),
        slug: Some(slug.into()),
        tree: e.path.is_some(),
        parent_id: parent.map(|p| p.map(str::to_owned)),
        page_type: e.page_type.clone(),
        by: "tester".into(),
        at: hazel_cms_core::time::now(),
        revision: RevisionMeta::default(),
        derived: Default::default(),
        publish: None,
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

    let found = store
        .get_entry("posts", "", Lookup::Slug("hello"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(found.id, e.id);
    assert!(
        store.get_entry("other", "", Lookup::Id(&e.id)).await.unwrap().is_none(),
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
        .publish_entry("posts", &e.id, "", 2, "tester", &hazel_cms_core::time::now())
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
        store.publish_entry("posts", &e.id, "", 2, "tester", "x").await,
        Err(StoreError::Conflict(_))
    ));

    let un = store.unpublish_entry("posts", &e.id, "", "tester", "x").await.unwrap();
    assert_eq!(un.status, EntryStatus::Draft);
    assert!(un.published.is_none());

    assert!(matches!(
        store
            .delete_entry(deletion(
                "posts",
                &e.id,
                Some(1),
                "tester",
                &hazel_cms_core::time::now()
            ))
            .await,
        Err(StoreError::Conflict(_))
    ));
    store
        .delete_entry(deletion(
            "posts",
            &e.id,
            Some(3),
            "tester",
            &hazel_cms_core::time::now(),
        ))
        .await
        .unwrap();
    assert!(store.get_entry("posts", "", Lookup::Id(&e.id)).await.unwrap().is_none());
    assert!(matches!(
        store
            .delete_entry(deletion("posts", &e.id, None, "tester", &hazel_cms_core::time::now()))
            .await,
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
        .get_entry("pages", "", Lookup::Path("guides/install/linux"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(l.id, linux.id);
    assert!(
        store
            .get_entry("pages", "", Lookup::Path("guides/setup/linux"))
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
            .get_entry("pages", "", Lookup::Path("install/mac"))
            .await
            .unwrap()
            .is_some()
    );

    // A page with children cannot be deleted.
    assert!(matches!(
        store
            .delete_entry(deletion(
                "pages",
                &moved.id,
                None,
                "tester",
                &hazel_cms_core::time::now()
            ))
            .await,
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
                .publish_entry("items", &e.id, "", 1, "t", &format!("2026-12-0{}T00:00:00.000Z", i + 1))
                .await
                .unwrap();
        }
    }
    let base = ListQuery {
        fallback: None,
        locale: None,
        parent: None,
        links: None,
        page_types: None,
        collection: "items".into(),
        source: Source::Draft,
        content: Content::Whole,
        status: None,
        scheduled: false,
        filters: vec![],
        compares: vec![],
        timeline: None,
        search: None,
        sort: Sort {
            key: SortKey::Field {
                name: "title".into(),
                missing: json!(""),
                by: SortBy::Text,
            },
            desc: false,
        },
        limit: 2,
        after: None,
    };
    // A list that shows some fields has those of the copy it reads, the one it is sorted by, and all else but content.
    for source in [Source::Draft, Source::Published] {
        let whole = ListQuery { source, ..base.clone() };
        for md in [false, true] {
            for fields in [None, Some(vec!["n".to_owned()])] {
                let shown = ListQuery {
                    content: Content::Shown {
                        fields: fields.clone(),
                        md,
                    },
                    ..whole.clone()
                };
                let mut expected = store.list_entries(&whole).await.unwrap();
                let found = store.list_entries(&shown).await.unwrap();
                for e in &mut expected.items {
                    let (data, other) = match source {
                        Source::Draft => (Some(&mut e.data), e.published.as_mut()),
                        Source::Published => (e.published.as_mut(), Some(&mut e.data)),
                    };
                    if let Some(f) = &fields {
                        data.unwrap().retain(|k, _| f.contains(k) || k == "title");
                    }
                    other.into_iter().for_each(|o| o.clear());
                    if source == Source::Draft || !md {
                        e.published_md = None;
                    }
                }
                assert_eq!(found.items, expected.items);
                assert_eq!(format!("{:?}", found.next), format!("{:?}", expected.next));
            }
        }
    }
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
        fallback: None,
        locale: None,
        parent: None,
        links: None,
        page_types: None,
        sort: Sort {
            key: SortKey::Field {
                name: "n".into(),
                missing: json!(0),
                by: SortBy::Value,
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
            fallback: None,
            locale: None,
            parent: None,
            links: None,
            page_types: None,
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
        fallback: None,
        locale: None,
        parent: None,
        links: None,
        page_types: None,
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
        fallback: None,
        locale: None,
        parent: None,
        links: None,
        page_types: None,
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
        fallback: None,
        locale: None,
        parent: None,
        links: None,
        page_types: None,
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
        fallback: None,
        locale: None,
        parent: None,
        links: None,
        page_types: None,
        status: Some(EntryStatus::Published),
        limit: 10,
        ..base.clone()
    };
    assert_eq!(store.list_entries(&q).await.unwrap().items.len(), 3);
}

async fn singletons(store: &dyn Store) {
    assert!(
        store
            .get_entry("settings", "", Lookup::Singleton)
            .await
            .unwrap()
            .is_none()
    );
    let put = |data: Value, rev: Option<i64>| SingletonPut {
        shared: Default::default(),
        locale: String::new(),
        collection: "settings".into(),
        expected_rev: rev,
        data: obj(data),
        by: "t".into(),
        at: hazel_cms_core::time::now(),
        revision: RevisionMeta::default(),
        derived: Default::default(),
        publish: None,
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

async fn revisions(store: &dyn Store) {
    let keep3 = RevisionMeta {
        by_name: Some("Ana".into()),
        also_by: Vec::new(),
        message: None,
        keep: Some(3),
    };
    let mut new = new_entry("posts", "r1", json!({"title": "v1"}), false, None);
    new.revision = keep3.clone();
    let mut e = store.create_entry(new).await.unwrap();
    let first = store.get_revision("posts", &e.id, "", 1).await.unwrap().unwrap();
    assert_eq!(
        (first.data.clone(), first.by_name.as_deref(), first.published),
        (obj(json!({"title": "v1"})), Some("Ana"), false)
    );

    // v2 is published; then v3..v6 are saved, keeping 3.
    let mut u = update(&e, json!({"title": "v2"}), "r1", None);
    u.revision = keep3.clone();
    e = store.update_entry(u).await.unwrap();
    e = store
        .publish_entry("posts", &e.id, "", 2, "t", &hazel_cms_core::time::now())
        .await
        .unwrap();
    for i in 3..=6 {
        let mut u = update(&e, json!({ "title": format!("v{i}") }), "r1", None);
        u.revision = keep3.clone();
        e = store.update_entry(u).await.unwrap();
    }
    let all = store.list_revisions("posts", &e.id, "", false, None, 50).await.unwrap();
    let revs: Vec<(i64, bool)> = all.iter().map(|r| (r.rev, r.published)).collect();
    assert_eq!(
        revs,
        [(6, false), (5, false), (4, false), (2, true)],
        "3 newest plus the published one"
    );
    assert_eq!(all[0].data, e.data, "the newest revision is the current draft");

    // Paging, and lookups that miss.
    let older = store
        .list_revisions("posts", &e.id, "", false, Some(5), 2)
        .await
        .unwrap();
    assert_eq!(older.iter().map(|r| r.rev).collect::<Vec<_>>(), [4, 2]);
    assert!(store.get_revision("posts", &e.id, "", 3).await.unwrap().is_none());
    assert!(store.get_revision("pages", &e.id, "", 6).await.unwrap().is_none());

    // Without a limit, everything stays.
    let mut other = store
        .create_entry(new_entry("posts", "r2", json!({"title": "a"}), false, None))
        .await
        .unwrap();
    for i in 0..5 {
        other = store
            .update_entry(update(&other, json!({ "title": format!("b{i}") }), "r2", None))
            .await
            .unwrap();
    }
    assert_eq!(
        store
            .list_revisions("posts", &other.id, "", false, None, 50)
            .await
            .unwrap()
            .len(),
        6
    );

    // Which ids are published.
    let ids = vec![e.id.clone(), other.id.clone(), "nope".into()];
    assert_eq!(
        store.published_ids(&ids).await.unwrap(),
        [e.id.clone()].into_iter().collect()
    );
    assert!(store.published_ids(&[]).await.unwrap().is_empty());

    // Deleting the entry deletes its history.
    store
        .delete_entry(deletion(
            "posts",
            &other.id,
            None,
            "tester",
            &hazel_cms_core::time::now(),
        ))
        .await
        .unwrap();
    assert!(
        store
            .list_revisions("posts", &other.id, "", false, None, 50)
            .await
            .unwrap()
            .is_empty()
    );
}

/// The public copy keeps the slug and path it was published with until the next publish.
async fn published_places(store: &dyn Store) {
    let now = hazel_cms_core::time::now;
    let flat = store
        .create_entry(new_entry("posts", "hello", json!({}), false, None))
        .await
        .unwrap();
    let flat = store
        .publish_entry("posts", &flat.id, "", 1, "t", &now())
        .await
        .unwrap();
    let flat = store
        .update_entry(update(&flat, json!({}), "hello-there", None))
        .await
        .unwrap();
    assert_eq!(flat.published_slug.as_deref(), Some("hello"));
    let by = |s| store.get_entry("posts", "", Lookup::PublishedSlug(s));
    assert_eq!(by("hello").await.unwrap().unwrap().id, flat.id);
    assert!(by("hello-there").await.unwrap().is_none());
    store
        .publish_entry("posts", &flat.id, "", 2, "t", &now())
        .await
        .unwrap();
    assert!(by("hello").await.unwrap().is_none());
    assert_eq!(by("hello-there").await.unwrap().unwrap().id, flat.id);

    // A tree: guides/setup, both published; guides is renamed to docs.
    let guides = store
        .create_entry(new_entry("pages", "guides", json!({}), true, None))
        .await
        .unwrap();
    let setup = store
        .create_entry(new_entry("pages", "setup", json!({}), true, Some(&guides.id)))
        .await
        .unwrap();
    let guides = store
        .publish_entry("pages", &guides.id, "", 1, "t", &now())
        .await
        .unwrap();
    let setup = store
        .publish_entry("pages", &setup.id, "", 1, "t", &now())
        .await
        .unwrap();
    assert_eq!(setup.published_path.as_deref(), Some("guides/setup"));
    let path = |p| store.get_entry("pages", "", Lookup::PublishedPath(p));
    let guides = store
        .update_entry(update(&guides, json!({}), "docs", None))
        .await
        .unwrap();
    assert_eq!(guides.path.as_deref(), Some("docs"), "the draft moves");
    assert_eq!(
        path("guides/setup").await.unwrap().unwrap().id,
        setup.id,
        "the public path does not, yet"
    );
    assert!(path("docs/setup").await.unwrap().is_none());
    store
        .publish_entry("pages", &guides.id, "", 2, "t", &now())
        .await
        .unwrap();
    assert_eq!(
        path("docs/setup").await.unwrap().unwrap().id,
        setup.id,
        "published children follow"
    );
    assert!(path("guides/setup").await.unwrap().is_none());

    // A child of a never-published parent is public under the parent's draft path.
    let drafts = store
        .create_entry(new_entry("pages", "drafts", json!({}), true, None))
        .await
        .unwrap();
    let note = store
        .create_entry(new_entry("pages", "note", json!({}), true, Some(&drafts.id)))
        .await
        .unwrap();
    let note = store
        .publish_entry("pages", &note.id, "", 1, "t", &now())
        .await
        .unwrap();
    assert_eq!(note.published_path.as_deref(), Some("drafts/note"));

    // Unpublishing frees the public URL.
    let note = store.unpublish_entry("pages", &note.id, "", "t", &now()).await.unwrap();
    assert_eq!((note.published_slug, note.published_path), (None, None));
    assert!(path("drafts/note").await.unwrap().is_none());

    // The published list sorts by the published path.
    let mut q = ListQuery {
        fallback: None,
        locale: None,
        parent: None,
        links: None,
        page_types: None,
        collection: "pages".into(),
        source: Source::Published,
        content: Content::Whole,
        status: None,
        scheduled: false,
        filters: vec![],
        compares: vec![],
        timeline: None,
        search: None,
        sort: Sort {
            key: SortKey::Column("path".into()),
            desc: false,
        },
        limit: 10,
        after: None,
    };
    let paths = |p: Page| {
        p.items
            .into_iter()
            .map(|e| e.published_path.unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(paths(store.list_entries(&q).await.unwrap()), ["docs", "docs/setup"]);
    q.sort.desc = true;
    assert_eq!(paths(store.list_entries(&q).await.unwrap()), ["docs/setup", "docs"]);
}

/// The event log: one event per change, in commit order, written with the change.
async fn events(store: &dyn Store) {
    let now = hazel_cms_core::time::now;
    let mut changes = store.changes();
    let start = store.event_bounds().await.unwrap().map_or(0, |(_, max)| max);

    let a = store
        .create_entry(new_entry("pages", "a", json!({}), true, None))
        .await
        .unwrap();
    assert!(changes.has_changed().unwrap(), "a commit wakes the streams");
    assert_eq!(*changes.borrow_and_update(), start + 1);
    let b = store
        .create_entry(new_entry("pages", "b", json!({}), true, Some(&a.id)))
        .await
        .unwrap();
    let a = store
        .update_entry(update(&a, json!({ "x": 1 }), "a", None))
        .await
        .unwrap();
    let a = store
        .publish_entry("pages", &a.id, "", a.rev, "ed", &now())
        .await
        .unwrap();
    let b = store
        .publish_entry("pages", &b.id, "", b.rev, "ed", &now())
        .await
        .unwrap();
    let a = store
        .update_entry(update(&a, json!({ "x": 1 }), "c", None))
        .await
        .unwrap();
    store
        .publish_entry("pages", &a.id, "", a.rev, "ed", &now())
        .await
        .unwrap();
    store.unpublish_entry("pages", &b.id, "", "ed", &now()).await.unwrap();
    store.unpublish_entry("pages", &b.id, "", "ed", &now()).await.unwrap(); // not published: no event
    store
        .delete_entry(deletion("pages", &b.id, None, "ed", &now()))
        .await
        .unwrap();

    let evs = store.events_after(start, 100).await.unwrap();
    type Row<'a> = (&'a str, &'a str, Option<&'a str>, Option<&'a str>, bool);
    let ops: Vec<Row> = evs
        .iter()
        .map(|e| {
            (
                e.op.as_str(),
                e.entry_id.as_str(),
                e.path.as_deref(),
                e.old_path.as_deref(),
                e.public,
            )
        })
        .collect();
    let (ai, bi) = (a.id.as_str(), b.id.as_str());
    assert_eq!(
        ops,
        [
            ("create", ai, Some("a"), None, false),
            ("create", bi, Some("a/b"), None, false),
            ("update", ai, Some("a"), None, false),
            ("publish", ai, Some("a"), None, true),
            ("publish", bi, Some("a/b"), None, true),
            ("move", ai, Some("c"), Some("a"), false),
            ("publish", ai, Some("c"), Some("a"), true),
            ("unpublish", bi, Some("c/b"), None, true),
            ("delete", bi, Some("c/b"), None, false),
        ]
    );
    let seqs: Vec<i64> = evs.iter().map(|e| e.seq).collect();
    assert!(seqs.windows(2).all(|w| w[1] == w[0] + 1), "{seqs:?}");
    assert_eq!(evs[3].by, "ed");
    assert_eq!(*changes.borrow(), *seqs.last().unwrap());
    assert_eq!(store.events_after(seqs[6], 1).await.unwrap()[0].seq, seqs[7]);

    // Pruning keeps the newest event, so a resume can always be checked against the log.
    let (min, max) = store.event_bounds().await.unwrap().unwrap();
    assert!(min <= seqs[0] && max == seqs[8]);
    store.prune_events("9999-01-01T00:00:00.000Z").await.unwrap();
    assert_eq!(store.event_bounds().await.unwrap(), Some((max, max)));
}

async fn sqlite() -> SqliteStore {
    let s = SqliteStore::memory().await.unwrap();
    s.migrate().await.unwrap();
    s
}

/// Deleting the first language moves another one into its row, with what is being typed into it.
async fn a_moved_live_draft(store: &dyn Store) {
    let version = |id: &str, locale: &str| NewEntry {
        id: id.into(),
        locale: locale.into(),
        ..new_entry("docs", "plan", json!({ "title": "Plan" }), false, None)
    };
    let en = store.create_entry(version("e1", "en")).await.unwrap();
    let de = store.create_entry(version("e1", "de")).await.unwrap();
    let draft = LiveDraft {
        row_id: de.row_id.clone(),
        locale: "de".into(),
        doc: "d".into(),
        state: vec![1],
        base: vec![2],
        content: json!({}),
        people: vec![],
        updated_at: hazel_cms_core::time::now(),
    };
    store.put_live_draft(draft.clone()).await.unwrap();
    let delete = EntryDelete {
        locale: "en".into(),
        ..deletion("docs", "e1", None, "tester", "2026-01-01T00:00:00.000Z")
    };
    store.delete_entry(delete).await.unwrap();
    let moved = store.get_entry("docs", "de", Lookup::Id("e1")).await.unwrap().unwrap();
    assert_eq!(moved.row_id, en.row_id);

    // Who still has the row of before is told, and nothing is lost or left there unnoticed.
    let gone = |r: Result<()>| assert!(matches!(r, Err(StoreError::NotFound)), "{r:?}");
    gone(store.put_live_draft(draft).await);
    gone(store.delete_live_draft(&de.row_id, "de").await);
    gone(store.delete_live_draft(&en.row_id, "en").await);
    assert!(store.live_draft(&moved.row_id).await.unwrap().is_some());
    store.delete_live_draft(&moved.row_id, "de").await.unwrap();
    assert!(store.live_draft(&moved.row_id).await.unwrap().is_none());
    store.delete_live_draft(&moved.row_id, "de").await.unwrap();
}

#[tokio::test]
async fn sqlite_a_moved_live_draft() {
    a_moved_live_draft(&sqlite().await).await;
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
async fn sqlite_revisions() {
    revisions(&sqlite().await).await;
}

#[tokio::test]
async fn sqlite_published_places() {
    published_places(&sqlite().await).await;
}

#[tokio::test]
async fn sqlite_events() {
    events(&sqlite().await).await;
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
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o077, 0, "sessions and drafts are for the owner only");
    }
    s.migrate().await.unwrap();
    s.migrate().await.unwrap();
    let tables: Vec<String> = sqlx::query_scalar("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
        .fetch_all(s.pool())
        .await
        .unwrap();
    assert!(tables.contains(&MIGRATIONS_TABLE.to_string()), "{tables:?}");
    assert!(!tables.iter().any(|t| t == "_sqlx_migrations"), "{tables:?}");
    // sqlite_sequence is SQLite's own bookkeeping for AUTOINCREMENT (the event log).
    for t in tables.iter().filter(|t| *t != "sqlite_sequence") {
        assert!(t.starts_with("hazel_"), "unprefixed table {t}");
    }
    let mode: String = sqlx::query_scalar("PRAGMA journal_mode")
        .fetch_one(s.pool())
        .await
        .unwrap();
    assert_eq!(mode, "wal");
}

async fn auth(store: &dyn Store) {
    use hazel_cms_core::Role;
    let a = store
        .upsert_user(
            "https://id",
            "a",
            Some("a@x"),
            true,
            Some("A"),
            "2026-01-01T00:00:00.000Z",
        )
        .await
        .unwrap();
    let again = store
        .upsert_user("https://id", "a", None, false, Some("A2"), "2026-01-02T00:00:00.000Z")
        .await
        .unwrap();
    assert_eq!(again.id, a.id);
    assert_eq!(
        again.email.as_deref(),
        Some("a@x"),
        "a missing claim keeps the stored value"
    );
    assert_eq!(again.name.as_deref(), Some("A2"));
    assert_eq!(again.role, None);

    let a = store.set_user_role(&a.id, Some(Role::Admin), None).await.unwrap();
    assert_eq!(a.role, Some(Role::Admin));
    assert!(matches!(
        store.set_user_role(&a.id, Some(Role::Editor), None).await,
        Err(StoreError::LastAdmin)
    ));
    assert!(matches!(store.delete_user(&a.id).await, Err(StoreError::LastAdmin)));
    let b = store
        .upsert_user("https://id", "b", None, false, None, "2026-01-01T00:00:00.000Z")
        .await
        .unwrap();
    let b = store
        .set_user_role(&b.id, Some(Role::Editor), Some(vec!["pages".into()]))
        .await
        .unwrap();
    assert_eq!(b.collections.as_deref(), Some(&["pages".to_string()][..]));
    store.set_user_role(&b.id, Some(Role::Admin), None).await.unwrap();
    store.set_user_role(&a.id, Some(Role::Author), None).await.unwrap();
    assert_eq!(store.list_users().await.unwrap().len(), 2);
    assert!(matches!(
        store.set_user_role("nope", None, None).await,
        Err(StoreError::NotFound)
    ));

    store
        .create_session(NewSession {
            token_hash: "h1".into(),
            user_id: a.id.clone(),
            provider: "p".into(),
            id_token: Some("tok".into()),
            at: "2026-01-01T00:00:00.000Z".into(),
            expires_at: "2026-01-08T00:00:00.000Z".into(),
        })
        .await
        .unwrap();
    let s = store.get_session("h1").await.unwrap().unwrap();
    assert_eq!(s.user_id, a.id);
    store.touch_session("h1", "2026-01-02T00:00:00.000Z").await.unwrap();
    assert_eq!(
        store
            .prune_sessions("2026-01-03T00:00:00.000Z", "2026-01-01T12:00:00.000Z")
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        store
            .prune_sessions("2026-01-09T00:00:00.000Z", "2026-01-01T12:00:00.000Z")
            .await
            .unwrap(),
        1
    );
    assert!(store.get_session("h1").await.unwrap().is_none());

    let state = LoginState {
        state: "st".into(),
        provider: "p".into(),
        nonce: "n".into(),
        pkce_verifier: "v".into(),
        return_to: None,
        created_at: "2026-01-01T00:00:00.000Z".into(),
    };
    store.put_login_state(state.clone()).await.unwrap();
    assert_eq!(store.take_login_state("st").await.unwrap(), Some(state));
    assert_eq!(
        store.take_login_state("st").await.unwrap(),
        None,
        "a login state works once"
    );

    let key = ApiKey {
        id: "k1".into(),
        name: "ci".into(),
        prefix: "abcd1234".into(),
        secret_hash: "hash".into(),
        scopes: vec!["read:drafts".into()],
        user_id: Some(a.id.clone()),
        created_by: a.id.clone(),
        created_at: "2026-01-01T00:00:00.000Z".into(),
        last_used_at: None,
        revoked_at: None,
    };
    store.create_api_key(key.clone()).await.unwrap();
    assert_eq!(store.find_api_key("abcd1234").await.unwrap(), Some(key));
    let revoked = store.revoke_api_key("k1", "2026-01-02T00:00:00.000Z").await.unwrap();
    assert!(revoked.revoked_at.is_some());
    assert_eq!(store.list_api_keys().await.unwrap().len(), 1);

    for i in 0..3 {
        store
            .append_audit(AuditEntry {
                seq: 0,
                at: "2026-01-01T00:00:00.000Z".into(),
                actor: "a".into(),
                action: format!("act{i}"),
                collection: None,
                target_id: None,
                detail: Some(serde_json::json!({ "i": i })),
            })
            .await
            .unwrap();
    }
    let page = store.list_audit(None, 2).await.unwrap();
    assert_eq!(
        page.iter().map(|e| e.action.as_str()).collect::<Vec<_>>(),
        ["act2", "act1"]
    );
    let rest = store.list_audit(Some(page[1].seq), 2).await.unwrap();
    assert_eq!(rest.len(), 1);
    assert_eq!(rest[0].detail, Some(serde_json::json!({ "i": 0 })));
}

#[tokio::test]
async fn sqlite_auth() {
    auth(&sqlite().await).await;
}
