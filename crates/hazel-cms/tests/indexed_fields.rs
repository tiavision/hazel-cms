//! `x-cms-index: true` on a field, in a model file or a content type made while the CMS runs.

mod common;

use common::*;
use http::{Method, StatusCode};
use serde_json::{Value, json};

async fn start(dir: &tempfile::TempDir) -> axum::Router {
    hazel_cms::Cms::builder()
        .models_dir(dir.path().join("models"))
        .database(hazel_cms::Database::path(dir.path().join("cms.db")))
        .identity(TestIdentity)
        .build()
        .await
        .unwrap()
        .router()
}

/// The fields with an index, each `model:field`.
async fn indexed(dir: &tempfile::TempDir) -> Vec<String> {
    let db = sqlx::SqlitePool::connect(&format!("sqlite:{}", dir.path().join("cms.db").display()))
        .await
        .unwrap();
    let names: Vec<String> =
        sqlx::query_scalar("SELECT name FROM sqlite_master WHERE name GLOB 'hazel_field:*' ORDER BY name")
            .fetch_all(&db)
            .await
            .unwrap();
    db.close().await;
    // One for the drafts, and one for the published copies.
    let of = |copy: &str| -> Vec<String> {
        let name = |n: &String| Some(n.strip_prefix("hazel_field:")?.strip_suffix(copy)?.to_owned());
        names.iter().filter_map(name).collect()
    };
    assert_eq!(of(":data"), of(":published"));
    of(":data")
}

fn write_model(dir: &tempfile::TempDir, name: &str, starts_at: &str) {
    std::fs::create_dir_all(dir.path().join("models")).unwrap();
    let model = format!(
        "title_field: title\nfields:\n  title: {{ type: string }}\n  starts_at: {{ type: string, {starts_at} }}\n"
    );
    std::fs::write(dir.path().join(format!("models/{name}.yaml")), model).unwrap();
}

async fn titles(app: &axum::Router, uri: &str) -> Vec<String> {
    let r = get(app, uri).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let items = r.body["items"].as_array().unwrap();
    items
        .iter()
        .map(|i| i["data"]["title"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn indexes_follow_model_files() {
    let dir = tempfile::tempdir().unwrap();
    write_model(&dir, "shows", "format: date-time, x-cms-index: true");
    let app = start(&dir).await;
    assert_eq!(indexed(&dir).await, ["shows:starts_at"]);
    let entries = "/admin/api/collections/shows/entries";
    for (title, at) in [
        ("b", "2099-05-01T09:00:00+02:00"),
        ("c", "2099-05-01T08:00:00Z"),
        ("a", "2000-01-01T00:00:00Z"),
    ] {
        let r = post(&app, entries, json!({ "data": { "title": title, "starts_at": at } })).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    }
    assert_eq!(
        titles(&app, &format!("{entries}?sort=starts_at")).await,
        ["a", "b", "c"]
    );
    assert_eq!(titles(&app, &format!("{entries}?upcoming=starts_at")).await, ["b", "c"]);

    // The next start: still there, then a field without it, and a model that has another name.
    drop(app);
    drop(start(&dir).await);
    assert_eq!(indexed(&dir).await, ["shows:starts_at"]);
    write_model(&dir, "shows", "format: date-time");
    write_model(&dir, "talks", "x-cms-index: true");
    drop(start(&dir).await);
    assert_eq!(indexed(&dir).await, ["talks:starts_at"]);
    std::fs::rename(
        dir.path().join("models/talks.yaml"),
        dir.path().join("models/concerts.yaml"),
    )
    .unwrap();
    drop(start(&dir).await);
    assert_eq!(indexed(&dir).await, ["concerts:starts_at"]);
}

#[tokio::test]
async fn indexes_follow_content_types_changed_in_the_running_cms() {
    let dir = tempfile::tempdir().unwrap();
    write_model(&dir, "other", "x-cms-index: false");
    let app = start(&dir).await;
    let put = async |fields: Value, migrate: Value| {
        let mut def = json!({ "label": "Shows", "title_field": "title", "fields": fields, "migrate": migrate });
        def["fields"]["title"] = json!({ "type": "string" });
        let r = send(&app, Method::PUT, "/admin/api/models/shows", Some(def), &[]).await;
        assert!(r.status.is_success(), "{}", r.body);
        r.body["changes"].clone()
    };
    let text = json!({ "type": "string", "x-cms-index": true });
    put(json!({ "place": text, "day": text }), json!({})).await;
    assert_eq!(indexed(&dir).await, ["shows:day", "shows:place"]);

    let entries = "/admin/api/collections/shows/entries";
    for (title, place, day) in [
        ("a", "Zoo", "2099-05-02"),
        ("b", "Äpfel", "2099-05-01"),
        ("c", "apple", "2099-05-03"),
    ] {
        let data = json!({ "title": title, "place": place, "day": day });
        let r = post(&app, entries, json!({ "data": data })).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
        let id = r.body["id"].as_str().unwrap();
        let r = post(&app, &format!("{entries}/{id}/publish"), json!(null)).await;
        assert!(r.status.is_success(), "{}", r.body);
    }

    // One field gets another name and one another type, with their indexes in place.
    let date = json!({ "type": "string", "format": "date", "x-cms-index": true });
    let changes = put(
        json!({ "venue": text, "day": date }),
        json!({ "rename": { "place": "venue" } }),
    )
    .await;
    assert!(changes.to_string().contains("venue"), "{changes}");
    assert_eq!(indexed(&dir).await, ["shows:day", "shows:venue"]);
    for list in [entries, "/api/v1/shows"] {
        assert_eq!(titles(&app, &format!("{list}?sort=venue")).await, ["b", "c", "a"]);
        assert_eq!(titles(&app, &format!("{list}?filter[venue]=Zoo")).await, ["a"]);
        assert_eq!(
            titles(&app, &format!("{list}?filter[day][after]=2099-05-01&sort=-day")).await,
            ["c", "a"]
        );
    }

    // Turning it off is a change, and the field stays as it is.
    let plain = json!({ "type": "string", "format": "date" });
    let changes = put(json!({ "venue": text, "day": plain }), json!({})).await;
    assert_eq!(changes, json!(["Field `day` changed"]));
    assert_eq!(indexed(&dir).await, ["shows:venue"]);

    let all = get(&app, entries).await.body;
    for e in all["items"].as_array().unwrap() {
        let uri = format!("{entries}/{}", e["id"].as_str().unwrap());
        assert!(send(&app, Method::DELETE, &uri, None, &[]).await.status.is_success());
    }
    let r = send(&app, Method::DELETE, "/admin/api/models/shows", None, &[]).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    assert_eq!(indexed(&dir).await, [""; 0]);
}

#[tokio::test]
async fn a_model_says_what_an_index_is_for() {
    let dir = tempfile::tempdir().unwrap();
    write_model(&dir, "other", "x-cms-index: false");
    let app = start(&dir).await;
    let def = json!({
        "label": "Shows",
        "title_field": "title",
        "fields": { "title": { "type": "string" }, "tags": { "type": "array", "items": { "type": "string" }, "x-cms-index": true } },
    });
    let r = send(&app, Method::PUT, "/admin/api/models/shows", Some(def), &[]).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert!(r.body.to_string().contains("x-cms-index"), "{}", r.body);
}
