//! Wiki support (M8): trees, links, search, and what moves and renames do.

mod common;

use axum::Router;
use common::*;
use http::{Method, StatusCode};
use serde_json::{Value, json};

const PAGES: &str = "/admin/api/collections/pages/entries";

async fn open_cms() -> (hazel_cms::Cms, Router, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let cms = hazel_cms::Cms::builder()
        .models_dir(models_dir())
        .database(hazel_cms::Database::path(dir.path().join("cms.db")))
        .identity(TestIdentity)
        .build()
        .await
        .unwrap();
    let app = cms.router();
    (cms, app, dir)
}

/// Creates a page (under `parent`) and returns its id.
async fn page(app: &Router, title: &str, parent: Option<&str>, data: Value) -> String {
    let mut d = json!({ "title": title });
    d.as_object_mut()
        .unwrap()
        .extend(data.as_object().cloned().unwrap_or_default());
    let r = post(app, PAGES, json!({ "data": d, "parent_id": parent })).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    r.body["id"].as_str().unwrap().to_owned()
}

async fn publish(app: &Router, id: &str) {
    let r = post(app, &format!("{PAGES}/{id}/publish"), json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

fn paths(tree: &Value) -> Vec<String> {
    tree["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| format!("{}:{}", n["depth"], n["path"].as_str().unwrap()))
        .collect()
}

#[tokio::test]
async fn tree_children_and_breadcrumbs() {
    let (_cms, app, _dir) = open_cms().await;
    let guides = page(&app, "Guides", None, json!({})).await;
    let setup = page(&app, "Setup", Some(&guides), json!({})).await;
    let linux = page(&app, "Linux", Some(&setup), json!({})).await;
    let mac = page(&app, "Mac", Some(&setup), json!({})).await;
    let about = page(&app, "About", None, json!({})).await;

    // The admin tree has every page, in order.
    let r = get(&app, "/admin/api/collections/pages/tree").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        paths(&r.body),
        [
            "1:guides",
            "2:guides/setup",
            "3:guides/setup/linux",
            "3:guides/setup/mac",
            "1:about"
        ]
    );
    assert_eq!(r.body["items"][0]["children"], 1);
    assert_eq!(r.body["items"][0]["status"], "draft");
    let r = get(&app, "/admin/api/collections/pages/tree?root=guides&depth=1").await;
    assert_eq!(paths(&r.body), ["1:guides/setup"]);
    assert_eq!(r.body["items"][0]["children"], 2);

    // Public: nothing published yet.
    let r = get(&app, "/api/v1/pages/tree").await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body["items"], json!([]));

    // Publish all but `setup`: its children hang from `guides`, and keep their public path.
    for id in [&guides, &linux, &mac, &about] {
        publish(&app, id).await;
    }
    let r = get(&app, "/api/v1/pages/tree").await;
    assert_eq!(
        paths(&r.body),
        ["1:guides", "2:guides/setup/linux", "2:guides/setup/mac", "1:about"]
    );
    assert_eq!(r.body["items"][1]["parent_id"], json!(guides));
    assert_eq!(r.body["items"][1]["title"], "Linux");
    assert!(r.headers.get("etag").is_some());

    // Breadcrumbs leave out the unpublished `setup`.
    let r = get(&app, "/api/v1/pages/by-path?path=guides/setup/linux").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        r.body["breadcrumbs"],
        json!([{ "id": guides, "title": "Guides", "path": "guides" }])
    );
    publish(&app, &setup).await;
    let r = get(&app, &format!("/api/v1/pages/{linux}")).await;
    assert_eq!(
        r.body["breadcrumbs"],
        json!([
            { "id": guides, "title": "Guides", "path": "guides" },
            { "id": setup, "title": "Setup", "path": "guides/setup" },
        ])
    );
    let r = get(&app, &format!("/api/v1/pages/{about}")).await;
    assert_eq!(r.body["breadcrumbs"], json!([]));

    // Children: published only, by position.
    let r = get(&app, &format!("/api/v1/pages/{setup}/children")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let titles: Vec<&str> = r.body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["data"]["title"].as_str().unwrap())
        .collect();
    assert_eq!(titles, ["Linux", "Mac"]);
    let r = get(&app, &format!("/api/v1/pages/{setup}/children?fields=title&limit=1")).await;
    assert_eq!(r.body["items"].as_array().unwrap().len(), 1);
    assert!(r.body["next"].is_string());
    let r = get(&app, "/api/v1/pages/tree?root=nope").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = get(&app, "/api/v1/pages/tree?depth=0").await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = get(&app, "/api/v1/settings/tree").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn move_and_reorder() {
    let (_cms, app, _dir) = open_cms().await;
    let a = page(&app, "A", None, json!({})).await;
    let b = page(&app, "B", None, json!({})).await;
    let c = page(&app, "C", None, json!({})).await;
    let a1 = page(&app, "A1", Some(&a), json!({})).await;
    publish(&app, &a).await;
    publish(&app, &a1).await;

    // Reorder: C first, then A after B.
    let mv = |id: &str| format!("{PAGES}/{id}/move");
    let r = post(&app, &mv(&c), json!({ "parent_id": null })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["rev"], 1, "a reorder is not a new revision");
    let r = post(&app, &mv(&a), json!({ "parent_id": null, "after": b })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = get(&app, "/admin/api/collections/pages/tree").await;
    assert_eq!(paths(&r.body), ["1:c", "1:b", "1:a", "2:a/a1"]);

    // Move A under C: a new revision; the subtree's draft paths follow, the public ones wait.
    let r = send(
        &app,
        Method::POST,
        &mv(&a),
        Some(json!({ "parent_id": c })),
        &[("if-match", "\"1\"")],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["rev"], 2);
    assert_eq!(r.body["path"], "c/a");
    let r = get(&app, &format!("{PAGES}/{a1}")).await;
    assert_eq!(r.body["path"], "c/a/a1");
    let r = get(&app, "/api/v1/pages/by-path?path=a/a1").await;
    assert_eq!(r.status, StatusCode::OK, "the public path holds until publish");

    // Refused: a cycle, a sibling under another parent, a stale rev.
    let r = post(&app, &mv(&c), json!({ "parent_id": a1 })).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    let r = post(&app, &mv(&b), json!({ "parent_id": null, "after": a1 })).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.body["errors"][0]["path"], "/after");
    let r = send(
        &app,
        Method::POST,
        &mv(&a),
        Some(json!({ "parent_id": null })),
        &[("if-match", "\"1\"")],
    )
    .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    let r = post(&app, &mv(&a), json!({ "parent": null })).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);

    // A tree from a root by path.
    let r = get(&app, "/admin/api/collections/pages/tree?root=c").await;
    assert_eq!(paths(&r.body), ["1:c/a", "2:c/a/a1"]);
}

