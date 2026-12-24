//! Localization (M11): one version per language, each with its own draft, publish, slug and path.

mod common;

use axum::Router;
use common::*;
use http::{Method, StatusCode};
use serde_json::{Value, json};

const DOCS: &str = "/admin/api/collections/docs/entries";

const DOCS_MODEL: &str = r#"
kind: tree
title_field: title
slug_field: slug
localized: true
x-cms-url: /{locale}/docs/{path}
fields:
  title: { type: string, minLength: 1, required: true }
  slug: { type: string }
  body: { type: string, x-cms-widget: markdown, x-cms-search: true }
  owner: { type: string, x-cms-localized: false }
"#;

const NOTES_MODEL: &str = r#"
kind: collection
title_field: title
slug_field: slug
fields:
  title: { type: string, minLength: 1, required: true }
  slug: { type: string }
  body: { type: string, x-cms-widget: markdown }
"#;

async fn open_cms() -> (sintera::Cms, Router, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let models = vec![
        sintera::Model::from_yaml("docs", DOCS_MODEL).unwrap(),
        sintera::Model::from_yaml("notes", NOTES_MODEL).unwrap(),
    ];
    let cms = sintera::Cms::builder()
        .models(models)
        .locales(["en", "de"])
        .database(sintera::Database::path(dir.path().join("cms.db")))
        .identity(TestIdentity)
        .build()
        .await
        .unwrap();
    let app = cms.router();
    (cms, app, dir)
}

async fn create(app: &Router, title: &str, parent: Option<&str>) -> String {
    let r = post(app, DOCS, json!({ "data": { "title": title }, "parent_id": parent })).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    assert_eq!(r.body["locale"], "en");
    r.body["id"].as_str().unwrap().to_owned()
}

async fn translate(app: &Router, id: &str, locale: &str) -> Value {
    let r = post(app, &format!("{DOCS}/{id}/translations"), json!({ "locale": locale })).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    r.body
}

