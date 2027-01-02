//! Live editing over real WebSockets: two people in one text, what becomes a version and what does not, and who
//! is kept out. The routes of a space are in `space_permissions.rs` too.

mod common;

use std::time::Duration;

use axum::Router;
use base64::Engine;
use common::*;
use futures_util::{SinkExt, StreamExt};
use hazel_cms::{Role, SpaceRole};
use http::{Method, StatusCode};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{self, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};
use yrs::updates::decoder::Decode;
use yrs::{Doc, GetString, Map, MapRef, OffsetKind, Options, Out, ReadTxn, StateVector, Text, Transact, Update};

const FIELDS: &str = "
kind: tree
title_field: title
slug_field: slug
fields:
  title: { type: string, required: true }
  slug: { type: string }
  body: { type: string, x-cms-widget: markdown }
  x: { type: array, items: {} }
";

type Who = [(&'static str, &'static str); 2];
const ANN: Who = [("x-test-user", "ann"), ("x-test-role", "viewer")];
const BEN: Who = [("x-test-user", "ben"), ("x-test-role", "viewer")];
const EDITOR: Who = [("x-test-user", "ed"), ("x-test-role", "editor")];
const ADMIN: Who = [("x-test-user", "root"), ("x-test-role", "admin")];

struct Fixture {
    cms: hazel_cms::Cms,
    app: Router,
    host: String,
    space: String,
    dir: tempfile::TempDir,
}

async fn cms(dir: &std::path::Path, live: bool) -> hazel_cms::Cms {
    let model = |name: &str, extra: &str| hazel_cms::Model::from_yaml(name, &format!("{FIELDS}{extra}\n")).unwrap();
    let blocks = "
title_field: title
fields:
  title: { type: string }
  parts:
    type: array
    x-cms-widget: blocks
    items:
      oneOf:
        - { type: object, properties: { type: { const: note }, text: { type: string } }, required: [type] }
      discriminator: { propertyName: type }
";
    hazel_cms::Cms::builder()
        .models(vec![
            model("pages", ""),
            model("notes", "personal: true"),
            model("wiki", "spaces: true"),
            model("docs", "localized: true"),
            hazel_cms::Model::from_yaml("blocks", blocks).unwrap(),
        ])
        .locales(["en", "de"])
        .database(hazel_cms::Database::path(dir.join("cms.db")))
        .media(hazel_cms::Media::fs(dir.join("media")))
        .identity(TestIdentity)
        .space_creators(Role::Viewer)
        .live_editing(live)
        .delete_unused_media_after(Some(Duration::ZERO))
        .build()
        .await
        .unwrap()
}

async fn serve(app: &Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let host = listener.local_addr().unwrap().to_string();
    let app = app.clone();
    tokio::spawn(async move { axum::serve(listener, app).await });
    host
}

async fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let cms = cms(dir.path(), true).await;
    let app = cms.router();
    let host = serve(&app).await;
    let space = cms.create_space("Team", "ann", Some("Ann")).await.unwrap().id;
    cms.add_space_member(&space, "ben", Some("Ben"), SpaceRole::Editor, "ann")
        .await
        .unwrap();
    Fixture {
        cms,
        app,
        host,
        space,
        dir,
    }
}

impl Fixture {
    fn wiki(&self) -> String {
        format!("/admin/api/spaces/{}/collections/wiki/entries", self.space)
    }

    async fn page(&self, entries: &str, who: &Who) -> String {
        let data = json!({ "data": { "title": "Plan", "body": "One two three." } });
        let r = send(&self.app, Method::POST, entries, Some(data), who).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
        format!("{entries}/{}", r.body["id"].as_str().unwrap())
    }

    async fn call(&self, method: Method, uri: &str, body: Option<Value>, who: &Who) -> Res {
        send(&self.app, method, uri, body, who).await
    }

    async fn read(&self, page: &str) -> Value {
        self.call(Method::GET, page, None, &ANN).await.body
    }

    async fn revisions(&self, page: &str) -> Vec<Value> {
        let r = self.call(Method::GET, &format!("{page}/revisions"), None, &ANN).await;
        r.body["items"].as_array().unwrap().clone()
    }

