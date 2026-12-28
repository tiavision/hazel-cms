//! The MCP tools that write drafts: who may use them, and that readers see nothing of it before a person
//! publishes.

mod common;

use axum::Router;
use common::*;
use http::{Method, StatusCode};
use serde_json::{Value, json};

const PAGES: &str = "/admin/api/collections/pages/entries";
const DOCS: &str = "/admin/api/collections/docs/entries";
const EDITOR: &[(&str, &str)] = &[("x-test-role", "editor")];
const ANON: &[(&str, &str)] = &[("x-test-anonymous", "1")];

const DOCS_MODEL: &str = r#"
kind: tree
title_field: title
slug_field: slug
localized: true
fields:
  title: { type: string, minLength: 1, required: true }
  slug: { type: string }
  body: { type: string, x-cms-widget: markdown }
  owner: { type: string, x-cms-localized: false }
"#;

const NOTES_MODEL: &str = r#"
kind: tree
personal: true
title_field: title
slug_field: slug
fields:
  title: { type: string, minLength: 1, required: true }
  slug: { type: string }
  body: { type: string, x-cms-widget: markdown }
"#;

struct Setup {
    cms: hazel_cms::Cms,
    app: Router,
    _dir: tempfile::TempDir,
}

async fn setup_with(write: bool) -> Setup {
    let dir = tempfile::tempdir().unwrap();
    let file = |name: &str| std::fs::read_to_string(models_dir().join(format!("{name}.yaml"))).unwrap();
    let cms = hazel_cms::Cms::builder()
        .models(vec![
            hazel_cms::Model::from_yaml("pages", &file("pages")).unwrap(),
            hazel_cms::Model::from_yaml("settings", &file("settings")).unwrap(),
            hazel_cms::Model::from_yaml("docs", DOCS_MODEL).unwrap(),
            hazel_cms::Model::from_yaml("notes", NOTES_MODEL).unwrap(),
        ])
        .locales(["en", "de"])
        .base_path("/cms")
        .public_url("https://cms.example.com")
        .database(hazel_cms::Database::path(dir.path().join("cms.db")))
        .identity(TestIdentity)
        .mcp(true)
        .mcp_write_drafts(write)
        .build()
        .await
        .unwrap();
    let app = cms.router();
    Setup { cms, app, _dir: dir }
}

async fn setup() -> Setup {
    setup_with(true).await
}

async fn rpc(app: &Router, method: &str, params: Value, who: &[(&str, &str)]) -> Value {
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
    let r = send(app, Method::POST, "/mcp", Some(body), who).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    r.body
}

/// Calls a tool, on `pages` unless `args` names a collection: (isError, text, structuredContent).
async fn call(app: &Router, tool: &str, mut args: Value, who: &[(&str, &str)]) -> (bool, String, Value) {
    if args.get("collection").is_none() {
        args["collection"] = json!("pages");
    }
    let r = rpc(app, "tools/call", json!({ "name": tool, "arguments": args }), who).await;
    let res = &r["result"];
    (
        res["isError"].as_bool().unwrap_or_else(|| panic!("{r}")),
        res["content"][0]["text"].as_str().unwrap().to_owned(),
        res["structuredContent"].clone(),
    )
}

async fn done(app: &Router, tool: &str, args: Value, who: &[(&str, &str)]) -> Value {
    let (err, text, out) = call(app, tool, args, who).await;
    assert!(!err, "{text}");
    out
}

async fn refused(app: &Router, tool: &str, args: Value, who: &[(&str, &str)]) -> String {
    let (err, text, _) = call(app, tool, args, who).await;
    assert!(err, "{text}");
    text
}

