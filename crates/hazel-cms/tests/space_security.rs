//! Attempts to reach a shared space from outside of it, or after leaving it: with ids that leaked,
//! as a member the CMS limits to other collections, and with requests that were already under way.
//! Which role may call which route is in `space_permissions.rs`.

mod common;

use std::time::Duration;

use axum::Router;
use axum::body::Body;
use common::*;
use hazel_cms::{Role, SpaceRole};
use http::{Method, StatusCode};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tower::ServiceExt;

const FIELDS: &str = "
kind: tree
title_field: title
slug_field: slug
fields:
  title: { type: string, required: true }
  slug: { type: string }
  cover: { type: string, x-cms-media: 'image/*' }
  body: { type: string, x-cms-widget: markdown, x-cms-search: true }
";

/// In the pages and files of the space under attack, and nowhere else.
const SECRET: &str = "SECRETWORD";

type Who<'a> = [(&'a str, &'a str); 2];
const ANN: Who = [("x-test-user", "ann"), ("x-test-role", "viewer")];
const BEN: Who = [("x-test-user", "ben"), ("x-test-role", "author")];
/// Never in Ann's space.
const MAL: Who = [("x-test-user", "mal"), ("x-test-role", "editor")];
const EVE: Who = [("x-test-user", "eve"), ("x-test-role", "admin")];

struct Fixture {
    cms: hazel_cms::Cms,
    app: Router,
    /// Ann's.
    space: String,
    dir: tempfile::TempDir,
}

async fn fixture() -> Fixture {
    fixture_of(|b| b).await
}

async fn fixture_of(more: impl FnOnce(hazel_cms::CmsBuilder) -> hazel_cms::CmsBuilder) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let model = |name: &str, extra: &str| hazel_cms::Model::from_yaml(name, &format!("{FIELDS}\n{extra}\n")).unwrap();
    let builder = hazel_cms::Cms::builder()
        .models(vec![
            model("pages", "x-cms-url: '/p/{path}'"),
            model("notes", "personal: true"),
            model("wiki", "spaces: true\nx-cms-url: '/w/{space}/{path}'"),
        ])
        .database(hazel_cms::Database::path(dir.path().join("cms.db")))
        .media(hazel_cms::Media::fs(dir.path().join("media")))
        .identity(TestIdentity)
        .space_creators(Role::Viewer);
    let cms = more(builder).build().await.unwrap();
    let app = cms.router();
    let space = cms.create_space("Team", "ann", None).await.unwrap().id;
    Fixture { cms, app, space, dir }
}

impl Fixture {
    async fn join(&self, user: &str, role: SpaceRole) {
        self.cms
            .add_space_member(&self.space, user, None, role, "ann")
            .await
            .unwrap();
    }

    async fn leave(&self, user: &str) {
        self.cms.remove_space_member(&self.space, user, "ann").await.unwrap();
    }

    async fn status(&self, method: Method, uri: &str, who: &Who<'_>) -> u16 {
        send(&self.app, method, uri, None, who).await.status.as_u16()
    }

    async fn page(&self, base: &str, data: Value, who: &Who<'_>) -> String {
        let uri = format!("{base}/entries");
        let r = send(&self.app, Method::POST, &uri, Some(json!({ "data": data })), who).await;
        assert_eq!(r.status, StatusCode::CREATED, "{base}: {}", r.body);
        id(&r.body)
    }

    async fn file(&self, name: &str, who: &Who<'_>) -> String {
        let uri = format!("/admin/api/media?space={}", self.space);
        let r = upload_to(&self.app, &uri, name, &png(1, 1, 0), who).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
        id(&r.body)
    }

    fn blobs(&self) -> usize {
        fn count(dir: &std::path::Path) -> usize {
            let Ok(entries) = std::fs::read_dir(dir) else { return 0 };
            entries
                .map(|e| e.unwrap().path())
                .map(|p| if p.is_dir() { count(&p) } else { 1 })
                .sum()
        }
        count(&self.dir.path().join("media"))
    }
}

fn id(v: &Value) -> String {
    v["id"].as_str().unwrap().to_owned()
}

fn wiki(space: &str) -> String {
    format!("/admin/api/spaces/{space}/collections/wiki")
}

