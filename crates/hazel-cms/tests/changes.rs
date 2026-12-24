//! Recent changes: every change to what the caller may read, newest first, with titles, names
//! and edit summaries.

mod common;

use axum::Router;
use common::*;
use http::{Method, StatusCode};
use serde_json::{Value, json};

const CHANGES: &str = "/admin/api/changes";
const PAGES: &str = "/admin/api/collections/pages/entries";
const POSTS: &str = "/admin/api/collections/posts/entries";

async fn cms() -> (hazel_cms::Cms, Router, tempfile::TempDir) {
    let pages = "
kind: tree
title_field: title
slug_field: slug
fields: { title: { type: string, required: true }, slug: { type: string } }
";
    let posts = "
title_field: title
slug_field: slug
fields: { title: { type: string, required: true }, slug: { type: string } }
";
    let settings = "kind: singleton\nfields: { tagline: { type: string } }";
    let dir = tempfile::tempdir().unwrap();
    let cms = hazel_cms::Cms::builder()
        .models(vec![
            hazel_cms::Model::from_yaml("pages", pages).unwrap(),
            hazel_cms::Model::from_yaml("posts", posts).unwrap(),
            hazel_cms::Model::from_yaml("settings", settings).unwrap(),
        ])
        .database(hazel_cms::Database::path(dir.path().join("cms.db")))
        .identity(TestIdentity)
        .build()
        .await
        .unwrap();
    let app = cms.router();
    (cms, app, dir)
}

async fn create(app: &Router, uri: &str, body: Value) -> String {
    let r = post(app, uri, body).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    r.body["id"].as_str().unwrap().to_owned()
}

async fn ok(app: &Router, method: Method, uri: &str, body: Option<Value>, headers: &[(&str, &str)]) {
    let r = send(app, method, uri, body, headers).await;
    assert!(r.status.is_success(), "{uri}: {}", r.body);
}

/// `op title` of each change, newest first.
fn lines(r: &Res) -> Vec<String> {
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    r.body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| format!("{} {}", c["op"].as_str().unwrap(), c["title"].as_str().unwrap_or("-")))
        .collect()
}

#[tokio::test]
async fn lists_every_change_newest_first() {
    let (_cms, app, _dir) = cms().await;
    let a = create(&app, PAGES, json!({ "data": { "title": "Alpha" } })).await;
    let b = create(&app, PAGES, json!({ "data": { "title": "Beta" } })).await;
    let one = format!("{PAGES}/{a}");
    let edit = json!({ "data": { "title": "Alfa" }, "message": "Fix the spelling" });
    ok(&app, Method::PATCH, &one, Some(edit), &[]).await;
    ok(&app, Method::POST, &format!("{one}/publish"), None, &[]).await;
    let first = json!({ "parent_id": null, "after": null });
    ok(&app, Method::POST, &format!("{PAGES}/{b}/move"), Some(first), &[]).await;
    ok(&app, Method::DELETE, &format!("{PAGES}/{b}"), None, &[]).await;
    ok(
        &app,
        Method::PUT,
        "/admin/api/singletons/settings",
        Some(json!({ "data": { "tagline": "Hi" } })),
        &[],
    )
    .await;

    let r = get(&app, CHANGES).await;
    // The title an entry has now, or had when it was deleted; a singleton has none.
    assert_eq!(
        lines(&r),
        [
            "create -",
            "delete Beta",
            "move Beta",
            "publish Alfa",
            "update Alfa",
            "create Beta",
            "create Alfa"
        ]
    );
    assert_eq!(r.body["next"], json!(null));
    let c = &r.body["items"];
    assert_eq!(
        (&c[0]["collection"], &c[0]["exists"]),
        (&json!("settings"), &json!(true))
    );
    assert_eq!((&c[1]["exists"], &c[1]["path"]), (&json!(false), &json!("beta")));
    // A reorder: the same path before and after, and no summary of an older save.
    assert_eq!((&c[2]["path"], &c[2]["old_path"]), (&json!("beta"), &json!("beta")));
    // The summary belongs to the save, not to the publish of the same revision.
    assert_eq!((&c[3]["rev"], &c[3]["message"]), (&json!(2), &json!(null)));
    assert_eq!(
        (&c[4]["rev"], &c[4]["message"]),
        (&json!(2), &json!("Fix the spelling"))
    );
    assert_eq!(c[4]["by"], "tester");
}

