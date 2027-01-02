//! The trash: deleted entries come back with their id, history and place, or go for good.

mod common;

use axum::Router;
use common::*;
use hazel_cms::{Cms, CmsBuilder, Database, Media, Model};
use http::{Method, StatusCode};
use serde_json::{Value, json};

const PAGES: &str = "
kind: tree
title_field: title
slug_field: slug
fields:
  title: { type: string, required: true }
  slug: { type: string }
  body: { type: string, x-cms-widget: markdown, x-cms-search: true }
";

const TYPED: &str = "
kind: tree
title_field: title
slug_field: slug
fields:
  title: { type: string, required: true }
  slug: { type: string }
types:
  section: { label: Section, fields: {}, children: [step] }
  step: { label: Step, fields: {} }
root_types: [section]
";

const LOCAL: &str = "
kind: tree
localized: true
title_field: title
slug_field: slug
fields:
  title: { type: string, required: true }
  slug: { type: string }
  owner: { type: string, x-cms-localized: false }
";

const POSTS: &str = "
title_field: title
slug_field: slug
fields:
  title: { type: string, required: true }
  slug: { type: string }
  cover: { type: string, x-cms-media: 'image/*' }
";

const SHORT: &str = "
title_field: title
slug_field: slug
fields:
  title: { type: string, required: true }
  slug: { type: string, maxLength: 7 }
";

struct Site {
    cms: Cms,
    app: Router,
    _dir: tempfile::TempDir,
}

async fn site(set: impl FnOnce(CmsBuilder) -> CmsBuilder) -> Site {
    let dir = tempfile::tempdir().unwrap();
    let models = [
        ("pages", PAGES),
        ("typed", TYPED),
        ("local", LOCAL),
        ("posts", POSTS),
        ("short", SHORT),
    ];
    let builder = Cms::builder()
        .models(models.map(|(n, y)| Model::from_yaml(n, y).unwrap()).to_vec())
        .locales(["en", "de"])
        .database(Database::path(dir.path().join("cms.db")))
        .media(Media::fs(dir.path().join("media")))
        .identity(TestIdentity);
    let cms = set(builder).build().await.unwrap();
    Site {
        app: cms.router(),
        cms,
        _dir: dir,
    }
}

const ANN: [(&str, &str); 2] = [("x-test-user", "ann"), ("x-test-role", "author")];
const BEN: [(&str, &str); 2] = [("x-test-user", "ben"), ("x-test-role", "author")];
const VIEWER: [(&str, &str); 2] = [("x-test-user", "vic"), ("x-test-role", "viewer")];

fn at(collection: &str, rest: &str) -> String {
    format!("/admin/api/collections/{collection}/{rest}")
}

impl Site {
    async fn ok(&self, method: Method, uri: &str, body: Option<Value>) -> Value {
        let r = send(&self.app, method, uri, body, &[]).await;
        assert!(r.status.is_success(), "{uri}: {} {}", r.status, r.body);
        r.body
    }

    async fn create(&self, collection: &str, body: Value) -> String {
        let e = self.ok(Method::POST, &at(collection, "entries"), Some(body)).await;
        e["id"].as_str().unwrap().to_owned()
    }

    /// Deletes an entry and returns the id it has in the trash.
    async fn delete(&self, collection: &str, entry: &str) -> String {
        let sep = if entry.contains('?') { '&' } else { '?' };
        self.ok(
            Method::DELETE,
            &at(collection, &format!("entries/{entry}{sep}force=true")),
            None,
        )
        .await;
        self.trash(collection).await[0]["id"].as_str().unwrap().to_owned()
    }

    async fn trash(&self, collection: &str) -> Vec<Value> {
        let r = self.ok(Method::GET, &at(collection, "trash"), None).await;
        r["items"].as_array().unwrap().clone()
    }

    async fn restore(&self, collection: &str, id: &str, body: Option<Value>) -> Res {
        let uri = at(collection, &format!("trash/{id}/restore"));
        send(&self.app, Method::POST, &uri, body, &[]).await
    }
}

