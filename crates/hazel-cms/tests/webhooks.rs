//! Webhooks: admin API, signed deliveries, retries, the delivery log and restarts.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicU16, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use common::*;
use http::{HeaderMap, Method, StatusCode};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

const PAGES: &str = "/admin/api/collections/pages/entries";
const HOOKS: &str = "/admin/api/webhooks";

/// A webhook receiver on a local port. It answers with `status` and passes on what it got.
struct Receiver {
    url: String,
    status: Arc<AtomicU16>,
    got: mpsc::UnboundedReceiver<(HeaderMap, Bytes)>,
}

impl Receiver {
    async fn start() -> Self {
        let (tx, got) = mpsc::unbounded_channel();
        let status = Arc::new(AtomicU16::new(200));
        let s = status.clone();
        let app = Router::new().route(
            "/hook",
            axum::routing::post(move |headers: HeaderMap, body: Bytes| {
                let tx = tx.clone();
                let s = s.clone();
                async move {
                    let _ = tx.send((headers, body));
                    StatusCode::from_u16(s.load(Ordering::SeqCst)).unwrap()
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/hook", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });
        Receiver { url, status, got }
    }

    async fn next(&mut self) -> (HeaderMap, Value, Bytes) {
        let (h, b) = tokio::time::timeout(Duration::from_secs(10), self.got.recv())
            .await
            .expect("a delivery within 10 seconds")
            .unwrap();
        (h, serde_json::from_slice(&b).unwrap(), b)
    }

    async fn nothing(&mut self) {
        assert!(
            tokio::time::timeout(Duration::from_millis(400), self.got.recv())
                .await
                .is_err(),
            "no delivery expected"
        );
    }
}

async fn open_cms(dir: &std::path::Path) -> (hazel_cms::Cms, Router) {
    open_cms_with(dir, Duration::from_millis(20)).await
}

async fn open_cms_with(dir: &std::path::Path, debounce: Duration) -> (hazel_cms::Cms, Router) {
    let cms = hazel_cms::Cms::builder()
        .models_dir(models_dir())
        .database(hazel_cms::Database::path(dir.join("cms.db")))
        .identity(TestIdentity)
        .webhook_debounce(debounce)
        .build()
        .await
        .unwrap();
    let app = cms.router();
    (cms, app)
}

fn run(cms: &hazel_cms::Cms) -> (CancellationToken, tokio::task::JoinHandle<Result<(), hazel_cms::Error>>) {
    let token = CancellationToken::new();
    let task = tokio::spawn(cms.clone().run(token.clone()));
    (token, task)
}

async fn create_page(app: &Router, title: &str) -> String {
    let r = post(app, PAGES, json!({ "data": { "title": title } })).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    r.body["id"].as_str().unwrap().to_owned()
}

async fn publish(app: &Router, id: &str) {
    let r = post(app, &format!("{PAGES}/{id}/publish"), json!(null)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

async fn create_hook(app: &Router, body: Value) -> (String, String) {
    let r = post(app, HOOKS, body).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let secret = r.body["secret"].as_str().unwrap().to_owned();
    (r.body["webhook"]["id"].as_str().unwrap().to_owned(), secret)
}

fn verify(headers: &HeaderMap, secret: &str, body: &[u8]) {
    let sig = headers["x-cms-signature"].to_str().unwrap();
    assert_eq!(sig, hazel_cms::webhook_signature(secret, body));
}

/// Waits until the delivery log shows `pred` for the newest delivery.
async fn newest_delivery(app: &Router, hook: &str, pred: impl Fn(&Value) -> bool) -> Value {
    for _ in 0..100 {
        let r = get(app, &format!("{HOOKS}/{hook}/deliveries")).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        if let Some(d) = r.body["items"].get(0)
            && pred(d)
        {
            return d.clone();
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the delivery log never matched");
}

#[tokio::test]
async fn publishing_sends_one_signed_delivery_and_logs_it() {
    let dir = tempfile::tempdir().unwrap();
    let (cms, app) = open_cms(dir.path()).await;
    let (token, task) = run(&cms);
    let mut rx = Receiver::start().await;

    // A page published before the webhook exists is not sent.
    let old = create_page(&app, "Before").await;
    publish(&app, &old).await;

    let (hook, secret) = create_hook(&app, json!({ "name": "Rebuild", "url": rx.url })).await;
    assert!(secret.starts_with("whsec_"), "{secret}");
    let r = get(&app, &format!("{HOOKS}/{hook}")).await;
    assert_eq!(r.body["ops"], json!(["publish", "unpublish", "delete", "model"]));
    assert_eq!(r.body["drafts"], false);
    assert!(r.body.get("secret").is_none());

    // A draft save is not sent; the publish is.
    let id = create_page(&app, "Hello").await;
    publish(&app, &id).await;
    let (headers, payload, raw) = rx.next().await;
    verify(&headers, &secret, &raw);
    assert_eq!(headers["content-type"], "application/json");
    assert_eq!(headers["x-cms-webhook"], hook.as_str());
    assert_eq!(headers["x-cms-delivery"], payload["delivery"].as_str().unwrap());
    assert!(headers["user-agent"].to_str().unwrap().starts_with("hazel-cms/"));
    assert_eq!(payload["webhook"], hook.as_str());
    assert_eq!(payload["test"], false);
    let events = payload["events"].as_array().unwrap();
    assert_eq!(events.len(), 1, "{payload}");
    assert_eq!(events[0]["op"], "publish");
    assert_eq!(events[0]["id"], id.as_str());
    assert_eq!(events[0]["collection"], "pages");
    assert_eq!(events[0]["path"], "hello");
    assert_eq!(events[0]["locale"], Value::Null);
    rx.nothing().await;

    let d = newest_delivery(&app, &hook, |d| d["status"] == "delivered").await;
    assert_eq!(d["attempts"], 1);
    assert_eq!(d["response_status"], 200);
    assert_eq!(d["event_count"], 1);
    assert_eq!(d["payload"], payload);

    token.cancel();
    task.await.unwrap().unwrap();
}

#[tokio::test]
async fn filters_by_collection_op_and_drafts() {
    let dir = tempfile::tempdir().unwrap();
    let (cms, app) = open_cms(dir.path()).await;
    let (token, task) = run(&cms);
    let mut all = Receiver::start().await;
    let mut posts_only = Receiver::start().await;
    create_hook(
        &app,
        json!({ "name": "All", "url": all.url, "ops": [], "drafts": true }),
    )
    .await;
    create_hook(
        &app,
        json!({ "name": "Settings", "url": posts_only.url, "collections": ["settings"] }),
    )
    .await;

    let id = create_page(&app, "Draft").await;
    let (_, p, _) = all.next().await;
    assert_eq!(p["events"][0]["op"], "create");
    assert_eq!(p["events"][0]["public"], false);
    publish(&app, &id).await;
    let (_, p, _) = all.next().await;
    assert_eq!(p["events"][0]["op"], "publish");
    assert_eq!(p["events"][0]["public"], true);
    posts_only.nothing().await;

    token.cancel();
    task.await.unwrap().unwrap();
}

#[tokio::test]
async fn a_failed_delivery_is_retried_later_and_can_be_retried_by_hand() {
    let dir = tempfile::tempdir().unwrap();
    let (cms, app) = open_cms(dir.path()).await;
    let (token, task) = run(&cms);
    let mut rx = Receiver::start().await;
    rx.status.store(500, Ordering::SeqCst);
    let (hook, _) = create_hook(&app, json!({ "name": "Flaky", "url": rx.url })).await;

    let id = create_page(&app, "Retry me").await;
    publish(&app, &id).await;
    let (_, first, _) = rx.next().await;
    let d = newest_delivery(&app, &hook, |d| d["attempts"] == 1).await;
    assert_eq!(d["status"], "pending");
    assert_eq!(d["response_status"], 500);
    assert!(d["error"].as_str().unwrap().starts_with("HTTP 500"), "{d}");
    // The next attempt waits about 10 seconds.
    let next = d["next_attempt_at"].as_str().unwrap();
    assert!(next > d["last_attempt_at"].as_str().unwrap(), "{d}");
    rx.nothing().await;

    rx.status.store(204, Ordering::SeqCst);
    let did = d["id"].as_str().unwrap();
    let r = post(&app, &format!("{HOOKS}/{hook}/deliveries/{did}/retry"), json!(null)).await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.body);
    let (_, again, _) = rx.next().await;
    // The same delivery: same id, same body.
    assert_eq!(again, first);
    let d = newest_delivery(&app, &hook, |d| d["status"] == "delivered").await;
    assert_eq!(d["response_status"], 204);

    // A retry under another webhook's id is not found.
    let (other, _) = create_hook(&app, json!({ "name": "Other", "url": rx.url })).await;
    let r = post(&app, &format!("{HOOKS}/{other}/deliveries/{did}/retry"), json!(null)).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);

    token.cancel();
    task.await.unwrap().unwrap();
}

#[tokio::test]
async fn changes_made_while_stopped_are_sent_after_a_restart_exactly_once() {
    let dir = tempfile::tempdir().unwrap();
    let mut rx = Receiver::start().await;
    let hook;
    {
        let (_cms, app) = open_cms(dir.path()).await;
        hook = create_hook(&app, json!({ "name": "Rebuild", "url": rx.url })).await.0;
        // Nothing runs the background work: the publishes wait in the event log.
        for t in ["One", "Two"] {
            let id = create_page(&app, t).await;
            publish(&app, &id).await;
        }
    }
    let (cms, app) = open_cms(dir.path()).await;
    let (token, task) = run(&cms);
    let (_, p, _) = rx.next().await;
    let ops: Vec<_> = p["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["op"].clone())
        .collect();
    assert_eq!(ops, [json!("publish"), json!("publish")], "{p}");
    rx.nothing().await;
    newest_delivery(&app, &hook, |d| d["status"] == "delivered").await;
    token.cancel();
    task.await.unwrap().unwrap();

    // And not again on the next start.
    let (cms, _app) = open_cms(dir.path()).await;
    let (token, task) = run(&cms);
    rx.nothing().await;
    token.cancel();
    task.await.unwrap().unwrap();
}

#[tokio::test]
async fn test_pings_rotation_pausing_and_deletion() {
    let dir = tempfile::tempdir().unwrap();
    let (cms, app) = open_cms(dir.path()).await;
    let (token, task) = run(&cms);
    let mut rx = Receiver::start().await;
    let (hook, secret) = create_hook(&app, json!({ "name": "Ping", "url": rx.url })).await;

    let r = post(&app, &format!("{HOOKS}/{hook}/test"), json!(null)).await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.body);
    let (h, p, raw) = rx.next().await;
    verify(&h, &secret, &raw);
    assert_eq!(p["test"], true);
    assert_eq!(p["events"], json!([]));

    // The secret is stored encrypted.
    let pool = sqlx::SqlitePool::connect(&format!("sqlite:{}", dir.path().join("cms.db").display()))
        .await
        .unwrap();
    let stored: String = sqlx::query_scalar("SELECT secret FROM hazel_webhooks")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(stored.starts_with("v1:") && !stored.contains(&secret[6..]), "{stored}");
    assert!(dir.path().join("cms.key").exists());

    let r = post(&app, &format!("{HOOKS}/{hook}/secret"), json!(null)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let new_secret = r.body["secret"].as_str().unwrap().to_owned();
    assert_ne!(new_secret, secret);
    post(&app, &format!("{HOOKS}/{hook}/test"), json!(null)).await;
    let (h, _, raw) = rx.next().await;
    verify(&h, &new_secret, &raw);

    // Paused: changes are not queued, and not sent later either.
    let r = send(
        &app,
        Method::PATCH,
        &format!("{HOOKS}/{hook}"),
        Some(json!({ "active": false })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["active"], false);
    let id = create_page(&app, "Quiet").await;
    publish(&app, &id).await;
    rx.nothing().await;
    send(
        &app,
        Method::PATCH,
        &format!("{HOOKS}/{hook}"),
        Some(json!({ "active": true })),
        &[],
    )
    .await;
    rx.nothing().await;

    let r = send(&app, Method::DELETE, &format!("{HOOKS}/{hook}"), None, &[]).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(
        get(&app, &format!("{HOOKS}/{hook}")).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        get(&app, &format!("{HOOKS}/{hook}/deliveries")).await.status,
        StatusCode::NOT_FOUND
    );
    let r = get(&app, "/admin/api/audit").await;
    let actions: Vec<&str> = r.body["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e["action"].as_str())
        .filter(|a| a.starts_with("webhook."))
        .collect();
    assert_eq!(
        actions,
        [
            "webhook.delete",
            "webhook.update",
            "webhook.update",
            "webhook.rotate_secret",
            "webhook.create"
        ]
    );

    token.cancel();
    task.await.unwrap().unwrap();
}

#[tokio::test]
async fn bad_webhooks_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (_cms, app) = open_cms(dir.path()).await;
    let r = post(
        &app,
        HOOKS,
        json!({ "name": " ", "url": "ftp://x", "collections": ["nope"], "ops": ["publish", "explode"] }),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    let paths: Vec<&str> = r.body["errors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["path"].as_str().unwrap())
        .collect();
    assert_eq!(paths, ["/name", "/url", "/collections/0", "/ops/1"]);
    let r = post(
        &app,
        HOOKS,
        json!({ "name": "x", "url": "https://example.com", "extra": 1 }),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    // Editors cannot see or manage webhooks.
    let r = send(&app, Method::GET, HOOKS, None, &[("x-test-role", "editor")]).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn without_a_secret_key_webhooks_are_unavailable() {
    let pool = sqlx::SqlitePool::connect("sqlite::memory:").await.unwrap();
    let cms = hazel_cms::Cms::builder()
        .models_dir(models_dir())
        .database(hazel_cms::Database::pool(pool))
        .identity(TestIdentity)
        .build()
        .await
        .unwrap();
    let app = cms.router();
    let r = post(&app, HOOKS, json!({ "name": "x", "url": "https://example.com/hook" })).await;
    assert_eq!(r.status, StatusCode::SERVICE_UNAVAILABLE, "{}", r.body);
    assert_eq!(r.body["code"], "webhooks_unavailable");
}

async fn create_child(app: &Router, title: &str, parent: &str, body: &str) -> String {
    let r = post(
        app,
        PAGES,
        json!({ "data": { "title": title, "body": body }, "parent_id": parent }),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    r.body["id"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn a_subtree_move_sends_one_delivery_naming_the_affected_pages() {
    let dir = tempfile::tempdir().unwrap();
    let (cms, app) = open_cms_with(dir.path(), Duration::from_millis(300)).await;
    let (token, task) = run(&cms);
    let mut rx = Receiver::start().await;

    let guides = create_page(&app, "Guides").await;
    let setup = create_child(&app, "Setup", &guides, "").await;
    let linux = create_child(&app, "Linux", &setup, "").await;
    let mac = create_child(&app, "Mac", &setup, "").await;
    let docs = create_page(&app, "Docs").await;
    let home = create_page(&app, "Home").await;
    let r = send(
        &app,
        Method::PATCH,
        &format!("{PAGES}/{home}"),
        Some(json!({ "data": { "body": "Start with [[Setup]]." } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let (_hook, _) = create_hook(
        &app,
        json!({ "name": "Rebuild", "url": rx.url, "ops": ["publish", "move"], "drafts": true }),
    )
    .await;

    // Publishing in a burst: one delivery with every event.
    for id in [&guides, &setup, &linux, &mac, &docs, &home] {
        publish(&app, id).await;
    }
    let (_, payload, _) = rx.next().await;
    let events = payload["events"].as_array().unwrap();
    assert_eq!(events.len(), 6, "{payload}");
    rx.nothing().await;

    // Moving Setup under Docs: one move event; Linux, Mac and Home are affected.
    let r = post(&app, &format!("{PAGES}/{setup}/move"), json!({ "parent_id": docs })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let (_, payload, _) = rx.next().await;
    let events = payload["events"].as_array().unwrap();
    assert_eq!(events.len(), 1, "{payload}");
    assert_eq!(events[0]["op"], "move");
    assert_eq!(events[0]["path"], "docs/setup");
    assert_eq!(events[0]["old_path"], "guides/setup");
    let mut want = vec![linux.clone(), mac.clone()];
    want.sort();
    // Draft links: Home links to Setup in its draft too.
    let mut with_home = want.clone();
    with_home.push(home.clone());
    with_home.sort();
    assert_eq!(events[0]["affected"], json!(with_home), "{payload}");

    // Publishing the move changes public URLs: the same pages are affected.
    publish(&app, &setup).await;
    let (_, payload, _) = rx.next().await;
    let events = payload["events"].as_array().unwrap();
    assert_eq!(events.len(), 1, "{payload}");
    assert_eq!(events[0]["op"], "publish");
    assert_eq!(events[0]["old_path"], "guides/setup");
    assert_eq!(events[0]["affected"], json!(with_home), "{payload}");
    rx.nothing().await;

    token.cancel();
    task.await.unwrap().unwrap();
}

/// A site rebuilds when a content type it reads changes, as what it reads from it does too.
#[tokio::test]
async fn a_changed_content_type_reaches_the_webhooks() {
    let dir = tempfile::tempdir().unwrap();
    let (cms, app) = open_cms(dir.path()).await;
    let mut rx = Receiver::start().await;
    let r = post(&app, HOOKS, json!({ "name": "Site", "url": rx.url })).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let stop = CancellationToken::new();
    let run = tokio::spawn({
        let (cms, stop) = (cms.clone(), stop.clone());
        async move { cms.run(stop).await }
    });
    let put = async |name: &str, public: bool| {
        let def = json!({ "label": name, "public": public, "title_field": "title", "fields": { "title": { "type": "string" } } });
        let r = send(&app, Method::PUT, &format!("/admin/api/models/{name}"), Some(def), &[]).await;
        assert!(r.status.is_success(), "{}", r.body);
    };
    put("shows", true).await;
    let (_, body, _) = rx.next().await;
    let e = &body["events"][0];
    assert_eq!(
        (&e["op"], &e["collection"], &e["id"]),
        (&json!("model"), &json!("shows"), &json!(""))
    );
    assert_eq!(e["public"], true);
    // What the public API never served is nothing a site hears about; what it stops serving is.
    put("internal", false).await;
    rx.nothing().await;
    put("shows", false).await;
    assert_eq!(rx.next().await.1["events"][0]["collection"], "shows");
    stop.cancel();
    run.await.unwrap().unwrap();
}

#[tokio::test]
async fn comments_reach_only_webhooks_that_name_them() {
    let dir = tempfile::tempdir().unwrap();
    let (cms, app) = open_cms(dir.path()).await;
    let _running = run(&cms);
    let mut named = Receiver::start().await;
    let mut all = Receiver::start().await;
    let page = create_page(&app, "A").await;
    create_hook(
        &app,
        json!({ "name": "Comments", "url": named.url, "ops": ["comment"] }),
    )
    .await;
    create_hook(
        &app,
        json!({ "name": "All", "url": all.url, "ops": [], "drafts": true }),
    )
    .await;
    let thread = post(
        &app,
        &format!("{PAGES}/{page}/comments"),
        json!({ "body": "Just for us" }),
    )
    .await;
    let (_, payload, raw) = named.next().await;
    let e = &payload["events"][0];
    assert_eq!(
        (&e["op"], &e["collection"], &e["id"]),
        (&json!("comment"), &json!("pages"), &json!(page))
    );
    assert_eq!((&e["thread"], &e["comment"]), (&thread.body["id"], &thread.body["id"]));
    assert!(!String::from_utf8_lossy(&raw).contains("Just for us"));
    // Later ones come, too, and nothing twice.
    let answer = json!({ "body": "Yes", "thread": thread.body["id"] });
    post(&app, &format!("{PAGES}/{page}/comments"), answer).await;
    let (_, payload, _) = named.next().await;
    assert_eq!(payload["events"].as_array().unwrap().len(), 1);
    assert_ne!(payload["events"][0]["comment"], thread.body["id"]);
    named.nothing().await;
    all.nothing().await;
}
