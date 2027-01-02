//! The SSE event streams and `Cms::subscribe`: order, resume, reset, filtering and shutdown.

mod common;

use std::time::Duration;

use axum::Router;
use axum::body::Body;
use common::*;
use http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

const PAGES: &str = "/admin/api/collections/pages/entries";
const NOTES: &str = "/admin/api/collections/notes/entries";

/// The repository's models plus `notes`, a collection the public API does not serve.
async fn cms() -> (hazel_cms::Cms, Router, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let models = dir.path().join("models");
    std::fs::create_dir(&models).unwrap();
    for f in std::fs::read_dir(models_dir()).unwrap() {
        let f = f.unwrap();
        std::fs::copy(f.path(), models.join(f.file_name())).unwrap();
    }
    std::fs::write(
        models.join("notes.yaml"),
        "label: Notes\nkind: collection\npublic: false\ntitle_field: title\nfields:\n  title:\n    type: string\n    required: true\n",
    )
    .unwrap();
    let cms = hazel_cms::Cms::builder()
        .models_dir(models)
        .database(hazel_cms::Database::path(dir.path().join("cms.db")))
        .identity(TestIdentity)
        .build()
        .await
        .unwrap();
    let app = cms.router();
    (cms, app, dir)
}

#[derive(Debug, Default)]
struct Msg {
    event: String,
    id: Option<String>,
    data: Value,
    retry: Option<u64>,
}

/// An open event stream, read one event at a time.
struct Stream {
    body: Body,
    buf: String,
}

async fn open(app: &Router, uri: &str, headers: &[(&str, &str)]) -> Stream {
    let (status, stream) = try_open(app, uri, headers).await;
    assert_eq!(status, StatusCode::OK, "{uri}");
    stream.unwrap()
}

async fn try_open(app: &Router, uri: &str, headers: &[(&str, &str)]) -> (StatusCode, Option<Stream>) {
    let mut req = Request::get(uri);
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let res = app.clone().oneshot(req.body(Body::empty()).unwrap()).await.unwrap();
    let status = res.status();
    if status != StatusCode::OK {
        return (status, None);
    }
    assert_eq!(res.headers()["content-type"], "text/event-stream");
    assert_eq!(res.headers()["cache-control"], "no-cache");
    (
        status,
        Some(Stream {
            body: res.into_body(),
            buf: String::new(),
        }),
    )
}

impl Stream {
    /// The next event, or `None` when the stream ended. Panics after `wait` without one.
    async fn next_within(&mut self, wait: Duration) -> Option<Msg> {
        tokio::time::timeout(wait, self.read()).await.expect("an event in time")
    }

    async fn next(&mut self) -> Option<Msg> {
        self.next_within(Duration::from_secs(5)).await
    }

    /// The next `content` event.
    async fn content(&mut self) -> Value {
        loop {
            let m = self.next().await.expect("the stream is open");
            if m.event == "content" {
                assert_eq!(m.id.as_deref(), Some(m.data["seq"].to_string().as_str()));
                return m.data;
            }
            assert_eq!(m.event, "heartbeat", "{m:?}");
        }
    }

    /// Asserts that nothing arrives for a moment.
    async fn quiet(&mut self) {
        if let Ok(m) = tokio::time::timeout(Duration::from_millis(300), self.read()).await {
            panic!("expected no event, got {m:?}");
        }
    }

    async fn read(&mut self) -> Option<Msg> {
        loop {
            if let Some(end) = self.buf.find("\n\n") {
                let block: String = self.buf.drain(..end + 2).collect();
                let mut m = Msg::default();
                let mut data = String::new();
                for line in block.lines() {
                    let (k, v) = line.split_once(':').unwrap_or((line, ""));
                    let v = v.strip_prefix(' ').unwrap_or(v);
                    match k {
                        "event" => m.event = v.to_owned(),
                        "id" => m.id = Some(v.to_owned()),
                        "data" => data.push_str(v),
                        "retry" => m.retry = v.parse().ok(),
                        _ => {}
                    }
                }
                m.data = serde_json::from_str(&data).unwrap_or(Value::Null);
                return Some(m);
            }
            match self.body.frame().await {
                None => return None,
                Some(f) => {
                    if let Ok(bytes) = f.unwrap().into_data() {
                        self.buf.push_str(std::str::from_utf8(&bytes).unwrap());
                    }
                }
            }
        }
    }
}

async fn create(app: &Router, title: &str) -> String {
    let r = post(app, PAGES, json!({ "data": { "title": title } })).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    r.body["id"].as_str().unwrap().to_owned()
}