/// Mal knows the ids of a page, its child and a file of Ann's space, and uses them in a space of her
/// own, in her personal one, in the shared collections and in Ann's space.
#[tokio::test]
async fn ids_from_another_space_open_nothing() {
    let f = fixture().await;
    let theirs = wiki(&f.space);
    let own_space = f.cms.create_space("Mine", "mal", None).await.unwrap().id;
    let file = f.file(&format!("{SECRET}.png"), &ANN).await;
    let page = f
        .page(
            &theirs,
            json!({ "title": SECRET, "slug": "hidden", "body": SECRET, "cover": file }),
            &ANN,
        )
        .await;
    let child = json!({ "data": { "title": format!("{SECRET} child") }, "parent_id": page });
    let child = send(&f.app, Method::POST, &format!("{theirs}/entries"), Some(child), &ANN).await;
    let child = id(&child.body);
    let own_page = f.page(&wiki(&own_space), json!({ "title": "Mine" }), &MAL).await;

    let hers = [
        wiki(&own_space),
        wiki("home"),
        "/admin/api/collections/wiki".into(),
        "/admin/api/collections/pages".into(),
        "/admin/api/collections/notes".into(),
    ];
    let mut save = MAL.to_vec();
    save.push(("if-match", "1"));

    for base in hers.iter().chain([&theirs]) {
        for x in [&page, &child] {
            let e = format!("{base}/entries/{x}");
            for (method, uri, body) in [
                (Method::GET, e.clone(), None),
                (Method::GET, format!("{e}/backlinks"), None),
                (Method::GET, format!("{e}/revisions"), None),
                (Method::GET, format!("{e}/revisions/1"), None),
                (Method::POST, format!("{e}/revisions/1/restore"), None),
                (Method::PATCH, e.clone(), Some(json!({ "data": { "title": "x" } }))),
                (Method::POST, format!("{e}/move"), Some(json!({ "parent_id": null }))),
                (Method::POST, format!("{e}/publish"), None),
                (Method::POST, format!("{e}/unpublish"), None),
                (Method::POST, format!("{e}/preview"), None),
                (
                    Method::PUT,
                    format!("{e}/schedule"),
                    Some(json!({ "publish_at": "2999-01-01T00:00:00Z" })),
                ),
                (Method::GET, format!("{base}/tree?root={x}"), None),
                (Method::GET, format!("{base}/by-path?path=hidden"), None),
                (
                    Method::POST,
                    format!("{base}/entries"),
                    Some(json!({ "data": { "title": "n" }, "parent_id": x })),
                ),
                (
                    Method::POST,
                    format!("{base}/entries"),
                    Some(json!({ "data": { "title": "n", "cover": file } })),
                ),
                (Method::DELETE, format!("{e}?force=true"), None),
            ] {
                let r = send(&f.app, method.clone(), &uri, body, &save).await;
                assert!(r.status.is_client_error(), "{method} {uri}: {} {}", r.status, r.body);
                assert!(!r.body.to_string().contains(SECRET), "{method} {uri}: {}", r.body);
            }
        }
    }

    // Her own page, moved below Ann's, or with Ann's file.
    let e = format!("{}/entries/{own_page}", wiki(&own_space));
    for (method, uri, body) in [
        (Method::POST, format!("{e}/move"), json!({ "parent_id": page })),
        (
            Method::POST,
            format!("{e}/move"),
            json!({ "parent_id": null, "after": page }),
        ),
        (Method::PATCH, e.clone(), json!({ "data": { "cover": file } })),
    ] {
        let r = send(&f.app, method, &uri, Some(body.clone()), &save).await;
        assert!(r.status.is_client_error(), "{body}: {} {}", r.status, r.body);
    }

    // Pages that link to Ann's, rendered with what is known of their links. The published ones would
    // open a file of the shared library to everyone.
    for (n, base) in hers.iter().enumerate() {
        for (i, body) in [
            format!("[x](entry:{page}) [y](entry:{child})"),
            "[[hidden]]".into(),
            format!("![x](/media/{file}/a.png)"),
        ]
        .iter()
        .enumerate()
        {
            let slug = format!("t{n}-{i}");
            let own = f
                .page(base, json!({ "title": slug, "slug": slug, "body": body }), &MAL)
                .await;
            let uri = format!("{base}/entries/{own}/publish");
            let r = send(&f.app, Method::POST, &uri, None, &save).await;
            assert_eq!(r.status, StatusCode::OK, "{uri}: {}", r.body);
            let r = send(
                &f.app,
                Method::GET,
                &format!("{base}/by-path?path={slug}&md=tree"),
                None,
                &MAL,
            )
            .await;
            assert_eq!(r.status, StatusCode::OK, "{base}: {}", r.body);
            assert!(!r.body.to_string().contains(SECRET), "{base}: {}", r.body);
        }
    }

    let anonymous = [("x-test-anonymous", "1"); 2];
    for uri in [
        format!("/media/{file}"),
        format!("/media/{file}/a.png"),
        format!("/img?url=/media/{file}/a.png&w=100"),
        format!("/api/v1/media/{file}"),
    ] {
        for who in [&MAL, &EVE, &anonymous] {
            assert_eq!(f.status(Method::GET, &uri, who).await, 404, "{uri} {who:?}");
        }
    }
    for uri in [
        format!("/admin/api/media/{file}"),
        format!("/admin/api/media/{file}/usage"),
    ] {
        for who in [&MAL, &EVE] {
            assert_eq!(f.status(Method::GET, &uri, who).await, 404, "{uri} {who:?}");
        }
    }

    // Lists, for her and for an admin.
    let everywhere = [
        "/admin/api/changes",
        "/admin/api/media",
        "/admin/api/search?q=SECRETWORD",
        "/api/v1/search?q=SECRETWORD",
        "/admin/api/collections/wiki/entries?limit=100",
        "/admin/api/collections/wiki/tree",
        "/admin/api/collections/pages/entries?limit=100",
    ];
    let own = [
        format!("/admin/api/changes?space={own_space}"),
        format!("/admin/api/media?space={own_space}&shared=true"),
        format!("/admin/api/search?q={SECRET}&space={own_space}"),
        format!("{}/entries?limit=100", wiki(&own_space)),
        format!("{}/tree", wiki(&own_space)),
    ];
    let calls = everywhere
        .iter()
        .flat_map(|u| [(*u, &MAL), (*u, &EVE)])
        .chain(own.iter().map(|u| (u.as_str(), &MAL)));
    for (uri, who) in calls {
        let r = send(&f.app, Method::GET, uri, None, who).await;
        assert_eq!(r.status, StatusCode::OK, "{uri}: {}", r.body);
        assert!(!r.body.to_string().contains(SECRET), "{uri} {who:?}: {}", r.body);
    }
}

