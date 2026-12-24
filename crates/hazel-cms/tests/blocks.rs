//! Content blocks (M12): a field holding a list of typed items (the runbook's `steps`).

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
        .media(hazel_cms::Media::fs(dir.path().join("media")))
        .identity(TestIdentity)
        .build()
        .await
        .unwrap();
    let app = cms.router();
    (cms, app, dir)
}

fn id(r: &Res) -> String {
    assert!(r.status.is_success(), "{} {}", r.status, r.body);
    r.body["id"].as_str().unwrap().to_owned()
}

fn paths(r: &Res) -> Vec<String> {
    r.body["errors"]
        .as_array()
        .map(|e| {
            e.iter()
                .map(|x| x["path"].as_str().unwrap_or_default().to_owned())
                .collect()
        })
        .unwrap_or_default()
}

async fn publish(app: &Router, id: &str) {
    let r = post(app, &format!("{PAGES}/{id}/publish"), json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

async fn runbook(app: &Router, title: &str, steps: Value) -> Res {
    post(
        app,
        PAGES,
        json!({ "type": "runbook", "data": { "title": title, "owner": "ops", "steps": steps } }),
    )
    .await
}

#[tokio::test]
async fn items_are_checked_by_their_kind() {
    let (_cms, app, _dir) = open_cms().await;
    let ok = runbook(
        &app,
        "Deploy",
        json!([
            { "type": "step", "title": "Build" },
            { "type": "command", "command": "make deploy", "expect": "done" },
        ]),
    )
    .await;
    assert_eq!(ok.status, StatusCode::CREATED, "{}", ok.body);
    assert_eq!(ok.body["data"]["steps"][1]["type"], "command");

    // Errors point at the item's field, not at the whole item.
    let r = runbook(
        &app,
        "Bad",
        json!([
            { "type": "step", "title": "" },
            { "type": "command" },
            { "type": "video", "url": "x" },
            { "title": "no kind" },
            { "type": "step", "title": "x", "command": "a field of another kind" },
        ]),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    let p = paths(&r);
    for want in [
        "/data/steps/0/title",
        "/data/steps/1",
        "/data/steps/2/type",
        "/data/steps/3",
        "/data/steps/4",
    ] {
        assert!(p.iter().any(|x| x == want), "{want} in {p:?}");
    }
    assert!(r.body.to_string().contains("command"), "{}", r.body);

    // PATCH: same errors; `null` removes the list.
    let deploy = id(&ok);
    let r = send(
        &app,
        Method::PATCH,
        &format!("{PAGES}/{deploy}"),
        Some(json!({ "data": { "steps": [{ "type": "check" }] } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(paths(&r), ["/data/steps/0"]);
    let r = send(
        &app,
        Method::PATCH,
        &format!("{PAGES}/{deploy}"),
        Some(json!({ "data": { "steps": null } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(r.body["data"].get("steps").is_none(), "{}", r.body);

    // Too many items.
    let many: Vec<Value> = (0..51)
        .map(|i| json!({ "type": "step", "title": format!("{i}") }))
        .collect();
    let r = runbook(&app, "Long", Value::Array(many)).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(paths(&r), ["/data/steps"]);

    // Media in an item must exist and be an image.
    let r = runbook(&app, "Pic", json!([{ "type": "screenshot", "image": "nope" }])).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(paths(&r), ["/data/steps/0/image"]);
    let up = upload(&app, "shot.png", "image/png", &png(4, 3, 0), Some("A shot"), &[]).await;
    let media = up.body["id"].as_str().unwrap().to_owned();
    let r = runbook(&app, "Pic", json!([{ "type": "screenshot", "image": media }])).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let r = get(&app, &format!("/admin/api/media/{media}/usage")).await;
    assert_eq!(r.body["items"].as_array().map(Vec::len), Some(1), "{}", r.body);
}

#[tokio::test]
async fn links_relations_and_search_inside_items() {
    let (_cms, app, _dir) = open_cms().await;
    let target = id(&post(&app, PAGES, json!({ "data": { "title": "Rollback guide" } })).await);
    let hidden = id(&post(&app, PAGES, json!({ "data": { "title": "Draft notes" } })).await);
    let r = runbook(
        &app,
        "Deploy",
        json!([
            { "type": "step", "title": "Prepare", "body": "Read [[Rollback guide]] first. Kubernetes flamingo." },
            { "type": "check", "what": "Health", "page": target },
            { "type": "check", "what": "Notes", "page": hidden },
        ]),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let deploy = id(&r);
    // `[[Title]]` in an item's Markdown becomes an id link on save.
    let body = r.body["data"]["steps"][0]["body"].as_str().unwrap();
    assert!(body.contains(&format!("(entry:{target}~rollback-guide)")), "{body}");

    // Links from items count as links of the blocks field.
    let r = get(&app, &format!("{PAGES}/{target}/backlinks")).await;
    let items = r.body["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{}", r.body);
    assert_eq!(items[0]["fields"], json!(["steps"]));

    // Search reads the items.
    let r = get(&app, "/admin/api/search?q=flamingo").await;
    assert_eq!(r.body["items"][0]["id"], deploy, "{}", r.body);

    // Public: links rewritten in items, trees per item, unpublished relations left out.
    publish(&app, &target).await;
    publish(&app, &deploy).await;
    let r = get(&app, &format!("/api/v1/pages/{deploy}?md=tree")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let steps = &r.body["data"]["steps"];
    assert!(
        steps[0]["body"].as_str().unwrap().contains("(/wiki/rollback-guide)"),
        "{steps}"
    );
    assert_eq!(steps[1]["page"], target.as_str());
    assert!(steps[2].get("page").is_none(), "{steps}");
    assert_eq!(steps[2]["what"], "Notes");
    assert_eq!(r.body["links"][&target]["url"], "/wiki/rollback-guide");
    let md = &r.body["md"]["steps"];
    assert_eq!(md.as_array().map(Vec::len), Some(3), "{md}");
    assert_eq!(md[0]["body"]["type"], "root");
    assert!(md[0]["body"].to_string().contains("/wiki/rollback-guide"), "{md}");
    assert!(md[1].is_null());
}

#[tokio::test]
async fn openapi_has_a_schema_per_kind() {
    let (_cms, app, _dir) = open_cms().await;
    for uri in ["/api/v1/openapi.json", "/admin/api/openapi.json"] {
        let spec = get(&app, uri).await.body;
        let s = &spec["components"]["schemas"];
        let union = &s["PagesStepsBlock"];
        assert_eq!(union["discriminator"]["propertyName"], "type", "{uri}");
        assert_eq!(union["oneOf"].as_array().map(Vec::len), Some(4), "{uri}");
        assert_eq!(s["PagesStepsCommandBlock"]["properties"]["type"]["const"], "command");
        assert_eq!(
            s["PagesRunbookData"]["properties"]["steps"]["items"]["$ref"],
            "#/components/schemas/PagesStepsBlock"
        );
    }
    // In public responses a relation of an item may be left out, so it is never required there.
    let spec = get(&app, "/api/v1/openapi.json").await.body;
    assert_eq!(
        spec["components"]["schemas"]["PagesStepsCheckBlock"]["required"],
        json!(["type", "what"])
    );
}

#[test]
fn models_refuse_nested_blocks() {
    let err = hazel_cms_core::Model::from_yaml(
        "x",
        r#"
title_field: t
fields:
  t: { type: string }
  a:
    type: blocks
    blocks:
      outer: { fields: { inner: { type: blocks, blocks: { b: {} } } } }
"#,
    )
    .unwrap_err();
    assert!(err.to_string().contains("no nested sections"), "{err}");
}
