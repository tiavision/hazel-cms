//! Single pages of a space that someone made public: who can do that, what visitors get, and that
//! nothing else of the space comes with it.

mod common;

use axum::Router;
use common::*;
use hazel_cms::{Role, SpaceRole};
use http::{Method, StatusCode};
use serde_json::{Value, json};

const FIELDS: &str = "
kind: tree
title_field: title
slug_field: slug
fields:
  title: { type: string, required: true }
  slug: { type: string }
  cover: { type: string, x-cms-media: 'image/*' }
  body: { type: string, x-cms-widget: markdown, x-cms-search: true }
  see: { type: array, items: { type: string, x-cms-relation: wiki } }
";

/// In everything of the space that is not public.
const SECRET: &str = "secretword";

type Who<'a> = [(&'a str, &'a str); 2];
const ANN: Who = [("x-test-user", "ann"), ("x-test-role", "viewer")];
const BEN: Who = [("x-test-user", "ben"), ("x-test-role", "viewer")];
const EVE: Who = [("x-test-user", "eve"), ("x-test-role", "admin")];
const VISITOR: [(&str, &str); 1] = [("x-test-anonymous", "1")];

struct Fixture {
    cms: hazel_cms::Cms,
    app: Router,
    /// Ann's; Ben only reads it.
    space: String,
    dir: tempfile::TempDir,
}

async fn build(dir: &std::path::Path, share: bool) -> hazel_cms::Cms {
    let model = |name: &str, extra: &str| hazel_cms::Model::from_yaml(name, &format!("{FIELDS}\n{extra}\n")).unwrap();
    let share = |url: &str| {
        if share {
            format!("\nx-cms-share-url: '{url}'")
        } else {
            String::new()
        }
    };
    let pages = FIELDS.replace(
        "  see: { type: array, items: { type: string, x-cms-relation: wiki } }\n",
        "",
    );
    hazel_cms::Cms::builder()
        .models(vec![
            hazel_cms::Model::from_yaml("pages", &format!("{pages}\nx-cms-url: '/p/{{path}}'\n")).unwrap(),
            model(
                "wiki",
                &format!(
                    "spaces: true\nlocalized: true\nx-cms-url: '/w/{{space}}/{{path}}'\nx-cms-missing-url: '/w/{{space}}/missing/{{id}}'{}",
                    share("/s/{id}")
                ),
            ),
        ])
        .locales(["en", "de"])
        .database(hazel_cms::Database::path(dir.join("cms.db")))
        .media(hazel_cms::Media::fs(dir.join("media")))
        .identity(TestIdentity)
        .space_creators(Role::Viewer)
        .build()
        .await
        .unwrap()
}

async fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let cms = build(dir.path(), true).await;
    let space = cms
        .create_space(&format!("Team {SECRET}"), "ann", None)
        .await
        .unwrap()
        .id;
    cms.add_space_member(&space, "ben", None, SpaceRole::Viewer, "ann")
        .await
        .unwrap();
    Fixture {
        app: cms.router(),
        cms,
        space,
        dir,
    }
}

fn id(v: &Value) -> String {
    v["id"].as_str().unwrap().to_owned()
}

impl Fixture {
    async fn page(&self, space: &str, data: Value) -> String {
        let uri = format!("/admin/api/collections/wiki/entries?space={space}");
        let r = send(&self.app, Method::POST, &uri, Some(json!({ "data": data })), &ANN).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
        id(&r.body)
    }

    async fn child(&self, space: &str, parent: &str, data: Value) -> String {
        let uri = format!("/admin/api/collections/wiki/entries?space={space}");
        let body = json!({ "data": data, "parent_id": parent });
        let r = send(&self.app, Method::POST, &uri, Some(body), &ANN).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
        id(&r.body)
    }

    /// Reads the entry and sends the request about it with its revision.
    async fn act(&self, method: Method, space: &str, page: &str, what: &str, body: Option<Value>) -> Res {
        let sep = if what.contains('?') { '&' } else { '?' };
        let uri = format!("/admin/api/collections/wiki/entries/{page}{what}{sep}space={space}");
        let locale = what.split_once("locale=").map_or("en", |(_, l)| l);
        let now = format!("/admin/api/collections/wiki/entries/{page}?space={space}&locale={locale}");
        let now = send(&self.app, Method::GET, &now, None, &ANN).await;
        let rev = now.body["rev"].to_string();
        let who = [ANN[0], ANN[1], ("if-match", rev.as_str())];
        send(&self.app, method, &uri, body, &who).await
    }

