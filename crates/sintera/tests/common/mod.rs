#![allow(dead_code)]

use std::path::PathBuf;

use axum::Router;
use axum::body::Body;
use http::{HeaderMap, Method, Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::Value;
use tower::ServiceExt;

/// A host identity for tests: `x-test-user` names the principal (default `tester`), and
/// `x-test-role` gives its role (default `admin`; `table` leaves it to the CMS's role table).
pub struct TestIdentity;

#[async_trait::async_trait]
impl sintera::Identity for TestIdentity {
    async fn principal(&self, parts: &http::request::Parts) -> Option<sintera::Principal> {
        let h = |k: &str| parts.headers.get(k).and_then(|v| v.to_str().ok());
        if h("x-test-anonymous").is_some() {
            return None;
        }
        let mut p = sintera::Principal::new(h("x-test-user").unwrap_or("tester"));
        p.roles = match h("x-test-role").unwrap_or("admin") {
            "table" => None,
            r => Some(vec![r.parse().expect("a role")]),
        };
        Some(p)
    }
}

pub fn models_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../models")
}

pub struct Res {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Value,
}

/// Sends one request through the router, with the CSRF header.
pub async fn send(app: &Router, method: Method, uri: &str, body: Option<Value>, headers: &[(&str, &str)]) -> Res {
    let mut req = Request::builder().method(method).uri(uri).header("x-cms-request", "1");
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let req = match body {
        Some(b) => req
            .header("content-type", "application/json")
            .body(Body::from(b.to_string())),
        None => req.body(Body::empty()),
    }
    .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    if headers
        .get("content-type")
        .is_some_and(|v| v.as_bytes().starts_with(b"text/event-stream"))
    {
        // An event stream does not end; the status and headers are enough here.
        return Res {
            status,
            headers,
            body: Value::Null,
        };
    }
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    Res { status, headers, body }
}

pub async fn get(app: &Router, uri: &str) -> Res {
    send(app, Method::GET, uri, None, &[]).await
}

pub async fn post(app: &Router, uri: &str, body: Value) -> Res {
    send(app, Method::POST, uri, Some(body), &[]).await
}