#[tokio::test]
async fn pages_and_filters() {
    let (_cms, app, _dir) = cms().await;
    for i in 1..=5 {
        create(&app, PAGES, json!({ "data": { "title": format!("P{i}") } })).await;
        create(&app, POSTS, json!({ "data": { "title": format!("Q{i}") } })).await;
    }
    let r = get(&app, &format!("{CHANGES}?collections=pages&limit=2")).await;
    assert_eq!(lines(&r), ["create P5", "create P4"]);
    let r = get(
        &app,
        &format!("{CHANGES}?collections=pages&limit=3&before={}", r.body["next"]),
    )
    .await;
    assert_eq!(lines(&r), ["create P3", "create P2", "create P1"]);
    assert_eq!(r.body["next"], json!(null));
    assert_eq!(
        lines(&get(&app, &format!("{CHANGES}?collections=pages,posts")).await).len(),
        10
    );
    for bad in ["limit=0", "limit=101", "limit=x", "before=0", "before=x"] {
        assert_eq!(
            get(&app, &format!("{CHANGES}?{bad}")).await.status,
            StatusCode::BAD_REQUEST,
            "{bad}"
        );
    }
    assert_eq!(
        get(&app, &format!("{CHANGES}?collections=nope")).await.status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn shows_only_what_the_caller_may_read_and_names_people() {
    let (cms, app, _dir) = cms().await;
    let page = create(&app, PAGES, json!({ "data": { "title": "Secret page" } })).await;
    // A person limited to posts, and one without a role.
    let store = cms.store();
    let at = "2026-01-01T00:00:00.000Z";
    let kim = store
        .upsert_user("host", "kim", None, false, Some("Kim"), at)
        .await
        .unwrap();
    store
        .set_user_role(&kim.id, Some(hazel_cms::Role::Editor), Some(vec!["posts".into()]))
        .await
        .unwrap();
    let as_kim = [("x-test-user", "kim"), ("x-test-role", "table")];
    let r = send(
        &app,
        Method::POST,
        POSTS,
        Some(json!({ "data": { "title": "Post" } })),
        &as_kim,
    )
    .await;
    let post_id = r.body["id"].as_str().unwrap().to_owned();
    ok(&app, Method::POST, &format!("{POSTS}/{post_id}/publish"), None, &as_kim).await;
    ok(&app, Method::DELETE, &format!("{PAGES}/{page}"), None, &[]).await;

    let r = send(&app, Method::GET, CHANGES, None, &as_kim).await;
    assert_eq!(lines(&r), ["publish Post", "create Post"]);
    assert!(!r.body.to_string().contains("Secret"));
    let r = send(
        &app,
        Method::GET,
        &format!("{CHANGES}?collections=pages"),
        None,
        &as_kim,
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let nobody = [("x-test-user", "new"), ("x-test-role", "table")];
    assert_eq!(
        send(&app, Method::GET, CHANGES, None, &nobody).await.status,
        StatusCode::FORBIDDEN
    );
    let anonymous = [("x-test-anonymous", "1")];
    assert_eq!(
        send(&app, Method::GET, CHANGES, None, &anonymous).await.status,
        StatusCode::UNAUTHORIZED
    );

    // An admin sees both, with names: a user's, and an API key's.
    let (_, key) = cms
        .create_api_key("Importer", vec!["write:posts".into()])
        .await
        .unwrap();
    let auth = format!("Bearer {key}");
    let with_key = [("authorization", auth.as_str())];
    ok(
        &app,
        Method::POST,
        &format!("{POSTS}/{post_id}/unpublish"),
        None,
        &with_key,
    )
    .await;
    let r = get(&app, CHANGES).await;
    assert_eq!(
        lines(&r),
        [
            "unpublish Post",
            "delete Secret page",
            "publish Post",
            "create Post",
            "create Secret page"
        ]
    );
    let names: Vec<_> = r.body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| &c["by_name"])
        .collect();
    assert_eq!(
        names,
        [
            &json!("Importer"),
            &json!(null),
            &json!("Kim"),
            &json!("Kim"),
            &json!(null)
        ]
    );
    // The key reads what it may write.
    assert_eq!(lines(&send(&app, Method::GET, CHANGES, None, &with_key).await).len(), 3);
}