async fn publish(app: &Router, id: &str) {
    let r = post(app, &format!("{PAGES}/{id}/publish"), json!(null)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

#[tokio::test]
async fn a_client_that_reconnects_gets_every_missed_publish_once_in_order() {
    let (_cms, app, _dir) = cms().await;
    let mut s = open(&app, "/api/v1/events", &[]).await;
    let a = create(&app, "A").await;
    publish(&app, &a).await;
    let first = s.content().await;
    assert_eq!(first["op"], "publish");
    assert_eq!(first["id"], a.as_str());
    assert!(first.get("by").is_none(), "the public stream does not say who: {first}");
    let last_id = first["seq"].to_string();
    drop(s);

    // Three publishes (and their draft saves) while the client is away.
    let mut ids = vec![];
    for t in ["B", "C", "D"] {
        let id = create(&app, t).await;
        publish(&app, &id).await;
        ids.push(id);
    }

    let mut s = open(&app, "/api/v1/events", &[("last-event-id", &last_id)]).await;
    let mut seen = vec![];
    for _ in 0..3 {
        let e = s.content().await;
        assert_eq!(e["op"], "publish");
        seen.push(e["id"].as_str().unwrap().to_owned());
    }
    assert_eq!(seen, ids);
    s.quiet().await;

    // Then live, still once each.
    let e = create(&app, "E").await;
    publish(&app, &e).await;
    assert_eq!(s.content().await["id"], e.as_str());
    s.quiet().await;

    // `?after=` resumes the same way, for clients that cannot set headers.
    let mut s = open(&app, &format!("/api/v1/events?after={last_id}"), &[]).await;
    assert_eq!(s.content().await["id"], ids[0].as_str());
}

#[tokio::test]
async fn the_admin_stream_shows_every_change_and_who_made_it() {
    let (_cms, app, _dir) = cms().await;
    let mut admin = open(&app, "/admin/api/events", &[]).await;
    let mut public = open(&app, "/api/v1/events", &[]).await;

    let parent = create(&app, "Guides").await;
    let e = admin.content().await;
    assert_eq!(
        (
            e["op"].as_str(),
            e["collection"].as_str(),
            e["path"].as_str(),
            e["by"].as_str()
        ),
        (Some("create"), Some("pages"), Some("guides"), Some("tester"))
    );
    assert_eq!(e["rev"], 1);

    let child = create(&app, "Setup").await;
    assert_eq!(admin.content().await["op"], "create");
    let r = send(
        &app,
        Method::PATCH,
        &format!("{PAGES}/{child}"),
        Some(json!({ "parent_id": parent })),
        &[("x-test-user", "eli")],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let e = admin.content().await;
    assert_eq!(
        (
            e["op"].as_str(),
            e["path"].as_str(),
            e["old_path"].as_str(),
            e["by"].as_str()
        ),
        (Some("move"), Some("guides/setup"), Some("setup"), Some("eli"))
    );
    let r = send(
        &app,
        Method::PATCH,
        &format!("{PAGES}/{child}"),
        Some(json!({ "data": { "title": "Setup!" } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(admin.content().await["op"], "update");

    // Publishing, unpublishing and deleting reach both streams, in the same order.
    publish(&app, &parent).await;
    publish(&app, &child).await;
    let r = post(&app, &format!("{PAGES}/{child}/unpublish"), json!(null)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    publish(&app, &child).await;
    let r = send(&app, Method::DELETE, &format!("{PAGES}/{child}"), None, &[]).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    let ops = ["publish", "publish", "unpublish", "publish", "delete"];
    let mut admin_seqs = vec![];
    for op in ops {
        let e = admin.content().await;
        assert_eq!(e["op"], op, "{e}");
        admin_seqs.push(e["seq"].clone());
    }
    let mut public_seqs = vec![];
    for op in ops {
        let e = public.content().await;
        assert_eq!(e["op"], op, "{e}");
        public_seqs.push(e["seq"].clone());
    }
    assert_eq!(admin_seqs, public_seqs);
    public.quiet().await;

    // A draft that was never published is deleted silently, as far as the public knows.
    let draft = create(&app, "Draft").await;
    let r = send(&app, Method::DELETE, &format!("{PAGES}/{draft}"), None, &[]).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(admin.content().await["op"], "create");
    assert_eq!(admin.content().await["op"], "delete");
    public.quiet().await;
}

#[tokio::test]
async fn streams_filter_by_collection() {
    let (_cms, app, _dir) = cms().await;
    let mut public = open(&app, "/api/v1/events", &[]).await;
    let mut notes_only = open(&app, "/admin/api/events?collections=notes", &[]).await;
    let mut pages_only = open(&app, "/admin/api/events?collections=pages,settings", &[]).await;

    let r = post(&app, NOTES, json!({ "data": { "title": "Private" } })).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let note = r.body["id"].as_str().unwrap().to_owned();
    let r = post(&app, &format!("{NOTES}/{note}/publish"), json!(null)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let page = create(&app, "Page").await;
    publish(&app, &page).await;

    assert_eq!(notes_only.content().await["op"], "create");
    assert_eq!(notes_only.content().await["op"], "publish");
    notes_only.quiet().await;
    let e = pages_only.content().await;
    assert_eq!(
        (e["collection"].as_str(), e["op"].as_str()),
        (Some("pages"), Some("create"))
    );
    assert_eq!(pages_only.content().await["op"], "publish");
    // The public stream never mentions a collection the public API does not serve.
    let e = public.content().await;
    assert_eq!(
        (e["collection"].as_str(), e["op"].as_str()),
        (Some("pages"), Some("publish"))
    );
    public.quiet().await;

    let status = |uri: &'static str, headers: &'static [(&'static str, &'static str)]| {
        let app = app.clone();
        async move { try_open(&app, uri, headers).await.0 }
    };
    assert_eq!(
        status("/api/v1/events?collections=notes", &[]).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        status("/api/v1/events?collections=nope", &[]).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        status("/admin/api/events?collections=nope", &[]).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        status("/api/v1/events?colections=pages", &[]).await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(status("/api/v1/events?after=x", &[]).await, StatusCode::BAD_REQUEST);
    assert_eq!(
        status("/api/v1/events", &[("last-event-id", "-1")]).await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        status("/admin/api/events", &[("x-test-anonymous", "1")]).await,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn no_gap_or_duplicate_between_replay_and_live() {
    let (_cms, app, _dir) = cms().await;
    const N: usize = 60;
    // Writes go on while the client connects and replays from the start.
    let writer = {
        let app = app.clone();
        tokio::spawn(async move {
            for i in 0..N {
                create(&app, &format!("Page {i}")).await;
                tokio::task::yield_now().await;
            }
        })
    };
    tokio::time::sleep(Duration::from_millis(5)).await;
    let mut s = open(&app, "/admin/api/events?after=0", &[]).await;
    let mut seqs = vec![];
    while seqs.len() < N {
        seqs.push(s.content().await["seq"].as_i64().unwrap());
    }
    writer.await.unwrap();
    s.quiet().await;
    assert_eq!(seqs, (1..=N as i64).collect::<Vec<_>>());
}

#[tokio::test]
async fn a_resume_point_older_than_the_log_gets_a_reset() {
    let (cms, app, _dir) = cms().await;
    let a = create(&app, "A").await;
    publish(&app, &a).await;
    create(&app, "B").await;

    // Nothing was pruned yet: resuming from 1 replays.
    let mut s = open(&app, "/admin/api/events", &[("last-event-id", "1")]).await;
    assert_eq!(s.content().await["seq"], 2);
    drop(s);

    // Pruning keeps only the newest event (seq 3).
    let removed = cms
        .store()
        .prune_events(&hazel_cms_core::time::from_now(3600))
        .await
        .unwrap();
    assert_eq!(removed, 2);
    let mut s = open(&app, "/admin/api/events", &[("last-event-id", "1")]).await;
    let m = s.next().await.unwrap();
    assert_eq!((m.event.as_str(), m.id.as_deref()), ("reset", Some("3")));
    assert_eq!(m.data, json!({ "seq": 3 }));
    // After the reset, live as usual.
    create(&app, "C").await;
    assert_eq!(s.content().await["seq"], 4);

    // An id from the future (another database, say) resets too; the newest still replays.
    let mut s = open(&app, "/admin/api/events", &[("last-event-id", "99")]).await;
    assert_eq!(s.next().await.unwrap().event, "reset");
    s.quiet().await;
    let mut s = open(&app, "/admin/api/events", &[("last-event-id", "2")]).await;
    assert_eq!(s.content().await["seq"], 3);
}

#[tokio::test]
async fn shutdown_ends_streams_with_a_retry_hint() {
    let (cms, app, _dir) = cms().await;
    let token = tokio_util::sync::CancellationToken::new();
    let task = tokio::spawn(cms.clone().run(token.clone()));
    let mut s = open(&app, "/api/v1/events", &[]).await;
    token.cancel();
    task.await.unwrap().unwrap();
    let m = s.next().await.expect("a last message");
    assert_eq!(m.retry, Some(2000));
    assert!(s.next().await.is_none(), "the stream ends");
}

#[tokio::test]
async fn subscribe_gets_every_change_in_order() {
    let (cms, app, _dir) = cms().await;
    let mut rx = cms.subscribe();
    // Changes made before run() starts are still delivered.
    let a = create(&app, "A").await;
    let token = tokio_util::sync::CancellationToken::new();
    let task = tokio::spawn(cms.clone().run(token.clone()));
    publish(&app, &a).await;
    let mut got = vec![];
    for _ in 0..2 {
        let e = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap();
        got.push((e.seq, e.op, e.entry_id == a, e.public));
    }
    assert_eq!(
        got,
        vec![
            (1, "create".to_owned(), true, false),
            (2, "publish".to_owned(), true, true)
        ]
    );
    token.cancel();
    task.await.unwrap().unwrap();
}

/// Streams of the admin API say that the content types changed, and end: the next one follows the new ones too.
#[tokio::test]
async fn a_changed_content_type_is_told_to_open_admins_only() {
    let (_cms, app, _dir) = cms().await;
    let mut admin = open(&app, "/admin/api/events?collections=pages", &[]).await;
    let mut public = open(&app, "/api/v1/events", &[]).await;
    let def = json!({ "label": "Shows", "title_field": "title", "fields": { "title": { "type": "string" } } });
    let r = send(&app, Method::PUT, "/admin/api/models/shows", Some(def), &[]).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let told = admin.next().await.unwrap();
    assert_eq!(told.event, "models");
    assert!(!told.data.to_string().contains("shows"), "names nothing: {}", told.data);
    let last = admin.next().await.unwrap();
    assert!(last.retry.is_some(), "{last:?}");
    assert!(admin.next().await.is_none());

    let from = [("last-event-id", told.id.as_deref().unwrap())];
    let mut again = open(&app, "/admin/api/events", &from).await;
    let r = post(
        &app,
        "/admin/api/collections/shows/entries",
        json!({ "data": { "title": "Gala" } }),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    assert_eq!(again.content().await["collection"], "shows");
    public.quiet().await;
    // Recent changes are changes to entries.
    let changes = get(&app, "/admin/api/changes").await.body;
    assert_eq!(changes["items"].as_array().unwrap().len(), 1, "{changes}");
}

#[tokio::test]
async fn comments_reach_only_who_may_read_them() {
    let (_cms, app, _dir) = cms().await;
    let page = post(&app, PAGES, json!({ "data": { "title": "A" } })).await.body;
    let comments = format!("{PAGES}/{}/comments", page["id"].as_str().unwrap());
    let mut admin = open(&app, "/admin/api/events", &[]).await;
    let mut notes_only = open(&app, "/admin/api/events?collections=notes", &[]).await;
    let mut public = open(&app, "/api/v1/events", &[]).await;
    let thread = post(&app, &comments, json!({ "body": "Why?" })).await.body;
    let m = admin.next().await.unwrap();
    assert_eq!((m.event.as_str(), m.id), ("comment", None));
    assert_eq!(
        m.data,
        json!({ "collection": "pages", "id": page["id"], "thread": thread["id"] })
    );
    let one = format!("{comments}/{}", thread["id"].as_str().unwrap());
    send(&app, Method::PATCH, &one, Some(json!({ "resolved": true })), &[]).await;
    assert_eq!(admin.next().await.unwrap().event, "comment");
    send(&app, Method::DELETE, &one, None, &[]).await;
    assert_eq!(admin.next().await.unwrap().event, "comment");
    notes_only.quiet().await;
    public.quiet().await;
}

#[tokio::test]
async fn only_the_person_is_told_about_notifications() {
    let (_cms, app, _dir) = cms().await;
    let page = post(&app, PAGES, json!({ "data": { "title": "A" } })).await.body;
    let comments = format!("{PAGES}/{}/comments", page["id"].as_str().unwrap());
    // It comes whatever collections they look at.
    let mut author = open(&app, "/admin/api/events?collections=notes", &[]).await;
    let mut other = open(&app, "/admin/api/events?collections=notes", &[("x-test-user", "ben")]).await;
    let mut public = open(&app, "/api/v1/events", &[]).await;
    let why = Some(json!({ "body": "Why?" }));
    send(&app, Method::POST, &comments, why, &[("x-test-user", "ben")]).await;
    let m = author.next().await.unwrap();
    assert_eq!((m.event.as_str(), m.id, m.data), ("notifications", None, json!({})));
    other.quiet().await;
    public.quiet().await;
}