async fn patch(app: &Router, id: &str, body: Value) -> Value {
    let r = send(app, Method::PATCH, &format!("{PAGES}/{id}"), Some(body), &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    r.body
}

#[tokio::test]
async fn wiki_links_resolve_and_survive_a_rename() {
    let (_cms, app, _dir) = open_cms().await;
    let guides = page(&app, "Guides", None, json!({})).await;
    let setup = page(&app, "Setup", Some(&guides), json!({})).await;
    // `[[Title]]` and `[[path|label]]` become id links on save.
    let home = page(
        &app,
        "Home",
        None,
        json!({ "body": "See [[Setup]] and [[guides|the guides]], or [[Nowhere]]." }),
    )
    .await;
    let r = get(&app, &format!("{PAGES}/{home}")).await;
    let body = r.body["data"]["body"].as_str().unwrap().to_owned();
    assert!(body.contains(&format!("[Setup](entry:{setup}~setup)")), "{body}");
    assert!(body.contains(&format!("[the guides](entry:{guides}~guides)")), "{body}");
    // An unknown title stays as typed.
    assert!(body.contains("[[Nowhere]]"), "{body}");

    // Two pages with the same title: the link is ambiguous.
    page(&app, "Twin", None, json!({})).await;
    page(&app, "Twin", Some(&guides), json!({})).await;
    let r = post(&app, PAGES, json!({ "data": { "title": "X", "body": "[[Twin]]" } })).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert!(r.body.to_string().contains("/data/body"), "{}", r.body);

    for id in [&guides, &setup, &home] {
        publish(&app, id).await;
    }
    // Public responses rewrite the links to site URLs and describe each target.
    let r = get(&app, &format!("/api/v1/pages/{home}")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let body = r.body["data"]["body"].as_str().unwrap();
    assert!(body.contains("[Setup](/wiki/guides/setup)"), "{body}");
    assert_eq!(r.body["links"][&setup]["url"], "/wiki/guides/setup");
    assert_eq!(r.body["links"][&setup]["title"], "Setup");
    assert_eq!(r.body["links"][&setup]["exists"], true);

    // Rename and move the target: the link follows it.
    patch(
        &app,
        &setup,
        json!({ "data": { "title": "Install", "slug": "install" }, "parent_id": null }),
    )
    .await;
    publish(&app, &setup).await;
    let r = get(&app, &format!("/api/v1/pages/{home}")).await;
    let body = r.body["data"]["body"].as_str().unwrap();
    assert!(body.contains("[Setup](/wiki/install)"), "{body}");
    assert_eq!(r.body["links"][&setup]["title"], "Install");

    // `?links=raw` keeps the id links; the slug hint refreshes on the next save.
    let r = get(&app, &format!("/api/v1/pages/{home}?links=raw")).await;
    let body = r.body["data"]["body"].as_str().unwrap();
    assert!(body.contains(&format!("entry:{setup}~setup")), "{body}");
    let saved = patch(&app, &home, json!({ "data": { "summary": "Start here" } })).await;
    let body = saved["data"]["body"].as_str().unwrap();
    assert!(body.contains(&format!("entry:{setup}~install")), "{body}");

    // An unpublished target points at the missing URL.
    let r = post(&app, &format!("{PAGES}/{guides}/unpublish"), json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = get(&app, &format!("/api/v1/pages/{home}")).await;
    let body = r.body["data"]["body"].as_str().unwrap();
    assert!(body.contains("[the guides](#missing)"), "{body}");
    assert_eq!(r.body["links"][&guides]["exists"], false);

    // `?md=tree` adds the parsed Markdown, with links rewritten too.
    let r = get(&app, &format!("/api/v1/pages/{home}?md=tree")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let tree = r.body["md"]["body"].to_string();
    assert!(tree.contains("\"/wiki/install\""), "{tree}");
    assert!(!tree.contains("entry:"), "{tree}");
    let r = get(&app, &format!("/api/v1/pages/{home}?md=html")).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn backlinks_and_linked_delete() {
    let (_cms, app, _dir) = open_cms().await;
    let target = page(&app, "Target", None, json!({})).await;
    let a = page(&app, "A", None, json!({ "body": "[[Target]]" })).await;
    let b = page(
        &app,
        "B",
        None,
        json!({ "body": format!("[t](entry:{target}) and [[Target]]") }),
    )
    .await;
    let docs = page(&app, "Docs", None, json!({})).await;
    let lonely = page(&app, "Lonely", Some(&docs), json!({ "body": "[[Gone]]" })).await;

    let r = get(&app, &format!("{PAGES}/{target}/backlinks")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let mut ids: Vec<_> = r.body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap().to_owned())
        .collect();
    ids.sort();
    let mut want = vec![a.clone(), b.clone()];
    want.sort();
    assert_eq!(ids, want);

    // The public sees only published links between published pages.
    publish(&app, &target).await;
    publish(&app, &a).await;
    let r = get(&app, &format!("/api/v1/pages/{target}/backlinks")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let items = r.body["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{}", r.body);
    assert_eq!(items[0]["id"], a.as_str());
    assert_eq!(items[0]["url"], "/wiki/a");

    // Filters: orphans have no incoming links (top-level pages never count).
    let r = get(&app, &format!("{PAGES}?links=orphans")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let orphans: Vec<_> = r.body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["data"]["title"].clone())
        .collect();
    assert_eq!(orphans, [json!("Lonely")]);
    // Broken: a link to an entry that is gone.
    let r = get(&app, &format!("{PAGES}?links=broken")).await;
    assert_eq!(r.body["items"].as_array().unwrap().len(), 0, "{}", r.body);

    // Deleting a linked page asks first.
    let r = send(&app, Method::DELETE, &format!("{PAGES}/{target}"), None, &[]).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    assert_eq!(r.body["code"], "entry_linked");
    assert_eq!(r.body["backlinks"].as_array().unwrap().len(), 2);
    let r = send(&app, Method::DELETE, &format!("{PAGES}/{target}?force=true"), None, &[]).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    let r = get(&app, &format!("{PAGES}?links=broken")).await;
    let broken: Vec<_> = r.body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].clone())
        .collect();
    assert!(broken.contains(&json!(a)) && broken.contains(&json!(b)), "{broken:?}");
    assert!(!broken.contains(&json!(lonely)));
    let r = get(&app, &format!("/api/v1/pages/{a}")).await;
    assert!(
        r.body["data"]["body"].as_str().unwrap().contains("(#missing)"),
        "{}",
        r.body
    );
}

#[tokio::test]
async fn search_finds_words_in_bodies() {
    let dir = tempfile::tempdir().unwrap();
    let cms = hazel_cms::Cms::builder()
        .models_dir(models_dir())
        .database(hazel_cms::Database::path(dir.path().join("cms.db")))
        .identity(TestIdentity)
        .search_mode("german".parse().unwrap())
        .build()
        .await
        .unwrap();
    let app = cms.router();
    let haus = page(
        &app,
        "Umzug",
        None,
        json!({ "body": "Wir ziehen in ein neues **Häuser**-Viertel. Die Küche ist groß.", "tags": ["wohnen"] }),
    )
    .await;
    let other = page(&app, "Garten", None, json!({ "summary": "Blumen und Bäume" })).await;

    // Stemmed: "Haus" finds "Häuser"; diacritics fold ("kuche" finds "Küche").
    for q in ["Haus", "kuche", "wohnen"] {
        let r = get(&app, &format!("/admin/api/search?q={q}")).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        let items = r.body["items"].as_array().unwrap();
        assert_eq!(items.len(), 1, "{q}: {}", r.body);
        assert_eq!(items[0]["id"], haus.as_str());
        assert_eq!(items[0]["status"], "draft");
    }
    let r = get(&app, "/admin/api/search?q=Haus").await;
    let snippet = &r.body["items"][0]["snippet"];
    assert!(
        snippet["parts"].as_array().unwrap().iter().any(|p| p["hit"] == true),
        "{snippet}"
    );
    assert!(!snippet["text"].as_str().unwrap().contains("**"), "{snippet}");

    // The public sees only published pages.
    let r = get(&app, "/api/v1/search?q=Blumen").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["items"].as_array().unwrap().len(), 0);
    publish(&app, &other).await;
    let r = get(&app, "/api/v1/search?q=Blumen").await;
    assert_eq!(r.body["items"][0]["id"], other.as_str());
    assert_eq!(r.body["items"][0]["url"], "/wiki/garten");

    // A title match ranks above a body match.
    page(&app, "Küche", None, json!({})).await;
    let r = get(&app, "/admin/api/search?q=Küche").await;
    assert_eq!(r.body["items"][0]["title"], "Küche", "{}", r.body);

    let r = get(&app, "/admin/api/search?q=").await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn edit_summaries_and_full_history() {
    let (_cms, app, _dir) = open_cms().await;
    let id = page(&app, "Log", None, json!({})).await;
    // `x-cms-revisions: all`: more saves than the default retention, none pruned.
    for i in 0..55 {
        patch(
            &app,
            &id,
            json!({ "data": { "summary": format!("v{i}") }, "message": format!("edit {i}") }),
        )
        .await;
    }
    let r = get(&app, &format!("{PAGES}/{id}/revisions?limit=100")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let items = r.body["items"].as_array().unwrap();
    assert_eq!(items.len(), 56, "{}", items.len());
    assert!(items.iter().any(|i| i["message"] == "edit 54"), "{}", r.body);
}

#[tokio::test]
async fn export_writes_nested_markdown_files() {
    let dir = tempfile::tempdir().unwrap();
    let cms = hazel_cms::Cms::builder()
        .models_dir(models_dir())
        .database(hazel_cms::Database::path(dir.path().join("cms.db")))
        .media(hazel_cms::Media::fs(dir.path().join("media")))
        .identity(TestIdentity)
        .build()
        .await
        .unwrap();
    let app = cms.router();
    let r = upload(&app, "dot.png", "image/png", &png(1, 1, 0), None, &[]).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let media = r.body["id"].as_str().unwrap().to_owned();
    let guides = page(&app, "Guides", None, json!({})).await;
    let setup = page(&app, "Setup", Some(&guides), json!({})).await;
    let about = page(&app, "About", None, json!({ "cover": media, "summary": "Who we are" })).await;
    let draft = page(&app, "Draft", None, json!({ "body": "unpublished" })).await;
    patch(&app, &guides, json!({ "data": { "body": "All [[Setup]] guides." } })).await;
    patch(
        &app,
        &setup,
        json!({ "data": { "body": "Back to [[Guides]] or [[About]]." } }),
    )
    .await;
    // About links to a draft: that link stays an id link.
    patch(&app, &about, json!({ "data": { "body": "# About\n\nSee [[Draft]]." } })).await;
    for id in [&guides, &setup, &about] {
        publish(&app, id).await;
    }

    let out = dir.path().join("export");
    let report = cms.export(&out).await.unwrap();
    assert_eq!((report.entries, report.media), (3, 1));
    let read = |p: &str| std::fs::read_to_string(out.join(p)).unwrap_or_else(|e| panic!("{p}: {e}"));
    let index = read("pages/guides/index.md");
    assert!(
        index.starts_with(&format!("---\nid: {guides}\npath: guides\n")),
        "{index}"
    );
    assert!(
        index.contains("title: Guides") && index.contains("type: page"),
        "{index}"
    );
    assert!(index.ends_with("All [Setup](setup.md) guides.\n"), "{index}");
    let setup_md = read("pages/guides/setup.md");
    assert!(
        setup_md.contains("[Guides](index.md)") && setup_md.contains("[About](../about.md)"),
        "{setup_md}"
    );
    let about_md = read("pages/about.md");
    assert!(about_md.contains(&format!("cover: {media}")), "{about_md}");
    assert!(about_md.contains("summary: Who we are"), "{about_md}");
    assert!(about_md.contains(&format!("(entry:{draft}~draft)")), "{about_md}");
    assert!(out.join(format!("media/{media}/dot.png")).is_file());
    assert!(!out.join("pages/draft.md").exists());
}

#[tokio::test]
async fn titles_are_found_and_sorted_whatever_their_letters() {
    let (_cms, app, _dir) = open_cms().await;
    for title in ["Über uns", "apple", "Zebra", "Äpfel", "Banana"] {
        page(&app, title, None, json!({})).await;
    }
    let titles = |r: Res| -> Vec<String> {
        let items = r.body["items"].as_array().unwrap().iter();
        items.map(|e| e["data"]["title"].as_str().unwrap().to_owned()).collect()
    };
    let entries = "/admin/api/collections/pages/entries";
    for q in ["%C3%BCber", "%C3%9CBER", "%C3%9Cber"] {
        assert_eq!(
            titles(get(&app, &format!("{entries}?q={q}")).await),
            ["Über uns"],
            "{q}"
        );
    }
    // Page by page, so that the cursors are in the same order.
    let mut all = vec![];
    let mut cursor = String::new();
    loop {
        let r = get(&app, &format!("{entries}?sort=title&limit=1{cursor}")).await;
        let next = r.body["next"].as_str().map(|c| format!("&cursor={c}"));
        all.extend(titles(r));
        match next {
            Some(c) => cursor = c,
            None => break,
        }
    }
    assert_eq!(all, ["Äpfel", "apple", "Banana", "Über uns", "Zebra"]);
    let id = page(&app, "Links", None, json!({ "body": "[[über uns]]" })).await;
    let r = get(&app, &format!("{entries}/{id}")).await;
    assert!(
        r.body["data"]["body"]
            .as_str()
            .unwrap()
            .starts_with("[über uns](entry:"),
        "{}",
        r.body
    );
}
