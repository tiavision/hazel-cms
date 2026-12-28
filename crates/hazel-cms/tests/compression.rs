//! Answers are compressed for clients that accept it: JSON and the admin, but no files and no event streams.

mod common;

use axum::Router;
use axum::body::{Body, Bytes};
use common::*;
use hazel_cms::{Cms, Database, Media, Model};
use http::{HeaderMap, Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::json;
use tower::ServiceExt;

const NOTES: &str = "
title_field: title
fields:
  title: { type: string, required: true }
  body: { type: string }
";

async fn raw(app: &Router, uri: &str, accept: &str, etag: Option<&str>) -> (StatusCode, HeaderMap, Bytes) {
    let mut req = Request::builder().uri(uri).header("accept-encoding", accept);
    if let Some(e) = etag {
        req = req.header("if-none-match", e);
    }
    let res = app.clone().oneshot(req.body(Body::empty()).unwrap()).await.unwrap();
    let (parts, body) = res.into_parts();
    let bytes = body.collect().await.unwrap().to_bytes();
    (parts.status, parts.headers, bytes)
}

#[tokio::test]
async fn json_and_the_admin_but_no_files() {
    let dir = tempfile::tempdir().unwrap();
    let cms = Cms::builder()
        .models(vec![Model::from_yaml("notes", NOTES).unwrap()])
        .database(Database::path(dir.path().join("cms.db")))
        .media(Media::fs(dir.path().join("media")))
        .identity(TestIdentity)
        .build()
        .await
        .unwrap();
    let app = cms.router();
    let data = json!({ "data": { "title": "Long", "body": "words and words ".repeat(1000) } });
    let id = post(&app, "/admin/api/collections/notes/entries", data).await.body["id"]
        .as_str()
        .unwrap()
        .to_owned();
    post(
        &app,
        &format!("/admin/api/collections/notes/entries/{id}/publish"),
        json!({}),
    )
    .await;

    let uri = format!("/api/v1/notes/{id}");
    let (_, plain, whole) = raw(&app, &uri, "identity", None).await;
    assert_eq!(plain.get("content-encoding"), None);
    for accept in ["gzip", "gzip, deflate, br"] {
        let (status, h, body) = raw(&app, &uri, accept, None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(h["content-encoding"], "gzip");
        assert!(h["vary"].to_str().unwrap().contains("accept-encoding"));
        assert!(body.len() * 10 < whole.len(), "{} of {}", body.len(), whole.len());
        // Asking again costs nothing.
        assert_eq!(h["etag"], plain["etag"]);
        let (status, _, body) = raw(&app, &uri, accept, h["etag"].to_str().ok()).await;
        assert_eq!((status, body.len()), (StatusCode::NOT_MODIFIED, 0));
    }

    // The admin API keeps the revision as its ETag, for `If-Match`.
    let (_, h, _) = raw(
        &app,
        &format!("/admin/api/collections/notes/entries/{id}"),
        "gzip",
        None,
    )
    .await;
    assert_eq!(
        (&h["content-encoding"], &h["etag"]),
        (&"gzip".parse().unwrap(), &"\"1\"".parse().unwrap())
    );

    // Short answers, files and event streams stay as they are.
    let (_, h, _) = raw(&app, "/admin/api/me", "br, gzip", None).await;
    assert_eq!(h.get("content-encoding"), None);
    let mut png = Vec::new();
    image::RgbImage::from_pixel(300, 300, image::Rgb([9, 9, 9]))
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    let file = upload(&app, "a.png", "image/png", &png, None, &[]).await.body["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let (status, h, body) = raw(&app, &format!("/media/{file}"), "br, gzip", None).await;
    assert_eq!((status, h.get("content-encoding")), (StatusCode::OK, None));
    assert_eq!(body, png);
    let events = send(
        &app,
        http::Method::GET,
        "/api/v1/events",
        None,
        &[("accept-encoding", "br, gzip")],
    )
    .await;
    assert_eq!(events.status, StatusCode::OK);
    assert_eq!(events.headers.get("content-encoding"), None);
}