#[tokio::test]
async fn someone_who_was_removed_is_shut_out_at_once() {
    let f = fixture().await;
    f.join("ben", SpaceRole::Editor).await;
    let s = &f.space;
    let file = f.file("a.png", &BEN).await;
    let page = f
        .page(&wiki(s), json!({ "title": "By Ben", "cover": file }), &BEN)
        .await;
    let uris = [
        format!("/admin/api/spaces/{s}"),
        format!("/admin/api/spaces/{s}/members"),
        format!("{}/entries/{page}", wiki(s)),
        format!("{}/entries/{page}/revisions/1", wiki(s)),
        format!("/media/{file}"),
        format!("/admin/api/media/{file}"),
        format!("/admin/api/events?space={s}"),
        format!("/admin/api/changes?space={s}"),
        format!("/admin/api/search?q=ben&space={s}"),
    ];
    for uri in &uris {
        assert_eq!(f.status(Method::GET, uri, &BEN).await, 200, "{uri}");
    }
    f.leave("ben").await;
    for uri in &uris {
        assert_eq!(f.status(Method::GET, uri, &BEN).await, 404, "{uri}");
    }
    let uri = format!("/admin/api/media/{file}");
    assert_eq!(f.status(Method::DELETE, &uri, &BEN).await, 404);
}

