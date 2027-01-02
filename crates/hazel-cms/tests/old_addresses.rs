//! Addresses at which entries were published before lead to where they are now.

mod common;

use axum::Router;
use common::*;
use hazel_cms::{Cms, Database, Model};
use http::{Method, StatusCode};
use serde_json::{Value, json};

const TREE: &str = "
kind: tree
title_field: title
slug_field: slug
fields:
  title: { type: string, required: true }
  slug: { type: string }
";

async fn site() -> (Router, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let models = [
        ("pages", TREE.to_owned()),
        ("inside", format!("{TREE}public: false\n")),
        ("docs", format!("{TREE}localized: true\n")),
        ("wiki", format!("{TREE}spaces: true\n")),
        (
            "free",
            TREE.replace(
                "slug: { type: string }",
                "slug: { type: string, pattern: \"^[a-zäöü0-9_]+$\" }",
            ),
        ),
        ("posts", TREE.replace("kind: tree\n", "")),
    ];
    let cms = Cms::builder()
        .models(models.map(|(n, y)| Model::from_yaml(n, &y).unwrap()).to_vec())
        .locales(["en", "de"])
        .database(Database::path(dir.path().join("cms.db")))
        .identity(TestIdentity)
        .build()
        .await
        .unwrap();
    (cms.router(), dir)
}

fn entries(model: &str) -> String {
    format!("/admin/api/collections/{model}/entries")
}

async fn ok(app: &Router, method: Method, uri: &str, body: Value) -> Value {
    let r = send(app, method, uri, Some(body), &[]).await;
    assert!(r.status.is_success(), "{uri}: {} {}", r.status, r.body);
    r.body
}

/// A new published entry, as its id.
async fn add(app: &Router, model: &str, slug: &str, parent: Option<&str>) -> String {
    let mut body = json!({ "data": { "title": slug, "slug": slug } });
    if let Some(p) = parent {
        body["parent_id"] = json!(p);
    }
    let e = ok(app, Method::POST, &entries(model), body).await;
    let id = e["id"].as_str().unwrap().to_owned();
    publish(app, model, &id, "").await;
    id
}

async fn publish(app: &Router, model: &str, id: &str, query: &str) {
    ok(
        app,
        Method::POST,
        &format!("{}/{id}/publish{query}", entries(model)),
        json!({}),
    )
    .await;
}

/// Gives an entry another slug and publishes it.
async fn rename(app: &Router, model: &str, id: &str, slug: &str, query: &str) {
    let uri = format!("{}/{id}{query}", entries(model));
    ok(app, Method::PATCH, &uri, json!({ "data": { "slug": slug } })).await;
    publish(app, model, id, query).await;
}

/// The id, the path and the old address in the answer.
async fn at(app: &Router, uri: &str) -> Option<(String, Value, Value)> {
    let r = get(app, uri).await;
    if r.status == StatusCode::NOT_FOUND {
        return None;
    }
    assert_eq!(r.status, StatusCode::OK, "{uri}: {}", r.body);
    let id = r.body["id"].as_str().unwrap().to_owned();
    Some((id, r.body["path"].clone(), r.body["moved_from"].clone()))
}

fn page(path: &str) -> String {
    format!("/api/v1/pages/by-path?path={path}")
}

#[tokio::test]
async fn renamed_and_moved_pages_are_found_with_those_below() {
    let (app, _dir) = site().await;
    let guides = add(&app, "pages", "guides", None).await;
    let setup = add(&app, "pages", "setup", Some(&guides)).await;
    let help = add(&app, "pages", "help", None).await;
    assert_eq!(
        at(&app, &page("guides/setup")).await,
        Some((setup.clone(), json!("guides/setup"), Value::Null))
    );

    // Not before it is published.
    let uri = format!("{}/{guides}", entries("pages"));
    ok(&app, Method::PATCH, &uri, json!({ "data": { "slug": "docs" } })).await;
    assert_eq!(at(&app, &page("docs")).await, None);
    publish(&app, "pages", &guides, "").await;
    let moved = |id: &str, to: &str, from: &str| Some((id.to_owned(), json!(to), json!(from)));
    assert_eq!(at(&app, &page("guides")).await, moved(&guides, "docs", "guides"));
    assert_eq!(
        at(&app, &page("guides/setup")).await,
        moved(&setup, "docs/setup", "guides/setup")
    );
    assert_eq!(at(&app, &page("guides/other")).await, None);

    // Every former address leads to the current one, not from one to the next.
    let uri = format!("{}/{setup}/move", entries("pages"));
    ok(&app, Method::POST, &uri, json!({ "parent_id": help })).await;
    publish(&app, "pages", &setup, "").await;
    for old in ["guides/setup", "docs/setup"] {
        assert_eq!(at(&app, &page(old)).await, moved(&setup, "help/setup", old));
    }

    // Back at its first address, that one is nothing special.
    rename(&app, "pages", &guides, "guides", "").await;
    assert_eq!(
        at(&app, &page("guides")).await,
        Some((guides.clone(), json!("guides"), Value::Null))
    );
    assert_eq!(at(&app, &page("docs")).await, moved(&guides, "guides", "docs"));

    // The spec knows the field, and that it is not always there.
    let spec = get(&app, "/api/v1/openapi.json").await.body;
    let schema = &spec["components"]["schemas"]["Pages"];
    assert_eq!(schema["properties"]["moved_from"]["type"], "string");
    assert!(!schema["required"].as_array().unwrap().contains(&json!("moved_from")));
}

