//! `?related=`: an entry together with the entries its relation fields point to, and never more than the
//! caller could read one by one.

mod common;

use axum::Router;
use common::*;
use hazel_cms::{Model, Role, SpaceRole};
use http::{Method, StatusCode};
use serde_json::{Value, json};

const PEOPLE: &str = "
public: true
localized: true
title_field: name
slug_field: slug
x-cms-url: '/people/{slug}'
fields:
  name: { type: string, required: true }
  slug: { type: string }
  bio: { type: string, x-cms-widget: markdown }
  boss: { type: string, x-cms-relation: people }
";
/// Not public.
const STAFF: &str = "
x-cms-public: false
title_field: name
fields:
  name: { type: string, required: true }
";
const POSTS: &str = "
kind: tree
public: true
localized: true
title_field: title
slug_field: slug
x-cms-url: '/posts/{path}'
x-cms-preview-url: 'https://example.org/p?token={token}'
fields:
  title: { type: string, required: true }
  slug: { type: string }
  author: { type: string, x-cms-relation: people }
  editors: { type: array, items: { type: string, x-cms-relation: people } }
  checked_by: { type: string, x-cms-relation: staff }
  parts:
    type: blocks
    blocks:
      text: { fields: { text: { type: string } } }
      quote: { fields: { who: { type: string, x-cms-relation: people }, words: { type: string } } }
      see: { fields: { who: { type: array, items: { type: string, x-cms-relation: posts } } } }
";
const START: &str = "
kind: singleton
public: true
fields:
  post: { type: string, x-cms-relation: posts }
";
/// Not public, for signed-in readers.
const GUIDE: &str = "
x-cms-public: false
kind: tree
title_field: title
slug_field: slug
fields:
  title: { type: string, required: true }
  slug: { type: string }
  owner: { type: string, x-cms-relation: staff }
  author: { type: string, x-cms-relation: people }
";
const WIKI: &str = "
kind: tree
spaces: true
title_field: title
slug_field: slug
x-cms-url: '/w/{space}/{path}'
x-cms-share-url: '/s/{id}'
fields:
  title: { type: string, required: true }
  slug: { type: string }
  body: { type: string, x-cms-widget: markdown }
  see: { type: array, items: { type: string, x-cms-relation: wiki } }
  author: { type: string, x-cms-relation: people }
";

const VISITOR: [(&str, &str); 1] = [("x-test-anonymous", "1")];
const ANN: [(&str, &str); 2] = [("x-test-user", "ann"), ("x-test-role", "viewer")];
const BEN: [(&str, &str); 2] = [("x-test-user", "ben"), ("x-test-role", "viewer")];

async fn site() -> (hazel_cms::Cms, Router, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let models = [
        ("people", PEOPLE),
        ("staff", STAFF),
        ("posts", POSTS),
        ("start", START),
        ("guide", GUIDE),
        ("wiki", WIKI),
    ];
    let cms = hazel_cms::Cms::builder()
        .models(models.map(|(n, y)| Model::from_yaml(n, y).unwrap()).to_vec())
        .locales(["en", "de"])
        .database(hazel_cms::Database::path(dir.path().join("cms.db")))
        .identity(TestIdentity)
        .space_creators(Role::Viewer)
        .build()
        .await
        .unwrap();
    let app = cms.router();
    (cms, app, dir)
}

fn id(v: &Value) -> String {
    v["id"].as_str().unwrap_or_else(|| panic!("no id: {v}")).to_owned()
}

async fn draft(app: &Router, collection: &str, data: Value) -> String {
    let uri = format!("/admin/api/collections/{collection}/entries");
    id(&post(app, &uri, json!({ "data": data })).await.body)
}

