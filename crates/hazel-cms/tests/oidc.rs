//! The OIDC login against a small fake provider that speaks the same protocol as Pocket ID:
//! discovery, authorization code with PKCE, RS256 ID tokens, and an end-session endpoint.

#![cfg(feature = "oidc")]

mod common;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::body::{Body, Bytes};
use axum::extract::{Query, State};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get as route_get, post as route_post};
use axum::{Json, Router};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use common::*;
use http::{Method, Request, StatusCode};
use openidconnect::core::{
    CoreGenderClaim, CoreJsonWebKeySet, CoreJweContentEncryptionAlgorithm, CoreJwsSigningAlgorithm,
    CoreRsaPrivateSigningKey,
};
use openidconnect::{
    AccessToken, AdditionalClaims, Audience, EndUserEmail, EndUserName, IdToken, IdTokenClaims, IssuerUrl,
    JsonWebKeyId, LocalizedClaim, Nonce, PrivateSigningKey, StandardClaims, SubjectIdentifier,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tower::ServiceExt;

const CLIENT_ID: &str = "hazel-cms-test";
const CLIENT_SECRET: &str = "s3cret";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Groups {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    groups: Vec<String>,
}
impl AdditionalClaims for Groups {}

/// Who the next login is, and how the provider should misbehave.
#[derive(Clone)]
struct NextLogin {
    subject: String,
    email: String,
    email_verified: bool,
    groups: Vec<String>,
    /// Sign the token for another client.
    wrong_audience: bool,
    /// Put another nonce in the token.
    wrong_nonce: bool,
}

impl NextLogin {
    fn new(subject: &str, email: &str) -> Self {
        Self {
            subject: subject.into(),
            email: email.into(),
            email_verified: true,
            groups: vec![],
            wrong_audience: false,
            wrong_nonce: false,
        }
    }
}

struct Pending {
    nonce: String,
    challenge: String,
    redirect_uri: String,
    login: NextLogin,
}

#[derive(Clone)]
struct Fake {
    issuer: String,
    key: Arc<Mutex<Arc<CoreRsaPrivateSigningKey>>>,
    next: Arc<Mutex<NextLogin>>,
    codes: Arc<Mutex<HashMap<String, Pending>>>,
}

async fn discovery(State(f): State<Fake>) -> Json<Value> {
    let i = &f.issuer;
    Json(json!({
        "issuer": i,
        "authorization_endpoint": format!("{i}/authorize"),
        "token_endpoint": format!("{i}/api/oidc/token"),
        "jwks_uri": format!("{i}/.well-known/jwks.json"),
        "end_session_endpoint": format!("{i}/api/oidc/end-session"),
        "response_types_supported": ["code"],
        "subject_types_supported": ["public"],
        "id_token_signing_alg_values_supported": ["RS256"],
        "scopes_supported": ["openid", "email", "profile", "groups"],
        "code_challenge_methods_supported": ["S256"],
    }))
}

async fn jwks(State(f): State<Fake>) -> Json<CoreJsonWebKeySet> {
    Json(CoreJsonWebKeySet::new(vec![
        f.key.lock().unwrap().as_verification_key(),
    ]))
}

async fn authorize(State(f): State<Fake>, Query(q): Query<HashMap<String, String>>) -> Response {
    assert_eq!(q["client_id"], CLIENT_ID);
    assert_eq!(q["response_type"], "code");
    assert_eq!(q["code_challenge_method"], "S256");
    let scope = &q["scope"];
    for s in ["openid", "email", "profile"] {
        assert!(scope.split(' ').any(|x| x == s), "scope {s} in {scope}");
    }
    let code = format!("code-{}", f.codes.lock().unwrap().len());
    let pending = Pending {
        nonce: q["nonce"].clone(),
        challenge: q["code_challenge"].clone(),
        redirect_uri: q["redirect_uri"].clone(),
        login: f.next.lock().unwrap().clone(),
    };
    f.codes.lock().unwrap().insert(code.clone(), pending);
    let to = format!(
        "{}?{}",
        q["redirect_uri"],
        serde_urlencoded::to_string([("code", code.as_str()), ("state", q["state"].as_str())]).unwrap()
    );
    Redirect::to(&to).into_response()
}

async fn token(State(f): State<Fake>, headers: http::HeaderMap, body: Bytes) -> Response {
    let form: HashMap<String, String> = serde_urlencoded::from_bytes(&body).unwrap();
    // client_secret_basic
    let basic = headers.get("authorization").and_then(|v| v.to_str().ok()).unwrap_or("");
    let expected = base64::engine::general_purpose::STANDARD.encode(format!("{CLIENT_ID}:{CLIENT_SECRET}"));
    if basic != format!("Basic {expected}") {
        return (StatusCode::UNAUTHORIZED, Json(json!({ "error": "invalid_client" }))).into_response();
    }
    assert_eq!(form["grant_type"], "authorization_code");
    let Some(p) = f.codes.lock().unwrap().remove(&form["code"]) else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "invalid_grant" }))).into_response();
    };
    assert_eq!(form["redirect_uri"], p.redirect_uri);
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(form["code_verifier"].as_bytes()));
    if challenge != p.challenge {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalid_grant", "error_description": "PKCE" })),
        )
            .into_response();
    }

    let l = p.login;
    let access = AccessToken::new(format!("at-{}", l.subject));
    let audience = if l.wrong_audience { "someone-else" } else { CLIENT_ID };
    let nonce = if l.wrong_nonce {
        "not-the-nonce".to_owned()
    } else {
        p.nonce
    };
    let now = chrono::Utc::now();
    let mut name = LocalizedClaim::new();
    name.insert(None, EndUserName::new(format!("User {}", l.subject)));
    let claims = IdTokenClaims::<Groups, CoreGenderClaim>::new(
        IssuerUrl::new(f.issuer.clone()).unwrap(),
        vec![Audience::new(audience.into())],
        now + chrono::Duration::minutes(5),
        now,
        StandardClaims::new(SubjectIdentifier::new(l.subject.clone()))
            .set_email(Some(EndUserEmail::new(l.email.clone())))
            .set_email_verified(Some(l.email_verified))
            .set_name(Some(name)),
        Groups { groups: l.groups },
    )
    .set_nonce(Some(Nonce::new(nonce)));
    let id_token = IdToken::<Groups, CoreGenderClaim, CoreJweContentEncryptionAlgorithm, CoreJwsSigningAlgorithm>::new(
        claims,
        f.key.lock().unwrap().as_ref(),
        CoreJwsSigningAlgorithm::RsaSsaPkcs1V15Sha256,
        Some(&access),
        None,
    )
    .unwrap();
    Json(json!({
        "access_token": access.secret(),
        "token_type": "Bearer",
        "expires_in": 300,
        "id_token": id_token.to_string(),
    }))
    .into_response()
}

