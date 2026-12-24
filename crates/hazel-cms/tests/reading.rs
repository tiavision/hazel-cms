//! The reading view: published pages of collections that are not public, for signed-in people.

mod common;

use axum::Router;
use common::*;
use http::{Method, StatusCode};
use serde_json::{Value, json};

fn model(name: &str, extra: &str) -> hazel_cms::Model {
    let yaml = format!(
        "kind: tree\ntitle_field: title\nslug_field: slug\nx-cms-url: /{name}/{{path}}\nx-cms-missing-url: '#missing'\n{extra}\n\
         fields:\n  title: {{ type: string, required: true }}\n  slug: {{ type: string }}\n  \
         body: {{ type: string, x-cms-widget: markdown }}\n  see: {{ type: string, x-cms-relation: {name} }}\n  \
         parts:\n    type: blocks\n    blocks:\n      ref: {{ fields: {{ page: {{ type: string, x-cms-relation: {name}, required: true }} }} }}\n"
    );
    hazel_cms::Model::from_yaml(name, &yaml).unwrap()
}

/// `guide` and `board` are not public, `open` is; `guide` has two languages.
async fn site() -> (Router, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let cms = hazel_cms::Cms::builder()
        .models(vec![
            model("guide", "x-cms-public: false\nlocalized: true"),
            model("board", "x-cms-public: false"),
            model("open", ""),
        ])
        .locales(["en", "de"])
        .database(hazel_cms::Database::path(dir.path().join("cms.db")))
        .identity(TestIdentity)
        .build()
        .await
        .unwrap();
    (cms.router(), dir)
}

async fn page(app: &Router, model: &str, body: Value, publish: bool) -> String {
    let base = format!("/admin/api/collections/{model}/entries");
    let r = post(app, &base, body).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let id = r.body["id"].as_str().unwrap().to_owned();
    if publish {
        let r = post(app, &format!("{base}/{id}/publish"), json!(null)).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    }
    id
}

const VIEWER: [(&str, &str); 2] = [("x-test-user", "vera"), ("x-test-role", "viewer")];

