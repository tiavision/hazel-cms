//! Comments on entries: who writes, sees, resolves and deletes them, and where they go with the entry.

mod common;

use axum::Router;
use common::*;
use hazel_cms::{Cms, Database, Model, SpaceRole};
use http::{Method, StatusCode};
use serde_json::{Value, json};

const PAGES: &str = "
kind: tree
title_field: title
slug_field: slug
fields:
  title: { type: string, required: true }
  slug: { type: string }
  body: { type: string, x-cms-widget: markdown, x-cms-search: true }
";

const LOCAL: &str = "
localized: true
title_field: title
fields:
  title: { type: string, required: true }
";

const WIKI: &str = "
kind: tree
spaces: true
title_field: title
slug_field: slug
fields:
  title: { type: string, required: true }
  slug: { type: string }
";

const SETTINGS: &str = "
kind: singleton
fields:
  site_title: { type: string }
";

const NOTES: &str = "
title_field: title
x-cms-revisions: 1
fields:
  title: { type: string, required: true }
  body: { type: string, x-cms-widget: markdown }
  tags: { type: array, items: { type: string } }
";

const QUIET: &str = "
x-cms-comments: false
title_field: title
fields:
  title: { type: string, required: true }
";

const SEALED: &str = "
x-cms-comments: { pattern: '^1\\.[A-Za-z0-9_-]+$', maxLength: 20000 }
title_field: title
fields:
  title: { type: string, required: true }
";

type Who = [(&'static str, &'static str); 2];
const ADMIN: Who = [("x-test-user", "ada"), ("x-test-role", "admin")];
const ANN: Who = [("x-test-user", "ann"), ("x-test-role", "author")];
const BEN: Who = [("x-test-user", "ben"), ("x-test-role", "author")];
const VIC: Who = [("x-test-user", "vic"), ("x-test-role", "viewer")];

struct Site {
    cms: Cms,
    app: Router,
    _dir: tempfile::TempDir,
}

async fn site() -> Site {
    let dir = tempfile::tempdir().unwrap();
    let models = [
        ("pages", PAGES),
        ("local", LOCAL),
        ("wiki", WIKI),
        ("settings", SETTINGS),
        ("notes", NOTES),
        ("quiet", QUIET),
        ("sealed", SEALED),
    ];
    let cms = Cms::builder()
        .models(models.map(|(n, y)| Model::from_yaml(n, y).unwrap()).to_vec())
        .locales(["en", "de"])
        .database(Database::path(dir.path().join("cms.db")))
        .identity(TestIdentity)
        .build()
        .await
        .unwrap();
    Site {
        app: cms.router(),
        cms,
        _dir: dir,
    }
}

fn id(v: &Value) -> String {
    v["id"].as_str().unwrap().to_owned()
}

impl Site {
    async fn call(&self, method: Method, uri: &str, body: Option<Value>, who: &[(&str, &str)]) -> (u16, Value) {
        let r = send(&self.app, method, uri, body, who).await;
        (r.status.as_u16(), r.body)
    }

    async fn ok(&self, method: Method, uri: &str, body: Option<Value>, who: &[(&str, &str)]) -> Value {
        let (status, body) = self.call(method, uri, body, who).await;
        assert!((200..300).contains(&status), "{uri}: {status} {body}");
        body
    }

    /// The address of a new entry.
    async fn entry(&self, collection: &str, title: &str, who: &Who) -> String {
        let entries = format!("/admin/api/collections/{collection}/entries");
        let body = json!({ "data": { "title": title } });
        let e = self.ok(Method::POST, &entries, Some(body), who).await;
        format!("{entries}/{}", id(&e))
    }

    async fn publish(&self, entry: &str, rev: &str, who: &Who) {
        let who = [who[0], who[1], ("if-match", rev)];
        self.ok(Method::POST, &format!("{entry}/publish"), None, &who).await;
    }

    /// The thread that the comment is in then.
    async fn say(&self, entry: &str, body: Value, who: &Who) -> Value {
        self.ok(Method::POST, &format!("{entry}/comments"), Some(body), who)
            .await
    }

    async fn list(&self, entry: &str, who: &Who) -> Value {
        self.ok(Method::GET, &format!("{entry}/comments"), None, who).await
    }

    async fn refused(&self, entry: &str, body: Value, who: &Who) -> (u16, Value) {
        self.call(Method::POST, &format!("{entry}/comments"), Some(body), who)
            .await
    }
}

fn texts(thread: &Value) -> Vec<&str> {
    let comments = thread["comments"].as_array().unwrap();
    comments.iter().map(|c| c["body"].as_str().unwrap_or("-")).collect()
}