/// The CMS limits this owner of the space to a collection that spaces do not have.
#[tokio::test]
async fn a_collection_limit_covers_the_files_of_a_space() {
    let f = fixture().await;
    let list = format!("/admin/api/media?space={}", f.space);
    let file = f.file("a.png", &ANN).await;
    let one = format!("/admin/api/media/{file}");
    let by_url = [
        format!("/media/{file}"),
        format!("/img?url=/media/{file}/a.png&w=100"),
        one.clone(),
        format!("{one}/usage"),
    ];
    for (user, collections) in [("pam", &["pages"]), ("ned", &["notes"])] {
        let who = limited(&f.app, user, "editor", collections).await;
        f.join(user, SpaceRole::Owner).await;
        assert_eq!(f.status(Method::GET, &list, &who).await, 403);
        assert_eq!(upload_to(&f.app, &list, "b.png", &png(1, 1, 1), &who).await.status, 403);
        for uri in &by_url {
            assert_eq!(f.status(Method::GET, uri, &who).await, 404, "{uri}");
        }
        let alt = Some(json!({ "alt": "x" }));
        assert_eq!(send(&f.app, Method::PATCH, &one, alt, &who).await.status, 404);
        assert_eq!(f.status(Method::DELETE, &one, &who).await, 404);
        // Their own files are theirs whatever the limit is.
        let home = "/admin/api/media?space=home";
        assert_eq!(upload_to(&f.app, home, "c.png", &png(1, 1, 2), &who).await.status, 201);
        assert_eq!(f.status(Method::GET, home, &who).await, 200);
    }
    let wil = limited(&f.app, "wil", "viewer", &["wiki"]).await;
    f.join("wil", SpaceRole::Editor).await;
    for uri in [&list, &one, &by_url[0]] {
        assert_eq!(f.status(Method::GET, uri, &wil).await, 200, "{uri}");
    }
    assert_eq!(f.status(Method::DELETE, &one, &wil).await, 204);
}

/// Whoever has left a space cannot go on with a file they were sending into it.
#[tokio::test]
async fn an_upload_in_parts_ends_with_the_membership() {
    let f = fixture_of(|b| b.media_types(["application/octet-stream"])).await;
    let uploads = "/admin/api/media/uploads";
    let start = json!({ "filename": "a.bin", "size": 1 });
    let at = format!("{uploads}?space={}", f.space);
    let begin = |who: &'static Who<'static>| send(&f.app, Method::POST, &at, Some(start.clone()), who);
    assert_eq!(begin(&BEN).await.status, StatusCode::NOT_FOUND);
    f.join("ben", SpaceRole::Viewer).await;
    assert_eq!(begin(&BEN).await.status, StatusCode::FORBIDDEN);
    f.leave("ben").await;
    f.join("ben", SpaceRole::Editor).await;
    let r = begin(&BEN).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let id = id(&r.body);
    let (one, finish) = (
        format!("{uploads}/{id}?space={}", f.space),
        format!("{uploads}/{id}/finish?space={}", f.space),
    );
    let part = || async {
        let req = http::Request::patch(&one)
            .header("x-cms-request", "1")
            .header("upload-offset", 0)
            .header(BEN[0].0, BEN[0].1)
            .header(BEN[1].0, BEN[1].1);
        let req = req.body(Body::from("x")).unwrap();
        f.app.clone().oneshot(req).await.unwrap().status()
    };
    assert_eq!(
        f.status(Method::GET, &one, &ANN).await,
        404,
        "the owner did not begin it"
    );
    assert_eq!(part().await, StatusCode::OK);
    f.leave("ben").await;
    assert_eq!(part().await, StatusCode::NOT_FOUND);
    assert_eq!(f.status(Method::GET, &one, &BEN).await, 404);
    assert_eq!(f.status(Method::POST, &finish, &BEN).await, 404);
    // Without the space it is nobody's, either.
    let bare = format!("{uploads}/{id}/finish");
    assert_eq!(f.status(Method::POST, &bare, &BEN).await, 404);
    assert_eq!(f.blobs(), 0);
}

