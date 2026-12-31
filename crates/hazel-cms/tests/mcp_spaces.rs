//! Agents in spaces over MCP, with an API key that acts for one person, and the files they upload.

mod common;

use axum::Router;
use axum::body::Body;
use common::*;
use hazel_cms::SpaceRole;
use http::{Method, StatusCode};
use serde_json::{Value, json};
use tower::ServiceExt;

const MODEL: &str = "
kind: tree
title_field: title
slug_field: slug
fields:
  title: { type: string, required: true }
  slug: { type: string }
  body: { type: string, x-cms-widget: markdown, x-cms-search: true }
  cover: { type: string, x-cms-media: 'image/*' }
";

struct Setup {
    cms: hazel_cms::Cms,
    app: Router,
    _dir: tempfile::TempDir,
}

/// Ann is an editor of the space Team and reads in Board; Ben owns both, and one Ann is not in.
struct Spaces {
    team: String,
    board: String,
    secret: String,
}

const ANN: [(&str, &str); 2] = [("x-test-user", "ann"), ("x-test-role", "table")];
const BEN: [(&str, &str); 2] = [("x-test-user", "ben"), ("x-test-role", "viewer")];

async fn setup() -> (Setup, Spaces) {
    let dir = tempfile::tempdir().unwrap();
    let cms = hazel_cms::Cms::builder()
        .models(vec![
            hazel_cms::Model::from_yaml("pages", &format!("{MODEL}\npublic: true\n")).unwrap(),
            hazel_cms::Model::from_yaml("wiki", &format!("{MODEL}\nspaces: true\n")).unwrap(),
        ])
        .public_url("https://cms.example.com")
        .database(hazel_cms::Database::path(dir.path().join("cms.db")))
        .media(hazel_cms::Media::fs(dir.path().join("media")))
        .identity(TestIdentity)
        .mcp(true)
        .mcp_write_drafts(true)
        .build()
        .await
        .unwrap();
    let app = cms.router();
    set_role(&app, Some("author")).await;
    let mut ids = vec![];
    for (name, ann) in [
        ("Team", Some(SpaceRole::Editor)),
        ("Board", Some(SpaceRole::Viewer)),
        ("Secret", None),
    ] {
        let id = cms.create_space(name, "ben", None).await.unwrap().id;
        if let Some(role) = ann {
            cms.add_space_member(&id, "ann", Some("Ann"), role, "ben")
                .await
                .unwrap();
        }
        ids.push(id);
    }
    let [team, board, secret] = ids.try_into().unwrap();
    (Setup { cms, app, _dir: dir }, Spaces { team, board, secret })
}

