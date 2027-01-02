//! Mentions in comments and what people hear about comments: who is told, and who must not be.

mod common;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use axum::Router;
use common::*;
use hazel_cms::{
    Cms, Database, Identity, Lookup, Model, NotificationsQuery, NotifyReason, Principal, ReadUpTo, Role, SpaceRole,
};
use http::Method;
use serde_json::{Value, json};

const PAGES: &str = "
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
const SEALED: &str = "
x-cms-comments: { pattern: '^1\\.[a-z]+$', maxLength: 20000 }
title_field: title
fields:
  title: { type: string, required: true }
";

/// The host's people. Who is asked for by `x-test-user`.
#[derive(Clone, Default)]
struct People(Arc<Mutex<BTreeMap<String, Role>>>);

impl People {
    fn find(&self, id: &str) -> Option<Principal> {
        let role = *self.0.lock().unwrap().get(id)?;
        Some(Principal {
            name: Some(format!("{} Test", id[..1].to_uppercase() + &id[1..])),
            roles: Some(vec![role]),
            ..Principal::new(id)
        })
    }

    fn set(&self, id: &str, role: Option<Role>) {
        let mut all = self.0.lock().unwrap();
        match role {
            Some(r) => all.insert(id.to_owned(), r),
            None => all.remove(id),
        };
    }
}

#[async_trait::async_trait]
impl Identity for People {
    async fn principal(&self, parts: &http::request::Parts) -> Option<Principal> {
        self.find(parts.headers.get("x-test-user")?.to_str().ok()?)
    }
    async fn person(&self, id: &str) -> Lookup {
        self.find(id).map_or(Lookup::Gone, Lookup::Found)
    }
    async fn people(&self, text: &str) -> Vec<Principal> {
        let ids: Vec<String> = self.0.lock().unwrap().keys().cloned().collect();
        ids.iter()
            .filter(|i| i.contains(text))
            .filter_map(|i| self.find(i))
            .collect()
    }
}

struct Site {
    cms: Cms,
    app: Router,
    people: People,
    _dir: tempfile::TempDir,
}

async fn site() -> Site {
    let dir = tempfile::tempdir().unwrap();
    let people = People::default();
    for (id, role) in [
        ("ada", Role::Admin),
        ("ann", Role::Author),
        ("ben", Role::Author),
        ("vic", Role::Viewer),
    ] {
        people.set(id, Some(role));
    }
    let models = [("pages", PAGES), ("wiki", WIKI), ("sealed", SEALED)];
    let cms = Cms::builder()
        .models(models.map(|(n, y)| Model::from_yaml(n, y).unwrap()).to_vec())
        .database(Database::path(dir.path().join("cms.db")))
        .identity(people.clone())
        .build()
        .await
        .unwrap();
    Site {
        app: cms.router(),
        cms,
        people,
        _dir: dir,
    }
}

const NEWS: &str = "/admin/api/notifications";

impl Site {
    async fn call(&self, method: Method, uri: &str, body: Option<Value>, who: &str) -> (u16, Value) {
        let r = send(&self.app, method, uri, body, &[("x-test-user", who)]).await;
        (r.status.as_u16(), r.body)
    }

    async fn ok(&self, method: Method, uri: &str, body: Option<Value>, who: &str) -> Value {
        let (status, body) = self.call(method, uri, body, who).await;
        assert!((200..300).contains(&status), "{uri}: {status} {body}");
        body
    }

    async fn entry(&self, entries: &str, title: &str, who: &str) -> String {
        let body = json!({ "data": { "title": title } });
        let e = self.ok(Method::POST, entries, Some(body), who).await;
        format!("{entries}/{}", e["id"].as_str().unwrap())
    }

    /// Any revision will do.
    async fn as_ann(&self, method: Method, uri: &str, body: Option<Value>) {
        let who = [("x-test-user", "ann")];
        let etag = send(
            &self.app,
            Method::GET,
            uri.trim_end_matches("/publish").trim_end_matches("/unpublish"),
            None,
            &who,
        )
        .await;
        let rev = etag.headers["etag"].to_str().unwrap();
        let r = send(&self.app, method, uri, body, &[who[0], ("if-match", rev)]).await;
        assert!(r.status.is_success(), "{}", r.body);
    }

    async fn publish(&self, page: &str, action: &str) {
        self.as_ann(Method::POST, &format!("{page}/{action}"), None).await;
    }

    async fn page(&self, title: &str, who: &str) -> String {
        self.entry("/admin/api/collections/pages/entries", title, who).await
    }

