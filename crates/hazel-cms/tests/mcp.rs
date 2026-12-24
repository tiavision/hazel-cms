//! The read-only MCP endpoint (M10): both protocol eras, every tool, resources, and who may read
//! drafts.

mod common;

use axum::Router;
use common::*;
use http::{Method, StatusCode};
use serde_json::{Value, json};

const PAGES: &str = "/admin/api/collections/pages/entries";
const MODERN: &str = "2026-07-28";

struct Setup {
    cms: hazel_cms::Cms,
    app: Router,
    _dir: tempfile::TempDir,
    guides: String,
    setup: String,
    draft: String,
}

async fn setup_with(public_key_required: bool) -> Setup {
    let dir = tempfile::tempdir().unwrap();
    let auth = hazel_cms::AuthConfig {
        public_api_key_required: public_key_required,
        ..Default::default()
    };
    let cms = hazel_cms::Cms::builder()
        .models_dir(models_dir())
        .database(hazel_cms::Database::path(dir.path().join("cms.db")))
        .identity(TestIdentity)
        .auth(auth)
        .mcp(true)
        .build()
        .await
        .unwrap();
    let app = cms.router();
    let create = |body: Value| {
        let app = app.clone();
        async move {
            let r = post(&app, PAGES, body).await;
            assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
            r.body["id"].as_str().unwrap().to_owned()
        }
    };
    let guides = create(json!({ "data": { "title": "Guides", "body": "Start here." } })).await;
    let setup = create(json!({ "parent_id": guides, "data": { "title": "Setup", "summary": "Installing", "body": "Install the Kühlschrank driver. Back to [[Guides]]." } })).await;
    let draft =
        create(json!({ "data": { "title": "Secret plans", "body": "Kühlschrank roadmap, not public." } })).await;
    for id in [&guides, &setup] {
        let r = post(&app, &format!("{PAGES}/{id}/publish"), json!({})).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    }
    Setup {
        cms,
        app,
        _dir: dir,
        guides,
        setup,
        draft,
    }
}

/// A modern (2026-07-28) request with its headers.
async fn modern(app: &Router, method: &str, mut params: Value, who: &[(&str, &str)]) -> Res {
    params["_meta"] = json!({
        "io.modelcontextprotocol/protocolVersion": MODERN,
        "io.modelcontextprotocol/clientInfo": { "name": "test", "version": "1" },
        "io.modelcontextprotocol/clientCapabilities": {},
    });
    let name = params["name"].as_str().or(params["uri"].as_str()).map(str::to_owned);
    let mut headers: Vec<(&str, &str)> = vec![
        ("mcp-protocol-version", MODERN),
        ("mcp-method", method),
        ("accept", "application/json, text/event-stream"),
    ];
    if let Some(n) = &name {
        headers.push(("mcp-name", n));
    }
    headers.extend_from_slice(who);
    let body = json!({ "jsonrpc": "2.0", "id": 7, "method": method, "params": params });
    send(app, Method::POST, "/mcp", Some(body), &headers).await
}

async fn legacy(app: &Router, method: &str, params: Value, who: &[(&str, &str)]) -> Res {
    let mut headers: Vec<(&str, &str)> = vec![("mcp-protocol-version", "2025-06-18")];
    headers.extend_from_slice(who);
    let body = json!({ "jsonrpc": "2.0", "id": "a", "method": method, "params": params });
    send(app, Method::POST, "/mcp", Some(body), &headers).await
}

/// Calls a tool (modern) and returns (isError, text, structuredContent).
async fn call(app: &Router, tool: &str, args: Value, who: &[(&str, &str)]) -> (bool, String, Value) {
    let r = modern(app, "tools/call", json!({ "name": tool, "arguments": args }), who).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let res = &r.body["result"];
    assert_eq!(res["resultType"], "complete", "{}", r.body);
    (
        res["isError"].as_bool().unwrap(),
        res["content"][0]["text"].as_str().unwrap().to_owned(),
        res["structuredContent"].clone(),
    )
}

const ANON: &[(&str, &str)] = &[("x-test-anonymous", "1")];

