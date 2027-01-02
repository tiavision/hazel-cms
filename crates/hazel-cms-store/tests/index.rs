//! The search index and the tree's index: what they leave out would be missing without an error.

use std::sync::Arc;

use hazel_cms_store::*;
use serde_json::{Map, Value, json};

fn doc(data: &Map<String, Value>, title_field: &str) -> Derived {
    let title = data[title_field].as_str().unwrap().to_owned();
    let body = data["body"].as_str().unwrap().to_owned();
    Derived {
        links: vec![],
        search: Some(SearchDoc {
            title_idx: title.clone(),
            body_idx: body.clone(),
            title,
            title_field: Some(title_field.into()),
            body,
            ..Default::default()
        }),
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

async fn page(store: &SqliteStore, collection: &str, slug: &str, body: &str, parent: Option<&str>) -> String {
    let data = json!({ "title": format!("Title of {slug}"), "label": format!("Label of {slug}"), "body": body });
    let data = data.as_object().unwrap().clone();
    let e = store
        .create_entry(NewEntry {
            locale: String::new(),
            id: hazel_cms_core::entry::new_id(),
            collection: collection.into(),
            slug: Some(slug.into()),
            derived: doc(&data, "title"),
            data,
            tree: true,
            parent_id: parent.map(str::to_owned),
            page_type: None,
            by: "ann".into(),
            at: hazel_cms_core::time::now(),
            revision: RevisionMeta::default(),
            publish: None,
        })
        .await
        .unwrap();
    e.id
}

async fn publish(store: &SqliteStore, collection: &str, id: &str) {
    let e = store.get_entry(collection, "", Lookup::Id(id)).await.unwrap().unwrap();
    store
        .publish(Publish {
            collection: collection.into(),
            id: id.into(),
            locale: String::new(),
            expected_rev: e.rev,
            by: "ann".into(),
            at: hazel_cms_core::time::now(),
            derived: doc(&e.data, "title"),
            md: None,
            shared: Default::default(),
        })
        .await
        .unwrap();
}

async fn found(store: &SqliteStore, collections: &[&str], state: &'static str, expr: &str) -> Vec<String> {
    let hits = store
        .search(&SearchQuery {
            parts: vec![SearchPart {
                expr: expr.into(),
                collections: collections.iter().map(|c| c.to_string()).collect(),
            }],
            state,
            locale: Some(String::new()),
            fallback: None,
            limit: 50,
            offset: 0,
        })
        .await
        .unwrap();
    let mut ids: Vec<String> = hits.into_iter().map(|h| h.entry_id).collect();
    ids.sort();
    ids
}

async fn open(dir: &tempfile::TempDir) -> SqliteStore {
    let store = SqliteStore::open(&dir.path().join("cms.db")).await.unwrap();
    store.migrate().await.unwrap();
    store
}

/// Rows of the index, and rows of the table that knows them.
async fn rows(store: &SqliteStore) -> (i64, i64) {
    let count = async |sql: &'static str| sqlx::query_scalar(sql).fetch_one(store.pool()).await.unwrap();
    (
        count("SELECT COUNT(*) FROM hazel_search").await,
        count("SELECT COUNT(*) FROM hazel_search_docs").await,
    )
}

#[tokio::test]
async fn a_search_stays_in_its_collections_and_copy() {
    for (mode, tokenizer) in [("default", "unicode61 remove_diacritics 2"), ("trigram", "trigram")] {
        let dir = tempfile::tempdir().unwrap();
        let store = open(&dir).await;
        assert!(store.configure_search(mode, tokenizer).await.unwrap());
        let a = page(&store, "wiki~ann", "one", "zebra crossing", None).await;
        let b = page(&store, "notes~ann", "one", "zebra stripes", None).await;
        publish(&store, "notes~ann", &b).await;
        let zebra = "\"zebra\"";
        assert_eq!(
            found(&store, &["wiki~ann"], "draft", zebra).await,
            std::slice::from_ref(&a),
            "{mode}"
        );
        assert_eq!(
            found(&store, &["notes~ann"], "draft", zebra).await,
            std::slice::from_ref(&b),
            "{mode}"
        );
        assert_eq!(
            found(&store, &["wiki~ann"], "published", zebra).await,
            [""; 0],
            "{mode}"
        );
        assert_eq!(
            found(&store, &["notes~ann"], "published", zebra).await,
            std::slice::from_ref(&b),
            "{mode}"
        );
        assert_eq!(
            found(&store, &["wiki~ann", "notes~ann"], "draft", zebra).await,
            [a, b],
            "{mode}"
        );
        assert_eq!(
            found(&store, &["wiki~ann"], "draft", "\"stripes\"").await,
            [""; 0],
            "{mode}"
        );
        // Two words, as the CMS joins them.
        assert_eq!(
            found(&store, &["notes~ann"], "draft", "\"stripes\" \"zebra\"")
                .await
                .len(),
            1,
            "{mode}"
        );
    }
}

#[tokio::test]
async fn the_index_follows_saves_and_deletes() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(&dir).await;
    let id = page(&store, "pages", "one", "zebra", None).await;
    publish(&store, "pages", &id).await;
    assert_eq!(rows(&store).await, (2, 2));
    publish(&store, "pages", &id).await;
    assert_eq!(rows(&store).await, (2, 2));
    let at = hazel_cms_core::time::now();
    store.unpublish_entry("pages", &id, "", "ann", &at).await.unwrap();
    assert_eq!(rows(&store).await, (1, 1));
    store
        .delete_entry(deletion("pages", &id, None, "ann", &at))
        .await
        .unwrap();
    assert_eq!(rows(&store).await, (0, 0));

    let space = Space {
        id: "sp".into(),
        scope: "s-x".into(),
        name: "Team".into(),
        created_by: "ann".into(),
        created_at: at.clone(),
        updated_at: at.clone(),
    };
    let owner = SpaceMember {
        user_id: "ann".into(),
        role: hazel_cms_core::SpaceRole::Owner,
        name: None,
        added_by: "ann".into(),
        added_at: at,
    };
    store.create_space(&space, &owner).await.unwrap();
    let up = page(&store, "wiki~s-x", "up", "zebra", None).await;
    page(&store, "wiki~s-x", "down", "zebra", Some(&up)).await;
    page(&store, "wiki~ann", "mine", "zebra", None).await;
    assert_eq!(store.count_space("s-x").await.unwrap(), (2, 0));
    store.delete_space("s-x").await.unwrap();
    assert_eq!(rows(&store).await, (1, 1));
    assert_eq!(found(&store, &["wiki~s-x"], "draft", "\"zebra\"").await, [""; 0]);
    let revisions: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM hazel_revisions")
        .fetch_one(store.pool())
        .await
        .unwrap();
    assert_eq!(revisions, 1);
}

/// A server that is stopped while it rebuilds the index does so again at the next start.
#[tokio::test]
async fn an_index_that_was_not_finished_is_made_again() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(&dir).await;
    let configure = async || {
        store
            .configure_search("german", "unicode61 remove_diacritics 2")
            .await
            .unwrap()
    };
    assert!(configure().await);
    assert!(configure().await, "not finished yet");
    store.search_rebuilt("german").await.unwrap();
    assert!(!configure().await);
}