async fn publish(app: &Router, collection: &str, id: &str) {
    let uri = format!("/admin/api/collections/{collection}/entries/{id}/publish");
    let r = post(app, &uri, json!(null)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

async fn published(app: &Router, collection: &str, data: Value) -> String {
    let id = draft(app, collection, data).await;
    publish(app, collection, &id).await;
    id
}

async fn visit(app: &Router, uri: &str) -> Value {
    let r = send(app, Method::GET, uri, None, &VISITOR).await;
    assert_eq!(r.status, StatusCode::OK, "{uri}: {}", r.body);
    r.body
}

/// The answer is what the spec says.
async fn check(app: &Router, spec: &str, schema: &str, value: &Value) {
    let spec = get(app, spec).await.body;
    let schema = json!({ "$ref": format!("#/components/schemas/{schema}"), "components": spec["components"] });
    let validator = jsonschema::validator_for(&schema).unwrap();
    let errors: Vec<String> = validator.iter_errors(value).map(|e| e.to_string()).collect();
    assert!(errors.is_empty(), "{errors:?}\n{value:#}");
}

const PUBLIC_SPEC: &str = "/api/v1/openapi.json";
const ADMIN_SPEC: &str = "/admin/api/openapi.json";

#[tokio::test]
async fn an_entry_comes_with_what_it_points_to() {
    let (_cms, app, _dir) = site().await;
    let boss = published(&app, "people", json!({ "name": "Boss" })).await;
    let hidden = draft(&app, "people", json!({ "name": "Hidden" })).await;
    let bio = format!("[boss](entry:{boss})");
    let ada = published(&app, "people", json!({ "name": "Ada", "bio": bio, "boss": boss })).await;
    // Saved since, not published; and one whose own relation leads to a draft.
    let uri = format!("/admin/api/collections/people/entries/{ada}");
    let edit = json!({ "data": { "name": "Ada, renamed" } });
    let r = send(&app, Method::PATCH, &uri, Some(edit), &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let bob = published(&app, "people", json!({ "name": "Bob", "boss": hidden })).await;
    let staff = published(&app, "staff", json!({ "name": "Sam" })).await;
    let other = published(&app, "posts", json!({ "title": "Other", "author": bob })).await;
    let data = json!({
        "title": "Hello", "author": ada, "editors": [bob, hidden, ada], "checked_by": staff,
        "parts": [
            { "type": "text", "text": "x" },
            { "type": "quote", "who": ada, "words": "y" },
            { "type": "quote", "who": hidden },
            { "type": "see", "who": [other] },
        ],
    });
    let hello = published(&app, "posts", data).await;

    // Nothing changes for those who do not ask.
    let plain = visit(&app, &format!("/api/v1/posts/{hello}")).await;
    assert!(plain.get("related").is_none());
    assert_eq!(plain["data"]["author"], json!(ada));

    // What comes along is what reading it alone returns, options included.
    let q = "related=author,editors,parts&md=tree";
    let v = visit(&app, &format!("/api/v1/posts/{hello}?{q}")).await;
    let alone = visit(&app, &format!("/api/v1/people/{ada}?md=tree")).await;
    assert_eq!(v["related"]["author"], alone);
    assert_eq!(alone["data"]["name"], "Ada", "the published copy");
    assert_eq!(alone["data"]["bio"], "[boss](/people/boss)");
    assert!(alone["md"]["bio"].is_object());
    assert_eq!(v["data"], plain["data"], "the ids stay");
    // Drafts are left out, in lists and of what comes along.
    let bob_alone = visit(&app, &format!("/api/v1/people/{bob}?md=tree")).await;
    assert_eq!(v["related"]["editors"], json!([bob_alone, alone]));
    assert!(bob_alone["data"].get("boss").is_none());
    let mut other_alone = visit(&app, &format!("/api/v1/posts/{other}?md=tree")).await;
    other_alone.as_object_mut().unwrap().remove("breadcrumbs");
    assert_eq!(
        v["related"]["parts"],
        json!([null, { "who": alone }, null, { "who": [other_alone] }])
    );
    assert!(!v.to_string().contains("Hidden") && !v.to_string().contains("renamed"));
    check(&app, PUBLIC_SPEC, "Posts", &v).await;

    // Everywhere entries come back.
    let one = visit(&app, &format!("/api/v1/posts/by-path?path=hello&{q}")).await;
    assert_eq!(one, v);
    let list = visit(&app, &format!("/api/v1/posts?{q}&sort=slug")).await;
    assert_eq!(list["items"][0]["related"], v["related"]);
    assert_eq!(list["items"][1]["related"], json!({ "author": bob_alone }));
    check(&app, PUBLIC_SPEC, "PostsList", &list).await;
    // Only for the fields the list returns.
    let list = visit(
        &app,
        "/api/v1/posts?related=author,editors&fields=title,author&sort=slug",
    )
    .await;
    let keys: Vec<&String> = list["items"][0]["related"].as_object().unwrap().keys().collect();
    assert_eq!(keys, ["author"]);
    let r = send(
        &app,
        Method::PUT,
        "/admin/api/singletons/start",
        Some(json!({ "data": { "post": hello } })),
        &[],
    )
    .await;
    assert!(r.status.is_success(), "{}", r.body);
    post(&app, "/admin/api/singletons/start/publish", json!(null)).await;
    let start = visit(&app, "/api/v1/start?related=post").await;
    assert_eq!(start["related"]["post"]["path"], "hello");
    assert!(start["related"]["post"].get("related").is_none(), "one level only");
    check(&app, PUBLIC_SPEC, "Start", &start).await;
    let child = json!({ "data": { "title": "Child", "author": ada }, "parent_id": hello });
    let child = id(&post(&app, "/admin/api/collections/posts/entries", child).await.body);
    publish(&app, "posts", &child).await;
    let children = visit(&app, &format!("/api/v1/posts/{hello}/children?related=author")).await;
    assert_eq!(children["items"][0]["related"]["author"]["data"]["name"], "Ada");

    // A new version of the author is a new version of the answer.
    let uri = format!("/api/v1/posts/{hello}?related=author");
    let etag = get(&app, &uri).await.headers["etag"].clone();
    publish(&app, "people", &ada).await;
    let r = send(
        &app,
        Method::GET,
        &uri,
        None,
        &[("if-none-match", etag.to_str().unwrap())],
    )
    .await;
    assert_eq!(
        (r.status, &r.body["related"]["author"]["data"]["name"]),
        (StatusCode::OK, &json!("Ada, renamed"))
    );
    // Unpublished, the author is gone.
    let off = format!("/admin/api/collections/people/entries/{ada}/unpublish");
    post(&app, &off, json!(null)).await;
    assert_eq!(visit(&app, &uri).await["related"], json!({}));
}

#[tokio::test]
async fn names_that_lead_nowhere_are_refused() {
    let (_cms, app, _dir) = site().await;
    published(&app, "posts", json!({ "title": "Hello" })).await;
    for (uri, says) in [
        ("/api/v1/posts?related=title", "use: author, editors, parts"),
        ("/api/v1/posts?related=author,", "use: author"),
        // Visitors never read `staff`.
        ("/api/v1/posts/by-path?path=hello&related=checked_by", "public entries"),
        ("/api/v1/posts?related=nope", "`nope`"),
        (
            "/admin/api/collections/guide/by-path?path=x&related=title",
            "use: owner, author",
        ),
    ] {
        let r = get(&app, uri).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{uri}: {}", r.body);
        assert!(r.body["message"].as_str().unwrap().contains(says), "{}", r.body);
    }
}

#[tokio::test]
async fn it_comes_in_the_language_of_the_entry() {
    let (_cms, app, _dir) = site().await;
    let ada = published(&app, "people", json!({ "name": "Ada" })).await;
    let bob = published(&app, "people", json!({ "name": "Bob" })).await;
    let hello = published(&app, "posts", json!({ "title": "Hello", "editors": [ada, bob] })).await;
    let only_en = published(&app, "posts", json!({ "title": "Only English", "editors": [ada] })).await;
    for (collection, entry, data) in [
        ("people", &ada, json!({ "name": "Ada auf Deutsch" })),
        ("people", &bob, json!({ "name": "Entwurf" })),
        ("posts", &hello, json!({ "title": "Hallo" })),
    ] {
        let base = format!("/admin/api/collections/{collection}/entries/{entry}");
        let r = post(&app, &format!("{base}/translations"), json!({ "locale": "de" })).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
        let r = send(
            &app,
            Method::PATCH,
            &format!("{base}?locale=de"),
            Some(json!({ "data": data })),
            &[],
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        if entry != &bob {
            let r = post(&app, &format!("{base}/publish?locale=de"), json!(null)).await;
            assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        }
    }
    let names = |v: &Value| -> Vec<String> {
        let list = v["related"]["editors"].as_array().unwrap();
        list.iter()
            .map(|e| {
                format!(
                    "{} {}",
                    e["locale"].as_str().unwrap(),
                    e["data"]["name"].as_str().unwrap()
                )
            })
            .collect()
    };
    let v = visit(&app, &format!("/api/v1/posts/{hello}?locale=de&related=editors")).await;
    assert_eq!(names(&v), ["de Ada auf Deutsch", "en Bob"]);
    // A list may mix languages: each entry has those of its own.
    let list = visit(&app, "/api/v1/posts?locale=de&fallback=true&related=editors").await;
    for item in list["items"].as_array().unwrap() {
        let want = if item["id"] == only_en {
            vec!["en Ada"]
        } else {
            vec!["de Ada auf Deutsch", "en Bob"]
        };
        assert_eq!(names(item), want);
    }
    assert_eq!(list["items"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn a_preview_shows_the_draft_with_what_is_published() {
    let (_cms, app, _dir) = site().await;
    let ada = published(&app, "people", json!({ "name": "Ada" })).await;
    let uri = format!("/admin/api/collections/people/entries/{ada}");
    send(
        &app,
        Method::PATCH,
        &uri,
        Some(json!({ "data": { "name": "Draft name" } })),
        &[],
    )
    .await;
    let hidden = draft(&app, "people", json!({ "name": "Hidden" })).await;
    let hello = draft(
        &app,
        "posts",
        json!({ "title": "Hello", "author": ada, "editors": [hidden] }),
    )
    .await;
    let r = post(
        &app,
        &format!("/admin/api/collections/posts/entries/{hello}/preview"),
        json!({}),
    )
    .await;
    assert!(r.status.is_success(), "{}", r.body);
    let token = r.body["token"].as_str().unwrap();
    let v = visit(
        &app,
        &format!("/api/v1/posts/{hello}?preview={token}&related=author,editors"),
    )
    .await;
    assert_eq!(v["related"]["author"]["data"]["name"], "Ada");
    assert_eq!(v["related"]["editors"], json!([]));
}

#[tokio::test]
async fn signed_in_readers_get_what_they_may_read() {
    let (_cms, app, _dir) = site().await;
    let ada = published(&app, "people", json!({ "name": "Ada" })).await;
    let sam = published(&app, "staff", json!({ "name": "Sam" })).await;
    published(&app, "guide", json!({ "title": "Setup", "owner": sam, "author": ada })).await;
    let uri = "/admin/api/collections/guide/by-path?path=setup&related=owner,author";
    let r = send(&app, Method::GET, uri, None, &ANN).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["related"]["owner"]["data"]["name"], "Sam");
    assert_eq!(r.body["related"]["author"]["data"]["name"], "Ada");
    check(&app, ADMIN_SPEC, "GuidePage", &r.body).await;

    // Someone limited to the guide gets nobody of the staff; people are public.
    let gus = limited(&app, "gus", "viewer", &["guide"]).await;
    let r = send(&app, Method::GET, uri, None, &gus).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(r.body["related"].get("owner").is_none(), "{}", r.body);
    assert_eq!(r.body["related"]["author"]["data"]["name"], "Ada");
    assert!(!r.body.to_string().contains("Sam"));
}

#[tokio::test]
async fn pages_of_a_space_stay_with_its_people() {
    let (cms, app, _dir) = site().await;
    let space = cms.create_space("Team", "ann", None).await.unwrap().id;
    cms.add_space_member(&space, "ben", None, SpaceRole::Viewer, "ann")
        .await
        .unwrap();
    let foreign = cms.create_space("Other", "ann", None).await.unwrap().id;
    let page = async |space: &str, data: Value, open: bool| {
        let base = "/admin/api/collections/wiki/entries";
        let uri = format!("{base}?space={space}");
        let mut r = send(&app, Method::POST, &uri, Some(json!({ "data": data })), &ANN).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
        let page = id(&r.body);
        let acts: &[&str] = if open { &["publish", "share"] } else { &["publish"] };
        for act in acts {
            let rev = r.body["rev"].to_string();
            let who = [ANN[0], ANN[1], ("if-match", rev.as_str())];
            r = send(
                &app,
                Method::POST,
                &format!("{base}/{page}/{act}?space={space}"),
                None,
                &who,
            )
            .await;
            assert_eq!(r.status, StatusCode::OK, "{act}: {}", r.body);
        }
        page
    };
    let ada = published(&app, "people", json!({ "name": "Ada" })).await;
    let private = page(&space, json!({ "title": "Private" }), false).await;
    let links = format!("[p](entry:{private}~private)");
    let open = page(
        &space,
        json!({ "title": "Open", "body": links, "see": [private] }),
        true,
    )
    .await;
    let elsewhere = page(&foreign, json!({ "title": "Elsewhere" }), false).await;
    let elsewhere_open = page(&foreign, json!({ "title": "Elsewhere open" }), true).await;
    let see = json!([private, open, elsewhere, elsewhere_open]);
    let top = page(&space, json!({ "title": "Top", "see": see, "author": ada }), true).await;

    // The people of the space: its pages, and nothing of another space, though Ann is in it, too.
    let uri = format!("/admin/api/collections/wiki/by-path?path=top&space={space}&related=see,author");
    for who in [&ANN, &BEN] {
        let r = send(&app, Method::GET, &uri, None, who).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        let titles: Vec<&Value> = r.body["related"]["see"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| &e["data"]["title"])
            .collect();
        assert_eq!(titles, ["Private", "Open"]);
        assert_eq!(r.body["related"]["author"]["data"]["name"], "Ada");
        check(&app, ADMIN_SPEC, "WikiPage", &r.body).await;
    }

    // Visitors: only the public one, as they would read it alone, which does not say where it is.
    let v = visit(&app, &format!("/api/v1/wiki/{top}?related=see,author")).await;
    let alone = visit(&app, &format!("/api/v1/wiki/{open}")).await;
    assert_eq!(v["related"]["see"], json!([alone]));
    assert!(alone.get("path").is_none() && alone.get("parent_id").is_none());
    assert_eq!(v["related"]["author"]["data"]["name"], "Ada");
    let text = v.to_string().to_lowercase();
    assert!(!text.contains("private") && !text.contains("elsewhere"), "{text}");
    check(&app, PUBLIC_SPEC, "Wiki", &v).await;
}
