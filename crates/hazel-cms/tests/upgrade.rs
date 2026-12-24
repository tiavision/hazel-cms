//! A database made by hazel-cms 0.1.0 (`fixtures/0.1.0.sqlite` and its files) opens in this version
//! with everything people had in it. Never make the fixture again with newer code.

mod common;

use axum::Router;
use common::*;
use http::{Method, StatusCode};
use serde_json::{Value, json};

const NOTES: &str = "/admin/api/collections/notes";
/// What 0.1.0 gave these pages and files; links in people's pages and on their sites hold them.
const HANDBOOK: &str = "01DXF6DT3E84MMA4AC5EHQPBS6";
const ANN_HOME: &str = "01DXF6DT3VSKE2K43TJA9XGBBT";
const ANN_TRIP: &str = "01DXF6DT3Z2PWN1ZFP8JAZKEYV";
const BEN_HOME: &str = "01DXF6DT4JM9CYJBFB2W2FR11E";
const ANN_FILE: &str = "01DXF6DT3S5HB63HX0E471J11H";
const CAT_FILE: &str = "01DXF6DT4PMQ39S5RVRMKZD5TS";
const CAT_FILE_2: &str = "01DXF6DT4Q9D6WKCNCJXERBBJ5";
const SHARED_FILE: &str = "01DXF6DT4RYSEAPKKQDC3GJE23";

const PAGES_YAML: &str = "
label: Pages
kind: tree
title_field: title
slug_field: slug
fields:
  title: { type: string, required: true }
  slug: { type: string }
  cover: { type: string, x-cms-media: 'image/*' }
  body: { type: string, x-cms-widget: markdown, x-cms-search: true }
";

fn copy(from: &std::path::Path, to: &std::path::Path) {
    if from.is_dir() {
        std::fs::create_dir_all(to).unwrap();
        for e in std::fs::read_dir(from).unwrap() {
            let e = e.unwrap();
            copy(&e.path(), &to.join(e.file_name()));
        }
    } else {
        std::fs::copy(from, to).unwrap();
    }
}

async fn open(dir: &std::path::Path) -> hazel_cms::Cms {
    let notes = format!("{PAGES_YAML}\npersonal: true\n");
    hazel_cms::Cms::builder()
        .models(vec![
            hazel_cms::Model::from_yaml("pages", PAGES_YAML).unwrap(),
            hazel_cms::Model::from_yaml("notes", &notes).unwrap(),
        ])
        .database(hazel_cms::Database::path(dir.join("cms.db")))
        .media(hazel_cms::Media::fs(dir.join("media")))
        .identity(TestIdentity)
        .build()
        .await
        .unwrap()
}

async fn upgraded() -> (Router, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    copy(&fixtures.join("0.1.0.sqlite"), &dir.path().join("cms.db"));
    copy(&fixtures.join("0.1.0-media"), &dir.path().join("media"));
    // Twice: the second start finds an upgraded database.
    open(dir.path()).await;
    let cms = open(dir.path()).await;
    (cms.router(), dir)
}

async fn read(app: &Router, uri: &str, who: &str) -> Value {
    let r = send(
        app,
        Method::GET,
        uri,
        None,
        &[("x-test-user", who), ("x-test-role", "author")],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{uri} as {who}: {}", r.body);
    r.body
}

fn ids(list: &Value) -> Vec<&str> {
    let mut ids: Vec<&str> = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap())
        .collect();
    ids.sort();
    ids
}

#[tokio::test]
async fn personal_pages_keep_their_ids_and_places() {
    let (app, _dir) = upgraded().await;
    for (who, pages) in [
        ("ann", vec![(ANN_HOME, "home"), (ANN_TRIP, "home/trip")]),
        // An owner id may hold a `~` itself.
        ("host~ben", vec![(BEN_HOME, "home")]),
        ("cat", vec![]),
        // Nobody with a similar id gets anything of theirs.
        ("ben", vec![]),
        ("host", vec![]),
    ] {
        let list = read(&app, &format!("{NOTES}/entries"), who).await;
        assert_eq!(ids(&list), pages.iter().map(|p| p.0).collect::<Vec<_>>(), "{who}");
        for (id, path) in pages {
            let page = read(&app, &format!("{NOTES}/by-path?path={path}"), who).await;
            assert_eq!(page["id"], id);
        }
    }
    let shared = read(&app, "/admin/api/collections/pages/entries", "ann").await;
    assert_eq!(ids(&shared), [HANDBOOK]);
}

