//! Content types created and changed while the CMS runs: stored in the database, served at
//! once (API, both specs with a new ETag), and only changed in ways that keep existing content
//! valid.

mod common;

use common::*;
use http::{Method, StatusCode};
use serde_json::{Value, json};

const SHOWS: &str = "/admin/api/models/shows";

async fn cms_at(dir: &std::path::Path) -> (hazel_cms::Cms, axum::Router) {
    let cms = hazel_cms::Cms::builder()
        .models_dir(models_dir())
        .database(hazel_cms::Database::path(dir.join("cms.db")))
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

    let bad = put(&app, &format!("{SHOWS}?dry_run=perhaps"), shows()).await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);
    assert_eq!(bad.body["code"], "bad_request", "{}", bad.body);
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
        hazel_cms::openapi::public(&cms.models(), &hazel_cms::Config::default()),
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
    let cms = hazel_cms::Cms::builder()
        .models_dir(&models)
        .database(hazel_cms::Database::path(dir.path().join("cms.db")))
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
    let err = hazel_cms::Cms::builder()
        .models_dir(&models)
        .database(hazel_cms::Database::path(dir.path().join("cms.db")))
        .build()
        .await
        .err()
        .expect("a name in a file and in the database");
    assert!(err.to_string().contains("`shows` is defined in a model file"), "{err}");
}

const ENTRIES: &str = "/admin/api/collections/shows/entries";

fn migrating(mut def: Value, migrate: Value) -> Value {
    def["migrate"] = migrate;
    def
}

/// `shows()` with `from` under the name `to`.
fn renamed(mut def: Value, from: &str, to: &str) -> Value {
    let schema = def["fields"].as_object_mut().unwrap().remove(from).unwrap();
    def["fields"][to] = schema;
    def
}