#[tokio::test]
async fn what_is_published_at_an_address_comes_first() {
    let (app, _dir) = site().await;
    let first = add(&app, "pages", "news", None).await;
    rename(&app, "pages", &first, "archive", "").await;
    let second = add(&app, "pages", "news", None).await;
    assert_eq!(
        at(&app, &page("news")).await,
        Some((second.clone(), json!("news"), Value::Null))
    );
    // Then what was there last.
    rename(&app, "pages", &second, "blog", "").await;
    assert_eq!(
        at(&app, &page("news")).await,
        Some((second, json!("blog"), json!("news")))
    );
}

#[tokio::test]
async fn entries_offline_or_deleted_are_not_found_until_they_are_back() {
    let (app, _dir) = site().await;
    let id = add(&app, "pages", "old", None).await;
    rename(&app, "pages", &id, "new", "").await;
    let uri = format!("{}/{id}", entries("pages"));
    ok(&app, Method::POST, &format!("{uri}/unpublish"), json!({})).await;
    assert_eq!(at(&app, &page("old")).await, None);
    assert_eq!(at(&app, &page("new")).await, None);
    rename(&app, "pages", &id, "newer", "").await;
    for a in ["old", "new"] {
        assert_eq!(at(&app, &page(a)).await, Some((id.clone(), json!("newer"), json!(a))));
    }

    let delete = async || {
        assert!(send(&app, Method::DELETE, &uri, None, &[]).await.status.is_success());
        assert_eq!(at(&app, &page("old")).await, None);
        let trash = get(&app, "/admin/api/collections/pages/trash").await.body;
        format!(
            "/admin/api/collections/pages/trash/{}",
            trash["items"][0]["id"].as_str().unwrap()
        )
    };
    let item = delete().await;
    ok(&app, Method::POST, &format!("{item}/restore"), json!({})).await;
    assert_eq!(at(&app, &page("old")).await, None);
    rename(&app, "pages", &id, "back", "").await;
    for a in ["old", "newer"] {
        assert_eq!(at(&app, &page(a)).await, Some((id.clone(), json!("back"), json!(a))));
    }

    // For good.
    let item = delete().await;
    assert!(send(&app, Method::DELETE, &item, None, &[]).await.status.is_success());
    assert_eq!(at(&app, &page("old")).await, None);
}

#[tokio::test]
async fn slugs_of_flat_collections() {
    let (app, _dir) = site().await;
    let id = add(&app, "posts", "hello", None).await;
    rename(&app, "posts", &id, "hello-world", "").await;
    let r = get(&app, "/api/v1/posts/by-slug/hello").await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body["slug"], "hello-world");
    assert_eq!(r.body["moved_from"], "hello");
    let r = get(&app, "/api/v1/posts/by-slug/hello-world").await;
    assert_eq!(r.body.get("moved_from"), None);
    let r = get(&app, &format!("/api/v1/posts/{id}")).await;
    assert_eq!(r.body.get("moved_from"), None);
}

#[tokio::test]
async fn each_language_has_its_own_addresses() {
    let (app, _dir) = site().await;
    let id = add(&app, "docs", "start", None).await;
    let uri = format!("{}/{id}/translations", entries("docs"));
    ok(&app, Method::POST, &uri, json!({ "locale": "de", "from": "en" })).await;
    publish(&app, "docs", &id, "?locale=de").await;
    rename(&app, "docs", &id, "anfang", "?locale=de").await;

    let doc = |q: &str| format!("/api/v1/docs/by-path?path={q}");
    assert_eq!(
        at(&app, &doc("start")).await,
        Some((id.clone(), json!("start"), Value::Null))
    );
    // The language asked for wins over the default one at the same address.
    for q in ["start&locale=de", "start&locale=de&fallback=true"] {
        assert_eq!(
            at(&app, &doc(q)).await,
            Some((id.clone(), json!("anfang"), json!("start"))),
            "{q}"
        );
    }
    assert_eq!(at(&app, &doc("anfang")).await, None);
}