/// The index holds titles by the field they came from. Another title field shows at once, before a reindex.
#[tokio::test]
async fn a_tree_shows_the_title_field_it_is_asked_for() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(&dir).await;
    let up = page(&store, "pages", "up", "", None).await;
    let down = page(&store, "pages", "down", "", Some(&up)).await;
    publish(&store, "pages", &up).await;
    for source in [Source::Draft, Source::Published] {
        for (field, title) in [
            (Some("title"), Some("Title of up")),
            (Some("label"), Some("Label of up")),
            (None, None),
        ] {
            let nodes = store.tree_nodes("pages", &[], source, field).await.unwrap();
            assert_eq!(nodes.len(), 2);
            let above = store.ancestors("pages", &down, &[], source, field).await.unwrap();
            assert_eq!(above.len(), 1);
            assert_eq!(above[0].id, up);
            assert_eq!(above[0].title.as_deref(), title);
            assert!(above[0].published);
            assert_eq!(nodes.iter().find(|n| n.id == up), Some(&above[0]));
        }
    }
}

/// The way up from a page: root first, and in the copy that is read.
#[tokio::test]
async fn ancestors_come_root_first() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(&dir).await;
    let a = page(&store, "pages", "a", "", None).await;
    let b = page(&store, "pages", "b", "", Some(&a)).await;
    let c = page(&store, "pages", "c", "", Some(&b)).await;
    page(&store, "pages", "other", "", Some(&a)).await;
    let above = async |id: &str, source| -> Vec<String> {
        let up = store.ancestors("pages", id, &[], source, Some("title")).await.unwrap();
        up.into_iter().map(|n| n.slug).collect()
    };
    assert_eq!(above(&c, Source::Draft).await, ["a", "b"]);
    assert_eq!(above(&a, Source::Draft).await, [""; 0]);
    assert_eq!(above("unknown", Source::Draft).await, [""; 0]);

    for id in [&a, &b, &c] {
        publish(&store, "pages", id).await;
    }
    for (id, parent_id) in [(&b, None), (&a, Some(b.clone()))] {
        let e = store.get_entry("pages", "", Lookup::Id(id)).await.unwrap().unwrap();
        store
            .move_entry(EntryMove {
                collection: "pages".into(),
                id: id.clone(),
                locale: String::new(),
                expected_rev: Some(e.rev),
                parent_id,
                after: None,
                by: "ann".into(),
                at: hazel_cms_core::time::now(),
                revision: RevisionMeta::default(),
            })
            .await
            .unwrap();
    }
    assert_eq!(above(&c, Source::Draft).await, ["b"]);
    assert_eq!(above(&c, Source::Published).await, ["a", "b"]);
    publish(&store, "pages", &b).await;
    assert_eq!(above(&c, Source::Published).await, ["b"]);
}

