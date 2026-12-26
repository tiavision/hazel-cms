//! Personal collections: every signed-in person has entries of their own, and nobody else
//! reaches them on any path.

mod common;

use axum::Router;
use common::*;
use http::{Method, StatusCode};
use serde_json::{Value, json};

const NOTES: &str = "/admin/api/collections/notes/entries";
const PAGES: &str = "/admin/api/collections/pages/entries";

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

fn models() -> Vec<hazel_cms::Model> {
    let notes = format!("{PAGES_YAML}\npersonal: true\n").replace("label: Pages", "label: My notes");
    vec![
        hazel_cms::Model::from_yaml("pages", PAGES_YAML).unwrap(),
        hazel_cms::Model::from_yaml("notes", &notes).unwrap(),
    ]
}

struct Fixture {
    cms: hazel_cms::Cms,
    app: Router,
    _dir: tempfile::TempDir,
}

async fn build(dir: &std::path::Path, models: Vec<hazel_cms::Model>) -> hazel_cms::Cms {
    hazel_cms::Cms::builder()
        .models(models)
        .database(hazel_cms::Database::path(dir.join("cms.db")))
        .media(hazel_cms::Media::fs(dir.join("media")))
        .identity(TestIdentity)
        .mcp(true)
        .build()
        .await
        .unwrap()
}

async fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let cms = build(dir.path(), models()).await;
    let app = cms.router();
    Fixture { cms, app, _dir: dir }
}

type Who = [(&'static str, &'static str); 2];
/// The owner of the notes has the lowest role; the others include admins.
const ANN: Who = [("x-test-user", "ann"), ("x-test-role", "author")];
const BEN: Who = [("x-test-user", "ben"), ("x-test-role", "author")];
const EVE: Who = [("x-test-user", "eve"), ("x-test-role", "admin")];

async fn create(app: &Router, uri: &str, data: Value, who: &Who) -> Value {
    let r = send(app, Method::POST, uri, Some(json!({ "data": data })), who).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    r.body
}