    async fn publish(&self, space: &str, page: &str) -> Value {
        let r = self.act(Method::POST, space, page, "/publish", None).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        r.body
    }

    async fn upload(&self, uri: &str, name: &str, who: &Who<'_>) -> String {
        let r = upload_to(&self.app, uri, name, &png(1, 1, name.len()), who).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
        id(&r.body)
    }

    async fn visit(&self, uri: &str) -> Res {
        send(&self.app, Method::GET, uri, None, &VISITOR).await
    }

    async fn visitor_status(&self, uri: &str) -> u16 {
        self.visit(uri).await.status.as_u16()
    }
}

#[tokio::test]
async fn visitors_read_what_was_published() {
    let f = fixture().await;
    // In the space, and in Ann's personal one.
    for space in [f.space.as_str(), "home"] {
        let page = f.page(space, json!({ "title": "One", "body": "# First" })).await;
        let uri = format!("/api/v1/wiki/{page}?md=tree");
        assert_eq!(f.visitor_status(&uri).await, 404, "not before it is public");

        let e = f.publish(space, &page).await;
        assert_eq!((&e["status"], &e["changed"]), (&json!("published"), &json!(false)));
        let seen = f.visit(&uri).await;
        assert_eq!(seen.status, StatusCode::OK);
        assert_eq!(seen.body["data"]["title"], "One");
        assert_eq!(seen.body["md"]["body"]["children"][0]["type"], "heading");
        assert_eq!(seen.body["locales"], json!(["en"]));

        // A save is for the people in the space until it is published.
        let saved = f
            .act(
                Method::PATCH,
                space,
                &page,
                "",
                Some(json!({ "data": { "title": "Two" } })),
            )
            .await;
        assert_eq!(saved.body["changed"], true, "{}", saved.body);
        assert_eq!(f.visit(&uri).await.body["data"]["title"], "One");
        f.publish(space, &page).await;
        assert_eq!(f.visit(&uri).await.body["data"]["title"], "Two");

        // A new address in the tree does not change the public one.
        let parent = f.page(space, json!({ "title": "Parent" })).await;
        let moved = f
            .act(
                Method::POST,
                space,
                &page,
                "/move",
                Some(json!({ "parent_id": parent })),
            )
            .await;
        assert_eq!(moved.status, StatusCode::OK, "{}", moved.body);
        assert_eq!(f.visitor_status(&uri).await, 200);

        let off = f.act(Method::POST, space, &page, "/unpublish", None).await;
        assert_eq!(off.body["status"], "draft", "{}", off.body);
        assert_eq!(off.body["data"]["title"], "Two");
        assert_eq!(f.visitor_status(&uri).await, 404);

        f.publish(space, &page).await;
        assert_eq!(f.visitor_status(&uri).await, 200, "the same address again");
        let gone = f.act(Method::DELETE, space, &page, "", None).await;
        assert_eq!(gone.status, StatusCode::NO_CONTENT, "{}", gone.body);
        assert_eq!(f.visitor_status(&uri).await, 404);
    }
}