    async fn say(&self, entry: &str, body: Value, who: &str) -> Value {
        self.ok(Method::POST, &format!("{entry}/comments"), Some(body), who)
            .await
    }

    async fn news(&self, who: &str) -> Vec<Value> {
        let list = self.ok(Method::GET, NEWS, None, who).await;
        let items = list["items"].as_array().unwrap().clone();
        assert_eq!(list["unread"], items.len(), "{list}");
        items
    }

    /// Why and about how many comments `who` hears, by thread.
    async fn heard(&self, who: &str) -> Vec<(String, u64)> {
        let of = |n: &Value| (n["reason"].as_str().unwrap().to_owned(), n["count"].as_u64().unwrap());
        self.news(who).await.iter().map(of).collect()
    }

    async fn mentionable(&self, entry: &str, query: &str, who: &str) -> Vec<String> {
        let found = self
            .ok(Method::GET, &format!("{entry}/mentionable{query}"), None, who)
            .await;
        let items = found["items"].as_array().unwrap();
        items.iter().map(|p| p["id"].as_str().unwrap().to_owned()).collect()
    }
}

fn heard(list: &[(&str, u64)]) -> Vec<(String, u64)> {
    list.iter().map(|(r, n)| ((*r).to_owned(), *n)).collect()
}

#[tokio::test]
async fn a_thread_is_one_notification() {
    let s = site().await;
    let page = s.page("Plan", "ann").await;
    let mut changes = s.cms.subscribe_notifications();
    let thread = s.say(&page, json!({ "body": "When?", "field": "title" }), "ben").await;
    assert_eq!(changes.try_recv().unwrap(), "ann");
    assert!(changes.try_recv().is_err(), "ben wrote it and hears nothing");
    let news = s.news("ann").await;
    assert_eq!(news.len(), 1);
    assert_eq!(news[0]["title"], "Plan");
    assert_eq!(news[0]["thread"], thread["id"]);
    assert_eq!(
        (&news[0]["field"], &news[0]["on"], &news[0]["space"]),
        (&json!("title"), &json!("draft"), &Value::Null)
    );
    assert_eq!(news[0]["comment"]["by_name"], "Ben Test");
    assert_eq!(news[0]["comment"]["body"], "When?");
    assert_eq!(s.heard("ann").await, heard(&[("thread", 1)]));
    assert_eq!(s.heard("ben").await, heard(&[]));

    let answer = |text: &str| json!({ "body": text, "thread": thread["id"] });
    s.say(&page, answer("In May"), "ann").await;
    assert_eq!(s.heard("ann").await, heard(&[]), "who answers has read it");
    s.say(&page, answer("In June"), "ann").await;
    s.say(&page, answer("I see"), "vic").await;
    assert_eq!(s.heard("ben").await, heard(&[("reply", 3)]));
    assert_eq!(s.heard("ann").await, heard(&[("reply", 1)]));
    assert_eq!(s.heard("ada").await, heard(&[]), "who has nothing to do with it");

    // Read, it is in the whole list only.
    let read = json!({ "thread": thread["id"] });
    s.ok(Method::POST, &format!("{NEWS}/read"), Some(read), "ben").await;
    assert_eq!(s.heard("ben").await, heard(&[]));
    let all = s.ok(Method::GET, &format!("{NEWS}?state=all"), None, "ben").await;
    assert_eq!(all["unread"], 0);
    assert_eq!(
        (&all["items"][0]["read"], &all["items"][0]["count"]),
        (&json!(true), &json!(3))
    );
    assert_eq!(s.heard("ann").await, heard(&[("reply", 1)]), "only their own");
}

#[tokio::test]
async fn mentions_reach_only_who_can_read() {
    let s = site().await;
    let page = s.page("Plan", "ann").await;
    assert_eq!(s.mentionable(&page, "", "ann").await, ["ada", "ben", "vic"]);
    assert_eq!(s.mentionable(&page, "?q=BE", "ann").await, ["ben"]);

    let text = json!({ "body": "@Vic Test, look", "mentions": ["vic", "vic"] });
    let thread = s.say(&page, text, "ben").await;
    assert_eq!(
        thread["comments"][0]["mentions"],
        json!([{ "id": "vic", "name": "Vic Test" }])
    );
    assert_eq!(s.heard("vic").await, heard(&[("mention", 1)]));
    // A later answer leaves it a mention.
    s.say(&page, json!({ "body": "Yes", "thread": thread["id"] }), "ann")
        .await;
    assert_eq!(
        s.heard("vic").await,
        heard(&[("mention", 1)]),
        "vic did not write there"
    );
    // Who is mentioned in their own thread hears of it once.
    let both = json!({ "body": "@Ben Test", "thread": thread["id"], "mentions": ["ben"] });
    s.say(&page, both, "ann").await;
    assert_eq!(s.heard("ben").await, heard(&[("mention", 2)]));

    let refused = json!({ "body": "x", "mentions": ["vic", "zoe"] });
    let (status, e) = s
        .call(Method::POST, &format!("{page}/comments"), Some(refused), "ben")
        .await;
    assert_eq!((status, &e["errors"][0]["path"]), (422, &json!("/mentions/1")), "{e}");
    let many: Vec<String> = (0..51).map(|i| format!("p{i}")).collect();
    let refused = json!({ "body": "x", "mentions": many });
    let (status, e) = s
        .call(Method::POST, &format!("{page}/comments"), Some(refused), "ben")
        .await;
    assert_eq!((status, &e["errors"][0]["code"]), (422, &json!("maxItems")));
}