#[tokio::test]
async fn pages_for_signed_in_people() {
    let (app, _dir) = site().await;
    let id = add(&app, "inside", "plan", None).await;
    rename(&app, "inside", &id, "plans", "").await;
    let uri = "/admin/api/collections/inside/by-path?path=plan";
    assert_eq!(at(&app, uri).await, Some((id.clone(), json!("plans"), json!("plan"))));
    let anonymous = send(&app, Method::GET, uri, None, &[("x-test-anonymous", "1")]).await;
    assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);
    // Not public, under no address.
    assert_eq!(at(&app, "/api/v1/inside/by-path?path=plan").await, None);

    // Personal pages: each person's own.
    let id = add(&app, "wiki", "diary", None).await;
    rename(&app, "wiki", &id, "journal", "").await;
    let uri = "/admin/api/collections/wiki/by-path?path=diary";
    assert_eq!(at(&app, uri).await, Some((id, json!("journal"), json!("diary"))));
    let other = send(&app, Method::GET, uri, None, &[("x-test-user", "ben")]).await;
    assert_eq!(other.status, StatusCode::NOT_FOUND);
}

/// The pages below a page follow it when it comes online, wherever it was before.
#[tokio::test]
async fn pages_below_follow_one_that_was_offline() {
    let (app, _dir) = site().await;
    let moved = |id: &str, to: &str, from: &str| Some((id.to_owned(), json!(to), json!(from)));
    let post = async |id: &str, what: &str, body: Value| {
        ok(&app, Method::POST, &format!("{}/{id}/{what}", entries("pages")), body).await
    };
    // Taken offline, renamed, and back.
    let guides = add(&app, "pages", "guides", None).await;
    let linux = add(&app, "pages", "linux", Some(&guides)).await;
    let setup = add(&app, "pages", "setup", Some(&linux)).await;
    post(&guides, "unpublish", json!({})).await;
    let uri = format!("{}/{guides}", entries("pages"));
    ok(&app, Method::PATCH, &uri, json!({ "data": { "slug": "docs" } })).await;
    // Nothing moves before it is published.
    assert!(at(&app, &page("guides/linux/setup")).await.is_some());
    publish(&app, "pages", &guides, "").await;
    assert_eq!(
        at(&app, &page("guides/linux")).await,
        moved(&linux, "docs/linux", "guides/linux")
    );
    assert_eq!(
        at(&app, &page("guides/linux/setup")).await,
        moved(&setup, "docs/linux/setup", "guides/linux/setup")
    );

    // Moved, with a page between them that is not online: its slug stays as it was for those below.
    post(&linux, "unpublish", json!({})).await;
    let uri = format!("{}/{linux}", entries("pages"));
    ok(&app, Method::PATCH, &uri, json!({ "data": { "slug": "secret" } })).await;
    post(&guides, "unpublish", json!({})).await;
    let help = add(&app, "pages", "help", None).await;
    post(&guides, "move", json!({ "parent_id": help })).await;
    publish(&app, "pages", &guides, "").await;
    assert_eq!(
        at(&app, &page("docs/linux/setup")).await,
        moved(&setup, "help/docs/linux/setup", "docs/linux/setup")
    );
    publish(&app, "pages", &linux, "").await;
    assert_eq!(
        at(&app, &page("docs/linux/setup")).await,
        moved(&setup, "help/docs/secret/setup", "docs/linux/setup")
    );

    // Never online before.
    let uri = entries("pages");
    let new = ok(
        &app,
        Method::POST,
        &uri,
        json!({ "data": { "title": "New", "slug": "new" } }),
    )
    .await;
    let new = new["id"].as_str().unwrap();
    let below = add(&app, "pages", "below", Some(new)).await;
    let uri = format!("{}/{new}", entries("pages"));
    ok(&app, Method::PATCH, &uri, json!({ "data": { "slug": "newer" } })).await;
    publish(&app, "pages", new, "").await;
    assert_eq!(
        at(&app, &page("new/below")).await,
        moved(&below, "newer/below", "new/below")
    );
}

