//! Reading without editing: what is published, for everyone. Those who may edit a page of a space find the
//! draft in the editor; those who only read there never learn of one.

mod common;

use axum::Router;
use common::*;
use hazel_cms::{Role, SpaceRole};
use http::{Method, StatusCode};
use serde_json::{Value, json};

const WIKI: &str = "
kind: tree
spaces: true
localized: true
title_field: title
slug_field: slug
x-cms-url: '/w/{space}/{path}'
x-cms-missing-url: '#missing'
x-cms-share-url: '/s/{id}'
fields:
  title: { type: string, required: true }
  slug: { type: string }
  cover: { type: string, x-cms-media: 'image/*' }
  body: { type: string, x-cms-widget: markdown, x-cms-search: true }
";

/// In everything that is not published.
const SECRET: &str = "secretword";

type Who = [(&'static str, &'static str); 2];
const ANN: Who = [("x-test-user", "ann"), ("x-test-role", "viewer")];
const BEN: Who = [("x-test-user", "ben"), ("x-test-role", "viewer")];

struct Fixture {
    cms: hazel_cms::Cms,
    app: Router,
    /// Ann's; Ben only reads it.
    space: String,
    dir: tempfile::TempDir,
}

async fn build(dir: &std::path::Path) -> hazel_cms::Cms {
    hazel_cms::Cms::builder()
        .models(vec![hazel_cms::Model::from_yaml("wiki", WIKI).unwrap()])
        .locales(["en", "de"])
        .database(hazel_cms::Database::path(dir.join("cms.db")))
        .media(hazel_cms::Media::fs(dir.join("media")))
        .identity(TestIdentity)
        .space_creators(Role::Viewer)
        .build()
        .await
        .unwrap()
}

async fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let cms = build(dir.path()).await;
    let space = cms.create_space("Team", "ann", None).await.unwrap().id;
    cms.add_space_member(&space, "ben", None, SpaceRole::Viewer, "ann")
        .await
        .unwrap();
    Fixture {
        app: cms.router(),
        cms,
        space,
        dir,
    }
}

fn id(v: &Value) -> String {
    v["id"].as_str().unwrap().to_owned()
}

fn ids(list: &Value) -> Vec<String> {
    list["items"].as_array().unwrap().iter().map(id).collect()
}

impl Fixture {
    fn wiki(&self) -> String {
        format!("/admin/api/spaces/{}/collections/wiki", self.space)
    }

    async fn page(&self, data: Value, parent: Option<&str>) -> String {
        let body = json!({ "data": data, "parent_id": parent });
        let r = send(
            &self.app,
            Method::POST,
            &format!("{}/entries", self.wiki()),
            Some(body),
            &ANN,
        )
        .await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
        id(&r.body)
    }

    async fn save(&self, page: &str, data: Value) {
        self.act(Method::PATCH, page, "", Some(json!({ "data": data }))).await;
    }

    async fn act(&self, method: Method, page: &str, what: &str, body: Option<Value>) -> Value {
        let uri = format!("{}/entries/{page}", self.wiki());
        let rev = self.read(&uri, &ANN).await["rev"].to_string();
        let who = [ANN[0], ANN[1], ("if-match", rev.as_str())];
        let r = send(&self.app, method, &format!("{uri}{what}"), body, &who).await;
        assert!(r.status.is_success(), "{uri}{what}: {} {}", r.status, r.body);
        r.body
    }

    async fn publish(&self, page: &str) {
        self.act(Method::POST, page, "/publish", None).await;
    }

    async fn upload(&self, name: &str) -> String {
        let uri = format!("/admin/api/media?space={}", self.space);
        let r = upload_to(&self.app, &uri, name, &png(1, 1, name.len()), &ANN).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
        id(&r.body)
    }

    async fn read(&self, uri: &str, who: &Who) -> Value {
        let r = send(&self.app, Method::GET, uri, None, who).await;
        assert_eq!(r.status, StatusCode::OK, "{uri}: {}", r.body);
        r.body
    }