#[tokio::test]
async fn a_thread_from_question_to_answer() {
    let s = site().await;
    let page = s.entry("pages", "Plan", &ANN).await;
    let before = s.ok(Method::GET, &page, None, &ANN).await;
    assert_eq!(
        s.list(&page, &ANN).await,
        json!({ "items": [], "next": null, "open": 0, "resolved": 0 })
    );

    // A viewer asks about a field, the author answers.
    let t = s
        .say(&page, json!({ "body": "Which year?", "field": "title" }), &VIC)
        .await;
    assert_eq!(t["field"], "title");
    assert_eq!(t["on"], "draft");
    assert_eq!(t["rev"], 1);
    assert_eq!(t["comments"][0]["created_by"], "vic");
    assert_eq!(t["comments"][0]["agent"], false);
    assert_eq!((&t["can_resolve"], &t["can_delete"]), (&json!(true), &json!(false)));
    let t = s.say(&page, json!({ "body": "2027", "thread": t["id"] }), &ANN).await;
    assert_eq!(texts(&t), ["Which year?", "2027"]);
    let one = |c: &Value| format!("{page}/comments/{}", c["id"].as_str().unwrap());
    let (ask, answer) = (one(&t["comments"][0]), one(&t["comments"][1]));

    // Each changes their own; neither an author nor an admin puts words into anyone's mouth.
    let edit = |text: &str| Some(json!({ "body": text }));
    let t = s.ok(Method::PATCH, &ask, edit("What year?"), &VIC).await;
    assert_eq!(texts(&t), ["What year?", "2027"]);
    assert!(t["comments"][0]["edited_at"].is_string());
    for who in [&ANN, &ADMIN] {
        assert_eq!(s.call(Method::PATCH, &ask, edit("x"), who).await.0, 403);
    }

    // Resolving names the thread, whichever comment of it is given; answering opens it again.
    let resolved = |on: bool| Some(json!({ "resolved": on }));
    assert_eq!(s.call(Method::PATCH, &ask, resolved(true), &BEN).await.0, 403);
    let t = s.ok(Method::PATCH, &answer, resolved(true), &ANN).await;
    assert_eq!(t["resolved_by"], "ann");
    // Nobody takes that over.
    let again = s.ok(Method::PATCH, &ask, resolved(true), &VIC).await;
    assert_eq!(again, {
        let mut same = t.clone();
        same["comments"] = again["comments"].clone();
        same
    });
    let list = s.list(&page, &BEN).await;
    assert_eq!((&list["open"], &list["resolved"]), (&json!(0), &json!(1)));
    for (state, n) in [("open", 0), ("resolved", 1), ("all", 1)] {
        let uri = format!("{page}/comments?state={state}");
        let items = s.ok(Method::GET, &uri, None, &BEN).await["items"].clone();
        assert_eq!(items.as_array().unwrap().len(), n, "{state}");
    }
    let t = s.say(&page, json!({ "body": "Sure?", "thread": t["id"] }), &BEN).await;
    assert_eq!(t["resolved_at"], Value::Null);
    assert_eq!(t["resolved_by"], Value::Null);

    // Nothing of this touched the page or its history.
    assert_eq!(s.ok(Method::GET, &page, None, &ANN).await, before);
    let revisions = s.ok(Method::GET, &format!("{page}/revisions"), None, &ANN).await;
    assert_eq!(revisions["items"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn a_deleted_comment_leaves_a_gap_only_while_it_is_answered() {
    let s = site().await;
    let page = s.entry("pages", "Plan", &ANN).await;
    let t = s.say(&page, json!({ "body": "one" }), &VIC).await;
    s.say(&page, json!({ "body": "two", "thread": t["id"] }), &ANN).await;
    let t = s.say(&page, json!({ "body": "three", "thread": t["id"] }), &BEN).await;
    let one = |n: usize| format!("{page}/comments/{}", t["comments"][n]["id"].as_str().unwrap());

    assert_eq!(s.call(Method::DELETE, &one(1), None, &VIC).await.0, 403);
    s.ok(Method::DELETE, &one(0), None, &VIC).await;
    s.ok(Method::DELETE, &one(1), None, &ANN).await;
    let list = s.list(&page, &ANN).await;
    assert_eq!(texts(&list["items"][0]), ["-", "-", "three"]);
    let gone = &list["items"][0]["comments"][0];
    assert_eq!(gone["deleted"], true);
    assert_eq!((&gone["created_by"], &gone["by_name"]), (&Value::Null, &Value::Null));
    // What is deleted cannot be changed, or deleted again.
    for method in [Method::DELETE, Method::PATCH] {
        let body = (method == Method::PATCH).then(|| json!({ "body": "back" }));
        assert_eq!(s.call(method, &one(0), body, &VIC).await.0, 404);
    }
    s.ok(Method::DELETE, &one(2), None, &BEN).await;
    assert_eq!(s.list(&page, &ANN).await["items"], json!([]));

    // An editor or admin deletes what others wrote, one or all of it, and the log says so.
    let t = s.say(&page, json!({ "body": "spam" }), &VIC).await;
    s.say(&page, json!({ "body": "more", "thread": t["id"] }), &VIC).await;
    let whole = format!("{page}/comments/{}?thread=true", id(&t));
    assert_eq!(s.call(Method::DELETE, &whole, None, &VIC).await.0, 403);
    s.ok(Method::DELETE, &whole, None, &ADMIN).await;
    assert_eq!(s.list(&page, &ANN).await["items"], json!([]));
    let log = s.ok(Method::GET, "/admin/api/audit", None, &ADMIN).await;
    assert_eq!(log["items"][0]["action"], "comment.delete");
    assert_eq!(log["items"].to_string().matches("comment.delete").count(), 1);
}

#[tokio::test]
async fn what_is_not_a_comment_is_refused() {
    let s = site().await;
    let page = s.entry("pages", "Plan", &ANN).await;
    let other = s.entry("pages", "Other", &ANN).await;
    let t = s.say(&other, json!({ "body": "there" }), &ANN).await;
    for (body, path) in [
        (json!({ "body": "" }), "/body"),
        (json!({ "body": " \n" }), "/body"),
        (json!({ "body": "x".repeat(10_001) }), "/body"),
        (json!({ "body": "x", "field": "nope" }), "/field"),
        (json!({ "body": "x", "on": "published" }), "/on"),
        (json!({ "body": "x", "thread": t["id"] }), "/thread"),
        (json!({ "body": "x", "thread": t["id"], "field": "title" }), "/field"),
        (json!({ "body": "x", "extra": 1 }), ""),
        (json!({}), ""),
    ] {
        let (status, r) = s.refused(&page, body, &ANN).await;
        assert_eq!((status, &r["errors"][0]["path"]), (422, &json!(path)), "{r}");
        assert!(r.to_string().len() < 1000, "says the text again: {r}");
    }
    let t = s.say(&page, json!({ "body": "x".repeat(10_000) }), &ANN).await;
    let one = format!("{page}/comments/{}", id(&t));
    for body in [json!({}), json!({ "body": "y", "resolved": true })] {
        assert_eq!(s.call(Method::PATCH, &one, Some(body), &ANN).await.0, 422);
    }
    // Under another entry it is not there.
    let elsewhere = format!("{other}/comments/{}", id(&t));
    assert_eq!(s.call(Method::DELETE, &elsewhere, None, &ADMIN).await.0, 404);
    for query in ["state=x", "limit=0", "limit=101"] {
        let uri = format!("{page}/comments?{query}");
        assert_eq!(s.call(Method::GET, &uri, None, &ANN).await.0, 400, "{query}");
    }
}

#[tokio::test]
async fn lists_go_on_after_a_thread() {
    let s = site().await;
    let page = s.entry("pages", "Plan", &ANN).await;
    let mut made = vec![];
    for n in 0..5 {
        made.push(id(&s.say(&page, json!({ "body": format!("{n}") }), &ANN).await));
    }
    made.sort();
    let (mut seen, mut after) = (vec![], String::new());
    loop {
        let uri = format!("{page}/comments?limit=2{after}");
        let r = s.ok(Method::GET, &uri, None, &ANN).await;
        assert_eq!(r["open"], 5);
        seen.extend(r["items"].as_array().unwrap().iter().map(id));
        match r["next"].as_str() {
            Some(n) => after = format!("&after={n}"),
            None => break,
        }
    }
    assert_eq!(seen, made);
}

#[tokio::test]
async fn a_content_type_can_turn_comments_off_or_take_encrypted_ones_only() {
    let s = site().await;
    let quiet = s.entry("quiet", "Shh", &ANN).await;
    for (method, body) in [(Method::GET, None), (Method::POST, Some(json!({ "body": "x" })))] {
        let (status, r) = s.call(method, &format!("{quiet}/comments"), body, &ANN).await;
        assert_eq!((status, &r["code"]), (404, &json!("comments_off")));
    }
    let spec = s.ok(Method::GET, "/admin/api/openapi.json", None, &ADMIN).await;
    let has = |c: &str| {
        spec["paths"]
            .get(format!("/admin/api/collections/{c}/entries/{{id}}/comments"))
            .is_some()
    };
    assert!(has("pages") && !has("quiet"));
    let text = &spec["components"]["schemas"]["SealedNewComment"]["properties"]["body"];
    assert_eq!(text["maxLength"], 20000);

    let sealed = s.entry("sealed", "1", &ANN).await;
    let (status, r) = s.refused(&sealed, json!({ "body": "in plain sight" }), &ANN).await;
    assert_eq!((status, &r["errors"][0]["code"]), (422, &json!("pattern")));
    let text = format!("1.{}", "a".repeat(15_000));
    let t = s.say(&sealed, json!({ "body": text }), &ANN).await;
    assert_eq!(t["comments"][0]["body"], text);

    for bad in ["1", "{ pattern: '(' }", "{ maxLength: 0 }", "{ patern: 'a' }", "'no'"] {
        let yaml = format!("fields: {{ title: {{ type: string }} }}\nx-cms-comments: {bad}");
        assert!(Model::from_yaml("x", &yaml).is_err(), "{bad}");
    }
}

#[tokio::test]
async fn nothing_of_it_is_public() {
    let s = site().await;
    let page = s.entry("pages", "Plan", &ADMIN).await;
    s.publish(&page, "1", &ADMIN).await;
    let t = s.say(&page, json!({ "body": "secretword" }), &ADMIN).await;
    assert_eq!(t["on"], "published", "the draft is what is published");
    let entry = page.rsplit('/').next().unwrap();
    for uri in [
        "/api/v1/pages".to_owned(),
        format!("/api/v1/pages/{entry}"),
        "/api/v1/search?q=secretword".to_owned(),
        "/api/v1/openapi.json".to_owned(),
    ] {
        let (status, body) = s.call(Method::GET, &uri, None, &[("x-test-anonymous", "1")]).await;
        assert_eq!(status, 200, "{uri}");
        assert!(!body.to_string().contains("/comments"), "{uri}");
        assert!(!body.to_string().contains("secretword"), "{uri}");
    }
    let comments = format!("/api/v1/pages/{entry}/comments");
    assert_eq!(s.call(Method::GET, &comments, None, &ADMIN).await.0, 404);
}

#[tokio::test]
async fn in_a_space_only_who_edits_sees_what_is_said_about_the_draft() {
    let s = site().await;
    let space = s.cms.create_space("Team", "ann", None).await.unwrap().id;
    for (who, role) in [("ben", SpaceRole::Editor), ("vic", SpaceRole::Viewer)] {
        s.cms.add_space_member(&space, who, None, role, "ann").await.unwrap();
    }
    let entries = format!("/admin/api/spaces/{space}/collections/wiki/entries");
    let body = json!({ "data": { "title": "Plan" } });
    let page = format!(
        "{entries}/{}",
        id(&s.ok(Method::POST, &entries, Some(body), &ANN).await)
    );
    s.say(&page, json!({ "body": "not yet" }), &BEN).await;
    // For a viewer there is no such page before it is published.
    assert_eq!(s.refused(&page, json!({ "body": "hi" }), &VIC).await.0, 404);
    s.publish(&page, "1", &ANN).await;
    let t = s.say(&page, json!({ "body": "good" }), &VIC).await;
    assert_eq!(t["on"], "published");
    assert_eq!(
        s.refused(&page, json!({ "body": "x", "on": "draft" }), &VIC).await.0,
        422
    );

    let edit = Some(json!({ "data": { "title": "Plan B" } }));
    let with = [ANN[0], ANN[1], ("if-match", "1")];
    s.ok(Method::PATCH, &page, edit, &with).await;
    let hidden = s.say(&page, json!({ "body": "about plan b" }), &ANN).await;
    assert_eq!(hidden["on"], "draft");
    let shown = s
        .say(&page, json!({ "body": "hello all", "on": "published" }), &ANN)
        .await;
    assert_eq!(shown["rev"], 1);

    let list = s.list(&page, &VIC).await;
    assert_eq!(list["open"], 2);
    let all: Vec<_> = list["items"].as_array().unwrap().iter().flat_map(texts).collect();
    assert_eq!(all, ["good", "hello all"]);
    assert_eq!(s.list(&page, &BEN).await["open"], 4);
    let uri = format!("{page}/comments/{}", id(&hidden));
    assert_eq!(s.call(Method::DELETE, &uri, None, &VIC).await.0, 404);
    let answer = json!({ "body": "x", "thread": hidden["id"] });
    assert_eq!(s.refused(&page, answer, &VIC).await.0, 422);
    // An admin of the CMS who is not in the space finds nothing at all.
    assert_eq!(
        s.call(Method::GET, &format!("{page}/comments"), None, &ADMIN).await.0,
        404
    );

    // With the space, all of it goes.
    s.cms.delete_space(&space, "test").await.unwrap();
    assert_eq!(count(&s).await, 0);
}

#[tokio::test]
async fn comments_go_into_the_trash_and_come_back() {
    let s = site().await;
    let page = s.entry("pages", "Plan", &ANN).await;
    let t = s.say(&page, json!({ "body": "keep me" }), &VIC).await;
    s.ok(Method::DELETE, &page, None, &ANN).await;
    assert_eq!(
        s.call(Method::GET, &format!("{page}/comments"), None, &ANN).await.0,
        404
    );
    let trash = "/admin/api/collections/pages/trash";
    let item = s.ok(Method::GET, trash, None, &ANN).await["items"][0]["id"].clone();
    let item = format!("{trash}/{}", item.as_str().unwrap());
    s.ok(Method::POST, &format!("{item}/restore"), None, &ANN).await;
    let list = s.list(&page, &ANN).await;
    assert_eq!(list["items"][0]["id"], t["id"]);

    s.ok(Method::DELETE, &page, None, &ANN).await;
    let item = s.ok(Method::GET, trash, None, &ANN).await["items"][0]["id"].clone();
    let item = format!("{trash}/{}", item.as_str().unwrap());
    s.ok(Method::DELETE, &item, None, &ANN).await;
    assert_eq!(count(&s).await, 0);
}

/// Every comment there is, wherever it belongs.
async fn count(s: &Site) -> i64 {
    let file = s._dir.path().join("cms.db");
    let db = sqlx::SqlitePool::connect(&format!("sqlite://{}", file.display())).await;
    sqlx::query_scalar("SELECT COUNT(*) FROM hazel_comments")
        .fetch_one(&db.unwrap())
        .await
        .unwrap()
}

#[tokio::test]
async fn every_language_has_its_own() {
    let s = site().await;
    let page = s.entry("local", "Plan", &ANN).await;
    let body = Some(json!({ "locale": "de", "from": "en" }));
    s.ok(Method::POST, &format!("{page}/translations"), body, &ANN).await;
    s.say(&page, json!({ "body": "english" }), &ANN).await;
    let german = format!("{page}/comments?locale=de");
    s.ok(Method::POST, &german, Some(json!({ "body": "deutsch" })), &ANN)
        .await;
    for (uri, text) in [
        (format!("{page}/comments?locale=en"), "english"),
        (german.clone(), "deutsch"),
    ] {
        let list = s.ok(Method::GET, &uri, None, &ANN).await;
        assert_eq!(texts(&list["items"][0]), [text]);
        assert_eq!(list["open"], 1);
    }
    // The first language's version goes; what is said about the other stays with it.
    s.ok(Method::DELETE, &format!("{page}?locale=en"), None, &ANN).await;
    let list = s.ok(Method::GET, &german, None, &ANN).await;
    assert_eq!(texts(&list["items"][0]), ["deutsch"]);
}

#[tokio::test]
async fn singletons_take_comments_once_they_are_saved() {
    let s = site().await;
    let settings = "/admin/api/singletons/settings";
    assert_eq!(s.refused(settings, json!({ "body": "x" }), &VIC).await.0, 404);
    let body = json!({ "data": { "site_title": "S" } });
    s.ok(Method::PUT, settings, Some(body), &ADMIN).await;
    let t = s
        .say(settings, json!({ "body": "shorter?", "field": "site_title" }), &VIC)
        .await;
    let one = format!("{settings}/comments/{}", id(&t));
    s.ok(Method::PATCH, &one, Some(json!({ "resolved": true })), &ADMIN)
        .await;
    assert_eq!(s.list(settings, &VIC).await["resolved"], 1);
    s.ok(Method::DELETE, &one, None, &VIC).await;
}

#[tokio::test]
async fn who_wrote_it_is_forgotten_with_the_person() {
    let s = site().await;
    let page = s.entry("pages", "Plan", &ADMIN).await;
    let t = s.say(&page, json!({ "body": "mine" }), &ANN).await;
    let one = format!("{page}/comments/{}", id(&t));
    s.ok(Method::PATCH, &one, Some(json!({ "resolved": true })), &ANN).await;
    s.cms.delete_user("ann").await.unwrap();
    let t = s.list(&page, &ADMIN).await["items"][0].clone();
    assert_eq!(texts(&t), ["mine"]);
    for (v, k) in [
        (&t["comments"][0], "created_by"),
        (&t["comments"][0], "by_name"),
        (&t, "resolved_by"),
        (&t, "resolved_by_name"),
    ] {
        assert_eq!(v[k], Value::Null, "{k}");
    }
    assert!(t["resolved_at"].is_string());
}

#[tokio::test]
async fn an_agent_reads_and_answers_but_is_not_the_person() {
    let s = site().await;
    let page = s.entry("pages", "Plan", &ADMIN).await;
    let who = limited(&s.app, "kim", "editor", &["pages"]).await;
    s.ok(Method::GET, "/admin/api/me", None, &who).await;
    let users = s.ok(Method::GET, "/admin/api/users", None, &ADMIN).await;
    let row = users["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["subject"] == "kim")
        .unwrap();
    let (_, key) = s
        .cms
        .create_personal_api_key(row["id"].as_str().unwrap(), "agent", vec!["draft:*".into()])
        .await
        .unwrap();
    let bearer = format!("Bearer {key}");
    let agent = [("authorization", bearer.as_str())];
    let comments = format!("{page}/comments");
    let person = s
        .ok(Method::POST, &comments, Some(json!({ "body": "by hand" })), &who)
        .await;
    let body = Some(json!({ "body": "by machine" }));
    let machine = s.ok(Method::POST, &comments, body, &agent).await;
    assert_eq!(machine["comments"][0]["agent"], true);
    assert_eq!(
        machine["comments"][0]["created_by"],
        person["comments"][0]["created_by"]
    );
    let seen = s.ok(Method::GET, &comments, None, &agent).await;
    let can: Vec<_> = seen["items"].as_array().unwrap().iter().collect();
    for t in can {
        let own = t["id"] == machine["id"];
        assert_eq!(t["can_resolve"], own);
        assert_eq!(t["comments"][0]["can_edit"], own);
        assert_eq!(t["comments"][0]["can_delete"], own);
    }
    let edit = Some(json!({ "body": "x" }));
    let (theirs, its) = (
        format!("{comments}/{}", id(&person)),
        format!("{comments}/{}", id(&machine)),
    );
    assert_eq!(s.call(Method::PATCH, &theirs, edit.clone(), &agent).await.0, 403);
    s.ok(Method::PATCH, &its, edit, &who).await;
}

#[tokio::test]
async fn comments_follow_a_renamed_field() {
    let s = site().await;
    let def = json!({
        "label": "Shows", "kind": "collection", "title_field": "title",
        "fields": { "title": { "type": "string", "required": true }, "venue": { "type": "string" } },
    });
    let shows = "/admin/api/models/shows";
    s.ok(Method::PUT, shows, Some(def.clone()), &ADMIN).await;
    let show = s.entry("shows", "Gig", &ADMIN).await;
    s.say(&show, json!({ "body": "where?", "field": "venue" }), &ADMIN)
        .await;
    let mut new = def;
    new["fields"] = json!({ "title": { "type": "string", "required": true }, "place": { "type": "string" } });
    new["migrate"] = json!({ "rename": { "venue": "place" } });
    s.ok(Method::PUT, shows, Some(new), &ADMIN).await;
    assert_eq!(s.list(&show, &ADMIN).await["items"][0]["field"], "place");
}

#[tokio::test]
async fn keys_without_a_person_sign_with_their_name() {
    let s = site().await;
    let page = s.entry("pages", "Plan", &ADMIN).await;
    let (_, key) = s
        .cms
        .create_api_key("Reviewer", vec!["draft:pages".into()])
        .await
        .unwrap();
    let bearer = format!("Bearer {key}");
    let agent = [("authorization", bearer.as_str())];
    let body = Some(json!({ "body": "typo" }));
    let r = send(&s.app, Method::POST, &format!("{page}/comments"), body, &agent).await;
    assert_eq!(r.status, StatusCode::CREATED);
    let to = r.headers["location"].to_str().unwrap();
    assert!(to.contains("/comments/"), "{to}");
    assert_eq!(r.body["comments"][0]["by_name"], "Reviewer");
}

/// Saves the entry's `body` and returns its new revision.
async fn write(s: &Site, entry: &str, rev: i64, body: &str) -> i64 {
    let rev = rev.to_string();
    let with = [ANN[0], ANN[1], ("if-match", rev.as_str())];
    let data = Some(json!({ "data": { "title": "Plan", "body": body } }));
    s.ok(Method::PATCH, entry, data, &with).await["rev"].as_i64().unwrap()
}

/// What the passage of a thread says in `text` by now.
fn there(thread: &Value, of: &str, text: &str) -> Option<String> {
    let at = &thread["passage"][of];
    let (from, to) = (at["from"].as_u64()? as usize, at["to"].as_u64()? as usize);
    let units: Vec<u16> = text.encode_utf16().collect();
    Some(String::from_utf16(&units[from..to]).unwrap())
}

#[tokio::test]
async fn a_passage_follows_its_words() {
    let s = site().await;
    let page = s.entry("notes", "Plan", &ANN).await;
    let first = "😀 We open on Monday. Bring tea, or more tea.";
    let rev = write(&s, &page, 1, first).await;
    let about = |quote: &str| json!({ "body": "why?", "field": "body", "passage": { "quote": quote } });
    let t = s.say(&page, about("open on Monday"), &VIC).await;
    assert_eq!(t["passage"]["quote"], "open on Monday");
    assert_eq!(t["passage"]["draft"], json!({ "from": 6, "to": 20 }));
    assert!(t["passage"]["published"].is_null());
    assert!(s.say(&page, json!({ "body": "x", "field": "body" }), &VIC).await["passage"].is_null());
    let twice = json!({ "body": "why?", "field": "body", "passage": { "quote": "tea", "from": 41 } });
    let tea = s.say(&page, twice, &VIC).await;
    assert_eq!(tea["passage"]["draft"]["from"], 41);

    // Changed twice: the revision it was written on is kept for it, where others are not.
    s.publish(&page, &rev.to_string(), &ADMIN).await;
    let second = "First of all: we open again on Monday. Bring tea, or more tea.";
    let rev = write(&s, &page, rev, second).await;
    let rev = write(&s, &page, rev, second).await;
    let list = s.list(&page, &ANN).await;
    let t = &list["items"][0];
    assert_eq!(there(t, "draft", second).as_deref(), Some("open again on Monday"));
    assert_eq!(there(t, "published", first).as_deref(), Some("open on Monday"));
    assert_eq!(there(&list["items"][2], "draft", second).as_deref(), Some("tea"));
    assert_eq!(list["items"][2]["passage"]["draft"]["from"], 58);

    // Gone with its words, and back with them.
    let rev = write(&s, &page, rev, "Nothing is decided. Bring tea.").await;
    let t = &s.list(&page, &ANN).await["items"][0];
    assert!(t["passage"]["draft"].is_null());
    assert_eq!(t["passage"]["quote"], "open on Monday");
    write(&s, &page, rev, first).await;
    let t = &s.list(&page, &ANN).await["items"][0];
    assert_eq!(there(t, "draft", first).as_deref(), Some("open on Monday"));
    // An answer is about what the thread is about.
    let answer = s.say(&page, json!({ "body": "so", "thread": t["id"] }), &ANN).await;
    assert_eq!(answer["passage"], t["passage"]);
}

#[tokio::test]
async fn a_passage_of_a_draft_keeps_its_revision() {
    let s = site().await;
    let page = s.entry("notes", "Plan", &ANN).await;
    let mut rev = write(&s, &page, 1, "We open on Monday at nine.").await;
    let about = json!({ "body": "why?", "field": "body", "passage": { "quote": "Monday" } });
    s.say(&page, about, &ANN).await;
    for text in [
        "We all open on Monday at ten.",
        "They open late on Monday, at ten.",
        "Late on Monday, or never.",
    ] {
        rev = write(&s, &page, rev, text).await;
        let list = s.list(&page, &ANN).await;
        assert_eq!(there(&list["items"][0], "draft", text).as_deref(), Some("Monday"));
    }
    let revs = s.ok(Method::GET, &format!("{page}/revisions"), None, &ANN).await;
    let revs: Vec<_> = revs["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["rev"].as_i64().unwrap())
        .collect();
    assert_eq!(revs, [5, 2]);
    // Out of the trash, too.
    s.ok(Method::DELETE, &page, None, &ANN).await;
    let trash = "/admin/api/collections/notes/trash";
    let item = id(&s.ok(Method::GET, trash, None, &ANN).await["items"][0]);
    s.ok(Method::POST, &format!("{trash}/{item}/restore"), None, &ANN).await;
    let list = s.list(&page, &ANN).await;
    assert_eq!(
        there(&list["items"][0], "draft", "Late on Monday, or never.").as_deref(),
        Some("Monday")
    );
}

#[tokio::test]
async fn a_passage_has_to_be_there() {
    let s = site().await;
    let page = s.entry("notes", "Plan", &ANN).await;
    write(&s, &page, 1, "tea and tea").await;
    let long = "x".repeat(5001);
    let code = |r: &Value| r["errors"][0]["code"].as_str().unwrap_or("").to_owned();
    for (field, passage, path, said) in [
        ("body", json!({ "quote": "coffee" }), "/passage", "passage_not_found"),
        ("body", json!({ "quote": "tea" }), "/passage", "passage_ambiguous"),
        (
            "body",
            json!({ "quote": "tea", "from": 1 }),
            "/passage",
            "passage_ambiguous",
        ),
        ("body", json!({ "quote": " " }), "/passage/quote", ""),
        ("body", json!({ "quote": long }), "/passage/quote", "maxLength"),
        ("tags", json!({ "quote": "tea" }), "/passage", "passage_not_found"),
    ] {
        let body = json!({ "body": "why?", "field": field, "passage": passage });
        let (status, r) = s.refused(&page, body, &ANN).await;
        assert_eq!((status, r["errors"][0]["path"].as_str().unwrap()), (422, path), "{r}");
        assert_eq!(code(&r), said);
    }
    let (status, r) = s
        .refused(&page, json!({ "body": "why?", "passage": { "quote": "tea" } }), &ANN)
        .await;
    assert_eq!((status, code(&r).as_str()), (422, "required"));
    let t = s.say(&page, json!({ "body": "a" }), &ANN).await;
    let body = json!({ "body": "why?", "thread": t["id"], "passage": { "quote": "and" } });
    assert_eq!(s.refused(&page, body, &ANN).await.0, 422);
    assert_eq!(s.list(&page, &ANN).await["open"], 1);

    let sealed = s.entry("sealed", "1.abc", &ANN).await;
    let body = json!({ "body": "1.abc", "field": "title", "passage": { "quote": "1.abc" } });
    assert_eq!(code(&s.refused(&sealed, body, &ANN).await.1), "pattern");
}

#[tokio::test]
async fn who_sees_no_drafts_hears_nothing_of_them_from_a_passage() {
    let s = site().await;
    let space = s.cms.create_space("Team", "ann", None).await.unwrap().id;
    s.cms
        .add_space_member(&space, "vic", None, SpaceRole::Viewer, "ann")
        .await
        .unwrap();
    let entries = format!("/admin/api/spaces/{space}/collections/wiki/entries");
    let body = json!({ "data": { "title": "Plan for Monday" } });
    let page = format!(
        "{entries}/{}",
        id(&s.ok(Method::POST, &entries, Some(body), &ANN).await)
    );
    s.publish(&page, "1", &ANN).await;
    let with = [ANN[0], ANN[1], ("if-match", "1")];
    let edit = Some(json!({ "data": { "title": "Secret plan for Monday" } }));
    s.ok(Method::PATCH, &page, edit, &with).await;
    let about = |quote: &str| json!({ "body": "why?", "field": "title", "passage": { "quote": quote } });
    let (status, r) = s.refused(&page, about("Secret"), &VIC).await;
    assert_eq!(
        (status, r["errors"][0]["code"].as_str()),
        (422, Some("passage_not_found"))
    );
    let t = s.say(&page, about("Monday"), &VIC).await;
    assert_eq!(t["passage"]["published"], json!({ "from": 9, "to": 15 }));
    assert!(t["passage"]["draft"].is_null());
    let list = s.list(&page, &ANN).await;
    assert_eq!(list["items"][0]["passage"]["draft"], json!({ "from": 16, "to": 22 }));
}

#[tokio::test]
async fn a_suggestion_is_applied_by_who_may_save() {
    let s = site().await;
    let page = s.entry("notes", "Plan", &ANN).await;
    let text = "We open on Monday. Bring tea.";
    let rev = write(&s, &page, 1, text).await;
    s.publish(&page, &rev.to_string(), &ADMIN).await;
    let better = json!({ "body": "Later", "field": "body", "passage": { "quote": "on Monday" }, "suggestion": "on **Tuesday**" });
    let t = s.say(&page, better, &VIC).await;
    assert_eq!(
        t["suggestion"],
        json!({ "text": "on **Tuesday**", "applied_at": null, "fits": true, "can_apply": false })
    );
    let apply = format!("{page}/comments/{}/apply", id(&t));
    assert_eq!(s.call(Method::POST, &apply, None, &VIC).await.0, 403);
    assert_eq!(s.call(Method::POST, &apply, None, &BEN).await.0, 403);
    assert_eq!(s.list(&page, &ANN).await["items"][0]["suggestion"]["can_apply"], true);
    let t = s.ok(Method::POST, &apply, None, &ANN).await;
    assert_eq!(t["resolved_by"], "ann");
    assert!(t["suggestion"]["applied_at"].is_string());
    assert_eq!(t["suggestion"]["can_apply"], false);
    let e = s.ok(Method::GET, &page, None, &ANN).await;
    assert_eq!(e["data"]["body"], "We open on **Tuesday**. Bring tea.");
    assert_eq!(
        (&e["rev"], &e["changed"]),
        (&json!(rev + 1), &json!(true)),
        "only the draft"
    );

    // Not twice, and not when it was resolved without it.
    let (status, body) = s.call(Method::POST, &apply, None, &ANN).await;
    assert_eq!((status, &body["code"]), (409, &json!("resolved")));
    let open = Some(json!({ "resolved": false }));
    s.ok(Method::PATCH, &format!("{page}/comments/{}", id(&t)), open, &ANN)
        .await;
    let (status, body) = s.call(Method::POST, &apply, None, &ANN).await;
    assert_eq!((status, &body["code"]), (409, &json!("passage_changed")));
}

#[tokio::test]
async fn a_suggestion_fits_only_the_words_it_was_made_for() {
    let s = site().await;
    let page = s.entry("notes", "Plan", &ANN).await;
    let rev = write(&s, &page, 1, "We open on Monday morning at nine. Bring tea.").await;
    let about = |quote: &str, to: &str| json!({ "body": "?", "field": "body", "passage": { "quote": quote }, "suggestion": to });
    let t = s.say(&page, about("on Monday morning at nine", "at noon"), &ANN).await;
    let tea = s.say(&page, about(" Bring tea.", ""), &ANN).await;
    // The passage is still there, but it says something else.
    write(&s, &page, rev, "We open on Monday morning at ten. Bring tea.").await;
    let list = s.list(&page, &ANN).await;
    assert!(list["items"][0]["passage"]["draft"].is_object());
    assert_eq!(list["items"][0]["suggestion"]["fits"], false);
    let apply = |t: &Value| format!("{page}/comments/{}/apply", id(t));
    let (status, body) = s.call(Method::POST, &apply(&t), None, &ANN).await;
    assert_eq!((status, &body["code"]), (409, &json!("passage_changed")));
    // Elsewhere, and empty: that takes the words out.
    s.ok(Method::POST, &apply(&tea), None, &ANN).await;
    let e = s.ok(Method::GET, &page, None, &ANN).await;
    assert_eq!(e["data"]["body"], "We open on Monday morning at ten.");

    let comments = format!("{page}/comments");
    for (body, code) in [
        (about("We open", "We open"), "same"),
        (json!({ "body": "?", "field": "body", "suggestion": "x" }), "required"),
        (about("We open", &"x".repeat(10_001)), "maxLength"),
    ] {
        let (status, r) = s.call(Method::POST, &comments, Some(body), &ANN).await;
        assert_eq!((status, &r["errors"][0]["code"]), (422, &json!(code)), "{r}");
        assert_eq!(r["errors"][0]["path"], "/suggestion");
    }
    let plain = s.say(&page, json!({ "body": "?" }), &ANN).await;
    assert!(plain["suggestion"].is_null());
    let (status, body) = s.call(Method::POST, &apply(&plain), None, &ANN).await;
    assert_eq!((status, &body["code"]), (409, &json!("no_suggestion")));
}

#[tokio::test]
async fn a_suggestion_credits_its_writer_and_goes_with_the_comment() {
    let s = site().await;
    let settings = "/admin/api/singletons/settings";
    let title = Some(json!({ "data": { "site_title": "Tee house" } }));
    s.ok(Method::PUT, settings, title, &ADMIN).await;
    let fix = json!({ "body": "Typo", "field": "site_title", "passage": { "quote": "Tee" }, "suggestion": "Tea" });
    let t = s.say(settings, fix, &VIC).await;
    s.ok(
        Method::POST,
        &format!("{settings}/comments/{}/apply", id(&t)),
        None,
        &ADMIN,
    )
    .await;
    let e = s.ok(Method::GET, settings, None, &ADMIN).await;
    assert_eq!(e["data"]["site_title"], "Tea house");

    let page = s.entry("notes", "Plan", &ANN).await;
    write(&s, &page, 1, "Bring tee.").await;
    let (_, key) = s
        .cms
        .create_api_key("Reviewer", vec!["comment:notes".into()])
        .await
        .unwrap();
    let bearer = format!("Bearer {key}");
    let agent = [("authorization", bearer.as_str())];
    let fix = json!({ "body": "Typo", "field": "body", "passage": { "quote": "tee" }, "suggestion": "tea" });
    let uri = format!("{page}/comments");
    let t = s.ok(Method::POST, &uri, Some(fix.clone()), &agent).await;
    let apply = format!("{uri}/{}/apply", id(&t));
    assert_eq!(s.call(Method::POST, &apply, None, &agent).await.0, 403);
    s.ok(Method::POST, &apply, None, &ANN).await;
    let revs = s.ok(Method::GET, &format!("{page}/revisions"), None, &ANN).await;
    assert_eq!(revs["items"][0]["also_by"], json!(["Reviewer"]));

    // With its text goes what it suggested, also when answers keep its place.
    let mut again = fix;
    again["passage"] = json!({ "quote": "tea" });
    again["suggestion"] = json!("coffee");
    let t = s.ok(Method::POST, &uri, Some(again), &ANN).await;
    s.say(&page, json!({ "body": "No", "thread": t["id"] }), &BEN).await;
    s.ok(Method::DELETE, &format!("{uri}/{}", id(&t)), None, &ANN).await;
    let list = s.list(&page, &ANN).await;
    let left = list["items"].as_array().unwrap().iter().find(|x| x["id"] == t["id"]);
    assert!(left.unwrap()["suggestion"].is_null());
}
