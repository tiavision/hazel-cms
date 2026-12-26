//! A space as a zip archive of Markdown files: what is exported, what comes back in another space, and what an
//! archive from anyone may do.

mod common;

use std::io::{Cursor, Read, Write};

use axum::Router;
use common::*;
use http::{Method, StatusCode};
use serde_json::{Value, json};
use zip::write::SimpleFileOptions;

const WIKI: &str = "
label: Wiki
kind: tree
spaces: true
title_field: title
slug_field: slug
x-cms-share-url: /s/{id}
fields:
  title: { type: string, required: true }
  slug: { type: string }
  body: { type: string, x-cms-widget: markdown }
";

const ANN: [(&str, &str); 2] = [("x-test-user", "ann"), ("x-test-role", "viewer")];
const BEN: [(&str, &str); 2] = [("x-test-user", "ben"), ("x-test-role", "viewer")];

struct Fixture {
    cms: hazel_cms::Cms,
    app: Router,
    /// Ann's, with Ben as a viewer.
    team: String,
    dir: tempfile::TempDir,
}

async fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let cms = hazel_cms::Cms::builder()
        .models(vec![hazel_cms::Model::from_yaml("wiki", WIKI).unwrap()])
        .database(hazel_cms::Database::path(dir.path().join("cms.db")))
        .media(hazel_cms::Media::fs(dir.path().join("media")))
        .identity(TestIdentity)
        .build()
        .await
        .unwrap();
    let team = cms.create_space("Team Süd", "ann", None).await.unwrap().id;
    cms.add_space_member(&team, "ben", None, hazel_cms::SpaceRole::Viewer, "ann")
        .await
        .unwrap();
    let app = cms.router();
    Fixture { cms, app, team, dir }
}

type Who<'a> = [(&'a str, &'a str); 2];

