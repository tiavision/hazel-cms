//! Wiki support (M8): trees, links, search, and what moves and renames do.

mod common;

use axum::Router;
use common::*;
use http::{Method, StatusCode};
use serde_json::{Value, json};

const PAGES: &str = "/admin/api/collections/pages/entries";

async fn open_cms() -> (sintera::Cms, Router, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let cms = sintera::Cms::builder()
        .models_dir(models_dir())
        .database(sintera::Database::path(dir.path().join("cms.db")))
        .identity(TestIdentity)
        .build()
        .await
        .unwrap();
    let app = cms.router();
    (cms, app, dir)
}

/// Creates a page (under `parent`) and returns its id.
async fn page(app: &Router, title: &str, parent: Option<&str>, data: Value) -> String {
    let mut d = json!({ "title": title });
    d.as_object_mut()
        .unwrap()
        .extend(data.as_object().cloned().unwrap_or_default());
    let r = post(app, PAGES, json!({ "data": d, "parent_id": parent })).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    r.body["id"].as_str().unwrap().to_owned()
}

async fn publish(app: &Router, id: &str) {
    let r = post(app, &format!("{PAGES}/{id}/publish"), json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

fn paths(tree: &Value) -> Vec<String> {
    tree["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| format!("{}:{}", n["depth"], n["path"].as_str().unwrap()))
        .collect()
}

#[tokio::test]
async fn tree_children_and_breadcrumbs() {
    let (_cms, app, _dir) = open_cms().await;
    let guides = page(&app, "Guides", None, json!({})).await;
    let setup = page(&app, "Setup", Some(&guides), json!({})).await;
    let linux = page(&app, "Linux", Some(&setup), json!({})).await;
    let mac = page(&app, "Mac", Some(&setup), json!({})).await;
    let about = page(&app, "About", None, json!({})).await;

    // The admin tree has every page, in order.
    let r = get(&app, "/admin/api/collections/pages/tree").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        paths(&r.body),
        [
            "1:guides",
            "2:guides/setup",
            "3:guides/setup/linux",
            "3:guides/setup/mac",
            "1:about"
        ]
    );
    assert_eq!(r.body["items"][0]["children"], 1);
    assert_eq!(r.body["items"][0]["status"], "draft");
    let r = get(&app, "/admin/api/collections/pages/tree?root=guides&depth=1").await;
    assert_eq!(paths(&r.body), ["1:guides/setup"]);
    assert_eq!(r.body["items"][0]["children"], 2);

    // Public: nothing published yet.
    let r = get(&app, "/api/v1/pages/tree").await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body["items"], json!([]));

    // Publish all but `setup`: its children hang from `guides`, and keep their public path.
    for id in [&guides, &linux, &mac, &about] {
        publish(&app, id).await;
    }
    let r = get(&app, "/api/v1/pages/tree").await;
    assert_eq!(
        paths(&r.body),
        ["1:guides", "2:guides/setup/linux", "2:guides/setup/mac", "1:about"]
    );
    assert_eq!(r.body["items"][1]["parent_id"], json!(guides));
    assert_eq!(r.body["items"][1]["title"], "Linux");
    assert!(r.headers.get("etag").is_some());

    // Breadcrumbs leave out the unpublished `setup`.
    let r = get(&app, "/api/v1/pages/by-path?path=guides/setup/linux").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        r.body["breadcrumbs"],
        json!([{ "id": guides, "title": "Guides", "path": "guides" }])
    );
    publish(&app, &setup).await;
    let r = get(&app, &format!("/api/v1/pages/{linux}")).await;
    assert_eq!(
        r.body["breadcrumbs"],
        json!([
            { "id": guides, "title": "Guides", "path": "guides" },
            { "id": setup, "title": "Setup", "path": "guides/setup" },
        ])
    );
    let r = get(&app, &format!("/api/v1/pages/{about}")).await;
    assert_eq!(r.body["breadcrumbs"], json!([]));

    // Children: published only, by position.
    let r = get(&app, &format!("/api/v1/pages/{setup}/children")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let titles: Vec<&str> = r.body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["data"]["title"].as_str().unwrap())
        .collect();
    assert_eq!(titles, ["Linux", "Mac"]);
    let r = get(&app, &format!("/api/v1/pages/{setup}/children?fields=title&limit=1")).await;
    assert_eq!(r.body["items"].as_array().unwrap().len(), 1);
    assert!(r.body["next"].is_string());
    let r = get(&app, "/api/v1/pages/tree?root=nope").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = get(&app, "/api/v1/pages/tree?depth=0").await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = get(&app, "/api/v1/settings/tree").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn move_and_reorder() {
    let (_cms, app, _dir) = open_cms().await;
    let a = page(&app, "A", None, json!({})).await;
    let b = page(&app, "B", None, json!({})).await;
    let c = page(&app, "C", None, json!({})).await;
    let a1 = page(&app, "A1", Some(&a), json!({})).await;
    publish(&app, &a).await;
    publish(&app, &a1).await;

    // Reorder: C first, then A after B.
    let mv = |id: &str| format!("{PAGES}/{id}/move");
    let r = post(&app, &mv(&c), json!({ "parent_id": null })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["rev"], 1, "a reorder is not a new revision");
    let r = post(&app, &mv(&a), json!({ "parent_id": null, "after": b })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = get(&app, "/admin/api/collections/pages/tree").await;
    assert_eq!(paths(&r.body), ["1:c", "1:b", "1:a", "2:a/a1"]);

    // Move A under C: a new revision; the subtree's draft paths follow, the public ones wait.
    let r = send(
        &app,
        Method::POST,
        &mv(&a),
        Some(json!({ "parent_id": c })),
        &[("if-match", "\"1\"")],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["rev"], 2);
    assert_eq!(r.body["path"], "c/a");
    let r = get(&app, &format!("{PAGES}/{a1}")).await;
    assert_eq!(r.body["path"], "c/a/a1");
    let r = get(&app, "/api/v1/pages/by-path?path=a/a1").await;
    assert_eq!(r.status, StatusCode::OK, "the public path holds until publish");

    // Refused: a cycle, a sibling under another parent, a stale rev.
    let r = post(&app, &mv(&c), json!({ "parent_id": a1 })).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    let r = post(&app, &mv(&b), json!({ "parent_id": null, "after": a1 })).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.body["errors"][0]["path"], "/after");
    let r = send(
        &app,
        Method::POST,
        &mv(&a),
        Some(json!({ "parent_id": null })),
        &[("if-match", "\"1\"")],
    )
    .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    let r = post(&app, &mv(&a), json!({ "parent": null })).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);

    // A tree from a root by path.
    let r = get(&app, "/admin/api/collections/pages/tree?root=c").await;
    assert_eq!(paths(&r.body), ["1:c/a", "2:c/a/a1"]);
}
