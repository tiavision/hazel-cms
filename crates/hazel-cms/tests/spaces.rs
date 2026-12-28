//! Shared spaces: what is in one stays with its members, on every path.

mod common;

use axum::Router;
use common::*;
use hazel_cms::SpaceRole;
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
";

fn model(name: &str, extra: &str) -> hazel_cms::Model {
    hazel_cms::Model::from_yaml(name, &format!("{FIELDS}\n{extra}\n")).unwrap()
}

fn models() -> Vec<hazel_cms::Model> {
    vec![
        model("pages", "x-cms-url: '/p/{path}'"),
        model("notes", "personal: true"),
        model("wiki", "spaces: true\nx-cms-url: '/w/{space}/{path}'"),
    ]
}

struct Fixture {
    cms: hazel_cms::Cms,
    app: Router,
    dir: tempfile::TempDir,
}

async fn build(dir: &std::path::Path, models: Vec<hazel_cms::Model>, creators: hazel_cms::Role) -> hazel_cms::Cms {
    hazel_cms::Cms::builder()
        .models(models)
        .database(hazel_cms::Database::path(dir.join("cms.db")))
        .media(hazel_cms::Media::fs(dir.join("media")))
        .identity(TestIdentity)
        .space_creators(creators)
        .build()
        .await
        .unwrap()
}

async fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let cms = build(dir.path(), models(), hazel_cms::Role::Viewer).await;
    let app = cms.router();
    Fixture { cms, app, dir }
}

type Who = [(&'static str, &'static str); 2];
const ANN: Who = [("x-test-user", "ann"), ("x-test-role", "viewer")];
const BEN: Who = [("x-test-user", "ben"), ("x-test-role", "author")];
const EVE: Who = [("x-test-user", "eve"), ("x-test-role", "admin")];

fn id(v: &Value) -> String {
    v["id"].as_str().unwrap().to_owned()
}

