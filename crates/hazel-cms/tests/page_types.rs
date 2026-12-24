//! Page types (M9): per-type fields, where a type may go, type changes, and `?type=`.

mod common;

use axum::Router;
use common::*;
use http::{Method, StatusCode};
use serde_json::{Value, json};

const PAGES: &str = "/admin/api/collections/pages/entries";

async fn open_cms() -> (hazel_cms::Cms, Router, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let cms = hazel_cms::Cms::builder()
        .models_dir(models_dir())
        .database(hazel_cms::Database::path(dir.path().join("cms.db")))
        .identity(TestIdentity)
        .build()
        .await
        .unwrap();
    let app = cms.router();
    (cms, app, dir)
}

async fn create(app: &Router, body: Value) -> Res {
    post(app, PAGES, body).await
}

async fn patch(app: &Router, id: &str, body: Value) -> Res {
    send(app, Method::PATCH, &format!("{PAGES}/{id}"), Some(body), &[]).await
}

fn id(r: &Res) -> String {
    assert!(r.status.is_success(), "{} {}", r.status, r.body);
    r.body["id"].as_str().unwrap().to_owned()
}

fn error_path(r: &Res) -> &str {
    r.body["errors"][0]["path"].as_str().unwrap_or_default()
}

#[tokio::test]
async fn types_have_their_own_fields() {
    let (_cms, app, _dir) = open_cms().await;

    // No type: the default type, which has no `owner`.
    let r = create(&app, json!({ "data": { "title": "Start" } })).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    assert_eq!(r.body["type"], "page");
    let start = id(&r);
    let r = create(&app, json!({ "data": { "title": "X", "owner": "ops" } })).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);

    // A runbook needs its owner.
    let r = create(&app, json!({ "type": "runbook", "data": { "title": "Deploy" } })).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert!(
        r.body["errors"][0]["message"].as_str().unwrap().contains("owner"),
        "{}",
        r.body
    );
    let r = create(
        &app,
        json!({ "type": "runbook", "parent_id": start, "data": { "title": "Deploy", "owner": "ops" } }),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    assert_eq!(r.body["type"], "runbook");
    let deploy = id(&r);

    // Unknown types are refused by the request schema.
    let r = create(&app, json!({ "type": "chapter", "data": { "title": "X" } })).await;
    assert!(r.status.is_client_error(), "{}", r.body);

    // The tree and the type filter know the types.
    let r = get(&app, "/admin/api/collections/pages/tree").await;
    let types: Vec<&str> = r.body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["type"].as_str().unwrap())
        .collect();
    assert_eq!(types, ["page", "runbook"]);
    let r = get(&app, &format!("{PAGES}?type=runbook")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["items"].as_array().unwrap().len(), 1);
    assert_eq!(r.body["items"][0]["id"], deploy.as_str());
    let r = get(&app, &format!("{PAGES}?type=page")).await;
    assert_eq!(r.body["items"].as_array().unwrap().len(), 1);
    assert_eq!(r.body["items"][0]["id"], start.as_str());
    let r = get(&app, &format!("{PAGES}?type=chapter")).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);

    // Public copies carry the type they were published with.
    let r = post(&app, &format!("{PAGES}/{deploy}/publish"), json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = post(&app, &format!("{PAGES}/{start}/publish"), json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = get(&app, "/api/v1/pages/by-path?path=start/deploy").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["type"], "runbook");
    assert_eq!(r.body["data"]["owner"], "ops");
    let r = get(&app, "/api/v1/pages?type=runbook").await;
    assert_eq!(r.body["items"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn child_rules_hold_on_create_move_and_type_change() {
    let (_cms, app, _dir) = open_cms().await;
    let guide = id(&create(&app, json!({ "data": { "title": "Guide" } })).await);
    let ops = id(&create(
        &app,
        json!({ "type": "runbook", "data": { "title": "Ops", "owner": "a" } }),
    )
    .await);

    // Runbooks hold only runbooks.
    let r = create(&app, json!({ "parent_id": ops, "data": { "title": "Note" } })).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(error_path(&r), "/parent_id");
    let sub = id(&create(
        &app,
        json!({ "type": "runbook", "parent_id": ops, "data": { "title": "Restart", "owner": "a" } }),
    )
    .await);

    // A page cannot move under a runbook; a runbook can.
    let mv = |id: &str| format!("{PAGES}/{id}/move");
    let r = post(&app, &mv(&guide), json!({ "parent_id": ops })).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(error_path(&r), "/parent_id");
    let r = patch(&app, &guide, json!({ "parent_id": ops })).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    let r = post(&app, &mv(&sub), json!({ "parent_id": guide })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = post(&app, &mv(&sub), json!({ "parent_id": ops })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    // Pages may hold any type, so `ops` can become a page: it loses `owner`, keeps its child.
    let r = patch(&app, &ops, json!({ "type": "page" })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["type"], "page");
    assert!(r.body["data"].get("owner").is_none(), "{}", r.body);

    // Back to a runbook: it needs an owner again.
    let r = patch(&app, &ops, json!({ "type": "runbook" })).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert!(
        r.body["errors"][0]["message"].as_str().unwrap().contains("owner"),
        "{}",
        r.body
    );
    let r = patch(&app, &ops, json!({ "type": "runbook", "data": { "owner": "b" } })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    // A page holding a page cannot become a runbook.
    id(&create(&app, json!({ "parent_id": guide, "data": { "title": "Child" } })).await);
    let r = patch(&app, &guide, json!({ "type": "runbook", "data": { "owner": "c" } })).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(error_path(&r), "/type");
    assert!(
        r.body["errors"][0]["message"].as_str().unwrap().contains("guide/child"),
        "{}",
        r.body
    );
}

#[tokio::test]
async fn restore_brings_back_the_type() {
    let (_cms, app, _dir) = open_cms().await;
    let r = create(
        &app,
        json!({ "type": "runbook", "data": { "title": "Ops", "owner": "a" } }),
    )
    .await;
    let ops = id(&r);
    let rev = r.body["rev"].as_i64().unwrap();
    let r = patch(&app, &ops, json!({ "type": "page" })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    let r = get(&app, &format!("{PAGES}/{ops}/revisions/{rev}")).await;
    assert_eq!(r.body["type"], "runbook", "{}", r.body);
    let r = post(&app, &format!("{PAGES}/{ops}/revisions/{rev}/restore"), json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["type"], "runbook");
    assert_eq!(r.body["data"]["owner"], "a");
}