/// Creates a page and publishes it; its id.
async fn page(f: &Fixture, who: Who<'_>, space: &str, title: &str, parent: Option<&str>, body: &str) -> String {
    let entries = format!("/admin/api/spaces/{space}/collections/wiki/entries");
    let data = json!({ "parent_id": parent, "data": { "title": title, "body": body } });
    let r = send(&f.app, Method::POST, &entries, Some(data), &who).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let id = r.body["id"].as_str().unwrap().to_owned();
    let with_rev = [who[0], who[1], ("if-match", "1")];
    let r = send(
        &f.app,
        Method::POST,
        &format!("{entries}/{id}/publish"),
        None,
        &with_rev,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    id
}

async fn picture(f: &Fixture, who: Who<'_>, space: &str, name: &str, size: u32) -> (String, String) {
    let r = upload_to(
        &f.app,
        &format!("/admin/api/media?space={space}"),
        name,
        &png(size, size, 0),
        &who,
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let text = |k: &str| r.body[k].as_str().unwrap().to_owned();
    (text("id"), text("url"))
}

/// The published pages of a space in tree order, `(path, body)`.
async fn pages(f: &Fixture, who: Who<'_>, space: &str) -> Vec<(String, String)> {
    let base = format!("/admin/api/spaces/{space}/collections/wiki");
    let tree = send(&f.app, Method::GET, &format!("{base}/tree?published=true"), None, &who).await;
    let mut out = vec![];
    for n in tree.body["items"].as_array().unwrap() {
        let id = n["id"].as_str().unwrap();
        let e = send(&f.app, Method::GET, &format!("{base}/entries/{id}"), None, &who).await;
        let body = e.body["data"]["body"].as_str().unwrap_or_default().to_owned();
        out.push((n["path"].as_str().unwrap().to_owned(), body));
    }
    out
}

fn paths(pages: &[(String, String)]) -> Vec<&str> {
    pages.iter().map(|(p, _)| p.as_str()).collect()
}

fn zip_of(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, bytes) in files {
        zip.start_file(*name, SimpleFileOptions::default()).unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn unzip(bytes: Vec<u8>) -> Vec<(String, Vec<u8>)> {
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    let mut out: Vec<(String, Vec<u8>)> = (0..zip.len())
        .map(|i| {
            let mut f = zip.by_index(i).unwrap();
            let mut b = Vec::new();
            f.read_to_end(&mut b).unwrap();
            (f.name().unwrap().into_owned(), b)
        })
        .collect();
    out.sort();
    out
}

async fn export(f: &Fixture, who: Who<'_>, space: &str) -> Vec<u8> {
    let uri = format!("/admin/api/collections/wiki/export?space={space}");
    let (status, headers, bytes) = get_raw(&f.app, &uri, &who).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["content-type"], "application/zip");
    assert_eq!(headers["content-length"], bytes.len().to_string().as_str());
    bytes
}

async fn import(f: &Fixture, who: Who<'_>, space: &str, query: &str, zip: &[u8]) -> Res {
    let uri = format!("/admin/api/collections/wiki/import?space={space}{query}");
    upload_to(&f.app, &uri, "wiki.zip", zip, &who).await
}

fn counts(r: &Res) -> [u64; 4] {
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    ["created", "updated", "unchanged", "media"].map(|k| r.body[k].as_u64().unwrap())
}

#[tokio::test]
async fn a_space_goes_into_another_and_back() {
    let f = fixture().await;
    let (media, url) = picture(&f, ANN, &f.team, "a plän (1).png", 1).await;
    // Not in the order of their names.
    let work = page(&f, ANN, &f.team, "Work", None, "").await;
    let home = page(
        &f,
        ANN,
        &f.team,
        "Home",
        None,
        &format!("See [Work](entry:{work}) ![plan]({url})"),
    )
    .await;
    page(
        &f,
        ANN,
        &f.team,
        "Zebra",
        Some(&work),
        &format!("Up: [home](entry:{home}#top)"),
    )
    .await;
    page(&f, ANN, &f.team, "Apple", Some(&work), &format!("<img src=\"{url}\">")).await;
    // Neither a draft nor another space is in it.
    let entries = format!("/admin/api/spaces/{}/collections/wiki/entries", f.team);
    let draft = json!({ "data": { "title": "Secret draft" } });
    send(&f.app, Method::POST, &entries, Some(draft), &ANN).await;
    page(&f, ANN, "home", "Diary", None, "mine").await;

    // Whoever reads the space can export it.
    let zip = export(&f, BEN, &f.team).await;
    let files = unzip(zip.clone());
    let names: Vec<&str> = files.iter().map(|(n, _)| n.as_str()).collect();
    let picture_file = format!("media/{media}/a plän (1).png");
    assert_eq!(
        names,
        [
            picture_file.as_str(),
            "wiki/home.md",
            "wiki/work/apple.md",
            "wiki/work/index.md",
            "wiki/work/zebra.md"
        ]
    );
    let home_text = String::from_utf8(files[1].1.clone()).unwrap();
    assert!(home_text.contains("title: Home\n"), "{home_text}");
    assert!(home_text.contains("[Work](work/index.md)"), "{home_text}");
    assert!(
        home_text.contains(&format!("![plan](../media/{media}/a%20pl%C3%A4n%20%281%29.png)")),
        "{home_text}"
    );

    // Into Ben's own space. A dry run writes nothing.
    let dry = import(&f, BEN, "home", "&publish=true&dry_run=true", &zip).await;
    assert_eq!(counts(&dry), [4, 0, 0, 1], "{}", dry.body);
    assert!(pages(&f, BEN, "home").await.is_empty());
    let r = import(&f, BEN, "home", "&publish=true", &zip).await;
    assert_eq!(counts(&r), [4, 0, 0, 1], "{}", r.body);
    assert_eq!(r.body["skipped"], json!([]));
    assert_eq!(r.body["notes"], json!([]));
    assert_eq!(r.body["entries"][0]["change"], "created");

    // The same tree in the same order, with links to its own pages and files.
    let ours = pages(&f, ANN, &f.team).await;
    let theirs = pages(&f, BEN, "home").await;
    assert_eq!(paths(&theirs), ["work", "work/zebra", "work/apple", "home"]);
    assert_eq!(paths(&ours), paths(&theirs));
    for (path, body) in &theirs {
        assert!(
            ![&media, &work, &home].iter().any(|id| body.contains(*id)),
            "{path}: {body}"
        );
    }
    let body = |path: &str| theirs.iter().find(|(p, _)| p == path).unwrap().1.clone();
    assert!(body("home").contains("[Work](entry:"), "{}", body("home"));
    assert!(body("home").contains("![plan](/media/"), "{}", body("home"));
    assert!(body("work/zebra").contains("#top)"), "{}", body("work/zebra"));
    let src = body("work/apple").split('"').nth(1).unwrap().to_owned();
    assert_eq!(get_raw(&f.app, &src, &BEN).await.0, StatusCode::OK, "{src}");
    assert_eq!(get_raw(&f.app, &src, &ANN).await.0, StatusCode::NOT_FOUND);

    // Importing it once more changes nothing, there or where it came from.
    let again = import(&f, BEN, "home", "&publish=true", &zip).await;
    assert_eq!(counts(&again), [0, 0, 4, 0], "{}", again.body);
    let back = import(&f, ANN, &f.team, "&publish=true", &zip).await;
    assert_eq!(counts(&back), [0, 0, 4, 0], "{}", back.body);

    // History names who imported.
    let tree = send(&f.app, Method::GET, "/admin/api/collections/wiki/tree", None, &BEN).await;
    let id = tree.body["items"][0]["id"].as_str().unwrap();
    let uri = format!("/admin/api/collections/wiki/entries/{id}/revisions");
    let revisions = send(&f.app, Method::GET, &uri, None, &BEN).await;
    assert_eq!(revisions.body["items"][0]["created_by"], "ben");
    assert_eq!(revisions.body["items"][0]["message"], "Imported");
    // Nothing was left beside the database.
    let left: Vec<_> = std::fs::read_dir(f.dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert!(
        left.iter()
            .all(|n| n.to_string_lossy().starts_with("cms.") || n == "media"),
        "{left:?}"
    );
}

#[tokio::test]
async fn a_changed_page_is_replaced_as_a_new_revision() {
    let f = fixture().await;
    let id = page(&f, ANN, "home", "Plan", None, "old").await;
    let by_id = format!("---\nid: {id}\ntitle: The plan\nslug: plan\n---\n\nnew\n");
    let r = import(
        &f,
        ANN,
        "home",
        "&publish=true",
        &zip_of(&[("wiki/plan.md", by_id.as_bytes())]),
    )
    .await;
    assert_eq!(counts(&r), [0, 1, 0, 0], "{}", r.body);
    assert_eq!(pages(&f, ANN, "home").await, [("plan".to_owned(), "new".to_owned())]);
    // A file with nothing but a name goes by its path.
    let r = import(&f, ANN, "home", "&publish=true", &zip_of(&[("plan.md", b"newer")])).await;
    assert_eq!(counts(&r), [0, 1, 0, 0], "{}", r.body);
    let uri = format!("/admin/api/collections/wiki/entries/{id}/revisions");
    let revisions = send(&f.app, Method::GET, &uri, None, &ANN).await;
    assert_eq!(revisions.body["items"].as_array().unwrap().len(), 3);
}

#[tokio::test]
async fn a_zipped_vault_becomes_a_tree() {
    let f = fixture().await;
    let zip = zip_of(&[
        ("Vault/.obsidian/app.json", b"{}"),
        ("Vault/Start.md", b"[[Lisbon]] ![[dot.png]] ![same](media/dot.png)"),
        (
            "Vault/Trips/Lisbon.md",
            b"---\nid: 202612261749\ntype: note\n---\n# Lisbon in spring\n\nBack to [start](../Start.md).",
        ),
        ("Vault/media/dot.png", &png(1, 1, 0)),
        ("Vault/media/notes.md", b"a page like any other"),
        ("__MACOSX/Vault/._Start.md", b"\0"),
    ]);
    let r = import(&f, ANN, &f.team, "&publish=true", &zip).await;
    assert_eq!(counts(&r), [5, 0, 0, 1], "{}", r.body);
    let pages = pages(&f, BEN, &f.team).await;
    let mut found = paths(&pages);
    found.sort_unstable();
    assert_eq!(found, ["media", "media/notes", "start", "trips", "trips/lisbon"]);
    let start = &pages.iter().find(|(p, _)| p == "start").unwrap().1;
    assert!(start.starts_with("[Lisbon](entry:"), "{start}");
    assert_eq!(start.matches("/media/").count(), 2, "{start}");
}

#[tokio::test]
async fn an_archive_reaches_nothing_of_other_spaces() {
    let f = fixture().await;
    let secret = page(&f, ANN, "home", "Diary", None, "mine").await;
    let (media, url) = picture(&f, ANN, "home", "secret.png", 2).await;
    // Ben names Ann's page and file as his own.
    let text = format!("---\nid: {secret}\ntitle: Diary\n---\n\n![x]({url})\n![y](../media/{media}/secret.png)\n");
    let zip = zip_of(&[
        ("wiki/diary.md", text.as_bytes()),
        (&format!("media/{media}/secret.png"), &png(3, 3, 0)),
    ]);
    let r = import(&f, BEN, "home", "&publish=true", &zip).await;
    assert_eq!(counts(&r), [1, 0, 0, 1], "{}", r.body);
    assert_eq!(pages(&f, ANN, "home").await, [("diary".to_owned(), "mine".to_owned())]);
    let theirs = pages(&f, BEN, "home").await;
    assert!(!theirs[0].1.contains(&media), "{}", theirs[0].1);
    let tree = send(&f.app, Method::GET, "/admin/api/collections/wiki/tree", None, &BEN).await;
    assert_ne!(tree.body["items"][0]["id"], json!(secret));
    let (_, _, bytes) = get_raw(&f.app, &url, &ANN).await;
    assert_eq!(bytes, png(2, 2, 0), "Ann's file is as it was");

    // Without the file, the address stays one that he cannot open, and his export does not have it either.
    let zip = zip_of(&[("wiki/peek.md", format!("![x]({url})").as_bytes())]);
    assert_eq!(
        counts(&import(&f, BEN, "home", "&publish=true", &zip).await),
        [1, 0, 0, 0]
    );
    let files = unzip(export(&f, BEN, "home").await);
    assert!(!files.iter().any(|(n, _)| n.contains(&media)));
    assert_eq!(get_raw(&f.app, &url, &BEN).await.0, StatusCode::NOT_FOUND);

    // A page Ann deleted, public once: nobody else gets its address.
    let entry = format!("/admin/api/collections/wiki/entries/{secret}");
    let r = send(&f.app, Method::DELETE, &entry, None, &ANN).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    let text = format!("---\nid: {secret}\ntitle: Taken over\n---\n");
    import(
        &f,
        BEN,
        "home",
        "&publish=true",
        &zip_of(&[("wiki/taken.md", text.as_bytes())]),
    )
    .await;
    let tree = send(&f.app, Method::GET, "/admin/api/collections/wiki/tree", None, &BEN).await;
    assert!(!tree.body.to_string().contains(&secret), "{}", tree.body);
}

#[tokio::test]
async fn archives_that_cannot_be_read() {
    let f = fixture().await;
    let refused = |r: Res| (r.status, r.body["code"].as_str().unwrap_or_default().to_owned());
    let bad = |code: &str| (StatusCode::BAD_REQUEST, code.to_owned());
    assert_eq!(
        refused(import(&f, ANN, "home", "", b"no archive").await),
        bad("not_an_archive")
    );
    let zip = zip_of(&[("a.txt", b"x"), ("../evil.md", b"x")]);
    assert_eq!(refused(import(&f, ANN, "home", "", &zip).await), bad("no_markdown"));
    assert_eq!(
        refused(import(&f, ANN, "home", "&dry_run=yes", &zip).await),
        bad("bad_request")
    );
    // A file that cannot be a page, or is too large, is named; the others are imported.
    let huge = vec![b'a'; 3 << 20];
    let deep = format!("{}deep.md", "a/".repeat(60));
    let zip = zip_of(&[
        ("good.md", b"fine"),
        ("huge.md", &huge),
        ("binary.md", b"\xff\xfe\0"),
        (&deep, b"x"),
    ]);
    let r = import(&f, ANN, "home", "&publish=true", &zip).await;
    assert_eq!(counts(&r), [1, 0, 0, 0], "{}", r.body);
    let skipped: Vec<&Value> = r.body["skipped"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| &p["file"])
        .collect();
    assert_eq!(skipped, [&json!("binary.md"), &json!("huge.md"), &json!(deep)]);
    // Someone who reads a space cannot import into it.
    let r = import(&f, BEN, &f.team, "", &zip_of(&[("a.md", b"x")])).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    drop(f.cms);
}