/// Many more people save than there are connections, and others read meanwhile.
#[tokio::test(flavor = "multi_thread")]
async fn saves_take_turns_and_reads_go_on() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(open(&dir).await);
    let saves: Vec<_> = (0..60)
        .map(|i| {
            let store = store.clone();
            tokio::spawn(async move { page(&store, "pages", &format!("p{i}"), "zebra", None).await })
        })
        .collect();
    let reads: Vec<_> = (0..60)
        .map(|_| {
            let store = store.clone();
            tokio::spawn(async move {
                store
                    .tree_nodes("pages", &[], Source::Draft, Some("title"))
                    .await
                    .unwrap()
            })
        })
        .collect();
    for r in reads {
        r.await.unwrap();
    }
    for s in saves {
        s.await.unwrap();
    }
    assert_eq!(rows(&store).await, (60, 60));
}

/// What is stored about entries, without the numbers of rows in the index.
async fn stored(store: &SqliteStore) -> Vec<String> {
    let mut all = Vec::new();
    for sql in [
        "SELECT json_array(id, locale, slug, status, data, published, rev, published_rev, parent_id, position, path, \
         published_slug, published_parent_id, published_path, published_md, updated_by) FROM hazel_entries ORDER BY id",
        "SELECT json_array(entry_id, rev, data, slug, parent_id, published) FROM hazel_revisions ORDER BY entry_id, rev",
        "SELECT json_array(source_id, target_id, field, state, locale) FROM hazel_links ORDER BY 1",
        "SELECT json_array(d.entry_id, d.locale, d.state, d.collection, d.title, d.title_field, s.title, s.lead, s.body, \
         s.scope_idx, s.title_idx, s.lead_idx, s.body_idx) \
         FROM hazel_search_docs d LEFT JOIN hazel_search s ON s.rowid = d.id ORDER BY 1",
    ] {
        let found: Vec<String> = sqlx::query_scalar(sql).fetch_all(store.pool()).await.unwrap();
        all.extend(found);
    }
    all
}