#[tokio::test]
async fn changed_and_deleted_comments_take_their_mentions_back() {
    let s = site().await;
    let page = s.page("Plan", "ada").await;
    let thread = s
        .say(&page, json!({ "body": "@Vic Test", "mentions": ["vic"] }), "ann")
        .await;
    let one = format!("{page}/comments/{}", thread["id"].as_str().unwrap());
    // Without `mentions`, they stay.
    s.ok(Method::PATCH, &one, Some(json!({ "body": "Hello @Vic Test" })), "ann")
        .await;
    assert_eq!(s.heard("vic").await, heard(&[("mention", 1)]));
    let edit = json!({ "body": "Hello @Ben Test", "mentions": ["ben"] });
    s.ok(Method::PATCH, &one, Some(edit), "ann").await;
    assert_eq!(s.heard("vic").await, heard(&[]));
    assert_eq!(s.heard("ben").await, heard(&[("mention", 1)]));
    let (status, _) = s
        .call(
            Method::PATCH,
            &one,
            Some(json!({ "resolved": true, "mentions": [] })),
            "ann",
        )
        .await;
    assert_eq!(status, 422);

    // The text goes, and with it what was said about it; the answer stays.
    s.say(&page, json!({ "body": "Hi", "thread": thread["id"] }), "ben")
        .await;
    let mut changes = s.cms.subscribe_notifications();
    s.ok(Method::DELETE, &one, None, "ann").await;
    let mut told = vec![];
    while let Ok(who) = changes.try_recv() {
        told.push(who);
    }
    assert!(told.contains(&"ada".to_owned()), "{told:?}");
    assert_eq!(s.heard("ada").await, heard(&[]));
    assert_eq!(s.heard("ann").await, heard(&[("reply", 1)]));
    let list = s.ok(Method::GET, &format!("{page}/comments"), None, "ada").await;
    assert_eq!(list["items"][0]["comments"][0]["mentions"], json!([]));
    s.ok(Method::DELETE, &format!("{one}?thread=true"), None, "ada").await;
    assert_eq!(s.heard("ann").await, heard(&[]));
}

