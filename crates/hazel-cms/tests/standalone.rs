//! The API at the root of its own router, as the standalone binary serves it. Callers are
//! admins through a test identity; access rules have their own tests in `permissions.rs`.

mod common;

use axum::Router;
use common::*;
use http::{Method, StatusCode};
use serde_json::json;

async fn cms() -> (hazel_cms::Cms, Router, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let cms = hazel_cms::Cms::builder()
        .models_dir(models_dir())
        .database(hazel_cms::Database::path(dir.path().join("cms.db")))
        .identity(TestIdentity)
        .build()
        .await
        .unwrap();
    let app = cms.router();
    cms.verify_mount(&app).await.unwrap();
    (cms, app, dir)
}

const PAGES: &str = "/admin/api/collections/pages/entries";

#[tokio::test]
async fn pages_tree_crud_and_publish() {
    let (_cms, app, _dir) = cms().await;

    // Create: the slug comes from the title; the path from the parent.
    let guides = post(&app, PAGES, json!({ "data": { "title": "Guides", "tags": ["docs"] } })).await;
    assert_eq!(guides.status, StatusCode::CREATED, "{}", guides.body);
    let gid = guides.body["id"].as_str().unwrap().to_owned();
    assert_eq!(guides.body["data"]["slug"], "guides");
    assert_eq!(guides.body["path"], "guides");
    assert_eq!(guides.headers["etag"], "\"1\"");
    assert_eq!(guides.headers["location"], format!("{PAGES}/{gid}").as_str());

    let setup = post(
        &app,
        PAGES,
        json!({ "data": { "title": "Setup on Linux" }, "parent_id": gid }),
    )
    .await;
    assert_eq!(setup.status, StatusCode::CREATED, "{}", setup.body);
    let sid = setup.body["id"].as_str().unwrap().to_owned();
    assert_eq!(setup.body["path"], "guides/setup-on-linux");

    // Same slug under the same parent is refused, at the slug field.
    let dup = post(
        &app,
        PAGES,
        json!({ "data": { "title": "Setup on Linux" }, "parent_id": gid }),
    )
    .await;
    assert_eq!(dup.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(dup.body["errors"][0]["path"], "/data/slug");

    // Drafts are not public.
    assert_eq!(
        get(&app, &format!("/api/v1/pages/{sid}")).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(get(&app, "/api/v1/pages").await.body["items"], json!([]));

    // PATCH with If-Match; a stale revision gets 409 with the current entry.
    let patch = |rev: &str, body| {
        let app = app.clone();
        let uri = format!("{PAGES}/{sid}");
        let rev = rev.to_owned();
        async move { send(&app, Method::PATCH, &uri, Some(body), &[("if-match", &rev)]).await }
    };
    let saved = patch(
        "\"1\"",
        json!({ "data": { "body": "# Linux\n\nSteps.", "slug": "linux" } }),
    )
    .await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.body);
    assert_eq!(saved.body["rev"], 2);
    assert_eq!(saved.body["path"], "guides/linux");
    assert_eq!(
        saved.body["data"]["title"], "Setup on Linux",
        "PATCH keeps fields it does not name"
    );
    let stale = patch("1", json!({ "data": { "title": "Stale" } })).await;
    assert_eq!(stale.status, StatusCode::CONFLICT);
    assert_eq!(stale.body["current"]["rev"], 2);
    // null removes a field.
    let removed = patch("2", json!({ "data": { "body": null } })).await;
    assert_eq!(removed.status, StatusCode::OK);
    assert!(removed.body["data"].get("body").is_none());

    // Publish both; then the public API serves them, by id and by path.
    for (id, rev) in [(&gid, 1), (&sid, 3)] {
        let r = send(
            &app,
            Method::POST,
            &format!("{PAGES}/{id}/publish"),
            None,
            &[("if-match", &rev.to_string())],
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        assert_eq!(r.body["status"], "published");
    }
    let public = get(&app, "/api/v1/pages/by-path?path=guides/linux").await;
    assert_eq!(public.status, StatusCode::OK, "{}", public.body);
    assert_eq!(public.body["id"], sid.as_str());
    assert_eq!(public.body["path"], "guides/linux");
    assert_eq!(public.body["data"]["title"], "Setup on Linux");
    assert!(
        public.body.get("status").is_none(),
        "public entries carry no admin fields"
    );

    // A draft edit after publishing does not reach the public API.
    let edited = patch("3", json!({ "data": { "title": "Linux setup" } })).await;
    assert_eq!(edited.body["changed"], true);
    let public = get(&app, &format!("/api/v1/pages/{sid}")).await;
    assert_eq!(public.body["data"]["title"], "Setup on Linux");
    assert_eq!(public.body["rev"], 3);

    // ETag and If-None-Match.
    let etag = public.headers["etag"].to_str().unwrap().to_owned();
    let again = send(
        &app,
        Method::GET,
        &format!("/api/v1/pages/{sid}"),
        None,
        &[("if-none-match", &etag)],
    )
    .await;
    assert_eq!(again.status, StatusCode::NOT_MODIFIED);

    // A page with children cannot be deleted; a leaf can.
    let del = send(&app, Method::DELETE, &format!("{PAGES}/{gid}"), None, &[]).await;
    assert_eq!(del.status, StatusCode::CONFLICT);
    assert_eq!(del.body["code"], "has_children");
    let unpub = send(&app, Method::POST, &format!("{PAGES}/{sid}/unpublish"), None, &[]).await;
    assert_eq!(unpub.body["status"], "draft");
    assert_eq!(
        get(&app, &format!("/api/v1/pages/{sid}")).await.status,
        StatusCode::NOT_FOUND
    );
    let del = send(&app, Method::DELETE, &format!("{PAGES}/{sid}"), None, &[]).await;
    assert_eq!(del.status, StatusCode::NO_CONTENT);
    assert_eq!(get(&app, &format!("{PAGES}/{sid}")).await.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn moves_rewrite_the_subtree() {
    let (_cms, app, _dir) = cms().await;
    let id = |r: &Res| r.body["id"].as_str().unwrap().to_owned();
    let a = id(&post(&app, PAGES, json!({ "data": { "title": "A" } })).await);
    let b = id(&post(&app, PAGES, json!({ "data": { "title": "B" } })).await);
    let c = id(&post(&app, PAGES, json!({ "data": { "title": "C" }, "parent_id": a })).await);
    let d = id(&post(&app, PAGES, json!({ "data": { "title": "D" }, "parent_id": c })).await);

    let moved = send(
        &app,
        Method::PATCH,
        &format!("{PAGES}/{c}"),
        Some(json!({ "parent_id": b })),
        &[],
    )
    .await;
    assert_eq!(moved.status, StatusCode::OK, "{}", moved.body);
    assert_eq!(moved.body["path"], "b/c");
    assert_eq!(get(&app, &format!("{PAGES}/{d}")).await.body["path"], "b/c/d");

    let cycle = send(
        &app,
        Method::PATCH,
        &format!("{PAGES}/{b}"),
        Some(json!({ "parent_id": d })),
        &[],
    )
    .await;
    assert_eq!(cycle.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(cycle.body["errors"][0]["path"], "/parent_id");

    let root = send(
        &app,
        Method::PATCH,
        &format!("{PAGES}/{c}"),
        Some(json!({ "parent_id": null })),
        &[],
    )
    .await;
    assert_eq!(root.body["path"], "c");
    assert_eq!(get(&app, &format!("{PAGES}/{d}")).await.body["path"], "c/d");
}

#[tokio::test]
async fn validation_errors_have_paths() {
    let (_cms, app, _dir) = cms().await;
    let r = post(
        &app,
        PAGES,
        json!({ "data": { "title": "", "tags": "x", "colour": "red" }, "extra": 1 }),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(r.body["code"], "validation_failed");
    let paths: Vec<&str> = r.body["errors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["path"].as_str().unwrap())
        .collect();
    for p in ["", "/data", "/data/tags", "/data/title"] {
        assert!(paths.contains(&p), "missing {p:?} in {paths:?}");
    }

    let r = post(&app, PAGES, json!({ "data": { "title": "x", "slug": "Not a slug" } })).await;
    assert_eq!(r.body["errors"][0]["path"], "/data/slug");

    let r = post(&app, PAGES, json!({ "data": { "title": "!!!" } })).await;
    assert_eq!(
        r.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "no slug can be made from the title"
    );
    assert_eq!(r.body["errors"][0]["path"], "/data/slug");

    let r = post(&app, PAGES, json!({ "data": { "title": "x" }, "parent_id": "01NOPE" })).await;
    assert_eq!(r.body["errors"][0]["path"], "/parent_id");

    // Not JSON.
    let r = send(&app, Method::POST, PAGES, None, &[("content-type", "text/plain")]).await;
    assert_eq!(r.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    let r = send(&app, Method::POST, PAGES, None, &[("content-type", "application/json")]).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);

    // Unknown collections and routes.
    assert_eq!(
        post(&app, "/admin/api/collections/nope/entries", json!({}))
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        get(&app, "/admin/api/collections/settings/entries").await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(get(&app, "/api/v1/nope").await.status, StatusCode::NOT_FOUND);
    assert_eq!(get(&app, "/nope").await.body["code"], "not_found");
}

#[tokio::test]
async fn lists_paginate_filter_and_sort() {
    let (_cms, app, _dir) = cms().await;
    for (i, title) in ["Echo", "Alpha", "Delta", "Bravo", "Charlie"].iter().enumerate() {
        let tags = if i % 2 == 0 { json!(["even"]) } else { json!(["odd"]) };
        let r = post(&app, PAGES, json!({ "data": { "title": title, "tags": tags } })).await;
        let id = r.body["id"].as_str().unwrap().to_owned();
        post(&app, &format!("{PAGES}/{id}/publish"), json!(null)).await;
    }
    let mut titles = vec![];
    let mut uri = "/api/v1/pages?sort=title&limit=2&fields=title".to_owned();
    loop {
        let r = get(&app, &uri).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        for item in r.body["items"].as_array().unwrap() {
            assert_eq!(item["data"].as_object().unwrap().len(), 1, "fields=title trims data");
            titles.push(item["data"]["title"].as_str().unwrap().to_owned());
        }
        match r.body["next"].as_str() {
            Some(c) => uri = format!("/api/v1/pages?sort=title&limit=2&fields=title&cursor={c}"),
            None => break,
        }
    }
    assert_eq!(titles, ["Alpha", "Bravo", "Charlie", "Delta", "Echo"]);

    let r = get(&app, "/api/v1/pages?filter[tags]=odd&sort=-title").await;
    let titles: Vec<_> = r.body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["data"]["title"].clone())
        .collect();
    assert_eq!(titles, [json!("Bravo"), json!("Alpha")]);

    let r = get(&app, "/admin/api/collections/pages/entries?filter[title]=Delta").await;
    assert_eq!(r.body["items"].as_array().unwrap().len(), 1);

    for bad in [
        "sort=colour",
        "limit=0",
        "limit=101",
        "cursor=zzz",
        "filter[colour]=x",
        "fields=colour",
        "fields=",
    ] {
        let r = get(&app, &format!("/api/v1/pages?{bad}")).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}");
    }
    // A cursor belongs to its sort.
    let r = get(&app, "/api/v1/pages?sort=title&limit=1").await;
    let c = r.body["next"].as_str().unwrap();
    assert_eq!(
        get(&app, &format!("/api/v1/pages?sort=-title&cursor={c}")).await.status,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn settings_singleton() {
    let (_cms, app, _dir) = cms().await;
    let s = "/admin/api/singletons/settings";
    assert_eq!(get(&app, s).await.status, StatusCode::NOT_FOUND);
    assert_eq!(get(&app, "/api/v1/settings").await.status, StatusCode::NOT_FOUND);

    let bad = send(&app, Method::PUT, s, Some(json!({ "data": {} })), &[]).await;
    assert_eq!(bad.status, StatusCode::UNPROCESSABLE_ENTITY);

    let created = send(
        &app,
        Method::PUT,
        s,
        Some(json!({ "data": { "site_title": "Docs" } })),
        &[],
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    assert!(created.body.get("slug").is_none());
    let saved = send(
        &app,
        Method::PUT,
        s,
        Some(json!({ "data": { "site_title": "Docs 2" } })),
        &[("if-match", "1")],
    )
    .await;
    assert_eq!(saved.status, StatusCode::OK);
    let stale = send(
        &app,
        Method::PUT,
        s,
        Some(json!({ "data": { "site_title": "x" } })),
        &[("if-match", "1")],
    )
    .await;
    assert_eq!(stale.status, StatusCode::CONFLICT);

    let published = post(&app, &format!("{s}/publish"), json!(null)).await;
    assert_eq!(published.status, StatusCode::OK, "{}", published.body);
    let public = get(&app, "/api/v1/settings").await;
    assert_eq!(public.body["data"]["site_title"], "Docs 2");
}

#[tokio::test]
async fn models_and_specs() {
    let (cms, app, _dir) = cms().await;
    let r = get(&app, "/admin/api/models").await;
    let names: Vec<_> = r.body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["pages", "settings"]);
    let me = get(&app, "/admin/api/me").await;
    assert_eq!(me.body["role"], "admin");
    assert_eq!(me.body["via"], "host");
    let pages = get(&app, "/admin/api/models/pages").await;
    assert_eq!(pages.body["kind"], "tree");
    assert_eq!(pages.body["schema"]["properties"]["body"]["x-cms-widget"], "markdown");

    for (uri, title) in [("/api/v1/openapi.json", "public"), ("/admin/api/openapi.json", "admin")] {
        let r = get(&app, uri).await;
        assert_eq!(r.status, StatusCode::OK);
        assert_eq!(r.body["openapi"], "3.1.0");
        assert_eq!(r.body["info"]["version"], cms.models().revision(), "{title}");
        assert_eq!(r.body["servers"][0]["url"], "/");
        let etag = r.headers["etag"].to_str().unwrap().to_owned();
        let again = send(&app, Method::GET, uri, None, &[("if-none-match", &etag)]).await;
        assert_eq!(again.status, StatusCode::NOT_MODIFIED);
    }
    let public = get(&app, "/api/v1/openapi.json").await.body;
    assert!(public["paths"].get("/api/v1/pages/by-path").is_some());
    assert!(public["paths"].get("/api/v1/settings").is_some());
    assert!(
        public["paths"].get("/admin/api/models").is_none(),
        "admin paths stay out of the public spec"
    );
    let schemas = &public["components"]["schemas"];
    assert_eq!(schemas["PagesData"]["properties"]["body"]["x-cms-widget"], "markdown");

    let admin = get(&app, "/admin/api/openapi.json").await.body;
    for p in [
        "/admin/api/collections/pages/entries",
        "/admin/api/collections/pages/entries/{id}/publish",
        "/admin/api/singletons/settings",
        "/admin/api/models/{name}",
    ] {
        assert!(admin["paths"].get(p).is_some(), "admin spec lacks {p}");
    }
    for s in [
        "Pages",
        "PagesCreate",
        "PagesPatch",
        "PagesList",
        "ValidationErrorBody",
        "ConflictBody",
    ] {
        assert!(admin["components"]["schemas"].get(s).is_some(), "admin spec lacks {s}");
    }
}

#[tokio::test]
async fn specs_without_a_server_match_the_served_ones() {
    let (cms, app, _dir) = cms().await;
    assert_eq!(
        hazel_cms::openapi::public(&cms.models(), &hazel_cms::Config::default()),
        get(&app, "/api/v1/openapi.json").await.body
    );
    assert_eq!(
        hazel_cms::openapi::admin(&cms.models(), &hazel_cms::Config::default()),
        get(&app, "/admin/api/openapi.json").await.body
    );
}

#[tokio::test]
async fn run_stops_on_shutdown() {
    let (cms, _app, _dir) = cms().await;
    let token = tokio_util::sync::CancellationToken::new();
    let task = tokio::spawn(cms.run(token.clone()));
    token.cancel();
    task.await.unwrap().unwrap();
}

#[tokio::test]
async fn build_reports_bad_models() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("broken.yaml"),
        "kind: tree\ntitle_field: t\nfields: { t: { type: string } }",
    )
    .unwrap();
    let err = hazel_cms::Cms::builder()
        .models_dir(dir.path())
        .database(hazel_cms::Database::path(dir.path().join("db")))
        .build()
        .await
        .err()
        .expect("broken model fails the build");
    assert!(err.to_string().contains("slug_field"), "{err}");
}

/// M4's promise: edits to a published entry stay out of the public API until published, and
/// any revision can be restored as the draft.
#[tokio::test]
async fn drafts_stay_private_and_revisions_restore() {
    let (_cms, app, _dir) = cms().await;
    let patch = |id: &str, rev: i64, data: serde_json::Value| {
        let app = app.clone();
        let uri = format!("{PAGES}/{id}");
        async move {
            let etag = format!("\"{rev}\"");
            send(
                &app,
                Method::PATCH,
                &uri,
                Some(json!({ "data": data })),
                &[("if-match", etag.as_str())],
            )
            .await
        }
    };
    let e = post(&app, PAGES, json!({ "data": { "title": "Guides", "summary": "v1" } }))
        .await
        .body;
    let id = e["id"].as_str().unwrap().to_owned();
    let child = post(&app, PAGES, json!({ "data": { "title": "Setup" }, "parent_id": id }))
        .await
        .body;
    let cid = child["id"].as_str().unwrap().to_owned();
    let r = post(&app, &format!("{PAGES}/{id}/publish"), json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    post(&app, &format!("{PAGES}/{cid}/publish"), json!({})).await;

    // A published page is edited, renamed and its draft is no longer public.
    let r = patch(&id, 1, json!({ "summary": "v2", "slug": "docs" })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        (r.body["rev"].clone(), r.body["changed"].clone()),
        (json!(2), json!(true))
    );
    let public = get(&app, &format!("/api/v1/pages/{id}")).await.body;
    assert_eq!(public["data"]["summary"], "v1");
    assert_eq!(
        (public["slug"].clone(), public["path"].clone()),
        (json!("guides"), json!("guides"))
    );
    assert_eq!(
        get(&app, "/api/v1/pages/by-path?path=guides/setup").await.status,
        StatusCode::OK
    );
    assert_eq!(
        get(&app, "/api/v1/pages/by-path?path=docs/setup").await.status,
        StatusCode::NOT_FOUND
    );

    // Published: the new text and the new URLs, the child's included.
    let r = post(&app, &format!("{PAGES}/{id}/publish"), json!({})).await;
    assert_eq!(r.body["changed"], false);
    assert_eq!(
        get(&app, &format!("/api/v1/pages/{id}")).await.body["data"]["summary"],
        "v2"
    );
    let setup = get(&app, "/api/v1/pages/by-path?path=docs/setup").await;
    assert_eq!(setup.status, StatusCode::OK);
    assert_eq!(setup.body["path"], "docs/setup");

    // History: newest first, with who and which one is live.
    patch(&id, 2, json!({ "summary": "v3" })).await;
    let list = get(&app, &format!("{PAGES}/{id}/revisions")).await;
    assert_eq!(list.status, StatusCode::OK, "{}", list.body);
    let revs: Vec<(i64, bool, bool, bool)> = list.body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["rev"].as_i64().unwrap(),
                r["published"].as_bool().unwrap(),
                r["current"].as_bool().unwrap(),
                r["live"].as_bool().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        revs,
        [(3, false, true, false), (2, true, false, true), (1, true, false, false)]
    );
    assert_eq!(list.body["items"][0]["created_by"], "tester");
    assert!(list.body["items"][0].get("data").is_none(), "lists leave the data out");
    let page = get(&app, &format!("{PAGES}/{id}/revisions?limit=2")).await.body;
    assert_eq!(page["next"], 2);
    let older = get(&app, &format!("{PAGES}/{id}/revisions?limit=2&before=2"))
        .await
        .body;
    assert_eq!(older["items"][0]["rev"], 1);
    assert_eq!(older["next"], json!(null));
    let one = get(&app, &format!("{PAGES}/{id}/revisions/1")).await.body;
    assert_eq!(
        (one["data"]["summary"].clone(), one["slug"].clone()),
        (json!("v1"), json!("guides"))
    );
    assert_eq!(
        get(&app, &format!("{PAGES}/{id}/revisions/9")).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        get(&app, &format!("{PAGES}/{id}/revisions/x")).await.status,
        StatusCode::NOT_FOUND
    );

    // Restore rev 1 as the draft: a new revision, the slug back, the public copy untouched.
    let stale = send(
        &app,
        Method::POST,
        &format!("{PAGES}/{id}/revisions/1/restore"),
        None,
        &[("if-match", "2")],
    )
    .await;
    assert_eq!(stale.status, StatusCode::CONFLICT);
    let r = send(
        &app,
        Method::POST,
        &format!("{PAGES}/{id}/revisions/1/restore"),
        None,
        &[("if-match", "3")],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["rev"], 4);
    assert_eq!(r.body["data"]["summary"], "v1");
    assert_eq!(
        (r.body["slug"].clone(), r.body["path"].clone()),
        (json!("guides"), json!("guides"))
    );
    assert_eq!(
        get(&app, &format!("/api/v1/pages/{id}")).await.body["data"]["summary"],
        "v2"
    );
    let child = get(&app, &format!("{PAGES}/{cid}")).await.body;
    assert_eq!(
        child["path"], "guides/setup",
        "the draft subtree follows the restored slug"
    );
    assert_eq!(
        get(&app, "/api/v1/pages/by-path?path=docs/setup").await.status,
        StatusCode::OK
    );
}

#[tokio::test]
async fn singleton_revisions_and_unpublished_relations() {
    let (_cms, app, _dir) = cms().await;
    let page = post(&app, PAGES, json!({ "data": { "title": "Home" } })).await.body;
    let pid = page["id"].as_str().unwrap().to_owned();
    let put = |data: serde_json::Value| {
        let app = app.clone();
        async move {
            send(
                &app,
                Method::PUT,
                "/admin/api/singletons/settings",
                Some(json!({ "data": data })),
                &[],
            )
            .await
        }
    };
    put(json!({ "site_title": "One", "home_page": pid })).await;
    put(json!({ "site_title": "Two", "home_page": pid })).await;
    post(&app, "/admin/api/singletons/settings/publish", json!({})).await;

    // The page is a draft: the public settings leave the relation out.
    let public = get(&app, "/api/v1/settings").await.body;
    assert_eq!(public["data"], json!({ "site_title": "Two" }));
    post(&app, &format!("{PAGES}/{pid}/publish"), json!({})).await;
    assert_eq!(
        get(&app, "/api/v1/settings").await.body["data"]["home_page"],
        pid.as_str()
    );

    let list = get(&app, "/admin/api/singletons/settings/revisions").await.body;
    assert_eq!(list["items"].as_array().unwrap().len(), 2);
    let r = send(
        &app,
        Method::POST,
        "/admin/api/singletons/settings/revisions/1/restore",
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        (r.body["rev"].clone(), r.body["data"]["site_title"].clone()),
        (json!(3), json!("One"))
    );
    assert_eq!(get(&app, "/api/v1/settings").await.body["data"]["site_title"], "Two");
}
