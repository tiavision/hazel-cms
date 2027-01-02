//! The sign-in for hazel on your own computer (`local_sign_in`): it makes an admin of whoever presses the button, so
//! these tests are mostly about where it must not work.

#![cfg(feature = "oidc")]

mod common;

use axum::Router;
use common::*;
use hazel_cms::{AuthConfig, Cms, Database, OidcProviderConfig};
use http::{Method, StatusCode};
use serde_json::json;

const HERE: (&str, &str) = ("host", "localhost:8080");
const LOGIN: &str = "/auth/login?provider=this-computer";

fn local() -> AuthConfig {
    AuthConfig {
        local_sign_in: true,
        ..Default::default()
    }
}

async fn build(dir: &tempfile::TempDir, public_url: Option<&str>, auth: AuthConfig) -> Result<Router, String> {
    let mut b = Cms::builder()
        .models_dir(models_dir())
        .database(Database::path(dir.path().join("cms.db")))
        .auth(auth);
    if let Some(url) = public_url {
        b = b.public_url(url);
    }
    b.build().await.map(|cms| cms.router()).map_err(|e| e.to_string())
}

async fn at_home() -> (Router, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let app = build(&dir, Some("http://localhost:8080"), local()).await.unwrap();
    (app, dir)
}

async fn get_with(app: &Router, uri: &str, headers: &[(&str, &str)]) -> Res {
    send(app, Method::GET, uri, None, headers).await
}

fn cookie_of(r: &Res) -> String {
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let set = r.headers["set-cookie"].to_str().unwrap();
    assert!(set.contains("HttpOnly") && set.contains("SameSite=Lax"), "{set}");
    set.split(';').next().unwrap().to_owned()
}

#[tokio::test]
async fn one_press_signs_in_an_admin() {
    let (app, _dir) = at_home().await;
    let providers = get_with(&app, "/auth/providers", &[HERE]).await;
    assert_eq!(
        providers.body["items"],
        json!([{ "id": "this-computer", "name": "This computer", "login_url": LOGIN }])
    );
    let signed_out = get_with(&app, "/admin/api/me", &[HERE]).await;
    assert_eq!(signed_out.status, StatusCode::UNAUTHORIZED);
    assert_eq!(signed_out.body["login_url"], "/auth/login");

    let r = get_with(&app, &format!("{LOGIN}&return_to=/admin/media"), &[HERE]).await;
    let cookie = cookie_of(&r);
    assert_eq!(r.headers["location"], "/admin/media");
    let me = get_with(&app, "/admin/api/me", &[HERE, ("cookie", &cookie)]).await;
    assert_eq!(me.body["role"], "admin");
    assert_eq!(me.body["name"], "Local admin");

    // Without a provider's name, and with a way back that leads away: the same person, and the admin's start page.
    let again = get_with(&app, "/auth/login?return_to=//evil.example", &[HERE]).await;
    assert_eq!(again.headers["location"], "/admin/");
    let cookie = cookie_of(&again);
    let same = get_with(&app, "/admin/api/me", &[HERE, ("cookie", &cookie)]).await;
    assert_eq!(same.body["id"], me.body["id"]);

    let out = send(&app, Method::POST, "/auth/logout", None, &[HERE, ("cookie", &cookie)]).await;
    assert_eq!(out.body, json!({ "redirect": null }));
    let gone = get_with(&app, "/admin/api/me", &[HERE, ("cookie", &cookie)]).await;
    assert_eq!(gone.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn it_works_only_at_localhost() {
    let (app, _dir) = at_home().await;
    let cookie = cookie_of(&get_with(&app, LOGIN, &[HERE]).await);
    let elsewhere = ("host", "cms.example.com");
    for headers in [&[elsewhere][..], &[HERE, ("x-forwarded-host", "cms.example.com")], &[]] {
        for uri in [LOGIN, "/auth/login"] {
            let r = get_with(&app, uri, headers).await;
            assert_eq!(r.status, StatusCode::FORBIDDEN, "{headers:?}");
            assert_eq!(r.body["code"], "not_local");
            assert!(!r.headers.contains_key("set-cookie"));
        }
        // A session made here is worth nothing there either.
        let with_cookie = [headers, &[("cookie", cookie.as_str())]].concat();
        let me = get_with(&app, "/admin/api/me", &with_cookie).await;
        assert_eq!(me.status, StatusCode::UNAUTHORIZED, "{headers:?}");
    }
    // A person gets the sign-in page, which says why.
    let r = get_with(&app, LOGIN, &[elsewhere, ("accept", "text/html")]).await;
    assert_eq!(r.headers["location"], "/admin/login?problem=elsewhere&next=%2Fadmin%2F");

    let r = get_with(&app, LOGIN, &[HERE, ("sec-fetch-site", "cross-site")]).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(r.body["code"], "cross_site");
    cookie_of(&get_with(&app, LOGIN, &[HERE, ("sec-fetch-site", "same-origin")]).await);
}

#[tokio::test]
async fn it_does_not_start_with_a_public_address() {
    let dir = tempfile::tempdir().unwrap();
    for url in [None, Some("https://cms.example.com"), Some("http://192.168.1.5:8080")] {
        let e = build(&dir, url, local()).await.expect_err("refused");
        assert!(e.contains("local_sign_in") && e.contains("public_url"), "{e}");
    }
    let hosted = Cms::builder()
        .models_dir(models_dir())
        .database(Database::path(dir.path().join("cms.db")))
        .public_url("http://localhost:8080")
        .auth(local())
        .identity(TestIdentity)
        .build()
        .await;
    assert!(hosted.is_err(), "an app that signs people in itself");
}

/// The database of a site that was begun at home moves online: nobody is signed in there by it, and the button is gone.
#[tokio::test]
async fn nothing_of_it_is_left_without_the_setting() {
    let (app, dir) = at_home().await;
    let cookie = cookie_of(&get_with(&app, LOGIN, &[HERE]).await);
    drop(app);
    let app = build(&dir, Some("http://localhost:8080"), AuthConfig::default())
        .await
        .unwrap();
    let me = get_with(&app, "/admin/api/me", &[HERE, ("cookie", &cookie)]).await;
    assert_eq!(me.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        get_with(&app, "/auth/providers", &[HERE]).await.body["items"],
        json!([])
    );
    assert_eq!(get_with(&app, LOGIN, &[HERE]).await.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn beside_a_provider() {
    let provider = |id: &str| OidcProviderConfig {
        id: id.into(),
        name: None,
        issuer: "http://localhost:9".into(),
        client_id: "hazel".into(),
        client_secret: None,
        client_secret_env: None,
        scopes: vec![],
    };
    let dir = tempfile::tempdir().unwrap();
    let with = |id: &str| AuthConfig {
        providers: vec![provider(id)],
        ..local()
    };
    let app = build(&dir, Some("http://localhost:8080"), with("pocketid"))
        .await
        .unwrap();
    let items = get_with(&app, "/auth/providers", &[HERE]).await.body["items"].clone();
    assert_eq!(items[0]["id"], "this-computer");
    assert_eq!(items[1]["id"], "pocketid");
    cookie_of(&get_with(&app, LOGIN, &[HERE]).await);

    // Its id is not free for a provider, whose sessions would be taken for local ones.
    assert!(
        build(&dir, Some("http://localhost:8080"), with("this-computer"))
            .await
            .is_err()
    );
}