fn signing_key(id: &str) -> Arc<CoreRsaPrivateSigningKey> {
    let pem = include_str!("fixtures/oidc-test-key.pem");
    Arc::new(CoreRsaPrivateSigningKey::from_pem(pem, Some(JsonWebKeyId::new(id.into()))).unwrap())
}

/// Starts the fake provider on a free port.
async fn fake_provider() -> Fake {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let issuer = format!("http://{}", listener.local_addr().unwrap());
    let fake = Fake {
        issuer,
        key: Arc::new(Mutex::new(signing_key("k1"))),
        next: Arc::new(Mutex::new(NextLogin::new("nobody", "nobody@example.com"))),
        codes: Arc::default(),
    };
    let app = Router::new()
        .route("/.well-known/openid-configuration", route_get(discovery))
        .route("/.well-known/jwks.json", route_get(jwks))
        .route("/authorize", route_get(authorize))
        .route("/api/oidc/token", route_post(token))
        .with_state(fake.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    fake
}

async fn cms(fake: &Fake) -> (hazel_cms::Cms, Router, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let auth = hazel_cms::AuthConfig {
        providers: vec![hazel_cms::OidcProviderConfig {
            id: "pocketid".into(),
            name: Some("Pocket ID".into()),
            issuer: fake.issuer.clone(),
            client_id: CLIENT_ID.into(),
            client_secret: Some(CLIENT_SECRET.into()),
            client_secret_env: None,
            scopes: vec!["openid".into(), "email".into(), "profile".into(), "groups".into()],
        }],
        bootstrap_admins: vec!["ana@example.com".into()],
        role_from_claim: Some(hazel_cms::RoleFromClaim {
            claim: "groups".into(),
            map: [("writers".to_owned(), hazel_cms::Role::Author)].into(),
        }),
        ..Default::default()
    };
    let cms = hazel_cms::Cms::builder()
        .public_url("http://cms.test")
        .models_dir(models_dir())
        .database(hazel_cms::Database::path(dir.path().join("cms.db")))
        .auth(auth)
        .build()
        .await
        .unwrap();
    let app = cms.router();
    (cms, app, dir)
}

/// Runs a whole login: CMS → provider → CMS. Returns the callback's response.
async fn login(app: &Router, fake: &Fake, who: NextLogin, return_to: Option<&str>) -> Res {
    let (path, cookie) = start_login(app, fake, who, return_to).await;
    as_cookie(app, Method::GET, &path, None, &cookie).await
}

/// A login up to the provider's redirect back: the callback's path, and the cookie the browser
/// that started the login holds.
async fn start_login(app: &Router, fake: &Fake, who: NextLogin, return_to: Option<&str>) -> (String, String) {
    *fake.next.lock().unwrap() = who;
    let mut uri = "/auth/login?provider=pocketid".to_owned();
    if let Some(r) = return_to {
        uri.push_str(&format!("&return_to={r}"));
    }
    let r = get(app, &uri).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    let set = r.headers["set-cookie"].to_str().unwrap();
    assert!(set.contains("HttpOnly") && set.contains("SameSite=Lax"), "{set}");
    let cookie = set.split(';').next().unwrap().to_owned();
    let authorize = r.headers["location"].to_str().unwrap().to_owned();
    assert!(
        authorize.starts_with(&format!("{}/authorize?", fake.issuer)),
        "{authorize}"
    );

    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let res = http.get(&authorize).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let callback = res.headers()["location"].to_str().unwrap().to_owned();
    let path = callback
        .strip_prefix("http://cms.test")
        .expect("redirect URI under public_url");
    assert!(path.starts_with("/auth/callback?"), "{path}");
    (path.to_owned(), cookie)
}

fn session_cookie(r: &Res) -> String {
    let set = r.headers["set-cookie"].to_str().unwrap();
    assert!(set.contains("HttpOnly"), "{set}");
    assert!(set.contains("SameSite=Lax"), "{set}");
    assert!(
        !set.contains("Secure"),
        "http:// public_url gives a non-Secure cookie: {set}"
    );
    set.split(';').next().unwrap().to_owned()
}

async fn as_cookie(app: &Router, method: Method, uri: &str, body: Option<Value>, cookie: &str) -> Res {
    send(app, method, uri, body, &[("cookie", cookie)]).await
}

#[tokio::test]
async fn login_session_and_logout() {
    let fake = fake_provider().await;
    let (_cms, app, _dir) = cms(&fake).await;

    let r = get(&app, "/auth/providers").await;
    assert_eq!(r.body["items"][0]["id"], "pocketid");

    // Anonymous: 401 with a login URL.
    let r = get(&app, "/admin/api/me").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert!(r.body["login_url"].as_str().unwrap().contains("/auth/login"));

    // The bootstrap admin signs in and lands where they asked to go.
    let r = login(
        &app,
        &fake,
        NextLogin::new("ana-sub", "ana@example.com"),
        Some("/admin/pages"),
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{:?}", r.body);
    assert_eq!(r.headers["location"], "/admin/pages");
    let ana = session_cookie(&r);

    let me = as_cookie(&app, Method::GET, "/admin/api/me", None, &ana).await;
    assert_eq!(me.status, StatusCode::OK);
    assert_eq!(me.body["role"], "admin");
    assert_eq!(me.body["via"], "session");
    // OIDC sessions sign out at /auth/logout, which the admin knows.
    assert!(me.body["sign_out_url"].is_null());
    assert_eq!(me.body["email"], "ana@example.com");
    assert_eq!(me.body["name"], "User ana-sub");

    // Writes with a session need the CSRF header.
    let page = json!({ "data": { "title": "Home", "slug": "home" } });
    let req = http::Request::post("/admin/api/collections/pages/entries")
        .header("cookie", &ana)
        .header("content-type", "application/json")
        .body(axum::body::Body::from(page.to_string()))
        .unwrap();
    let res = tower::ServiceExt::oneshot(app.clone(), req).await.unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    let r = as_cookie(
        &app,
        Method::POST,
        "/admin/api/collections/pages/entries",
        Some(page),
        &ana,
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);

    // The login is in the audit log.
    let r = as_cookie(&app, Method::GET, "/admin/api/audit", None, &ana).await;
    assert!(
        r.body["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["action"] == "login"),
        "{}",
        r.body
    );

    // Logout ends the session and points at the provider's end-session endpoint.
    let r = as_cookie(&app, Method::POST, "/auth/logout", None, &ana).await;
    assert_eq!(r.status, StatusCode::OK);
    let to = r.body["redirect"].as_str().unwrap();
    assert!(
        to.starts_with(&format!("{}/api/oidc/end-session?", fake.issuer)),
        "{to}"
    );
    assert!(to.contains("id_token_hint="), "{to}");
    assert!(
        to.contains("post_logout_redirect_uri=http%3A%2F%2Fcms.test%2Fadmin%2F"),
        "{to}"
    );
    assert!(r.headers["set-cookie"].to_str().unwrap().contains("Max-Age=0"));
    let me = as_cookie(&app, Method::GET, "/admin/api/me", None, &ana).await;
    assert_eq!(me.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn roles_from_bootstrap_claim_and_table() {
    let fake = fake_provider().await;
    let (_cms, app, _dir) = cms(&fake).await;

    // A member of `writers` becomes an author.
    let mut bo = NextLogin::new("bo-sub", "bo@example.com");
    bo.groups = vec!["writers".into(), "other".into()];
    let r = login(&app, &fake, bo, None).await;
    assert_eq!(r.headers["location"], "/admin/");
    let bo = session_cookie(&r);
    let me = as_cookie(&app, Method::GET, "/admin/api/me", None, &bo).await;
    assert_eq!(me.body["role"], "author");
    let r = as_cookie(&app, Method::GET, "/admin/api/users", None, &bo).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(r.body["code"], "forbidden");

    // Anyone else signs in with no role until an admin gives one.
    let r = login(&app, &fake, NextLogin::new("cy-sub", "cy@example.com"), None).await;
    let cy = session_cookie(&r);
    let me = as_cookie(&app, Method::GET, "/admin/api/me", None, &cy).await;
    assert_eq!(me.status, StatusCode::OK);
    assert_eq!(me.body["role"], Value::Null);
    let r = as_cookie(&app, Method::GET, "/admin/api/collections/pages/entries", None, &cy).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(r.body["code"], "no_access");

    // An unverified email does not make a bootstrap admin.
    let mut fake_ana = NextLogin::new("mallory", "ana@example.com");
    fake_ana.email_verified = false;
    let r = login(&app, &fake, fake_ana, None).await;
    let mallory = session_cookie(&r);
    let me = as_cookie(&app, Method::GET, "/admin/api/me", None, &mallory).await;
    assert_eq!(me.body["role"], Value::Null);

    // The real one does; then they promote cy to editor, which takes effect on the same session.
    let r = login(&app, &fake, NextLogin::new("ana-sub", "ana@example.com"), None).await;
    let ana = session_cookie(&r);
    let cy_id = me_id(&app, &cy).await;
    let r = as_cookie(
        &app,
        Method::PATCH,
        &format!("/admin/api/users/{cy_id}"),
        Some(json!({ "role": "editor" })),
        &ana,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let me = as_cookie(&app, Method::GET, "/admin/api/me", None, &cy).await;
    assert_eq!(me.body["role"], "editor");

    // A second login is the same user, not a new one.
    login(&app, &fake, NextLogin::new("cy-sub", "cy@example.com"), None).await;
    let r = as_cookie(&app, Method::GET, "/admin/api/users", None, &ana).await;
    let users = r.body["items"].as_array().unwrap();
    assert_eq!(
        users.iter().filter(|u| u["email"] == "cy@example.com").count(),
        1,
        "{}",
        r.body
    );
}

async fn me_id(app: &Router, cookie: &str) -> String {
    let me = as_cookie(app, Method::GET, "/admin/api/me", None, cookie).await;
    me.body["id"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn bad_logins_are_refused() {
    let fake = fake_provider().await;
    let (_cms, app, _dir) = cms(&fake).await;

    // A token for another client.
    let mut who = NextLogin::new("ana-sub", "ana@example.com");
    who.wrong_audience = true;
    let r = login(&app, &fake, who, None).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.body);
    assert_eq!(r.body["code"], "login_failed");
    assert!(r.headers.get("set-cookie").is_none());

    // A token minted for another login.
    let mut who = NextLogin::new("ana-sub", "ana@example.com");
    who.wrong_nonce = true;
    let r = login(&app, &fake, who, None).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.body);
    assert_eq!(r.body["code"], "login_failed");

    // A state is good for one callback only.
    let r = login(&app, &fake, NextLogin::new("ana-sub", "ana@example.com"), None).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    let r2 = get(&app, "/auth/callback?code=code-0&state=made-up").await;
    assert_eq!(r2.status, StatusCode::BAD_REQUEST);

    // The provider's own refusal.
    let r = get(&app, "/auth/callback?error=access_denied&error_description=no").await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);

    // Unknown provider; open redirects are not followed.
    let r = get(&app, "/auth/login?provider=nope").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = login(
        &app,
        &fake,
        NextLogin::new("ana-sub", "ana@example.com"),
        Some("https://evil.example/"),
    )
    .await;
    assert_eq!(r.headers["location"], "/admin/");
    // Browsers drop the tab, which would leave `//evil.example`.
    for to in ["//evil.example", "/%09/evil.example", "/%5Cevil.example"] {
        let r = login(&app, &fake, NextLogin::new("ana-sub", "ana@example.com"), Some(to)).await;
        assert_eq!(r.headers["location"], "/admin/", "{to}");
    }
}

/// People who cancel at the provider, or whose sign-in fails, come back to the sign-in page.
#[tokio::test]
async fn a_person_whose_sign_in_fails_can_try_again() {
    let fake = fake_provider().await;
    let (_cms, app, _dir) = cms(&fake).await;
    let browser = async |path: &str, cookie: &str| {
        let req = Request::get(path)
            .header("accept", "text/html,application/xhtml+xml,*/*;q=0.8")
            .header("cookie", cookie)
            .body(Body::empty())
            .unwrap();
        let r = app.clone().oneshot(req).await.unwrap();
        assert_eq!(r.status(), StatusCode::SEE_OTHER, "{path}");
        r.headers()["location"].to_str().unwrap().to_owned()
    };
    let who = || NextLogin::new("ana-sub", "ana@example.com");

    let (path, cookie) = start_login(&app, &fake, who(), Some("/admin/c/pages")).await;
    let state = path.split("state=").nth(1).unwrap().split('&').next().unwrap();
    let refused = format!("/auth/callback?error=access_denied&state={state}");
    let back = "/admin/login?problem=cancelled&next=";
    assert_eq!(browser(&refused, &cookie).await, format!("{back}%2Fadmin%2Fc%2Fpages"));
    // That login is over, and another browser's is left alone.
    assert_eq!(browser(&refused, &cookie).await, format!("{back}%2Fadmin%2F"));

    let failed = "/admin/login?problem=failed&next=%2Fadmin%2F";
    let mut wrong = who();
    wrong.wrong_nonce = true;
    let (path, cookie) = start_login(&app, &fake, wrong, None).await;
    assert_eq!(browser(&path, &cookie).await, failed);
    assert_eq!(browser("/auth/callback?error=server_error", "a=b").await, failed);
    assert_eq!(
        browser("/auth/login?provider=nope&return_to=//evil.example", "a=b").await,
        failed
    );
}

/// Otherwise a callback link would sign someone else in to the sender's account.
#[tokio::test]
async fn a_login_ends_in_the_browser_that_started_it() {
    let fake = fake_provider().await;
    let (_cms, app, _dir) = cms(&fake).await;
    let who = || NextLogin::new("mallory", "mallory@example.com");
    let (path, cookie) = start_login(&app, &fake, who(), None).await;
    let r = get(&app, &path).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
    assert!(r.headers.get("set-cookie").is_none());
    // The cookie of another login does not help.
    let (_, other) = start_login(&app, &fake, who(), None).await;
    let r = as_cookie(&app, Method::GET, &path, None, &other).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    // The right browser can still finish, and its login cookie is removed.
    let r = as_cookie(&app, Method::GET, &path, None, &cookie).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let set: Vec<_> = r.headers.get_all("set-cookie").iter().collect();
    assert_eq!(set.len(), 2);
    assert!(set[1].to_str().unwrap().contains("Max-Age=0"));
}

#[tokio::test]
async fn a_role_from_the_claim_ends_with_it() {
    let fake = fake_provider().await;
    let (_cms, app, _dir) = cms(&fake).await;
    let bo = |groups: &[&str]| {
        let mut l = NextLogin::new("bo-sub", "bo@example.com");
        l.groups = groups.iter().map(|g| g.to_string()).collect();
        l
    };
    let role = async |c: &str| {
        let me = as_cookie(&app, Method::GET, "/admin/api/me", None, c).await;
        me.body["role"].clone()
    };
    let first = session_cookie(&login(&app, &fake, bo(&["writers"]), None).await);
    assert_eq!(role(&first).await, "author");
    let second = session_cookie(&login(&app, &fake, bo(&[]), None).await);
    assert_eq!(role(&second).await, Value::Null);
    assert_eq!(role(&first).await, Value::Null, "older sessions too");

    // A role an admin gave does not depend on the claim.
    let ana = session_cookie(&login(&app, &fake, NextLogin::new("ana-sub", "ana@example.com"), None).await);
    let id = me_id(&app, &first).await;
    let r = as_cookie(
        &app,
        Method::PATCH,
        &format!("/admin/api/users/{id}"),
        Some(json!({ "role": "editor" })),
        &ana,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let third = session_cookie(&login(&app, &fake, bo(&[]), None).await);
    assert_eq!(role(&third).await, "editor");
}

#[tokio::test]
async fn replayed_callback_is_refused() {
    let fake = fake_provider().await;
    let (_cms, app, _dir) = cms(&fake).await;
    *fake.next.lock().unwrap() = NextLogin::new("ana-sub", "ana@example.com");
    let r = get(&app, "/auth/login").await; // the only provider is the default
    let authorize = r.headers["location"].to_str().unwrap().to_owned();
    let set = r.headers["set-cookie"].to_str().unwrap();
    let cookie = set.split(';').next().unwrap();
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let res = http.get(&authorize).send().await.unwrap();
    let callback = res.headers()["location"]
        .to_str()
        .unwrap()
        .strip_prefix("http://cms.test")
        .unwrap()
        .to_owned();
    let first = as_cookie(&app, Method::GET, &callback, None, cookie).await;
    assert_eq!(first.status, StatusCode::SEE_OTHER);
    let again = as_cookie(&app, Method::GET, &callback, None, cookie).await;
    assert_eq!(again.status, StatusCode::BAD_REQUEST);
    assert!(again.body["message"].as_str().unwrap().contains("already used"));
}

/// The provider signs with another key from now on: the first login after that works, too.
#[tokio::test]
async fn a_login_after_the_provider_changed_its_key() {
    let fake = fake_provider().await;
    let (_cms, app, _dir) = cms(&fake).await;
    let ana = || NextLogin::new("ana", "ana@example.com");
    assert_eq!(login(&app, &fake, ana(), None).await.status, StatusCode::SEE_OTHER);
    *fake.key.lock().unwrap() = signing_key("k2");
    let r = login(&app, &fake, ana(), None).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
}