async fn space(f: &Fixture, name: &str, who: &Who) -> String {
    let r = send(
        &f.app,
        Method::POST,
        "/admin/api/spaces",
        Some(json!({ "name": name })),
        who,
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    assert_eq!(r.body["role"], "owner");
    id(&r.body)
}

fn wiki(space: &str) -> String {
    format!("/admin/api/spaces/{space}/collections/wiki")
}

async fn page(f: &Fixture, base: &str, data: Value, who: &Who) -> String {
    let r = send(
        &f.app,
        Method::POST,
        &format!("{base}/entries"),
        Some(json!({ "data": data })),
        who,
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{base}: {}", r.body);
    id(&r.body)
}

async fn publish(f: &Fixture, base: &str, page: &str, who: &Who) {
    let uri = format!("{base}/entries/{page}/publish");
    let who = [who[0], who[1], ("if-match", "1")];
    let r = send(&f.app, Method::POST, &uri, None, &who).await;
    assert_eq!(r.status, StatusCode::OK, "{uri}: {}", r.body);
}

async fn read(f: &Fixture, uri: &str, who: &Who) -> Value {
    let r = send(&f.app, Method::GET, uri, None, who).await;
    assert_eq!(r.status, StatusCode::OK, "{uri}: {}", r.body);
    r.body
}

async fn status(f: &Fixture, method: Method, uri: &str, body: Option<Value>, who: &[(&str, &str)]) -> (u16, Value) {
    let r = send(&f.app, method, uri, body, who).await;
    (r.status.as_u16(), r.body)
}

fn ids(list: &Value) -> Vec<String> {
    list["items"].as_array().unwrap().iter().map(id).collect()
}

#[tokio::test]
async fn every_space_has_a_tree_of_its_own() {
    let f = fixture().await;
    let team = space(&f, "Team", &ANN).await;
    let club = space(&f, " Club ", &ANN).await;
    let mut made = vec![];
    for s in [team.as_str(), club.as_str(), "home"] {
        // The same slug everywhere: no clash.
        let start = page(&f, &wiki(s), json!({ "title": "Start" }), &ANN).await;
        publish(&f, &wiki(s), &start, &ANN).await;
        made.push((s, start));
    }
    for (s, page) in &made {
        assert_eq!(
            ids(&read(&f, &format!("{}/entries", wiki(s)), &ANN).await),
            std::slice::from_ref(page)
        );
        assert_eq!(
            id(&read(&f, &format!("{}/by-path?path=start", wiki(s)), &ANN).await),
            *page
        );
        for (other, _) in made.iter().filter(|(o, _)| o != s) {
            let r = status(&f, Method::GET, &format!("{}/entries/{page}", wiki(other)), None, &ANN).await;
            assert_eq!(r.0, 404, "a page of {s} in {other}");
        }
    }
    // Without a space, it is the personal one.
    let home = read(&f, "/admin/api/collections/wiki/entries", &ANN).await;
    assert_eq!(ids(&home), [made[2].1.clone()]);

    let list = read(&f, "/admin/api/spaces", &ANN).await;
    let names: Vec<&str> = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["", "Club", "Team"]);
    assert_eq!(
        (&list["items"][0]["id"], &list["can_create"]),
        (&json!("home"), &json!(true))
    );

    // Only what is kept in shared spaces is there.
    for name in ["pages", "notes", "nope"] {
        let uri = format!("/admin/api/spaces/{team}/collections/{name}/entries");
        assert_eq!(status(&f, Method::GET, &uri, None, &ANN).await.0, 404, "{name}");
    }
    assert_eq!(
        status(
            &f,
            Method::GET,
            "/admin/api/spaces/home/collections/notes/entries",
            None,
            &ANN
        )
        .await
        .0,
        200
    );
}

#[tokio::test]
async fn a_new_page_says_where_it_is() {
    let f = fixture().await;
    let team = space(&f, "Team", &ANN).await;
    let uri = format!("{}/entries", wiki(&team));
    let r = send(
        &f.app,
        Method::POST,
        &uri,
        Some(json!({ "data": { "title": "A" } })),
        &ANN,
    )
    .await;
    let at = r.headers["location"].to_str().unwrap().to_owned();
    assert_eq!(at, format!("{uri}/{}", id(&r.body)));
    assert_eq!(read(&f, &at, &ANN).await["collection"], "wiki");
}

#[tokio::test]
async fn links_stay_in_the_space() {
    let f = fixture().await;
    let team = space(&f, "Team", &ANN).await;
    let club = space(&f, "Club", &ANN).await;
    let shared = page(&f, "/admin/api/collections/pages", json!({ "title": "Handbook" }), &EVE).await;
    let r = status(
        &f,
        Method::POST,
        &format!("/admin/api/collections/pages/entries/{shared}/publish"),
        None,
        &EVE,
    )
    .await;
    assert_eq!(r.0, 200);
    let secret = page(&f, &wiki(&club), json!({ "title": "Secret" }), &ANN).await;
    let plan = page(&f, &wiki(&team), json!({ "title": "Plan" }), &ANN).await;
    let body = format!("[[Plan]] [[Handbook]] [[Secret]] [x](entry:{secret})");
    let start = page(&f, &wiki(&team), json!({ "title": "Start", "body": body }), &ANN).await;
    for (base, page) in [(&team, &plan), (&team, &start), (&club, &secret)] {
        publish(&f, &wiki(base), page, &ANN).await;
    }

    let v = read(&f, &format!("{}/by-path?path=start", wiki(&team)), &ANN).await;
    assert_eq!(
        v["links"][&plan],
        json!({ "url": format!("/w/{team}/plan"), "title": "Plan", "exists": true })
    );
    assert_eq!(v["links"][&shared]["url"], "/p/handbook");
    assert_eq!(
        v["links"][&secret],
        json!({ "url": null, "title": null, "exists": false })
    );
    // Ann is in both spaces, but a link would show the page's name to those who are only in this one.
    assert!(v["data"]["body"].as_str().unwrap().contains("[[Secret]]"));

    let back = read(&f, &format!("{}/entries/{plan}/backlinks", wiki(&team)), &ANN).await;
    assert_eq!(ids(&back), [start]);
    let back = read(&f, &format!("{}/entries/{secret}/backlinks", wiki(&club)), &ANN).await;
    assert_eq!(ids(&back), Vec::<String>::new());
    // A shared page neither finds a page of a space nor says that one links to it.
    let r = send(
        &f.app,
        Method::POST,
        "/admin/api/collections/pages/entries",
        Some(json!({ "data": { "title": "Open", "body": "[[Plan]]" } })),
        &EVE,
    )
    .await;
    assert_eq!(r.body["data"]["body"], "[[Plan]]");
    let back = read(
        &f,
        &format!("/admin/api/collections/pages/entries/{shared}/backlinks"),
        &ANN,
    )
    .await;
    assert_eq!(ids(&back), Vec::<String>::new());
}

#[tokio::test]
async fn search_and_changes_are_per_space() {
    let f = fixture().await;
    let team = space(&f, "Team", &ANN).await;
    let club = space(&f, "Club", &ANN).await;
    let a = page(&f, &wiki(&team), json!({ "title": "Apple", "body": "fruit" }), &ANN).await;
    let b = page(&f, &wiki(&club), json!({ "title": "Banana", "body": "fruit" }), &ANN).await;
    let c = page(&f, &wiki("home"), json!({ "title": "Cherry", "body": "fruit" }), &ANN).await;
    for (s, id) in [(team.as_str(), &a), (&club, &b), ("home", &c)] {
        for uri in [
            format!("/admin/api/search?q=fruit&space={s}"),
            format!("/admin/api/changes?space={s}&limit=10"),
            format!("/admin/api/changes?collections=wiki&space={s}"),
        ] {
            assert_eq!(ids(&read(&f, &uri, &ANN).await), std::slice::from_ref(id), "{uri}");
        }
    }
    for uri in ["/admin/api/search?q=fruit", "/admin/api/changes"] {
        assert_eq!(ids(&read(&f, uri, &ANN).await), std::slice::from_ref(&c), "{uri}");
        assert_eq!(ids(&read(&f, uri, &EVE).await), Vec::<String>::new(), "{uri}");
    }
    for uri in [
        format!("/admin/api/changes?collections=pages&space={team}"),
        format!("/admin/api/events?collections=notes&space={team}"),
        "/admin/api/changes?space=nope".to_owned(),
    ] {
        assert_eq!(status(&f, Method::GET, &uri, None, &ANN).await.0, 404, "{uri}");
    }
    for uri in ["/admin/api/changes?space=", "/admin/api/changes?space=home&space=x"] {
        assert_eq!(status(&f, Method::GET, uri, None, &ANN).await.0, 400, "{uri}");
    }
    // The routes of one collection take it too, but only for collections kept in spaces.
    let one = |c: &str, s: &str| format!("/admin/api/collections/{c}/entries?space={s}&limit=5");
    assert_eq!(ids(&read(&f, &one("wiki", &team), &ANN).await), [a]);
    assert_eq!(ids(&read(&f, &one("wiki", "home"), &ANN).await), [c]);
    for (uri, who) in [(one("wiki", &team), &EVE), (one("pages", &team), &ANN)] {
        assert_eq!(status(&f, Method::GET, &uri, None, who).await.0, 404, "{uri}");
    }
}

#[tokio::test]
async fn the_live_stream_is_per_space() {
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    let f = fixture().await;
    let team = space(&f, "Team", &ANN).await;
    let club = space(&f, "Club", &ANN).await;
    let req = http::Request::get(format!("/admin/api/events?space={team}"))
        .header("x-test-user", "ann")
        .header("x-test-role", "viewer")
        .body(axum::body::Body::empty())
        .unwrap();
    let res = f.app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let mut stream = res.into_body();
    page(&f, &wiki(&club), json!({ "title": "Not this" }), &ANN).await;
    page(&f, &wiki("home"), json!({ "title": "Nor this" }), &ANN).await;
    let mine = page(&f, &wiki(&team), json!({ "title": "This" }), &ANN).await;
    let first = tokio::time::timeout(std::time::Duration::from_secs(5), stream.frame()).await;
    let text = String::from_utf8(first.unwrap().unwrap().unwrap().into_data().unwrap().to_vec()).unwrap();
    assert!(text.contains(&mine) && text.contains("\"wiki\""), "{text}");
    assert!(!text.contains('~'), "{text}");
}

#[tokio::test]
async fn files_belong_to_one_space() {
    let f = fixture().await;
    let team = space(&f, "Team", &ANN).await;
    let club = space(&f, "Club", &ANN).await;
    f.cms
        .add_space_member(&team, "ben", None, SpaceRole::Editor, "t")
        .await
        .unwrap();
    let up = |uri: String, who: Who, n: usize| {
        let app = f.app.clone();
        async move {
            let r = upload_to(&app, &uri, "a.png", &png(1, 1, n), &who).await;
            assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
            r.body
        }
    };
    let ours = up(format!("/admin/api/media?space={team}"), BEN, 1).await;
    assert_eq!((&ours["space"], &ours["personal"]), (&json!(team), &json!(false)));
    let own = up("/admin/api/media?space=home".into(), ANN, 2).await;
    assert_eq!((&own["space"], &own["personal"]), (&json!("home"), &json!(true)));
    let open = up("/admin/api/media".into(), EVE, 3).await;
    assert!(open.get("space").is_none());

    let (ours, own, open) = (id(&ours), id(&own), id(&open));
    let list = |uri: String, who: Who| {
        let f = &f;
        async move { ids(&read(f, &uri, &who).await) }
    };
    assert_eq!(
        list(format!("/admin/api/media?space={team}"), ANN).await,
        std::slice::from_ref(&ours)
    );
    assert_eq!(
        list(format!("/admin/api/media?space={club}"), ANN).await,
        Vec::<String>::new()
    );
    assert_eq!(
        list(format!("/admin/api/media?space={team}&shared=true"), ANN).await,
        [open.clone(), ours.clone()]
    );
    assert_eq!(list("/admin/api/media".into(), ANN).await, [open.clone(), own.clone()]);
    assert_eq!(list("/admin/api/media".into(), EVE).await, std::slice::from_ref(&open));

    // Which file fits where.
    let cover = |file: &str| Some(json!({ "data": { "title": "T", "slug": "t", "cover": file } }));
    for (base, file, ok) in [
        (wiki(&team), &ours, true),
        (wiki(&team), &own, false),
        (wiki(&club), &ours, false),
        (wiki(&club), &open, true),
        (wiki("home"), &own, true),
    ] {
        let r = status(&f, Method::POST, &format!("{base}/entries"), cover(file), &ANN).await;
        assert_eq!(r.0, if ok { 201 } else { 422 }, "{base} {}", r.1);
    }
    let r = status(
        &f,
        Method::POST,
        "/admin/api/collections/pages/entries",
        cover(&ours),
        &BEN,
    )
    .await;
    assert_eq!(r.0, 422);

    // The other member sees where a file is used, the admin nothing.
    let used = read(&f, &format!("/admin/api/media/{ours}/usage"), &BEN).await;
    assert_eq!(
        (&used["items"][0]["space"], &used["items"][0]["title"]),
        (&json!(team), &json!("T"))
    );
    assert_eq!(
        status(&f, Method::GET, &format!("/media/{ours}"), None, &BEN).await.0,
        200
    );
    assert_eq!(
        status(&f, Method::GET, &format!("/media/{ours}"), None, &EVE).await.0,
        404
    );
    f.cms.remove_space_member(&team, "ben", "t").await.unwrap();
    assert_eq!(
        status(&f, Method::GET, &format!("/media/{ours}"), None, &BEN).await.0,
        404
    );
    assert_eq!(
        status(&f, Method::GET, &format!("/admin/api/media/{ours}"), None, &BEN)
            .await
            .0,
        404
    );
}

/// Someone limited to some collections sees a shared file only where it is used in what they read,
/// their spaces included.
#[tokio::test]
async fn a_limit_to_some_collections_holds_in_spaces() {
    let f = fixture().await;
    let lim = limited(&f.app, "lim", "editor", &["wiki"]).await;
    let team = space(&f, "Team", &ANN).await;
    f.cms
        .add_space_member(&team, "lim", None, SpaceRole::Editor, "t")
        .await
        .unwrap();
    let r = upload(&f.app, "a.png", "image/png", &png(1, 1, 0), None, &EVE).await;
    let file = id(&r.body);
    let uri = format!("{}/entries", wiki(&team));
    let with = |slug: &str| Some(json!({ "data": { "title": "T", "slug": slug, "cover": file } }));
    assert_eq!(status(&f, Method::POST, &uri, with("a"), &lim).await.0, 422);
    assert_eq!(
        status(&f, Method::GET, &format!("/media/{file}"), None, &lim).await.0,
        404
    );
    assert_eq!(status(&f, Method::POST, &uri, with("b"), &ANN).await.0, 201);
    assert_eq!(
        status(&f, Method::GET, &format!("/media/{file}"), None, &lim).await.0,
        200
    );
    assert_eq!(status(&f, Method::POST, &uri, with("a"), &lim).await.0, 201);

    let out = limited(&f.app, "out", "editor", &["pages"]).await;
    f.cms
        .add_space_member(&team, "out", None, SpaceRole::Owner, "t")
        .await
        .unwrap();
    assert_eq!(status(&f, Method::GET, &uri, None, &out).await.0, 403);
}

#[tokio::test]
async fn a_save_in_a_shared_space_names_its_revision() {
    let f = fixture().await;
    let team = space(&f, "Team", &ANN).await;
    let body = || Some(json!({ "data": { "body": "x" } }));
    let p = page(&f, &wiki(&team), json!({ "title": "A" }), &ANN).await;
    let uri = format!("{}/entries/{p}", wiki(&team));
    let r = status(&f, Method::PATCH, &uri, body(), &ANN).await;
    assert_eq!((r.0, &r.1["code"]), (428, &json!("revision_required")));
    let r = status(&f, Method::POST, &format!("{uri}/revisions/1/restore"), None, &ANN).await;
    assert_eq!(r.0, 428);
    let [user, role] = ANN;
    assert_eq!(
        status(&f, Method::PATCH, &uri, body(), &[user, role, ("if-match", "\"1\"")])
            .await
            .0,
        200
    );
    let r = status(&f, Method::PATCH, &uri, body(), &[user, role, ("if-match", "1")]).await;
    assert_eq!((r.0, &r.1["current"]["rev"]), (409, &json!(2)));
    // Alone in the personal space, nobody else saves in between.
    let p = page(&f, &wiki("home"), json!({ "title": "A" }), &ANN).await;
    assert_eq!(
        status(
            &f,
            Method::PATCH,
            &format!("{}/entries/{p}", wiki("home")),
            body(),
            &ANN
        )
        .await
        .0,
        200
    );
}

#[tokio::test]
async fn owners_decide_who_is_in() {
    let f = fixture().await;
    let team = space(&f, "Team", &ANN).await;
    let members = format!("/admin/api/spaces/{team}/members");
    let add = |email: &str, role: &str| Some(json!({ "email": email, "role": role }));
    let r = status(&f, Method::POST, &members, add(" Ben@Example.org ", "viewer"), &ANN).await;
    assert_eq!(
        (r.0, &r.1["id"], &r.1["name"]),
        (201, &json!("ben"), &json!("ben the Tester"))
    );
    let r = status(&f, Method::POST, &members, add("ben@example.org", "editor"), &ANN).await;
    assert_eq!((r.0, &r.1["code"]), (409, &json!("already_member")));
    let r = status(&f, Method::POST, &members, add("ben@elsewhere.org", "viewer"), &ANN).await;
    assert_eq!((r.0, &r.1["code"]), (404, &json!("person_not_found")));
    for bad in [
        add("ben", "viewer"),
        add("x@y", "boss"),
        Some(json!({ "email": "a@b" })),
    ] {
        assert_eq!(status(&f, Method::POST, &members, bad, &ANN).await.0, 422);
    }

    // The last owner stays, until there is another.
    let ann = format!("{members}/ann");
    let role = |r: &str| Some(json!({ "role": r }));
    for r in [
        status(&f, Method::PATCH, &ann, role("viewer"), &ANN).await,
        status(&f, Method::DELETE, &ann, None, &ANN).await,
    ] {
        assert_eq!((r.0, &r.1["code"]), (409, &json!("last_owner")));
    }
    assert_eq!(status(&f, Method::PATCH, &ann, role("owner"), &ANN).await.0, 200);
    assert_eq!(
        status(&f, Method::PATCH, &format!("{members}/ben"), role("owner"), &ANN)
            .await
            .0,
        200
    );
    assert_eq!(
        status(&f, Method::PATCH, &format!("{members}/zed"), role("owner"), &ANN)
            .await
            .0,
        404
    );
    assert_eq!(status(&f, Method::DELETE, &ann, None, &ANN).await.0, 204);
    assert_eq!(status(&f, Method::GET, &members, None, &ANN).await.0, 404);

    // The personal space is nobody else's.
    for (method, uri, body) in [
        (
            Method::POST,
            "/admin/api/spaces/home/members",
            add("ben@example.org", "viewer"),
        ),
        (Method::GET, "/admin/api/spaces/home/members", None),
        (Method::PATCH, "/admin/api/spaces/home", Some(json!({ "name": "x" }))),
        (Method::DELETE, "/admin/api/spaces/home?force=true", None),
    ] {
        assert_eq!(status(&f, method, uri, body, &ANN).await.0, 403, "{uri}");
    }
}

#[tokio::test]
async fn an_admin_helps_without_seeing_the_pages() {
    let f = fixture().await;
    let team = space(&f, "Team", &ANN).await;
    f.cms
        .add_space_member(&team, "ben", None, SpaceRole::Viewer, "t")
        .await
        .unwrap();
    page(&f, &wiki(&team), json!({ "title": "Quiet" }), &ANN).await;
    assert_eq!(
        read(&f, "/admin/api/spaces", &EVE).await["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let one = format!("/admin/api/spaces/{team}");
    for v in [
        read(&f, "/admin/api/spaces?all=true", &EVE).await["items"][0].clone(),
        read(&f, &one, &EVE).await,
    ] {
        assert_eq!((&v["name"], &v["role"]), (&json!("Team"), &Value::Null));
        let size = &v["size"];
        assert_eq!(
            (&size["members"], &size["entries"], &size["media"]),
            (&json!(2), &json!(1), &json!(0))
        );
        assert_eq!(ids(&json!({ "items": size["owners"] })), ["ann"]);
    }
    assert_eq!(
        status(&f, Method::GET, "/admin/api/spaces?all=true", None, &ANN)
            .await
            .0,
        403
    );
    let members = format!("{one}/members");
    assert_eq!(ids(&read(&f, &members, &EVE).await), ["ann"]);
    // Ben is in the space already, which the admin cannot know.
    let r = status(
        &f,
        Method::POST,
        &members,
        Some(json!({ "email": "ben@example.org", "role": "owner" })),
        &EVE,
    )
    .await;
    assert_eq!((r.0, &r.1["role"]), (201, &json!("owner")));

    let r = status(&f, Method::DELETE, &one, None, &EVE).await;
    assert_eq!(
        (r.0, &r.1["code"], &r.1["entries"]),
        (409, &json!("space_not_empty"), &json!(1))
    );
    assert_eq!(
        status(&f, Method::DELETE, &format!("{one}?force=true"), None, &EVE)
            .await
            .0,
        204
    );
    assert_eq!(status(&f, Method::GET, &one, None, &ANN).await.0, 404);

    let audit = read(&f, "/admin/api/audit?limit=100", &EVE).await;
    let mut done: Vec<&str> = audit["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["action"].as_str().unwrap())
        .collect();
    done.reverse();
    // The page is not in it.
    assert_eq!(
        done,
        [
            "space.create",
            // Ben becoming a viewer first is not: the admin cannot see who is in the space.
            "space.owner.add",
            "space.delete"
        ]
    );
}

#[tokio::test]
async fn nothing_is_left_of_a_deleted_space() {
    let f = fixture().await;
    let team = space(&f, "Team", &ANN).await;
    let club = space(&f, "Club", &ANN).await;
    let r = upload_to(
        &f.app,
        &format!("/admin/api/media?space={team}"),
        "a.png",
        &png(1, 1, 9),
        &ANN,
    )
    .await;
    let file = id(&r.body);
    let p = page(
        &f,
        &wiki(&team),
        json!({ "title": "A", "body": "gone", "cover": file }),
        &ANN,
    )
    .await;
    let keep = page(&f, &wiki(&club), json!({ "title": "A" }), &ANN).await;
    let old = page(&f, &wiki(&team), json!({ "title": "Old" }), &ANN).await;
    let r = status(
        &f,
        Method::DELETE,
        &format!("{}/entries/{old}", wiki(&team)),
        None,
        &ANN,
    )
    .await;
    assert_eq!(r.0, 204, "{}", r.1);
    let scope = f.cms.store().get_space(&team).await.unwrap().unwrap().scope;
    let gone = f.cms.delete_space(&team, "ann").await.unwrap();
    assert_eq!((gone.entries, gone.media, gone.unused_hashes.len()), (1, 1, 1));
    let hash = &gone.unused_hashes[0];
    let blob = f.dir.path().join("media").join(&hash[..2]).join(&hash[2..4]).join(hash);
    assert!(!blob.exists(), "{}", blob.display());
    let pool = sqlx::SqlitePool::connect(&format!("sqlite://{}", f.dir.path().join("cms.db").display()))
        .await
        .unwrap();
    for sql in [
        "SELECT COUNT(*) FROM hazel_entries WHERE collection LIKE '%' || ?1",
        "SELECT COUNT(*) FROM hazel_revisions WHERE collection LIKE '%' || ?1",
        "SELECT COUNT(*) FROM hazel_trash WHERE collection LIKE '%' || ?1",
        "SELECT COUNT(*) FROM hazel_trash_revisions WHERE collection LIKE '%' || ?1",
        "SELECT COUNT(*) FROM hazel_search_docs WHERE collection LIKE '%' || ?1",
        "SELECT COUNT(*) FROM hazel_media WHERE space = ?1",
        "SELECT COUNT(*) FROM hazel_spaces WHERE scope = ?1",
        "SELECT COUNT(*) FROM hazel_events WHERE collection LIKE '%' || ?1 AND title IS NOT NULL",
    ] {
        let n: i64 = sqlx::query_scalar(sql).bind(&scope).fetch_one(&pool).await.unwrap();
        assert_eq!(n, 0, "{sql}");
    }
    let links: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM hazel_space_members WHERE space_id = ?")
        .bind(&team)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(links, 0);
    assert_eq!(
        status(&f, Method::GET, &format!("{}/entries/{p}", wiki(&team)), None, &ANN)
            .await
            .0,
        404
    );
    assert_eq!(ids(&read(&f, &format!("{}/entries", wiki(&club)), &ANN).await), [keep]);
}

/// What a space is stored under would open it to a host's person with that id: it is never shown,
/// and the id that is shown opens nothing.
#[tokio::test]
async fn the_scope_of_a_space_is_a_secret() {
    let f = fixture().await;
    let team = space(&f, "Team", &ANN).await;
    let p = page(&f, &wiki(&team), json!({ "title": "A" }), &ANN).await;
    publish(&f, &wiki(&team), &p, &ANN).await;
    upload_to(
        &f.app,
        &format!("/admin/api/media?space={team}"),
        "a.png",
        &png(1, 1, 0),
        &ANN,
    )
    .await;
    let scope = f.cms.store().get_space(&team).await.unwrap().unwrap().scope;
    assert!(scope.len() > 30 && !scope.contains(&team));
    for uri in [
        "/admin/api/spaces".to_owned(),
        format!("/admin/api/spaces/{team}"),
        format!("/admin/api/spaces/{team}/members"),
        format!("{}/entries", wiki(&team)),
        format!("{}/entries/{p}", wiki(&team)),
        format!("{}/entries/{p}/revisions/1", wiki(&team)),
        format!("{}/by-path?path=a", wiki(&team)),
        format!("/admin/api/changes?space={team}"),
        format!("/admin/api/media?space={team}"),
        format!("/admin/api/search?q=a&space={team}"),
    ] {
        assert!(!read(&f, &uri, &ANN).await.to_string().contains(&scope), "{uri}");
    }
    let audit = read(&f, "/admin/api/audit", &EVE).await.to_string();
    assert!(!audit.contains(&scope));
    // Someone who picked the space's id as their name.
    let sly = [("x-test-user", team.as_str()), ("x-test-role", "editor")];
    let r = send(&f.app, Method::GET, "/admin/api/collections/wiki/entries", None, &sly).await;
    assert_eq!(r.body["items"], json!([]));
}

#[tokio::test]
async fn who_may_create_spaces() {
    let dir = tempfile::tempdir().unwrap();
    let new = || Some(json!({ "name": "S" }));
    // By default: editors and admins.
    assert_eq!(hazel_cms::Config::default().spaces.create, hazel_cms::Role::Editor);
    let cms = hazel_cms::Cms::builder()
        .models(models())
        .database(hazel_cms::Database::path(dir.path().join("cms.db")))
        .identity(TestIdentity)
        .build()
        .await
        .unwrap();
    let app = cms.router();
    for (role, may) in [("viewer", false), ("author", false), ("editor", true), ("admin", true)] {
        let who = [("x-test-user", role), ("x-test-role", role)];
        let r = send(&app, Method::GET, "/admin/api/spaces", None, &who).await;
        assert_eq!(r.body["can_create"], may, "{role}");
        let r = send(&app, Method::POST, "/admin/api/spaces", new(), &who).await;
        let expected = if may {
            StatusCode::CREATED
        } else {
            StatusCode::FORBIDDEN
        };
        assert_eq!(r.status, expected, "{role}: {}", r.body);
    }
    for bad in ["", "  ", &"x".repeat(101)] {
        let r = send(
            &app,
            Method::POST,
            "/admin/api/spaces",
            Some(json!({ "name": bad })),
            &EVE,
        )
        .await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    }
    // Without a model for them, spaces would stay empty.
    let dir = tempfile::tempdir().unwrap();
    let cms = build(
        dir.path(),
        vec![model("notes", "personal: true")],
        hazel_cms::Role::Viewer,
    )
    .await;
    let r = send(&cms.router(), Method::POST, "/admin/api/spaces", new(), &EVE).await;
    assert_eq!(
        (r.status, &r.body["code"]),
        (StatusCode::CONFLICT, &json!("no_space_models"))
    );
}

#[tokio::test]
async fn deleting_an_account() {
    let f = fixture().await;
    let table = [("x-test-user", "cat"), ("x-test-role", "table")];
    send(&f.app, Method::GET, "/admin/api/me", None, &table).await;
    let users = read(&f, "/admin/api/users", &EVE).await;
    let row = id(users["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["subject"] == "cat")
        .unwrap());
    let alone = f.cms.create_space("Alone", "cat", None).await.unwrap().id;
    let team = f.cms.create_space("Team", "cat", None).await.unwrap().id;
    f.cms
        .add_space_member(&team, "ann", None, SpaceRole::Viewer, "cat")
        .await
        .unwrap();
    const CAT: Who = [("x-test-user", "cat"), ("x-test-role", "author")];
    page(&f, &wiki("home"), json!({ "title": "H" }), &CAT).await;
    page(&f, &wiki(&alone), json!({ "title": "A" }), &CAT).await;
    let kept = page(&f, &wiki(&team), json!({ "title": "T" }), &CAT).await;

    let uri = format!("/admin/api/users/{row}");
    let r = status(&f, Method::DELETE, &format!("{uri}?force=true"), None, &EVE).await;
    assert_eq!(
        (r.0, &r.1["code"], &r.1["spaces"][0]["name"]),
        (409, &json!("owns_spaces"), &json!("Team"))
    );
    assert!(f.cms.delete_user("cat").await.is_err());
    f.cms.set_space_role(&team, "ann", SpaceRole::Owner, "t").await.unwrap();
    let r = status(&f, Method::DELETE, &uri, None, &EVE).await;
    assert_eq!((r.0, &r.1["code"]), (409, &json!("personal_entries")));
    assert!(r.1["message"].as_str().unwrap().contains("2 entries"), "{}", r.1);
    assert_eq!(
        status(&f, Method::DELETE, &format!("{uri}?force=true"), None, &EVE)
            .await
            .0,
        204
    );

    assert_eq!(
        status(&f, Method::GET, &format!("/admin/api/spaces/{alone}"), None, &EVE)
            .await
            .0,
        404
    );
    assert_eq!(
        ids(&read(&f, &format!("/admin/api/spaces/{team}/members"), &ANN).await),
        ["ann"]
    );
    assert_eq!(ids(&read(&f, &format!("{}/entries", wiki(&team)), &ANN).await), [kept]);
    assert_eq!(f.cms.store().count_space("cat").await.unwrap(), (0, 0));

    // A host whose people have no row here.
    page(&f, &wiki("home"), json!({ "title": "H" }), &BEN).await;
    assert_eq!(f.cms.delete_user("ben").await.unwrap().entries, 1);
}

#[tokio::test]
async fn personal_pages_stay_when_a_model_moves_to_spaces() {
    let dir = tempfile::tempdir().unwrap();
    let cms = build(
        dir.path(),
        vec![model("wiki", "personal: true")],
        hazel_cms::Role::Viewer,
    )
    .await;
    let uri = "/admin/api/collections/wiki/entries";
    let r = send(
        &cms.router(),
        Method::POST,
        uri,
        Some(json!({ "data": { "title": "Mine" } })),
        &ANN,
    )
    .await;
    let mine = id(&r.body);
    drop(cms);
    let cms = build(dir.path(), models(), hazel_cms::Role::Viewer).await;
    let app = cms.router();
    assert_eq!(ids(&send(&app, Method::GET, uri, None, &ANN).await.body), [mine]);
    assert_eq!(
        ids(&send(&app, Method::GET, uri, None, &BEN).await.body),
        Vec::<String>::new()
    );
}