#[tokio::test]
async fn saving_and_publishing_at_once_stores_the_same_as_one_after_the_other() {
    let (dir, other_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (at_once, in_turn) = (open(&dir).await, open(&other_dir).await);
    let with = || PublishWith {
        md: Some("{}".into()),
        shared: Default::default(),
    };
    let link = |to: &str, field: &str| LinkRow {
        target_id: to.into(),
        field: field.into(),
    };
    for (store, one_step) in [(&at_once, true), (&in_turn, false)] {
        let publish = async |id: &str, rev: i64, derived: Derived| {
            if one_step {
                return;
            }
            let p = Publish {
                collection: "wiki".into(),
                id: id.into(),
                locale: String::new(),
                expected_rev: rev,
                by: "ann".into(),
                at: "2027-01-01T00:00:00.000Z".into(),
                derived,
                md: with().md,
                shared: Default::default(),
            };
            store.publish(p).await.unwrap();
        };
        for (id, parent) in [("a", None), ("b", Some("a"))] {
            let data = json!({ "title": id, "body": "first words" })
                .as_object()
                .unwrap()
                .clone();
            let mut derived = doc(&data, "title");
            // One of them twice: it is kept once.
            derived.links = vec![link("b", "body"), link("a", "body"), link("b", "body")];
            let new = NewEntry {
                locale: String::new(),
                id: id.into(),
                collection: "wiki".into(),
                slug: Some(id.into()),
                derived: derived.clone(),
                data,
                tree: true,
                parent_id: parent.map(str::to_owned),
                page_type: None,
                by: "ann".into(),
                at: "2027-01-01T00:00:00.000Z".into(),
                revision: RevisionMeta::default(),
                publish: one_step.then(with),
            };
            let e = store.create_entry(new).await.unwrap();
            assert_eq!(e.published.is_some(), one_step);
            publish(id, 1, derived).await;
        }
        let data = json!({ "title": "A", "body": "second words" })
            .as_object()
            .unwrap()
            .clone();
        let mut derived = doc(&data, "title");
        derived.links = vec![link("b", "more")];
        let update = EntryUpdate {
            collection: "wiki".into(),
            id: "a".into(),
            locale: String::new(),
            expected_rev: Some(1),
            data,
            slug: Some("new".into()),
            tree: true,
            parent_id: None,
            page_type: None,
            shared: Default::default(),
            retyped: vec![],
            by: "ann".into(),
            at: "2027-01-01T00:00:00.000Z".into(),
            revision: RevisionMeta::default(),
            derived: derived.clone(),
            publish: one_step.then(with),
        };
        let e = store.update_entry(update).await.unwrap();
        assert_eq!(e.path.as_deref(), Some("new"));
        publish("a", 2, derived).await;

        let b = store.get_entry("wiki", "", Lookup::Id("b")).await.unwrap().unwrap();
        assert_eq!(b.published_path.as_deref(), Some("new/b"));
        for state in ["draft", "published"] {
            assert_eq!(found(store, &["wiki"], state, "first").await, ["b"]);
            assert_eq!(found(store, &["wiki"], state, "second").await, ["a"]);
        }
        assert_eq!(rows(store).await, (4, 4));
        // Fails when the index has words of a text that is no longer there.
        sqlx::query("INSERT INTO hazel_search (hazel_search) VALUES ('integrity-check')")
            .execute(store.pool())
            .await
            .unwrap();
    }
    let all = stored(&at_once).await;
    // 2 entries, 3 revisions, 2 links of `b` and 1 of `a` in both copies, 4 texts.
    assert_eq!(all.len(), 2 + 3 + 6 + 4, "{all:#?}");
    assert_eq!(all, stored(&in_turn).await);
}

#[tokio::test]
async fn tidying_up_the_index_leaves_few_pieces_and_finds_the_same() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(&dir).await;
    for i in 0..60 {
        let data = json!({ "title": format!("Page {i}"), "body": format!("common words and number{i}") });
        let data = data.as_object().unwrap().clone();
        let new = NewEntry {
            locale: String::new(),
            id: format!("p{i:02}"),
            collection: "wiki".into(),
            slug: Some(format!("p{i}")),
            derived: doc(&data, "title"),
            data,
            tree: true,
            parent_id: None,
            page_type: None,
            by: "ann".into(),
            at: "2027-01-01T00:00:00.000Z".into(),
            revision: RevisionMeta::default(),
            publish: None,
        };
        store.create_entry(new).await.unwrap();
    }
    let pieces = async || -> i64 {
        sqlx::query_scalar("SELECT count(DISTINCT segid) FROM hazel_search_idx")
            .fetch_one(store.pool())
            .await
            .unwrap()
    };
    let (before, all) = (pieces().await, found(&store, &["wiki"], "draft", "common").await);
    assert!(before > 5, "{before}");
    store.tidy_search().await.unwrap();
    let after = pieces().await;
    assert!(after < 5, "{after}");
    assert_eq!(found(&store, &["wiki"], "draft", "common").await, all);
    assert_eq!(found(&store, &["wiki"], "draft", "number7").await, ["p07"]);
    // With nothing left to do, it does nothing.
    let config = "SELECT count(*) FROM hazel_search_config WHERE k = 'usermerge' AND v = 2";
    let once: i64 = sqlx::query_scalar(config).fetch_one(store.pool()).await.unwrap();
    assert_eq!(once, 1);
    store.tidy_search().await.unwrap();
    assert_eq!(pieces().await, after);
}
