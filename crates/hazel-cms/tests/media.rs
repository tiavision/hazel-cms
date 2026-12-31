//! Media: uploads, type checks, storage by hash, who may fetch a file, and references.

mod common;

use axum::Router;
use common::*;
use http::{Method, StatusCode};
use serde_json::json;

const PAGES: &str = "/admin/api/collections/pages/entries";

struct Setup {
    cms: hazel_cms::Cms,
    app: Router,
    dir: tempfile::TempDir,
}

/// The repository's models plus `posts`, with a cover image and attachments.
async fn setup(tune: impl FnOnce(hazel_cms::CmsBuilder) -> hazel_cms::CmsBuilder) -> Setup {
    let dir = tempfile::tempdir().unwrap();
    let models = dir.path().join("models");
    std::fs::create_dir(&models).unwrap();
    for f in std::fs::read_dir(models_dir()).unwrap() {
        let f = f.unwrap();
        std::fs::copy(f.path(), models.join(f.file_name())).unwrap();
    }
    std::fs::write(
        models.join("posts.yaml"),
        "label: Posts\nkind: collection\ntitle_field: title\nfields:\n  title:\n    type: string\n    required: true\n  \
         cover:\n    type: string\n    x-cms-media: image/*\n  files:\n    type: array\n    items:\n      type: string\n      \
         x-cms-media: application/pdf\n  raw:\n    type: string\n    x-cms-media: application/octet-stream\n",
    )
    .unwrap();
    let b = hazel_cms::Cms::builder()
        .models_dir(models)
        .database(hazel_cms::Database::path(dir.path().join("cms.db")))
        .media(hazel_cms::Media::fs(dir.path().join("media")))
        .identity(TestIdentity);
    let cms = tune(b).build().await.unwrap();
    let app = cms.router();
    Setup { cms, app, dir }
}

const ANON: &[(&str, &str)] = &[("x-test-anonymous", "1")];

