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

async fn open_cms() -> (hazel_cms::Cms, Router, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let models = vec![
        hazel_cms::Model::from_yaml("docs", DOCS_MODEL).unwrap(),
        hazel_cms::Model::from_yaml("notes", NOTES_MODEL).unwrap(),
    ];
    let cms = hazel_cms::Cms::builder()
        .models(models)
        .locales(["en", "de"])
        .database(hazel_cms::Database::path(dir.path().join("cms.db")))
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

    // The tree is shared by every language. A page can be translated before its parent; its
    // path then uses the parent's default-language slug, until the parent has a German version.
    let de = translate(&app, &setup, "de").await;
    assert_eq!(de["path"], "guide/setup");
    assert_eq!(de["parent_id"], guide.as_str());
    translate(&app, &guide, "de").await;
    patch(&app, &guide, "de", json!({ "title": "Anleitung", "slug": "anleitung" })).await;
    let de = get(&app, &format!("{DOCS}/{setup}?locale=de")).await;
    assert_eq!(de.body["path"], "anleitung/setup");
    let en = get(&app, &format!("{DOCS}/{setup}")).await;
    assert_eq!(
        en.body["path"], "guide/setup",
        "the English path keeps the English slugs"
    );

    // A move in one language moves every language; so does a new parent in a save.
    let r = post(
        &app,
        &format!("{DOCS}/{setup}/move?locale=de"),
        json!({ "parent_id": null, "after": guide }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["path"], "setup");
    let en = get(&app, &format!("{DOCS}/{setup}")).await;
    assert_eq!(en.body["path"], "setup");
    assert_eq!(en.body["parent_id"], Value::Null);
    let tree = get(&app, "/admin/api/collections/docs/tree").await;
    let order: Vec<&str> = tree.body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["id"].as_str().unwrap())
        .collect();
    assert_eq!(order, [guide.as_str(), setup.as_str()]);
    let r = send(
        &app,
        Method::PATCH,
        &format!("{DOCS}/{setup}"),
        Some(json!({ "parent_id": guide })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let de = get(&app, &format!("{DOCS}/{setup}?locale=de")).await;
    assert_eq!(de.body["path"], "anleitung/setup");
    assert_eq!(de.body["parent_id"], guide.as_str());

    // A page that has subpages in any language keeps its last version.
    let r = send(&app, Method::DELETE, &format!("{DOCS}/{guide}?locale=en"), None, &[]).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    let en = get(&app, &format!("{DOCS}/{setup}")).await;
    assert_eq!(
        en.body["path"], "anleitung/setup",
        "now the German slug is the only one"
    );
    let r = send(&app, Method::DELETE, &format!("{DOCS}/{guide}?locale=de"), None, &[]).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    translate(&app, &guide, "en").await;
    patch(&app, &guide, "en", json!({ "title": "Guide", "slug": "guide" })).await;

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
    let cms = hazel_cms::Cms::builder()
        .models(vec![hazel_cms::Model::from_yaml("docs", &plain).unwrap()])
        .database(hazel_cms::Database::path(db.clone()))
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

    let cms = hazel_cms::Cms::builder()
        .models(vec![hazel_cms::Model::from_yaml("docs", DOCS_MODEL).unwrap()])
        .locales(["de", "en"])
        .database(hazel_cms::Database::path(db))
        .identity(TestIdentity)
        .build()
        .await
        .unwrap();
    let app = cms.router();
    let r = get(&app, &format!("{DOCS}/{id}")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["locale"], "de", "the default language is the first configured");

    // Localized models need languages.
    let err = hazel_cms::Cms::builder()
        .models(vec![hazel_cms::Model::from_yaml("docs", DOCS_MODEL).unwrap()])
        .database(hazel_cms::Database::path(dir.path().join("other.db")))
        .build()
        .await;
    assert!(err.is_err());
}

const TYPED_MODEL: &str = r#"
kind: tree
title_field: title
slug_field: slug
localized: true
fields:
  title: { type: string, minLength: 1, required: true }
  slug: { type: string }
types:
  page: { label: Page }
  runbook:
    label: Runbook
    fields:
      owner: { type: string, minLength: 1, required: true }
      notes: { type: string }
default_type: page
"#;

#[tokio::test]
async fn a_page_has_one_type_in_every_language() {
    let dir = tempfile::tempdir().unwrap();
    let cms = hazel_cms::Cms::builder()
        .models(vec![hazel_cms::Model::from_yaml("docs", TYPED_MODEL).unwrap()])
        .locales(["en", "de"])
        .database(hazel_cms::Database::path(dir.path().join("cms.db")))
        .identity(TestIdentity)
        .build()
        .await
        .unwrap();
    let app = cms.router();
    let id = create(&app, "Deploy", None).await;
    let de = translate(&app, &id, "de").await;
    assert_eq!(de["type"], "page");
    patch(&app, &id, "de", json!({ "title": "Ausrollen" })).await;

    // Turning the German version into a runbook turns the English one too; the fields the new
    // type needs are copied from the German save.
    let r = send(
        &app,
        Method::PATCH,
        &format!("{DOCS}/{id}?locale=de"),
        Some(json!({ "type": "runbook", "data": { "owner": "ops", "notes": "Erst testen" } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let en = get(&app, &format!("{DOCS}/{id}?locale=en")).await.body;
    assert_eq!(en["type"], "runbook");
    assert_eq!(en["data"]["title"], "Deploy", "its own fields stay");
    assert_eq!(en["data"]["owner"], "ops");
    assert_eq!(en["data"]["notes"], "Erst testen");
    let revs = get(&app, &format!("{DOCS}/{id}/revisions?locale=en")).await.body;
    assert_eq!(
        revs["items"][0]["message"], "Type changed in the `de` version",
        "{revs}"
    );

    // English keeps its own values when it changes the type back and forth.
    patch(&app, &id, "en", json!({ "notes": "Test first" })).await;
    let r = send(
        &app,
        Method::PATCH,
        &format!("{DOCS}/{id}?locale=en"),
        Some(json!({ "type": "page" })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let de = get(&app, &format!("{DOCS}/{id}?locale=de")).await.body;
    assert_eq!(de["type"], "page");
    assert!(de["data"].get("owner").is_none(), "{de}");
    let r = send(
        &app,
        Method::PATCH,
        &format!("{DOCS}/{id}?locale=en"),
        Some(json!({ "type": "runbook", "data": { "owner": "sre" } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let de = get(&app, &format!("{DOCS}/{id}?locale=de")).await.body;
    assert_eq!(de["data"]["owner"], "sre");

    // A new language version takes the entry's type.
    let other = create(&app, "Other", None).await;
    let r = send(
        &app,
        Method::PATCH,
        &format!("{DOCS}/{other}"),
        Some(json!({ "type": "runbook", "data": { "owner": "ops" } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let de = translate(&app, &other, "de").await;
    assert_eq!(de["type"], "runbook");
}

const AUTHOR: &[(&str, &str)] = &[("x-test-user", "bo"), ("x-test-role", "author")];

/// An author's translation of someone else's page is theirs, but not what every language shares.
#[tokio::test]
async fn an_author_cannot_reach_other_peoples_versions() {
    let (_cms, app, _dir) = open_cms().await;
    let page = create(&app, "Home", None).await;
    let other = create(&app, "Other", None).await;
    let uri = format!("{DOCS}/{page}");
    let r = send(
        &app,
        Method::POST,
        &format!("{uri}/translations"),
        Some(json!({ "locale": "de" })),
        AUTHOR,
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let first = r.body["rev"].as_i64().unwrap();
    let de = format!("{uri}?locale=de");
    let save = async |body: Value| send(&app, Method::PATCH, &de, Some(body), AUTHOR).await;

    let r = save(json!({ "data": { "title": "Start" } })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    for body in [
        json!({ "data": { "owner": "Bo" } }),
        json!({ "data": {}, "parent_id": other }),
    ] {
        let r = save(body).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
        assert_eq!(r.body["code"], "shared_with_others");
    }
    let r = send(
        &app,
        Method::POST,
        &format!("{uri}/move?locale=de"),
        Some(json!({ "parent_id": other })),
        AUTHOR,
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);

    // Nor by restoring a revision from before the shared field was set.
    patch(&app, &page, "en", json!({ "owner": "Ana" })).await;
    let restore = format!("{uri}/revisions/{first}/restore?locale=de");
    let r = send(&app, Method::POST, &restore, Some(json!({})), AUTHOR).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    assert_eq!(get(&app, &uri).await.body["data"]["owner"], "Ana");
    // An editor may.
    let editor = &[("x-test-user", "ed"), ("x-test-role", "editor")];
    let r = send(&app, Method::POST, &restore, Some(json!({})), editor).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

/// A shared field written into another language's draft is found there, and its links count.
#[tokio::test]
async fn shared_fields_update_the_other_languages_index() {
    let dir = tempfile::tempdir().unwrap();
    let model = DOCS_MODEL.replace(
        "  owner: { type: string, x-cms-localized: false }\n",
        "  notes: { type: string, x-cms-widget: markdown, x-cms-search: true, x-cms-localized: false }\n",
    );
    let cms = hazel_cms::Cms::builder()
        .models(vec![hazel_cms::Model::from_yaml("docs", &model).unwrap()])
        .locales(["en", "de"])
        .database(hazel_cms::Database::path(dir.path().join("cms.db")))
        .identity(TestIdentity)
        .build()
        .await
        .unwrap();
    let app = cms.router();
    let home = create(&app, "Home", None).await;
    let target = create(&app, "Target", None).await;
    translate(&app, &home, "de").await;
    translate(&app, &target, "de").await;
    patch(&app, &home, "de", json!({ "title": "Startseite" })).await;
    patch(
        &app,
        &home,
        "en",
        json!({ "notes": format!("Zeppelin [t](entry:{target})") }),
    )
    .await;
    for (locale, title) in [("en", "Home"), ("de", "Startseite")] {
        let r = get(&app, &format!("/admin/api/search?q=zeppelin&locale={locale}")).await;
        assert_eq!(r.body["items"][0]["title"], title, "{}", r.body);
        let r = get(&app, &format!("{DOCS}/{target}/backlinks?locale={locale}")).await;
        assert_eq!(r.body["items"][0]["locale"], locale, "{}", r.body);
    }
}

/// A CMS that starts without any language, as one for a site in one language does.
async fn cms_at(dir: &std::path::Path, config: &[&str]) -> Router {
    let cms = hazel_cms::Cms::builder()
        .models(vec![hazel_cms::Model::from_yaml("notes", NOTES_MODEL).unwrap()])
        .locales(config.iter().copied())
        .database(hazel_cms::Database::path(dir.join("cms.db")))
        .identity(TestIdentity)
        .build()
        .await
        .unwrap();
    cms.router()
}

async fn put(app: &Router, uri: &str, body: Value) -> Res {
    send(app, Method::PUT, uri, Some(body), &[]).await
}

fn shows() -> Value {
    json!({
        "label": "Shows",
        "kind": "collection",
        "title_field": "title",
        "slug_field": "slug",
        "fields": {
            "title": { "type": "string", "minLength": 1, "required": true },
            "slug": { "type": "string" },
            "on": { "type": "string", "format": "date" },
            "about": { "type": "string", "x-cms-widget": "markdown", "x-cms-search": true }
        }
    })
}

#[tokio::test]
async fn languages_are_added_while_the_cms_runs_and_stay() {
    let dir = tempfile::tempdir().unwrap();
    let app = cms_at(dir.path(), &[]).await;
    let etag = get(&app, "/api/v1/openapi.json").await.headers["etag"].clone();

    let r = put(&app, "/admin/api/locales", json!({ "locales": ["de", "en"] })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        get(&app, "/admin/api/models").await.body["locales"],
        json!(["de", "en"])
    );

    for (bad, at) in [
        (json!({ "locales": ["German"] }), "/locales/0"),
        (json!({ "locales": ["de", "de"] }), "/locales/1"),
        (json!({ "locales": "de" }), ""),
        (json!(["de"]), ""),
    ] {
        let r = put(&app, "/admin/api/locales", bad).await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
        assert_eq!(r.body["errors"][0]["path"], at, "{}", r.body);
    }
    let author = &[("x-test-user", "ann"), ("x-test-role", "author")];
    let r = send(
        &app,
        Method::PUT,
        "/admin/api/locales",
        Some(json!({ "locales": [] })),
        author,
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);

    // A new type in several languages, and its spec names them.
    let mut def = shows();
    def["localized"] = json!(true);
    let r = put(&app, "/admin/api/models/shows", def).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let spec = get(&app, "/api/v1/openapi.json").await;
    assert_ne!(spec.headers["etag"], etag);
    assert!(
        spec.body["paths"]["/api/v1/shows"]
            .to_string()
            .contains(r#"["de","en"]"#)
    );

    // The first language stays now, and so does one that is in use.
    let e = post(
        &app,
        "/admin/api/collections/shows/entries",
        json!({ "data": { "title": "Lear" } }),
    )
    .await;
    let id = e.body["id"].as_str().unwrap();
    let uri = format!("/admin/api/collections/shows/entries/{id}/translations");
    assert_eq!(
        post(&app, &uri, json!({ "locale": "en" })).await.status,
        StatusCode::CREATED
    );
    for list in [json!(["en", "de"]), json!([]), json!(["de"])] {
        let r = put(&app, "/admin/api/locales", json!({ "locales": list })).await;
        assert_eq!(
            (r.status, &r.body["code"]),
            (StatusCode::CONFLICT, &json!("in_use")),
            "{}",
            r.body
        );
    }
    let r = put(&app, "/admin/api/locales", json!({ "locales": ["de", "en", "fr"] })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_ne!(
        get(&app, "/api/v1/openapi.json").await.headers["etag"],
        spec.headers["etag"]
    );
    let r = put(&app, "/admin/api/locales", json!({ "locales": ["de", "en"] })).await;
    assert_eq!(r.status, StatusCode::OK, "nothing is in French: {}", r.body);

    // After a restart they are there without a word in the config.
    let app = cms_at(dir.path(), &[]).await;
    assert_eq!(
        get(&app, "/admin/api/models").await.body["locales"],
        json!(["de", "en"])
    );
}

#[tokio::test]
async fn the_languages_of_the_config_come_first() {
    let dir = tempfile::tempdir().unwrap();
    let app = cms_at(dir.path(), &["en"]).await;
    let r = put(&app, "/admin/api/locales", json!({ "locales": ["de", "en"] })).await;
    assert_eq!(r.body["code"], "defined_in_config", "{}", r.body);
    let r = put(&app, "/admin/api/locales", json!({ "locales": ["en", "de"] })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    // Named in the config later, it isn't there twice.
    let app = cms_at(dir.path(), &["en", "de"]).await;
    assert_eq!(
        get(&app, "/admin/api/models").await.body["locales"],
        json!(["en", "de"])
    );
}

#[tokio::test]
async fn a_type_with_entries_gets_a_version_per_language() {
    let dir = tempfile::tempdir().unwrap();
    let app = cms_at(dir.path(), &[]).await;
    let uri = "/admin/api/models/shows";
    assert_eq!(put(&app, uri, shows()).await.status, StatusCode::CREATED);
    let entries = "/admin/api/collections/shows/entries";
    let e = post(
        &app,
        entries,
        json!({ "data": { "title": "Lear", "on": "2030-01-02", "about": "A king" } }),
    )
    .await;
    let id = e.body["id"].as_str().unwrap().to_owned();
    let one = format!("{entries}/{id}");
    assert_eq!(
        post(&app, &format!("{one}/publish"), json!({})).await.status,
        StatusCode::OK
    );

    let mut def = shows();
    def["localized"] = json!(true);
    def["fields"]["on"]["x-cms-localized"] = json!(false);
    let r = put(&app, uri, def.clone()).await;
    assert_eq!(
        r.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "there are no languages: {}",
        r.body
    );
    assert_eq!(r.body["errors"][0]["path"], "/localized");

    put(&app, "/admin/api/locales", json!({ "locales": ["de", "en"] })).await;
    let r = put(&app, &format!("{uri}?dry_run=true"), def.clone()).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(
        r.body["changes"][0].as_str().unwrap().contains("default language"),
        "{}",
        r.body
    );
    let r = put(&app, uri, def.clone()).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    // What was online stays online, as the German version; search finds it there.
    let r = get(&app, "/api/v1/shows").await;
    assert_eq!(r.body["items"][0]["locale"], "de", "{}", r.body);
    assert_eq!(get(&app, "/api/v1/shows?locale=en").await.body["items"], json!([]));
    assert_eq!(
        get(&app, "/api/v1/search?q=king&locale=de").await.body["items"][0]["id"],
        id.as_str()
    );
    let r = post(&app, &format!("{one}/translations"), json!({ "locale": "en" })).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);

    // A field can stop being shared; one that isn't can't become it, and the languages stay.
    let mut own = def.clone();
    own["fields"]["on"].as_object_mut().unwrap().remove("x-cms-localized");
    assert_eq!(put(&app, uri, own).await.status, StatusCode::OK);
    let r = put(&app, uri, def).await;
    assert_eq!(r.body["errors"][0]["path"], "/fields/on", "{}", r.body);
    let r = put(&app, uri, shows()).await;
    assert_eq!(r.body["errors"][0]["path"], "/localized", "{}", r.body);
}

#[tokio::test]
async fn a_shared_field_goes_online_in_every_language_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let app = cms_at(dir.path(), &["de", "en"]).await;
    let mut def = shows();
    def["localized"] = json!(true);
    def["fields"]["on"]["x-cms-localized"] = json!(false);
    def["fields"]["note"] =
        json!({ "type": "string", "x-cms-widget": "markdown", "x-cms-search": true, "x-cms-localized": false });
    assert_eq!(
        put(&app, "/admin/api/models/shows", def).await.status,
        StatusCode::CREATED
    );
    let entries = "/admin/api/collections/shows/entries";
    let e = post(
        &app,
        entries,
        json!({ "data": { "title": "Lear", "on": "2030-01-02" } }),
    )
    .await;
    let one = format!("{entries}/{}", e.body["id"].as_str().unwrap());
    let to = |locale: &'static str, action: &str| format!("{one}{action}?locale={locale}");
    let save = async |locale, data: Value| {
        let r = send(&app, Method::PATCH, &to(locale, ""), Some(json!({ "data": data })), &[]).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    };
    let id = e.body["id"].as_str().unwrap();
    let online = async |locale: &str| get(&app, &format!("/api/v1/shows/{id}?locale={locale}")).await;
    assert_eq!(
        post(&app, &format!("{one}/translations"), json!({ "locale": "en" }))
            .await
            .status,
        StatusCode::CREATED
    );
    for l in ["de", "en"] {
        assert_eq!(post(&app, &to(l, "/publish"), json!({})).await.status, StatusCode::OK);
    }

    // Nothing else is waiting in English: it is up to date afterwards.
    save(
        "de",
        json!({ "on": "2030-02-03", "title": "König Lear", "note": "Moved" }),
    )
    .await;
    assert_eq!(online("en").await.body["data"]["on"], "2030-01-02", "a draft so far");
    assert_eq!(
        post(&app, &to("de", "/publish"), json!({})).await.status,
        StatusCode::OK
    );
    let en = online("en").await.body;
    assert_eq!(
        (&en["data"]["on"], &en["data"]["title"]),
        (&json!("2030-02-03"), &json!("Lear"))
    );
    let r = get(&app, &to("en", "")).await.body;
    assert_eq!(r["changed"], false, "{r}");
    let hits = get(&app, "/api/v1/search?q=moved&locale=en").await.body;
    assert_eq!(hits["items"].as_array().unwrap().len(), 1, "{hits}");
    let r = get(&app, &format!("{}&published=true", to("en", "/revisions")))
        .await
        .body;
    assert_eq!(r["items"].as_array().unwrap().len(), 2, "{r}");

    // An English text that waits goes on waiting.
    save("en", json!({ "title": "King Lear" })).await;
    save("de", json!({ "on": "2030-03-04" })).await;
    assert_eq!(
        post(&app, &to("de", "/publish"), json!({})).await.status,
        StatusCode::OK
    );
    let en = online("en").await.body;
    assert_eq!(
        (&en["data"]["on"], &en["data"]["title"]),
        (&json!("2030-03-04"), &json!("Lear"))
    );
    let r = get(&app, &to("en", "")).await.body;
    assert_eq!(r["data"]["title"], "King Lear");
    assert_eq!(r["changed"], true, "{r}");

    // A version that isn't online stays so.
    assert_eq!(
        post(&app, &to("en", "/unpublish"), json!({})).await.status,
        StatusCode::OK
    );
    save("de", json!({ "on": "2030-05-06" })).await;
    assert_eq!(
        post(&app, &to("de", "/publish"), json!({})).await.status,
        StatusCode::OK
    );
    assert_eq!(online("en").await.status, StatusCode::NOT_FOUND);
}

/// One save moves the page in every language and changes what all languages share.
#[tokio::test]
async fn a_move_goes_with_a_shared_field_or_another_type() {
    let (_cms, app, _dir) = open_cms().await;
    let guide = create(&app, "Guide", None).await;
    let page = create(&app, "Page", None).await;
    translate(&app, &page, "de").await;
    let uri = |locale: &str| format!("{DOCS}/{page}?locale={locale}");
    let save = json!({ "parent_id": guide, "data": { "owner": "ops" } });
    let r = send(&app, Method::PATCH, &uri("en"), Some(save), &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let de = get(&app, &uri("de")).await.body;
    assert_eq!(
        (&de["parent_id"], &de["data"]["owner"], &de["path"], &de["rev"]),
        (&json!(guide), &json!("ops"), &json!("guide/page"), &json!(2))
    );
    // Only the move: a revision of its own.
    let save = json!({ "parent_id": null, "data": { "title": "Page 2" } });
    let r = send(&app, Method::PATCH, &uri("en"), Some(save), &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(get(&app, &uri("de")).await.body["rev"], 3);
    let r = get(&app, &format!("{DOCS}/{page}/revisions?locale=de")).await;
    assert_eq!(r.body["items"].as_array().unwrap().len(), 3, "{}", r.body);

    // The same with page types.
    let dir = tempfile::tempdir().unwrap();
    let typed = format!("{DOCS_MODEL}types:\n  page: {{ label: Page }}\n  faq: {{ label: FAQ }}\ndefault_type: page\n");
    let cms = hazel_cms::Cms::builder()
        .models(vec![hazel_cms::Model::from_yaml("docs", &typed).unwrap()])
        .locales(["en", "de"])
        .database(hazel_cms::Database::path(dir.path().join("cms.db")))
        .identity(TestIdentity)
        .build()
        .await
        .unwrap();
    let app = cms.router();
    let guide = create(&app, "Guide", None).await;
    let page = create(&app, "Page", None).await;
    translate(&app, &page, "de").await;
    let uri = |locale: &str| format!("{DOCS}/{page}?locale={locale}");
    let save = json!({ "parent_id": guide, "type": "faq", "data": { "owner": "ops" } });
    let r = send(&app, Method::PATCH, &uri("en"), Some(save), &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let de = get(&app, &uri("de")).await.body;
    assert_eq!(
        (&de["parent_id"], &de["type"], &de["data"]["owner"], &de["path"]),
        (&json!(guide), &json!("faq"), &json!("ops"), &json!("guide/page"))
    );
}

/// A CMS on `dir` that searches by the rules of `mode`; `localized` is whether notes have languages, too.
async fn searching(dir: &std::path::Path, mode: &str, localized: bool) -> Router {
    let notes = NOTES_MODEL.replace("markdown }", "markdown, x-cms-search: true }");
    let notes = if localized {
        format!("localized: true\n{notes}")
    } else {
        notes
    };
    hazel_cms::Cms::builder()
        .models(vec![
            hazel_cms::Model::from_yaml("docs", DOCS_MODEL).unwrap(),
            hazel_cms::Model::from_yaml("notes", &notes).unwrap(),
        ])
        .locales(["en", "de"])
        .database(hazel_cms::Database::path(dir.join("cms.db")))
        .identity(TestIdentity)
        .search_mode(mode.parse().unwrap())
        .build()
        .await
        .unwrap()
        .router()
}

/// The titles that `q` finds, sorted.
async fn found(app: &Router, q: &str, locale: &str) -> Vec<String> {
    let r = get(app, &format!("/admin/api/search?q={q}&locale={locale}")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let items = r.body["items"].as_array().unwrap();
    let mut titles: Vec<String> = items.iter().map(|i| i["title"].as_str().unwrap().to_owned()).collect();
    titles.sort();
    titles
}

#[tokio::test]
async fn search_goes_by_the_rules_of_each_language() {
    let dir = tempfile::tempdir().unwrap();
    let app = searching(dir.path(), "german", false).await;
    let notes = "/admin/api/collections/notes/entries";
    for (title, body) in [
        ("Umzug", "Kiste mit Kartoffel"),
        ("Move", "The cities we visited"),
        ("Both", "Cities und Kartoffel"),
    ] {
        let r = post(&app, notes, json!({ "data": { "title": title, "body": body } })).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    }
    let doc = create(&app, "Guide", None).await;
    translate(&app, &doc, "de").await;
    patch(&app, &doc, "en", json!({ "body": "Three cities" })).await;
    patch(
        &app,
        &doc,
        "de",
        json!({ "title": "Anleitung", "body": "Eine Kartoffel" }),
    )
    .await;
    assert_eq!(found(&app, "city", "en").await, [""; 0], "German rules only");

    // Another mode makes the index anew. Notes are found by the rules of both languages, docs by those of their own.
    drop(app);
    let app = searching(dir.path(), "german, english", false).await;
    assert_eq!(found(&app, "city", "en").await, ["Both", "Guide", "Move"]);
    assert_eq!(found(&app, "city", "de").await, ["Both", "Move"]);
    assert_eq!(found(&app, "Kartoffeln", "de").await, ["Anleitung", "Both", "Umzug"]);
    assert_eq!(found(&app, "Kartoffeln", "en").await, ["Both", "Umzug"]);
    assert_eq!(
        found(&app, "Kartoffeln+city", "de").await,
        ["Both"],
        "every word must match"
    );
    let r = get(&app, "/admin/api/search?q=city&locale=en&collections=docs").await;
    let parts = r.body["items"][0]["snippet"]["parts"].as_array().unwrap();
    assert!(
        parts.iter().any(|p| p["hit"] == true && p["text"] == "cities"),
        "{parts:?}"
    );

    // A language that is not in the list goes by its own rules all the same, one without rules by the words as they are.
    put(
        &app,
        "/admin/api/locales",
        json!({ "locales": ["en", "de", "fr", "pl"] }),
    )
    .await;
    translate(&app, &doc, "fr").await;
    translate(&app, &doc, "pl").await;
    patch(
        &app,
        &doc,
        "fr",
        json!({ "title": "Notice", "body": "Nous continuerons" }),
    )
    .await;
    patch(&app, &doc, "pl", json!({ "title": "Poradnik", "body": "Stare miasta" })).await;
    assert_eq!(found(&app, "continuer", "fr").await, ["Notice"]);
    assert_eq!(found(&app, "miast", "pl").await, ["Poradnik"]);

    // Notes get languages, and with that English rules only.
    drop(app);
    let app = searching(dir.path(), "english,german", true).await;
    assert_eq!(found(&app, "city", "en").await, ["Both", "Guide", "Move"]);
    assert_eq!(found(&app, "Kartoffeln", "en").await, [""; 0]);
    // And lose them again.
    drop(app);
    let app = searching(dir.path(), "english,german", false).await;
    assert_eq!(found(&app, "Kartoffeln", "de").await, ["Anleitung", "Both", "Umzug"]);
}

#[tokio::test]
async fn entries_that_get_a_language_while_the_cms_runs_are_indexed_by_its_rules() {
    let dir = tempfile::tempdir().unwrap();
    let app = searching(dir.path(), "german, english", false).await;
    let mut def = json!({
        "kind": "collection", "title_field": "title", "slug_field": "slug",
        "fields": {
            "title": { "type": "string", "minLength": 1, "required": true },
            "slug": { "type": "string" },
            "body": { "type": "string", "x-cms-widget": "markdown", "x-cms-search": true }
        }
    });
    let uri = "/admin/api/models/shows";
    assert_eq!(put(&app, uri, def.clone()).await.status, StatusCode::CREATED);
    let data = json!({ "data": { "title": "Lear", "body": "Cities und Kartoffel" } });
    let r = post(&app, "/admin/api/collections/shows/entries", data).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    assert_eq!(found(&app, "Kartoffeln", "en").await, ["Lear"]);
    def["localized"] = json!(true);
    let r = put(&app, uri, def).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(found(&app, "city", "en").await, ["Lear"]);
    assert_eq!(found(&app, "Kartoffeln", "en").await, [""; 0]);
}

#[tokio::test]
async fn search_finds_entries_that_are_not_translated() {
    let dir = tempfile::tempdir().unwrap();
    let app = searching(dir.path(), "english, german", false).await;
    let make = async |title: &str, body: &str| {
        let id = create(&app, title, None).await;
        patch(&app, &id, "en", json!({ "body": body })).await;
        publish(&app, &id, "en").await;
        id
    };
    let translated = async |id: &str, title: &str, body: &str| {
        translate(&app, id, "de").await;
        patch(&app, id, "de", json!({ "title": title, "body": body })).await;
    };
    make("Only English", "Three cities").await;
    let both = make("Both", "Many cities").await;
    translated(&both, "Beide", "Viele Kartoffeln").await;
    publish(&app, &both, "de").await;
    let draft = make("Half", "Old cities").await;
    translated(&draft, "Halb", "Alte Kartoffeln").await;

    let search = async |api: &str, query: &str| {
        let r = get(&app, &format!("{api}/search?{query}")).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        let items = r.body["items"].as_array().unwrap();
        let text = |v: &Value| v.as_str().unwrap().to_owned();
        let mut all: Vec<(String, String)> = items.iter().map(|i| (text(&i["title"]), text(&i["locale"]))).collect();
        all.sort();
        (all, r.body)
    };
    let hits = |all: &[(&str, &str)]| -> Vec<(String, String)> {
        all.iter().map(|(t, l)| (t.to_string(), l.to_string())).collect()
    };
    let public = "/api/v1";
    assert_eq!(search(public, "q=city&locale=de").await.0, hits(&[]));
    assert_eq!(search(public, "q=city&locale=de&fallback=false").await.0, hits(&[]));
    // By the rules of the language they are in. One that is published in German is not found by its English text, one
    // whose German version is a draft is, and leads to its English address.
    let (found, body) = search(public, "q=city&locale=de&fallback=true").await;
    assert_eq!(found, hits(&[("Half", "en"), ("Only English", "en")]));
    let paths: Vec<&Value> = body["items"].as_array().unwrap().iter().map(|i| &i["path"]).collect();
    assert!(paths.contains(&&json!("half")), "{body}");
    assert!(
        body["items"][0]["snippet"]["parts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["hit"] == true && p["text"] == "cities"),
        "{body}"
    );
    assert_eq!(
        search(public, "q=Kartoffel&locale=de&fallback=true").await.0,
        hits(&[("Beide", "de")])
    );
    assert_eq!(
        search(public, "q=city&fallback=true").await.0,
        hits(&[("Both", "en"), ("Half", "en"), ("Only English", "en")]),
        "nothing twice in the default language"
    );
    // Among drafts, a version that is not published counts.
    assert_eq!(
        search("/admin/api", "q=city&locale=de&fallback=true").await.0,
        hits(&[("Only English", "en")])
    );

    // Page by page, and with both languages on them.
    let german = create(&app, "Filler", None).await;
    translated(&german, "Beide zwei", "Noch eine city").await;
    publish(&app, &german, "de").await;
    let mut seen = Vec::new();
    let mut cursor = String::new();
    loop {
        let (page, body) = search(public, &format!("q=city&locale=de&fallback=true&limit=1{cursor}")).await;
        assert_eq!(page.len(), 1, "{body}");
        seen.extend(page);
        match body["next"].as_str() {
            Some(n) => cursor = format!("&cursor={n}"),
            None => break,
        }
    }
    seen.sort();
    assert_eq!(
        seen,
        hits(&[("Beide zwei", "de"), ("Half", "en"), ("Only English", "en")])
    );

    let r = get(&app, "/api/v1/search?q=city&fallback=yes").await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}