/// Two pages change places: the one that is above now is published first.
#[tokio::test]
async fn two_pages_change_places() {
    let (app, _dir) = site().await;
    let a = add(&app, "pages", "a", None).await;
    let b = add(&app, "pages", "b", Some(&a)).await;
    let uri = |id: &str, what: &str| format!("{}/{id}/{what}", entries("pages"));
    ok(&app, Method::POST, &uri(&b, "move"), json!({ "parent_id": null })).await;
    ok(&app, Method::POST, &uri(&a, "move"), json!({ "parent_id": b })).await;
    let r = post(&app, &uri(&a, "publish"), json!({})).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.body["errors"][0]["code"], "published_below", "{}", r.body);
    for (id, path) in [(&a, "a"), (&b, "a/b")] {
        assert_eq!(at(&app, &page(path)).await.unwrap().0, **id);
    }
    publish(&app, "pages", &b, "").await;
    publish(&app, "pages", &a, "").await;
    assert_eq!(at(&app, &page("b/a")).await, Some((a, json!("b/a"), Value::Null)));
    assert_eq!(at(&app, &page("a/b")).await, Some((b, json!("b"), json!("a/b"))));
}

/// A page without a version in a language leads to those below it that have one.
#[tokio::test]
async fn pages_below_follow_in_their_language() {
    let (app, _dir) = site().await;
    let top = add(&app, "docs", "top", None).await;
    let middle = add(&app, "docs", "middle", Some(&top)).await;
    let low = add(&app, "docs", "low", Some(&middle)).await;
    for id in [&top, &low] {
        let uri = format!("{}/{id}/translations", entries("docs"));
        ok(&app, Method::POST, &uri, json!({ "locale": "de", "from": "en" })).await;
        publish(&app, "docs", id, "?locale=de").await;
    }
    rename(&app, "docs", &top, "oben", "?locale=de").await;
    let doc = |q: &str| format!("/api/v1/docs/by-path?path={q}");
    assert_eq!(
        at(&app, &doc("top/middle/low&locale=de")).await,
        Some((low.clone(), json!("oben/middle/low"), json!("top/middle/low")))
    );
    assert_eq!(
        at(&app, &doc("top/middle/low")).await,
        Some((low, json!("top/middle/low"), Value::Null))
    );
}

#[tokio::test]
async fn slugs_with_umlauts_and_underscores() {
    let (app, _dir) = site().await;
    let free = |path: &str| format!("/api/v1/free/by-path?path={path}");
    let about = add(&app, "free", "über", None).await;
    let us = add(&app, "free", "uns", Some(&about)).await;
    rename(&app, "free", &about, "neu", "").await;
    assert_eq!(
        at(&app, &free("neu/uns")).await,
        Some((us.clone(), json!("neu/uns"), Value::Null))
    );
    assert_eq!(
        at(&app, &free("%C3%BCber/uns")).await,
        Some((us, json!("neu/uns"), json!("über/uns")))
    );
    // `_` is a letter like any other.
    let a = add(&app, "free", "a_b", None).await;
    let below_a = add(&app, "free", "x", Some(&a)).await;
    let other = add(&app, "free", "acb", None).await;
    let below_other = add(&app, "free", "x", Some(&other)).await;
    rename(&app, "free", &a, "z", "").await;
    assert_eq!(at(&app, &free("z/x")).await, Some((below_a, json!("z/x"), Value::Null)));
    assert_eq!(
        at(&app, &free("acb/x")).await,
        Some((below_other, json!("acb/x"), Value::Null))
    );
}

/// Where a translation is missing, a page that is at an address now comes before one that was there in the language asked for.
#[tokio::test]
async fn a_page_that_is_not_translated_comes_before_one_that_was_there() {
    let (app, _dir) = site().await;
    let moved = add(&app, "docs", "start", None).await;
    let uri = format!("{}/{moved}/translations", entries("docs"));
    ok(&app, Method::POST, &uri, json!({ "locale": "de", "from": "en" })).await;
    publish(&app, "docs", &moved, "?locale=de").await;
    rename(&app, "docs", &moved, "anfang", "?locale=de").await;
    rename(&app, "docs", &moved, "begin", "").await;
    let doc = |q: &str| format!("/api/v1/docs/by-path?path={q}");
    let old = Some((moved.clone(), json!("anfang"), json!("start")));
    assert_eq!(at(&app, &doc("start&locale=de&fallback=true")).await, old);

    let now = add(&app, "docs", "start", None).await;
    assert_eq!(
        at(&app, &doc("start&locale=de&fallback=true")).await,
        Some((now.clone(), json!("start"), Value::Null))
    );
    // Only those who take the other language see it.
    assert_eq!(at(&app, &doc("start&locale=de")).await, old);
    // Translated, it is elsewhere in this language.
    let uri = format!("{}/{now}/translations", entries("docs"));
    ok(&app, Method::POST, &uri, json!({ "locale": "de", "from": "en" })).await;
    let uri = format!("{}/{now}?locale=de", entries("docs"));
    ok(&app, Method::PATCH, &uri, json!({ "data": { "slug": "neu" } })).await;
    publish(&app, "docs", &now, "?locale=de").await;
    assert_eq!(at(&app, &doc("start&locale=de&fallback=true")).await, old);
}
