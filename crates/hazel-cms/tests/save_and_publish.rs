//! `?publish=true` on a save: the save and the publish happen together, or not at all.

mod common;

use axum::Router;
use common::*;
use http::{Method, StatusCode};
use serde_json::{Value, json};

const DOCS: &str = "/admin/api/collections/docs/entries";
const SITE: &str = "/admin/api/singletons/site";

const DOCS_MODEL: &str = r#"
kind: tree
title_field: title
slug_field: slug
localized: true
fields:
  title: { type: string, minLength: 1, required: true }
  slug: { type: string }
  body: { type: string, x-cms-widget: markdown, x-cms-search: true }
  owner: { type: string, x-cms-localized: false }
"#;

const SITE_MODEL: &str = r#"
kind: singleton
fields:
  name: { type: string, required: true }
"#;

async fn site() -> (Router, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let cms = hazel_cms::Cms::builder()
        .models(vec![
            hazel_cms::Model::from_yaml("docs", DOCS_MODEL).unwrap(),
            hazel_cms::Model::from_yaml("site", SITE_MODEL).unwrap(),
        ])
        .locales(["en", "de"])
        .database(hazel_cms::Database::path(dir.path().join("cms.db")))
        .identity(TestIdentity)
        .build()
        .await
        .unwrap();
    (cms.router(), dir)
}

async fn ok(app: &Router, method: Method, uri: &str, body: Value) -> Value {
    let r = send(app, method, uri, Some(body), &[]).await;
    assert!(r.status.is_success(), "{uri}: {} {}", r.status, r.body);
    r.body
}

#[tokio::test]
async fn one_request_saves_and_publishes() {
    let (app, _dir) = site().await;
    let uri = format!("{DOCS}?publish=true");
    let e = ok(
        &app,
        Method::POST,
        &uri,
        json!({ "data": { "title": "Plan", "body": "Some *old* words", "owner": "ann" } }),
    )
    .await;
    assert_eq!((&e["rev"], &e["status"]), (&json!(1), &json!("published")), "{e}");
    assert_eq!(e["changed"], false, "{e}");
    let id = e["id"].as_str().unwrap();
    let one = format!("{DOCS}/{id}");

    // The language that is not in the request stays as it is, but for the field they share.
    ok(
        &app,
        Method::POST,
        &format!("{one}/translations"),
        json!({ "locale": "de" }),
    )
    .await;
    ok(
        &app,
        Method::PATCH,
        &format!("{one}?locale=de&publish=true"),
        json!({ "data": { "title": "Der Plan" } }),
    )
    .await;
    let change =
        json!({ "data": { "title": "The plan", "slug": "the-plan", "body": "Some *new* words", "owner": "bob" } });
    let e = ok(&app, Method::PATCH, &format!("{one}?publish=true"), change).await;
    assert_eq!(e["changed"], false, "{e}");
    let online = get(&app, "/api/v1/docs/by-path?path=the-plan&md=tree").await.body;
    assert_eq!(online["data"]["title"], "The plan", "{online}");
    assert!(online["md"]["body"].to_string().contains("new"), "{online}");
    let de = get(&app, &format!("/api/v1/docs/{id}?locale=de")).await.body;
    assert_eq!(
        (&de["data"]["title"], &de["data"]["owner"]),
        (&json!("Der Plan"), &json!("bob"))
    );
    let found = async |q: &str| {
        let r = get(&app, &format!("/api/v1/search?q={q}&locale=en")).await.body;
        r["items"].as_array().unwrap().len()
    };
    assert_eq!((found("new").await, found("old").await), (1, 0));
    // Who followed the old address still gets there.
    let old = get(&app, "/api/v1/docs/by-path?path=plan").await;
    assert_ne!(old.status, StatusCode::NOT_FOUND, "{}", old.body);

    // The history and the log tell of both.
    let revisions = get(&app, &format!("{one}/revisions?published=true")).await.body;
    assert_eq!(revisions["items"].as_array().unwrap().len(), 2, "{revisions}");
    let log = get(&app, "/admin/api/audit?limit=100").await.body;
    let count = |action: &str| {
        let of = |i: &&Value| i["action"] == action && i["target_id"] == id;
        log["items"].as_array().unwrap().iter().filter(of).count()
    };
    assert_eq!(
        (count("entry.create"), count("entry.update"), count("entry.publish")),
        (1, 2, 3),
        "{log}"
    );

    // Without it, a save is a draft.
    for uri in [one.clone(), format!("{one}?publish=false")] {
        let e = ok(&app, Method::PATCH, &uri, json!({ "data": { "title": uri } })).await;
        assert_eq!(e["changed"], true, "{e}");
    }
    let r = send(
        &app,
        Method::PATCH,
        &format!("{one}?publish=1"),
        Some(json!({ "data": {} })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
}

#[tokio::test]
async fn a_singleton_can_be_saved_and_published() {
    let (app, _dir) = site().await;
    for name in ["One", "Two"] {
        let body = json!({ "data": { "name": name } });
        ok(&app, Method::PUT, &format!("{SITE}?publish=true"), body).await;
        assert_eq!(get(&app, "/api/v1/site").await.body["data"]["name"], name);
    }
}

/// Publishing can be refused where saving is not.
#[tokio::test]
async fn nothing_is_saved_when_it_cannot_be_published() {
    let (app, _dir) = site().await;
    let add = async |title: &str, parent: Option<&str>| {
        let body = json!({ "data": { "title": title }, "parent_id": parent });
        let e = ok(&app, Method::POST, &format!("{DOCS}?publish=true"), body).await;
        e["id"].as_str().unwrap().to_owned()
    };
    let a = add("a", None).await;
    let b = add("b", Some(&a)).await;
    // They change places, in the drafts only: `b` has to be published first.
    ok(
        &app,
        Method::PATCH,
        &format!("{DOCS}/{b}"),
        json!({ "parent_id": null }),
    )
    .await;
    ok(&app, Method::PATCH, &format!("{DOCS}/{a}"), json!({ "parent_id": b })).await;
    let one = format!("{DOCS}/{a}");
    let before = (get(&app, &one).await.body, get(&app, "/admin/api/audit").await.body);
    let change = json!({ "data": { "title": "Changed", "slug": "changed" } });
    let r = send(&app, Method::PATCH, &format!("{one}?publish=true"), Some(change), &[]).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.body["errors"][0]["code"], "published_below", "{}", r.body);
    let after = (get(&app, &one).await.body, get(&app, "/admin/api/audit").await.body);
    assert_eq!(after, before);

    // A new page at an address that another one still has online.
    let c = add("c", None).await;
    ok(
        &app,
        Method::PATCH,
        &format!("{DOCS}/{c}"),
        json!({ "data": { "slug": "moved" } }),
    )
    .await;
    let list = get(&app, DOCS).await.body;
    let body = json!({ "data": { "title": "c" } });
    let r = post(&app, &format!("{DOCS}?publish=true"), body.clone()).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(get(&app, DOCS).await.body, list);
    assert_eq!(post(&app, DOCS, body).await.status, StatusCode::CREATED);
}