async fn patch(app: &Router, id: &str, locale: &str, data: Value) -> Value {
    let r = send(
        app,
        Method::PATCH,
        &format!("{DOCS}/{id}?locale={locale}"),
        Some(json!({ "data": data })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    r.body
}

async fn publish(app: &Router, id: &str, locale: &str) {
    let r = post(app, &format!("{DOCS}/{id}/publish?locale={locale}"), json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

#[tokio::test]
async fn each_language_has_its_own_draft_slug_and_publish() {
    let (_cms, app, _dir) = open_cms().await;
    let home = create(&app, "Home", None).await;

    // German starts as a copy of English, then gets its own title and slug.
    let de = translate(&app, &home, "de").await;
    assert_eq!(de["id"], home.as_str());
    assert_eq!(de["locale"], "de");
    assert_eq!(de["data"]["title"], "Home");
    assert_eq!(de["slug"], "home", "same slug is fine in another language");
    let de = patch(
        &app,
        &home,
        "de",
        json!({ "title": "Startseite", "slug": "start", "body": "Willkommen" }),
    )
    .await;
    assert_eq!(de["path"], "start");
    let locales: Vec<&str> = de["locales"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["locale"].as_str().unwrap())
        .collect();
    assert_eq!(locales, ["de", "en"]);

    // A second translation into the same language is refused; so is an unknown language.
    let r = post(&app, &format!("{DOCS}/{home}/translations"), json!({ "locale": "de" })).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    let r = get(&app, &format!("{DOCS}/{home}?locale=fr")).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);

    // The English draft is untouched; shared fields follow every save.
    let en = get(&app, &format!("{DOCS}/{home}")).await;
    assert_eq!(en.body["data"]["title"], "Home");
    assert_eq!(en.body["path"], "home");
    let before = en.body["rev"].as_i64().unwrap();
    patch(&app, &home, "de", json!({ "owner": "Docs team" })).await;
    let en = get(&app, &format!("{DOCS}/{home}?locale=en")).await;
    assert_eq!(
        en.body["data"]["owner"], "Docs team",
        "owner is shared: x-cms-localized: false"
    );
    // The other language gets a revision of its own, which says where the change came from.
    assert_eq!(en.body["rev"].as_i64().unwrap(), before + 1);
    let revs = get(&app, &format!("{DOCS}/{home}/revisions?locale=en")).await;
    assert_eq!(
        revs.body["items"][0]["message"],
        "Shared fields changed in the `de` version"
    );
    // A save that leaves the shared fields alone leaves the other language alone.
    patch(&app, &home, "de", json!({ "body": "Willkommen!" })).await;
    let en2 = get(&app, &format!("{DOCS}/{home}?locale=en")).await;
    assert_eq!(en2.body["rev"], en.body["rev"]);

    // German publishes alone.
    publish(&app, &home, "de").await;
    let r = get(&app, &format!("/api/v1/docs/{home}?locale=de")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["locale"], "de");
    assert_eq!(r.body["locales"], json!(["de"]));
    assert_eq!(r.body["data"]["title"], "Startseite");
    let r = get(&app, &format!("/api/v1/docs/{home}")).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "English is not published");
    let r = get(&app, "/api/v1/docs/by-path?path=start&locale=de").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = get(&app, "/api/v1/docs/by-path?path=start").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "paths are per language");

    // Lists and the tree are per language.
    let r = get(&app, "/api/v1/docs?locale=de").await;
    assert_eq!(r.body["items"].as_array().unwrap().len(), 1);
    let r = get(&app, "/api/v1/docs").await;
    assert_eq!(r.body["items"].as_array().unwrap().len(), 0);
    let r = get(&app, "/api/v1/docs/tree?locale=de").await;
    assert_eq!(r.body["items"][0]["path"], "start");
    let r = get(&app, &format!("{DOCS}?locale=de")).await;
    assert_eq!(r.body["items"].as_array().unwrap().len(), 1);
    assert_eq!(r.body["items"][0]["locale"], "de");
    assert_eq!(r.body["items"][0]["locales"].as_array().unwrap().len(), 2);

    // Search looks in one language at a time.
    let r = get(&app, "/api/v1/search?q=willkommen&locale=de").await;
    assert_eq!(r.body["items"].as_array().unwrap().len(), 1, "{}", r.body);
    assert_eq!(r.body["items"][0]["url"], "/de/docs/start");
    let r = get(&app, "/api/v1/search?q=willkommen").await;
    assert_eq!(r.body["items"].as_array().unwrap().len(), 0, "{}", r.body);

    // Deleting the German version leaves the English one.
    let r = send(&app, Method::DELETE, &format!("{DOCS}/{home}?locale=de"), None, &[]).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    let r = get(&app, &format!("{DOCS}/{home}?locale=de")).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert_eq!(r.body["code"], "not_translated");
    assert_eq!(r.body["locales"], json!(["en"]));
    assert_eq!(get(&app, &format!("{DOCS}/{home}")).await.status, StatusCode::OK);
}

#[tokio::test]
async fn trees_links_and_fallback_follow_the_language() {
    let (_cms, app, _dir) = open_cms().await;
    let guide = create(&app, "Guide", None).await;
    let setup = create(&app, "Setup", Some(&guide)).await;

    // A page's parent must exist in its language first.
    let r = post(&app, &format!("{DOCS}/{setup}/translations"), json!({ "locale": "de" })).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.body["errors"][0]["path"], "/locale");
    translate(&app, &guide, "de").await;
    patch(&app, &guide, "de", json!({ "title": "Anleitung", "slug": "anleitung" })).await;
    let de = translate(&app, &setup, "de").await;
    assert_eq!(de["path"], "anleitung/setup");
    assert_eq!(de["parent_id"], guide.as_str());

    // Links resolve to the linking page's language, else the default.
    patch(
        &app,
        &guide,
        "de",
        json!({ "body": format!("Siehe [Einrichtung](entry:{setup}).") }),
    )
    .await;
    publish(&app, &setup, "en").await;
    publish(&app, &guide, "de").await;
    let r = get(&app, &format!("/api/v1/docs/{guide}?locale=de")).await;
    assert_eq!(
        r.body["data"]["body"], "Siehe [Einrichtung](/en/docs/guide/setup).",
        "German Setup is not published, so the link goes to English"
    );
    publish(&app, &setup, "de").await;
    let r = get(&app, &format!("/api/v1/docs/{guide}?locale=de")).await;
    assert_eq!(r.body["data"]["body"], "Siehe [Einrichtung](/de/docs/anleitung/setup).");
    assert_eq!(r.body["breadcrumbs"], json!([]));
    let r = get(&app, &format!("/api/v1/docs/{setup}?locale=de")).await;
    assert_eq!(r.body["breadcrumbs"][0]["path"], "anleitung");

    // `fallback=true` serves the default language where a translation is missing.
    let about = create(&app, "About", None).await;
    publish(&app, &about, "en").await;
    let r = get(&app, &format!("/api/v1/docs/{about}?locale=de")).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = get(&app, &format!("/api/v1/docs/{about}?locale=de&fallback=true")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["locale"], "en");
    let r = get(&app, "/api/v1/docs?locale=de&fallback=true&sort=path").await;
    let got: Vec<(&str, &str)> = r.body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| (i["path"].as_str().unwrap(), i["locale"].as_str().unwrap()))
        .collect();
    assert_eq!(got, [("about", "en"), ("anleitung", "de"), ("anleitung/setup", "de")]);

    // Backlinks are per language.
    let r = get(&app, &format!("/api/v1/docs/{setup}/backlinks?locale=de")).await;
    assert_eq!(r.body["items"].as_array().unwrap().len(), 1, "{}", r.body);
    let r = get(&app, &format!("/api/v1/docs/{setup}/backlinks")).await;
    assert_eq!(r.body["items"].as_array().unwrap().len(), 0, "{}", r.body);

    // Models that are not localized have no languages.
    let r = post(
        &app,
        "/admin/api/collections/notes/entries",
        json!({ "data": { "title": "A note" } }),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    assert!(r.body.get("locale").is_none());
    assert!(r.body.get("locales").is_none());
}

#[tokio::test]
async fn a_model_that_becomes_localized_keeps_its_entries_in_the_default_language() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("cms.db");
    let plain = DOCS_MODEL.replace("localized: true", "localized: false");
    let cms = sintera::Cms::builder()
        .models(vec![sintera::Model::from_yaml("docs", &plain).unwrap()])
        .database(sintera::Database::path(db.clone()))
        .identity(TestIdentity)
        .build()
        .await
        .unwrap();
    let app = cms.router();
    let r = post(&app, DOCS, json!({ "data": { "title": "Old page" } })).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let id = r.body["id"].as_str().unwrap().to_owned();
    drop(app);
    drop(cms);

    let cms = sintera::Cms::builder()
        .models(vec![sintera::Model::from_yaml("docs", DOCS_MODEL).unwrap()])
        .locales(["de", "en"])
        .database(sintera::Database::path(db))
        .identity(TestIdentity)
        .build()
        .await
        .unwrap();
    let app = cms.router();
    let r = get(&app, &format!("{DOCS}/{id}")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["locale"], "de", "the default language is the first configured");

    // Localized models need languages.
    let err = sintera::Cms::builder()
        .models(vec![sintera::Model::from_yaml("docs", DOCS_MODEL).unwrap()])
        .database(sintera::Database::path(dir.path().join("other.db")))
        .build()
        .await;
    assert!(err.is_err());
}