fn id(v: &Value) -> String {
    v["id"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn everyone_has_their_own_tree() {
    let f = fixture().await;
    let ann = create(&f.app, NOTES, json!({ "title": "Ideas", "body": "ann's" }), &ANN).await;
    // The same slug at the top level: no clash, as the trees are separate.
    let eve = create(&f.app, NOTES, json!({ "title": "Ideas", "body": "eve's" }), &EVE).await;
    assert_eq!(ann["path"], "ideas");
    assert_eq!(eve["path"], "ideas");
    // Responses name the model, never the key it is stored under.
    assert_eq!(ann["collection"], "notes");
    for (who, mine) in [(&ANN, &ann), (&EVE, &eve)] {
        for uri in [NOTES, "/admin/api/collections/notes/tree"] {
            let r = send(&f.app, Method::GET, uri, None, who).await;
            let items = r.body["items"].as_array().unwrap();
            assert_eq!(items.len(), 1, "{uri}");
            assert_eq!(items[0]["id"], mine["id"]);
        }
    }
    let r = send(&f.app, Method::GET, NOTES, None, &BEN).await;
    assert_eq!(r.body["items"], json!([]));
}

#[tokio::test]
async fn titles_without_latin_letters_get_a_slug() {
    let f = fixture().await;
    let top = create(&f.app, NOTES, json!({ "title": "👋" }), &ANN).await;
    assert_eq!(
        (&top["path"], &top["data"]["title"]),
        (&json!("waving-hand"), &json!("👋"))
    );
    for (title, path) in [
        ("👋", "waving-hand-2"),
        ("👋🏽", "waving-hand-3"),
        ("👋 Welcome", "welcome"),
        ("Привет", "privet"),
        ("!!!", "page"),
        ("???", "page-2"),
    ] {
        assert_eq!(
            create(&f.app, NOTES, json!({ "title": title }), &ANN).await["path"],
            path
        );
    }
    // Under another page the slug is free again, and someone else's tree is their own.
    let post = async |parent: &str, title: &str| {
        let body = json!({ "parent_id": parent, "data": { "title": title } });
        send(&f.app, Method::POST, NOTES, Some(body), &ANN).await
    };
    let parent = id(&top);
    assert_eq!(post(&parent, "👋").await.body["path"], "waving-hand/waving-hand");
    assert_eq!(post(&parent, "👋").await.body["path"], "waving-hand/waving-hand-2");
    assert_eq!(
        create(&f.app, NOTES, json!({ "title": "👋" }), &BEN).await["path"],
        "waving-hand"
    );

    // A slug that was typed, or is in the title's own letters, is refused when it is taken.
    for data in [
        json!({ "title": "👋", "slug": "waving-hand" }),
        json!({ "title": "Welcome" }),
    ] {
        let r = send(&f.app, Method::POST, NOTES, Some(json!({ "data": data })), &ANN).await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
        assert_eq!(r.body["errors"][0]["path"], "/data/slug");
    }
}

#[tokio::test]
async fn an_author_owns_their_notes_fully() {
    let f = fixture().await;
    let a = id(&create(&f.app, NOTES, json!({ "title": "A" }), &ANN).await);
    let b = id(&create(&f.app, NOTES, json!({ "title": "B" }), &ANN).await);
    let one = format!("{NOTES}/{b}");
    let r = send(
        &f.app,
        Method::POST,
        &format!("{one}/move"),
        Some(json!({ "parent_id": a })),
        &ANN,
    )
    .await;
    assert_eq!((r.status, &r.body["path"]), (StatusCode::OK, &json!("a/b")));
    let r = send(
        &f.app,
        Method::PATCH,
        &one,
        Some(json!({ "data": { "body": "x" } })),
        &ANN,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = send(&f.app, Method::GET, &format!("{one}/revisions"), None, &ANN).await;
    assert_eq!(r.body["items"].as_array().unwrap().len(), 3);
    let r = send(&f.app, Method::POST, &format!("{one}/revisions/1/restore"), None, &ANN).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = send(&f.app, Method::DELETE, &one, None, &ANN).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn nobody_else_reaches_an_entry_by_id() {
    let f = fixture().await;
    let ann = id(&create(&f.app, NOTES, json!({ "title": "Secret" }), &ANN).await);
    let eves = id(&create(&f.app, NOTES, json!({ "title": "Mine" }), &EVE).await);
    let one = format!("{NOTES}/{ann}");
    let data = || Some(json!({ "data": { "title": "Hacked" } }));
    for (method, uri, body) in [
        (Method::GET, one.clone(), None),
        (Method::PATCH, one.clone(), data()),
        (Method::DELETE, one.clone(), None),
        (Method::DELETE, format!("{one}?force=true"), None),
        (Method::GET, format!("{one}/backlinks"), None),
        (Method::GET, format!("{one}/revisions"), None),
        (Method::GET, format!("{one}/revisions/1"), None),
        (Method::POST, format!("{one}/revisions/1/restore"), None),
        (Method::POST, format!("{one}/move"), Some(json!({ "parent_id": null }))),
        // Through the shared collection, too, and by the key it is stored under.
        (Method::GET, format!("{PAGES}/{ann}"), None),
        (
            Method::GET,
            format!("/admin/api/collections/notes~ann/entries/{ann}"),
            None,
        ),
        (Method::GET, "/admin/api/collections/notes~ann/entries".into(), None),
        (Method::GET, format!("/api/v1/notes/{ann}"), None),
        (Method::GET, "/api/v1/notes".into(), None),
        (Method::GET, "/api/v1/notes/tree".into(), None),
        (Method::GET, "/api/v1/notes~ann".into(), None),
        (Method::GET, format!("/api/v1/pages/{ann}"), None),
    ] {
        let r = send(&f.app, method.clone(), &uri, body, &EVE).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{method} {uri}: {}", r.body);
        assert!(!r.body.to_string().contains("Secret"));
    }
    // Nor can someone hang a page of theirs below it, or theirs move there.
    let body = json!({ "data": { "title": "Child" }, "parent_id": ann });
    let r = send(&f.app, Method::POST, NOTES, Some(body), &EVE).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    let uri = format!("{NOTES}/{eves}/move");
    let r = send(&f.app, Method::POST, &uri, Some(json!({ "parent_id": ann })), &EVE).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    let r = send(&f.app, Method::GET, &one, None, &ANN).await;
    assert_eq!(r.body["data"]["title"], "Secret");
}

#[tokio::test]
async fn personal_entries_are_published_for_their_owner_only() {
    let f = fixture().await;
    let one = format!(
        "{NOTES}/{}",
        id(&create(&f.app, NOTES, json!({ "title": "N" }), &EVE).await)
    );
    let r = send(&f.app, Method::POST, &format!("{one}/publish"), None, &EVE).await;
    assert_eq!((r.status, &r.body["status"]), (StatusCode::OK, &json!("published")));
    for who in [&ANN, &BEN] {
        assert_eq!(
            send(&f.app, Method::GET, &one, None, who).await.status,
            StatusCode::NOT_FOUND
        );
    }
    let public = format!("/api/v1/notes/{}", one.rsplit('/').next().unwrap());
    assert_eq!(get(&f.app, &public).await.status, StatusCode::NOT_FOUND);
    // This model has no address for public entries, and nothing here happens later by itself.
    let later = json!({ "publish_at": "2020-01-01T00:00:00Z" });
    for (method, op, body, code) in [
        (Method::POST, "share", None, "not_shareable"),
        (Method::PUT, "schedule", Some(later), "personal"),
    ] {
        let r = send(&f.app, method, &format!("{one}/{op}"), body, &EVE).await;
        assert_eq!(
            (r.status, &r.body["code"]),
            (StatusCode::FORBIDDEN, &json!(code)),
            "{op}"
        );
    }
    let r = send(&f.app, Method::POST, &format!("{one}/preview"), None, &EVE).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    let spec = get(&f.app, "/admin/api/openapi.json").await.body;
    let paths = spec["paths"].as_object().unwrap();
    assert!(paths.contains_key("/admin/api/collections/pages/entries/{id}/publish"));
    assert!(paths.contains_key("/admin/api/collections/notes/entries/{id}/move"));
    assert!(paths.contains_key("/admin/api/collections/notes/entries/{id}/publish"));
    for op in ["share", "schedule", "preview"] {
        assert!(!paths.contains_key(&format!("/admin/api/collections/notes/entries/{{id}}/{op}")));
    }
    let public = get(&f.app, "/api/v1/openapi.json").await.body;
    assert!(!public.to_string().contains("notes"));
}

#[tokio::test]
async fn search_finds_only_your_own() {
    let f = fixture().await;
    create(&f.app, NOTES, json!({ "title": "Plan", "body": "zebra" }), &ANN).await;
    create(&f.app, PAGES, json!({ "title": "Zoo", "body": "zebra" }), &EVE).await;
    let found = |r: Res| -> Vec<String> {
        r.body["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|h| h["collection"].as_str().unwrap().to_owned())
            .collect()
    };
    let uri = "/admin/api/search?q=zebra";
    let mut anns = found(send(&f.app, Method::GET, uri, None, &ANN).await);
    anns.sort();
    assert_eq!(anns, ["notes", "pages"]);
    assert_eq!(found(send(&f.app, Method::GET, uri, None, &EVE).await), ["pages"]);
    let only = "/admin/api/search?q=zebra&collections=notes";
    assert_eq!(found(send(&f.app, Method::GET, only, None, &ANN).await), ["notes"]);
    assert!(found(send(&f.app, Method::GET, only, None, &EVE).await).is_empty());
    let r = send(
        &f.app,
        Method::GET,
        "/admin/api/search?q=zebra&collections=notes~ann",
        None,
        &EVE,
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    // A rebuilt index keeps everyone's entries under their owner.
    assert_eq!(f.cms.reindex().await.unwrap(), 2);
    assert_eq!(found(send(&f.app, Method::GET, only, None, &ANN).await), ["notes"]);
    assert!(found(send(&f.app, Method::GET, only, None, &EVE).await).is_empty());
}

#[tokio::test]
async fn links_do_not_give_personal_pages_away() {
    let f = fixture().await;
    let secret = id(&create(&f.app, NOTES, json!({ "title": "Merger plan" }), &ANN).await);
    let shared = id(&create(&f.app, PAGES, json!({ "title": "Handbook" }), &EVE).await);

    // Ann's notes link to her own notes and to shared pages, by title.
    let body = json!({ "title": "Index", "body": "[[Merger plan]] and [[Handbook]]" });
    let index = create(&f.app, NOTES, body, &ANN).await;
    let text = index["data"]["body"].as_str().unwrap();
    assert!(text.contains(&format!("entry:{secret}~merger-plan")), "{text}");
    assert!(text.contains(&format!("entry:{shared}~handbook")), "{text}");

    // Nobody's shared page picks a note up, not even its owner's; nor does another's note.
    for (uri, who) in [(PAGES, &EVE), (PAGES, &ANN), (NOTES, &EVE)] {
        let body = json!({ "title": "Try", "body": format!("[[Merger plan]] [x](entry:{secret})"), "slug": "try-it" });
        let r = send(&f.app, Method::POST, uri, Some(json!({ "data": body })), who).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
        let text = r.body["data"]["body"].as_str().unwrap();
        assert_eq!(text, format!("[[Merger plan]] [x](entry:{secret})"), "{uri}");
        let one = format!("{uri}/{}?force=true", id(&r.body));
        send(&f.app, Method::DELETE, &one, None, &EVE).await;
    }

    // The shared page's backlinks show Ann her note, and Eve nothing.
    let uri = format!("{PAGES}/{shared}/backlinks");
    let r = send(&f.app, Method::GET, &uri, None, &ANN).await;
    assert_eq!(r.body["items"][0]["id"], index["id"]);
    assert_eq!(r.body["items"][0]["collection"], "notes");
    let r = send(&f.app, Method::GET, &uri, None, &EVE).await;
    assert_eq!(r.body["items"], json!([]));
    // The note does not count for "not linked from anywhere", nor stand in the way of a delete.
    let below = json!({ "data": { "title": "Below", "body": "" }, "parent_id": shared });
    let below = id(&send(&f.app, Method::POST, PAGES, Some(below), &EVE).await.body);
    create(&f.app, NOTES, json!({ "title": "Ref", "body": "[[Below]]" }), &ANN).await;
    let r = send(&f.app, Method::GET, &format!("{PAGES}?links=orphans"), None, &EVE).await;
    assert_eq!(r.body["items"][0]["id"], json!(below));
    let r = send(&f.app, Method::DELETE, &format!("{PAGES}/{below}"), None, &EVE).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
}

#[tokio::test]
async fn events_and_the_audit_log_leave_personal_entries_out() {
    let f = fixture().await;
    let mut events = f.cms.subscribe();
    let shutdown = tokio_util::sync::CancellationToken::new();
    let tasks = tokio::spawn(f.cms.clone().run(shutdown.clone()));

    let shared = id(&create(&f.app, PAGES, json!({ "title": "Handbook" }), &EVE).await);
    let note = create(&f.app, NOTES, json!({ "title": "N", "body": "[[Handbook]]" }), &ANN).await;
    // A move of the shared page affects pages that link to it: the note is not named.
    let uri = format!("{PAGES}/{shared}");
    let body = json!({ "data": { "slug": "manual" } });
    send(&f.app, Method::PATCH, &uri, Some(body), &EVE).await;
    let log = f.cms.store().events_after(0, 100).await.unwrap();
    let of_note: Vec<_> = log.iter().filter(|e| e.entry_id == id(&note)).collect();
    assert_eq!(of_note.len(), 1);
    assert_eq!(of_note[0].collection, "notes~ann");
    let rename = log.iter().find(|e| e.op == "move").unwrap();
    assert!(rename.affected.is_none(), "{:?}", rename.affected);

    // A webhook that hears everything, drafts included, does not hear it.
    let mut hook = hazel_cms_store::Webhook {
        id: "h".into(),
        name: "h".into(),
        url: "https://example.com".into(),
        secret: String::new(),
        collections: vec![],
        ops: vec![],
        drafts: true,
        active: true,
        last_seq: 0,
        created_by: "eve".into(),
        created_at: String::new(),
        updated_at: String::new(),
    };
    assert!(!hook.wants(of_note[0]) && hook.wants(rename));
    hook.collections = vec!["notes~ann".into()];
    assert!(!hook.wants(of_note[0]));

    // The host's own subscription skips it as well.
    for op in ["create", "move"] {
        let e = tokio::time::timeout(std::time::Duration::from_secs(10), events.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!((e.op.as_str(), e.collection.as_str()), (op, "pages"));
    }
    shutdown.cancel();
    tasks.await.unwrap().unwrap();

    let r = send(&f.app, Method::GET, "/admin/api/audit", None, &EVE).await;
    let text = r.body.to_string();
    assert!(text.contains(&shared) && !text.contains("notes") && !text.contains(&id(&note)));
}

#[tokio::test]
async fn the_live_stream_sends_you_your_own() {
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    let f = fixture().await;
    create(&f.app, PAGES, json!({ "title": "P" }), &EVE).await;
    let note = id(&create(&f.app, NOTES, json!({ "title": "N" }), &ANN).await);
    let last = id(&create(&f.app, PAGES, json!({ "title": "Q" }), &EVE).await);
    for (who, sees) in [(&ANN, true), (&EVE, false)] {
        let mut req = http::Request::builder().uri("/admin/api/events?after=1");
        for (k, v) in who {
            req = req.header(*k, *v);
        }
        let res = f
            .app
            .clone()
            .oneshot(req.body(axum::body::Body::empty()).unwrap())
            .await
            .unwrap();
        let mut body = res.into_body();
        let mut text = String::new();
        while !text.contains(&last) {
            let frame = tokio::time::timeout(std::time::Duration::from_secs(10), body.frame())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            text.push_str(std::str::from_utf8(frame.data_ref().unwrap()).unwrap());
        }
        assert_eq!(text.contains(&note), sees);
        assert_eq!(text.contains("\"collection\":\"notes\""), sees);
        assert!(!text.contains('~'));
    }
}

#[tokio::test]
async fn api_keys_and_mcp_have_no_personal_entries() {
    let f = fixture().await;
    create(&f.app, NOTES, json!({ "title": "N", "body": "zebra" }), &ANN).await;
    let (_, key) = f
        .cms
        .create_api_key("all", vec!["write:*".into(), "read:drafts".into()])
        .await
        .unwrap();
    let auth = format!("Bearer {key}");
    let h = [("authorization", auth.as_str())];
    for (method, uri, body) in [
        (Method::GET, NOTES, None),
        (Method::POST, NOTES, Some(json!({ "data": { "title": "K" } }))),
        (Method::GET, "/admin/api/collections/notes/tree", None),
        (Method::GET, "/admin/api/models/notes", None),
        (Method::GET, "/admin/api/events?collections=notes", None),
    ] {
        let r = send(&f.app, method, uri, body, &h).await;
        assert_eq!(
            (r.status, &r.body["code"]),
            (StatusCode::FORBIDDEN, &json!("personal")),
            "{uri}"
        );
    }
    let r = send(&f.app, Method::GET, "/admin/api/models", None, &h).await;
    assert!(!r.body.to_string().contains("notes"));
    let r = send(&f.app, Method::GET, "/admin/api/search?q=zebra", None, &h).await;
    assert_eq!(r.body["items"], json!([]));
    let call = |name: &str, args: Value| json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": name, "arguments": args } });
    for body in [
        call("list_models", json!({})),
        call("search", json!({ "query": "zebra" })),
    ] {
        let r = send(&f.app, Method::POST, "/mcp", Some(body), &h).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        assert!(!r.body.to_string().contains("My notes"), "{}", r.body);
        assert_eq!(
            r.body["result"]["structuredContent"]
                .to_string()
                .matches("notes")
                .count(),
            0
        );
    }
    let body = json!({ "name": "k", "scopes": ["write:notes"] });
    let r = send(&f.app, Method::POST, "/admin/api/api-keys", Some(body), &EVE).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
}

async fn upload_personal(app: &Router, who: &[(&str, &str)]) -> Res {
    let boundary = "b0undary";
    let mut body = format!("--{boundary}\r\nContent-Disposition: form-data; name=\"personal\"\r\n\r\ntrue\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"me.png\"\r\n\r\n").into_bytes();
    body.extend(png(2, 2, 0));
    body.extend(format!("\r\n--{boundary}--\r\n").into_bytes());
    let mut req = http::Request::builder()
        .method(Method::POST)
        .uri("/admin/api/media")
        .header("x-cms-request", "1")
        .header("content-type", format!("multipart/form-data; boundary={boundary}"));
    for (k, v) in who {
        req = req.header(*k, *v);
    }
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    let res = app
        .clone()
        .oneshot(req.body(axum::body::Body::from(body)).unwrap())
        .await
        .unwrap();
    let (status, headers) = (res.status(), res.headers().clone());
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    Res {
        status,
        headers,
        body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    }
}

#[tokio::test]
async fn personal_files_stay_with_their_uploader() {
    let f = fixture().await;
    let r = upload_personal(&f.app, &ANN).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    assert_eq!(r.body["personal"], true);
    let (file, url) = (id(&r.body), r.body["url"].as_str().unwrap().to_owned());
    let listed = |r: Res| r.body["items"].as_array().unwrap().len();
    let list = "/admin/api/media";
    assert_eq!(listed(send(&f.app, Method::GET, list, None, &ANN).await), 1);
    assert_eq!(
        listed(send(&f.app, Method::GET, "/admin/api/media?personal=false", None, &ANN).await),
        0
    );
    assert_eq!(listed(send(&f.app, Method::GET, list, None, &EVE).await), 0);
    let img = format!("/img?url={url}&w=64");
    let one = format!("{list}/{file}");
    for (method, uri) in [
        (Method::GET, url.clone()),
        (Method::GET, img),
        (Method::GET, one.clone()),
        (Method::GET, format!("{one}/usage")),
        (Method::DELETE, one.clone()),
    ] {
        let r = send(&f.app, method, &uri, None, &EVE).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{uri}");
    }
    assert_eq!(get_raw(&f.app, &url, &ANN).await.0, StatusCode::OK);

    // Fine in a note, refused in a shared page, and never public: even when its URL stands in
    // a published page.
    create(&f.app, NOTES, json!({ "title": "N", "cover": file }), &ANN).await;
    let body = json!({ "data": { "title": "P", "cover": file } });
    let r = send(&f.app, Method::POST, PAGES, Some(body), &ANN).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    let page = id(&create(
        &f.app,
        PAGES,
        json!({ "title": "P", "body": format!("![x]({url})") }),
        &EVE,
    )
    .await);
    let r = send(&f.app, Method::POST, &format!("{PAGES}/{page}/publish"), None, &EVE).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let anonymous = [("x-test-anonymous", "1")];
    assert_eq!(get_raw(&f.app, &url, &anonymous).await.0, StatusCode::NOT_FOUND);
    assert_eq!(
        get(&f.app, &format!("/api/v1/media/{file}")).await.status,
        StatusCode::NOT_FOUND
    );

    // A shared file used in a note: the use shows to the note's owner only, and does not keep
    // others from deleting the file.
    let shared = id(&upload(&f.app, "s.png", "image/png", &png(3, 3, 0), None, &EVE)
        .await
        .body);
    create(&f.app, NOTES, json!({ "title": "M", "cover": shared }), &ANN).await;
    let uri = format!("{list}/{shared}/usage");
    let r = send(&f.app, Method::GET, &uri, None, &ANN).await;
    assert_eq!(
        (&r.body["items"][0]["collection"], &r.body["items"][0]["title"]),
        (&json!("notes"), &json!("M"))
    );
    let r = send(&f.app, Method::GET, &uri, None, &EVE).await;
    assert_eq!(r.body["items"], json!([]));
    let r = send(&f.app, Method::DELETE, &format!("{list}/{shared}"), None, &EVE).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    // An API key belongs to nobody.
    let (_, key) = f.cms.create_api_key("k", vec!["write:*".into()]).await.unwrap();
    let auth = format!("Bearer {key}");
    let r = upload_personal(&f.app, &[("authorization", auth.as_str())]).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn deleting_a_user_asks_before_deleting_their_notes() {
    let f = fixture().await;
    // A user of the CMS's own role table.
    let zed = [("x-test-user", "zed"), ("x-test-role", "table")];
    send(&f.app, Method::GET, "/admin/api/me", None, &zed).await;
    let r = send(&f.app, Method::GET, "/admin/api/users", None, &EVE).await;
    let user = format!("/admin/api/users/{}", id(&r.body["items"][0]));
    send(&f.app, Method::PATCH, &user, Some(json!({ "role": "author" })), &EVE).await;
    let who: Who = zed;
    let note = create(&f.app, NOTES, json!({ "title": "Z", "body": "zebra" }), &who).await;
    let below = json!({ "data": { "title": "Below" }, "parent_id": note["id"] });
    send(&f.app, Method::POST, NOTES, Some(below), &zed).await;
    upload_personal(&f.app, &zed).await;
    create(&f.app, NOTES, json!({ "title": "Ann's" }), &ANN).await;

    let r = send(&f.app, Method::DELETE, &user, None, &EVE).await;
    assert_eq!(
        (r.status, &r.body["code"]),
        (StatusCode::CONFLICT, &json!("personal_entries")),
        "{}",
        r.body
    );
    let r = send(&f.app, Method::DELETE, &format!("{user}?force=true"), None, &EVE).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    assert_eq!(f.cms.store().count_space("zed").await.unwrap(), (0, 0));
    assert_eq!(f.cms.store().count_space("ann").await.unwrap(), (1, 0));
    let log = f.cms.store().events_after(0, 100).await.unwrap();
    assert!(
        log.iter()
            .filter(|e| e.collection == "notes~zed")
            .all(|e| e.path.is_none())
    );
}

#[tokio::test]
async fn recent_changes_show_you_your_own() {
    let f = fixture().await;
    create(&f.app, PAGES, json!({ "title": "Shared" }), &EVE).await;
    let note = id(&create(&f.app, NOTES, json!({ "title": "Diary" }), &ANN).await);
    let gone = id(&create(&f.app, NOTES, json!({ "title": "Burnt letter" }), &ANN).await);
    send(&f.app, Method::DELETE, &format!("{NOTES}/{gone}"), None, &ANN).await;
    let changes = "/admin/api/changes";

    let r = send(&f.app, Method::GET, changes, None, &ANN).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let seen: Vec<_> = r.body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            (
                c["op"].as_str().unwrap(),
                c["collection"].as_str().unwrap(),
                c["title"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        seen,
        [
            ("delete", "notes", "Burnt letter"),
            ("create", "notes", "Burnt letter"),
            ("create", "notes", "Diary"),
            ("create", "pages", "Shared"),
        ]
    );

    // Nobody else, whatever their role, and no key.
    let (_, key) = f.cms.create_api_key("k", vec!["read:drafts".into()]).await.unwrap();
    let auth = format!("Bearer {key}");
    let key = [("authorization", auth.as_str())];
    for who in [&BEN[..], &EVE[..], &key[..]] {
        let r = send(&f.app, Method::GET, changes, None, who).await;
        assert_eq!(r.body["items"].as_array().unwrap().len(), 1, "{}", r.body);
        let text = r.body.to_string();
        assert!(
            !text.contains("notes") && !text.contains(&note) && !text.contains("ann"),
            "{text}"
        );
    }
    let r = send(&f.app, Method::GET, "/admin/api/changes?collections=notes", None, &key).await;
    assert_eq!((r.status, &r.body["code"]), (StatusCode::FORBIDDEN, &json!("personal")));

    // Deleting what Ann owns takes the title of the deleted note with it.
    f.cms.delete_personal("ann").await.unwrap();
    let r = send(&f.app, Method::GET, "/admin/api/changes?collections=notes", None, &ANN).await;
    assert!(!r.body.to_string().contains("letter"), "{}", r.body);
}

const MY_PAGE: &str = "/admin/api/collections/notes/by-path";

/// The models with site URLs, as a site that shows both wikis sets them.
async fn site() -> Fixture {
    let with_urls = |name: &str, extra: &str, url: &str| {
        let yaml = format!("{PAGES_YAML}\n{extra}\nx-cms-url: {url}\nx-cms-missing-url: '#missing'\n");
        hazel_cms::Model::from_yaml(name, &yaml).unwrap()
    };
    let dir = tempfile::tempdir().unwrap();
    let models = vec![
        with_urls("pages", "", "/wiki/{path}"),
        with_urls("notes", "personal: true", "/my/{path}"),
        with_urls("journal", "personal: true", "/journal/{path}"),
    ];
    let cms = build(dir.path(), models).await;
    let app = cms.router();
    Fixture { cms, app, _dir: dir }
}

#[tokio::test]
async fn a_site_shows_you_your_own_page_by_path() {
    let f = site().await;
    let live = id(&create(&f.app, PAGES, json!({ "title": "Live" }), &EVE).await);
    send(&f.app, Method::POST, &format!("{PAGES}/{live}/publish"), None, &EVE).await;
    let draft = id(&create(&f.app, PAGES, json!({ "title": "Unannounced" }), &EVE).await);
    let eves = id(&create(&f.app, NOTES, json!({ "title": "Eve's own" }), &EVE).await);
    let trip = id(&create(&f.app, NOTES, json!({ "title": "Trip" }), &ANN).await);
    let day = id(&create(
        &f.app,
        "/admin/api/collections/journal/entries",
        json!({ "title": "Day" }),
        &ANN,
    )
    .await);
    let body = format!(
        "[up](entry:{trip}#top) [day](entry:{day}) [live](entry:{live}) [draft](entry:{draft}) [eve](entry:{eves})"
    );
    let new = json!({ "data": { "title": "Packing", "body": body }, "parent_id": trip });
    let r = send(&f.app, Method::POST, NOTES, Some(new), &ANN).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let packing = id(&r.body);

    let uri = format!("{MY_PAGE}?path=/trip/packing/&md=tree");
    // Only the editor shows her what she has not published.
    let r = send(&f.app, Method::GET, &uri, None, &ANN).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    for (base, page) in [
        (NOTES, &trip),
        (NOTES, &packing),
        ("/admin/api/collections/journal/entries", &day),
    ] {
        let r = send(&f.app, Method::POST, &format!("{base}/{page}/publish"), None, &ANN).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    }
    let r = send(&f.app, Method::GET, &uri, None, &ANN).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.headers["cache-control"], "private, no-store");
    let p = &r.body;
    assert_eq!(
        (&p["collection"], &p["path"]),
        (&json!("notes"), &json!("trip/packing"))
    );
    assert_eq!(
        p["breadcrumbs"],
        json!([{ "id": trip, "title": "Trip", "path": "trip" }])
    );
    // Her own pages and the shared ones as published, nothing of what she cannot see.
    assert_eq!(
        p["data"]["body"],
        "[up](/my/trip#top) [day](/journal/day) [live](/wiki/live) [draft](#missing) [eve](#missing)"
    );
    assert_eq!(
        p["links"][&trip],
        json!({ "url": "/my/trip", "title": "Trip", "exists": true })
    );
    for hidden in [&draft, &eves] {
        assert_eq!(
            p["links"][hidden],
            json!({ "url": "#missing", "title": null, "exists": false })
        );
    }
    let md = p["md"]["body"].to_string();
    assert!(md.contains("/my/trip#top") && !md.contains("entry:"), "{md}");

    let r = send(
        &f.app,
        Method::GET,
        &format!("{MY_PAGE}?path=trip/packing&links=raw"),
        None,
        &ANN,
    )
    .await;
    assert!(
        r.body["data"]["body"]
            .as_str()
            .unwrap()
            .contains(&format!("entry:{trip}"))
    );
    assert!(r.body.get("md").is_none());

    // The same path is somebody else's own page, or none.
    for (who, status) in [(&EVE, StatusCode::NOT_FOUND), (&BEN, StatusCode::NOT_FOUND)] {
        assert_eq!(send(&f.app, Method::GET, &uri, None, who).await.status, status);
    }
    let anonymous = [("x-test-anonymous", "1")];
    let r = send(&f.app, Method::GET, &uri, None, &anonymous).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    let (_, key) = f.cms.create_api_key("k", vec!["write:*".into()]).await.unwrap();
    let auth = format!("Bearer {key}");
    let r = send(&f.app, Method::GET, &uri, None, &[("authorization", auth.as_str())]).await;
    assert_eq!((r.status, &r.body["code"]), (StatusCode::FORBIDDEN, &json!("personal")));
    // Without a path there is nothing to find.
    assert_eq!(
        send(&f.app, Method::GET, MY_PAGE, None, &ANN).await.status,
        StatusCode::BAD_REQUEST
    );

    // Only what the spec says.
    let spec = get(&f.app, "/admin/api/openapi.json").await.body;
    let schema = json!({ "$ref": "#/components/schemas/NotesPage", "components": spec["components"] });
    let check = jsonschema::validator_for(&schema).unwrap();
    let errors: Vec<String> = check.iter_errors(p).map(|e| e.to_string()).collect();
    assert!(errors.is_empty(), "{errors:?}");
}

#[tokio::test]
async fn making_a_model_personal_hides_its_old_entries() {
    let dir = tempfile::tempdir().unwrap();
    let shared = || vec![hazel_cms::Model::from_yaml("notes", PAGES_YAML).unwrap()];
    let app = build(dir.path(), shared()).await.router();
    let old = id(&create(&app, NOTES, json!({ "title": "Old" }), &EVE).await);
    send(&app, Method::POST, &format!("{NOTES}/{old}/publish"), None, &EVE).await;
    let cms = build(dir.path(), models()).await;
    let app = cms.router();
    let r = send(&app, Method::GET, NOTES, None, &EVE).await;
    assert_eq!(r.body["items"], json!([]));
    assert_eq!(get(&app, "/api/v1/notes").await.status, StatusCode::NOT_FOUND);
    create(&app, NOTES, json!({ "title": "New" }), &EVE).await;
    // And back: the shared entry is there again, the personal one is not.
    let app = build(dir.path(), shared()).await.router();
    let r = send(&app, Method::GET, NOTES, None, &EVE).await;
    let items = r.body["items"].as_array().unwrap();
    assert_eq!((items.len(), &items[0]["data"]["title"]), (1, &json!("Old")));
}

/// The model the example site's `/my` pages are written for.
#[test]
fn the_example_sites_model_is_a_personal_tree() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/site/models/notes.yaml");
    let m = hazel_cms::Model::from_yaml("notes", &std::fs::read_to_string(path).unwrap()).unwrap();
    assert!(m.personal && m.is_tree() && !m.public);
    assert_eq!(m.entry_url("1", Some("b"), Some("a/b"), "").as_deref(), Some("/my/a/b"));
}

#[test]
fn model_rules() {
    let err = |yaml: String| {
        hazel_cms::Model::from_yaml("x", &yaml)
            .expect_err("refused")
            .to_string()
    };
    assert!(err(format!("{PAGES_YAML}\npersonal: true\npublic: true\n")).contains("never public"));
    assert!(
        err("kind: singleton\npersonal: true\nfields: { a: { type: string } }".into()).contains("cannot be personal")
    );
    // A shared model cannot relate to a personal one; the other way round is fine.
    let model = |name: &str, target: &str, personal: bool| {
        hazel_cms::Model::from_yaml(
            name,
            &format!(
                "personal: {personal}\ntitle_field: t\nfields: {{ t: {{ type: string }}, r: {{ type: string, x-cms-relation: {target} }} }}"
            ),
        )
        .unwrap()
    };
    let set = |a, b| hazel_cms_core::Models::new(vec![a, b]);
    assert!(set(model("a", "b", false), model("b", "b", true)).is_err());
    assert!(set(model("a", "b", true), model("b", "b", false)).is_ok());
}