    async fn status(&self, uri: &str, who: &Who) -> u16 {
        send(&self.app, Method::GET, uri, None, who).await.status.as_u16()
    }
}

#[tokio::test]
async fn everyone_views_the_published_page() {
    let f = fixture().await;
    let view = format!("{}/by-path?path=plan&md=tree", f.wiki());
    let page = f.page(json!({ "title": "Plan", "body": "# One" }), None).await;
    let other = f.page(json!({ "title": "Other" }), None).await;
    for who in [&ANN, &BEN] {
        assert_eq!(f.status(&view, who).await, 404);
    }
    // Who may edit finds it in the tree, as a draft.
    let tree = f.read(&format!("{}/tree", f.wiki()), &ANN).await;
    assert_eq!(tree["items"][0]["status"], "draft");
    f.publish(&page).await;
    f.save(
        &page,
        json!({ "title": "Better plan", "slug": "better", "body": format!("[x](entry:{other}) two") }),
    )
    .await;

    for who in [&ANN, &BEN] {
        let v = f.read(&view, who).await;
        assert_eq!((&v["data"]["title"], &v["path"]), (&json!("Plan"), &json!("plan")));
        assert_eq!(v["md"]["body"]["children"][0]["type"], "heading");
        assert_eq!(f.status(&format!("{}/by-path?path=better", f.wiki()), who).await, 404);
    }
    // Only who may edit it hears that there is more.
    assert_eq!(f.read(&view, &ANN).await["changed"], true);
    for (who, changed) in [(&ANN, true), (&BEN, false)] {
        let tree = f.read(&format!("{}/tree", f.wiki()), who).await;
        assert_eq!(
            (&tree["items"][0]["changed"], &tree["items"][0]["public"]),
            (&json!(changed), &json!(false)),
            "{tree}"
        );
    }
    assert!(f.read(&view, &BEN).await.get("changed").is_none());
    f.publish(&page).await;
    let better = format!("{}/by-path?path=better", f.wiki());
    let v = f.read(&better, &ANN).await;
    assert_eq!((&v["changed"], &v["public"]), (&json!(false), &json!(false)));
    // A link leads to published pages, for the author too.
    assert_eq!(v["links"][&other]["exists"], false);
    f.publish(&other).await;
    let v = f.read(&better, &ANN).await;
    assert_eq!(v["links"][&other]["url"], format!("/w/{}/other", f.space));

    // What a site needs around it: the same, published.
    for (uri, found) in [
        (
            format!("{}/entries/{other}/backlinks?published=true", f.wiki()),
            vec![page.clone()],
        ),
        (
            format!("/admin/api/search?q=two&published=true&space={}", f.space),
            vec![page.clone()],
        ),
    ] {
        assert_eq!(ids(&f.read(&uri, &ANN).await), found, "{uri}");
    }
    f.save(&page, json!({ "body": "three" })).await;
    let search = |q: &str| format!("/admin/api/search?q=three&space={}{q}", f.space);
    assert_eq!(ids(&f.read(&search(""), &ANN).await), std::slice::from_ref(&page));
    assert!(ids(&f.read(&search("&published=true"), &ANN).await).is_empty());
    assert_eq!(f.status(&search("&published=x"), &ANN).await, 400);

    // Only what the spec says.
    let spec = f.read("/admin/api/openapi.json", &ANN).await;
    let schema = json!({ "$ref": "#/components/schemas/WikiPage", "components": spec["components"] });
    let check = jsonschema::validator_for(&schema).unwrap();
    for who in [&ANN, &BEN] {
        let v = f.read(&better, who).await;
        let errors: Vec<String> = check.iter_errors(&v).map(|e| e.to_string()).collect();
        assert!(errors.is_empty(), "{errors:?}");
    }
}