#[tokio::test]
async fn in_a_space_only_members_hear_and_viewers_not_of_drafts() {
    let s = site().await;
    let space = s.cms.create_space("Team", "ann", Some("Ann Test")).await.unwrap();
    for (who, role) in [("ben", SpaceRole::Editor), ("vic", SpaceRole::Viewer)] {
        let name = s.people.find(who).unwrap().name;
        s.cms
            .add_space_member(&space.id, who, name.as_deref(), role, "ann")
            .await
            .unwrap();
    }
    let entries = format!("/admin/api/spaces/{}/collections/wiki/entries", space.id);
    let page = s.entry(&entries, "Secret plan", "ann").await;
    // The admin of the CMS is not in the space.
    assert_eq!(s.mentionable(&page, "", "ann").await, ["ben"]);
    for who in ["vic", "ada"] {
        let body = json!({ "body": "x", "mentions": [who] });
        let (status, _) = s
            .call(Method::POST, &format!("{page}/comments"), Some(body), "ann")
            .await;
        assert_eq!(status, 422, "{who}");
    }
    s.publish(&page, "publish").await;
    assert_eq!(s.mentionable(&page, "", "ann").await, ["ben", "vic"]);
    assert_eq!(s.mentionable(&page, "?on=draft", "ann").await, ["ben"]);
    assert_eq!(s.mentionable(&page, "?on=draft", "vic").await, ["ann", "ben"]);

    let thread = s
        .say(&page, json!({ "body": "@Vic Test", "mentions": ["vic"] }), "ben")
        .await;
    s.say(&page, json!({ "body": "On the draft", "on": "draft" }), "ben")
        .await;
    assert_eq!(s.heard("ann").await, heard(&[("thread", 1), ("thread", 1)]));
    let news = s.news("vic").await;
    assert_eq!(news[0]["space"], json!({ "id": space.id, "name": "Team" }));
    assert_eq!(
        (&news[0]["collection"], &news[0]["title"]),
        (&json!("wiki"), &json!("Secret plan"))
    );

    // The published title, not that of the draft.
    let rename = json!({ "data": { "title": "Even more secret" } });
    s.as_ann(Method::PATCH, &page, Some(rename)).await;
    assert_eq!(s.news("vic").await[0]["title"], "Secret plan");
    assert_eq!(s.news("ann").await[0]["title"], "Even more secret");
    s.publish(&page, "unpublish").await;
    assert_eq!(s.heard("vic").await, heard(&[]), "there is nothing to read any more");
    s.publish(&page, "publish").await;
    assert_eq!(s.heard("vic").await, heard(&[("mention", 1)]));

    // Out of the space, out of its news, and nothing new comes.
    s.cms.remove_space_member(&space.id, "vic", "ann").await.unwrap();
    assert_eq!(s.heard("vic").await, heard(&[]));
    let last = s.cms.notifications_after(0, 100).await.unwrap().last().unwrap().seq;
    s.say(&page, json!({ "body": "Bye", "thread": thread["id"] }), "ann")
        .await;
    let new = s.cms.notifications_after(last, 100).await.unwrap();
    assert_eq!(new.iter().map(|n| n.user_id.as_str()).collect::<Vec<_>>(), ["ben"]);
    // Nobody can be told about a personal page, which only its owner reads.
    let own = s.entry("/admin/api/collections/wiki/entries", "Mine", "ann").await;
    assert_eq!(s.mentionable(&own, "", "ann").await, Vec::<String>::new());
    let body = json!({ "body": "x", "mentions": ["ben"] });
    let (status, _) = s
        .call(Method::POST, &format!("{own}/comments"), Some(body), "ann")
        .await;
    assert_eq!(status, 422);
}

#[tokio::test]
async fn who_lost_their_role_hears_nothing() {
    let s = site().await;
    let page = s.page("Plan", "ada").await;
    let thread = s.say(&page, json!({ "body": "Hm" }), "ben").await;
    s.people.set("ben", None);
    s.say(&page, json!({ "body": "Yes?", "thread": thread["id"] }), "ada")
        .await;
    let new = s.cms.notifications_after(0, 100).await.unwrap();
    assert!(new.iter().all(|n| n.user_id == "ada"), "{new:?}");
}

#[tokio::test]
async fn the_trash_takes_notifications_along() {
    let s = site().await;
    let page = s.page("Plan", "ann").await;
    s.say(&page, json!({ "body": "Hm" }), "ben").await;
    s.ok(Method::DELETE, &page, None, "ann").await;
    assert_eq!(s.heard("ann").await, heard(&[]));
    assert!(s.cms.notifications_after(0, 100).await.unwrap().is_empty());
    let trash = "/admin/api/collections/pages/trash";
    let list = s.ok(Method::GET, trash, None, "ann").await;
    let id = list["items"][0]["id"].as_str().unwrap().to_owned();
    s.ok(Method::POST, &format!("{trash}/{id}/restore"), Some(json!({})), "ann")
        .await;
    assert_eq!(s.heard("ann").await, heard(&[("thread", 1)]));
    s.ok(Method::DELETE, &page, None, "ann").await;
    let list = s.ok(Method::GET, trash, None, "ann").await;
    let id = list["items"][0]["id"].as_str().unwrap().to_owned();
    s.ok(Method::DELETE, &format!("{trash}/{id}"), None, "ann").await;
    assert!(s.cms.notifications_after(0, 100).await.unwrap().is_empty());
}

#[tokio::test]
async fn a_deleted_person_is_not_named_any_more() {
    let s = site().await;
    let page = s.page("Plan", "ann").await;
    let text = json!({ "body": "x", "mentions": ["ben", "vic"] });
    s.say(&page, text, "ada").await;
    s.cms.delete_user("ben").await.unwrap();
    let list = s.ok(Method::GET, &format!("{page}/comments"), None, "ann").await;
    assert_eq!(
        list["items"][0]["comments"][0]["mentions"],
        json!([{ "id": "vic", "name": "Vic Test" }])
    );
    let left = s.cms.notifications_after(0, 100).await.unwrap();
    assert!(left.iter().all(|n| n.user_id != "ben"));
}