/// A published show, changed since: revision 1 is online, revision 2 the draft.
async fn gala(app: &axum::Router) -> String {
    let e = post(
        app,
        ENTRIES,
        json!({ "data": { "title": "Gala", "venue": "Hall A", "description": "A velvet *night*." } }),
    )
    .await;
    let id = e.body["id"].as_str().unwrap().to_owned();
    let p = post(app, &format!("{ENTRIES}/{id}/publish"), json!(null)).await;
    assert_eq!(p.status, StatusCode::OK, "{}", p.body);
    let r = send(
        app,
        Method::PATCH,
        &format!("{ENTRIES}/{id}"),
        Some(json!({ "data": { "venue": "Hall B" } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    id
}

#[tokio::test]
async fn a_renamed_field_takes_its_content_along() {
    let dir = tempfile::tempdir().unwrap();
    let (cms, app) = cms_at(dir.path()).await;
    assert_eq!(put(&app, SHOWS, shows()).await.status, StatusCode::CREATED);
    let id = gala(&app).await;

    // Without saying it is a rename, it is refused, and the message says what to do.
    let mut def = renamed(renamed(shows(), "venue", "place"), "description", "story");
    let r = put(&app, SHOWS, def.clone()).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(r.body.to_string().contains("migrate.rename"), "{}", r.body);

    def["fields"]["place"]["x-cms-label"] = json!("Place");
    let body = migrating(
        def.clone(),
        json!({ "rename": { "venue": "place", "description": "story" } }),
    );
    let dry = put(&app, &format!("{SHOWS}?dry_run=true"), body.clone()).await;
    assert_eq!(dry.status, StatusCode::OK, "{}", dry.body);
    let entry = get(&app, &format!("{ENTRIES}/{id}")).await.body;
    assert_eq!(entry["data"]["venue"], "Hall B", "a dry run changes nothing");
    assert_eq!(get(&app, SHOWS).await.body["definition"], shows());

    let r = put(&app, SHOWS, body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["changes"], dry.body["changes"]);
    assert!(
        r.body["changes"]
            .as_array()
            .unwrap()
            .contains(&json!("Field “Venue” (venue) is now “Place” (place), with its content")),
        "{}",
        r.body
    );
    assert_eq!(
        r.body["model"]["definition"], def,
        "`migrate` is not part of the definition"
    );

    // The draft, the published copy with its parsed Markdown, the search index and the history.
    let after = get(&app, &format!("{ENTRIES}/{id}")).await.body;
    assert_eq!(after["data"]["place"], "Hall B");
    assert!(after["data"].get("venue").is_none());
    assert_eq!(after["rev"], entry["rev"]);
    let public = get(&app, &format!("/api/v1/shows/{id}?md=tree")).await.body;
    assert_eq!(public["data"]["place"], "Hall A");
    assert!(
        public["md"]["story"].is_object() || public["md"]["story"].is_array(),
        "{public}"
    );
    let found = get(&app, "/api/v1/search?q=velvet").await.body;
    assert_eq!(found["items"].as_array().unwrap().len(), 1, "{found}");
    let first = get(&app, &format!("{ENTRIES}/{id}/revisions/1")).await.body;
    assert_eq!(first["data"]["place"], "Hall A", "{first}");
    let back = post(&app, &format!("{ENTRIES}/{id}/revisions/1/restore"), json!(null)).await;
    assert_eq!(back.status, StatusCode::OK, "{}", back.body);
    assert_eq!(back.body["data"]["place"], "Hall A");
    let spec = get(&app, "/api/v1/openapi.json").await.body;
    assert!(
        spec["components"]["schemas"]["ShowsData"]["properties"]
            .get("place")
            .is_some()
    );

    // The same after a restart.
    drop(app);
    drop(cms);
    let (_cms, app) = cms_at(dir.path()).await;
    assert_eq!(
        get(&app, &format!("/api/v1/shows/{id}")).await.body["data"]["place"],
        "Hall A"
    );
}

#[tokio::test]
async fn title_and_slug_fields_can_be_renamed_and_names_swapped() {
    let dir = tempfile::tempdir().unwrap();
    let (_cms, app) = cms_at(dir.path()).await;
    let mut start = shows();
    start["fields"]["support"] = json!({ "type": "string" });
    assert_eq!(put(&app, SHOWS, start.clone()).await.status, StatusCode::CREATED);
    let e = post(
        &app,
        ENTRIES,
        json!({ "data": { "title": "Gala", "venue": "Hall", "support": "Band" } }),
    )
    .await;
    let id = e.body["id"].as_str().unwrap().to_owned();
    let mut def = renamed(renamed(start, "title", "name"), "slug", "address");
    def["title_field"] = json!("name");
    def["slug_field"] = json!("address");
    let rename = json!({ "rename": { "title": "name", "slug": "address", "venue": "support", "support": "venue" } });
    let r = put(&app, SHOWS, migrating(def, rename)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let e = get(&app, &format!("{ENTRIES}/{id}")).await.body;
    assert_eq!(
        e["data"],
        json!({ "name": "Gala", "address": "gala", "venue": "Band", "support": "Hall" })
    );
    assert_eq!(
        post(&app, &format!("{ENTRIES}/{id}/publish"), json!(null)).await.status,
        StatusCode::OK
    );
    let by_slug = get(&app, "/api/v1/shows/by-slug/gala").await;
    assert_eq!(by_slug.body["data"]["name"], "Gala", "{}", by_slug.body);
}

#[tokio::test]
async fn a_field_with_content_is_removed_when_asked_and_stays_in_the_history() {
    let dir = tempfile::tempdir().unwrap();
    let (_cms, app) = cms_at(dir.path()).await;
    assert_eq!(put(&app, SHOWS, shows()).await.status, StatusCode::CREATED);
    let id = gala(&app).await;
    let mut def = shows();
    def["fields"].as_object_mut().unwrap().remove("venue");
    let r = put(&app, SHOWS, migrating(def.clone(), json!({ "remove": ["venue"] }))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        r.body["changes"],
        json!(["Field “Venue” (venue) removed, with its content in 1 entry (older versions in the history keep it)"])
    );
    assert!(
        get(&app, &format!("{ENTRIES}/{id}")).await.body["data"]
            .get("venue")
            .is_none()
    );
    assert!(
        get(&app, &format!("/api/v1/shows/{id}")).await.body["data"]
            .get("venue")
            .is_none()
    );
    let first = get(&app, &format!("{ENTRIES}/{id}/revisions/1")).await.body;
    assert_eq!(first["data"]["venue"], "Hall A");

    // Restoring an older version leaves the removed field out.
    let back = post(&app, &format!("{ENTRIES}/{id}/revisions/1/restore"), json!(null)).await;
    assert_eq!(back.status, StatusCode::OK, "{}", back.body);
    assert!(back.body["data"].get("venue").is_none());

    // With the field back, so is what the history held.
    assert_eq!(put(&app, SHOWS, shows()).await.status, StatusCode::OK);
    let back = post(&app, &format!("{ENTRIES}/{id}/revisions/1/restore"), json!(null)).await;
    assert_eq!(back.body["data"]["venue"], "Hall A", "{}", back.body);

    // A renamed field takes the name over in the history too, and the dry run says so.
    assert_eq!(
        put(&app, SHOWS, migrating(def.clone(), json!({ "remove": ["venue"] })))
            .await
            .status,
        StatusCode::OK
    );
    let def = renamed(def, "starts_at", "venue");
    let body = migrating(def, json!({ "rename": { "starts_at": "venue" } }));
    let dry = put(&app, &format!("{SHOWS}?dry_run=true"), body.clone()).await;
    assert!(
        dry.body.to_string().contains("content of an earlier field"),
        "{}",
        dry.body
    );
    assert_eq!(put(&app, SHOWS, body).await.body["changes"], dry.body["changes"]);
    let first = get(&app, &format!("{ENTRIES}/{id}/revisions/1")).await.body;
    assert!(first["data"].get("venue").is_none(), "{first}");
}

#[tokio::test]
async fn a_required_field_is_filled_in_where_it_is_empty() {
    let dir = tempfile::tempdir().unwrap();
    let (_cms, app) = cms_at(dir.path()).await;
    assert_eq!(put(&app, SHOWS, shows()).await.status, StatusCode::CREATED);
    let id = gala(&app).await;
    post(&app, ENTRIES, json!({ "data": { "title": "No hall yet" } })).await;

    let mut def = with_field(
        shows(),
        "price",
        json!({ "type": "number", "minimum": 0, "required": true }),
    );
    def["fields"]["venue"]["required"] = json!(true);
    let bad = put(
        &app,
        SHOWS,
        migrating(def.clone(), json!({ "fill": { "price": -1, "venue": "Main" } })),
    )
    .await;
    assert_eq!(bad.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", bad.body);
    assert_eq!(bad.body["errors"][0]["path"], "/fields/price");
    let r = put(
        &app,
        SHOWS,
        migrating(def, json!({ "fill": { "price": 0, "venue": "Main" } })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        r.body["changes"],
        json!([
            "“Venue” (venue) is now required",
            "“Venue” (venue) is filled in for 1 entry without a value",
            "New field `price`",
            "`price` is filled in for 2 entries without a value"
        ])
    );
    let list = get(&app, ENTRIES).await.body;
    let venues: std::collections::BTreeSet<&str> = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["data"]["venue"].as_str().unwrap())
        .collect();
    assert_eq!(venues, ["Hall B", "Main"].into(), "what was there stays");
    let public = get(&app, &format!("/api/v1/shows/{id}")).await.body;
    assert_eq!(public["data"]["price"], 0);
    // Both the online and the draft version can be restored.
    let back = post(&app, &format!("{ENTRIES}/{id}/revisions/1/restore"), json!(null)).await;
    assert_eq!(back.status, StatusCode::OK, "{}", back.body);
}

#[tokio::test]
async fn migrate_instructions_must_fit_the_change() {
    let dir = tempfile::tempdir().unwrap();
    let (_cms, app) = cms_at(dir.path()).await;
    let r = put(&app, SHOWS, migrating(shows(), json!({ "fill": { "venue": "x" } }))).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(put(&app, SHOWS, shows()).await.status, StatusCode::CREATED);
    for (def, migrate, path) in [
        (
            shows(),
            json!({ "rename": { "nope": "venue" } }),
            "/migrate/rename/nope",
        ),
        (
            shows(),
            json!({ "rename": { "venue": "place" } }),
            "/migrate/rename/venue",
        ),
        (
            renamed(shows(), "venue", "place"),
            json!({ "rename": { "venue": "starts_at" } }),
            "/migrate/rename/venue",
        ),
        (shows(), json!({ "remove": ["venue"] }), "/migrate/remove"),
        (shows(), json!({ "fill": { "slug": "same" } }), "/migrate/fill/slug"),
        (
            with_field(shows(), "page", json!({ "type": "string", "x-cms-relation": "pages" })),
            json!({ "fill": { "page": "some-id" } }),
            "/migrate/fill/page",
        ),
        (shows(), json!({ "drop": ["venue"] }), "/migrate"),
    ] {
        let r = put(&app, SHOWS, migrating(def, migrate.clone())).await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{migrate}: {}", r.body);
        assert_eq!(r.body["errors"][0]["path"], path, "{migrate}: {}", r.body);
    }
}

/// Saves that arrive while fields are renamed back and forth land under the name the model has
/// at that moment, or are refused; none is stored under the other name.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn saves_during_a_change_never_miss_it() {
    let dir = tempfile::tempdir().unwrap();
    let (_cms, app) = cms_at(dir.path()).await;
    assert_eq!(put(&app, SHOWS, shows()).await.status, StatusCode::CREATED);
    let writers: Vec<_> = (0..4)
        .map(|w| {
            let app = app.clone();
            tokio::spawn(async move {
                for i in 0..25 {
                    let field = if i % 2 == 0 { "venue" } else { "place" };
                    let r = post(
                        &app,
                        ENTRIES,
                        json!({ "data": { "title": format!("Show {w} {i}"), field: "Hall" } }),
                    )
                    .await;
                    assert!(
                        r.status == StatusCode::CREATED || r.status == StatusCode::UNPROCESSABLE_ENTITY,
                        "{}",
                        r.body
                    );
                }
            })
        })
        .collect();
    let place = renamed(shows(), "venue", "place");
    for i in 0..10 {
        let (def, rename) = if i % 2 == 0 {
            (place.clone(), json!({ "venue": "place" }))
        } else {
            (shows(), json!({ "place": "venue" }))
        };
        let r = put(&app, SHOWS, migrating(def, json!({ "rename": rename }))).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    }
    for w in writers {
        w.await.unwrap();
    }
    let list = get(&app, &format!("{ENTRIES}?limit=100")).await.body;
    let items = list["items"].as_array().unwrap();
    assert!(!items.is_empty());
    for e in items {
        assert_eq!(e["data"]["venue"], "Hall", "{e}");
        assert!(e["data"].get("place").is_none(), "{e}");
    }
}

#[tokio::test]
async fn what_is_in_the_trash_follows_a_change() {
    let dir = tempfile::tempdir().unwrap();
    let (_cms, app) = cms_at(dir.path()).await;
    put(&app, SHOWS, shows()).await;
    let data = json!({ "data": { "title": "Hamlet", "venue": "Globe" } });
    let e = post(&app, "/admin/api/collections/shows/entries", data).await;
    let entry = format!(
        "/admin/api/collections/shows/entries/{}",
        e.body["id"].as_str().unwrap()
    );
    send(&app, Method::DELETE, &entry, None, &[]).await;
    let mut renamed = shows();
    renamed["fields"]["place"] = renamed["fields"].as_object_mut().unwrap().remove("venue").unwrap();
    let r = put(
        &app,
        SHOWS,
        migrating(renamed, json!({ "rename": { "venue": "place" } })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    let trash = get(&app, "/admin/api/collections/shows/trash").await;
    let item = trash.body["items"][0]["id"].as_str().unwrap().to_owned();
    let restore = format!("/admin/api/collections/shows/trash/{item}/restore");
    let r = send(&app, Method::POST, &restore, None, &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["data"]["place"], "Globe");
    let old = get(&app, &format!("{entry}/revisions/1")).await;
    assert_eq!(old.body["data"]["place"], "Globe", "{}", old.body);
}

/// What was deleted from a type does not turn up in a new one of the same name.
#[tokio::test]
async fn the_trash_goes_with_its_content_type() {
    let dir = tempfile::tempdir().unwrap();
    let (_cms, app) = cms_at(dir.path()).await;
    put(&app, SHOWS, shows()).await;
    let e = post(&app, ENTRIES, json!({ "data": { "title": "Hamlet" } })).await;
    let entry = format!("{ENTRIES}/{}", e.body["id"].as_str().unwrap());
    send(&app, Method::DELETE, &entry, None, &[]).await;
    let trash = "/admin/api/collections/shows/trash";
    assert_eq!(get(&app, trash).await.body["items"].as_array().unwrap().len(), 1);
    let r = send(&app, Method::DELETE, SHOWS, None, &[]).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    put(&app, SHOWS, shows()).await;
    assert_eq!(get(&app, trash).await.body["items"], json!([]));
}

#[tokio::test]
async fn a_model_file_takes_over_a_stored_type_with_its_entries() {
    let dir = tempfile::tempdir().unwrap();
    let models = dir.path().join("models");
    std::fs::create_dir(&models).unwrap();
    let start = async || {
        let cms = hazel_cms::Cms::builder()
            .models_dir(&models)
            .database(hazel_cms::Database::path(dir.path().join("cms.db")))
            .identity(TestIdentity)
            .build()
            .await;
        cms.map(|c| c.router())
    };
    let app = start().await.unwrap();
    // Values that YAML would read as something else without quotes.
    let def = with_field(
        shows(),
        "sold_out",
        json!({ "type": "string", "enum": ["yes", "no", "3", "~"], "x-cms-help": "a: b # c" }),
    );
    assert_eq!(put(&app, SHOWS, def).await.status, StatusCode::CREATED);
    let r = post(&app, ENTRIES, json!({ "data": { "title": "Gala", "sold_out": "no" } })).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let id = r.body["id"].as_str().unwrap().to_owned();

    let (status, headers, file) = get_raw(&app, &format!("{SHOWS}/file"), &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["content-disposition"], "attachment; filename=\"shows.yaml\"");
    let text = String::from_utf8(file).unwrap();
    assert!(text.find("title:").unwrap() < text.find("venue:").unwrap(), "{text}");
    let eli = [("x-test-user", "eli"), ("x-test-role", "editor")];
    let (status, ..) = get_raw(&app, &format!("{SHOWS}/file"), &eli).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    drop(app);

    // A file that says something else does not take over.
    std::fs::write(models.join("shows.yaml"), text.replace("Venue", "Place")).unwrap();
    let e = start().await.expect_err("two definitions").to_string();
    assert!(
        e.contains("`shows` is defined in a model file and, differently, in the admin"),
        "{e}"
    );

    std::fs::write(models.join("shows.yaml"), &text).unwrap();
    for _ in 0..2 {
        let app = start().await.unwrap();
        assert_eq!(get(&app, SHOWS).await.body["stored"], false);
        assert_eq!(
            get(&app, &format!("{ENTRIES}/{id}")).await.body["data"]["title"],
            "Gala"
        );
        let (status, ..) = get_raw(&app, &format!("{SHOWS}/file"), &[]).await;
        assert_eq!(status, StatusCode::CONFLICT);
    }
}

#[tokio::test]
async fn a_type_without_entries_can_change_freely() {
    let dir = tempfile::tempdir().unwrap();
    let (_cms, app) = cms_at(dir.path()).await;
    assert_eq!(put(&app, SHOWS, shows()).await.status, StatusCode::CREATED);
    let mut def = shows();
    def["fields"]["description"] = json!({ "type": "string", "x-cms-widget": "textarea", "x-cms-search": 3 });
    def["fields"]["venue"] = json!({ "type": "string", "x-cms-relation": "pages" });
    let r = put(&app, SHOWS, def.clone()).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    // What is set at creation stays.
    let mut tree = def.clone();
    tree["kind"] = json!("tree");
    let r = put(&app, SHOWS, tree).await;
    assert_eq!(r.body["errors"][0]["code"], "fixed", "{}", r.body);

    // Search finds by the new settings, and something in the trash counts as content.
    let r = post(
        &app,
        ENTRIES,
        json!({ "data": { "title": "Gala", "description": "With a tombola" } }),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let id = r.body["id"].as_str().unwrap();
    let hits = get(&app, "/admin/api/search?q=tombola").await.body;
    assert_eq!(hits["items"].as_array().unwrap().len(), 1, "{hits}");
    let r = send(&app, Method::DELETE, &format!("{ENTRIES}/{id}"), None, &[]).await;
    assert!(r.status.is_success(), "{}", r.body);
    let r = put(&app, SHOWS, shows()).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.body["errors"][0]["code"], "fixed");
}

#[tokio::test]
async fn a_change_says_what_it_does_and_what_is_in_its_way() {
    let dir = tempfile::tempdir().unwrap();
    let (_cms, app) = cms_at(dir.path()).await;
    assert_eq!(put(&app, SHOWS, shows()).await.status, StatusCode::CREATED);
    for (title, venue) in [("Gala", Some("Hall A")), ("Ball", None), ("Revue", None)] {
        let mut data = json!({ "title": title, "starts_at": "2030-01-01T10:00:00Z" });
        if let Some(v) = venue {
            data["venue"] = json!(v);
        }
        let r = post(&app, ENTRIES, json!({ "data": data })).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    }
    let listed = get(&app, "/admin/api/models?counts=true").await.body;
    let of = |n: &str| {
        listed["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["name"] == n)
            .unwrap()
            .clone()
    };
    assert_eq!(of("shows")["entries"], 3);
    assert_eq!(of("pages")["entries"], 0);
    assert!(get(&app, SHOWS).await.body.get("entries").is_none());

    let mut def = shows();
    def["fields"]["venue"]["x-cms-label"] = json!("Place");
    def["fields"]["venue"]["required"] = json!(true);
    def["fields"].as_object_mut().unwrap().remove("starts_at");
    let uri = format!("{SHOWS}?dry_run=true");
    let r = put(&app, &uri, def.clone()).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    let errors: Vec<_> = r.body["errors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e["path"].as_str().unwrap(),
                e["code"].as_str().unwrap(),
                e["entries"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        errors,
        [
            ("/fields/starts_at", "holds_content", 3),
            ("/fields/venue", "no_value", 2)
        ]
    );
    // Also what it would do otherwise.
    assert_eq!(r.body["details"][0]["code"], "field_label", "{}", r.body);

    let r = put(
        &app,
        &uri,
        migrating(def, json!({ "remove": ["starts_at"], "fill": { "venue": "Foyer" } })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        r.body["details"],
        json!([
            { "code": "field_label", "name": "venue", "label": "Place", "from": "Venue" },
            { "code": "field_required", "name": "venue", "label": "Place" },
            { "code": "field_filled", "name": "venue", "label": "Place", "entries": 2 },
            { "code": "field_removed", "name": "starts_at", "label": "Starts at", "entries": 3 },
        ])
    );
    assert_eq!(r.body["changes"].as_array().unwrap().len(), 4);
    assert_eq!(r.body["changes"][0], "Field “Venue” (venue) is now called “Place”");
}

#[tokio::test]
async fn a_type_is_not_overwritten_unseen() {
    let dir = tempfile::tempdir().unwrap();
    let (_cms, app) = cms_at(dir.path()).await;
    let put = async |def: Value, header: (&str, &str)| send(&app, Method::PUT, SHOWS, Some(def), &[header]).await;
    let made = put(shows(), ("if-none-match", "*")).await;
    assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);
    let r = put(shows(), ("if-none-match", "*")).await;
    assert_eq!((r.status, &r.body["code"]), (StatusCode::CONFLICT, &json!("exists")));

    let read = format!("\"{}\"", made.body["model"]["version"].as_str().unwrap());
    let first = with_field(shows(), "one", json!({ "type": "string" }));
    let r = put(first.clone(), ("if-match", &read)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = put(
        with_field(shows(), "two", json!({ "type": "string" })),
        ("if-match", &read),
    )
    .await;
    assert_eq!((r.status, &r.body["code"]), (StatusCode::CONFLICT, &json!("changed")));
    assert_eq!(get(&app, SHOWS).await.body["definition"], first);
}
