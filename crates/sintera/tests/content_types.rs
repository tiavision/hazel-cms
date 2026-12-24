//! Content types created and changed while the CMS runs: stored in the database, served at
//! once (API, both specs with a new ETag), and only changed in ways that keep existing content
//! valid.

mod common;

use common::*;
use http::{Method, StatusCode};
use serde_json::{Value, json};

const SHOWS: &str = "/admin/api/models/shows";

async fn cms_at(dir: &std::path::Path) -> (sintera::Cms, axum::Router) {
    let cms = sintera::Cms::builder()
        .models_dir(models_dir())
        .database(sintera::Database::path(dir.join("cms.db")))
        .identity(TestIdentity)
        .build()
        .await
        .unwrap();
    let app = cms.router();
    (cms, app)
}

fn shows() -> Value {
    json!({
        "label": "Shows",
        "kind": "collection",
        "title_field": "title",
        "slug_field": "slug",
        "fields": {
            "title": { "type": "string", "minLength": 1, "required": true, "x-cms-label": "Title" },
            "slug": { "type": "string" },
            "starts_at": { "type": "string", "format": "date-time", "x-cms-label": "Starts at" },
            "venue": { "type": "string", "x-cms-label": "Venue" },
            "description": { "type": "string", "x-cms-widget": "markdown", "x-cms-search": true }
        }
    })
}

fn with_field(mut def: Value, name: &str, schema: Value) -> Value {
    def["fields"][name] = schema;
    def
}

async fn put(app: &axum::Router, uri: &str, body: Value) -> Res {
    send(app, Method::PUT, uri, Some(body), &[]).await
}