#[tokio::test]
async fn a_host_reads_and_passes_on() {
    let s = site().await;
    let page = s.page("Plan", "ann").await;
    for i in 0..3 {
        s.say(&page, json!({ "body": format!("No. {i}") }), "ben").await;
    }
    let ann = || s.people.find("ann").unwrap();
    let q = NotificationsQuery {
        limit: 2,
        ..Default::default()
    };
    let list = s.cms.notifications(ann(), &q).await.unwrap();
    assert_eq!((list.items.len(), list.unread), (2, 3));
    assert_eq!(list.items[0].comment.body, "No. 2");
    let rest = NotificationsQuery { before: list.next, ..q };
    let rest = s.cms.notifications(ann(), &rest).await.unwrap();
    assert_eq!((rest.items.len(), rest.next), (1, None));

    let first = s.cms.notifications_after(0, 2).await.unwrap();
    assert_eq!(first[0].reason, NotifyReason::Thread);
    let then = s.cms.notifications_after(first[1].seq, 10).await.unwrap();
    assert_eq!(then.len(), 1);
    assert_eq!(then[0].seq, list.items[0].seq);
    s.cms
        .read_notifications("ann", &ReadUpTo::Seq(first[1].seq))
        .await
        .unwrap();
    let left = s
        .cms
        .notifications(ann(), &NotificationsQuery::default())
        .await
        .unwrap();
    assert_eq!((left.items.len(), left.unread), (1, 1));
}

#[tokio::test]
async fn long_comments_are_cut_but_not_encrypted_ones() {
    let s = site().await;
    let page = s.page("Plan", "ann").await;
    s.say(&page, json!({ "body": "ä".repeat(1000) }), "ben").await;
    assert_eq!(
        s.news("ann").await[0]["comment"]["body"],
        format!("{}…", "ä".repeat(300))
    );
    let sealed = s.entry("/admin/api/collections/sealed/entries", "1.title", "ann").await;
    let text = format!("1.{}", "a".repeat(1000));
    s.say(&sealed, json!({ "body": text, "mentions": ["ann"] }), "ben")
        .await;
    let news = s.news("ann").await;
    assert_eq!(news[0]["comment"]["body"], text);
    assert_eq!(news[0]["reason"], "mention", "without reading the text");
}

/// With people of the CMS's own role table, by which an agent acts for one of them.
#[tokio::test]
async fn an_agent_tells_its_person() {
    let dir = tempfile::tempdir().unwrap();
    let cms = Cms::builder()
        .models(vec![Model::from_yaml("pages", PAGES).unwrap()])
        .database(Database::path(dir.path().join("cms.db")))
        .identity(TestIdentity)
        .build()
        .await
        .unwrap();
    let app = cms.router();
    let table = |who| [("x-test-user", who), ("x-test-role", "table")];
    send(&app, Method::GET, "/admin/api/me", None, &table("ann")).await;
    let users = get(&app, "/admin/api/users").await.body;
    let row = users["items"][0]["id"].as_str().unwrap().to_owned();
    let role = json!({ "role": "author" });
    send(&app, Method::PATCH, &format!("/admin/api/users/{row}"), Some(role), &[]).await;
    let (_, key) = cms
        .create_personal_api_key(&row, "agent", vec!["draft:*".into()])
        .await
        .unwrap();
    let bearer = format!("Bearer {key}");
    let agent = [("authorization", bearer.as_str())];
    let entries = "/admin/api/collections/pages/entries";
    let data = json!({ "data": { "title": "Plan" } });
    let page = send(&app, Method::POST, entries, Some(data), &table("ann")).await.body;
    let comments = format!("{entries}/{}/comments", page["id"].as_str().unwrap());
    let r = send(
        &app,
        Method::POST,
        &comments,
        Some(json!({ "body": "Too long" })),
        &agent,
    )
    .await;
    assert_eq!(r.status, 201, "{}", r.body);
    let news = send(&app, Method::GET, NEWS, None, &table("ann")).await.body;
    assert_eq!(news["unread"], 1, "{news}");
    assert_eq!(news["items"][0]["comment"]["agent"], true);
    let r = send(&app, Method::GET, NEWS, None, &agent).await;
    assert_eq!((r.status.as_u16(), &r.body["code"]), (403, &json!("personal")));
    // Ann has no name there, so nobody can name her.
    let people = send(
        &app,
        Method::GET,
        &comments.replace("comments", "mentionable"),
        None,
        &[],
    )
    .await;
    assert_eq!(people.body["items"], json!([]));
}
