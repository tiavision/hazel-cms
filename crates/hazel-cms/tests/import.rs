//! `hazel-cms import` (M9): an export round-trips into an empty instance, a second import changes
//! nothing, and an Obsidian-style folder becomes a page tree with its links and images.

mod common;

use std::path::Path;

use axum::Router;
use common::*;
use http::{Method, StatusCode};
use serde_json::{Value, json};

const PAGES: &str = "/admin/api/collections/pages/entries";

async fn open_cms(dir: &Path) -> (hazel_cms::Cms, Router) {
    let cms = hazel_cms::Cms::builder()
        .models_dir(models_dir())
        .database(hazel_cms::Database::path(dir.join("cms.db")))
        .media(hazel_cms::Media::fs(dir.join("media")))
        .identity(TestIdentity)
        .build()
        .await
        .unwrap();
    let app = cms.router();
    (cms, app)
}

async fn page(app: &Router, body: Value) -> String {
    let r = post(app, PAGES, body).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    r.body["id"].as_str().unwrap().to_owned()
}

async fn patch(app: &Router, id: &str, body: Value) {
    let r = send(app, Method::PATCH, &format!("{PAGES}/{id}"), Some(body), &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

/// Every page as `path type title`, and the drafts by path.
async fn pages(app: &Router) -> (Vec<String>, Vec<(String, Value)>) {
    let tree = get(app, "/admin/api/collections/pages/tree").await;
    let mut rows = Vec::new();
    let mut data = Vec::new();
    for n in tree.body["items"].as_array().unwrap() {
        rows.push(format!(
            "{} {} {}",
            n["path"].as_str().unwrap(),
            n["type"].as_str().unwrap(),
            n["title"].as_str().unwrap()
        ));
        let e = get(app, &format!("{PAGES}/{}", n["id"].as_str().unwrap())).await;
        data.push((
            n["path"].as_str().unwrap().to_owned(),
            json!({ "id": e.body["id"], "data": e.body["data"], "status": e.body["status"] }),
        ));
    }
    (rows, data)
}

#[tokio::test]
async fn an_export_round_trips() {
    let a_dir = tempfile::tempdir().unwrap();
    let (a, app) = open_cms(a_dir.path()).await;
    let r = upload(&app, "dot.png", "image/png", &png(1, 1, 0), Some("A dot"), &[]).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let media = r.body["id"].as_str().unwrap().to_owned();
    let media_url = r.body["url"].as_str().unwrap().to_owned();
    let guides = page(&app, json!({ "data": { "title": "Guides" } })).await;
    let setup = page(&app, json!({ "data": { "title": "Setup" }, "parent_id": guides })).await;
    let ops = page(
        &app,
        json!({ "type": "runbook", "data": { "title": "Ops", "owner": "platform", "cover": media } }),
    )
    .await;
    let restart = page(
        &app,
        json!({ "type": "runbook", "parent_id": ops, "data": { "title": "Restart", "owner": "platform" } }),
    )
    .await;
    patch(
        &app,
        &guides,
        json!({ "data": { "body": "All [[Setup]] guides. See [[Ops]]." } }),
    )
    .await;
    patch(
        &app,
        &setup,
        json!({ "data": { "body": format!("Back to [[Guides]].\n\n![A dot]({media_url})") } }),
    )
    .await;
    patch(
        &app,
        &restart,
        json!({ "data": { "body": "Part of [[Ops]], see [[guides/setup|setup]]." } }),
    )
    .await;
    for id in [&guides, &setup, &ops, &restart] {
        let r = post(&app, &format!("{PAGES}/{id}/publish"), json!({})).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    }
    let out = a_dir.path().join("export");
    let exported = a.export(&out).await.unwrap();
    assert_eq!((exported.entries, exported.media), (4, 1));

    // Into an empty instance: the same pages, ids, types, links and media.
    let b_dir = tempfile::tempdir().unwrap();
    let (b, app_b) = open_cms(b_dir.path()).await;
    let opts = hazel_cms::ImportOptions {
        publish: true,
        ..Default::default()
    };
    let dry = b
        .import(
            &out,
            &hazel_cms::ImportOptions {
                dry_run: true,
                ..opts.clone()
            },
        )
        .await
        .unwrap();
    assert_eq!((dry.created, dry.media), (4, 1), "{dry:?}");
    assert!(
        get(&app_b, "/admin/api/collections/pages/tree").await.body["items"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let report = b.import(&out, &opts).await.unwrap();
    assert!(report.skipped.is_empty(), "{report:?}");
    assert_eq!(
        (report.created, report.published, report.media),
        (4, 4, 1),
        "{report:?}"
    );
    let (rows_a, data_a) = pages(&app).await;
    let (rows_b, data_b) = pages(&app_b).await;
    assert_eq!(rows_a, rows_b);
    assert_eq!(data_a, data_b);
    let backlinks = |app: Router, id: String| async move {
        let r = get(&app, &format!("{PAGES}/{id}/backlinks")).await;
        let mut ids: Vec<String> = r.body["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| b["id"].as_str().unwrap().to_owned())
            .collect();
        ids.sort();
        ids
    };
    assert_eq!(backlinks(app_b.clone(), ops.clone()).await, {
        let mut v = vec![guides.clone(), restart.clone()];
        v.sort();
        v
    });
    assert_eq!(
        backlinks(app.clone(), ops.clone()).await,
        backlinks(app_b.clone(), ops.clone()).await
    );
    let r = get(&app_b, &format!("/admin/api/media/{media}")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = get(&app_b, "/api/v1/pages/by-path?path=ops/restart").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["type"], "runbook");

    // Importing the same files again changes nothing.
    let again = b.import(&out, &opts).await.unwrap();
    assert_eq!(
        (
            again.created,
            again.updated,
            again.unchanged,
            again.published,
            again.media
        ),
        (0, 0, 4, 0, 0),
        "{again:?}"
    );
    let r = get(&app_b, &format!("{PAGES}/{guides}/revisions")).await;
    assert_eq!(r.body["items"].as_array().unwrap().len(), 1, "{}", r.body);
}

#[tokio::test]
async fn an_obsidian_folder_becomes_a_tree() {
    let dir = tempfile::tempdir().unwrap();
    let vault = dir.path().join("vault");
    let write = |p: &str, text: &[u8]| {
        let path = vault.join(p);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    write(
        "Start.md",
        b"---\naliases: [home]\ntags: [intro]\n---\n# Welcome\n\nRead [[Setup Guide]] first. ![[diagram.png]]\n",
    );
    write(
        "Guides/Setup Guide.md",
        b"Go [back](../Start.md) or to [the runbook](Deploy%20runbook.md#steps).\n\n![](../attachments/diagram.png)\n",
    );
    write(
        "Guides/Deploy runbook.md",
        b"---\ntype: runbook\nowner: ops\n---\nSteps.\n",
    );
    write("attachments/diagram.png", &png(2, 2, 0));
    write(".obsidian/app.json", b"{}");

    let (cms, app) = open_cms(dir.path()).await;
    let opts = hazel_cms::ImportOptions {
        collection: Some("pages".into()),
        ..Default::default()
    };
    let report = cms.import(&vault, &opts).await.unwrap();
    assert!(report.skipped.is_empty(), "{report:?}");
    assert_eq!(
        (report.created, report.media, report.published),
        (4, 1, 0),
        "{report:?}"
    );
    assert!(
        report
            .notes
            .iter()
            .any(|n| n.file == "Start.md" && n.message.contains("aliases")),
        "{report:?}"
    );

    let (rows, data) = pages(&app).await;
    assert_eq!(
        rows,
        [
            "guides page Guides",
            "guides/deploy-runbook runbook Deploy runbook",
            "guides/setup-guide page Setup Guide",
            "start page Welcome",
        ]
    );
    let by_path = |p: &str| data.iter().find(|(path, _)| path == p).unwrap().1.clone();
    let start = by_path("start");
    let setup = by_path("guides/setup-guide");
    let deploy = by_path("guides/deploy-runbook");
    let body = |v: &Value| v["data"]["body"].as_str().unwrap().to_owned();
    assert_eq!(start["data"]["tags"], json!(["intro"]));
    assert!(
        body(&start).starts_with(&format!(
            "Read [Setup Guide](entry:{}~setup-guide) first. ![](",
            setup["id"].as_str().unwrap()
        )),
        "{}",
        body(&start)
    );
    assert!(body(&start).contains("/media/"), "{}", body(&start));
    assert!(
        body(&setup).contains(&format!("[back](entry:{}~start)", start["id"].as_str().unwrap())),
        "{}",
        body(&setup)
    );
    assert!(
        body(&setup).contains(&format!(
            "(entry:{}~deploy-runbook#steps)",
            deploy["id"].as_str().unwrap()
        )),
        "{}",
        body(&setup)
    );
    // The image used twice is uploaded once.
    let r = get(&app, "/admin/api/media").await;
    assert_eq!(r.body["items"].as_array().unwrap().len(), 1, "{}", r.body);
    assert_eq!(deploy["data"]["owner"], "ops");

    // Again: nothing changes (no ids in the files; pages are found by path).
    let again = cms.import(&vault, &opts).await.unwrap();
    assert_eq!((again.created, again.updated, again.unchanged), (0, 0, 4), "{again:?}");
}

#[tokio::test]
async fn bad_files_are_skipped_and_reported() {
    let dir = tempfile::tempdir().unwrap();
    let from = dir.path().join("in");
    std::fs::create_dir_all(from.join("pages/ops")).unwrap();
    std::fs::write(from.join("pages/ops/index.md"), "---\ntype: runbook\nowner: a\n---\n").unwrap();
    // A plain page under a runbook is not allowed; neither is a runbook without an owner.
    std::fs::write(from.join("pages/ops/note.md"), "---\ntype: page\n---\nHi\n").unwrap();
    std::fs::write(from.join("pages/lost.md"), "---\ntype: runbook\n---\n").unwrap();
    std::fs::write(from.join("pages/odd.md"), "---\ntype: chapter\n---\n").unwrap();
    std::fs::write(from.join("nowhere.md"), "x").unwrap();
    let (cms, _app) = open_cms(dir.path()).await;
    let r = cms.import(&from, &hazel_cms::ImportOptions::default()).await.unwrap();
    assert_eq!(r.created, 1, "{r:?}");
    let msg = |f: &str| {
        r.skipped
            .iter()
            .find(|p| p.file == f)
            .map(|p| p.message.clone())
            .unwrap_or_else(|| panic!("{f} not skipped: {r:?}"))
    };
    assert!(msg("pages/ops/note.md").contains("cannot go under a Runbook"));
    assert!(msg("pages/lost.md").contains("owner"));
    assert!(msg("pages/odd.md").contains("not a type"));
    assert!(msg("nowhere.md").contains("--collection"));
}

/// A Mac writes `ö` in file names as two characters, and links to them have one.
#[tokio::test]
async fn file_names_from_a_mac() {
    let dir = tempfile::tempdir().unwrap();
    let vault = dir.path().join("vault");
    std::fs::create_dir_all(vault.join("Ha\u{308}user")).unwrap();
    std::fs::write(vault.join("Ha\u{308}user/Gro\u{308}ße.md"), "Groß.").unwrap();
    std::fs::write(
        vault.join("U\u{308}bersicht.md"),
        "[[Größe]], [so](Häuser/Größe.md), [so](Ha%CC%88user/Gro%CC%88%C3%9Fe.md) ![[Bäume.png]]",
    )
    .unwrap();
    std::fs::write(vault.join("Ba\u{308}ume.png"), png(2, 2, 0)).unwrap();
    let (cms, app) = open_cms(dir.path()).await;
    let opts = hazel_cms::ImportOptions {
        collection: Some("pages".into()),
        ..Default::default()
    };
    let report = cms.import(&vault, &opts).await.unwrap();
    assert!(report.skipped.is_empty() && report.notes.is_empty(), "{report:?}");
    assert_eq!((report.created, report.media), (3, 1), "{report:?}");
    let (rows, data) = pages(&app).await;
    assert_eq!(
        rows,
        [
            "haeuser page Häuser",
            "haeuser/groesse page Größe",
            "uebersicht page Übersicht"
        ]
    );
    let id = data[1].1["id"].as_str().unwrap();
    let body = data[2].1["data"]["body"].as_str().unwrap();
    let to = format!("(entry:{id}~groesse)");
    assert!(
        body.starts_with(&format!("[Größe]{to}, [so]{to}, [so]{to} ![](")),
        "{body}"
    );
}