async fn tool_names(app: &Router, who: &[(&str, &str)]) -> Vec<String> {
    rpc(app, "tools/list", json!({}), who).await["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect()
}

async fn publish(app: &Router, entries: &str, id: &str, query: &str) {
    let r = post(app, &format!("{entries}/{id}/publish{query}"), json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

#[tokio::test]
async fn an_agent_writes_drafts_and_a_person_publishes() {
    let s = setup().await;
    let guides = done(
        &s.app,
        "create_page",
        json!({ "data": { "title": "Guides", "body": "Start here." }, "message": "First page" }),
        EDITOR,
    )
    .await;
    assert_eq!(
        (&guides["path"], &guides["status"]),
        (&json!("guides"), &json!("draft"))
    );
    let id = guides["id"].as_str().unwrap().to_owned();
    assert_eq!(
        guides["edit_url"],
        format!("https://cms.example.com/cms/admin/c/pages/{id}")
    );
    // Below a page, named by its path or its id; a link by title becomes one by id.
    for (title, parent) in [("Setup", "guides"), ("Usage", id.as_str())] {
        let args =
            json!({ "parent": parent, "type": "page", "data": { "title": title, "body": "Back to [[Guides]]." } });
        let out = done(&s.app, "create_page", args, EDITOR).await;
        assert_eq!(out["path"], format!("guides/{}", title.to_lowercase()));
        assert_eq!(out["parent_id"], id.as_str());
    }
    let (_, text, _) = call(
        &s.app,
        "get_page",
        json!({ "path": "guides/setup", "drafts": true }),
        EDITOR,
    )
    .await;
    assert!(
        text.contains(&format!("(entry:{id}")) && text.contains("- rev: 1"),
        "{text}"
    );
    // Nobody who reads sees any of it.
    let (_, text, _) = call(&s.app, "tree", json!({}), ANON).await;
    assert_eq!(text, "No pages.");

    publish(&s.app, PAGES, &id, "").await;
    let page = get(&s.app, &format!("{PAGES}/{id}")).await.body;
    let args = json!({
        "path": "guides", "rev": page["rev"], "message": "Shorter",
        "data": { "summary": "All of them" },
        "edits": [{ "old_text": "Start here", "new_text": "Begin" }, { "field": "body", "old_text": "Begin.", "new_text": "Begin now." }],
    });
    let out = done(&s.app, "update_page", args, EDITOR).await;
    assert_eq!((&out["status"], &out["changed"]), (&json!("published"), &json!(true)));
    let page = get(&s.app, &format!("{PAGES}/{id}")).await.body;
    assert_eq!(page["data"]["body"], "Begin now.");
    assert_eq!(page["data"]["summary"], "All of them");
    assert_eq!(page["data"]["title"], "Guides", "the other fields stay");
    let (_, text, _) = call(&s.app, "get_page", json!({ "id": id }), ANON).await;
    assert!(text.contains("Start here.") && !text.contains("All of them"), "{text}");
    let history = get(&s.app, &format!("{PAGES}/{id}/revisions")).await.body;
    assert_eq!(history["items"][0]["message"], "Shorter", "{history}");

    publish(&s.app, PAGES, &id, "").await;
    let (_, text, _) = call(&s.app, "get_page", json!({ "id": id }), ANON).await;
    assert!(text.contains("Begin now."), "{text}");
}

#[tokio::test]
async fn nothing_is_overwritten_unread() {
    let s = setup().await;
    let args = json!({ "data": { "title": "Page", "body": "one two one" } });
    let page = done(&s.app, "create_page", args, EDITOR).await;
    let id = page["id"].as_str().unwrap();
    let uri = format!("{PAGES}/{id}");
    let r = send(
        &s.app,
        Method::PATCH,
        &uri,
        Some(json!({ "data": { "summary": "by a person" } })),
        &[],
    )
    .await;
    assert_eq!(r.body["rev"], 2);

    let text = refused(
        &s.app,
        "update_page",
        json!({ "id": id, "rev": 1, "data": { "body": "x" } }),
        EDITOR,
    )
    .await;
    assert!(text.starts_with("conflict") && text.contains("rev 2"), "{text}");
    let text = refused(
        &s.app,
        "update_page",
        json!({ "id": id, "data": { "body": "x" } }),
        EDITOR,
    )
    .await;
    assert!(text.contains("rev"), "{text}");
    // An edit has to fit in one place, and one that does not fit undoes the others.
    for (edits, why) in [
        (json!([{ "old_text": "one", "new_text": "1" }]), "2 times"),
        (
            json!([{ "old_text": "two", "new_text": "2" }, { "old_text": "three", "new_text": "3" }]),
            "edit 2: its `old_text` is not in `body`",
        ),
        (
            json!([{ "field": "tags", "old_text": "a", "new_text": "b" }]),
            "no text to change",
        ),
        (json!([{ "old_text": "", "new_text": "b" }]), "invalid arguments"),
    ] {
        let text = refused(
            &s.app,
            "update_page",
            json!({ "id": id, "rev": 2, "edits": edits }),
            EDITOR,
        )
        .await;
        assert!(text.contains(why), "{text}");
    }
    for (args, why) in [
        (json!({ "rev": 2 }), "nothing to change"),
        (json!({ "rev": 2, "data": { "title": "" } }), "/data/title"),
        (json!({ "rev": 2, "data": { "nope": 1 } }), "nope"),
        (json!({ "rev": 2, "parent": "no/such" }), "not found"),
        (json!({ "rev": 2, "parent": id }), "below itself"),
        (json!({ "rev": 2, "type": "nope" }), "/type"),
        (
            json!({ "rev": 2, "data": { "body": "x" }, "edits": [{ "old_text": "two", "new_text": "2" }] }),
            "use one of the two",
        ),
    ] {
        let mut args = args;
        args["id"] = json!(id);
        let text = refused(&s.app, "update_page", args, EDITOR).await;
        assert!(text.contains(why), "{why}: {text}");
    }
    let now = get(&s.app, &uri).await.body;
    assert_eq!((&now["rev"], &now["data"]["body"]), (&json!(2), &json!("one two one")));
}

#[tokio::test]
async fn nothing_goes_online_by_itself() {
    let s = setup().await;
    let make = |title: &'static str| {
        let app = s.app.clone();
        async move {
            let args = json!({ "data": { "title": title, "body": "text" } });
            done(&app, "create_page", args, EDITOR).await["id"]
                .as_str()
                .unwrap()
                .to_owned()
        }
    };
    let (a, b) = (make("A").await, make("B").await);
    // A draft may move, a published page may not: its order among its siblings would change at once.
    let out = done(
        &s.app,
        "update_page",
        json!({ "id": b, "rev": 1, "parent": "a" }),
        EDITOR,
    )
    .await;
    assert_eq!(out["path"], "a/b");
    let out = done(
        &s.app,
        "update_page",
        json!({ "id": b, "rev": out["rev"], "parent": null }),
        EDITOR,
    )
    .await;
    assert_eq!(out["path"], "b");
    publish(&s.app, PAGES, &a, "").await;
    publish(&s.app, PAGES, &b, "").await;
    let rev = get(&s.app, &format!("{PAGES}/{b}")).await.body["rev"].clone();
    let text = refused(
        &s.app,
        "update_page",
        json!({ "id": b, "rev": rev, "parent": "a" }),
        EDITOR,
    )
    .await;
    assert!(text.contains("moved by a person"), "{text}");
    // Naming the parent it has is no move.
    done(
        &s.app,
        "update_page",
        json!({ "id": b, "rev": rev, "parent": null, "data": { "body": "new" } }),
        EDITOR,
    )
    .await;

    // A scheduled draft would be published with the change in it.
    let r = send(
        &s.app,
        Method::PUT,
        &format!("{PAGES}/{a}/schedule"),
        Some(json!({ "publish_at": "2999-01-01T00:00:00Z" })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let args = json!({ "id": a, "rev": r.body["rev"], "data": { "body": "unseen" } });
    let text = refused(&s.app, "update_page", args, EDITOR).await;
    assert!(text.contains("scheduled"), "{text}");
    assert_eq!(get(&s.app, &format!("{PAGES}/{a}")).await.body["data"]["body"], "text");
    // There is no tool to publish or delete with, and settings stay with people.
    for tool in ["publish_page", "delete_page"] {
        let r = rpc(
            &s.app,
            "tools/call",
            json!({ "name": tool, "arguments": { "id": a } }),
            EDITOR,
        )
        .await;
        assert_eq!(r["error"]["code"], -32602, "{r}");
    }
    let args = json!({ "collection": "settings", "data": { "site_title": "x" } });
    refused(&s.app, "create_page", args, EDITOR).await;
}

#[tokio::test]
async fn languages() {
    let s = setup().await;
    let args = json!({ "collection": "docs", "data": { "title": "Hello", "body": "Text", "owner": "ann" } });
    let page = done(&s.app, "create_page", args, EDITOR).await;
    let id = page["id"].as_str().unwrap();
    assert_eq!(page["locale"], "en");
    // Without a German version there is nothing to change; the English one is not taken instead.
    let german =
        |rev: Value, data: Value| json!({ "collection": "docs", "id": id, "locale": "de", "rev": rev, "data": data });
    let text = refused(
        &s.app,
        "update_page",
        german(json!(1), json!({ "title": "Hallo" })),
        EDITOR,
    )
    .await;
    assert!(text.contains("no `de` version"), "{text}");
    let args = json!({ "collection": "docs", "path": "hello", "locale": "de" });
    let de = done(&s.app, "start_translation", args.clone(), EDITOR).await;
    assert_eq!((&de["locale"], &de["title"]), (&json!("de"), &json!("Hello")));
    assert!(
        de["edit_url"].as_str().unwrap().ends_with(&format!("{id}?locale=de")),
        "{de}"
    );
    refused(&s.app, "start_translation", args, EDITOR).await;
    let de = done(
        &s.app,
        "update_page",
        german(de["rev"].clone(), json!({ "title": "Hallo", "slug": "hallo" })),
        EDITOR,
    )
    .await;
    assert_eq!((&de["title"], &de["path"]), (&json!("Hallo"), &json!("hallo")));
    let en = get(&s.app, &format!("{DOCS}/{id}?locale=en")).await.body;
    assert_eq!(en["data"]["title"], "Hello");

    // The English version is scheduled: German fields may change, but not one that both share.
    let r = send(
        &s.app,
        Method::PUT,
        &format!("{DOCS}/{id}/schedule?locale=en"),
        Some(json!({ "publish_at": "2999-01-01T00:00:00Z" })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let de = done(
        &s.app,
        "update_page",
        german(de["rev"].clone(), json!({ "body": "Text!" })),
        EDITOR,
    )
    .await;
    let text = refused(
        &s.app,
        "update_page",
        german(de["rev"].clone(), json!({ "owner": "eve" })),
        EDITOR,
    )
    .await;
    assert!(text.contains("scheduled"), "{text}");
    // Published in one language, the page stays in its place in all.
    publish(&s.app, DOCS, id, "?locale=en").await;
    done(
        &s.app,
        "create_page",
        json!({ "collection": "docs", "data": { "title": "Other" } }),
        EDITOR,
    )
    .await;
    let mut args = german(de["rev"].clone(), json!({}));
    args["parent"] = json!("other");
    let text = refused(&s.app, "update_page", args, EDITOR).await;
    assert!(text.contains("moved by a person"), "{text}");
}

#[tokio::test]
async fn who_may_write() {
    let s = setup().await;
    let write = ["create_page", "update_page", "start_translation"];
    let has_all = |names: &[String]| write.iter().all(|w| names.iter().any(|n| n == w));
    let has_none = |names: &[String]| !write.iter().any(|w| names.iter().any(|n| n == w));
    let new = json!({ "data": { "title": "New" } });
    let made = done(&s.app, "create_page", new.clone(), EDITOR).await;
    let id = made["id"].as_str().unwrap();
    let change = json!({ "id": id, "rev": 1, "data": { "title": "Changed" } });

    // API keys, by their scopes.
    let mut keys = Vec::new();
    for scopes in [
        vec!["read:public"],
        vec!["read:drafts"],
        vec!["write:media"],
        vec!["write:docs"],
        vec!["write:pages"],
        vec!["draft:pages"],
    ] {
        let scopes: Vec<String> = scopes.into_iter().map(str::to_owned).collect();
        let (_, key) = s.cms.create_api_key("k", scopes).await.unwrap();
        keys.push(format!("Bearer {key}"));
    }
    for (i, key) in keys.iter().enumerate() {
        // As an agent calls: a key needs no X-CMS-Request header.
        let who = [("authorization", key.as_str())];
        let names = tool_names(&s.app, &who).await;
        assert!(if i < 3 { has_none(&names) } else { has_all(&names) }, "{i}: {names:?}");
        if i < 4 {
            for (tool, args) in [("create_page", &new), ("update_page", &change)] {
                let text = refused(&s.app, tool, args.clone(), &who).await;
                assert!(text.starts_with("not allowed"), "{i} {tool}: {text}");
            }
        }
    }
    let who = [("authorization", keys[4].as_str())];
    let out = done(&s.app, "create_page", json!({ "data": { "title": "By key" } }), &who).await;
    let e = get(&s.app, &format!("{PAGES}/{}", out["id"].as_str().unwrap()))
        .await
        .body;
    assert!(e["created_by"].as_str().unwrap().starts_with("key:"), "{e}");
    let text = refused(
        &s.app,
        "create_page",
        json!({ "collection": "docs", "data": { "title": "x" } }),
        &who,
    )
    .await;
    assert!(text.starts_with("not allowed"), "{text}");
    // A key belongs to nobody, so it has no personal pages.
    let text = refused(
        &s.app,
        "create_page",
        json!({ "collection": "notes", "data": { "title": "x" } }),
        &who,
    )
    .await;
    assert!(text.starts_with("not allowed"), "{text}");

    // A key for drafts only does the same, and cannot publish or delete outside of MCP either.
    let who = [("authorization", keys[5].as_str())];
    let args = json!({ "data": { "title": "By draft key" } });
    let out = done(&s.app, "create_page", args, &who).await;
    let page = format!("{PAGES}/{}", out["id"].as_str().unwrap());
    let args = json!({ "id": out["id"], "rev": out["rev"], "data": { "body": "x" } });
    done(&s.app, "update_page", args, &who).await;
    let text = refused(
        &s.app,
        "create_page",
        json!({ "collection": "docs", "data": { "title": "x" } }),
        &who,
    )
    .await;
    assert!(text.starts_with("not allowed"), "{text}");
    for (method, uri) in [
        (Method::POST, format!("{page}/publish")),
        (Method::DELETE, page.clone()),
    ] {
        let r = send(&s.app, method, &uri, None, &who).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{uri}: {}", r.body);
    }

    // Nobody signed in.
    assert!(has_none(&tool_names(&s.app, ANON).await));
    let text = refused(&s.app, "create_page", new.clone(), ANON).await;
    assert!(text.starts_with("not allowed"), "{text}");
    // An author changes their own pages only.
    let author = [("x-test-user", "ann"), ("x-test-role", "author")];
    let own = done(&s.app, "create_page", json!({ "data": { "title": "Ann's" } }), &author).await;
    done(
        &s.app,
        "update_page",
        json!({ "id": own["id"], "rev": 1, "data": { "body": "x" } }),
        &author,
    )
    .await;
    let text = refused(&s.app, "update_page", change.clone(), &author).await;
    assert!(text.starts_with("not allowed"), "{text}");
    // A viewer writes in their personal pages, which nobody else can reach.
    let viewer = [("x-test-user", "vic"), ("x-test-role", "viewer")];
    let text = refused(&s.app, "create_page", new.clone(), &viewer).await;
    assert!(text.starts_with("not allowed"), "{text}");
    let note = json!({ "collection": "notes", "data": { "title": "Mine" } });
    let note = done(&s.app, "create_page", note, &viewer).await;
    let args = json!({ "collection": "notes", "id": note["id"], "rev": 1, "data": { "title": "Hers" } });
    let text = refused(&s.app, "update_page", args, EDITOR).await;
    assert!(text.starts_with("not found"), "{text}");
    assert_eq!(get(&s.app, &format!("{PAGES}/{id}")).await.body["data"]["title"], "New");
}

/// A session or the host's sign-in rides along with a request another site makes, so writing needs the
/// header the admin API asks for.
#[tokio::test]
async fn a_signed_in_browser_needs_the_header() {
    use tower::ServiceExt;
    let s = setup().await;
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": { "name": "create_page", "arguments": { "collection": "pages", "data": { "title": "Forged" } } } });
    let req = http::Request::builder()
        .method(Method::POST)
        .uri("/mcp")
        .body(axum::body::Body::from(body.to_string()))
        .unwrap();
    let res = s.app.clone().oneshot(req).await.unwrap();
    let bytes = axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    assert!(
        text.contains("X-CMS-Request") && text.contains("\"isError\":true"),
        "{text}"
    );
    assert_eq!(get(&s.app, PAGES).await.body["items"], json!([]));
}

#[tokio::test]
async fn an_id_is_no_path() {
    let s = setup().await;
    let made = done(&s.app, "create_page", json!({ "data": { "title": "New" } }), EDITOR).await;
    let id = made["id"].as_str().unwrap();
    for odd in [
        format!("{id}/publish"),
        format!("{id}?force=true"),
        format!("../entries/{id}"),
        "%00".into(),
    ] {
        let text = refused(
            &s.app,
            "update_page",
            json!({ "id": odd, "rev": 1, "data": { "title": "x" } }),
            EDITOR,
        )
        .await;
        assert!(text.starts_with("not found"), "{odd}: {text}");
        refused(
            &s.app,
            "start_translation",
            json!({ "collection": "docs", "id": odd, "locale": "de" }),
            EDITOR,
        )
        .await;
    }
}

#[tokio::test]
async fn off_by_default() {
    let s = setup_with(false).await;
    let admin = [("x-test-role", "admin")];
    assert!(!tool_names(&s.app, &admin).await.iter().any(|n| n == "create_page"));
    let r = rpc(
        &s.app,
        "tools/call",
        json!({ "name": "create_page", "arguments": { "data": { "title": "x" } } }),
        &admin,
    )
    .await;
    assert_eq!(r["error"]["code"], -32602, "{r}");
    let about = |r: Value| r["result"]["instructions"].as_str().unwrap().contains("create_page");
    let init = json!({ "protocolVersion": "2025-06-18" });
    assert!(!about(rpc(&s.app, "initialize", init.clone(), &admin).await));
    assert!(about(rpc(&setup().await.app, "initialize", init, &admin).await));
}