async fn ann_row(app: &Router) -> String {
    send(app, Method::GET, "/admin/api/me", None, &ANN).await;
    let users = get(app, "/admin/api/users").await.body;
    let ann = users["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["subject"] == "ann");
    ann.unwrap()["id"].as_str().unwrap().to_owned()
}

/// Ann's role in the CMS.
async fn set_role(app: &Router, role: Option<&str>) {
    let uri = format!("/admin/api/users/{}", ann_row(app).await);
    let r = send(app, Method::PATCH, &uri, Some(json!({ "role": role })), &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

/// A key that acts for Ann, as an `Authorization` header.
async fn ann_key(s: &Setup, scopes: &[&str]) -> String {
    let scopes = scopes.iter().map(|s| (*s).to_owned()).collect();
    let user = ann_row(&s.app).await;
    let (_, key) = s.cms.create_personal_api_key(&user, "agent", scopes).await.unwrap();
    format!("Bearer {key}")
}

async fn call(app: &Router, tool: &str, args: Value, who: &[(&str, &str)]) -> (bool, String, Value) {
    let body =
        json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": tool, "arguments": args } });
    let r = send(app, Method::POST, "/mcp", Some(body), who).await;
    let res = &r.body["result"];
    (
        res["isError"].as_bool().unwrap_or_else(|| panic!("{}", r.body)),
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

/// Sends a file to an address, without any credentials.
async fn put_file(app: &Router, url: &str, bytes: Vec<u8>) -> (StatusCode, Value) {
    let req = http::Request::builder()
        .method(Method::PUT)
        .uri(url.strip_prefix("https://cms.example.com").unwrap())
        .body(Body::from(bytes))
        .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

#[tokio::test]
async fn an_agent_writes_in_the_spaces_of_its_person() {
    let (s, spaces) = setup().await;
    let key = ann_key(&s, &["draft:*"]).await;
    let key = [("authorization", key.as_str())];
    let list = done(&s.app, "list_spaces", json!({}), &key).await;
    let of = |name: &str| {
        let all = list["items"].as_array().unwrap();
        all.iter().find(|s| s["name"] == name).map(|s| s["role"].clone())
    };
    assert_eq!(list["items"][0]["id"], "home");
    assert_eq!(
        (of("Team"), of("Board")),
        (Some(json!("editor")), Some(json!("viewer")))
    );
    assert_eq!(of("Secret"), None);

    // The same page in the shared space and in the personal one; each stays where it is. A session does the same.
    for (space, who) in [
        (Some(&spaces.team), &key[..]),
        (None, &key[..]),
        (Some(&spaces.team), &ANN[..]),
        (None, &ANN[..]),
    ] {
        let args = |mut a: Value| {
            a["collection"] = json!("wiki");
            if let Some(s) = space {
                a["space"] = json!(s);
            }
            a
        };
        let title = if who.len() == 1 { "By key" } else { "By session" };
        let new = json!({ "data": { "title": title, "body": "First zebra." }, "message": "Start" });
        let page = done(&s.app, "create_page", args(new), who).await;
        assert_eq!(page["status"], "draft");
        let query = space.map(|s| format!("?space={s}")).unwrap_or_default();
        let url = page["edit_url"].as_str().unwrap();
        assert!(
            url.ends_with(&format!("{}{query}", page["id"].as_str().unwrap())),
            "{url}"
        );
        let edit =
            json!({ "id": page["id"], "rev": page["rev"], "edits": [{ "old_text": "First", "new_text": "Second" }] });
        let saved = done(&s.app, "update_page", args(edit.clone()), who).await;
        let stale = refused(&s.app, "update_page", args(edit), who).await;
        assert!(stale.starts_with("conflict"), "{stale}");
        let child = json!({ "parent": page["path"], "data": { "title": "Below" } });
        done(&s.app, "create_page", args(child), who).await;
        // Read back by path, without having to ask for drafts.
        let read = done(&s.app, "get_page", args(json!({ "path": saved["path"] })), who).await;
        assert_eq!(read["data"]["body"], "Second zebra.");
        let below = done(&s.app, "list_children", args(json!({ "id": page["id"] })), who).await;
        assert_eq!(below["items"].as_array().unwrap().len(), 1);
    }
    let found = done(
        &s.app,
        "search",
        json!({ "query": "zebra", "space": spaces.team }),
        &key,
    )
    .await;
    assert_eq!(found["items"].as_array().unwrap().len(), 2, "{found}");
    // With only a space, the collection is one that spaces have.
    let tree = done(&s.app, "tree", json!({ "space": spaces.team }), &key).await;
    assert_eq!(tree["items"].as_array().unwrap().len(), 4, "{tree}");

    // The others in the space see the page, and that an agent wrote it. Those who only read see no draft.
    let entries = format!("/admin/api/spaces/{}/collections/wiki/entries", spaces.team);
    let seen = send(&s.app, Method::GET, &entries, None, &BEN).await.body;
    let page = seen["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["data"]["title"] == "By key");
    let page = page.unwrap();
    assert_eq!(page["created_by"], "ann");
    let history = format!("{entries}/{}/revisions", page["id"].as_str().unwrap());
    let history = send(&s.app, Method::GET, &history, None, &BEN).await.body;
    let by = history["items"][0]["by_name"].as_str().unwrap();
    assert!(by.contains("agent"), "{by}");
    // Working in a space does not rename its member.
    let members = format!("/admin/api/spaces/{}/members", spaces.team);
    let members = send(&s.app, Method::GET, &members, None, &BEN).await.body;
    assert!(!members.to_string().contains("agent"), "{members}");
}

#[tokio::test]
async fn where_an_agent_may_not_write() {
    let (s, spaces) = setup().await;
    let personal = ann_key(&s, &["draft:*"]).await;
    let personal = [("authorization", personal.as_str())];
    let new = |space: &str| json!({ "collection": "wiki", "space": space, "data": { "title": "New" } });
    let text = refused(&s.app, "create_page", new(&spaces.board), &personal).await;
    assert!(text.starts_with("not allowed"), "{text}");
    for hidden in [spaces.secret.as_str(), "nope", "../home", "x&space=home"] {
        for (tool, args) in [
            ("create_page", new(hidden)),
            ("tree", json!({ "collection": "wiki", "space": hidden })),
            ("search", json!({ "query": "x", "space": hidden })),
            ("upload_file", json!({ "filename": "a.png", "space": hidden })),
        ] {
            let text = refused(&s.app, tool, args, &personal).await;
            assert!(text.contains("no such space"), "{tool} {hidden}: {text}");
        }
    }
    // Shared collections are not in a space.
    let args = json!({ "collection": "pages", "space": spaces.team, "data": { "title": "New" } });
    assert!(
        refused(&s.app, "create_page", args, &personal)
            .await
            .contains("no collection")
    );

    // Keys of nobody's are in no space, and get no scope for one.
    let (_, key) = s
        .cms
        .create_api_key("k", vec!["write:*".into(), "read:drafts".into()])
        .await
        .unwrap();
    let key = format!("Bearer {key}");
    let nobody = [("authorization", key.as_str())];
    for args in [new(&spaces.team), new("home")] {
        let text = refused(&s.app, "create_page", args, &nobody).await;
        assert!(text.starts_with("not allowed"), "{text}");
    }
    refused(&s.app, "list_spaces", json!({}), &nobody).await;
    assert!(s.cms.create_api_key("k", vec!["draft:wiki".into()]).await.is_err());
    assert!(
        s.cms
            .create_personal_api_key("no@example.org", "k", vec!["draft:*".into()])
            .await
            .is_err()
    );
    let anonymous = [("x-test-anonymous", "1")];
    refused(&s.app, "list_spaces", json!({}), &anonymous).await;
    refused(&s.app, "tree", json!({ "space": spaces.team }), &anonymous).await;

    // Outside of MCP, a key for drafts neither publishes nor deletes in a space, nor lets anyone in.
    let page = done(&s.app, "create_page", new(&spaces.team), &personal).await;
    let entry = format!(
        "/admin/api/spaces/{}/collections/wiki/entries/{}",
        spaces.team,
        page["id"].as_str().unwrap()
    );
    for (method, uri, body) in [
        (Method::POST, format!("{entry}/publish"), None),
        (Method::DELETE, entry.clone(), None),
        (
            Method::POST,
            "/admin/api/spaces".into(),
            Some(json!({ "name": "Mine" })),
        ),
        (
            Method::DELETE,
            format!("/admin/api/spaces/{}/members/ann", spaces.team),
            None,
        ),
        (Method::GET, format!("/admin/api/spaces/{}/members", spaces.team), None),
    ] {
        let h = [personal[0], ("if-match", "1")];
        let r = send(&s.app, method, &uri, body, &h).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{uri}: {}", r.body);
    }

    // What the person loses, the key loses at once: the space, the role, the account.
    s.cms.remove_space_member(&spaces.team, "ann", "ben").await.unwrap();
    let text = refused(&s.app, "create_page", new(&spaces.team), &personal).await;
    assert!(text.contains("no such space"), "{text}");
    done(&s.app, "create_page", new("home"), &personal).await;
    set_role(&s.app, None).await;
    refused(&s.app, "create_page", new("home"), &personal).await;
    let uri = format!("/admin/api/users/{}?force=true", ann_row(&s.app).await);
    let r = send(&s.app, Method::DELETE, &uri, None, &[]).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    let r = send(&s.app, Method::GET, "/admin/api/me", None, &personal).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.body);
    let keys = get(&s.app, "/admin/api/api-keys").await.body;
    let key = keys["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|k| k["name"] == "agent")
        .unwrap();
    assert!(key["revoked_at"].is_string() && key["user_id"].is_string(), "{key}");
}

#[tokio::test]
async fn files() {
    let (s, spaces) = setup().await;
    let key = ann_key(&s, &["draft:*"]).await;
    let key = [("authorization", key.as_str())];
    let (_, other) = s.cms.create_api_key("k", vec!["draft:*".into()]).await.unwrap();
    let other = format!("Bearer {other}");
    let shared = [("authorization", other.as_str())];

    // Into a space, through an address that needs no key.
    let args = json!({ "filename": "../b\"o[a]t.png", "alt": "A [red] boat", "space": spaces.team });
    let out = done(&s.app, "upload_file", args, &key).await;
    let url = out["upload_url"].as_str().unwrap();
    // A file that is refused can be tried again; one that was stored cannot.
    let (status, body) = put_file(&s.app, url, b"no picture".to_vec()).await;
    assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE, "{body}");
    let (status, file) = put_file(&s.app, url, png(3, 2, 0)).await;
    assert_eq!(status, StatusCode::CREATED, "{file}");
    assert_eq!((&file["width"], &file["alt"]), (&json!(3), &json!("A [red] boat")));
    assert_eq!(file["space"], json!(spaces.team));
    assert_eq!(put_file(&s.app, url, png(3, 2, 0)).await.0, StatusCode::NOT_FOUND);

    let data = json!({ "title": "Boat", "body": file["markdown"], "cover": file["id"] });
    let args = json!({ "collection": "wiki", "space": spaces.team, "data": data });
    done(&s.app, "create_page", args, &key).await;
    let media = format!("/admin/api/media/{}", file["id"].as_str().unwrap());
    let usage = send(&s.app, Method::GET, &format!("{media}/usage"), None, &BEN).await;
    assert!(usage.body.to_string().contains("Boat"), "{}", usage.body);
    // It is the space's: nobody else gets it, nor can it be used outside.
    let r = send(&s.app, Method::GET, &media, None, &shared).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    let args = json!({ "collection": "pages", "data": { "title": "Out", "cover": file["id"] } });
    refused(&s.app, "create_page", args, &shared).await;
    // And the key cannot delete it.
    let r = send(&s.app, Method::DELETE, &media, None, &key).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);

    // Into the shared library with the call itself. Readers see it once the page is published.
    use base64::Engine;
    let content = base64::engine::general_purpose::STANDARD.encode(png(2, 2, 0));
    let args = json!({ "filename": "dot.png", "content": content });
    let file = done(&s.app, "upload_file", args, &shared).await;
    let url = file["url"].as_str().unwrap();
    let anonymous = [("x-test-anonymous", "1")];
    assert_eq!(get_raw(&s.app, url, &anonymous).await.0, StatusCode::NOT_FOUND);
    let args = json!({ "collection": "pages", "data": { "title": "Dot", "body": file["markdown"] } });
    let page = done(&s.app, "create_page", args, &shared).await;
    assert_eq!(get_raw(&s.app, url, &anonymous).await.0, StatusCode::NOT_FOUND);
    let publish = format!(
        "/admin/api/collections/pages/entries/{}/publish",
        page["id"].as_str().unwrap()
    );
    assert_eq!(post(&s.app, &publish, json!({})).await.status, StatusCode::OK);
    assert_eq!(get_raw(&s.app, url, &anonymous).await.0, StatusCode::OK);

    let bad = json!({ "filename": "a.png", "content": "%%%" });
    assert!(refused(&s.app, "upload_file", bad, &shared).await.contains("Base64"));
}

#[tokio::test]
async fn an_address_is_worth_no_more_than_its_caller() {
    let (s, spaces) = setup().await;
    let key = ann_key(&s, &["draft:*"]).await;
    let key = [("authorization", key.as_str())];
    let file = |space: Option<&str>| {
        let mut a = json!({ "filename": "a.png" });
        if let Some(s) = space {
            a["space"] = json!(s);
        }
        a
    };
    // Who may not upload gets none.
    refused(&s.app, "upload_file", file(Some(&spaces.board)), &key).await;
    let (_, pages) = s.cms.create_api_key("k", vec!["draft:pages".into()]).await.unwrap();
    let pages = format!("Bearer {pages}");
    let text = refused(&s.app, "upload_file", file(None), &[("authorization", &pages)]).await;
    assert!(text.starts_with("not allowed"), "{text}");
    let (_, both) = s
        .cms
        .create_api_key("k", vec!["draft:pages".into(), "draft:media".into()])
        .await
        .unwrap();
    let both = format!("Bearer {both}");
    done(&s.app, "upload_file", file(None), &[("authorization", &both)]).await;

    // Rights are looked up again when the file comes.
    let out = done(&s.app, "upload_file", file(Some(&spaces.team)), &key).await;
    s.cms.remove_space_member(&spaces.team, "ann", "ben").await.unwrap();
    let (status, body) = put_file(&s.app, out["upload_url"].as_str().unwrap(), png(1, 1, 0)).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let (status, _) = put_file(&s.app, "https://cms.example.com/mcp/uploads/nope", png(1, 1, 0)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}