/// What a model the public API does not serve refers to stays private, and so do its titles for
/// people who may not read it.
#[tokio::test]
async fn an_internal_model_does_not_publish_its_files() {
    let dir = tempfile::tempdir().unwrap();
    let model = "kind: collection\ntitle_field: title\nx-cms-public: false\nfields:\n  title:\n    type: string\n    \
                 required: true\n  scan:\n    type: string\n    x-cms-media: image/*\n";
    let cms = hazel_cms::Cms::builder()
        .models(vec![hazel_cms::Model::from_yaml("cases", model).unwrap()])
        .database(hazel_cms::Database::path(dir.path().join("cms.db")))
        .media(hazel_cms::Media::fs(dir.path().join("media")))
        .identity(TestIdentity)
        .build()
        .await
        .unwrap();
    let app = cms.router();
    let m = upload(&app, "scan.png", "image/png", &png(3, 2, 10), None, &[])
        .await
        .body;
    let (id, url) = (m["id"].as_str().unwrap(), m["url"].as_str().unwrap());
    let cases = "/admin/api/collections/cases/entries";
    let case = post(&app, cases, json!({ "data": { "title": "Secret case", "scan": id } })).await;
    let case = case.body["id"].as_str().unwrap();
    let r = post(&app, &format!("{cases}/{case}/publish"), json!(null)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(get_raw(&app, url, ANON).await.0, StatusCode::NOT_FOUND);
    let img = format!("/img?url={url}&w=64");
    assert_eq!(get_raw(&app, &img, ANON).await.0, StatusCode::NOT_FOUND);
    assert_eq!(get_raw(&app, url, &[]).await.0, StatusCode::OK);

    let usage = format!("/admin/api/media/{id}/usage");
    let r = get(&app, &usage).await;
    assert_eq!(r.body["items"][0]["title"], "Secret case");
    assert_eq!(r.headers["cache-control"], "private, no-store");

    // An editor of other collections does not learn of the file.
    let who = limited(&app, "lim", "editor", &[]).await;
    assert_eq!(
        send(&app, Method::GET, &usage, None, &who).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(get_raw(&app, url, &who).await.0, StatusCode::NOT_FOUND);
    assert_eq!(get_raw(&app, &img, &who).await.0, StatusCode::NOT_FOUND);
}

const POSTS: &str = "/admin/api/collections/posts/entries";

async fn file(app: &Router, name: &str, who: &[(&str, &str)]) -> (String, String) {
    // The library is sorted by id, and ids made in the same millisecond have no order.
    tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    let m = upload(app, name, "image/png", &png(3, 2, name.len()), None, who).await;
    assert_eq!(m.status, StatusCode::CREATED, "{}", m.body);
    let of = |k: &str| m.body[k].as_str().unwrap().to_owned();
    (of("id"), of("url"))
}

async fn library(app: &Router, who: &[(&str, &str)]) -> Vec<String> {
    let r = send(app, Method::GET, "/admin/api/media", None, who).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let items = r.body["items"].as_array().unwrap();
    items
        .iter()
        .map(|m| m["filename"].as_str().unwrap().to_owned())
        .collect()
}

/// Someone limited to some collections has the files those use, and their own uploads.
#[tokio::test]
async fn a_collection_limit_narrows_the_library() {
    let s = setup(|b| b).await;
    let app = &s.app;
    let posts = limited(app, "paula", "editor", &["posts"]).await;
    let viewer = limited(app, "vic", "viewer", &["posts"]).await;
    let (cover, cover_url) = file(app, "cover.png", &[]).await;
    let (inline, inline_url) = file(app, "inline.png", &[]).await;
    let (secret, secret_url) = file(app, "secret.png", &[]).await;
    file(app, "unused.png", &[]).await;
    file(app, "own.png", &posts).await;

    let body = format!("![x]({inline_url})");
    let r = post(app, POSTS, json!({ "data": { "title": "Hi", "cover": cover } })).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let post_id = r.body["id"].as_str().unwrap().to_owned();
    post(app, POSTS, json!({ "data": { "title": body } })).await;
    let r = post(app, PAGES, json!({ "data": { "title": "Plan", "cover": secret } })).await;
    let page = r.body["id"].as_str().unwrap().to_owned();

    assert_eq!(library(app, &posts).await, ["own.png", "inline.png", "cover.png"]);
    assert_eq!(library(app, &viewer).await, ["inline.png", "cover.png"]);
    assert_eq!(library(app, &[]).await.len(), 5);
    let author = [("x-test-user", "a"), ("x-test-role", "author")];
    assert_eq!(library(app, &author).await.len(), 5, "no limit, no narrowing");
    for who in [&posts, &viewer] {
        for (id, url, status) in [
            (&cover, &cover_url, StatusCode::OK),
            (&inline, &inline_url, StatusCode::OK),
            (&secret, &secret_url, StatusCode::NOT_FOUND),
        ] {
            let one = format!("/admin/api/media/{id}");
            assert_eq!(send(app, Method::GET, &one, None, who).await.status, status);
            assert_eq!(get_raw(app, url, who).await.0, status);
            let img = get_raw(app, &format!("/img?url={url}&w=64"), who).await.0;
            assert_eq!(img == StatusCode::NOT_FOUND, status == StatusCode::NOT_FOUND);
        }
    }
    // Nor can they change or delete it.
    let one = format!("/admin/api/media/{secret}");
    for (method, body) in [(Method::PATCH, Some(json!({ "alt": "x" }))), (Method::DELETE, None)] {
        assert_eq!(
            send(app, method, &one, body, &posts).await.status,
            StatusCode::NOT_FOUND
        );
    }

    // A file is open to whoever reads an entry that uses it, so an entry of one's own cannot name
    // one that is out of reach: in a field, a URL, in any case, or behind an escaped character.
    let lower = secret.to_lowercase();
    let (escaped, rest) = secret.split_at(2);
    assert_eq!(escaped, "01");
    for data in [
        json!({ "title": "t", "cover": secret }),
        json!({ "title": format!("![x]({secret_url})") }),
        json!({ "title": format!("see {lower}") }),
        json!({ "title": format!("\u{1}{rest}") }),
    ] {
        let r = send(app, Method::POST, POSTS, Some(json!({ "data": data })), &posts).await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{data}: {}", r.body);
        let uri = format!("{POSTS}/{post_id}");
        let r = send(app, Method::PATCH, &uri, Some(json!({ "data": data })), &posts).await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{data}: {}", r.body);
    }
    assert_eq!(library(app, &posts).await.len(), 3);
    // What the entry has stays usable.
    let uri = format!("{POSTS}/{post_id}");
    let r = send(
        app,
        Method::PATCH,
        &uri,
        Some(json!({ "data": { "title": "Hello", "cover": cover } })),
        &posts,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    // Taken out and restored from the history.
    let r = send(
        app,
        Method::PATCH,
        &uri,
        Some(json!({ "data": { "cover": null } })),
        &posts,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(library(app, &posts).await, ["own.png", "inline.png"]);
    let r = send(app, Method::POST, &format!("{uri}/revisions/2/restore"), None, &posts).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    // Published in a public model, the file is everyone's to fetch and to use.
    let r = post(app, &format!("{PAGES}/{page}/publish"), json!(null)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = send(
        app,
        Method::POST,
        POSTS,
        Some(json!({ "data": { "title": "t", "cover": secret } })),
        &posts,
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    // Its uses elsewhere show without their titles.
    let r = send(
        app,
        Method::GET,
        &format!("/admin/api/media/{secret}/usage"),
        None,
        &posts,
    )
    .await;
    let uses = r.body["items"].as_array().unwrap();
    let plan = uses.iter().find(|u| u["collection"] == "pages").unwrap();
    assert_eq!(plan["title"], json!(null));
}

#[tokio::test]
async fn a_key_that_writes_one_collection_has_its_files_only() {
    let s = setup(|b| b).await;
    let (cover, _) = file(&s.app, "cover.png", &[]).await;
    file(&s.app, "other.png", &[]).await;
    post(&s.app, POSTS, json!({ "data": { "title": "Hi", "cover": cover } })).await;
    for (scopes, seen) in [
        (vec!["write:posts"], 1),
        (vec!["write:pages"], 0),
        (vec!["write:posts", "write:media"], 2),
        (vec!["write:*"], 2),
        (vec!["read:drafts"], 2),
    ] {
        let named = scopes.iter().map(|s| s.to_string()).collect();
        let (_, key) = s.cms.create_api_key("k", named).await.unwrap();
        let auth = format!("Bearer {key}");
        let got = library(&s.app, &[("authorization", auth.as_str())]).await;
        assert_eq!(got.len(), seen, "{scopes:?}: {got:?}");
    }
}

#[tokio::test]
async fn upload_sniffs_the_type_and_a_file_is_public_once_a_published_entry_uses_it() {
    let s = setup(|b| b).await;
    let r = upload(
        &s.app,
        "../Dot Ü.png",
        "text/plain",
        &png(3, 2, 10),
        Some(" A dot "),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let id = r.body["id"].as_str().unwrap().to_owned();
    assert_eq!(r.body["mime_type"], "image/png", "from the bytes, not the header");
    assert_eq!(r.body["filename"], "Dot Ü.png");
    assert_eq!(
        (r.body["width"].as_i64(), r.body["height"].as_i64()),
        (Some(3), Some(2))
    );
    assert_eq!(r.body["alt"], "A dot");
    assert_eq!(r.body["size"], 39);
    let url = r.body["url"].as_str().unwrap().to_owned();
    assert_eq!(url, format!("/media/{id}/Dot%20%C3%9C.png"));
    assert_eq!(r.headers["location"], format!("/admin/api/media/{id}").as_str());
    let hash = r.body["sha256"].as_str().unwrap();
    assert!(
        s.dir
            .path()
            .join(format!("media/{}/{}/{hash}", &hash[..2], &hash[2..4]))
            .exists()
    );

    // Not used by anything published: only the library's readers get it.
    let (status, _, _) = get_raw(&s.app, &url, ANON).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, h, body) = get_raw(&s.app, &url, &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, png(3, 2, 10));
    assert_eq!(h["cache-control"], "private, max-age=3600");
    assert_eq!(
        get(&s.app, &format!("/api/v1/media/{id}")).await.status,
        StatusCode::NOT_FOUND
    );

    // A draft that uses it does not make it public; publishing does.
    let page = post(
        &s.app,
        PAGES,
        json!({ "data": { "title": "P", "body": format!("![A dot]({url})") } }),
    )
    .await;
    let pid = page.body["id"].as_str().unwrap().to_owned();
    assert_eq!(get_raw(&s.app, &url, ANON).await.0, StatusCode::NOT_FOUND);
    post(&s.app, &format!("{PAGES}/{pid}/publish"), json!(null)).await;
    let (status, h, body) = get_raw(&s.app, &url, ANON).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, png(3, 2, 10));
    assert_eq!(h["content-type"], "image/png");
    assert_eq!(h["x-content-type-options"], "nosniff");
    assert_eq!(h["cache-control"], "public, max-age=3600");
    assert_eq!(
        h["content-disposition"],
        "inline; filename=\"Dot _.png\"; filename*=UTF-8''Dot%20%C3%9C.png"
    );
    assert!(h["content-security-policy"].to_str().unwrap().contains("sandbox"));
    let etag = h["etag"].to_str().unwrap().to_owned();
    // The id alone finds it too, and the ETag answers 304.
    assert_eq!(get_raw(&s.app, &format!("/media/{id}"), ANON).await.0, StatusCode::OK);
    assert_eq!(
        get_raw(&s.app, &url, &[("if-none-match", &etag), ANON[0]]).await.0,
        StatusCode::NOT_MODIFIED
    );
    let public = send(&s.app, Method::GET, &format!("/api/v1/media/{id}"), None, ANON).await;
    assert_eq!(public.status, StatusCode::OK);
    assert_eq!(public.body["alt"], "A dot");
    assert!(public.body.get("sha256").is_none() && public.body.get("created_by").is_none());

    // Unpublished again: private again.
    post(&s.app, &format!("{PAGES}/{pid}/unpublish"), json!(null)).await;
    assert_eq!(get_raw(&s.app, &url, ANON).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn only_allowed_types_within_the_size_limit_are_accepted() {
    let s = setup(|b| b.media_max_bytes(1000)).await;
    let r = upload(&s.app, "a.png", "image/png", b"not an image at all", None, &[]).await;
    assert_eq!(r.status, StatusCode::UNSUPPORTED_MEDIA_TYPE, "{}", r.body);
    assert_eq!(r.body["code"], "file_type_not_allowed");
    let svg = br#"<?xml version="1.0"?><svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>"#;
    let r = upload(&s.app, "a.png", "image/png", svg, None, &[]).await;
    assert_eq!(
        r.status,
        StatusCode::UNSUPPORTED_MEDIA_TYPE,
        "SVG is not allowed by default"
    );
    let r = upload(&s.app, "big.png", "image/png", &png(1, 1, 2000), None, &[]).await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", r.body);
    assert_eq!(
        upload(&s.app, "e.png", "image/png", b"", None, &[]).await.status,
        StatusCode::BAD_REQUEST
    );
    let r = send(&s.app, Method::POST, "/admin/api/media", Some(json!({})), &[]).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);

    // Allowed on purpose, SVG is still never shown inline.
    let s = setup(|b| b.media_types(["image/*"])).await;
    let r = upload(&s.app, "logo.svg", "image/svg+xml", svg, None, &[]).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    assert_eq!(r.body["mime_type"], "image/svg+xml");
    let (status, h, _) = get_raw(&s.app, r.body["url"].as_str().unwrap(), &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert!(h["content-disposition"].to_str().unwrap().starts_with("attachment;"));
    assert_eq!(h["x-content-type-options"], "nosniff");
    assert!(h["content-security-policy"].to_str().unwrap().contains("sandbox"));
    let r = upload(&s.app, "doc.pdf", "application/pdf", b"%PDF-1.7\n%%EOF", None, &[]).await;
    assert_eq!(r.status, StatusCode::UNSUPPORTED_MEDIA_TYPE, "PDF is not image/*");
}

const OPAQUE: &str = "/admin/api/media?opaque=true";

/// Files that are stored without being looked into: only where the settings name the type, and only on request.
#[tokio::test]
async fn opaque_files_are_stored_as_they_are_where_that_is_allowed() {
    let unknown = b"\x00\x01 no format hazel-cms knows";
    for s in [setup(|b| b).await, setup(|b| b.media_types(["*/*"])).await] {
        let r = upload_to(&s.app, OPAQUE, "a.bin", unknown, &[]).await;
        assert_eq!(r.status, StatusCode::UNSUPPORTED_MEDIA_TYPE, "{}", r.body);
        assert_eq!(library(&s.app, &[]).await, Vec::<String>::new());
    }

    let s = setup(|b| {
        b.media_types(["image/*", "application/octet-stream"])
            .media_max_bytes(1000)
    })
    .await;
    let r = upload_to(&s.app, "/admin/api/media", "a.bin", unknown, &[]).await;
    assert_eq!(
        r.status,
        StatusCode::UNSUPPORTED_MEDIA_TYPE,
        "not asked for: {}",
        r.body
    );
    let r = upload_to(&s.app, "/admin/api/media?opaque=yes", "a.bin", unknown, &[]).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
    let r = upload_to(&s.app, OPAQUE, "a.bin", &[7; 1001], &[]).await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", r.body);
    let viewer = limited(&s.app, "vic", "viewer", &[]).await;
    let r = upload_to(&s.app, OPAQUE, "a.bin", unknown, &viewer).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);

    // Bytes that look like something else are not taken for it.
    let html = b"<!doctype html><script>alert(1)</script>";
    for (name, bytes) in [("a.bin", &unknown[..]), ("b.png", &png(3, 2, 10)), ("c.html", html)] {
        let r = upload_to(&s.app, OPAQUE, name, bytes, &[]).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
        assert_eq!(r.body["mime_type"], "application/octet-stream");
        assert_eq!(r.body["size"], bytes.len());
        for none in ["width", "height", "kind", "color"] {
            assert!(r.body[none].is_null(), "{none} of {name}");
        }
        let url = r.body["url"].as_str().unwrap();
        let (status, h, body) = get_raw(&s.app, url, &[]).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, bytes);
        assert_eq!(h["content-type"], "application/octet-stream");
        assert!(h["content-disposition"].to_str().unwrap().starts_with("attachment;"));
        assert!(h["content-security-policy"].to_str().unwrap().contains("sandbox"));
        assert_eq!(get_raw(&s.app, url, ANON).await.0, StatusCode::NOT_FOUND);
        let (status, ..) = get_raw(&s.app, &format!("/img?url={url}&w=64"), &[]).await;
        assert_ne!(status, StatusCode::OK, "no resized copies");
        // A field for such files takes it; one for images does not, even if it is one.
        let id = r.body["id"].as_str().unwrap().to_owned();
        let r = post(&s.app, POSTS, json!({ "data": { "title": "Hi", "raw": id } })).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
        let r = post(&s.app, POSTS, json!({ "data": { "title": "Hi", "cover": id } })).await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    }
}

#[tokio::test]
async fn large_files_go_through_the_disk_and_out_in_parts() {
    let s = setup(|b| {
        b.media_types(["image/*", "application/octet-stream"])
            .media_max_bytes(1000)
            .media_opaque_max_bytes(Some(4 << 20))
    })
    .await;
    // (more than is written, and sent, at once)
    let bytes: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();
    let r = upload_to(&s.app, "/admin/api/media", "a.png", &png(1, 1, 2000), &[]).await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE, "the other limit: {}", r.body);
    let r = upload_to(&s.app, OPAQUE, "a.bin", &vec![0; (4 << 20) + 1], &[]).await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", r.body);
    let r = upload_to(&s.app, OPAQUE, "a.bin", b"", &[]).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
    let r = upload_to(&s.app, OPAQUE, "a.bin", &bytes, &[]).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    assert_eq!(r.body["size"], bytes.len());
    let again = upload_to(&s.app, OPAQUE, "b.bin", &bytes, &[]).await;
    assert_eq!(r.body["sha256"], again.body["sha256"]);

    let url = r.body["url"].as_str().unwrap();
    let (status, h, body) = get_raw(&s.app, url, &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body == bytes);
    assert_eq!(h["content-length"], "3000000");
    assert_eq!(h["accept-ranges"], "bytes");
    let etag = h["etag"].to_str().unwrap().to_owned();
    for (range, from, to) in [
        ("bytes=0-0", 0, 1),
        ("bytes=70000-200000", 70_000, 200_001),
        ("bytes=2999990-", 2_999_990, 3_000_000),
        ("bytes=-5", 2_999_995, 3_000_000),
        ("bytes=2999999-99999999999999999999", 2_999_999, 3_000_000),
    ] {
        for headers in [&[("range", range)][..], &[("range", range), ("if-range", &etag)]] {
            let (status, h, body) = get_raw(&s.app, url, headers).await;
            assert_eq!(status, StatusCode::PARTIAL_CONTENT, "{range}");
            assert_eq!(h["content-range"], format!("bytes {from}-{}/3000000", to - 1).as_str());
            assert_eq!(h["content-length"], (to - from).to_string().as_str());
            assert!(body == bytes[from..to], "{range}");
        }
    }
    let (status, h, _) = get_raw(&s.app, url, &[("range", "bytes=3000000-")]).await;
    assert_eq!(status, StatusCode::RANGE_NOT_SATISFIABLE);
    assert_eq!(h["content-range"], "bytes */3000000");
    for whole in [
        &[("range", "bytes=0-1,5-6")][..],
        &[("range", "lines=1-2")],
        &[("range", "bytes=5-2")],
        &[("range", "bytes=0-1"), ("if-range", "\"another\"")],
    ] {
        let (status, _, body) = get_raw(&s.app, url, whole).await;
        assert_eq!((status, body.len()), (StatusCode::OK, bytes.len()), "{whole:?}");
    }
    // Nothing half-written stays.
    let left = std::fs::read_dir(s.dir.path()).unwrap().count();
    assert!(left <= 6, "{left} entries beside the database");
}

#[tokio::test]
async fn the_same_bytes_are_stored_once_and_removed_with_the_last_record() {
    let s = setup(|b| b).await;
    let a = upload(&s.app, "a.png", "image/png", &png(1, 1, 0), None, &[])
        .await
        .body;
    let b = upload(&s.app, "b.png", "image/png", &png(1, 1, 0), Some("Other alt"), &[])
        .await
        .body;
    assert_ne!(a["id"], b["id"]);
    assert_eq!(a["sha256"], b["sha256"]);
    let hash = a["sha256"].as_str().unwrap();
    let blob = s
        .dir
        .path()
        .join(format!("media/{}/{}/{hash}", &hash[..2], &hash[2..4]));

    let del = |id: &serde_json::Value| {
        let uri = format!("/admin/api/media/{}", id.as_str().unwrap());
        let app = s.app.clone();
        async move { send(&app, Method::DELETE, &uri, None, &[]).await.status }
    };
    assert_eq!(del(&a["id"]).await, StatusCode::NO_CONTENT);
    assert!(blob.exists(), "b still uses the bytes");
    assert_eq!(del(&a["id"]).await, StatusCode::NOT_FOUND);
    assert_eq!(del(&b["id"]).await, StatusCode::NO_CONTENT);
    assert!(!blob.exists());
}

#[tokio::test]
async fn deleting_media_in_use_is_refused_with_the_entries() {
    let s = setup(|b| b).await;
    let m = upload(&s.app, "a.png", "image/png", &png(1, 1, 0), None, &[])
        .await
        .body;
    let id = m["id"].as_str().unwrap().to_owned();
    let post_r = post(
        &s.app,
        "/admin/api/collections/posts/entries",
        json!({ "data": { "title": "Hello", "cover": id } }),
    )
    .await;
    assert_eq!(post_r.status, StatusCode::CREATED, "{}", post_r.body);
    let post_id = post_r.body["id"].as_str().unwrap().to_owned();

    let usage = get(&s.app, &format!("/admin/api/media/{id}/usage")).await;
    assert_eq!(
        usage.body,
        json!({ "items": [{ "collection": "posts", "id": post_id, "title": "Hello", "published": false }] })
    );
    let r = send(&s.app, Method::DELETE, &format!("/admin/api/media/{id}"), None, &[]).await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    assert_eq!(r.body["code"], "media_in_use");
    assert_eq!(r.body["uses"][0]["title"], "Hello");

    // Once the entry lets go, the file can go.
    let r = send(
        &s.app,
        Method::PATCH,
        &format!("/admin/api/collections/posts/entries/{post_id}"),
        Some(json!({ "data": { "cover": null } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = send(&s.app, Method::DELETE, &format!("/admin/api/media/{id}"), None, &[]).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn media_fields_take_existing_media_of_the_accepted_types() {
    let s = setup(|b| b).await;
    let img = upload(&s.app, "a.png", "image/png", &png(1, 1, 0), None, &[])
        .await
        .body["id"]
        .clone();
    let pdf = upload(&s.app, "a.pdf", "application/pdf", b"%PDF-1.7\n%%EOF", None, &[])
        .await
        .body["id"]
        .clone();
    let posts = "/admin/api/collections/posts/entries";
    let r = post(
        &s.app,
        posts,
        json!({ "data": { "title": "T", "cover": pdf, "files": [pdf, "01JNOPE0000000000000000000"] } }),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    let errors: Vec<(&str, &str)> = r.body["errors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e["path"].as_str().unwrap(), e["message"].as_str().unwrap()))
        .collect();
    assert_eq!(
        errors,
        [
            ("/data/cover", "this field takes image/*, not application/pdf"),
            ("/data/files/1", "no such media"),
        ]
    );
    let r = post(
        &s.app,
        posts,
        json!({ "data": { "title": "T", "cover": img, "files": [pdf] } }),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
}

#[tokio::test]
async fn library_lists_searches_and_edits() {
    let s = setup(|b| b).await;
    for (name, alt) in [("one.png", "First"), ("two.png", "Second"), ("doc.pdf", "")] {
        let bytes = if name.ends_with(".pdf") {
            b"%PDF-1.7\n%%EOF".to_vec()
        } else {
            png(1, name.len() as u32, 0)
        };
        let mime = if name.ends_with(".pdf") {
            "application/pdf"
        } else {
            "image/png"
        };
        assert_eq!(
            upload(&s.app, name, mime, &bytes, Some(alt), &[]).await.status,
            StatusCode::CREATED
        );
        // The list goes by id, and ids made in the same millisecond have no order.
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    }
    let names = |uri: &str| {
        let app = s.app.clone();
        let uri = uri.to_owned();
        async move {
            let r = get(&app, &uri).await;
            assert_eq!(r.status, StatusCode::OK, "{uri}: {}", r.body);
            (
                r.body["items"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|m| m["filename"].as_str().unwrap().to_owned())
                    .collect::<Vec<_>>(),
                r.body["next"].clone(),
            )
        }
    };
    assert_eq!(names("/admin/api/media").await.0, ["doc.pdf", "two.png", "one.png"]);
    assert_eq!(names("/admin/api/media?type=image").await.0, ["two.png", "one.png"]);
    assert_eq!(names("/admin/api/media?q=SEC").await.0, ["two.png"]);
    let (first, next) = names("/admin/api/media?limit=2").await;
    assert_eq!(first, ["doc.pdf", "two.png"]);
    let (rest, next) = names(&format!("/admin/api/media?limit=2&cursor={}", next.as_str().unwrap())).await;
    assert_eq!((rest, next), (vec!["one.png".to_owned()], serde_json::Value::Null));
    assert_eq!(
        get(&s.app, "/admin/api/media?type=x%y").await.status,
        StatusCode::BAD_REQUEST
    );

    // Authors upload, and edit only their own.
    let author = &[("x-test-user", "ann"), ("x-test-role", "author")];
    let own = upload(&s.app, "mine.png", "image/png", &png(2, 2, 0), None, author).await;
    assert_eq!(own.status, StatusCode::CREATED);
    let own_id = own.body["id"].as_str().unwrap();
    let r = send(
        &s.app,
        Method::PATCH,
        &format!("/admin/api/media/{own_id}"),
        Some(json!({ "alt": "Mine", "filename": "../renamed.png" })),
        author,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        (r.body["alt"].as_str(), r.body["filename"].as_str()),
        (Some("Mine"), Some("renamed.png"))
    );
    let mine = send(&s.app, Method::GET, "/admin/api/media?mine=true", None, author).await;
    assert_eq!(mine.body["items"].as_array().unwrap().len(), 1);
    let r = send(
        &s.app,
        Method::PATCH,
        &format!("/admin/api/media/{own_id}"),
        Some(json!({ "alt": 3, "size": 1 })),
        author,
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(r.body["errors"].as_array().unwrap().len(), 2);

    // A key needs write:media (or write:*) to upload.
    let (_, key) = s
        .cms
        .create_api_key("uploader", vec!["write:media".into()])
        .await
        .unwrap();
    let bearer = format!("Bearer {key}");
    let r = upload(
        &s.app,
        "k.png",
        "image/png",
        &png(5, 5, 0),
        None,
        &[("authorization", &bearer)],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let (_, key) = s.cms.create_api_key("pages", vec!["write:pages".into()]).await.unwrap();
    let bearer = format!("Bearer {key}");
    let r = upload(
        &s.app,
        "k.png",
        "image/png",
        &png(5, 5, 0),
        None,
        &[("authorization", &bearer)],
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn without_media_storage_the_endpoints_say_so() {
    let dir = tempfile::tempdir().unwrap();
    let cms = hazel_cms::Cms::builder()
        .models_dir(models_dir())
        .database(hazel_cms::Database::path(dir.path().join("cms.db")))
        .identity(TestIdentity)
        .build()
        .await
        .unwrap();
    let r = upload(&cms.router(), "a.png", "image/png", &png(1, 1, 0), None, &[]).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert!(r.body["message"].as_str().unwrap().contains("no media storage"));
}

/// How many files lie in the media directory.
fn stored(s: &Setup) -> usize {
    fn count(dir: &std::path::Path) -> usize {
        let Ok(items) = std::fs::read_dir(dir) else { return 0 };
        items
            .map(|f| f.unwrap().path())
            .map(|p| if p.is_dir() { count(&p) } else { 1 })
            .sum()
    }
    count(&s.dir.path().join("media"))
}

async fn page_with(app: &Router, text: &str) -> String {
    let r = post(app, POSTS, json!({ "data": { "title": text } })).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    format!("{POSTS}/{}", r.body["id"].as_str().unwrap())
}

/// Deletes it for good: in the trash it still uses its files.
async fn delete_page(app: &Router, page: &str) {
    let r = send(app, Method::DELETE, page, None, &[]).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    let trash = POSTS.replace("/entries", "/trash");
    let items = send(app, Method::GET, &trash, None, &[]).await.body;
    let trashed = format!("{trash}/{}", items["items"][0]["id"].as_str().unwrap());
    let r = send(app, Method::DELETE, &trashed, None, &[]).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
}

const SOON: std::time::Duration = std::time::Duration::from_millis(300);

async fn wait() {
    tokio::time::sleep(SOON + std::time::Duration::from_millis(20)).await;
}

/// With the last entry that used it in any version, a file goes, and so does one that never got into an entry.
#[tokio::test]
async fn unused_files_are_deleted_when_asked_to() {
    let s = setup(|b| b.delete_unused_media_after(Some(SOON))).await;
    let app = &s.app;
    let (_, both) = file(app, "both.png", &[]).await;
    let (_, old) = file(app, "old version.png", &[]).await;
    let (_, only) = file(app, "only here.png", &[]).await;
    let (cover, _) = file(app, "a cover image.png", &[]).await;
    file(app, "never.png", &[]).await;
    let first = page_with(app, &format!("![]({both}) ![]({only})")).await;
    let second = page_with(app, &format!("![]({both}) ![]({old})")).await;
    let r = send(
        app,
        Method::PATCH,
        &second,
        Some(json!({ "data": { "title": both, "cover": cover } })),
        &[("if-match", "\"1\"")],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    delete_page(app, &first).await;
    assert_eq!(stored(&s), 5);

    assert_eq!(s.cms.delete_unused_media().await, 0, "only noted as unused");
    wait().await;
    assert_eq!(s.cms.delete_unused_media().await, 2);
    assert_eq!(
        library(app, &[]).await,
        ["a cover image.png", "old version.png", "both.png"]
    );
    assert_eq!(stored(&s), 3);
    assert_eq!(get_raw(app, &only, &[]).await.0, StatusCode::NOT_FOUND);
    assert_eq!(get_raw(app, &old, &[]).await.0, StatusCode::OK);

    delete_page(app, &second).await;
    s.cms.delete_unused_media().await;
    wait().await;
    assert_eq!(s.cms.delete_unused_media().await, 3);
    assert_eq!(stored(&s), 0);
}

/// A file that was used in between has its whole time again.
#[tokio::test]
async fn a_file_used_again_stays() {
    let s = setup(|b| b.delete_unused_media_after(Some(SOON))).await;
    let app = &s.app;
    let (_, url) = file(app, "a.png", &[]).await;
    assert_eq!(s.cms.delete_unused_media().await, 0);
    wait().await;
    // It would go now.
    let page = page_with(app, &format!("![]({url})")).await;
    assert_eq!(s.cms.delete_unused_media().await, 0);
    delete_page(app, &page).await;
    assert_eq!(s.cms.delete_unused_media().await, 0);
    wait().await;
    assert_eq!(s.cms.delete_unused_media().await, 1);
}

/// Whoever changes a file wants it still: an import does so with one it finds there, before it writes the entries.
#[tokio::test]
async fn a_changed_file_has_its_time_again() {
    let s = setup(|b| b.delete_unused_media_after(Some(SOON))).await;
    let (id, _) = file(&s.app, "a.png", &[]).await;
    s.cms.delete_unused_media().await;
    wait().await;
    let one = format!("/admin/api/media/{id}");
    let r = send(&s.app, Method::PATCH, &one, Some(json!({ "alt": "A" })), &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(s.cms.delete_unused_media().await, 0);
    wait().await;
    assert_eq!(s.cms.delete_unused_media().await, 1);
}

/// The same bytes can be there twice, as in two spaces: they stay for the one that is still used.
#[tokio::test]
async fn bytes_that_another_file_has_stay() {
    let s = setup(|b| b.delete_unused_media_after(Some(SOON))).await;
    let app = &s.app;
    let (_, used) = file(app, "one.png", &[]).await;
    file(app, "two.png", &[]).await;
    assert_eq!(stored(&s), 1);
    page_with(app, &format!("![]({used})")).await;
    s.cms.delete_unused_media().await;
    wait().await;
    assert_eq!(s.cms.delete_unused_media().await, 1);
    assert_eq!(get_raw(app, &used, &[]).await.0, StatusCode::OK);
}

#[tokio::test]
async fn unused_files_stay_otherwise() {
    for after in [None, Some(std::time::Duration::from_secs(3600))] {
        let s = setup(|b| b.delete_unused_media_after(after)).await;
        file(&s.app, "a.png", &[]).await;
        for _ in 0..2 {
            assert_eq!(s.cms.delete_unused_media().await, 0);
        }
        assert_eq!(library(&s.app, &[]).await, ["a.png"]);
    }
}

const UPLOADS: &str = "/admin/api/media/uploads";

async fn part(app: &Router, uri: &str, offset: usize, bytes: &[u8], who: &[(&str, &str)]) -> Res {
    let mut req = http::Request::builder()
        .method(Method::PATCH)
        .uri(uri)
        .header("x-cms-request", "1")
        .header("content-type", "application/octet-stream")
        .header("upload-offset", offset);
    for (k, v) in who {
        req = req.header(*k, *v);
    }
    let res = tower::ServiceExt::oneshot(app.clone(), req.body(axum::body::Body::from(bytes.to_vec())).unwrap());
    let res = res.await.unwrap();
    let (status, headers) = (res.status(), res.headers().clone());
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap();
    let body = serde_json::from_slice(&bytes).unwrap_or_default();
    Res { status, headers, body }
}

#[tokio::test]
async fn a_large_file_can_come_in_parts() {
    let s = setup(|b| b).await;
    let start = json!({ "filename": "film.bin", "size": 9_000_000 });
    let r = post(&s.app, UPLOADS, start.clone()).await;
    assert_eq!(r.status, StatusCode::UNSUPPORTED_MEDIA_TYPE, "{}", r.body);

    let s = setup(|b| {
        b.media_types(["image/*", "application/octet-stream"])
            .media_max_bytes(1000)
            .media_opaque_max_bytes(Some(10_000_000))
    })
    .await;
    let app = &s.app;
    for (body, status) in [
        (
            json!({ "filename": "a", "size": 10_000_001 }),
            StatusCode::PAYLOAD_TOO_LARGE,
        ),
        (json!({ "filename": "a", "size": 0 }), StatusCode::UNPROCESSABLE_ENTITY),
        (json!({ "filename": "a" }), StatusCode::UNPROCESSABLE_ENTITY),
        (json!({ "size": 5 }), StatusCode::UNPROCESSABLE_ENTITY),
        (
            json!({ "filename": "a", "size": 5, "x": 1 }),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        let r = post(app, UPLOADS, body).await;
        assert_eq!(r.status, status, "{}", r.body);
    }
    let viewer = limited(app, "vic", "viewer", &[]).await;
    let r = send(app, Method::POST, UPLOADS, Some(start.clone()), &viewer).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);

    let bytes: Vec<u8> = (0..9_000_000u32).map(|i| (i % 251) as u8).collect();
    let r = post(app, UPLOADS, start).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    assert_eq!((&r.body["offset"], &r.body["size"]), (&json!(0), &json!(9_000_000)));
    let max = r.body["max_part"].as_u64().unwrap() as usize;
    let one = format!("{UPLOADS}/{}", r.body["id"].as_str().unwrap());
    let finish = format!("{one}/finish");

    // Nobody else can see it, add to it or finish it, and it is for the space it was begun for.
    let other = limited(app, "eve", "editor", &[]).await;
    assert_eq!(
        send(app, Method::GET, &one, None, &other).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(part(app, &one, 0, b"x", &other).await.status, StatusCode::NOT_FOUND);
    assert_eq!(
        send(app, Method::DELETE, &one, None, &other).await.status,
        StatusCode::NOT_FOUND
    );
    let home = format!("{one}?space=home");
    assert_eq!(part(app, &home, 0, b"x", &[]).await.status, StatusCode::NOT_FOUND);

    let r = part(app, &one, 0, &bytes[..=max], &[]).await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", r.body);
    assert_eq!(part(app, &one, 0, b"", &[]).await.status, StatusCode::BAD_REQUEST);
    let r = part(app, &one, 0, &bytes[..max], &[]).await;
    assert_eq!((r.status, &r.body["offset"]), (StatusCode::OK, &json!(max)));
    // Sent again, since its answer was lost: it does not count twice.
    let r = part(app, &one, 0, &bytes[..max], &[]).await;
    assert_eq!((r.status, &r.body["offset"]), (StatusCode::CONFLICT, &json!(max)));
    assert_eq!(r.body["code"], "upload_offset");
    assert_eq!(get(app, &one).await.body["offset"], max);
    let r = post(app, &finish, json!(null)).await;
    assert_eq!((r.status, &r.body["offset"]), (StatusCode::CONFLICT, &json!(max)));
    let r = part(app, &one, max, &bytes[max - 1..], &[]).await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE, "past the end: {}", r.body);
    let r = part(app, &one, max, &bytes[max..], &[]).await;
    assert_eq!((r.status, &r.body["offset"]), (StatusCode::OK, &json!(9_000_000)));

    let r = post(app, &finish, json!(null)).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    assert_eq!(r.body["mime_type"], "application/octet-stream");
    assert_eq!(r.body["filename"], "film.bin");
    let again = post(app, &finish, json!(null)).await;
    assert_eq!((again.status, &again.body), (StatusCode::CREATED, &r.body));
    assert_eq!(library(app, &[]).await, ["film.bin"]);
    let (status, _, body) = get_raw(app, r.body["url"].as_str().unwrap(), &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body == bytes);

    // One that is given up is gone, and too many end the one that waited longest.
    let begin = || post(app, UPLOADS, json!({ "filename": "a", "size": 1 }));
    let id = |r: Res| format!("{UPLOADS}/{}", r.body["id"].as_str().unwrap());
    let given_up = id(begin().await);
    assert_eq!(
        send(app, Method::DELETE, &given_up, None, &[]).await.status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(get(app, &given_up).await.status, StatusCode::NOT_FOUND);
    let first = id(begin().await);
    for _ in 0..16 {
        begin().await;
    }
    assert_eq!(get(app, &first).await.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn files_are_found_whatever_the_case_of_their_letters() {
    let s = setup(|b| b).await;
    upload(
        &s.app,
        "Übersicht.png",
        "image/png",
        &png(1, 1, 0),
        Some("Äpfel im Korb"),
        &[],
    )
    .await;
    for q in ["%C3%9Cbersicht", "%C3%BCbersicht", "%C3%A4pfel", "KORB"] {
        let r = get(&s.app, &format!("/admin/api/media?q={q}")).await;
        assert_eq!(r.body["items"].as_array().unwrap().len(), 1, "{q}: {}", r.body);
    }
}