/// Ben reads whatever there is to read, and finds nothing that was not published.
#[tokio::test]
async fn who_only_reads_learns_of_no_draft() {
    let f = fixture().await;
    let s = &f.space;
    let cover = f.upload("cover.png").await;
    let hidden_file = f.upload(&format!("{SECRET}.png")).await;
    let unused = f.upload(&format!("{SECRET}-unused.png")).await;
    let secret = |n: usize| json!({ "title": format!("{SECRET} {n}"), "slug": format!("{SECRET}-{n}"), "body": SECRET, "cover": hidden_file });
    let page = f.page(json!({ "title": "Open", "cover": cover }), None).await;
    let below = f.page(json!({ "title": "Below" }), Some(&page)).await;
    f.publish(&page).await;
    f.publish(&below).await;
    let draft = f
        .page(
            json!({ "title": SECRET, "body": format!("[x](entry:{page})"), "cover": hidden_file }),
            None,
        )
        .await;
    let gone = f.page(json!({ "title": "Gone" }), None).await;
    f.publish(&gone).await;
    f.save(&gone, secret(1)).await;
    f.act(Method::POST, &gone, "/unpublish", None).await;
    let deleted = f.page(json!({ "title": "Deleted" }), None).await;
    f.publish(&deleted).await;
    f.save(&deleted, secret(2)).await;
    f.act(Method::DELETE, &deleted, "", None).await;
    f.act(Method::POST, &page, "/translations", Some(json!({ "locale": "de" })))
        .await;
    f.save(&page, secret(3)).await;

    let wiki = f.wiki();
    // He gets the published page wherever the author gets the draft.
    let e = f.read(&format!("{wiki}/entries/{page}"), &BEN).await;
    assert_eq!(
        (&e["data"]["title"], &e["slug"], &e["path"]),
        (&json!("Open"), &json!("open"), &json!("open"))
    );
    assert_eq!(
        (&e["changed"], &e["rev"], &e["status"]),
        (&json!(false), &json!(1), &json!("published"))
    );
    assert_eq!(e["locales"].as_array().unwrap().len(), 1, "{e}");
    let list = f.read(&format!("{wiki}/entries?sort=title"), &BEN).await;
    assert_eq!(ids(&list), [below.clone(), page.clone()]);
    let tree = f.read(&format!("{wiki}/tree"), &BEN).await;
    assert_eq!(ids(&tree), [page.clone(), below.clone()]);
    let history = f.read(&format!("{wiki}/entries/{page}/revisions"), &BEN).await;
    let revs: Vec<&Value> = history["items"].as_array().unwrap().iter().map(|r| &r["rev"]).collect();
    assert_eq!(revs, [&json!(1)]);
    assert_eq!(f.status(&format!("{wiki}/entries/{page}/revisions/1"), &BEN).await, 200);
    let files = f.read(&format!("/admin/api/media?space={s}"), &BEN).await;
    assert_eq!(ids(&files), std::slice::from_ref(&cover));
    assert_eq!(f.status(&format!("/media/{cover}/cover.png"), &BEN).await, 200);
    let hits = f.read(&format!("/admin/api/search?q=open&space={s}"), &BEN).await;
    assert_eq!(ids(&hits), std::slice::from_ref(&page));

    let linked = format!("/admin/api/linked?ids={draft},{page},{gone},{deleted}&locale=de&space={s}");
    let links = f.read(&linked, &BEN).await;
    assert_eq!(
        links["items"],
        json!([{ "id": page, "collection": "wiki", "title": "Open", "path": "open", "locale": "en" }])
    );
    // The author gets the drafts, in the language asked for where there is one.
    let links = f.read(&linked, &ANN).await;
    let names: Vec<(&Value, &Value)> = links["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| (&i["locale"], &i["title"]))
        .collect();
    assert_eq!(names.len(), 3, "{links}");
    assert!(names.contains(&(&json!("de"), &json!("Open"))), "{links}");
    assert!(names.contains(&(&json!("en"), &json!(SECRET))), "{links}");
    for bad in ["", "?ids=", "?ids=,", "?ids=a-b"] {
        assert_eq!(f.status(&format!("/admin/api/linked{bad}"), &ANN).await, 400);
    }

    for uri in [
        format!("{wiki}/entries/{draft}"),
        format!("{wiki}/entries/{gone}"),
        format!("{wiki}/entries/{draft}/revisions"),
        format!("{wiki}/entries/{draft}/revisions/1"),
        format!("{wiki}/entries/{draft}/backlinks"),
        format!("{wiki}/entries/{page}/revisions/2"),
        format!("{wiki}/entries/{page}?locale=de"),
        format!("{wiki}/tree?root={draft}"),
        format!("{wiki}/by-path?path={SECRET}"),
        format!("/media/{hidden_file}/x.png"),
        format!("/img?url=/media/{hidden_file}/x.png&w=100"),
        format!("/admin/api/media/{hidden_file}"),
        format!("/admin/api/media/{unused}/usage"),
    ] {
        let r = send(&f.app, Method::GET, &uri, None, &BEN).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{uri}: {}", r.body);
        assert!(!r.body.to_string().contains("\"de\""), "{uri}: {}", r.body);
    }
    for uri in [
        format!("{wiki}/entries?limit=100"),
        format!("{wiki}/entries?status=draft"),
        format!("{wiki}/entries?fallback=true&locale=de"),
        format!("{wiki}/tree?published=false"),
        format!("{wiki}/entries/{page}"),
        format!("{wiki}/entries/{page}/revisions"),
        format!("{wiki}/entries/{page}/backlinks"),
        format!("{wiki}/entries/{page}/backlinks?published=false"),
        format!("{wiki}/by-path?path=open&md=tree"),
        format!("/admin/api/changes?space={s}"),
        format!("/admin/api/search?q={SECRET}&space={s}"),
        format!("/admin/api/search?q={SECRET}&published=false&space={s}"),
        format!("/admin/api/media?space={s}&shared=true"),
        format!("/admin/api/media/{cover}/usage"),
        format!("/admin/api/spaces/{s}"),
    ] {
        let said = f.read(&uri, &BEN).await.to_string();
        for word in [SECRET, draft.as_str(), hidden_file.as_str(), unused.as_str()] {
            assert!(!said.contains(word), "{uri} says {word}: {said}");
        }
    }
    // The author finds it, so there was something to hide.
    assert!(
        f.read(&format!("{wiki}/entries?limit=100"), &ANN)
            .await
            .to_string()
            .contains(SECRET)
    );

    // The recent changes tell him what was published, and what went.
    let changes = f.read(&format!("/admin/api/changes?space={s}"), &BEN).await;
    let ops: std::collections::BTreeSet<&str> = changes["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["op"].as_str().unwrap())
        .collect();
    assert_eq!(ops, ["delete", "publish", "unpublish"].into());
}

#[tokio::test]
async fn the_live_stream_tells_readers_what_is_published() {
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    let f = fixture().await;
    let req = http::Request::get(format!("/admin/api/events?space={}", f.space))
        .header(BEN[0].0, BEN[0].1)
        .header(BEN[1].0, BEN[1].1)
        .body(axum::body::Body::empty())
        .unwrap();
    let mut stream = f.app.clone().oneshot(req).await.unwrap().into_body();
    f.page(json!({ "title": SECRET }), None).await;
    let page = f.page(json!({ "title": "Plan" }), None).await;
    f.publish(&page).await;
    let first = tokio::time::timeout(std::time::Duration::from_secs(5), stream.frame()).await;
    let text = String::from_utf8(first.unwrap().unwrap().unwrap().into_data().unwrap().to_vec()).unwrap();
    assert!(text.contains(&page) && text.contains("\"publish\""), "{text}");
    assert!(!text.contains(SECRET), "{text}");
}

/// Entries of spaces from before they could be published: everyone who could read them still can.
#[tokio::test]
async fn an_update_publishes_what_people_could_read() {
    let f = fixture().await;
    let top = f.page(json!({ "title": "Top" }), None).await;
    let body = format!("[up](entry:{top}) zebra");
    let page = f.page(json!({ "title": "Plan", "body": body }), Some(&top)).await;
    f.save(&page, json!({ "title": "New plan" })).await;
    let Fixture { cms, app, space, dir } = f;
    // As the database was before.
    drop((cms, app));
    let url = format!("sqlite://{}", dir.path().join("cms.db").display());
    let pool = sqlx::SqlitePool::connect(&url).await.unwrap();
    for sql in [
        "DROP TABLE hazel_search_docs",
        "DROP INDEX hazel_entries_tree",
        "DROP INDEX hazel_entries_scope",
        "DROP INDEX hazel_entries_published_parent",
        "DROP INDEX hazel_entries_created",
        "DROP INDEX hazel_events_collection",
        "ALTER TABLE hazel_entries DROP COLUMN is_public",
        "DELETE FROM hazel_migrations WHERE version IN (20, 22)",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }
    pool.close().await;

    let cms = build(dir.path()).await;
    let f = Fixture {
        app: cms.router(),
        cms,
        space,
        dir,
    };
    for who in [&ANN, &BEN] {
        let v = f
            .read(&format!("{}/by-path?path=top/plan&md=tree", f.wiki()), who)
            .await;
        assert_eq!(v["data"]["title"], "New plan");
        assert_eq!(v["breadcrumbs"][0]["title"], "Top");
        assert_eq!(v["links"][&top]["exists"], true);
        assert!(v["md"]["body"].to_string().contains("zebra"));
        // For the space, not for everyone.
        assert_eq!(v["public"], false);
    }
    let visitor = send(
        &f.app,
        Method::GET,
        &format!("/api/v1/wiki/{page}"),
        None,
        &[("x-test-anonymous", "1")],
    )
    .await;
    assert_eq!(visitor.status, StatusCode::NOT_FOUND);
    let hits = f
        .read(&format!("/admin/api/search?q=zebra&space={}", f.space), &BEN)
        .await;
    assert_eq!(ids(&hits), std::slice::from_ref(&page));
    let back = f.read(&format!("{}/entries/{top}/backlinks", f.wiki()), &BEN).await;
    assert_eq!(ids(&back), std::slice::from_ref(&page));
    let history = f.read(&format!("{}/entries/{page}/revisions", f.wiki()), &BEN).await;
    assert_eq!(history["items"].as_array().unwrap().len(), 1);
    // What is saved from now on waits to be published.
    f.save(&page, json!({ "title": "Newer" })).await;
    let v = f.read(&format!("{}/by-path?path=top/plan", f.wiki()), &ANN).await;
    assert_eq!((&v["data"]["title"], &v["changed"]), (&json!("New plan"), &json!(true)));
}

#[tokio::test]
async fn a_list_does_not_say_what_happens_to_drafts() {
    let f = fixture().await;
    let list = |query: &str| format!("{}/entries?{query}", f.wiki());
    let first = f.page(json!({ "title": "First" }), None).await;
    f.publish(&first).await;
    let second = f.page(json!({ "title": "Second" }), None).await;
    f.publish(&second).await;
    let uris = [list("sort=-updated_at"), list("links=broken"), list("links=orphans")];
    let mut before = Vec::new();
    for uri in &uris {
        before.push(f.read(uri, &BEN).await["items"].clone());
    }
    assert_eq!(before[0][0]["id"], json!(second));
    // The first is saved later, with a link that leads nowhere, and is not published again.
    let nowhere = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
    f.save(
        &first,
        json!({ "title": "First", "body": format!("[x](entry:{nowhere})") }),
    )
    .await;
    for (uri, before) in uris.iter().zip(&before) {
        assert_eq!(&f.read(uri, &BEN).await["items"], before, "{uri}");
    }
    assert_eq!(f.read(&uris[0], &ANN).await["items"][0]["id"], json!(first));
    assert_eq!(f.read(&uris[1], &ANN).await["items"][0]["id"], json!(first));
    // Page by page, in the same order.
    let page = f.read(&list("sort=-updated_at&limit=1"), &BEN).await;
    let next = page["next"].as_str().unwrap();
    let page = f
        .read(&list(&format!("sort=-updated_at&limit=1&cursor={next}")), &BEN)
        .await;
    assert_eq!(page["items"][0]["id"], json!(first));
}