#[tokio::test]
async fn languages_are_published_one_by_one() {
    let f = fixture().await;
    let page = f.page(&f.space, json!({ "title": "English" })).await;
    let german = f
        .act(
            Method::POST,
            &f.space,
            &page,
            "/translations",
            Some(json!({ "locale": "de" })),
        )
        .await;
    assert_eq!(german.status, StatusCode::CREATED, "{}", german.body);
    f.publish(&f.space, &page).await;
    let uri = format!("/api/v1/wiki/{page}");
    assert_eq!(f.visit(&uri).await.body["locales"], json!(["en"]));
    assert_eq!(f.visitor_status(&format!("{uri}?locale=de")).await, 404);
    let fallback = f.visit(&format!("{uri}?locale=de&fallback=true")).await;
    assert_eq!(fallback.body["locale"], "en");
    let r = f.act(Method::POST, &f.space, &page, "/publish?locale=de", None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let de = f.visit(&format!("{uri}?locale=de")).await;
    assert_eq!(
        (&de.body["locale"], &de.body["locales"]),
        (&json!("de"), &json!(["de", "en"]))
    );

    // The host takes the page down, in every language.
    assert!(f.cms.stop_sharing(&page, "the host").await.unwrap());
    assert!(!f.cms.stop_sharing(&page, "the host").await.unwrap());
    assert!(!f.cms.stop_sharing("nothing", "the host").await.unwrap());
    assert_eq!(f.visitor_status(&uri).await, 404);
    assert_eq!(f.visitor_status(&format!("{uri}?locale=de")).await, 404);
}

/// One page is public, among others that are not. Everything of those carries the secret word.
#[tokio::test]
async fn nothing_else_of_the_space_comes_with_it() {
    let f = fixture().await;
    let s = f.space.as_str();
    let library = format!("/admin/api/media?space={s}");
    let hidden_file = f.upload(&library, &format!("{SECRET}.png"), &ANN).await;
    let cover = f.upload(&library, "cover.png", &ANN).await;
    let inline = f.upload(&library, "inline.png", &ANN).await;
    let secret = |n: usize| json!({ "title": format!("{SECRET} {n}"), "slug": format!("{SECRET}-{n}"), "body": SECRET, "cover": hidden_file });
    let above = f.page(s, secret(1)).await;
    let other = f.page(s, secret(2)).await;
    let friend = f.page(s, json!({ "title": "Friend" })).await;
    // Public once and edited since: its new title is a draft.
    f.publish(s, &friend).await;
    let r = f
        .act(Method::PATCH, s, &friend, "", Some(json!({ "data": secret(3) })))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let shared = send(
        &f.app,
        Method::POST,
        "/admin/api/collections/pages/entries",
        Some(json!({ "data": { "title": "Handbook" } })),
        &EVE,
    )
    .await;
    let shared = id(&shared.body);
    let r = post(
        &f.app,
        &format!("/admin/api/collections/pages/entries/{shared}/publish"),
        json!({}),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    let body = format!(
        "[a](entry:{other}) [b](entry:{friend}#x) [c](entry:{shared}) [d](entry:{above}~{SECRET}-1)\n\n[r]: entry:{other}~{SECRET}\n\n[e][r] ![i](/media/{inline}/inline.png)"
    );
    let page = f
        .child(
            s,
            &above,
            json!({ "title": "Open", "body": SECRET, "cover": cover, "see": [other, friend] }),
        )
        .await;
    let below = f.child(s, &page, secret(4)).await;
    let r = f
        .act(Method::PATCH, s, &page, "", Some(json!({ "data": { "body": body } })))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    f.publish(s, &page).await;
    let r = f
        .act(
            Method::PATCH,
            s,
            &page,
            "",
            Some(json!({ "data": { "title": SECRET, "cover": hidden_file } })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    // The page, with links that work where they lead to something public.
    let seen = f.visit(&format!("/api/v1/wiki/{page}?md=tree")).await;
    assert_eq!(seen.status, StatusCode::OK);
    let v = &seen.body;
    let text = v["data"]["body"].as_str().unwrap();
    assert!(text.contains(&format!("[b](/s/{friend}#x)")), "{text}");
    assert!(text.contains("[c](/p/handbook)"), "{text}");
    assert!(text.contains(&format!("[a](entry:{other})")), "{text}");
    assert_eq!(
        v["links"][&friend],
        json!({ "url": format!("/s/{friend}"), "title": "Friend", "exists": true })
    );
    assert_eq!(
        v["links"][&other],
        json!({ "url": null, "title": null, "exists": false })
    );
    assert_eq!(v["data"]["see"], json!([friend]));
    assert!(v["md"]["body"].to_string().contains(&format!("/s/{friend}#x")));

    // Its schema says the same of it.
    let spec = f.visit("/api/v1/openapi.json").await.body;
    let schema = &spec["components"]["schemas"]["Wiki"];
    let keys = |v: &Value| -> std::collections::BTreeSet<String> { v.as_object().unwrap().keys().cloned().collect() };
    assert_eq!(keys(v), keys(&schema["properties"]));
    assert!(spec["paths"]["/api/v1/wiki/{id}"]["get"].is_object());
    assert!(spec["paths"].get("/api/v1/wiki").is_none());

    // Its files, and no others.
    for file in [&cover, &inline] {
        assert_eq!(f.visitor_status(&format!("/media/{file}/x.png")).await, 200);
        assert_eq!(f.visitor_status(&format!("/api/v1/media/{file}")).await, 200);
    }
    assert_eq!(f.visitor_status(&format!("/media/{hidden_file}/x.png")).await, 404);
    assert_eq!(f.visitor_status(&format!("/api/v1/media/{hidden_file}")).await, 404);
    assert_eq!(
        f.visitor_status(&format!("/img?url=/media/{hidden_file}/x.png&w=100"))
            .await,
        404
    );

    // Whatever a visitor asks for, nothing of the rest shows.
    let mut asked = vec![
        "/api/v1/openapi.json".to_owned(),
        "/api/v1/wiki".to_owned(),
        "/api/v1/wiki/tree".to_owned(),
        "/api/v1/wiki/by-path?path=open".to_owned(),
        format!("/api/v1/wiki/by-path?path={SECRET}-1/open"),
        format!("/api/v1/search?q={SECRET}"),
        "/api/v1/search?q=open".to_owned(),
        "/api/v1/search?q=open&collections=wiki".to_owned(),
        "/api/v1/events?collections=wiki".to_owned(),
        format!("/api/v1/pages/{shared}"),
        format!("/api/v1/pages/{shared}/backlinks"),
        format!("/api/v1/pages/{page}"),
        format!("/api/v1/media/{cover}"),
    ];
    for e in [&page, &friend, &other, &above, &below] {
        for q in [
            "",
            "?md=tree",
            "?links=raw",
            "?links=raw&md=tree",
            "?preview=x",
            "?locale=de&fallback=true",
        ] {
            asked.push(format!("/api/v1/wiki/{e}{q}"));
        }
        asked.push(format!("/api/v1/wiki/{e}/children"));
        asked.push(format!("/api/v1/wiki/{e}/backlinks"));
        asked.push(format!("/api/v1/wiki/by-slug/{e}"));
    }
    let scope = f.cms.store().get_space(s).await.unwrap().unwrap().scope;
    for uri in &asked {
        let r = f.visit(uri).await;
        let said = format!("{}{:?}", r.body, r.headers).to_lowercase();
        // The message of a 404 repeats nothing either.
        for word in [
            SECRET,
            s.to_lowercase().as_str(),
            scope.to_lowercase().as_str(),
            "\"ann\"",
            &below.to_lowercase(),
        ] {
            assert!(!said.contains(word), "{uri} says {word}: {said}");
        }
    }
    for uri in ["/api/v1/wiki", "/api/v1/wiki/tree", "/api/v1/wiki/by-path?path=open"] {
        assert_eq!(f.visitor_status(uri).await, 404, "{uri}");
    }
    for e in [&other, &above, &below] {
        assert_eq!(f.visitor_status(&format!("/api/v1/wiki/{e}")).await, 404);
    }

    // Without the page its files are closed again.
    f.act(Method::POST, s, &page, "/unpublish", None).await;
    assert_eq!(f.visitor_status(&format!("/media/{cover}/x.png")).await, 404);
}

#[tokio::test]
async fn a_file_is_opened_only_from_its_own_space() {
    let f = fixture().await;
    let s = f.space.as_str();
    let file = f.upload(&format!("/admin/api/media?space={s}"), "plan.png", &ANN).await;
    // Ann's personal page names the address of a file of the team.
    let page = f
        .page(
            "home",
            json!({ "title": "Mine", "body": format!("![x](/media/{file}/plan.png)") }),
        )
        .await;
    f.publish("home", &page).await;
    assert_eq!(f.visitor_status(&format!("/media/{file}/plan.png")).await, 404);

    // A file of the shared library is not opened by it: publishing says so.
    let internal = f.upload("/admin/api/media", "internal.png", &EVE).await;
    let body = format!("![x](/media/{internal}/internal.png)");
    let saved = f
        .act(
            Method::PATCH,
            "home",
            &page,
            "",
            Some(json!({ "data": { "body": body } })),
        )
        .await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.body);
    let refused = f.act(Method::POST, "home", &page, "/publish", None).await;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(refused.body["errors"][0]["path"], "/data/body");
    assert!(refused.body.to_string().contains("internal.png"), "{}", refused.body);
    assert_eq!(f.visitor_status(&format!("/media/{internal}/internal.png")).await, 404);

    // Once a public page shows it, there is nothing to hide.
    let open = post(
        &f.app,
        "/admin/api/collections/pages/entries",
        json!({ "data": { "title": "Open", "cover": internal } }),
    )
    .await;
    let open = format!("/admin/api/collections/pages/entries/{}/publish", id(&open.body));
    assert_eq!(post(&f.app, &open, json!({})).await.status, StatusCode::OK);
    f.publish("home", &page).await;
}

#[tokio::test]
async fn who_may_make_a_page_public() {
    let f = fixture().await;
    let s = f.space.as_str();
    let page = f.page(s, json!({ "title": "Plan" })).await;
    let uri = format!("/admin/api/collections/wiki/entries/{page}/publish?space={s}");
    // Someone else's save must not go public unseen.
    let blind = send(&f.app, Method::POST, &uri, None, &ANN).await;
    assert_eq!(
        (blind.status.as_u16(), &blind.body["code"]),
        (428, &json!("revision_required"))
    );
    let reader = [BEN[0], BEN[1], ("if-match", "1")];
    assert_eq!(send(&f.app, Method::POST, &uri, None, &reader).await.status, 403);
    let admin = [EVE[0], EVE[1], ("if-match", "1")];
    assert_eq!(send(&f.app, Method::POST, &uri, None, &admin).await.status, 404);

    f.publish(s, &page).await;
    f.act(Method::POST, s, &page, "/unpublish", None).await;
    f.publish(s, &page).await;
    f.act(Method::DELETE, s, &page, "", None).await;

    // Admins see that a page went public and stopped being it, but not what it is called.
    let log = send(&f.app, Method::GET, "/admin/api/audit", None, &EVE).await.body;
    let mut acts: Vec<&str> = vec![];
    for e in log["items"].as_array().unwrap() {
        if e["target_id"] == page.as_str() {
            assert_eq!((&e["actor"], &e["collection"]), (&json!("ann"), &json!("wiki")));
            acts.push(e["action"].as_str().unwrap());
        }
    }
    acts.reverse();
    assert_eq!(
        acts,
        ["entry.publish", "entry.unpublish", "entry.publish", "entry.unpublish"]
    );
    assert!(!log.to_string().contains("Plan"), "{log}");
}

#[tokio::test]
async fn nothing_is_public_without_an_address_for_it() {
    let f = fixture().await;
    let page = f.page(&f.space, json!({ "title": "Plan" })).await;
    f.publish(&f.space, &page).await;
    let uri = format!("/api/v1/wiki/{page}");
    assert_eq!(f.visitor_status(&uri).await, 200);
    let Fixture { cms, app, space, dir } = f;
    drop((cms, app));

    // The setting is taken out.
    let cms = build(dir.path(), false).await;
    let f = Fixture {
        app: cms.router(),
        cms,
        space,
        dir,
    };
    assert_eq!(f.visitor_status(&uri).await, 404);
    let refused = f.act(Method::POST, &f.space, &page, "/publish", None).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.body);
    // What was public can still be cleared.
    let off = f.act(Method::POST, &f.space, &page, "/unpublish", None).await;
    assert_eq!(off.status, StatusCode::OK, "{}", off.body);
}

#[tokio::test]
async fn a_deleted_space_or_account_takes_its_public_pages_along() {
    let f = fixture().await;
    let team = f.page(&f.space, json!({ "title": "Team" })).await;
    let mine = f.page("home", json!({ "title": "Mine" })).await;
    f.publish(&f.space, &team).await;
    f.publish("home", &mine).await;
    f.cms.delete_space(&f.space, "ann").await.unwrap();
    assert_eq!(f.visitor_status(&format!("/api/v1/wiki/{team}")).await, 404);
    assert_eq!(f.visitor_status(&format!("/api/v1/wiki/{mine}")).await, 200);
    f.cms.delete_user("ann").await.unwrap();
    assert_eq!(f.visitor_status(&format!("/api/v1/wiki/{mine}")).await, 404);
}

#[test]
fn the_address_names_the_page_and_nothing_else() {
    let model = |extra: &str| hazel_cms::Model::from_yaml("wiki", &format!("{FIELDS}\n{extra}\n"));
    assert!(
        model("spaces: true\nx-cms-share-url: '/s/{id}'")
            .unwrap()
            .is_shareable()
    );
    assert!(
        model("personal: true\nx-cms-share-url: '/s/{id}/{slug}'")
            .unwrap()
            .is_shareable()
    );
    assert!(!model("spaces: true").unwrap().is_shareable());
    for wrong in [
        "x-cms-share-url: '/s/{id}'",
        "spaces: true\nx-cms-share-url: '/s'",
        "spaces: true\nx-cms-share-url: '/s/{space}/{id}'",
        "spaces: true\nx-cms-share-url: '/s/{id}/{path}'",
        "spaces: true\nx-cms-share-url: 1",
    ] {
        assert!(model(wrong).is_err(), "{wrong}");
    }
}