#[tokio::test]
async fn a_new_content_type_is_served_at_once_with_a_fresh_spec() {
    let dir = tempfile::tempdir().unwrap();
    let (cms, app) = cms_at(dir.path()).await;

    let before = get(&app, "/api/v1/openapi.json").await;
    let etag = before.headers["etag"].to_str().unwrap().to_owned();
    let admin_etag = get(&app, "/admin/api/openapi.json").await.headers["etag"].clone();
    assert!(before.body["paths"].get("/api/v1/shows").is_none());
    assert_eq!(get(&app, "/api/v1/shows").await.status, StatusCode::NOT_FOUND);

    // A dry run says what would happen and saves nothing.
    let dry = put(&app, &format!("{SHOWS}?dry_run=true"), shows()).await;
    assert_eq!(dry.status, StatusCode::OK, "{}", dry.body);
    assert_eq!(dry.body["dry_run"], true);
    assert_eq!(dry.body["created"], true);
    assert_eq!(
        dry.body["changes"][0],
        "New content type “Shows” (shows), a collection, with 5 fields"
    );
    assert_eq!(get(&app, SHOWS).await.status, StatusCode::NOT_FOUND);

    let created = put(&app, SHOWS, shows()).await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    assert_eq!(created.body["model"]["stored"], true);
    assert_eq!(created.body["model"]["definition"], shows());

    // Both specs have it, under a new ETag; a client holding the old one gets the new spec.
    let after = send(
        &app,
        Method::GET,
        "/api/v1/openapi.json",
        None,
        &[("if-none-match", &etag)],
    )
    .await;
    assert_eq!(after.status, StatusCode::OK);
    assert_ne!(after.headers["etag"], etag.as_str());
    assert_eq!(after.body["info"]["version"], cms.models().revision());
    assert!(after.body["paths"].get("/api/v1/shows").is_some());
    assert_eq!(
        after.body["components"]["schemas"]["ShowsData"]["properties"]["venue"]["x-cms-label"],
        "Venue"
    );
    let admin = get(&app, "/admin/api/openapi.json").await;
    assert_ne!(admin.headers["etag"], admin_etag);
    assert!(
        admin.body["paths"]
            .get("/admin/api/collections/shows/entries")
            .is_some()
    );
    assert!(admin.body["paths"]["/admin/api/models/{name}"].get("put").is_some());
    // The spec a host computes itself matches the served one.
    assert_eq!(
        sintera::openapi::public(&cms.models(), &sintera::Config::default()),
        after.body
    );

    // Entries can be written, published and read publicly right away.
    let e = post(
        &app,
        "/admin/api/collections/shows/entries",
        json!({ "data": { "title": "Opening night", "venue": "Hall A" } }),
    )
    .await;
    assert_eq!(e.status, StatusCode::CREATED, "{}", e.body);
    let id = e.body["id"].as_str().unwrap().to_owned();
    assert_eq!(e.body["data"]["slug"], "opening-night");
    let p = post(
        &app,
        &format!("/admin/api/collections/shows/entries/{id}/publish"),
        json!(null),
    )
    .await;
    assert_eq!(p.status, StatusCode::OK, "{}", p.body);
    let public = get(&app, "/api/v1/shows").await;
    assert_eq!(
        public.body["items"][0]["data"]["title"], "Opening night",
        "{}",
        public.body
    );

    // The models list says which types can be changed here.
    let list = get(&app, "/admin/api/models").await.body;
    let item = |n: &str| {
        list["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["name"] == n)
            .unwrap()
            .clone()
    };
    assert_eq!(item("shows")["stored"], true);
    assert_eq!(item("pages")["stored"], false);
    assert!(item("pages")["definition"].is_null());

    // After a restart, the type is still there, from the database.
    drop(app);
    drop(cms);
    let (cms, app) = cms_at(dir.path()).await;
    assert!(cms.models().is_stored("shows"));
    assert_eq!(
        get(&app, "/api/v1/shows").await.body["items"][0]["data"]["venue"],
        "Hall A"
    );
}

#[tokio::test]
async fn changes_that_keep_content_valid_are_made() {
    let dir = tempfile::tempdir().unwrap();
    let (_cms, app) = cms_at(dir.path()).await;
    assert_eq!(put(&app, SHOWS, shows()).await.status, StatusCode::CREATED);
    let e = post(
        &app,
        "/admin/api/collections/shows/entries",
        json!({ "data": { "title": "Matinee", "venue": "Hall B" } }),
    )
    .await;
    assert_eq!(e.status, StatusCode::CREATED);

    // A new optional field, a new label, a field nobody used removed.
    let mut def = with_field(
        shows(),
        "seats",
        json!({ "type": "integer", "minimum": 0, "x-cms-label": "Seats" }),
    );
    def["label"] = json!("Performances");
    def["fields"]["starts_at"] = Value::Null;
    def["fields"].as_object_mut().unwrap().remove("starts_at");
    let r = put(&app, SHOWS, def.clone()).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        r.body["changes"],
        json!([
            "Renamed from “Shows” to “Performances”",
            "New field “Seats” (seats)",
            "Field “Starts at” (starts_at) removed (no entry used it)"
        ])
    );
    assert_eq!(r.body["entries"], 1);
    let spec = get(&app, "/api/v1/openapi.json").await.body;
    let props = &spec["components"]["schemas"]["ShowsData"]["properties"];
    assert!(
        props.get("seats").is_some() && props.get("starts_at").is_none(),
        "{props}"
    );

    // Saving the same definition again changes nothing.
    let same = put(&app, SHOWS, def.clone()).await;
    assert_eq!(same.status, StatusCode::OK);
    assert_eq!(same.body["changes"], json!([]));

    // A required field is fine once every entry has a value... which the one entry has not.
    let mut req = def.clone();
    req["fields"]["venue"]["required"] = json!(true);
    let r = put(&app, SHOWS, req).await;
    assert_eq!(r.status, StatusCode::OK, "venue is filled in everywhere: {}", r.body);
    let r = put(
        &app,
        SHOWS,
        with_field(def.clone(), "price", json!({ "type": "number", "required": true })),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(r.body["errors"][0]["path"], "/fields/price");
    assert!(
        r.body["errors"][0]["message"]
            .as_str()
            .unwrap()
            .starts_with("1 entry would no longer fit `price`"),
        "{}",
        r.body
    );
}

#[tokio::test]
async fn changes_that_would_break_content_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (_cms, app) = cms_at(dir.path()).await;
    assert_eq!(put(&app, SHOWS, shows()).await.status, StatusCode::CREATED);
    post(
        &app,
        "/admin/api/collections/shows/entries",
        json!({ "data": { "title": "Gala", "venue": "Hall C", "description": "A *night*." } }),
    )
    .await;
    let refused = |r: &Res, path: &str| {
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
        assert!(
            r.body["errors"].as_array().unwrap().iter().any(|e| e["path"] == path),
            "no error at {path}: {}",
            r.body
        );
    };

    // Removing a field that holds content.
    let mut def = shows();
    def["fields"].as_object_mut().unwrap().remove("venue");
    let r = put(&app, SHOWS, def).await;
    refused(&r, "/fields/venue");
    assert!(
        r.body["errors"][0]["message"]
            .as_str()
            .unwrap()
            .contains("still holds content in 1 entry")
    );

    // A limit the content breaks.
    let mut def = shows();
    def["fields"]["venue"]["maxLength"] = json!(3);
    refused(&put(&app, SHOWS, def).await, "/fields/venue");

    // What stored content is built from: Markdown, search, the kind, the slug field.
    let mut def = shows();
    def["fields"]["description"]["x-cms-widget"] = json!("textarea");
    refused(&put(&app, SHOWS, def).await, "/fields/description");
    let mut def = shows();
    def["fields"]["description"]["x-cms-search"] = json!(3);
    refused(&put(&app, SHOWS, def).await, "/fields/description");
    let mut def = shows();
    def["kind"] = json!("tree");
    refused(&put(&app, SHOWS, def).await, "/kind");
    let mut def = shows();
    def["slug_field"] = Value::Null;
    refused(&put(&app, SHOWS, def).await, "/slug_field");

    // Nothing was saved.
    assert_eq!(get(&app, SHOWS).await.body["definition"], shows());
}