#[tokio::test]
async fn a_page_comes_back_with_its_history_place_and_links() {
    let s = site(|b| b).await;
    let guides = s.create("pages", json!({ "data": { "title": "Guides" } })).await;
    let mut ids = vec![];
    for title in ["One", "Two", "Three"] {
        let body = json!({ "data": { "title": title, "body": "first words" }, "parent_id": guides });
        ids.push(s.create("pages", body).await);
    }
    let two = &ids[1];
    let page = at("pages", &format!("entries/{two}"));
    s.ok(Method::POST, &format!("{page}/publish"), None).await;
    let edit = json!({ "data": { "body": "second words" }, "message": "Better" });
    s.ok(Method::PATCH, &page, Some(edit)).await;
    let link = json!({ "data": { "title": "Index", "body": format!("See [two](entry:{two}).") } });
    s.create("pages", link).await;

    let item = s.delete("pages", two).await;
    assert_eq!(get(&s.app, &page).await.status, StatusCode::NOT_FOUND);
    let public = "/api/v1/pages/by-path?path=guides/two";
    assert_eq!(get(&s.app, public).await.status, StatusCode::NOT_FOUND);
    let found = get(&s.app, "/admin/api/search?q=second").await.body;
    assert_eq!(found["items"], json!([]));
    let t = &s.trash("pages").await[0];
    assert_eq!((&t["title"], &t["path"]), (&json!("Two"), &json!("guides/two")), "{t}");
    assert_eq!((&t["entry_id"], &t["was_published"]), (&json!(two), &json!(true)));
    assert_eq!(
        (&t["deleted_by"], &t["parent_missing"]),
        (&json!("tester"), &json!(false))
    );
    let (deleted, purged) = (t["deleted_at"].as_str().unwrap(), t["purge_at"].as_str().unwrap());
    assert_eq!(
        hazel_cms_core::time::after(deleted, 30 * 86_400).as_deref(),
        Some(purged)
    );

    let r = s.restore("pages", &item, None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!((&r.body["id"], &r.body["path"]), (&json!(two), &json!("guides/two")));
    assert_eq!((&r.body["status"], &r.body["rev"]), (&json!("draft"), &json!(3)));
    assert_eq!(r.body["data"]["body"], "second words");
    assert_eq!(s.trash("pages").await, Vec::<Value>::new());
    // Nothing goes online by itself.
    assert_eq!(get(&s.app, public).await.status, StatusCode::NOT_FOUND);

    let history = s.ok(Method::GET, &format!("{page}/revisions"), None).await;
    let of = |k: &str| -> Vec<Value> {
        history["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r[k].clone())
            .collect()
    };
    assert_eq!(of("rev"), [3, 2, 1]);
    assert_eq!(
        of("message"),
        [json!("Restored from the trash"), json!("Better"), Value::Null]
    );
    assert_eq!(of("published"), [false, false, true]);
    let first = s.ok(Method::GET, &format!("{page}/revisions/1"), None).await;
    assert_eq!(first["data"]["body"], "first words");

    // Between the pages it was between, found, and linked from where it was.
    let tree = s.ok(Method::GET, &at("pages", "tree"), None).await;
    let mut under: Vec<&Value> = tree["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|n| n["parent_id"] == json!(guides))
        .collect();
    under.sort_by_key(|n| n["position"].as_str().unwrap().to_owned());
    let titles: Vec<&Value> = under.iter().map(|n| &n["title"]).collect();
    assert_eq!(titles, ["One", "Two", "Three"]);
    let found = get(&s.app, "/admin/api/search?q=second").await.body;
    assert_eq!(found["items"][0]["id"], json!(two), "{found}");
    let links = s.ok(Method::GET, &format!("{page}/backlinks"), None).await;
    assert_eq!(links["items"][0]["title"], "Index", "{links}");

    // The recent changes say what happened.
    let changes = s
        .ok(Method::GET, "/admin/api/changes?collections=pages&limit=2", None)
        .await;
    let change = |i: usize| (&changes["items"][i]["op"], &changes["items"][i]["message"]);
    assert_eq!(change(0), (&json!("create"), &json!("Restored from the trash")));
    assert_eq!(change(1).0, "delete");
    assert_eq!(changes["items"][1]["exists"], true);

    // It is not there twice.
    let again = s.restore("pages", &item, None).await;
    assert_eq!(again.status, StatusCode::NOT_FOUND, "{}", again.body);
}

#[tokio::test]
async fn a_slug_that_was_taken_meanwhile_gets_a_number() {
    let s = site(|b| b).await;
    let body = || json!({ "data": { "title": "Hello" } });
    for collection in ["posts", "pages"] {
        let old = s.create(collection, body()).await;
        let item = s.delete(collection, &old).await;
        s.create(collection, body()).await;
        let r = s.restore(collection, &item, None).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        assert_eq!(r.body["id"], json!(old));
        assert_eq!(r.body["data"]["slug"], "hello-2", "{}", r.body);
    }
    // Within the length the content type allows.
    for (title, slug) in [("Opening", "openi-2"), ("Open ag", "open-2")] {
        let body = json!({ "data": { "title": title } });
        let old = s.create("short", body.clone()).await;
        let item = s.delete("short", &old).await;
        s.create("short", body).await;
        let r = s.restore("short", &item, None).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        assert_eq!(r.body["data"]["slug"], slug);
        let uri = at("short", &format!("entries/{old}"));
        s.ok(Method::PATCH, &uri, Some(json!({ "data": { "title": "Again" } })))
            .await;
    }
}

#[tokio::test]
async fn a_page_whose_parent_is_gone_goes_to_the_top_or_where_one_says() {
    let s = site(|b| b).await;
    let parent = s.create("pages", json!({ "data": { "title": "Parent" } })).await;
    let other = s.create("pages", json!({ "data": { "title": "Other" } })).await;
    let mut items = vec![];
    for title in ["A", "B"] {
        let id = s
            .create("pages", json!({ "data": { "title": title }, "parent_id": parent }))
            .await;
        items.push(s.delete("pages", &id).await);
    }
    let parent_item = s.delete("pages", &parent).await;
    assert!(s.trash("pages").await[1..].iter().all(|t| t["parent_missing"] == true));

    let r = s.restore("pages", &items[0], None).await;
    assert_eq!((&r.body["parent_id"], &r.body["path"]), (&Value::Null, &json!("a")));
    let r = s
        .restore("pages", &items[1], Some(json!({ "parent_id": "nope" })))
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    let r = s.restore("pages", &items[1], Some(json!({ "parent_id": other }))).await;
    assert_eq!(r.body["path"], "other/b", "{}", r.body);
    assert_eq!(s.restore("pages", &parent_item, None).await.status, StatusCode::OK);

    // Where page types say what goes where, a step cannot go to the top; with its section back, it can come back.
    let typed = |title: &str, ty: &str, parent: Option<&str>| json!({ "data": { "title": title }, "type": ty, "parent_id": parent });
    let section = s.create("typed", typed("Setup", "section", None)).await;
    let step = s.create("typed", typed("Open it", "step", Some(&section))).await;
    let step = s.delete("typed", &step).await;
    let section = s.delete("typed", &section).await;
    let r = s.restore("typed", &step, None).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.body["errors"][0]["path"], "/parent_id", "{}", r.body);
    assert_eq!(s.restore("typed", &section, None).await.status, StatusCode::OK);
    let r = s.restore("typed", &step, None).await;
    assert_eq!(
        (&r.body["path"], &r.body["type"]),
        (&json!("setup/open-it"), &json!("step"))
    );
}

#[tokio::test]
async fn each_language_comes_back_on_its_own() {
    let s = site(|b| b).await;
    let id = s
        .create("local", json!({ "data": { "title": "Plan", "owner": "Ann" } }))
        .await;
    let entry = at("local", &format!("entries/{id}"));
    s.ok(
        Method::POST,
        &format!("{entry}/translations"),
        Some(json!({ "locale": "de" })),
    )
    .await;
    let child = s
        .create("local", json!({ "data": { "title": "Child" }, "parent_id": id }))
        .await;
    let de = json!({ "data": { "title": "Der Plan", "slug": "der-plan" } });
    s.ok(Method::PATCH, &format!("{entry}?locale=de"), Some(de)).await;

    // The first language's row is the one that subpages point at.
    let item = s.delete("local", &format!("{id}?locale=en")).await;
    let t = &s.trash("local").await[0];
    assert_eq!((&t["locale"], &t["title"]), (&json!("en"), &json!("Plan")));
    s.ok(
        Method::PATCH,
        &format!("{entry}?locale=de"),
        Some(json!({ "data": { "owner": "Ben" } })),
    )
    .await;
    let r = s.restore("local", &item, None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!((&r.body["id"], &r.body["locale"]), (&json!(id), &json!("en")));
    assert_eq!(
        r.body["data"],
        json!({ "title": "Plan", "slug": "plan", "owner": "Ben" }),
        "what the languages share is as it is now"
    );
    let langs: Vec<&Value> = r.body["locales"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| &l["locale"])
        .collect();
    assert_eq!(langs, ["de", "en"]);
    let history = |l: &str| format!("{entry}/revisions?locale={l}");
    let en = s.ok(Method::GET, &history("en"), None).await;
    assert_eq!(en["items"].as_array().unwrap().len(), 2, "{en}");
    let de = s.ok(Method::GET, &history("de"), None).await;
    assert_eq!(de["items"].as_array().unwrap().len(), 3, "{de}");
    let c = s.ok(Method::GET, &at("local", &format!("entries/{child}")), None).await;
    assert_eq!(c["path"], "plan/child");

    // A language that was started again stays; the old one can wait or go.
    let item = s.delete("local", &format!("{id}?locale=de")).await;
    s.ok(
        Method::POST,
        &format!("{entry}/translations"),
        Some(json!({ "locale": "de" })),
    )
    .await;
    let r = s.restore("local", &item, None).await;
    assert_eq!(
        (r.status, &r.body["code"]),
        (StatusCode::CONFLICT, &json!("entry_exists"))
    );
    assert_eq!(s.trash("local").await.len(), 1);
}

#[tokio::test]
async fn people_find_in_the_trash_what_they_may_delete() {
    let s = site(|b| b).await;
    let mut entries = vec![];
    for who in [&ANN, &BEN] {
        let body = json!({ "data": { "title": format!("By {}", who[0].1) } });
        let r = send(&s.app, Method::POST, &at("posts", "entries"), Some(body), who).await;
        entries.push(r.body["id"].as_str().unwrap().to_owned());
    }
    let body = json!({ "data": { "title": "Online" } });
    let r = send(&s.app, Method::POST, &at("posts", "entries"), Some(body), &ANN).await;
    let online = r.body["id"].as_str().unwrap().to_owned();
    s.ok(Method::POST, &at("posts", &format!("entries/{online}/publish")), None)
        .await;
    let hers = s.delete("posts", &entries[0]).await;
    let his = s.delete("posts", &entries[1]).await;
    let online = s.delete("posts", &online).await;
    assert_eq!(s.trash("posts").await.len(), 3);

    let r = send(&s.app, Method::GET, &at("posts", "trash"), None, &ANN).await;
    let items = r.body["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{}", r.body);
    assert_eq!(items[0]["id"], json!(hers));
    let r = send(&s.app, Method::GET, &at("posts", "trash"), None, &VIEWER).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    for (id, who, method, status) in [
        (&his, &ANN, "restore", StatusCode::FORBIDDEN),
        (&his, &ANN, "delete", StatusCode::FORBIDDEN),
        (&online, &ANN, "restore", StatusCode::FORBIDDEN),
        (&hers, &VIEWER, "restore", StatusCode::FORBIDDEN),
        (&hers, &VIEWER, "delete", StatusCode::FORBIDDEN),
        (&hers, &ANN, "restore", StatusCode::OK),
        (&his, &BEN, "delete", StatusCode::NO_CONTENT),
        (&his, &BEN, "delete", StatusCode::NOT_FOUND),
    ] {
        let (method, uri) = match method {
            "restore" => (Method::POST, format!("trash/{id}/restore")),
            _ => (Method::DELETE, format!("trash/{id}")),
        };
        let r = send(&s.app, method, &at("posts", &uri), None, who).await;
        assert_eq!(r.status, status, "{uri} as {who:?}: {}", r.body);
    }
    // Under another collection's address it is not there.
    let r = s.restore("pages", &online, None).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    // Whoever restores it, it stays its author's.
    let r = s.restore("posts", &online, None).await;
    assert_eq!(
        (&r.body["created_by"], &r.body["updated_by"]),
        (&json!("ann"), &json!("tester"))
    );
}

#[tokio::test]
async fn the_trash_is_read_page_by_page() {
    let s = site(|b| b).await;
    for n in 0..5 {
        let id = s
            .create("posts", json!({ "data": { "title": format!("Post {n}") } }))
            .await;
        s.delete("posts", &id).await;
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    }
    let mut seen = vec![];
    let mut next = String::new();
    loop {
        let uri = at("posts", &format!("trash?limit=2{next}"));
        let page = s.ok(Method::GET, &uri, None).await;
        seen.extend(page["items"].as_array().unwrap().iter().map(|t| t["title"].clone()));
        match page["next"].as_str() {
            Some(n) => next = format!("&before={n}"),
            None => break,
        }
    }
    assert_eq!(seen, ["Post 4", "Post 3", "Post 2", "Post 1", "Post 0"]);
    let r = get(&s.app, &at("posts", "trash?limit=0")).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

/// How often the cleanup has to look until a file goes: once to note it, once to delete it.
async fn cleaned(cms: &Cms) -> usize {
    cms.delete_unused_media().await;
    cms.delete_unused_media().await
}

#[tokio::test]
async fn what_is_due_goes_for_good_and_then_its_files() {
    let s = site(|b| b.delete_unused_media_after(Some(std::time::Duration::ZERO))).await;
    let file = upload(&s.app, "a.png", "image/png", &png(1, 1, 0), None, &[]).await;
    let body = json!({ "data": { "title": "Hello", "cover": file.body["id"] } });
    let id = s.create("posts", body).await;
    let item = s.delete("posts", &id).await;
    assert_eq!(cleaned(&s.cms).await, 0, "a post in the trash uses its files");
    let r = s.restore("posts", &item, None).await;
    assert_eq!(r.body["data"]["cover"], file.body["id"]);

    s.delete("posts", &id).await;
    let store = s.cms.store();
    assert_eq!(
        store.prune_trash(&hazel_cms_core::time::from_now(-60)).await.unwrap(),
        0
    );
    assert_eq!(store.prune_trash(&hazel_cms_core::time::from_now(60)).await.unwrap(), 1);
    assert_eq!(s.trash("posts").await, Vec::<Value>::new());
    assert_eq!(cleaned(&s.cms).await, 1);

    // Without a time, only people empty it.
    let s = site(|b| b.trash_days(0)).await;
    let id = s.create("posts", json!({ "data": { "title": "Hello" } })).await;
    s.delete("posts", &id).await;
    assert_eq!(s.trash("posts").await[0]["purge_at"], Value::Null);
}

/// The history in the trash has the same columns as any other, or a restore would lose something.
#[tokio::test]
async fn the_trash_keeps_all_of_a_revision() {
    let store = hazel_cms_store::SqliteStore::memory().await.unwrap();
    hazel_cms_store::Store::migrate(&store).await.unwrap();
    let mut columns = vec![];
    for table in ["hazel_revisions", "hazel_trash_revisions"] {
        let mut names: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info(?)")
            .bind(table)
            .fetch_all(store.pool())
            .await
            .unwrap();
        names.retain(|n| !["entry_id", "trash_id"].contains(&n.as_str()));
        names.sort();
        columns.push(names);
    }
    assert_eq!(columns[0], columns[1]);
}

#[tokio::test]
async fn a_file_that_a_deleted_entry_uses_stays_until_the_entry_is_gone() {
    let s = site(|b| b).await;
    let m = upload(&s.app, "a.png", "image/png", &png(1, 1, 0), None, &[])
        .await
        .body;
    let file = format!("/admin/api/media/{}", m["id"].as_str().unwrap());
    let post = json!({ "data": { "title": "Hello", "cover": m["id"] } });
    let id = s.create("posts", post.clone()).await;
    let item = s.delete("posts", &id).await;

    let uses = json!([{ "collection": "posts", "id": id, "title": "Hello", "published": false, "trashed": true }]);
    assert_eq!(get(&s.app, &format!("{file}/usage")).await.body["items"], uses);
    let r = send(&s.app, Method::DELETE, &file, None, &[]).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    assert_eq!(r.body["uses"], uses);
    assert!(
        r.body["message"].as_str().unwrap().contains("in the trash"),
        "{}",
        r.body
    );

    // So the entry can be restored, and saved.
    let r = s.restore("posts", &item, None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let edit = json!({ "data": { "title": "Hello again" } });
    s.ok(Method::PATCH, &at("posts", &format!("entries/{id}")), Some(edit))
        .await;

    let item = s.delete("posts", &id).await;
    s.ok(Method::DELETE, &at("posts", &format!("trash/{item}")), None).await;
    s.ok(Method::DELETE, &file, None).await;
}
