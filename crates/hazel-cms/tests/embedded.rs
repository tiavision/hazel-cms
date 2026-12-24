//! A small host app that embeds the CMS: it nests the router at `/cms` beside its own routes,
//! shares one SQLite file with its own sqlx migrations, and supplies its own `Identity`.

mod common;

use axum::Router;
use axum::routing::get as route_get;
use common::*;
use http::{Method, StatusCode};
use serde_json::json;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

/// The host's sessions: a request is signed in when it carries `x-host-user`.
struct HostIdentity;

#[async_trait::async_trait]
impl hazel_cms::Identity for HostIdentity {
    async fn principal(&self, parts: &http::request::Parts) -> Option<hazel_cms::Principal> {
        let user = parts.headers.get("x-host-user")?.to_str().ok()?;
        // The host decides roles for its own staff; others get one from the CMS's role table.
        let roles = (user == "ana").then(|| vec![hazel_cms::Role::Admin]);
        Some(hazel_cms::Principal {
            name: Some(user.to_uppercase()),
            roles,
            ..hazel_cms::Principal::new(format!("host|{user}"))
        })
    }

    fn login_url(&self) -> Option<String> {
        Some("/login".into())
    }
}

async fn host() -> (hazel_cms::Cms, Router, sqlx::SqlitePool, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let options = SqliteConnectOptions::new()
        .filename(dir.path().join("host.db"))
        .create_if_missing(true);
    let pool = SqlitePoolOptions::new().connect_with(options).await.unwrap();
    sqlx::migrate!("tests/host_migrations").run(&pool).await.unwrap();

    let cms = hazel_cms::Cms::builder()
        .base_path("/cms")
        .models_dir(models_dir())
        .database(hazel_cms::Database::pool(pool.clone()))
        .identity(HostIdentity)
        .build()
        .await
        .unwrap();
    let app = Router::new()
        .route("/hello", route_get(|| async { "hello from the host" }))
        .nest("/cms", cms.router());
    cms.verify_mount(&app).await.unwrap();
    (cms, app, pool, dir)
}

#[tokio::test]
async fn nested_at_cms_beside_host_routes() {
    let (_cms, app, _pool, _dir) = host().await;
    let as_ana = [("x-host-user", "ana")];

    let r = send(&app, Method::GET, "/hello", None, &[]).await;
    assert_eq!(r.status, StatusCode::OK);

    let created = send(
        &app,
        Method::POST,
        "/cms/admin/api/collections/pages/entries",
        Some(json!({ "data": { "title": "Welcome" } })),
        &as_ana,
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    assert_eq!(
        created.body["created_by"], "host|ana",
        "the host's principal is recorded"
    );
    let id = created.body["id"].as_str().unwrap();
    assert_eq!(
        created.headers["location"],
        format!("/cms/admin/api/collections/pages/entries/{id}").as_str()
    );

    let r = send(
        &app,
        Method::POST,
        &format!("/cms/admin/api/collections/pages/entries/{id}/publish"),
        None,
        &as_ana,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let public = get(&app, "/cms/api/v1/pages/by-path?path=welcome").await;
    assert_eq!(public.status, StatusCode::OK, "the public API needs no principal");
    assert_eq!(public.body["data"]["title"], "Welcome");

    let spec = get(&app, "/cms/api/v1/openapi.json").await;
    assert_eq!(spec.body["servers"][0]["url"], "/cms");
}

#[tokio::test]
async fn admin_api_needs_the_hosts_principal() {
    let (_cms, app, _pool, _dir) = host().await;
    let r = get(&app, "/cms/admin/api/collections/pages/entries").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(r.body["code"], "unauthenticated");
    assert_eq!(r.body["login_url"], "/login");
    let r = send(
        &app,
        Method::GET,
        "/cms/admin/api/models",
        None,
        &[("x-host-user", "ana")],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
}

#[tokio::test]
async fn shares_one_file_without_migration_collisions() {
    let (cms, _app, pool, dir) = host().await;
    let tables: Vec<String> = sqlx::query_scalar("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert!(
        tables.contains(&"notes".into()) && tables.contains(&"_sqlx_migrations".into()),
        "{tables:?}"
    );
    assert!(tables.contains(&hazel_cms_store::MIGRATIONS_TABLE.into()), "{tables:?}");
    for t in tables
        .iter()
        // sqlite_sequence is SQLite's own table for AUTOINCREMENT (the CMS's event log).
        .filter(|t| !["notes", "_sqlx_migrations", "sqlite_sequence"].contains(&t.as_str()))
    {
        assert!(t.starts_with("hazel_"), "the CMS created an unprefixed table {t}");
    }
    let host_versions: Vec<i64> = sqlx::query_scalar("SELECT version FROM _sqlx_migrations")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(
        host_versions,
        [20260101000000],
        "the CMS never writes into the host's migration table"
    );

    // Both migrators run again on restart without complaint.
    sqlx::migrate!("tests/host_migrations").run(&pool).await.unwrap();
    hazel_cms::Cms::builder()
        .base_path("/cms")
        .models_dir(models_dir())
        .database(hazel_cms::Database::pool(pool.clone()))
        .build()
        .await
        .unwrap();
    drop((cms, dir));
}

#[tokio::test]
async fn verify_mount_catches_a_wrong_prefix() {
    let (cms, _app, _pool, _dir) = host().await;
    let wrong = Router::new().nest("/content", cms.router());
    let err = cms.verify_mount(&wrong).await.unwrap_err();
    assert!(err.to_string().contains("/cms"), "{err}");
    let root = cms.router();
    assert!(cms.verify_mount(&root).await.is_err());
}
