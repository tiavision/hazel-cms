//! Where the admin's Sign out button goes: `/admin/api/me` names a host's `logout_url` for its
//! own people, and nothing for API keys or a host without one. The same for its link back.

mod common;

use common::*;
use http::{Method, StatusCode};

/// The test identity, with a page of its own to sign out at.
struct WithSignOut;

#[async_trait::async_trait]
impl hazel_cms::Identity for WithSignOut {
    async fn principal(&self, parts: &http::request::Parts) -> Option<hazel_cms::Principal> {
        TestIdentity.principal(parts).await
    }

    fn logout_url(&self) -> Option<String> {
        Some("/account/sign-out".into())
    }

    fn back_link(&self, role: Option<hazel_cms::Role>) -> Option<hazel_cms::BackLink> {
        role.map(|_| hazel_cms::BackLink {
            label: "Back to the shop".into(),
            url: "/shop".into(),
        })
    }
}

async fn app(identity: impl hazel_cms::Identity) -> (axum::Router, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let cms = hazel_cms::Cms::builder()
        .models_dir(models_dir())
        .database(hazel_cms::Database::path(dir.path().join("cms.db")))
        .identity(identity)
        .build()
        .await
        .unwrap();
    (cms.router(), dir)
}

#[tokio::test]
async fn a_hosts_people_sign_out_where_the_host_says() {
    let (app, _dir) = app(WithSignOut).await;
    let me = send(&app, Method::GET, "/admin/api/me", None, &[]).await;
    assert_eq!(me.status, StatusCode::OK);
    assert_eq!(me.body["via"], "host");
    assert_eq!(me.body["sign_out_url"], "/account/sign-out");
    assert_eq!(
        me.body["back_link"],
        serde_json::json!({ "label": "Back to the shop", "url": "/shop" })
    );

    // Someone the CMS's role table decides about, still without a role, can sign out too.
    let me = send(&app, Method::GET, "/admin/api/me", None, &[("x-test-role", "table")]).await;
    assert_eq!(me.body["role"], serde_json::Value::Null);
    assert_eq!(me.body["sign_out_url"], "/account/sign-out");
    // The host is told the role, and has no link for someone without one.
    assert_eq!(me.body["back_link"], serde_json::Value::Null);
}

#[tokio::test]
async fn no_sign_out_without_a_logout_url() {
    let (app, _dir) = app(TestIdentity).await;
    let me = send(&app, Method::GET, "/admin/api/me", None, &[]).await;
    assert_eq!(me.status, StatusCode::OK);
    assert!(me.body["sign_out_url"].is_null(), "{}", me.body);
    assert!(me.body["back_link"].is_null(), "{}", me.body);
}