#[tokio::test]
async fn an_internal_page_is_ready_to_show_to_those_who_may_read_it() {
    let (app, _dir) = site().await;
    let open = page(&app, "open", json!({ "data": { "title": "Open" } }), true).await;
    let board = page(&app, "board", json!({ "data": { "title": "Minutes" } }), true).await;
    let draft = page(&app, "guide", json!({ "data": { "title": "Half done" } }), false).await;
    let top = page(&app, "guide", json!({ "data": { "title": "Top" } }), true).await;
    let body = format!("[top](entry:{top}#a) [open](entry:{open}) [board](entry:{board}) [draft](entry:{draft})");
    let data = json!({ "title": "Setup", "body": body, "see": draft, "parts": [{ "type": "ref", "page": draft }] });
    let setup = page(&app, "guide", json!({ "parent_id": top, "data": data }), true).await;
    // Saved since, not published.
    let edit = json!({ "data": { "title": "Setup, rewritten", "slug": "rewritten" } });
    let uri = format!("/admin/api/collections/guide/entries/{setup}");
    let r = send(&app, Method::PATCH, &uri, Some(edit), &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    let uri = "/admin/api/collections/guide/by-path?path=/top/setup/&md=tree";
    let r = send(&app, Method::GET, uri, None, &VIEWER).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.headers["cache-control"], "private, no-store");
    let p = r.body;
    assert_eq!(p["data"]["title"], "Setup", "the published copy, not the draft");
    assert_eq!(p["path"], "top/setup");
    assert_eq!(p["breadcrumbs"], json!([{ "id": top, "title": "Top", "path": "top" }]));
    assert_eq!(p["locales"], json!(["en"]));
    assert_eq!(
        p["data"]["body"],
        "[top](/guide/top#a) [open](/open/open) [board](/board/minutes) [draft](#missing)"
    );
    assert_eq!(
        p["links"][&board],
        json!({ "url": "/board/minutes", "title": "Minutes", "exists": true })
    );
    assert_eq!(
        p["links"][&draft],
        json!({ "url": "#missing", "title": null, "exists": false })
    );
    assert!(p["data"].get("see").is_none(), "no relation to a draft: {p}");
    assert_eq!(p["data"]["parts"], json!([{ "type": "ref" }]));
    let md = p["md"]["body"].to_string();
    assert!(md.contains("/board/minutes") && !md.contains("entry:"), "{md}");

    // What the spec says.
    let spec = get(&app, "/admin/api/openapi.json").await.body;
    let schema = json!({ "$ref": "#/components/schemas/GuidePage", "components": spec["components"] });
    let errors: Vec<String> = jsonschema::validator_for(&schema)
        .unwrap()
        .iter_errors(&p)
        .map(|e| e.to_string())
        .collect();
    assert!(errors.is_empty(), "{errors:?}");

    // A reader of `guide` alone does not learn what is in `board`.
    let who = limited(&app, "gus", "viewer", &["guide"]).await;
    let r = send(&app, Method::GET, uri, None, &who).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        r.body["links"][&board],
        json!({ "url": "#missing", "title": null, "exists": false })
    );
    assert!(!r.body.to_string().contains("minutes"));
    assert_eq!(r.body["links"][&open]["exists"], true);

    // Drafts, the draft's new path, and people without access find nothing.
    let of = |path: &str| format!("/admin/api/collections/guide/by-path?path={path}");
    for path in ["half-done", "top/rewritten", "nope"] {
        assert_eq!(
            send(&app, Method::GET, &of(path), None, &VIEWER).await.status,
            StatusCode::NOT_FOUND
        );
    }
    let anonymous = [("x-test-anonymous", "1")];
    assert_eq!(
        send(&app, Method::GET, uri, None, &anonymous).await.status,
        StatusCode::UNAUTHORIZED
    );
    let r = send(
        &app,
        Method::GET,
        "/admin/api/collections/board/by-path?path=minutes",
        None,
        &who,
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // The public API still has none of it, and a public page does not link there.
    assert_eq!(
        get(&app, "/api/v1/guide/by-path?path=top").await.status,
        StatusCode::NOT_FOUND
    );
    let body = format!("[board](entry:{board})");
    page(
        &app,
        "open",
        json!({ "data": { "title": "Links", "body": body } }),
        true,
    )
    .await;
    let r = get(&app, "/api/v1/open/by-path?path=links").await;
    assert_eq!(r.body["links"][&board]["exists"], false);

    // The other language, and the default one in its place.
    assert_eq!(
        get(&app, &format!("{uri}&locale=de")).await.status,
        StatusCode::NOT_FOUND
    );
    let r = get(&app, &format!("{uri}&locale=de&fallback=true")).await;
    assert_eq!((r.status, &r.body["locale"]), (StatusCode::OK, &json!("en")));
}

#[tokio::test]
async fn the_tree_can_list_what_is_published() {
    let (app, _dir) = site().await;
    let hidden = page(&app, "board", json!({ "data": { "title": "Hidden" } }), false).await;
    let top = page(&app, "board", json!({ "data": { "title": "Top" } }), true).await;
    let below = page(
        &app,
        "board",
        json!({ "parent_id": hidden, "data": { "title": "Below" } }),
        false,
    )
    .await;
    let uri = format!("/admin/api/collections/board/entries/{top}");
    send(
        &app,
        Method::PATCH,
        &uri,
        Some(json!({ "data": { "title": "New", "slug": "new" } })),
        &[],
    )
    .await;

    let titles = |r: &Res| -> Vec<(Value, Value)> {
        let items = r.body["items"].as_array().unwrap();
        items.iter().map(|n| (n["title"].clone(), n["path"].clone())).collect()
    };
    let tree = "/admin/api/collections/board/tree";
    let r = send(&app, Method::GET, &format!("{tree}?published=true"), None, &VIEWER).await;
    assert_eq!(titles(&r), [(json!("Top"), json!("top"))]);
    let r = send(&app, Method::GET, tree, None, &VIEWER).await;
    assert_eq!(r.body["items"].as_array().unwrap().len(), 3);
    assert!(r.body["items"].as_array().unwrap().iter().any(|n| n["id"] == below));
    let r = get(&app, &format!("{tree}?published=yes")).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}
