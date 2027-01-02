//! The permission matrix: every admin endpoint, called as every kind of caller, allowed or
//! refused as the role and key rules say. A new admin endpoint must be added here; the last
//! test fails otherwise.

mod common;

use std::collections::BTreeSet;

use axum::Router;
use common::*;
use http::{Method, StatusCode};
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Who {
    Anonymous,
    NoRole,
    Admin,
    Editor,
    /// An editor limited to the `settings` singleton.
    EditorSettingsOnly,
    Author,
    Viewer,
    KeyReadDrafts,
    KeyWritePages,
    /// Drafts of everything.
    KeyDrafts,
    /// Comments on everything.
    KeyComment,
    KeyReadPublic,
}

use Who::*;

const EVERYONE: &[Who] = &[
    Anonymous,
    NoRole,
    Admin,
    Editor,
    EditorSettingsOnly,
    Author,
    Viewer,
    KeyReadDrafts,
    KeyWritePages,
    KeyDrafts,
    KeyComment,
    KeyReadPublic,
];

struct Fixture {
    app: Router,
    admin_page: String,
    author_page: String,
    /// In the trash: a page of the admin's and one of the author's.
    admin_trashed: String,
    author_trashed: String,
    /// Comments of the admin: on their page, and on the settings.
    page_comment: String,
    settings_comment: String,
    victim_user: String,
    victim_key: String,
    media: String,
    hook: String,
    delivery: String,
    keys: Vec<(Who, String)>,
    _dir: tempfile::TempDir,
}

async fn as_admin(app: &Router, method: Method, uri: &str, body: Option<Value>) -> Res {
    let r = send(app, method, uri, body, &[]).await;
    assert!(r.status.is_success(), "fixture {uri}: {} {}", r.status, r.body);
    r
}

async fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let cms = hazel_cms::Cms::builder()
        .models_dir(models_dir())
        .database(hazel_cms::Database::path(dir.path().join("cms.db")))
        .media(hazel_cms::Media::fs(dir.path().join("media")))
        .identity(TestIdentity)
        .build()
        .await
        .unwrap();
    let app = cms.router();
    let pages = "/admin/api/collections/pages/entries";
    let admin_page = as_admin(
        &app,
        Method::POST,
        pages,
        Some(json!({ "data": { "title": "By admin" } })),
    )
    .await
    .body["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let r = send(
        &app,
        Method::POST,
        pages,
        Some(json!({ "data": { "title": "By author" } })),
        &[("x-test-user", "author"), ("x-test-role", "author")],
    )
    .await;
    let author_page = r.body["id"].as_str().unwrap().to_owned();
    let mut trashed = vec![];
    for who in ["admin", "author"] {
        let headers = [("x-test-user", who), ("x-test-role", who)];
        let body = json!({ "data": { "title": format!("Deleted by {who}") } });
        let r = send(&app, Method::POST, pages, Some(body), &headers).await;
        let page = format!("{pages}/{}", r.body["id"].as_str().unwrap());
        let r = send(&app, Method::DELETE, &page, None, &headers).await;
        assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
        let trash = as_admin(&app, Method::GET, "/admin/api/collections/pages/trash", None).await;
        trashed.push(trash.body["items"][0]["id"].as_str().unwrap().to_owned());
    }
    let author_trashed = trashed.pop().unwrap();
    let admin_trashed = trashed.pop().unwrap();
    as_admin(
        &app,
        Method::PUT,
        "/admin/api/singletons/settings",
        Some(json!({ "data": { "site_title": "S" } })),
    )
    .await;

    let mut comments = vec![];
    for of in [&format!("{pages}/{admin_page}"), "/admin/api/singletons/settings"] {
        let body = json!({ "body": "Is this right?" });
        let r = as_admin(&app, Method::POST, &format!("{of}/comments"), Some(body)).await;
        comments.push(r.body["id"].as_str().unwrap().to_owned());
    }
    let settings_comment = comments.pop().unwrap();
    let page_comment = comments.pop().unwrap();

    // Principals whose role comes from the role table.
    for user in ["nobody", "victim", "limited"] {
        send(
            &app,
            Method::GET,
            "/admin/api/me",
            None,
            &[("x-test-user", user), ("x-test-role", "table")],
        )
        .await;
    }
    let users = as_admin(&app, Method::GET, "/admin/api/users", None).await.body;
    let id_of = |subject: &str| {
        users["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|u| u["subject"] == subject)
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let victim_user = id_of("victim");
    as_admin(
        &app,
        Method::PATCH,
        &format!("/admin/api/users/{}", id_of("limited")),
        Some(json!({ "role": "editor", "collections": ["settings"] })),
    )
    .await;

    let r = upload(&app, "a.png", "image/png", &png(1, 1, 0), None, &[]).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let media = r.body["id"].as_str().unwrap().to_owned();
    // Used by a page, so that whoever reads the pages may see it (others get a 404 before any role check).
    as_admin(
        &app,
        Method::POST,
        "/admin/api/collections/pages/entries",
        Some(json!({ "data": { "title": "Uses it", "slug": "uses-it", "body": format!("![](media:{media})") } })),
    )
    .await;

    let hook = as_admin(
        &app,
        Method::POST,
        "/admin/api/webhooks",
        Some(json!({ "name": "h", "url": "https://example.invalid/hook" })),
    )
    .await
    .body["webhook"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let delivery = as_admin(&app, Method::POST, &format!("/admin/api/webhooks/{hook}/test"), None)
        .await
        .body["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let mut keys = vec![];
    for (who, scopes) in [
        (KeyReadDrafts, json!(["read:drafts"])),
        (KeyWritePages, json!(["write:pages"])),
        (KeyDrafts, json!(["draft:*"])),
        (KeyComment, json!(["comment:*"])),
        (KeyReadPublic, json!(["read:public"])),
    ] {
        let r = as_admin(
            &app,
            Method::POST,
            "/admin/api/api-keys",
            Some(json!({ "name": "k", "scopes": scopes })),
        )
        .await;
        keys.push((who, r.body["key"].as_str().unwrap().to_owned()));
    }
    let victim_key = as_admin(
        &app,
        Method::POST,
        "/admin/api/api-keys",
        Some(json!({ "name": "v", "scopes": ["read:public"] })),
    )
    .await
    .body["api_key"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    Fixture {
        app,
        admin_page,
        author_page,
        admin_trashed,
        author_trashed,
        page_comment,
        settings_comment,
        victim_user,
        victim_key,
        media,
        hook,
        delivery,
        keys,
        _dir: dir,
    }
}

async fn call(f: &Fixture, who: Who, method: Method, uri: &str, body: Option<Value>) -> Res {
    let bearer;
    let headers: Vec<(&str, &str)> = match who {
        Anonymous => vec![("x-test-anonymous", "1")],
        NoRole => vec![("x-test-user", "nobody"), ("x-test-role", "table")],
        Admin => vec![],
        Editor => vec![("x-test-user", "editor"), ("x-test-role", "editor")],
        EditorSettingsOnly => vec![("x-test-user", "limited"), ("x-test-role", "table")],
        Author => vec![("x-test-user", "author"), ("x-test-role", "author")],
        Viewer => vec![("x-test-user", "viewer"), ("x-test-role", "viewer")],
        KeyReadDrafts | KeyWritePages | KeyDrafts | KeyComment | KeyReadPublic => {
            bearer = format!("Bearer {}", f.keys.iter().find(|(w, _)| *w == who).unwrap().1);
            vec![("authorization", bearer.as_str())]
        }
    };
    send(&f.app, method, uri, body, &headers).await
}

struct Case {
    method: Method,
    /// With `{admin_page}`, `{author_page}`, `{admin_trashed}`, `{author_trashed}`, `{user}` and `{key}` placeholders.
    path: &'static str,
    body: Option<Value>,
    allowed: &'static [Who],
}

fn cases() -> Vec<Case> {
    let c = |method: Method, path: &'static str, body: Option<Value>, allowed: &'static [Who]| Case {
        method,
        path,
        body,
        allowed,
    };
    let readers: &[Who] = &[
        Admin,
        Editor,
        Author,
        Viewer,
        KeyReadDrafts,
        KeyWritePages,
        KeyDrafts,
        KeyComment,
    ];
    let media_readers: &[Who] = &[
        Admin,
        Editor,
        EditorSettingsOnly,
        Author,
        Viewer,
        KeyReadDrafts,
        KeyWritePages,
        KeyDrafts,
        KeyComment,
    ];
    let page_writers: &[Who] = &[Admin, Editor, KeyWritePages];
    let page_drafters: &[Who] = &[Admin, Editor, KeyWritePages, KeyDrafts];
    let settings_editors: &[Who] = &[Admin, Editor, EditorSettingsOnly];
    let settings_drafters: &[Who] = &[Admin, Editor, EditorSettingsOnly, KeyDrafts];
    let signed_in: &[Who] = &[
        NoRole,
        Admin,
        Editor,
        EditorSettingsOnly,
        Author,
        Viewer,
        KeyReadDrafts,
        KeyWritePages,
        KeyDrafts,
        KeyComment,
        KeyReadPublic,
    ];
    vec![
        c(Method::GET, "/admin/api/openapi.json", None, media_readers),
        c(Method::GET, "/admin/api/me", None, signed_in),
        c(
            Method::GET,
            "/admin/api/models",
            None,
            &[
                Admin,
                Editor,
                EditorSettingsOnly,
                Author,
                Viewer,
                KeyReadDrafts,
                KeyWritePages,
                KeyDrafts,
                KeyComment,
            ],
        ),
        c(Method::GET, "/admin/api/models/{name}", None, readers),
        // Content types: admins only (no key in the fixture has `manage:models`). `pages` comes
        // from a file, so an admin gets 409.
        c(
            Method::PUT,
            "/admin/api/models/{name}?dry_run=true",
            Some(json!({ "title_field": "t", "fields": { "t": { "type": "string" } } })),
            &[Admin],
        ),
        c(Method::DELETE, "/admin/api/models/{name}", None, &[Admin]),
        c(Method::GET, "/admin/api/models/{name}/file", None, &[Admin]),
        // Not a language, so nothing changes: an admin gets 422.
        c(
            Method::PUT,
            "/admin/api/locales",
            Some(json!({ "locales": ["not a language"] })),
            &[Admin],
        ),
        c(
            Method::GET,
            "/admin/api/events",
            None,
            &[
                Admin,
                Editor,
                EditorSettingsOnly,
                Author,
                Viewer,
                KeyReadDrafts,
                KeyWritePages,
                KeyDrafts,
                KeyComment,
            ],
        ),
        c(Method::GET, "/admin/api/events?collections=pages", None, readers),
        c(Method::GET, "/admin/api/changes", None, media_readers),
        // A person's own, so not for keys.
        c(
            Method::GET,
            "/admin/api/notifications",
            None,
            &[Admin, Editor, EditorSettingsOnly, Author, Viewer],
        ),
        c(
            Method::POST,
            "/admin/api/notifications/read",
            Some(json!({ "until": 0 })),
            &[Admin, Editor, EditorSettingsOnly, Author, Viewer],
        ),
        c(Method::GET, "/admin/api/changes?collections=pages", None, readers),
        c(Method::GET, "/admin/api/media", None, media_readers),
        // JSON is not an upload (400), but only after the permission check.
        c(
            Method::POST,
            "/admin/api/media",
            Some(json!({})),
            &[Admin, Editor, EditorSettingsOnly, Author, KeyDrafts],
        ),
        // (one nobody began is a 404, but only after the permission check)
        c(
            Method::POST,
            "/admin/api/media/uploads",
            Some(json!({})),
            &[Admin, Editor, EditorSettingsOnly, Author, KeyDrafts],
        ),
        c(
            Method::GET,
            "/admin/api/media/uploads/{upload}",
            None,
            &[Admin, Editor, EditorSettingsOnly, Author, KeyDrafts],
        ),
        c(
            Method::PATCH,
            "/admin/api/media/uploads/{upload}",
            None,
            &[Admin, Editor, EditorSettingsOnly, Author, KeyDrafts],
        ),
        c(
            Method::DELETE,
            "/admin/api/media/uploads/{upload}",
            None,
            &[Admin, Editor, EditorSettingsOnly, Author, KeyDrafts],
        ),
        c(
            Method::POST,
            "/admin/api/media/uploads/{upload}/finish",
            None,
            &[Admin, Editor, EditorSettingsOnly, Author, KeyDrafts],
        ),
        c(Method::GET, "/admin/api/media/{media}", None, media_readers),
        c(Method::GET, "/admin/api/media/{media}/usage", None, media_readers),
        // The admin's upload: editors manage every file, authors only their own.
        c(
            Method::PATCH,
            "/admin/api/media/{media}",
            Some(json!({ "alt": "A dot" })),
            &[Admin, Editor, EditorSettingsOnly],
        ),
        c(
            Method::DELETE,
            "/admin/api/media/{media}",
            None,
            &[Admin, Editor, EditorSettingsOnly],
        ),
        c(Method::GET, "/admin/api/collections/pages/entries", None, readers),
        c(Method::GET, "/admin/api/collections/pages/tree", None, readers),
        c(
            Method::GET,
            "/admin/api/collections/pages/by-path?path=x",
            None,
            readers,
        ),
        c(
            Method::GET,
            "/admin/api/collections/pages/entries/{admin_page}/backlinks",
            None,
            readers,
        ),
        c(Method::GET, "/admin/api/search?q=page", None, media_readers),
        c(Method::GET, "/admin/api/linked?ids={admin_page}", None, media_readers),
        c(
            Method::POST,
            "/admin/api/collections/pages/entries/{admin_page}/move",
            Some(json!({ "parent_id": null })),
            page_drafters,
        ),
        c(
            Method::POST,
            "/admin/api/collections/pages/entries/{author_page}/move",
            Some(json!({ "parent_id": null })),
            &[Admin, Editor, Author, KeyWritePages, KeyDrafts],
        ),
        c(
            Method::POST,
            "/admin/api/collections/pages/entries",
            Some(json!({ "data": { "title": "New" } })),
            &[Admin, Editor, Author, KeyWritePages, KeyDrafts],
        ),
        c(
            Method::GET,
            "/admin/api/collections/pages/entries/{admin_page}",
            None,
            readers,
        ),
        c(
            Method::PATCH,
            "/admin/api/collections/pages/entries/{admin_page}",
            Some(json!({ "data": { "summary": "x" } })),
            page_drafters,
        ),
        c(
            Method::PATCH,
            "/admin/api/collections/pages/entries/{author_page}",
            Some(json!({ "data": { "summary": "x" } })),
            &[Admin, Editor, Author, KeyWritePages, KeyDrafts],
        ),
        // Editing live is for people; keys save with `PATCH`.
        c(
            Method::GET,
            "/admin/api/collections/pages/entries/{admin_page}/live",
            None,
            &[Admin, Editor],
        ),
        c(
            Method::POST,
            "/admin/api/collections/pages/entries/{admin_page}/live",
            Some(json!({})),
            &[Admin, Editor],
        ),
        c(
            Method::DELETE,
            "/admin/api/collections/pages/entries/{admin_page}/live",
            None,
            &[Admin, Editor],
        ),
        c(
            Method::GET,
            "/admin/api/collections/pages/entries/{author_page}/live",
            None,
            &[Admin, Editor, Author],
        ),
        c(
            Method::POST,
            "/admin/api/collections/pages/entries/{author_page}/live",
            Some(json!({})),
            &[Admin, Editor, Author],
        ),
        c(
            Method::DELETE,
            "/admin/api/collections/pages/entries/{author_page}/live",
            None,
            &[Admin, Editor, Author],
        ),
        c(
            Method::DELETE,
            "/admin/api/collections/pages/entries/{admin_page}",
            None,
            page_writers,
        ),
        c(
            Method::DELETE,
            "/admin/api/collections/pages/entries/{author_page}",
            None,
            &[Admin, Editor, Author, KeyWritePages],
        ),
        // The trash: whoever may delete an entry.
        c(
            Method::GET,
            "/admin/api/collections/pages/trash",
            None,
            &[Admin, Editor, Author, KeyWritePages],
        ),
        c(
            Method::POST,
            "/admin/api/collections/pages/trash/{admin_trashed}/restore",
            None,
            page_writers,
        ),
        c(
            Method::DELETE,
            "/admin/api/collections/pages/trash/{admin_trashed}",
            None,
            page_writers,
        ),
        c(
            Method::POST,
            "/admin/api/collections/pages/trash/{author_trashed}/restore",
            None,
            &[Admin, Editor, Author, KeyWritePages],
        ),
        c(
            Method::DELETE,
            "/admin/api/collections/pages/trash/{author_trashed}",
            None,
            &[Admin, Editor, Author, KeyWritePages],
        ),
        c(
            Method::POST,
            "/admin/api/collections/pages/entries/{admin_page}/publish",
            None,
            page_writers,
        ),
        c(
            Method::POST,
            "/admin/api/collections/pages/entries/{author_page}/publish",
            None,
            page_writers,
        ),
        c(
            Method::POST,
            "/admin/api/collections/pages/entries/{admin_page}/unpublish",
            None,
            page_writers,
        ),
        c(
            Method::PUT,
            "/admin/api/collections/pages/entries/{admin_page}/schedule",
            Some(json!({ "publish_at": "2999-01-01T00:00:00Z" })),
            page_writers,
        ),
        c(
            Method::POST,
            "/admin/api/collections/pages/entries/{admin_page}/preview",
            None,
            &[Admin, Editor, Author, KeyReadDrafts, KeyWritePages, KeyDrafts],
        ),
        c(
            Method::PUT,
            "/admin/api/singletons/settings/schedule",
            Some(json!({ "publish_at": "2999-01-01T00:00:00Z" })),
            settings_editors,
        ),
        c(
            Method::POST,
            "/admin/api/singletons/settings/preview",
            None,
            &[Admin, Editor, EditorSettingsOnly, Author, KeyReadDrafts, KeyDrafts],
        ),
        c(
            Method::GET,
            "/admin/api/singletons/settings",
            None,
            &[
                Admin,
                Editor,
                EditorSettingsOnly,
                Author,
                Viewer,
                KeyReadDrafts,
                KeyDrafts,
                KeyComment,
            ],
        ),
        c(
            Method::PUT,
            "/admin/api/singletons/settings",
            Some(json!({ "data": { "site_title": "T" } })),
            settings_drafters,
        ),
        c(
            Method::POST,
            "/admin/api/singletons/settings/publish",
            None,
            settings_editors,
        ),
        c(
            Method::POST,
            "/admin/api/singletons/settings/unpublish",
            None,
            settings_editors,
        ),
        c(
            Method::GET,
            "/admin/api/collections/pages/entries/{admin_page}/revisions",
            None,
            readers,
        ),
        c(
            Method::GET,
            "/admin/api/collections/pages/entries/{admin_page}/revisions/1",
            None,
            readers,
        ),
        c(
            Method::POST,
            "/admin/api/collections/pages/entries/{admin_page}/revisions/1/restore",
            None,
            page_drafters,
        ),
        c(
            Method::POST,
            "/admin/api/collections/pages/entries/{author_page}/revisions/1/restore",
            None,
            &[Admin, Editor, Author, KeyWritePages, KeyDrafts],
        ),
        c(
            Method::GET,
            "/admin/api/singletons/settings/revisions",
            None,
            &[
                Admin,
                Editor,
                EditorSettingsOnly,
                Author,
                Viewer,
                KeyReadDrafts,
                KeyDrafts,
                KeyComment,
            ],
        ),
        c(
            Method::GET,
            "/admin/api/singletons/settings/revisions/1",
            None,
            &[
                Admin,
                Editor,
                EditorSettingsOnly,
                Author,
                Viewer,
                KeyReadDrafts,
                KeyDrafts,
                KeyComment,
            ],
        ),
        c(
            Method::POST,
            "/admin/api/singletons/settings/revisions/1/restore",
            None,
            settings_drafters,
        ),
        // Comments: whoever reads the page with a role, and keys that may save it or comment on it.
        c(
            Method::GET,
            "/admin/api/collections/pages/entries/{admin_page}/mentionable",
            None,
            &[Admin, Editor, Author, Viewer, KeyWritePages, KeyDrafts, KeyComment],
        ),
        c(
            Method::GET,
            "/admin/api/singletons/settings/mentionable",
            None,
            &[Admin, Editor, EditorSettingsOnly, Author, Viewer, KeyDrafts, KeyComment],
        ),
        c(
            Method::POST,
            "/admin/api/collections/pages/entries/{admin_page}/review",
            Some(json!({ "comments": [{ "body": "Me too" }] })),
            &[Admin, Editor, Author, Viewer, KeyWritePages, KeyDrafts, KeyComment],
        ),
        c(
            Method::GET,
            "/admin/api/collections/pages/entries/{admin_page}/comments",
            None,
            readers,
        ),
        c(
            Method::POST,
            "/admin/api/collections/pages/entries/{admin_page}/comments",
            Some(json!({ "body": "Me too" })),
            &[Admin, Editor, Author, Viewer, KeyWritePages, KeyDrafts, KeyComment],
        ),
        // (allowed, and then a 409: it suggests nothing)
        c(
            Method::POST,
            "/admin/api/collections/pages/entries/{admin_page}/comments/{page_comment}/apply",
            None,
            &[Admin, Editor, KeyWritePages, KeyDrafts],
        ),
        c(
            Method::PATCH,
            "/admin/api/collections/pages/entries/{admin_page}/comments/{page_comment}",
            Some(json!({ "resolved": true })),
            &[Admin, Editor, KeyWritePages],
        ),
        c(
            Method::PATCH,
            "/admin/api/collections/pages/entries/{admin_page}/comments/{page_comment}",
            Some(json!({ "body": "Another text" })),
            &[Admin],
        ),
        c(
            Method::DELETE,
            "/admin/api/collections/pages/entries/{admin_page}/comments/{page_comment}",
            None,
            &[Admin, Editor, KeyWritePages],
        ),
        c(
            Method::DELETE,
            "/admin/api/collections/pages/entries/{admin_page}/comments/{page_comment}?thread=true",
            None,
            &[Admin, Editor, KeyWritePages],
        ),
        c(
            Method::POST,
            "/admin/api/singletons/settings/review",
            Some(json!({ "comments": [{ "body": "Me too" }] })),
            &[Admin, Editor, EditorSettingsOnly, Author, Viewer, KeyDrafts, KeyComment],
        ),
        c(
            Method::GET,
            "/admin/api/singletons/settings/comments",
            None,
            &[
                Admin,
                Editor,
                EditorSettingsOnly,
                Author,
                Viewer,
                KeyReadDrafts,
                KeyDrafts,
                KeyComment,
            ],
        ),
        c(
            Method::POST,
            "/admin/api/singletons/settings/comments",
            Some(json!({ "body": "Me too" })),
            &[Admin, Editor, EditorSettingsOnly, Author, Viewer, KeyDrafts, KeyComment],
        ),
        // (allowed, and then a 409: it suggests nothing)
        c(
            Method::POST,
            "/admin/api/singletons/settings/comments/{settings_comment}/apply",
            None,
            &[Admin, Editor, EditorSettingsOnly, KeyDrafts],
        ),
        c(
            Method::PATCH,
            "/admin/api/singletons/settings/comments/{settings_comment}",
            Some(json!({ "resolved": true })),
            &[Admin, Editor, EditorSettingsOnly],
        ),
        c(
            Method::DELETE,
            "/admin/api/singletons/settings/comments/{settings_comment}",
            None,
            &[Admin, Editor, EditorSettingsOnly],
        ),
        c(Method::GET, "/admin/api/users", None, &[Admin]),
        c(
            Method::PATCH,
            "/admin/api/users/{user}",
            Some(json!({ "role": "author" })),
            &[Admin],
        ),
        c(Method::DELETE, "/admin/api/users/{user}", None, &[Admin]),
        c(Method::GET, "/admin/api/api-keys", None, &[Admin]),
        c(
            Method::POST,
            "/admin/api/api-keys",
            Some(json!({ "name": "n", "scopes": ["read:public"] })),
            &[Admin],
        ),
        c(Method::DELETE, "/admin/api/api-keys/{key}", None, &[Admin]),
        c(Method::GET, "/admin/api/audit", None, &[Admin]),
        c(Method::GET, "/admin/api/collections/pages/export", None, readers),
        // JSON is not an archive (400), but only after the permission check. An import brings files along, too.
        c(
            Method::POST,
            "/admin/api/collections/pages/import",
            Some(json!({})),
            &[Admin, Editor],
        ),
        c(Method::GET, "/admin/api/webhooks", None, &[Admin]),
        c(
            Method::POST,
            "/admin/api/webhooks",
            Some(json!({ "name": "n", "url": "https://example.invalid/x" })),
            &[Admin],
        ),
        c(Method::GET, "/admin/api/webhooks/{hook}", None, &[Admin]),
        c(
            Method::PATCH,
            "/admin/api/webhooks/{hook}",
            Some(json!({ "active": false })),
            &[Admin],
        ),
        c(Method::DELETE, "/admin/api/webhooks/{hook}", None, &[Admin]),
        c(Method::POST, "/admin/api/webhooks/{hook}/secret", None, &[Admin]),
        c(Method::POST, "/admin/api/webhooks/{hook}/test", None, &[Admin]),
        c(Method::GET, "/admin/api/webhooks/{hook}/deliveries", None, &[Admin]),
        c(
            Method::POST,
            "/admin/api/webhooks/{hook}/deliveries/{delivery}/retry",
            None,
            &[Admin],
        ),
    ]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn permission_matrix() {
    let mut rows = tokio::task::JoinSet::new();
    for case in cases() {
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
            .replace("{admin_page}", &f.admin_page)
            .replace("{author_page}", &f.author_page)
            .replace("{admin_trashed}", &f.admin_trashed)
            .replace("{author_trashed}", &f.author_trashed)
            .replace("{page_comment}", &f.page_comment)
            .replace("{settings_comment}", &f.settings_comment)
            .replace("{user}", &f.victim_user)
            .replace("{key}", &f.victim_key)
            .replace("{media}", &f.media)
            .replace("{hook}", &f.hook)
            .replace("{delivery}", &f.delivery)
            .replace("{name}", "pages");
        let r = call(&f, who, case.method.clone(), &uri, case.body.clone()).await;
        let allowed = case.allowed.contains(&who);
        let ok = if allowed {
            r.status != StatusCode::UNAUTHORIZED && r.status != StatusCode::FORBIDDEN && !r.status.is_server_error()
        } else if who == Anonymous {
            r.status == StatusCode::UNAUTHORIZED
        } else {
            r.status == StatusCode::FORBIDDEN
        };
        if !ok {
            failures.push(format!(
                "{} {} as {who:?}: got {} {}, expected {}",
                case.method,
                case.path,
                r.status,
                r.body,
                if allowed { "allowed" } else { "refused" }
            ));
        }
    }
    failures
}

#[tokio::test]
async fn matrix_covers_every_admin_operation() {
    let f = fixture().await;
    let spec = send(&f.app, Method::GET, "/admin/api/openapi.json", None, &[])
        .await
        .body;
    let mut in_spec = BTreeSet::new();
    for (path, item) in spec["paths"].as_object().unwrap() {
        // Spaces have roles of their own: `space_permissions.rs`.
        if path.starts_with("/admin/api/spaces") {
            continue;
        }
        for method in item.as_object().unwrap().keys().filter(|m| *m != "parameters") {
            in_spec.insert(format!("{} {}", method.to_uppercase(), path));
        }
    }
    let tested: BTreeSet<String> = cases()
        .iter()
        .map(|c| {
            let p = c
                .path
                .replace("{admin_page}", "{id}")
                .replace("{author_page}", "{id}")
                .replace("{admin_trashed}", "{id}")
                .replace("{author_trashed}", "{id}")
                .replace("{page_comment}", "{comment}")
                .replace("{settings_comment}", "{comment}")
                .replace("{user}", "{id}")
                .replace("{key}", "{id}")
                .replace("{media}", "{id}")
                .replace("{hook}", "{id}")
                .replace("{upload}", "{id}")
                .replace("/revisions/1", "/revisions/{rev}");
            let p = p.split('?').next().unwrap();
            // Backlinks are one generic operation, not one per model.
            let p = if p.ends_with("/backlinks") {
                p.replace("/pages/", "/{collection}/")
            } else {
                p.to_string()
            };
            format!("{} {}", c.method, p)
        })
        .collect();
    let missing: Vec<_> = in_spec.difference(&tested).collect();
    assert!(
        missing.is_empty(),
        "admin operations missing from the permission matrix: {missing:?}"
    );
}

#[tokio::test]
async fn csrf_header_is_required_for_session_writes_but_not_for_keys() {
    let f = fixture().await;
    let req = http::Request::post("/admin/api/collections/pages/entries")
        .header("content-type", "application/json")
        .body(axum::body::Body::from(r#"{"data":{"title":"x"}}"#))
        .unwrap();
    let res = tower::ServiceExt::oneshot(f.app.clone(), req).await.unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);

    let key = &f.keys.iter().find(|(w, _)| *w == KeyWritePages).unwrap().1;
    let req = http::Request::post("/admin/api/collections/pages/entries")
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {key}"))
        .body(axum::body::Body::from(r#"{"data":{"title":"x"}}"#))
        .unwrap();
    let res = tower::ServiceExt::oneshot(f.app.clone(), req).await.unwrap();
    assert_eq!(res.status(), StatusCode::CREATED);
}

#[tokio::test]
async fn keys_are_checked_and_revocable() {
    let f = fixture().await;
    let key = f.keys.iter().find(|(w, _)| *w == KeyReadDrafts).unwrap().1.clone();
    let bearer = format!("Bearer {key}");
    let r = send(
        &f.app,
        Method::GET,
        "/admin/api/me",
        None,
        &[("authorization", &bearer)],
    )
    .await;
    assert_eq!(r.body["via"], "api_key");
    assert_eq!(r.body["scopes"], json!(["read:drafts"]));

    let tampered = format!("Bearer {}x", key);
    let r = send(
        &f.app,
        Method::GET,
        "/admin/api/me",
        None,
        &[("authorization", &tampered)],
    )
    .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(r.body["code"], "invalid_api_key");

    let list = send(&f.app, Method::GET, "/admin/api/api-keys", None, &[]).await.body;
    assert!(list.to_string().find(&key[20..]).is_none(), "secrets are never listed");
    let id = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|k| k["scopes"] == json!(["read:drafts"]))
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let r = send(&f.app, Method::DELETE, &format!("/admin/api/api-keys/{id}"), None, &[]).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let r = send(
        &f.app,
        Method::GET,
        "/admin/api/me",
        None,
        &[("authorization", &bearer)],
    )
    .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "a revoked key stops working");

    let bad = send(
        &f.app,
        Method::POST,
        "/admin/api/api-keys",
        Some(json!({ "name": "x", "scopes": ["write:nope"] })),
        &[],
    )
    .await;
    assert_eq!(bad.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(bad.body["errors"][0]["path"], "/scopes");
}

#[tokio::test]
async fn the_last_admin_cannot_be_removed() {
    let f = fixture().await;
    // `tester` is admin through the host identity, not the table; make a table admin.
    let users = send(&f.app, Method::GET, "/admin/api/users", None, &[]).await.body;
    let victim = &f.victim_user;
    let r = send(
        &f.app,
        Method::PATCH,
        &format!("/admin/api/users/{victim}"),
        Some(json!({ "role": "admin" })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    let r = send(
        &f.app,
        Method::PATCH,
        &format!("/admin/api/users/{victim}"),
        Some(json!({ "role": null })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    assert_eq!(r.body["code"], "last_admin");
    let r = send(&f.app, Method::DELETE, &format!("/admin/api/users/{victim}"), None, &[]).await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    let bad = send(
        &f.app,
        Method::PATCH,
        &format!("/admin/api/users/{victim}"),
        Some(json!({ "collections": ["nope"] })),
        &[],
    )
    .await;
    assert_eq!(bad.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(users["items"].as_array().unwrap().len() >= 3);
}

#[tokio::test]
async fn audit_log_records_admin_actions() {
    let f = fixture().await;
    let r = send(&f.app, Method::GET, "/admin/api/audit?limit=100", None, &[]).await;
    let actions: Vec<&str> = r.body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["action"].as_str().unwrap())
        .collect();
    for a in ["entry.create", "singleton.put", "user.update", "api_key.create"] {
        assert!(actions.contains(&a), "{a} missing from {actions:?}");
    }
    let page = send(&f.app, Method::GET, "/admin/api/audit?limit=2", None, &[])
        .await
        .body;
    let next = page["next"].as_str().unwrap();
    let older = send(
        &f.app,
        Method::GET,
        &format!("/admin/api/audit?limit=2&before={next}"),
        None,
        &[],
    )
    .await
    .body;
    assert!(older["items"][0]["seq"].as_i64().unwrap() < page["items"][1]["seq"].as_i64().unwrap() + 1);
}

/// A key for drafts only gets nothing online: not with a change either that a publish which is due would take along,
/// nor by moving what readers see.
#[tokio::test]
async fn a_key_for_drafts_changes_nothing_readers_see() {
    let f = fixture().await;
    let pages = "/admin/api/collections/pages/entries";
    let settings = "/admin/api/singletons/settings";
    let page = format!("{pages}/{}", f.admin_page);
    let publish = |uri: String| {
        let app = f.app.clone();
        async move { as_admin(&app, Method::POST, &format!("{uri}/publish"), None).await }
    };
    let refused = |method: Method, uri: String, body: Option<Value>, code: &'static str| {
        let f = &f;
        async move {
            let r = call(f, KeyDrafts, method, &uri, body).await;
            assert_eq!(
                (r.status, &r.body["code"]),
                (StatusCode::FORBIDDEN, &json!(code)),
                "{uri}: {}",
                r.body
            );
        }
    };
    let other = format!("{pages}/{}", f.author_page);
    let place = json!({ "parent_id": f.author_page });

    // A draft moves; what is published stays where it is, whichever route asks.
    let r = call(&f, KeyDrafts, Method::PATCH, &page, Some(place.clone())).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    as_admin(&f.app, Method::PATCH, &page, Some(json!({ "parent_id": null }))).await;
    publish(page.clone()).await;
    publish(other.clone()).await;
    refused(Method::PATCH, page.clone(), Some(place.clone()), "published").await;
    refused(Method::POST, format!("{page}/move"), Some(place), "published").await;
    let reorder = json!({ "parent_id": null, "after": f.author_page });
    refused(Method::POST, format!("{page}/move"), Some(reorder), "published").await;

    // Its draft can change, and readers do not see it.
    let change = json!({ "data": { "title": "Changed", "slug": "changed" } });
    let r = call(&f, KeyDrafts, Method::PATCH, &page, Some(change.clone())).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let public = get(&f.app, &format!("/api/v1/pages/{}", f.admin_page)).await;
    assert_eq!(public.body["data"]["title"], "By admin", "{}", public.body);
    assert_eq!(public.body["path"], "by-admin");

    // What is scheduled is left alone.
    let due = json!({ "publish_at": "2999-01-01T00:00:00Z" });
    as_admin(&f.app, Method::PUT, &format!("{page}/schedule"), Some(due.clone())).await;
    refused(Method::PATCH, page.clone(), Some(change), "scheduled").await;
    refused(Method::POST, format!("{page}/revisions/1/restore"), None, "scheduled").await;
    let title = json!({ "data": { "site_title": "By key" } });
    let r = call(&f, KeyDrafts, Method::PUT, settings, Some(title.clone())).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    as_admin(&f.app, Method::PUT, &format!("{settings}/schedule"), Some(due)).await;
    refused(Method::PUT, settings.into(), Some(title), "scheduled").await;
    refused(
        Method::POST,
        format!("{settings}/revisions/1/restore"),
        None,
        "scheduled",
    )
    .await;

    // Scopes name collections that exist and that a key can reach.
    for (scopes, status) in [
        (json!(["draft:pages"]), StatusCode::CREATED),
        (json!(["draft:nope"]), StatusCode::UNPROCESSABLE_ENTITY),
        (json!(["draft:media"]), StatusCode::CREATED),
        (json!(["comment:pages"]), StatusCode::CREATED),
        (json!(["comment:nope"]), StatusCode::UNPROCESSABLE_ENTITY),
        (json!(["comment:media"]), StatusCode::UNPROCESSABLE_ENTITY),
    ] {
        let r = post(&f.app, "/admin/api/api-keys", json!({ "name": "k", "scopes": scopes })).await;
        assert_eq!(r.status, status, "{}", r.body);
    }
}

#[tokio::test]
async fn who_may_not_publish_cannot_save_and_publish() {
    let f = fixture().await;
    let pages = "/admin/api/collections/pages/entries";
    let change = json!({ "data": { "title": "Changed" } });
    let all = async || as_admin(&f.app, Method::GET, pages, None).await.body;
    let before = all().await;
    for who in [Author, KeyDrafts] {
        let may = call(&f, who, Method::POST, pages, Some(change.clone())).await;
        assert_eq!(may.status, StatusCode::CREATED, "{who:?}: {}", may.body);
        let own = format!("{pages}/{}", may.body["id"].as_str().unwrap());
        for (method, uri) in [(Method::POST, pages), (Method::PATCH, own.as_str())] {
            let r = call(&f, who, method, &format!("{uri}?publish=true"), Some(change.clone())).await;
            assert_eq!(r.status, StatusCode::FORBIDDEN, "{who:?} {uri}: {}", r.body);
        }
        let e = as_admin(&f.app, Method::GET, &own, None).await.body;
        assert_eq!((&e["rev"], &e["status"]), (&json!(1), &json!("draft")), "{who:?}");
        as_admin(&f.app, Method::DELETE, &own, None).await;
    }
    assert_eq!(all().await, before);
    let settings = "/admin/api/singletons/settings?publish=true";
    let r = call(
        &f,
        KeyDrafts,
        Method::PUT,
        settings,
        Some(json!({ "data": { "site_title": "X" } })),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
}
