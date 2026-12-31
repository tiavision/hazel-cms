//! Preview links and scheduled publishing (M14).

mod common;

use axum::Router;
use common::*;
use http::{Method, StatusCode};
use serde_json::{Value, json};

const PAGES: &str = "/admin/api/collections/pages/entries";

const PAGES_MODEL: &str = r#"
kind: tree
title_field: title
slug_field: slug
x-cms-preview-url: https://site.example/{path}
fields:
  title: { type: string, minLength: 1, required: true }
  slug: { type: string }
  body: { type: string, x-cms-widget: markdown }
"#;

const SETTINGS_MODEL: &str = r#"
kind: singleton
fields:
  name: { type: string, required: true }
"#;

async fn open_cms() -> (hazel_cms::Cms, Router, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let cms = hazel_cms::Cms::builder()
        .models(vec![
            hazel_cms::Model::from_yaml("pages", PAGES_MODEL).unwrap(),
            hazel_cms::Model::from_yaml("settings", SETTINGS_MODEL).unwrap(),
        ])
        .database(hazel_cms::Database::path(dir.path().join("cms.db")))
        .identity(TestIdentity)
        .build()
        .await
        .unwrap();
    let app = cms.router();
    (cms, app, dir)
}

async fn create(app: &Router, title: &str, parent: Option<&str>) -> Value {
    let r = post(app, PAGES, json!({ "data": { "title": title }, "parent_id": parent })).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    r.body
}

async fn schedule(app: &Router, url: &str, body: Value) -> Res {
    send(app, Method::PUT, url, Some(body), &[]).await
}