#[tokio::test]
async fn personal_pages_keep_history_links_and_search() {
    let (app, _dir) = upgraded().await;
    let page = read(&app, &format!("{NOTES}/by-path?path=home/trip"), "ann").await;
    assert_eq!(page["links"][ANN_HOME]["title"], "Home");
    assert_eq!(page["links"][HANDBOOK]["title"], "Handbook");
    assert_eq!(page["breadcrumbs"][0]["id"], ANN_HOME);
    assert_eq!(page["data"]["cover"], ANN_FILE);

    let revisions = read(&app, &format!("{NOTES}/entries/{ANN_HOME}/revisions"), "ann").await;
    assert_eq!(revisions["items"].as_array().unwrap().len(), 2);
    let first = read(&app, &format!("{NOTES}/entries/{ANN_HOME}/revisions/1"), "ann").await;
    assert_eq!(first["data"]["body"], "Ann's first draft.");

    let backlinks = read(&app, &format!("{NOTES}/entries/{ANN_HOME}/backlinks"), "ann").await;
    assert_eq!(ids(&backlinks), [ANN_TRIP]);
    for (who, page) in [("ann", vec![ANN_HOME]), ("host~ben", vec![BEN_HOME]), ("cat", vec![])] {
        let found = read(&app, "/admin/api/search?q=lighthouse", who).await;
        assert_eq!(ids(&found), page, "{who}");
    }
}

#[tokio::test]
async fn files_stay_with_the_person_who_has_them() {
    let (app, _dir) = upgraded().await;
    for (who, own) in [
        ("ann", vec![ANN_FILE, SHARED_FILE]),
        ("cat", vec![CAT_FILE, CAT_FILE_2, SHARED_FILE]),
        ("host~ben", vec![SHARED_FILE]),
    ] {
        assert_eq!(ids(&read(&app, "/admin/api/media", who).await), own, "{who}");
        for id in [ANN_FILE, CAT_FILE, CAT_FILE_2, SHARED_FILE] {
            let headers = [("x-test-user", who), ("x-test-role", "author")];
            let (status, _, bytes) = get_raw(&app, &format!("/media/{id}"), &headers).await;
            let expected = if own.contains(&id) {
                StatusCode::OK
            } else {
                StatusCode::NOT_FOUND
            };
            assert_eq!(status, expected, "{id} as {who}");
            assert!(status != StatusCode::OK || bytes.starts_with(b"\x89PNG"));
        }
    }
}

#[tokio::test]
async fn upgraded_pages_can_be_changed() {
    let (app, _dir) = upgraded().await;
    let ann = [("x-test-user", "ann"), ("x-test-role", "author")];
    let r = send(
        &app,
        Method::PATCH,
        &format!("{NOTES}/entries/{ANN_HOME}"),
        Some(json!({ "data": { "body": "After the upgrade." } })),
        &ann,
    )
    .await;
    assert_eq!((r.status, &r.body["rev"]), (StatusCode::OK, &json!(3)), "{}", r.body);
    // The path is still taken for Ann, and only for her.
    for (who, status) in [("ann", StatusCode::UNPROCESSABLE_ENTITY), ("cat", StatusCode::CREATED)] {
        let r = send(
            &app,
            Method::POST,
            &format!("{NOTES}/entries"),
            Some(json!({ "data": { "title": "Home", "slug": "home" } })),
            &[("x-test-user", who), ("x-test-role", "author")],
        )
        .await;
        assert_eq!(r.status, status, "{who}: {}", r.body);
    }
}
