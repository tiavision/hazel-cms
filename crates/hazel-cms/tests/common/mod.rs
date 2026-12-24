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
impl hazel_cms::Identity for TestIdentity {
    async fn principal(&self, parts: &http::request::Parts) -> Option<hazel_cms::Principal> {
        let h = |k: &str| parts.headers.get(k).and_then(|v| v.to_str().ok());
        if h("x-test-anonymous").is_some() {
            return None;
        }
        let mut p = hazel_cms::Principal::new(h("x-test-user").unwrap_or("tester"));
        p.roles = match h("x-test-role").unwrap_or("admin") {
            "table" => None,
            r => Some(vec![r.parse().expect("a role")]),
        };
        Some(p)
    }

    /// `ann@example.org` is `ann`.
    async fn find_person(&self, email: &str) -> Option<hazel_cms::Principal> {
        let email = email.to_lowercase();
        let mut p = hazel_cms::Principal::new(email.strip_suffix("@example.org")?);
        p.name = Some(format!("{} the Tester", p.id));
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

/// Gives `user` a role limited to `collections` in the CMS's own role table, and returns the headers
/// that make a request as them.
pub async fn limited<'a>(app: &Router, user: &'a str, role: &str, collections: &[&str]) -> [(&'a str, &'a str); 2] {
    let who = [("x-test-user", user), ("x-test-role", "table")];
    send(app, Method::GET, "/admin/api/me", None, &who).await;
    let users = get(app, "/admin/api/users").await.body;
    let id = users["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["subject"] == user)
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let r = send(
        app,
        Method::PATCH,
        &format!("/admin/api/users/{id}"),
        Some(serde_json::json!({ "role": role, "collections": collections })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    who
}

pub async fn post(app: &Router, uri: &str, body: Value) -> Res {
    send(app, Method::POST, uri, Some(body), &[]).await
}

/// A multipart upload of one file (and optional alt text) to the media library.
pub async fn upload(
    app: &Router,
    filename: &str,
    content_type: &str,
    bytes: &[u8],
    alt: Option<&str>,
    headers: &[(&str, &str)],
) -> Res {
    upload_form(app, "/admin/api/media", filename, content_type, bytes, alt, headers).await
}

/// An image upload to `uri` (`/admin/api/media?space=…`).
pub async fn upload_to(app: &Router, uri: &str, filename: &str, bytes: &[u8], headers: &[(&str, &str)]) -> Res {
    upload_form(app, uri, filename, "image/png", bytes, None, headers).await
}

async fn upload_form(
    app: &Router,
    uri: &str,
    filename: &str,
    content_type: &str,
    bytes: &[u8],
    alt: Option<&str>,
    headers: &[(&str, &str)],
) -> Res {
    let boundary = "----hazel-cms-test-boundary";
    let mut body = Vec::new();
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\nContent-Type: {content_type}\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(bytes);
    body.extend_from_slice(b"\r\n");
    if let Some(alt) = alt {
        body.extend_from_slice(
            format!("--{boundary}\r\nContent-Disposition: form-data; name=\"alt\"\r\n\r\n{alt}\r\n").as_bytes(),
        );
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    let mut req = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header("x-cms-request", "1")
        .header("content-type", format!("multipart/form-data; boundary={boundary}"));
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let res = app.clone().oneshot(req.body(Body::from(body)).unwrap()).await.unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    Res {
        status,
        headers,
        body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    }
}

/// A 1×1 PNG, then `extra` bytes of padding in a trailing chunk-less tail (still sniffed as PNG).
pub fn png(width: u32, height: u32, extra: usize) -> Vec<u8> {
    let mut b = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
    b.extend_from_slice(&width.to_be_bytes());
    b.extend_from_slice(&height.to_be_bytes());
    b.extend_from_slice(b"\x08\x06\0\0\0");
    b.extend(std::iter::repeat_n(0u8, extra));
    b
}

/// The raw bytes of a GET, with status and headers.
pub async fn get_raw(app: &Router, uri: &str, headers: &[(&str, &str)]) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut req = Request::builder().uri(uri);
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let res = app.clone().oneshot(req.body(Body::empty()).unwrap()).await.unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let bytes = res.into_body().collect().await.unwrap().to_bytes().to_vec();
    (status, headers, bytes)
}
