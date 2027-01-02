//! The permission matrix of shared spaces: every route of a space, called by everyone who could
//! try. A new route must be added here; the last test fails otherwise.

mod common;

use std::collections::BTreeSet;

use axum::Router;
use common::*;
use http::{Method, StatusCode};
use serde_json::{Value, json};

/// The roles in the space belong to people with the lowest role in the CMS, and the admin of the
/// CMS is not in the space: what one may do comes from the space alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Who {
    Anonymous,
    /// Signed in and a member, but without a role in the CMS.
    NoRole,
    Owner,
    Editor,
    Viewer,
    /// An editor of the CMS.
    NonMember,
    Admin,
    Key,
    /// A key for drafts that acts for an editor of the space.
    EditorsKey,
}

use Who::*;

const EVERYONE: &[Who] = &[
    Anonymous, NoRole, Owner, Editor, Viewer, NonMember, Admin, Key, EditorsKey,
];

const WIKI: &str = "
kind: tree
spaces: true
localized: true
title_field: title
slug_field: slug
x-cms-share-url: /s/{id}
fields:
  title: { type: string, required: true }
  slug: { type: string }
  body: { type: string, x-cms-widget: markdown }
";

struct Fixture {
    app: Router,
    space: String,
    page: String,
    media: String,
    trashed: String,
    comment: String,
    key: String,
    editors_key: String,
    _dir: tempfile::TempDir,
}

fn headers(who: Who, key: &str, editors_key: &str) -> Vec<(&'static str, String)> {
    let person = |user: &str, role: &str| vec![("x-test-user", user.to_owned()), ("x-test-role", role.to_owned())];
    match who {
        Anonymous => vec![("x-test-anonymous", "1".into())],
        NoRole => person("nobody", "table"),
        Owner => person("owner", "viewer"),
        Editor => person("editor", "viewer"),
        Viewer => person("viewer", "viewer"),
        NonMember => person("other", "editor"),
        Admin => person("admin", "admin"),
        Key => vec![("authorization", format!("Bearer {key}"))],
        EditorsKey => vec![("authorization", format!("Bearer {editors_key}"))],
    }
}

async fn call(f: &Fixture, who: Who, method: Method, uri: &str, body: Option<Value>) -> Res {
    let h = headers(who, &f.key, &f.editors_key);
    let mut h: Vec<(&str, &str)> = h.iter().map(|(k, v)| (*k, v.as_str())).collect();
    if method == Method::PATCH || uri.contains("/restore") || uri.contains("/publish") {
        h.push(("if-match", "1"));
    }
    send(&f.app, method, uri, body, &h).await
}

async fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let cms = hazel_cms::Cms::builder()
        .models(vec![hazel_cms::Model::from_yaml("wiki", WIKI).unwrap()])
        .locales(["en", "de"])
        .database(hazel_cms::Database::path(dir.path().join("cms.db")))
        .media(hazel_cms::Media::fs(dir.path().join("media")))
        .identity(TestIdentity)
        .build()
        .await
        .unwrap();
    let app = cms.router();
    let space = cms.create_space("Team", "owner", None).await.unwrap().id;
    for (user, role) in [
        ("editor", hazel_cms::SpaceRole::Editor),
        ("viewer", hazel_cms::SpaceRole::Viewer),
        ("nobody", hazel_cms::SpaceRole::Owner),
        ("principal", hazel_cms::SpaceRole::Editor),
    ] {
        cms.add_space_member(&space, user, None, role, "test").await.unwrap();
    }
    let (_, key) = cms
        .create_api_key("k", vec!["read:drafts".into(), "write:*".into()])
        .await
        .unwrap();
    // Someone with a row in the role table, which is what a key can act for.
    let who = limited(&app, "principal", "viewer", &["wiki"]).await;
    send(&app, Method::GET, "/admin/api/me", None, &who).await;
    let users = get(&app, "/admin/api/users").await.body;
    let row = users["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["subject"] == "principal");
    let row = row.unwrap()["id"].as_str().unwrap();
    let (_, editors_key) = cms
        .create_personal_api_key(row, "agent", vec!["draft:*".into()])
        .await
        .unwrap();
    let owner = [("x-test-user", "owner"), ("x-test-role", "viewer")];
    let media = upload_to(
        &app,
        &format!("/admin/api/media?space={space}"),
        "a.png",
        &png(1, 1, 0),
        &owner,
    )
    .await;
    assert_eq!(media.status, StatusCode::CREATED, "{}", media.body);
    // Published, and with the file: who only reads finds nothing else.
    let entries = format!("/admin/api/spaces/{space}/collections/wiki/entries");
    let data = json!({ "data": { "title": "Plan", "body": format!("![dot](/media/{}/a.png)", media.body["id"].as_str().unwrap()) } });
    let page = send(&app, Method::POST, &entries, Some(data), &owner).await;
    assert_eq!(page.status, StatusCode::CREATED, "{}", page.body);
    let publish = format!("{entries}/{}/publish", page.body["id"].as_str().unwrap());
    let r = send(
        &app,
        Method::POST,
        &publish,
        None,
        &[owner[0], owner[1], ("if-match", "1")],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let id = |r: &Res| r.body["id"].as_str().unwrap().to_owned();
    let old = send(
        &app,
        Method::POST,
        &entries,
        Some(json!({ "data": { "title": "Old" } })),
        &owner,
    )
    .await;
    let r = send(&app, Method::DELETE, &format!("{entries}/{}", id(&old)), None, &owner).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    let trash = format!("/admin/api/spaces/{space}/collections/wiki/trash");
    let trash = send(&app, Method::GET, &trash, None, &owner).await.body;
    let comments = format!("{entries}/{}/comments", id(&page));
    let body = json!({ "body": "When?", "field": "body", "passage": { "quote": "dot" }, "suggestion": "Dot" });
    let comment = send(&app, Method::POST, &comments, Some(body), &owner).await;
    assert_eq!(comment.status, StatusCode::CREATED, "{}", comment.body);
    Fixture {
        page: id(&page),
        comment: id(&comment),
        media: id(&media),
        trashed: trash["items"][0]["id"].as_str().unwrap().to_owned(),
        app,
        space,
        key,
        editors_key,
        _dir: dir,
    }
}

struct Case {
    method: Method,
    path: String,
    body: Option<Value>,
    allowed: &'static [Who],
}

fn cases() -> Vec<Case> {
    let c = |method: Method, path: &'static str, body: Option<Value>, allowed: &'static [Who]| Case {
        method,
        path: path.to_owned(),
        body,
        allowed,
    };
    const READ: &[Who] = &[Owner, Editor, Viewer, EditorsKey];
    const WRITE: &[Who] = &[Owner, Editor];
    // What an agent does, too: it saves drafts and adds files.
    const DRAFT: &[Who] = &[Owner, Editor, EditorsKey];
    const OWN: &[Who] = &[Owner];
    let title = || Some(json!({ "data": { "title": "New" } }));
    vec![
        c(
            Method::GET,
            "/admin/api/spaces/{space}",
            None,
            &[Owner, Editor, Viewer, Admin],
        ),
        c(
            Method::PATCH,
            "/admin/api/spaces/{space}",
            Some(json!({ "name": "Crew" })),
            OWN,
        ),
        c(Method::DELETE, "/admin/api/spaces/{space}", None, &[Owner, Admin]),
        c(
            Method::GET,
            "/admin/api/spaces/{space}/members",
            None,
            &[Owner, Editor, Viewer, Admin],
        ),
        c(
            Method::POST,
            "/admin/api/spaces/{space}/members",
            Some(json!({ "email": "new@example.org", "role": "viewer" })),
            OWN,
        ),
        c(
            Method::POST,
            "/admin/api/spaces/{space}/members",
            Some(json!({ "email": "new@example.org", "role": "owner" })),
            &[Owner, Admin],
        ),
        c(
            Method::PATCH,
            "/admin/api/spaces/{space}/members/viewer",
            Some(json!({ "role": "editor" })),
            OWN,
        ),
        // The viewer may leave.
        c(
            Method::DELETE,
            "/admin/api/spaces/{space}/members/viewer",
            None,
            &[Owner, Viewer],
        ),
        c(
            Method::DELETE,
            "/admin/api/spaces/{space}/members/editor",
            None,
            &[Owner, Editor],
        ),
        c(
            Method::GET,
            "/admin/api/spaces/{space}/collections/wiki/entries",
            None,
            READ,
        ),
        c(
            Method::POST,
            "/admin/api/spaces/{space}/collections/wiki/entries",
            title(),
            DRAFT,
        ),
        c(
            Method::GET,
            "/admin/api/spaces/{space}/collections/wiki/tree",
            None,
            READ,
        ),
        c(
            Method::GET,
            "/admin/api/spaces/{space}/collections/wiki/by-path?path=plan",
            None,
            READ,
        ),
        c(
            Method::GET,
            "/admin/api/spaces/{space}/collections/wiki/entries/{page}",
            None,
            READ,
        ),
        c(
            Method::PATCH,
            "/admin/api/spaces/{space}/collections/wiki/entries/{page}",
            title(),
            DRAFT,
        ),
        c(
            Method::DELETE,
            "/admin/api/spaces/{space}/collections/wiki/entries/{page}",
            None,
            WRITE,
        ),
        // What was deleted is for those who may delete.
        c(
            Method::GET,
            "/admin/api/spaces/{space}/collections/wiki/trash",
            None,
            WRITE,
        ),
        c(
            Method::POST,
            "/admin/api/spaces/{space}/collections/wiki/trash/{trashed}/restore",
            None,
            WRITE,
        ),
        c(
            Method::DELETE,
            "/admin/api/spaces/{space}/collections/wiki/trash/{trashed}",
            None,
            WRITE,
        ),
        c(
            Method::GET,
            "/admin/api/spaces/{space}/collections/wiki/entries/{page}/backlinks",
            None,
            READ,
        ),
        c(
            Method::POST,
            "/admin/api/spaces/{space}/collections/wiki/entries/{page}/move",
            Some(json!({ "parent_id": null })),
            WRITE,
        ),
        c(
            Method::POST,
            "/admin/api/spaces/{space}/collections/wiki/entries/{page}/translations",
            Some(json!({ "locale": "de" })),
            DRAFT,
        ),
        c(
            Method::GET,
            "/admin/api/spaces/{space}/collections/wiki/entries/{page}/revisions",
            None,
            READ,
        ),
        c(
            Method::GET,
            "/admin/api/spaces/{space}/collections/wiki/entries/{page}/revisions/1",
            None,
            READ,
        ),
        c(
            Method::POST,
            "/admin/api/spaces/{space}/collections/wiki/entries/{page}/revisions/1/restore",
            None,
            DRAFT,
        ),
        c(
            Method::GET,
            "/admin/api/spaces/{space}/collections/wiki/entries/{page}/comments",
            None,
            READ,
        ),
        // Every member has a say.
        c(
            Method::GET,
            "/admin/api/spaces/{space}/collections/wiki/entries/{page}/mentionable",
            None,
            READ,
        ),
        c(
            Method::POST,
            "/admin/api/spaces/{space}/collections/wiki/entries/{page}/review",
            Some(json!({ "comments": [{ "body": "On Monday" }] })),
            READ,
        ),
        c(
            Method::POST,
            "/admin/api/spaces/{space}/collections/wiki/entries/{page}/comments",
            Some(json!({ "body": "On Monday" })),
            READ,
        ),
        c(
            Method::PATCH,
            "/admin/api/spaces/{space}/collections/wiki/entries/{page}/comments/{comment}",
            Some(json!({ "resolved": true })),
            &[Owner, Editor],
        ),
        c(
            Method::DELETE,
            "/admin/api/spaces/{space}/collections/wiki/entries/{page}/comments/{comment}",
            None,
            &[Owner, Editor],
        ),
        c(
            Method::POST,
            "/admin/api/spaces/{space}/collections/wiki/entries/{page}/comments/{comment}/apply",
            None,
            DRAFT,
        ),
        // Nobody who may not edit gets as far as being told that this is a WebSocket.
        c(
            Method::GET,
            "/admin/api/spaces/{space}/collections/wiki/entries/{page}/live",
            None,
            WRITE,
        ),
        c(
            Method::POST,
            "/admin/api/spaces/{space}/collections/wiki/entries/{page}/live",
            Some(json!({})),
            WRITE,
        ),
        c(
            Method::DELETE,
            "/admin/api/spaces/{space}/collections/wiki/entries/{page}/live",
            None,
            WRITE,
        ),
        // Whoever may edit a page may publish it, and decide who can read it.
        c(
            Method::POST,
            "/admin/api/spaces/{space}/collections/wiki/entries/{page}/publish",
            None,
            WRITE,
        ),
        c(
            Method::POST,
            "/admin/api/spaces/{space}/collections/wiki/entries/{page}/unpublish",
            None,
            WRITE,
        ),
        c(
            Method::POST,
            "/admin/api/spaces/{space}/collections/wiki/entries/{page}/share",
            None,
            WRITE,
        ),
        c(
            Method::POST,
            "/admin/api/spaces/{space}/collections/wiki/entries/{page}/unshare",
            None,
            WRITE,
        ),
        // But nothing in a space is published later by itself.
        c(
            Method::PUT,
            "/admin/api/spaces/{space}/collections/wiki/entries/{page}/schedule",
            Some(json!({ "publish_at": "2999-01-01T00:00:00Z" })),
            &[],
        ),
        c(
            Method::GET,
            "/admin/api/spaces/{space}/collections/wiki/export",
            None,
            READ,
        ),
        // JSON is not an archive (400), but only after the permission check.
        c(
            Method::POST,
            "/admin/api/spaces/{space}/collections/wiki/import",
            Some(json!({})),
            WRITE,
        ),
        c(Method::GET, "/admin/api/search?q=plan&space={space}", None, READ),
        c(Method::GET, "/admin/api/linked?ids={page}&space={space}", None, READ),
        c(Method::GET, "/admin/api/changes?space={space}", None, READ),
        c(Method::GET, "/admin/api/events?space={space}", None, READ),
        c(Method::GET, "/admin/api/media?space={space}", None, READ),
        // JSON is not an upload (400), but only after the permission check.
        c(Method::POST, "/admin/api/media?space={space}", Some(json!({})), DRAFT),
        // (one nobody began is a 404, but only after the permission check)
        c(
            Method::POST,
            "/admin/api/media/uploads?space={space}",
            Some(json!({})),
            DRAFT,
        ),
        c(
            Method::GET,
            "/admin/api/media/uploads/{upload}?space={space}",
            None,
            DRAFT,
        ),
        c(
            Method::PATCH,
            "/admin/api/media/uploads/{upload}?space={space}",
            None,
            DRAFT,
        ),
        c(
            Method::DELETE,
            "/admin/api/media/uploads/{upload}?space={space}",
            None,
            DRAFT,
        ),
        c(
            Method::POST,
            "/admin/api/media/uploads/{upload}/finish?space={space}",
            None,
            DRAFT,
        ),
        c(Method::GET, "/admin/api/media/{media}", None, READ),
        c(Method::GET, "/admin/api/media/{media}/usage", None, READ),
        c(
            Method::PATCH,
            "/admin/api/media/{media}",
            Some(json!({ "alt": "A dot" })),
            WRITE,
        ),
        c(Method::DELETE, "/admin/api/media/{media}", None, WRITE),
        c(Method::GET, "/media/{media}", None, READ),
    ]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn space_permission_matrix() {
    let mut rows = tokio::task::JoinSet::new();
    for case in cases() {
        // The same with the space in the query.
        if let Some(rest) = case.path.strip_prefix("/admin/api/spaces/{space}/collections/") {
            let sep = if rest.contains('?') { '&' } else { '?' };
            rows.spawn(check(Case {
                method: case.method.clone(),
                path: format!("/admin/api/collections/{rest}{sep}space={{space}}"),
                body: case.body.clone(),
                allowed: case.allowed,
            }));
        }
        rows.spawn(check(case));
    }
    let failures = rows.join_all().await.concat();
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

/// One route, called by everyone.
async fn check(case: Case) -> Vec<String> {
    let mut failures = vec![];
    for &who in EVERYONE {
        let f = fixture().await;
        let uri = case
            .path
            .replace("{space}", &f.space)
            .replace("{page}", &f.page)
            .replace("{media}", &f.media)
            .replace("{trashed}", &f.trashed)
            .replace("{comment}", &f.comment);
        let r = call(&f, who, case.method.clone(), &uri, case.body.clone()).await;
        let by_id = case.path.contains("/media/") && !case.path.contains("/media/uploads");
        let member = matches!(who, Owner | Editor | Viewer | EditorsKey);
        let expected = if case.allowed.contains(&who) {
            None
        } else if case.path.starts_with("/media/") {
            // A file's address tells nobody that there is a file.
            Some(StatusCode::NOT_FOUND)
        } else {
            Some(match who {
                Anonymous => StatusCode::UNAUTHORIZED,
                _ if member => StatusCode::FORBIDDEN,
                NoRole => StatusCode::FORBIDDEN,
                Key if by_id => StatusCode::NOT_FOUND,
                Key => StatusCode::FORBIDDEN,
                // Admins manage the space itself; what is in it does not exist for them.
                Admin if !case.path.contains("/collections/") && case.path.starts_with("/admin/api/spaces/") => {
                    StatusCode::FORBIDDEN
                }
                _ => StatusCode::NOT_FOUND,
            })
        };
        let ok = match expected {
            Some(s) => r.status == s,
            None => {
                // An empty upload, a space that is not empty, and a file in use.
                let refused = [StatusCode::BAD_REQUEST, StatusCode::CONFLICT];
                let fine = (case.path.starts_with("/admin/api/media?") && r.status == refused[0])
                    || (case.path.contains("/wiki/import") && r.status == refused[0])
                    || (case.path == "/admin/api/spaces/{space}" && r.status == refused[1])
                    || (case.method == Method::DELETE && by_id && r.status == refused[1]);
                let socket = case.path.contains("/live") && r.status == StatusCode::UPGRADE_REQUIRED;
                // No such upload; and this CMS looks into every file.
                let upload = case.path.starts_with("/admin/api/media/uploads")
                    && [StatusCode::NOT_FOUND, StatusCode::UNSUPPORTED_MEDIA_TYPE].contains(&r.status);
                r.status.is_success() || fine || socket || upload
            }
        };
        if !ok {
            failures.push(format!(
                "{} {} as {who:?}: got {} {}, expected {expected:?}",
                case.method, case.path, r.status, r.body,
            ));
        }
    }
    failures
}

#[tokio::test]
async fn space_matrix_covers_every_operation() {
    let f = fixture().await;
    let spec = get(&f.app, "/admin/api/openapi.json").await.body;
    let mut in_spec = BTreeSet::new();
    let mut ids = BTreeSet::new();
    for (path, item) in spec["paths"].as_object().unwrap() {
        for (method, op) in item.as_object().unwrap().iter().filter(|(m, _)| *m != "parameters") {
            assert!(
                ids.insert(op["operationId"].to_string()),
                "{} is used twice",
                op["operationId"]
            );
            let takes_space = op["parameters"]
                .as_array()
                .is_some_and(|p| p.iter().any(|p| p["name"] == "space" && p["in"] == "query"));
            if path.contains("{space}") || takes_space || path.starts_with("/admin/api/media/") {
                in_spec.insert(format!("{} {}", method.to_uppercase(), path));
            }
        }
    }
    assert!(in_spec.len() > 20, "{in_spec:?}");
    let tested: BTreeSet<String> = cases()
        .iter()
        .map(|c| {
            let p = c.path.split('?').next().unwrap();
            let p = p
                .replace("{page}", "{id}")
                .replace("{media}", "{id}")
                .replace("{upload}", "{id}")
                .replace("{trashed}", "{id}")
                .replace("/members/viewer", "/members/{user}")
                .replace("/revisions/1", "/revisions/{rev}");
            // Backlinks are one generic operation, not one per model.
            let p = if p.ends_with("/backlinks") {
                p.replace("/wiki/", "/{collection}/")
            } else {
                p
            };
            format!("{} {}", c.method, p)
        })
        .collect();
    let missing: Vec<_> = in_spec.difference(&tested).collect();
    assert!(missing.is_empty(), "operations missing from the matrix: {missing:?}");
}