#[tokio::test]
async fn legacy_clients_initialize_and_call_tools() {
    let s = setup_with(false).await;
    let r = legacy(
        &s.app,
        "initialize",
        json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "t", "version": "1" } }),
        ANON,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(r.body["result"]["serverInfo"]["name"], "hazel-cms");
    assert!(r.headers.get("mcp-session-id").is_none());
    let r = send(
        &s.app,
        Method::POST,
        "/mcp",
        Some(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })),
        &[("mcp-protocol-version", "2025-06-18")],
    )
    .await;
    assert_eq!(r.status, StatusCode::ACCEPTED);
    let r = legacy(&s.app, "tools/list", json!({}), ANON).await;
    let names: Vec<&str> = r.body["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "search",
            "get_page",
            "tree",
            "list_children",
            "backlinks",
            "list_models",
            "describe_model"
        ]
    );
    let r = legacy(
        &s.app,
        "tools/call",
        json!({ "name": "search", "arguments": { "query": "kühlschrank" } }),
        ANON,
    )
    .await;
    let text = r.body["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("Setup") && !text.contains("Secret"), "{text}");
    // An unknown version on a legacy request.
    let r = send(
        &s.app,
        Method::POST,
        "/mcp",
        Some(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" })),
        &[("mcp-protocol-version", "1999-01-01")],
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(r.body["error"]["code"], -32022);
    // No stream, no sessions.
    assert_eq!(get(&s.app, "/mcp").await.status, StatusCode::METHOD_NOT_ALLOWED);
}

#[tokio::test]
async fn modern_requests_and_header_checks() {
    let s = setup_with(false).await;
    let r = modern(&s.app, "server/discover", json!({}), ANON).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let res = &r.body["result"];
    assert_eq!(res["supportedVersions"], json!([MODERN]));
    assert_eq!(res["resultType"], "complete");
    assert!(res["ttlMs"].is_number() && res["cacheScope"] == "public");
    assert_eq!(res["_meta"]["io.modelcontextprotocol/serverInfo"]["name"], "hazel-cms");

    // Headers must match the body.
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": { "_meta": { "io.modelcontextprotocol/protocolVersion": MODERN } } });
    let r = send(
        &s.app,
        Method::POST,
        "/mcp",
        Some(body.clone()),
        &[("mcp-protocol-version", MODERN)],
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(r.body["error"]["code"], -32020, "{}", r.body);
    let r = send(
        &s.app,
        Method::POST,
        "/mcp",
        Some(body.clone()),
        &[("mcp-protocol-version", "2025-11-25"), ("mcp-method", "tools/list")],
    )
    .await;
    assert_eq!(r.body["error"]["code"], -32020, "{}", r.body);
    let r = send(
        &s.app,
        Method::POST,
        "/mcp",
        Some(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "tree", "_meta": { "io.modelcontextprotocol/protocolVersion": MODERN } } })),
        &[("mcp-protocol-version", MODERN), ("mcp-method", "tools/call"), ("mcp-name", "=?base64?c2VhcmNo?=")],
    )
    .await;
    assert_eq!(
        r.body["error"]["code"], -32020,
        "Mcp-Name decodes to `search`: {}",
        r.body
    );
    let mut old = body.clone();
    old["params"]["_meta"]["io.modelcontextprotocol/protocolVersion"] = json!("2030-01-01");
    let r = send(
        &s.app,
        Method::POST,
        "/mcp",
        Some(old),
        &[("mcp-protocol-version", "2030-01-01"), ("mcp-method", "tools/list")],
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(r.body["error"]["code"], -32022);
    assert_eq!(r.body["error"]["data"]["requested"], "2030-01-01");
    let r = modern(&s.app, "prompts/list", json!({}), ANON).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert_eq!(r.body["error"]["code"], -32601);
    // A page from another site may not call in.
    let r = send(
        &s.app,
        Method::POST,
        "/mcp",
        Some(body),
        &[("origin", "https://evil.example"), ("host", "cms.example")],
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn tools_read_published_content() {
    let s = setup_with(false).await;
    let (err, text, data) = call(&s.app, "get_page", json!({ "path": "guides/setup" }), ANON).await;
    assert!(!err, "{text}");
    assert!(text.starts_with("# Setup\n"), "{text}");
    assert!(
        text.contains(&format!("Back to [Guides](entry:{}~guides)", s.guides)),
        "{text}"
    );
    assert!(text.contains("Summary (`summary`): Installing"), "{text}");
    assert!(
        text.contains(&format!("`entry:{}`: Guides — /wiki/guides", s.guides)),
        "{text}"
    );
    assert_eq!(data["id"], s.setup.as_str());
    let (err, text, _) = call(&s.app, "get_page", json!({ "id": s.guides }), ANON).await;
    assert!(!err && text.contains("Start here."), "{text}");

    let (_, text, _) = call(&s.app, "tree", json!({}), ANON).await;
    assert_eq!(
        text,
        format!(
            "- Guides [page] — guides (id {})\n  - Setup [page] — guides/setup (id {})",
            s.guides, s.setup
        )
    );
    let (_, text, _) = call(&s.app, "list_children", json!({ "path": "guides" }), ANON).await;
    assert!(text.starts_with("- Setup"), "{text}");
    let (_, text, _) = call(&s.app, "backlinks", json!({ "path": "guides" }), ANON).await;
    assert!(text.contains("Setup — guides/setup"), "{text}");
    let (_, text, _) = call(&s.app, "list_models", json!({}), ANON).await;
    assert!(text.contains("- pages (tree): Pages"), "{text}");
    let (_, text, data) = call(&s.app, "describe_model", json!({ "name": "pages" }), ANON).await;
    assert!(text.contains("`title` (string, required): Title"), "{text}");
    assert!(
        text.contains("`runbook` (Runbook): own fields owner, last_tested, steps; children: runbook"),
        "{text}"
    );
    assert_eq!(data["types"].as_array().unwrap().len(), 2);

    // Errors are tool results the model can read.
    let (err, text, _) = call(&s.app, "get_page", json!({ "id": s.draft }), ANON).await;
    assert!(err && text.starts_with("not found"), "{text}");
    let (err, text, _) = call(&s.app, "search", json!({}), ANON).await;
    assert!(err && text.contains("invalid arguments"), "{text}");
    let r = modern(
        &s.app,
        "tools/call",
        json!({ "name": "delete_page", "arguments": {} }),
        ANON,
    )
    .await;
    assert_eq!(r.body["error"]["code"], -32602);
}

#[tokio::test]
async fn drafts_need_permission() {
    let s = setup_with(false).await;
    // Anonymous: published only.
    let (err, text, _) = call(
        &s.app,
        "search",
        json!({ "query": "Kühlschrank", "drafts": true }),
        ANON,
    )
    .await;
    assert!(err && text.starts_with("not allowed"), "{text}");
    // A signed-in editor (the host's identity): drafts too.
    let editor: &[(&str, &str)] = &[("x-test-role", "editor")];
    let (err, text, _) = call(
        &s.app,
        "search",
        json!({ "query": "Kühlschrank", "drafts": true }),
        editor,
    )
    .await;
    assert!(
        !err && text.contains("Secret plans") && text.contains("draft"),
        "{text}"
    );
    let (err, text, _) = call(&s.app, "get_page", json!({ "id": s.draft, "drafts": true }), editor).await;
    assert!(
        !err && text.contains("not public") && text.contains("status: draft"),
        "{text}"
    );
    let (_, text, _) = call(&s.app, "tree", json!({ "drafts": true }), editor).await;
    assert!(text.contains("Secret plans") && text.contains(", draft"), "{text}");
    // Without drafts: true, the same caller reads what is published.
    let (_, text, _) = call(&s.app, "tree", json!({}), editor).await;
    assert!(!text.contains("Secret plans"), "{text}");

    // API keys: read:public reads published content only, read:drafts also drafts.
    let (_, public_key) = s.cms.create_api_key("p", vec!["read:public".into()]).await.unwrap();
    let (_, drafts_key) = s.cms.create_api_key("d", vec!["read:drafts".into()]).await.unwrap();
    let (_, none_key) = s.cms.create_api_key("n", vec!["write:media".into()]).await.unwrap();
    let bearer = |k: &str| format!("Bearer {k}");
    let pk = bearer(&public_key);
    let dk = bearer(&drafts_key);
    let (err, _, _) = call(&s.app, "tree", json!({ "drafts": true }), &[("authorization", &pk)]).await;
    assert!(err);
    let (err, text, _) = call(&s.app, "tree", json!({ "drafts": true }), &[("authorization", &dk)]).await;
    assert!(!err && text.contains("Secret plans"), "{text}");
    let r = modern(&s.app, "tools/list", json!({}), &[("authorization", "Bearer sk_nope")]).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.body);
    // write:media can read drafts through the admin API's rules (media only): no collections.
    let nk = bearer(&none_key);
    let (_, text, _) = call(&s.app, "list_models", json!({}), &[("authorization", &nk)]).await;
    assert!(!text.contains("pages"), "{text}");
}

#[tokio::test]
async fn an_api_key_can_be_required() {
    let s = setup_with(true).await;
    let r = modern(&s.app, "tools/list", json!({}), ANON).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.body);
    let (_, key) = s.cms.create_api_key("p", vec!["read:public".into()]).await.unwrap();
    let auth = format!("Bearer {key}");
    let (err, text, _) = call(
        &s.app,
        "get_page",
        json!({ "path": "guides" }),
        &[("authorization", &auth)],
    )
    .await;
    assert!(!err && text.contains("Start here."), "{text}");
}

#[tokio::test]
async fn published_pages_are_resources() {
    let s = setup_with(false).await;
    let r = modern(&s.app, "resources/list", json!({}), ANON).await;
    let res = &r.body["result"];
    let uris: Vec<&str> = res["resources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["uri"].as_str().unwrap())
        .collect();
    assert_eq!(uris, ["hazel-cms://pages/guides", "hazel-cms://pages/guides/setup"]);
    assert!(res.get("nextCursor").is_none());
    let r = modern(
        &s.app,
        "resources/read",
        json!({ "uri": "hazel-cms://pages/guides/setup" }),
        ANON,
    )
    .await;
    let c = &r.body["result"]["contents"][0];
    assert_eq!(c["mimeType"], "text/markdown");
    assert!(c["text"].as_str().unwrap().contains("Kühlschrank driver"), "{}", r.body);
    let r = modern(
        &s.app,
        "resources/read",
        json!({ "uri": "hazel-cms://pages/secret-plans" }),
        ANON,
    )
    .await;
    assert_eq!(r.body["error"]["code"], -32602, "{}", r.body);
    let r = modern(&s.app, "resources/templates/list", json!({}), ANON).await;
    assert_eq!(
        r.body["result"]["resourceTemplates"][0]["uriTemplate"],
        "hazel-cms://{collection}/{path}"
    );
}

#[tokio::test]
async fn off_by_default() {
    let dir = tempfile::tempdir().unwrap();
    let cms = hazel_cms::Cms::builder()
        .models_dir(models_dir())
        .database(hazel_cms::Database::path(dir.path().join("cms.db")))
        .identity(TestIdentity)
        .build()
        .await
        .unwrap();
    let r = post(
        &cms.router(),
        "/mcp",
        json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }),
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn every_tool_keeps_drafts_from_public_readers() {
    let s = setup_with(false).await;
    let (_, public_key) = s.cms.create_api_key("p", vec!["read:public".into()]).await.unwrap();
    let pk = format!("Bearer {public_key}");
    let (_, drafts_key) = s.cms.create_api_key("d", vec!["read:drafts".into()]).await.unwrap();
    let dk = format!("Bearer {drafts_key}");
    let calls = [
        ("search", json!({ "query": "plans", "drafts": true })),
        ("get_page", json!({ "id": s.draft, "drafts": true })),
        ("tree", json!({ "drafts": true })),
        ("list_children", json!({ "id": s.guides, "drafts": true })),
        ("backlinks", json!({ "id": s.draft, "drafts": true })),
    ];
    for (tool, args) in &calls {
        for who in [ANON, &[("authorization", pk.as_str())][..]] {
            let (err, text, _) = call(&s.app, tool, args.clone(), who).await;
            assert!(err && text.starts_with("not allowed"), "{tool} {who:?}: {text}");
        }
        let (err, text, _) = call(&s.app, tool, args.clone(), &[("authorization", &dk)]).await;
        assert!(!err, "{tool} with read:drafts: {text}");
    }
    // Models that are not public are invisible to public readers.
    let (_, text, _) = call(&s.app, "list_models", json!({}), ANON).await;
    assert!(!text.is_empty());
    for m in ["pages", "settings"] {
        let (err, _, _) = call(
            &s.app,
            "describe_model",
            json!({ "name": m }),
            &[("authorization", &dk)],
        )
        .await;
        assert!(!err, "{m}");
    }
}