    async fn join(&self, page: &str, who: &Who) -> Editor {
        Editor::open(&self.host, &format!("{page}/live"), who).await.unwrap()
    }
}

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// Connects as a browser on `origin` would. The error is the status of the refusal.
async fn connect(host: &str, path: &str, who: &[(&'static str, &str)], origin: Option<&str>) -> Result<Socket, u16> {
    let mut req = format!("ws://{host}{path}").into_client_request().unwrap();
    for (k, v) in who {
        req.headers_mut().insert(*k, v.parse().unwrap());
    }
    if let Some(o) = origin {
        req.headers_mut().insert("origin", o.parse().unwrap());
    }
    match tokio_tungstenite::connect_async(req).await {
        Ok((socket, _)) => Ok(socket),
        Err(tungstenite::Error::Http(r)) => Err(r.status().as_u16()),
        Err(e) => panic!("{e}"),
    }
}

/// What the page editor is to the server.
struct Editor {
    socket: Socket,
    doc: Doc,
    data: MapRef,
    id: String,
    /// Names of who is here, as last heard.
    people: Vec<String>,
}

fn doc() -> Doc {
    Doc::with_options(Options {
        offset_kind: OffsetKind::Utf16,
        ..Options::default()
    })
}

impl Editor {
    async fn open(host: &str, path: &str, who: &Who) -> Result<Editor, u16> {
        let mut socket = connect(host, path, who, Some(&format!("http://{host}"))).await?;
        let hello = match next(&mut socket).await {
            Some(Message::Text(t)) => serde_json::from_str::<Value>(&t).unwrap(),
            m => panic!("no hello: {m:?}"),
        };
        assert_eq!(hello["type"], "hello");
        let doc = doc();
        let data = doc.get_or_insert_map("data");
        let mut e = Editor {
            socket,
            doc,
            data,
            id: hello["doc"].as_str().unwrap().to_owned(),
            people: Vec::new(),
        };
        while !e.take().await {}
        Ok(e)
    }

    /// Takes in one message; whether it was a change of the text.
    async fn take(&mut self) -> bool {
        match next(&mut self.socket).await {
            Some(Message::Binary(b)) => {
                let update = Update::decode_v1(&b).unwrap();
                self.doc.transact_mut().apply_update(update).unwrap();
                true
            }
            Some(Message::Text(t)) => {
                let v: Value = serde_json::from_str(&t).unwrap();
                if v["type"] == "people" {
                    self.people = v["people"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|p| p["id"].as_str().unwrap().to_owned())
                        .collect();
                }
                false
            }
            m => panic!("the connection ended: {m:?}"),
        }
    }

    fn body(&self) -> String {
        self.text_of("body")
    }

    fn text_of(&self, field: &str) -> String {
        let txn = self.doc.transact();
        match self.data.get(&txn, field) {
            Some(Out::YText(t)) => t.get_string(&txn),
            other => panic!("no {field}: {other:?}"),
        }
    }

    /// Inserts `text` into the body, without sending it.
    fn write(&self, at: u32, text: &str) -> Vec<u8> {
        let Some(Out::YText(body)) = self.data.get(&self.doc.transact(), "body") else {
            panic!("no body")
        };
        let mut txn = self.doc.transact_mut();
        body.insert(&mut txn, at, text);
        txn.encode_update_v1()
    }

    async fn type_in(&mut self, at: u32, text: &str) {
        let update = self.write(at, text);
        self.socket.send(Message::binary(update)).await.unwrap();
    }

    /// Until the server says it has what was typed. What a connection that ends has not been told of may be lost.
    async fn is_heard(&mut self) {
        loop {
            match next(&mut self.socket).await {
                Some(Message::Text(t)) if serde_json::from_str::<Value>(&t).unwrap()["type"] == "got" => return,
                Some(Message::Text(_)) => {}
                m => panic!("not heard: {m:?}"),
            }
        }
    }

    async fn sees(&mut self, body: &str) {
        while self.body() != body {
            self.take().await;
        }
    }

    /// The code the server closes the connection with.
    async fn end(&mut self) -> u16 {
        loop {
            match next(&mut self.socket).await {
                Some(Message::Close(Some(f))) => return f.code.into(),
                Some(Message::Binary(_) | Message::Text(_)) => {}
                m => panic!("ended without a reason: {m:?}"),
            }
        }
    }
}

async fn next(socket: &mut Socket) -> Option<Message> {
    loop {
        let m = tokio::time::timeout(Duration::from_secs(10), socket.next())
            .await
            .expect("the server says something");
        match m {
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
            Some(Ok(m)) => return Some(m),
            _ => return None,
        }
    }
}

fn base64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

#[tokio::test]
async fn two_people_write_one_text_and_a_save_names_both() {
    let f = fixture().await;
    let page = f.page(&f.wiki(), &ANN).await;
    let mut ann = f.join(&page, &ANN).await;
    // The same page through the other address of a space.
    let id = page.rsplit('/').next().unwrap();
    let other = format!("/admin/api/collections/wiki/entries/{id}/live?space={}", f.space);
    let mut ben = Editor::open(&f.host, &other, &BEN).await.unwrap();
    while ann.people != ["ann", "ben"] {
        ann.take().await;
    }
    assert_eq!(ann.id, ben.id);
    ann.type_in(0, "😀 ").await;
    ben.type_in(14, " Four.").await;
    ann.sees("😀 One two three. Four.").await;
    ben.sees("😀 One two three. Four.").await;

    // Kept, but no version, and nobody else sees it.
    tokio::time::sleep(Duration::from_millis(1300)).await;
    assert_eq!(f.revisions(&page).await.len(), 1);
    assert_eq!(f.read(&page).await["data"]["body"], "One two three.");

    // The save has what Ann typed a moment ago, even when it is not there yet.
    let late = ann.write(0, "Late ");
    let body = json!({ "doc": ann.id, "update": base64(&late), "message": "Together" });
    let r = f.call(Method::POST, &format!("{page}/live"), Some(body), &ANN).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["data"]["body"], "Late 😀 One two three. Four.");
    ben.sees("Late 😀 One two three. Four.").await;
    let all = f.revisions(&page).await;
    assert_eq!(all.len(), 2);
    assert_eq!(
        (&all[0]["created_by"], &all[0]["message"]),
        (&json!("ann"), &json!("Together"))
    );
    assert_eq!(all[0]["also_by"], json!(["ben"]), "{}", all[0]);

    // Nothing new: no version.
    let r = f
        .call(Method::POST, &format!("{page}/live"), Some(json!({})), &BEN)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(f.revisions(&page).await.len(), 2);

    drop(ben);
    while ann.people != ["ann"] {
        ann.take().await;
    }
}

#[tokio::test]
async fn a_save_from_elsewhere_joins_and_a_discard_goes_back_to_it() {
    let f = fixture().await;
    let page = f.page(&f.wiki(), &ANN).await;
    let mut ann = f.join(&page, &ANN).await;
    ann.type_in(14, " Four.").await;
    let mut h = BEN.to_vec();
    h.push(("if-match", "1"));
    let r = send(
        &f.app,
        Method::PATCH,
        &page,
        Some(json!({ "data": { "body": "1 two three." } })),
        &h,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    ann.sees("1 two three. Four.").await;

    let r = f.call(Method::DELETE, &format!("{page}/live"), None, &ANN).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    ann.sees("1 two three.").await;
    assert_eq!(f.revisions(&page).await.len(), 2);

    let r = f.call(Method::DELETE, &page, None, &ANN).await;
    assert!(r.status.is_success(), "{}", r.body);
    assert_eq!(ann.end().await, 4404);
}

#[tokio::test]
async fn what_was_typed_outlives_the_connection_and_the_server() {
    let f = fixture().await;
    let page = f.page(&f.wiki(), &ANN).await;
    let mut ann = f.join(&page, &ANN).await;
    let first = ann.id.clone();
    ann.type_in(14, " Four.").await;
    ann.socket.close(None).await.unwrap();
    while next(&mut ann.socket).await.is_some() {}
    tokio::time::sleep(Duration::from_millis(300)).await;

    let again = cms(f.dir.path(), true).await;
    let host = serve(&again.router()).await;
    let ben = Editor::open(&host, &format!("{page}/live"), &BEN).await.unwrap();
    assert_eq!(ben.id, first);
    assert_eq!(ben.body(), "One two three. Four.");
    // Ben saves what Ann typed.
    let r = send(
        &again.router(),
        Method::POST,
        &format!("{page}/live"),
        Some(json!({})),
        &BEN,
    )
    .await;
    assert_eq!(r.body["data"]["body"], "One two three. Four.", "{}", r.body);

    // A copy of another text cannot be saved into this one.
    let body = json!({ "doc": "other", "update": "" });
    let r = send(&again.router(), Method::POST, &format!("{page}/live"), Some(body), &BEN).await;
    assert_eq!(
        (r.status, &r.body["code"]),
        (StatusCode::CONFLICT, &json!("live_restarted"))
    );
}

#[tokio::test]
async fn only_who_may_save_gets_in() {
    let f = fixture().await;
    let shared = f.page(&f.wiki(), &ANN).await;
    let live = format!("{shared}/live");
    let own = format!("http://{}", f.host);
    let own = Some(own.as_str());
    let refused = async |who: &[(&'static str, &str)], path: &str, origin: Option<&str>| {
        connect(&f.host, path, who, origin).await.err()
    };
    f.cms
        .add_space_member(&f.space, "vic", None, SpaceRole::Viewer, "ann")
        .await
        .unwrap();
    let vic: Who = [("x-test-user", "vic"), ("x-test-role", "editor")];

    // Other sites, and programs that do not say who they are.
    assert_eq!(refused(&ANN, &live, Some("https://evil.example")).await, Some(403));
    assert_eq!(refused(&ANN, &live, Some("null")).await, Some(403));
    assert_eq!(refused(&ANN, &live, None).await, Some(403));
    assert_eq!(refused(&[("x-test-anonymous", "1")], &live, own).await, Some(401));
    // Only reads there; not a member; not even as an admin.
    assert_eq!(refused(&vic, &live, own).await, Some(403));
    assert_eq!(refused(&EDITOR, &live, own).await, Some(404));
    assert_eq!(refused(&ADMIN, &live, own).await, Some(404));
    // The id alone opens nothing: not outside of the space, and not from another one.
    let id = shared.rsplit('/').next().unwrap();
    let mine = f.cms.create_space("Mine", "ed", None).await.unwrap().id;
    for path in [
        format!("/admin/api/collections/wiki/entries/{id}/live"),
        format!("/admin/api/collections/wiki/entries/{id}/live?space={mine}"),
        format!("/admin/api/collections/pages/entries/{id}/live"),
        format!("/admin/api/spaces/{mine}/collections/wiki/entries/{id}/live"),
    ] {
        assert_eq!(refused(&EDITOR, &path, own).await, Some(404), "{path}");
    }

    // A personal page is its owner's alone.
    let note = f.page("/admin/api/collections/notes/entries", &ANN).await;
    assert_eq!(f.join(&note, &ANN).await.body(), "One two three.");
    assert_eq!(refused(&ADMIN, &format!("{note}/live"), own).await, Some(404));

    // Keys save with PATCH.
    let (_, key) = f
        .cms
        .create_api_key("k", vec!["read:drafts".into(), "write:*".into()])
        .await
        .unwrap();
    let page = f.page("/admin/api/collections/pages/entries", &EDITOR).await;
    let bearer = format!("Bearer {key}");
    assert_eq!(
        refused(&[("authorization", &bearer)], &format!("{page}/live"), own).await,
        Some(403)
    );
    assert_eq!(refused(&BEN, &format!("{page}/live"), own).await, Some(403));
    assert_eq!(f.join(&page, &EDITOR).await.body(), "One two three.");

    // Not a WebSocket.
    let r = f.call(Method::GET, &live, None, &ANN).await;
    assert_eq!(
        (r.status, &r.body["code"]),
        (StatusCode::UPGRADE_REQUIRED, &json!("websocket_required"))
    );

    // Content blocks are saved with PATCH, and so is everything when live editing is off.
    let data = json!({ "data": { "title": "B" } });
    let r = f
        .call(
            Method::POST,
            "/admin/api/collections/blocks/entries",
            Some(data),
            &EDITOR,
        )
        .await;
    let path = format!(
        "/admin/api/collections/blocks/entries/{}/live",
        r.body["id"].as_str().unwrap()
    );
    assert_eq!(refused(&EDITOR, &path, own).await, Some(404));
    let off = cms(f.dir.path(), false).await.router();
    let host = serve(&off).await;
    let origin = format!("http://{host}");
    assert_eq!(connect(&host, &live, &ANN, Some(&origin)).await.err(), Some(404));
}

#[tokio::test]
async fn who_loses_the_right_is_out_at_once() {
    let f = fixture().await;
    let page = f.page(&f.wiki(), &ANN).await;
    let mut ann = f.join(&page, &ANN).await;
    let mut ben = f.join(&page, &BEN).await;
    let role = |r: SpaceRole| f.cms.set_space_role(&f.space, "ben", r, "ann");
    role(SpaceRole::Viewer).await.unwrap();
    assert_eq!(ben.end().await, 4403);

    role(SpaceRole::Editor).await.unwrap();
    let mut ben = f.join(&page, &BEN).await;
    f.cms.remove_space_member(&f.space, "ben", "ann").await.unwrap();
    // What he sends now, before he hears of it, does not arrive.
    let update = ben.write(0, "Nonsense ");
    let _ = ben.socket.send(Message::binary(update)).await;
    assert_eq!(ben.end().await, 4403);
    ann.type_in(0, "Still ").await;
    let r = f
        .call(
            Method::POST,
            &format!("{page}/live"),
            Some(json!({"doc": ann.id})),
            &ANN,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(!r.body["data"]["body"].as_str().unwrap().contains("Nonsense"));
}

#[tokio::test]
async fn nonsense_ends_the_connection_and_changes_nothing() {
    let f = fixture().await;
    let page = f.page(&f.wiki(), &ANN).await;
    let mut ann = f.join(&page, &ANN).await;
    for bad in [Message::binary(vec![255u8; 40]), Message::text("{\"type\":\"other\"}")] {
        let mut ben = f.join(&page, &BEN).await;
        ben.socket.send(bad).await.unwrap();
        assert_eq!(ben.end().await, 4400);
    }
    // Fields the model does not have, and values that do not fit, are typed, but not saved.
    let update = {
        let mut txn = ann.doc.transact_mut();
        ann.data.insert(&mut txn, "secret", "x");
        ann.data.insert(&mut txn, "title", 5);
        txn.encode_update_v1()
    };
    ann.socket.send(Message::binary(update)).await.unwrap();
    let all = ann.doc.transact().encode_state_as_update_v1(&StateVector::default());
    let body = json!({ "doc": ann.id, "update": base64(&all) });
    let r = f.call(Method::POST, &format!("{page}/live"), Some(body), &ANN).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(f.revisions(&page).await.len(), 1);
}

/// `data.x` as a value nested this deep, written by a client of its own.
fn nested(depth: usize) -> Vec<u8> {
    let mut u = vec![1, 1, 77, 0, 8 | 0x20, 1, 4];
    u.extend(b"data\x01x\x01");
    u.extend([117, 1].repeat(depth));
    u.extend([126, 0]);
    u
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_value_nested_too_deep_is_refused() {
    let f = fixture().await;
    let page = f.page(&f.wiki(), &ANN).await;
    let ann = f.join(&page, &ANN).await;
    // Deeper than the stack, and only deeper than what can be read back.
    for depth in [100_000, 126] {
        let mut ben = f.join(&page, &BEN).await;
        let update = nested(depth);
        let body = json!({ "doc": ben.id, "update": base64(&update) });
        ben.socket.send(Message::binary(update)).await.unwrap();
        assert_eq!(ben.end().await, 4400);
        let r = f.call(Method::POST, &format!("{page}/live"), Some(body), &BEN).await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    }
    drop(ann);
    // The deepest one is kept, and can be opened and discarded again.
    let mut ben = f.join(&page, &BEN).await;
    ben.socket.send(Message::binary(nested(125))).await.unwrap();
    ben.take().await;
    drop(ben);
    tokio::time::sleep(Duration::from_millis(1300)).await;
    let ann = f.join(&page, &ANN).await;
    assert!(ann.data.get(&ann.doc.transact(), "x").is_some());
    drop(ann);
    let r = f.call(Method::DELETE, &format!("{page}/live"), None, &ANN).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
}

#[tokio::test]
async fn a_change_that_misses_another_is_refused() {
    let f = fixture().await;
    let page = f.page(&f.wiki(), &ANN).await;
    let mut ben = f.join(&page, &BEN).await;
    ben.write(0, "Never sent. ");
    ben.type_in(3, "Not complete. ").await;
    assert_eq!(ben.end().await, 4400);
    assert_eq!(f.join(&page, &ANN).await.body(), "One two three.");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn who_reads_too_slowly_starts_over() {
    let f = fixture().await;
    let page = f.page(&f.wiki(), &ANN).await;
    let mut ann = f.join(&page, &ANN).await;
    let mut ben = f.join(&page, &BEN).await;
    const SENT: usize = 30;
    for i in 0..SENT {
        let update = {
            let mut txn = ben.doc.transact_mut();
            ben.data.insert(&mut txn, "title", i.to_string().repeat(900_000));
            txn.encode_update_v1()
        };
        ben.socket.send(Message::binary(update)).await.unwrap();
        while !matches!(next(&mut ben.socket).await, Some(Message::Text(t)) if t.contains("got")) {}
    }
    let mut got = 0;
    let code = loop {
        match next(&mut ann.socket).await {
            Some(Message::Binary(_)) => got += 1,
            Some(Message::Close(Some(c))) => break u16::from(c.code),
            Some(_) => {}
            None => panic!("ended without a reason"),
        }
    };
    assert_eq!(code, 4000);
    assert!(got < SENT, "{got}");
    // Ben goes on, and Ann gets everything.
    ben.type_in(0, "Still ").await;
    let mut ann = f.join(&page, &ANN).await;
    ann.sees("Still One two three.").await;
}

#[tokio::test]
async fn a_person_has_a_limited_number_of_connections() {
    let f = fixture().await;
    let page = f.page(&f.wiki(), &ANN).await;
    let mut all = Vec::new();
    for _ in 0..50 {
        all.push(f.join(&page, &BEN).await);
    }
    let url = format!("{page}/live");
    let origin = format!("http://{}", f.host);
    let again = async || connect(&f.host, &url, &BEN, Some(&origin)).await.err();
    assert_eq!(again().await, Some(429));
    f.join(&page, &ANN).await;
    all.pop();
    for _ in 0..50 {
        if again().await.is_none() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("a closed connection still counts");
}

/// Everyone is an editor until the app says otherwise.
struct App(std::sync::Arc<std::sync::atomic::AtomicBool>);

#[async_trait::async_trait]
impl hazel_cms::Identity for App {
    async fn principal(&self, _: &http::request::Parts) -> Option<hazel_cms::Principal> {
        let mut p = hazel_cms::Principal::new("ed");
        let role = if self.0.load(std::sync::atomic::Ordering::Relaxed) {
            Role::Editor
        } else {
            Role::Viewer
        };
        p.roles = Some(vec![role]);
        Some(p)
    }
}

/// Takes as long as the app is not asked again.
#[tokio::test]
async fn a_role_that_the_app_takes_away_ends_the_connection() {
    let dir = tempfile::tempdir().unwrap();
    let editor = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let cms = hazel_cms::Cms::builder()
        .models(vec![hazel_cms::Model::from_yaml("pages", FIELDS).unwrap()])
        .database(hazel_cms::Database::path(dir.path().join("cms.db")))
        .media(hazel_cms::Media::fs(dir.path().join("media")))
        .identity(App(editor.clone()))
        .build()
        .await
        .unwrap();
    let app = cms.router();
    let host = serve(&app).await;
    let pages = "/admin/api/collections/pages/entries";
    let r = send(
        &app,
        Method::POST,
        pages,
        Some(json!({ "data": { "title": "Plan" } })),
        &[],
    )
    .await;
    let page = format!("{pages}/{}/live", r.body["id"].as_str().unwrap());
    let mut ed = Editor::open(&host, &page, &EDITOR).await.unwrap();
    editor.store(false, std::sync::atomic::Ordering::Relaxed);
    let end = async {
        loop {
            if let Some(Ok(Message::Close(Some(c)))) = ed.socket.next().await {
                break u16::from(c.code);
            }
        }
    };
    assert_eq!(tokio::time::timeout(Duration::from_secs(40), end).await, Ok(4403));
}

#[tokio::test]
async fn a_kept_text_that_cannot_be_read_does_not_lock_the_page() {
    let f = fixture().await;
    let page = f.page(&f.wiki(), &ANN).await;
    let mut ann = f.join(&page, &ANN).await;
    ann.type_in(0, "Lost. ").await;
    tokio::time::sleep(Duration::from_millis(1300)).await;
    drop(ann);
    let options = sqlx::sqlite::SqliteConnectOptions::new().filename(f.dir.path().join("cms.db"));
    let db = sqlx::SqlitePool::connect_with(options).await.unwrap();
    // Not before the text has been closed.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let done = sqlx::query("UPDATE hazel_live_drafts SET content = 'broken'")
        .execute(&db)
        .await
        .unwrap();
    assert_eq!(done.rows_affected(), 1);
    assert_eq!(f.join(&page, &ANN).await.body(), "One two three.");
}

/// A file that is only in a text nobody has saved yet is not deleted as unused.
#[tokio::test]
async fn a_file_in_a_text_being_typed_is_used() {
    let f = fixture().await;
    let page = f.page(&f.wiki(), &ANN).await;
    let mut files = vec![];
    for name in ["typed.png", "forgotten.png"] {
        let to = format!("/admin/api/media?space={}", f.space);
        let r = upload_to(&f.app, &to, name, &png(3, 2, name.len()), &ANN).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
        files.push(r.body["url"].as_str().unwrap().to_owned());
    }
    let mut ann = f.join(&page, &ANN).await;
    let mut ben = f.join(&page, &BEN).await;
    let typed = format!(" ![]({})", files[0]);
    ann.type_in(14, &typed).await;
    ben.sees(&format!("One two three.{typed}")).await;
    f.cms.delete_unused_media().await;
    assert_eq!(f.cms.delete_unused_media().await, 1);
    assert_eq!(get_raw(&f.app, &files[0], &ANN).await.0, StatusCode::OK);
    assert_eq!(get_raw(&f.app, &files[1], &ANN).await.0, StatusCode::NOT_FOUND);

    // Thrown away, it is unused.
    for socket in [&mut ann.socket, &mut ben.socket] {
        socket.close(None).await.unwrap();
        while next(socket).await.is_some() {}
    }
    let r = f.call(Method::DELETE, &format!("{page}/live"), None, &ANN).await;
    assert!(r.status.is_success(), "{}", r.body);
    f.cms.delete_unused_media().await;
    assert_eq!(f.cms.delete_unused_media().await, 1);
}

/// Nobody saved it, but it was there when the page was deleted.
#[tokio::test]
async fn what_is_typed_comes_back_from_the_trash() {
    let f = fixture().await;
    let page = f.page(&f.wiki(), &ANN).await;
    let mut ann = f.join(&page, &ANN).await;
    let mut ben = f.join(&page, &BEN).await;
    ann.type_in(14, " Four.").await;
    ben.sees("One two three. Four.").await;
    // At once: before the text is kept by itself.
    let r = f.call(Method::DELETE, &page, None, &ANN).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    assert_eq!(ann.end().await, 4404);
    assert_eq!(ben.end().await, 4404);

    let trash = f.wiki().replace("/entries", "/trash");
    let item = f.call(Method::GET, &trash, None, &ANN).await.body["items"][0]["id"].clone();
    let restore = format!("{trash}/{}/restore", item.as_str().unwrap());
    let r = f.call(Method::POST, &restore, None, &BEN).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["data"]["body"], "One two three.", "no version was made of it");
    assert_eq!(f.join(&page, &ANN).await.body(), "One two three. Four.");
    // Saved, it names who typed it.
    let r = f
        .call(Method::POST, &format!("{page}/live"), Some(json!({})), &BEN)
        .await;
    assert_eq!(r.body["data"]["body"], "One two three. Four.", "{}", r.body);
    assert_eq!(f.revisions(&page).await[0]["also_by"], json!(["ann"]));
}

/// The German version moves into the row of the English one, which is the first.
#[tokio::test]
async fn deleting_a_language_leaves_what_is_typed_in_the_other() {
    let f = fixture().await;
    for open in [true, false] {
        let page = f.page("/admin/api/collections/docs/entries", &EDITOR).await;
        let r = f
            .call(
                Method::POST,
                &format!("{page}/translations"),
                Some(json!({ "locale": "de" })),
                &EDITOR,
            )
            .await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
        let german = format!("{page}?locale=de");
        let join = async |locale: &str| {
            Editor::open(&f.host, &format!("{page}/live?locale={locale}"), &EDITOR)
                .await
                .unwrap()
        };
        let (mut en, mut de) = (join("en").await, join("de").await);
        en.type_in(14, " English.").await;
        de.type_in(14, " Deutsch.").await;
        en.is_heard().await;
        de.is_heard().await;
        if !open {
            drop(en);
            drop(de);
            tokio::time::sleep(Duration::from_millis(300)).await;
            let r = f
                .call(Method::DELETE, &format!("{page}?locale=en"), None, &EDITOR)
                .await;
            assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
        } else {
            let r = f
                .call(Method::DELETE, &format!("{page}?locale=en"), None, &EDITOR)
                .await;
            assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
            assert_eq!(en.end().await, 4404);
            // Who types goes on, and who comes now joins them.
            let mut other = join("de").await;
            assert_eq!(other.body(), "One two three. Deutsch.");
            de.type_in(23, " Mehr.").await;
            other.sees("One two three. Deutsch. Mehr.").await;
            drop(other);
            drop(de);
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        let text = if open {
            "One two three. Deutsch. Mehr."
        } else {
            "One two three. Deutsch."
        };
        assert_eq!(join("de").await.body(), text);
        let r = f
            .call(
                Method::POST,
                &format!("{page}/live?locale=de"),
                Some(json!({})),
                &EDITOR,
            )
            .await;
        assert_eq!(r.body["data"]["body"], text, "{}", r.body);
        let r = f.call(Method::GET, &german, None, &EDITOR).await;
        assert_eq!(r.body["data"]["body"], text, "{}", r.body);
        assert!(f.call(Method::DELETE, &german, None, &EDITOR).await.status.is_success());
    }
}

/// The German version changes its row at the very time that someone discards its text, or opens it.
#[tokio::test]
async fn a_text_is_found_while_another_language_is_deleted() {
    let f = fixture().await;
    for round in 0..24 {
        let page = f.page("/admin/api/collections/docs/entries", &EDITOR).await;
        let de = Some(json!({ "locale": "de" }));
        let r = f.call(Method::POST, &format!("{page}/translations"), de, &EDITOR).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
        let live = format!("{page}/live?locale=de");
        let join = async || Editor::open(&f.host, &live, &EDITOR).await.unwrap();
        let mut typing = join().await;
        typing.type_in(14, " Deutsch.").await;
        typing.is_heard().await;
        drop(typing);
        tokio::time::sleep(Duration::from_millis(50)).await;
        let delete = async {
            let r = f
                .call(Method::DELETE, &format!("{page}?locale=en"), None, &EDITOR)
                .await;
            assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
        };
        // Each round a little later.
        let later = tokio::time::sleep(Duration::from_micros(round / 2 * 400));
        if round % 2 == 0 {
            let discard = async {
                later.await;
                let r = f.call(Method::DELETE, &live, None, &EDITOR).await;
                assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
            };
            tokio::join!(delete, discard);
            assert_eq!(join().await.body(), "One two three.", "round {round}");
        } else {
            let open = async {
                later.await;
                join().await.body()
            };
            let ((), body) = tokio::join!(delete, open);
            assert_eq!(body, "One two three. Deutsch.", "round {round}");
        }
        let german = format!("{page}?locale=de");
        let r = f.call(Method::DELETE, &german, None, &EDITOR).await;
        assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    }
}

/// What two people type in two languages, while the page and the one above it change around them.
#[tokio::test]
async fn what_is_typed_stays_while_the_page_changes_around_it() {
    let f = fixture().await;
    let docs = "/admin/api/collections/docs/entries";
    let ok = async |method: Method, uri: String, body: Value| {
        let r = f.call(method, &uri, Some(body), &EDITOR).await;
        assert!(r.status.is_success(), "{uri}: {} {}", r.status, r.body);
        r.body
    };
    let guide = f.page(docs, &EDITOR).await;
    let guide_id = guide.rsplit('/').next().unwrap();
    ok(
        Method::PATCH,
        format!("{guide}?locale=en"),
        json!({ "data": { "slug": "manual" } }),
    )
    .await;
    let page = f.page(docs, &EDITOR).await;
    let id = page.rsplit('/').next().unwrap();
    ok(
        Method::POST,
        format!("{page}/translations"),
        json!({ "locale": "de", "from": "en" }),
    )
    .await;
    for l in ["en", "de"] {
        ok(Method::POST, format!("{page}/publish?locale={l}"), json!({})).await;
    }
    let join = async |locale: &str| {
        Editor::open(&f.host, &format!("{page}/live?locale={locale}"), &EDITOR)
            .await
            .unwrap()
    };
    let (mut en, mut de) = (join("en").await, join("de").await);
    en.type_in(14, " English.").await;
    de.type_in(14, " Deutsch.").await;

    // Moved, in one save with a new address; the page above is renamed and published; this one is published.
    let save = json!({ "parent_id": guide_id, "data": { "slug": "start" } });
    ok(Method::PATCH, format!("{page}?locale=en"), save).await;
    ok(
        Method::PATCH,
        format!("{guide}?locale=en"),
        json!({ "data": { "slug": "guide" } }),
    )
    .await;
    ok(Method::POST, format!("{guide}/publish?locale=en"), json!({})).await;
    for l in ["en", "de"] {
        ok(Method::POST, format!("{page}/publish?locale={l}"), json!({})).await;
    }
    // Only what was saved went online.
    let online = f
        .call(Method::GET, &format!("/api/v1/docs/{id}?locale=en"), None, &EDITOR)
        .await
        .body;
    assert_eq!(
        (&online["path"], &online["data"]["body"]),
        (&json!("guide/start"), &json!("One two three."))
    );

    // Both go on typing where they are, and who joins sees it.
    en.type_in(23, " More.").await;
    de.type_in(23, " Mehr.").await;
    join("en").await.sees("One two three. English. More.").await;
    join("de").await.sees("One two three. Deutsch. Mehr.").await;

    // Saved in each language, on top of the move.
    for (l, text) in [
        ("en", "One two three. English. More."),
        ("de", "One two three. Deutsch. Mehr."),
    ] {
        let saved = ok(Method::POST, format!("{page}/live?locale={l}"), json!({})).await;
        assert_eq!(saved["data"]["body"], text, "{saved}");
        assert_eq!(saved["parent_id"], json!(guide_id), "{saved}");
    }
    let en = ok(Method::GET, format!("{page}?locale=en"), json!(null)).await;
    assert_eq!(en["path"], "guide/start", "{en}");
}

/// A content type made in the admin, with the field `body`, and a page of it that Ann has typed into.
async fn stored_type(f: &Fixture, localized: bool) -> (Value, String, Editor) {
    let def = json!({
        "label": "Stored", "kind": "collection", "title_field": "title", "localized": localized,
        "fields": {
            "title": { "type": "string", "required": true },
            "body": { "type": "string", "x-cms-widget": "markdown" },
            "note": { "type": "string", "x-cms-widget": "textarea" },
        },
    });
    let r = f.call(Method::PUT, STORED, Some(def.clone()), &ADMIN).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let page = f.page("/admin/api/collections/stored/entries", &EDITOR).await;
    let mut ed = f.join(&page, &EDITOR).await;
    ed.type_in(14, " Four.").await;
    ed.is_heard().await;
    (def, page, ed)
}

const STORED: &str = "/admin/api/models/stored";

impl Fixture {
    async fn change_type(&self, def: &Value) {
        let r = self.call(Method::PUT, STORED, Some(def.clone()), &ADMIN).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    }

    /// Saves what is typed into `page`, as someone who just came.
    async fn save_typed(&self, page: &str) -> Value {
        let r = self
            .call(Method::POST, &format!("{page}/live"), Some(json!({})), &EDITOR)
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        r.body["data"].clone()
    }
}

/// `body` becomes `text`, in a definition and its `migrate`.
fn body_to_text(mut def: Value) -> Value {
    let fields = def["fields"].as_object_mut().unwrap();
    let body = fields.remove("body").unwrap();
    fields.insert("text".into(), body);
    def["migrate"] = json!({ "rename": { "body": "text" } });
    def
}

/// What is typed follows a field that gets another name, with the page open, closed, or in the trash.
#[tokio::test]
async fn what_is_typed_follows_a_renamed_field() {
    for state in ["open", "closed", "deleted"] {
        let f = fixture().await;
        let (def, page, mut ed) = stored_type(&f, false).await;
        if state == "open" {
            f.change_type(&body_to_text(def)).await;
            assert_eq!(ed.end().await, 4009);
        } else {
            drop(ed);
            if state == "deleted" {
                let r = f.call(Method::DELETE, &page, None, &EDITOR).await;
                assert!(r.status.is_success(), "{}", r.body);
            }
            f.change_type(&body_to_text(def)).await;
        }
        if state == "deleted" {
            let trash = "/admin/api/collections/stored/trash";
            let list = f.call(Method::GET, trash, None, &EDITOR).await.body;
            let item = list["items"][0]["id"].as_str().unwrap();
            let restore = format!("{trash}/{item}/restore");
            let r = f.call(Method::POST, &restore, None, &EDITOR).await;
            assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        }
        let typed = "One two three. Four.";
        let back = f.join(&page, &EDITOR).await;
        assert_eq!(back.text_of("text"), typed, "{state}");
        let saved = f.save_typed(&page).await;
        assert_eq!(saved, json!({ "title": "Plan", "text": typed }), "{state}");
    }
}

/// What was typed into a field that is gone keeps nobody from saving the rest.
#[tokio::test]
async fn what_is_typed_into_a_removed_field_goes_with_it() {
    let f = fixture().await;
    let (mut def, page, mut ed) = stored_type(&f, false).await;
    def["fields"].as_object_mut().unwrap().remove("body");
    def["migrate"] = json!({ "remove": ["body"] });
    f.change_type(&def).await;
    assert_eq!(ed.end().await, 4009);
    assert_eq!(f.save_typed(&page).await, json!({ "title": "Plan" }));
}

/// The entries of a type that gets languages are the default one's from then on, and so is what is typed.
#[tokio::test]
async fn what_is_typed_stays_when_a_type_gets_languages() {
    let f = fixture().await;
    let (mut def, page, mut ed) = stored_type(&f, false).await;
    def["localized"] = json!(true);
    f.change_type(&def).await;
    assert_eq!(ed.end().await, 4009);
    assert_eq!(f.join(&page, &EDITOR).await.body(), "One two three. Four.");
    assert_eq!(f.save_typed(&page).await["body"], "One two three. Four.");
}