#[tokio::test]
async fn a_preview_link_serves_the_draft_until_it_expires() {
    let (_cms, app, _dir) = open_cms().await;
    let guide = create(&app, "Guide", None).await;
    let gid = guide["id"].as_str().unwrap();
    let setup = create(&app, "Setup", Some(gid)).await;
    let sid = setup["id"].as_str().unwrap();
    let r = send(
        &app,
        Method::PATCH,
        &format!("{PAGES}/{sid}"),
        Some(json!({ "data": { "body": "Draft text" } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    // Never published: the public API has nothing, the preview link has the draft.
    let r = post(&app, &format!("{PAGES}/{sid}/preview"), json!({})).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let token = r.body["token"].as_str().unwrap().to_owned();
    assert_eq!(
        r.body["url"],
        format!("https://site.example/guide/setup?preview={token}")
    );
    assert_eq!(r.body["expires_at"].as_str().unwrap().len(), 24, "{}", r.body);
    let r = get(&app, &format!("/api/v1/pages/{sid}")).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = get(&app, &format!("/api/v1/pages/{sid}?preview={token}&md=tree")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["data"]["body"], "Draft text");
    assert_eq!(r.body["path"], "guide/setup");
    assert!(r.body["md"]["body"].is_object(), "{}", r.body);
    assert_eq!(r.headers["cache-control"], "private, no-store");
    // By path too; another page with the same token is served as usual (published only).
    let r = get(&app, &format!("/api/v1/pages/by-path?path=guide/setup&preview={token}")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = get(&app, &format!("/api/v1/pages/{gid}?preview={token}")).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    // A wrong token is refused.
    let r = get(&app, &format!("/api/v1/pages/{sid}?preview=nope")).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    assert_eq!(r.body["code"], "invalid_preview");

    // Singletons too; their preview has no page when the model names none.
    let r = send(
        &app,
        Method::PUT,
        "/admin/api/singletons/settings",
        Some(json!({ "data": { "name": "Site" } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let r = post(&app, "/admin/api/singletons/settings/preview", json!({})).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    assert_eq!(r.body["url"], Value::Null);
    let t = r.body["token"].as_str().unwrap();
    let r = get(&app, &format!("/api/v1/settings?preview={t}")).await;
    assert_eq!(r.body["data"]["name"], "Site");

    // The model info tells the admin there is a preview page.
    let r = get(&app, "/admin/api/models/pages").await;
    assert_eq!(r.body["preview"], true);
    let r = get(&app, "/admin/api/models/settings").await;
    assert_eq!(r.body["preview"], false);
}

#[tokio::test]
async fn scheduled_publish_and_unpublish_run_when_due() {
    let (cms, app, _dir) = open_cms().await;
    let page = create(&app, "News", None).await;
    let id = page["id"].as_str().unwrap();
    let url = format!("{PAGES}/{id}/schedule");

    // Bad input.
    let r = schedule(&app, &url, json!({ "publish_at": "tomorrow" })).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.body["errors"][0]["path"], "/publish_at");
    let r = schedule(
        &app,
        &url,
        json!({ "publish_at": "2030-01-02T00:00:00Z", "unpublish_at": "2030-01-01T00:00:00Z" }),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    // Authors may not schedule.
    let r = send(
        &app,
        Method::PUT,
        &url,
        Some(json!({ "publish_at": "2030-01-01T00:00:00Z" })),
        &[("x-test-role", "author")],
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);

    // In the future: stored (normalized to UTC), listed, nothing happens yet.
    let r = schedule(&app, &url, json!({ "publish_at": "2030-01-01T10:00:00+01:00" })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["publish_at"], "2030-01-01T09:00:00.000Z");
    assert_eq!(r.body["unpublish_at"], Value::Null);
    let r = get(&app, &format!("{PAGES}?status=scheduled")).await;
    assert_eq!(r.body["items"].as_array().unwrap().len(), 1, "{}", r.body);
    assert_eq!(cms.publish_due().await, 0);

    // Due: published by the next check, as the user who scheduled it; the schedule is gone.
    let r = send(
        &app,
        Method::PUT,
        &url,
        Some(json!({ "publish_at": "2020-01-01T00:00:00Z", "unpublish_at": "2999-01-01T00:00:00Z" })),
        &[("x-test-user", "planner")],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    // The draft as it is when due is what goes out.
    let r = send(
        &app,
        Method::PATCH,
        &format!("{PAGES}/{id}"),
        Some(json!({ "data": { "body": "Latest" } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(cms.publish_due().await, 1);
    let r = get(&app, &format!("{PAGES}/{id}")).await;
    assert_eq!(r.body["status"], "published");
    assert_eq!(r.body["publish_at"], Value::Null);
    assert_eq!(r.body["unpublish_at"], "2999-01-01T00:00:00.000Z");
    assert_eq!(r.body["updated_by"], "planner");
    let r = get(&app, &format!("/api/v1/pages/{id}")).await;
    assert_eq!(r.body["data"]["body"], "Latest");

    // Unpublishing when due; a manual unpublish clears a pending one.
    let r = schedule(&app, &url, json!({ "unpublish_at": "2020-01-01T00:00:00Z" })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(cms.publish_due().await, 1);
    let r = get(&app, &format!("/api/v1/pages/{id}")).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);

    // `null` clears.
    schedule(&app, &url, json!({ "publish_at": "2030-01-01T00:00:00Z" })).await;
    let r = schedule(&app, &url, json!({ "publish_at": null })).await;
    assert_eq!(r.body["publish_at"], Value::Null);
    let r = get(&app, &format!("{PAGES}?status=scheduled")).await;
    assert_eq!(r.body["items"].as_array().unwrap().len(), 0, "{}", r.body);

    // A publish that fails (the draft no longer validates) is dropped, not retried forever.
    let r = schedule(&app, &url, json!({ "publish_at": "2020-01-01T00:00:00Z" })).await;
    assert_eq!(r.status, StatusCode::OK);
    let r = send(&app, Method::DELETE, &format!("{PAGES}/{id}"), None, &[]).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    assert_eq!(cms.publish_due().await, 0);
    assert_eq!(cms.publish_due().await, 0);
}

/// Otherwise an author's later edit would go online without anyone looking at it.
#[tokio::test]
async fn an_author_cannot_change_what_is_scheduled() {
    let (_cms, app, _dir) = open_cms().await;
    let author = &[("x-test-user", "bo"), ("x-test-role", "author")];
    let body = json!({ "data": { "title": "Draft" } });
    let r = send(&app, Method::POST, PAGES, Some(body), author).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let url = format!("{PAGES}/{}", r.body["id"].as_str().unwrap());
    let schedule_url = format!("{url}/schedule");
    let r = schedule(&app, &schedule_url, json!({ "publish_at": "2999-01-01T00:00:00Z" })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    let edit = json!({ "data": { "title": "Changed" } });
    let r = send(&app, Method::PATCH, &url, Some(edit.clone()), author).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    assert_eq!(r.body["code"], "scheduled");
    // An editor may, and the author again once it is cancelled.
    let r = send(&app, Method::PATCH, &url, Some(edit.clone()), &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = schedule(&app, &schedule_url, json!({ "publish_at": null })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = send(&app, Method::PATCH, &url, Some(edit), author).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

#[tokio::test]
async fn a_scheduled_publish_that_fails_says_why_on_the_entry() {
    let (cms, app, _dir) = open_cms().await;
    let first = create(&app, "News", None).await;
    let first = format!("{PAGES}/{}", first["id"].as_str().unwrap());
    assert_eq!(
        post(&app, &format!("{first}/publish"), json!({})).await.status,
        StatusCode::OK
    );
    let rename = json!({ "data": { "slug": "old-news" } });
    assert_eq!(
        send(&app, Method::PATCH, &first, Some(rename), &[]).await.status,
        StatusCode::OK
    );
    // The address of the draft is free, but not that of the published copy.
    let page = create(&app, "News", None).await;
    assert_eq!(page["schedule_failed"], Value::Null);
    let page = format!("{PAGES}/{}", page["id"].as_str().unwrap());
    let past = json!({ "publish_at": "2020-01-01T00:00:00Z" });
    schedule(&app, &format!("{page}/schedule"), past.clone()).await;
    assert_eq!(cms.publish_due().await, 0);

    let r = get(&app, &page).await;
    assert_eq!(r.body["status"], "draft");
    assert_eq!(r.body["publish_at"], Value::Null);
    let failed = &r.body["schedule_failed"];
    assert_eq!(failed["op"], "publish", "{}", r.body);
    assert_eq!(failed["at"], "2020-01-01T00:00:00.000Z");
    assert_eq!(failed["errors"][0]["code"], "taken", "{failed}");
    let r = get(&app, &format!("{PAGES}?status=scheduled")).await;
    assert_eq!(r.body["items"].as_array().unwrap().len(), 1, "{}", r.body);

    // Put right and planned again.
    assert_eq!(
        post(&app, &format!("{first}/publish"), json!({})).await.status,
        StatusCode::OK
    );
    let r = schedule(&app, &format!("{page}/schedule"), past).await;
    assert_eq!(r.body["schedule_failed"], Value::Null);
    assert_eq!(cms.publish_due().await, 1);
    let r = get(&app, &page).await;
    assert_eq!(r.body["status"], "published");
    assert_eq!(r.body["schedule_failed"], Value::Null);
}