#[tokio::test]
async fn definitions_are_checked_like_model_files() {
    let dir = tempfile::tempdir().unwrap();
    let (_cms, app) = cms_at(dir.path()).await;
    let r = put(&app, SHOWS, json!({ "label": "Shows" })).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(r.body["errors"][0]["message"], "`fields` is missing");
    let r = put(&app, "/admin/api/models/search", shows()).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    let r = put(
        &app,
        SHOWS,
        with_field(shows(), "hall", json!({ "type": "string", "x-cms-relation": "halls" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        r.body["errors"][0]["message"]
            .as_str()
            .unwrap()
            .contains("`halls`, which is not a model")
    );
    let mut named = shows();
    named["name"] = json!("other");
    assert_eq!(put(&app, SHOWS, named).await.status, StatusCode::UNPROCESSABLE_ENTITY);
    let mut personal = shows();
    personal["personal"] = json!(true);
    assert_eq!(
        put(&app, SHOWS, personal).await.status,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    // A relation to a model from a file is fine.
    let r = put(
        &app,
        SHOWS,
        with_field(shows(), "page", json!({ "type": "string", "x-cms-relation": "pages" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
}

#[tokio::test]
async fn models_from_files_stay_in_their_files() {
    let dir = tempfile::tempdir().unwrap();
    let (_cms, app) = cms_at(dir.path()).await;
    let pages = get(&app, "/admin/api/models/pages").await.body;
    assert_eq!(pages["stored"], false);
    let r = put(&app, "/admin/api/models/pages", shows()).await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    assert_eq!(r.body["code"], "defined_in_file");
    let r = send(&app, Method::DELETE, "/admin/api/models/pages", None, &[]).await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    assert_eq!(r.body["code"], "defined_in_file");
}

#[tokio::test]
async fn a_content_type_is_deleted_only_when_empty_and_unused() {
    let dir = tempfile::tempdir().unwrap();
    let (_cms, app) = cms_at(dir.path()).await;
    assert_eq!(put(&app, SHOWS, shows()).await.status, StatusCode::CREATED);
    let halls = json!({ "label": "Halls", "title_field": "name", "fields": { "name": { "type": "string", "required": true } } });
    assert_eq!(
        put(&app, "/admin/api/models/halls", halls).await.status,
        StatusCode::CREATED
    );
    let linked = with_field(shows(), "hall", json!({ "type": "string", "x-cms-relation": "halls" }));
    assert_eq!(put(&app, SHOWS, linked).await.status, StatusCode::OK);

    let r = send(&app, Method::DELETE, "/admin/api/models/halls", None, &[]).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    assert_eq!(r.body["code"], "in_use");

    let e = post(
        &app,
        "/admin/api/collections/shows/entries",
        json!({ "data": { "title": "Gala" } }),
    )
    .await;
    let id = e.body["id"].as_str().unwrap().to_owned();
    let r = send(&app, Method::DELETE, SHOWS, None, &[]).await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    assert_eq!(r.body["code"], "has_entries");
    assert_eq!(r.body["message"], "`shows` still has 1 entry; delete it first");

    let d = send(
        &app,
        Method::DELETE,
        &format!("/admin/api/collections/shows/entries/{id}"),
        None,
        &[],
    )
    .await;
    assert_eq!(d.status, StatusCode::NO_CONTENT, "{}", d.body);
    assert_eq!(
        send(&app, Method::DELETE, SHOWS, None, &[]).await.status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(get(&app, SHOWS).await.status, StatusCode::NOT_FOUND);
    assert!(
        get(&app, "/api/v1/openapi.json").await.body["paths"]
            .get("/api/v1/shows")
            .is_none()
    );
    assert_eq!(
        send(&app, Method::DELETE, "/admin/api/models/halls", None, &[])
            .await
            .status,
        StatusCode::NO_CONTENT
    );
}

#[tokio::test]
async fn only_admins_and_keys_with_manage_models_change_content_types() {
    let dir = tempfile::tempdir().unwrap();
    let (_cms, app) = cms_at(dir.path()).await;
    for role in ["editor", "author"] {
        let r = send(
            &app,
            Method::PUT,
            SHOWS,
            Some(shows()),
            &[("x-test-user", role), ("x-test-role", role)],
        )
        .await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{role}");
    }
    let key = |scopes: Value| {
        let app = app.clone();
        async move {
            let r = post(&app, "/admin/api/api-keys", json!({ "name": "k", "scopes": scopes })).await;
            assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
            format!("Bearer {}", r.body["key"].as_str().unwrap())
        }
    };
    let writer = key(json!(["write:*"])).await;
    let r = send(
        &app,
        Method::PUT,
        SHOWS,
        Some(shows()),
        &[("authorization", &writer), ("x-test-anonymous", "1")],
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let manager = key(json!(["manage:models"])).await;
    let r = send(
        &app,
        Method::PUT,
        SHOWS,
        Some(shows()),
        &[("authorization", &manager), ("x-test-anonymous", "1")],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
}

#[tokio::test]
async fn a_cms_can_start_with_no_model_files() {
    let dir = tempfile::tempdir().unwrap();
    let models = dir.path().join("models");
    std::fs::create_dir(&models).unwrap();
    let cms = sintera::Cms::builder()
        .models_dir(&models)
        .database(sintera::Database::path(dir.path().join("cms.db")))
        .identity(TestIdentity)
        .build()
        .await
        .unwrap();
    let app = cms.router();
    assert_eq!(put(&app, SHOWS, shows()).await.status, StatusCode::CREATED);

    // A model file with the same name as a stored type is a configuration error.
    drop(app);
    drop(cms);
    std::fs::write(
        models.join("shows.yaml"),
        "title_field: title\nfields: { title: { type: string } }\n",
    )
    .unwrap();
    let err = sintera::Cms::builder()
        .models_dir(&models)
        .database(sintera::Database::path(dir.path().join("cms.db")))
        .build()
        .await
        .err()
        .expect("a name in a file and in the database");
    assert!(err.to_string().contains("`shows` is defined in a model file"), "{err}");
}