/// Admins see the owners of a space and nobody else of it, so the audit log names only them.
#[tokio::test]
async fn the_audit_log_names_only_owners() {
    let f = fixture().await;
    let s = &f.space;
    f.join("ben", SpaceRole::Viewer).await;
    f.cms.set_space_role(s, "ben", SpaceRole::Editor, "ann").await.unwrap();
    f.leave("ben").await;
    let log = |f: &Fixture| {
        let app = f.app.clone();
        async move {
            let r = send(&app, Method::GET, "/admin/api/audit?limit=100", None, &EVE).await;
            assert_eq!(r.status, StatusCode::OK);
            r.body
        }
    };
    let quiet = log(&f).await;
    assert!(!quiet.to_string().contains("ben"), "{quiet}");

    f.join("cat", SpaceRole::Editor).await;
    f.cms.set_space_role(s, "cat", SpaceRole::Owner, "ann").await.unwrap();
    f.cms.set_space_role(s, "cat", SpaceRole::Owner, "ann").await.unwrap();
    f.cms.set_space_role(s, "cat", SpaceRole::Viewer, "ann").await.unwrap();
    f.leave("cat").await;
    f.join("dan", SpaceRole::Owner).await;
    f.leave("dan").await;
    let seen = log(&f).await;
    let mut owners: Vec<(&str, &str)> = seen["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|a| a["action"] != "space.create")
        .map(|a| (a["action"].as_str().unwrap(), a["detail"]["user"].as_str().unwrap()))
        .collect();
    owners.reverse();
    assert_eq!(
        owners,
        [
            ("space.owner.add", "cat"),
            ("space.owner.remove", "cat"),
            ("space.owner.add", "dan"),
            ("space.owner.remove", "dan"),
        ]
    );
}

/// A request whose body arrives in two parts, with `between` happening before the second.
async fn slowly<F: Future<Output = ()>>(
    f: &Fixture,
    uri: &str,
    content_type: &str,
    [first, second]: [Vec<u8>; 2],
    between: F,
) -> StatusCode {
    let (tx, rx) = mpsc::channel::<Result<Vec<u8>, std::io::Error>>(1);
    let body = futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|part| (part, rx)) });
    let [user, role] = BEN;
    let req = http::Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header("x-cms-request", "1")
        .header(user.0, user.1)
        .header(role.0, role.1)
        .header("content-type", content_type)
        .body(Body::from_stream(body))
        .unwrap();
    let answer = tokio::spawn(f.app.clone().oneshot(req));
    tx.send(Ok(first)).await.unwrap();
    // The one place in the channel is free again once the first part was read, which is after the
    // permission check.
    let place = tokio::time::timeout(Duration::from_secs(10), tx.reserve()).await;
    let place = place.expect("the body is read").unwrap();
    between.await;
    place.send(Ok(second));
    drop(tx);
    answer.await.unwrap().unwrap().status()
}

/// What Ben was sending when he was removed, or when the space was deleted, is not kept.
#[tokio::test]
async fn nothing_is_stored_after_the_sender_has_left() {
    let mut form = b"--B\r\nContent-Disposition: form-data; name=\"file\"; filename=\"late.png\"\r\n\r\n".to_vec();
    let upload = [
        std::mem::take(&mut form),
        [&png(1, 1, 0)[..], b"\r\n--B--\r\n"].concat(),
    ];
    let entry = [b"{\"data\":".to_vec(), b"{\"title\":\"Late\"}}".to_vec()];
    for deleted in [None, Some(false), Some(true)] {
        for what in ["file", "page", "page by query"] {
            let f = fixture().await;
            f.join("ben", SpaceRole::Editor).await;
            let s = &f.space;
            let scope = f.cms.store().get_space(s).await.unwrap().unwrap().scope;
            let (uri, content_type, body) = match what {
                "file" => (
                    format!("/admin/api/media?space={s}"),
                    "multipart/form-data; boundary=B",
                    &upload,
                ),
                "page" => (format!("{}/entries", wiki(s)), "application/json", &entry),
                _ => (
                    format!("/admin/api/collections/wiki/entries?space={s}"),
                    "application/json",
                    &entry,
                ),
            };
            let status = slowly(&f, &uri, content_type, body.clone(), async {
                match deleted {
                    None => {}
                    Some(false) => f.leave("ben").await,
                    Some(true) => drop(f.cms.delete_space(s, "ann").await.unwrap()),
                }
            })
            .await;
            let (entries, media) = f.cms.store().count_space(&scope).await.unwrap();
            let kept = (status.as_u16(), entries + media, f.blobs());
            let expected = match (deleted, what) {
                (None, "file") => (201, 1, 1),
                (None, _) => (201, 1, 0),
                _ => (404, 0, 0),
            };
            assert_eq!(kept, expected, "{what}, space deleted: {deleted:?}");
        }
    }
}

/// The last look, in the same transaction that stores it: the space may go right after the caller was
/// let in.
#[tokio::test]
async fn the_store_puts_nothing_into_a_deleted_space() {
    let f = fixture().await;
    let store = f.cms.store();
    let file = f.file("a.png", &ANN).await;
    let mut media = store.get_media(&file).await.unwrap().unwrap();
    f.cms.delete_space(&f.space, "ann").await.unwrap();
    let scope = media.space.clone().unwrap();
    assert!(matches!(
        store.create_media(media.clone()).await,
        Err(hazel_cms_store::StoreError::NotFound)
    ));
    assert_eq!(store.count_space(&scope).await.unwrap(), (0, 0));
    // A personal space has no row of its own.
    media.space = Some("ann".into());
    store.create_media(media).await.unwrap();
}
