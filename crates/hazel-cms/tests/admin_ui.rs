//! The embedded admin UI: served under the base path with the build's placeholder replaced, and
//! type-checked against a spec that must match what the server generates.
#![cfg(feature = "admin-ui")]

mod common;

use axum::Router;
use axum::body::Body;
use common::*;
use http::{HeaderMap, Method, Request, StatusCode, header};
use http_body_util::BodyExt;
use tower::ServiceExt;

async fn host(admin_ui: bool) -> (hazel_cms::Cms, Router, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let cms = hazel_cms::Cms::builder()
        .base_path("/cms")
        .models_dir(models_dir())
        .database(hazel_cms::Database::path(dir.path().join("cms.db")))
        .identity(TestIdentity)
        .admin_ui(admin_ui)
        .build()
        .await
        .unwrap();
    let app = Router::new().nest("/cms", cms.router());
    cms.verify_mount(&app).await.unwrap();
    (cms, app, dir)
}

async fn fetch(
    app: &Router,
    method: Method,
    uri: &str,
    headers: &[(header::HeaderName, &str)],
) -> (StatusCode, HeaderMap, String) {
    let mut req = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        req = req.header(k, *v);
    }
    let res = app.clone().oneshot(req.body(Body::empty()).unwrap()).await.unwrap();
    let (status, headers) = (res.status(), res.headers().clone());
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (status, headers, String::from_utf8_lossy(&bytes).into_owned())
}

#[tokio::test]
async fn served_under_the_base_path() {
    let (_cms, app, _dir) = host(true).await;

    let (status, headers, _) = fetch(&app, Method::GET, "/cms/admin", &[]).await;
    assert_eq!(status, StatusCode::PERMANENT_REDIRECT);
    assert_eq!(headers[header::LOCATION], "/cms/admin/");

    let (status, headers, html) = fetch(&app, Method::GET, "/cms/admin/", &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert!(headers[header::CONTENT_TYPE].to_str().unwrap().starts_with("text/html"));
    assert_eq!(headers[header::X_FRAME_OPTIONS], "DENY");
    let csp = headers[header::CONTENT_SECURITY_POLICY].to_str().unwrap();
    assert!(csp.contains("script-src 'self' 'inline-speculation-rules';"), "{csp}");
    // The one kind of inline script the policy allows is all the build has.
    for tag in html.split("<script").skip(1).filter_map(|s| s.split('>').next()) {
        assert!(
            tag.contains(" src=") || tag.contains("speculationrules") || tag.contains("application/json"),
            "{tag}"
        );
    }
    assert_eq!(headers[header::CACHE_CONTROL], "no-cache");
    assert!(!html.contains("__hazel__"), "the placeholder is replaced");
    assert!(html.contains("/cms/admin/assets/"), "assets are under the base path");

    // Revalidation.
    let etag = headers[header::ETAG].to_str().unwrap().to_owned();
    let (status, ..) = fetch(&app, Method::GET, "/cms/admin/", &[(header::IF_NONE_MATCH, &etag)]).await;
    assert_eq!(status, StatusCode::NOT_MODIFIED);

    // A script, with the placeholder replaced too, cached for good.
    let src = html
        .split("src=\"")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap()
        .to_owned();
    let (status, headers, js) = fetch(&app, Method::GET, &src, &[]).await;
    assert_eq!(status, StatusCode::OK, "{src}");
    assert!(headers[header::CACHE_CONTROL].to_str().unwrap().contains("immutable"));
    assert!(!js.contains("__hazel__"));

    // Pages with parameters, from the build's rewrites.
    for (path, title) in [
        ("/cms/admin/c/pages", "collection"),
        ("/cms/admin/trash/pages", "trash"),
        ("/cms/admin/c/pages/01ABC", "entry"),
        ("/cms/admin/s/settings", "singleton"),
        ("/cms/admin/login", "login"),
    ] {
        let (status, _, html) = fetch(&app, Method::GET, path, &[]).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        assert!(html.contains("<html"), "{path} ({title})");
    }

    let (status, ..) = fetch(&app, Method::GET, "/cms/admin/nope/at/all", &[]).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // The API keeps its JSON errors under the UI's catch-all.
    let r = send(&app, Method::GET, "/cms/admin/api/nope", None, &[]).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert_eq!(r.body["code"], "not_found");
    let r = send(&app, Method::POST, "/cms/admin/api/nope", None, &[]).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert_eq!(r.body["code"], "not_found");
}

#[tokio::test]
async fn in_the_language_of_the_browser() {
    let (_cms, app, _dir) = host(true).await;
    for path in ["/cms/admin/", "/cms/admin/login", "/cms/admin/c/pages/01ABC"] {
        let mut tags = Vec::new();
        for (asked, lang) in [
            ("de-DE,de;q=0.9,en;q=0.8", "de"),
            ("en-US,en;q=0.9", "en"),
            ("fr", "en"),
        ] {
            let ask = [(header::ACCEPT_LANGUAGE, asked)];
            let (status, headers, html) = fetch(&app, Method::GET, path, &ask).await;
            assert_eq!(status, StatusCode::OK, "{path}");
            assert!(
                html.contains(&format!("<html lang=\"{lang}\"")),
                "{path} for {asked}: {}",
                &html[..200]
            );
            let vary: Vec<_> = headers
                .get_all(header::VARY)
                .iter()
                .map(|v| v.to_str().unwrap())
                .collect();
            assert!(vary.iter().any(|v| v.contains("accept-language")), "{vary:?}");
            let etag = headers[header::ETAG].to_str().unwrap().to_owned();
            // Whoever switches their browser's language doesn't keep the page they have.
            let again = [(header::ACCEPT_LANGUAGE, asked), (header::IF_NONE_MATCH, etag.as_str())];
            let (status, headers, _) = fetch(&app, Method::GET, path, &again).await;
            assert_eq!(status, StatusCode::NOT_MODIFIED);
            assert!(headers.contains_key(header::VARY));
            tags.push(etag);
        }
        assert_ne!(tags[0], tags[1], "{path}");
        assert_eq!(tags[1], tags[2], "{path}");
    }
    // The folders of the build have no addresses of their own.
    let (status, ..) = fetch(&app, Method::GET, "/cms/admin/de/login", &[]).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn turned_off() {
    let (_cms, app, _dir) = host(false).await;
    let (status, ..) = fetch(&app, Method::GET, "/cms/admin/", &[]).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let r = get(&app, "/cms/admin/api/models").await;
    assert_eq!(r.status, StatusCode::OK, "the API stays");
}

/// `admin/specs/admin.json` is what the admin's templates are checked against. Regenerate it with
/// `HAZEL_CMS__BASE_PATH=/__hazel__ hazel-cms openapi --admin-ui > admin/specs/admin.json`.
#[test]
fn admin_spec_is_current() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../admin/specs/admin.json");
    let committed: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let config = hazel_cms::Config {
        base_path: "/__hazel__".into(),
        ..Default::default()
    };
    let generated = hazel_cms::openapi::admin_ui(&config);
    assert!(
        committed == generated,
        "admin/specs/admin.json is out of date; regenerate it with \
         `HAZEL_CMS__BASE_PATH=/__hazel__ cargo run -p hazel-cms-server -- openapi --admin-ui > admin/specs/admin.json`"
    );
}

/// `examples/site/specs/public.json` is what the example site's pages are checked against: the
/// public spec of the repository's models. Regenerate it with
/// `cargo run -p hazel-cms-server -- openapi --public > examples/site/specs/public.json`.
#[test]
fn example_site_spec_is_current() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let committed: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(root.join("examples/site/specs/public.json")).unwrap()).unwrap();
    let models = hazel_cms::Models::load_dir(&root.join("models")).unwrap();
    let generated = hazel_cms::openapi::public(&models, &hazel_cms::Config::default());
    assert!(
        committed == generated,
        "examples/site/specs/public.json is out of date; regenerate it with \
         `cargo run -p hazel-cms-server -- openapi --public > examples/site/specs/public.json`"
    );
}

/// `examples/starter/specs/hazel.json` is the public spec of a CMS that has only the starter's content type, at the
/// address of its dev server. `npm run setup` there writes it from a running CMS; while the starter's image is older than
/// this source, set `HAZEL_WRITE_SPECS=1` for this test to write it instead.
#[test]
fn starter_spec_is_current() {
    let starter = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/starter");
    let read = |file: &str| -> serde_json::Value {
        serde_json::from_str(&std::fs::read_to_string(starter.join(file)).unwrap()).unwrap()
    };
    let posts = hazel_cms::Model::from_definition("posts", read("content/posts-type.json")).unwrap();
    let config = hazel_cms::Config {
        public_url: Some("http://localhost:5173".into()),
        ..Default::default()
    };
    let generated = hazel_cms::openapi::public(&hazel_cms::Models::new(vec![posts]).unwrap(), &config);
    if std::env::var_os("HAZEL_WRITE_SPECS").is_some() {
        let text = serde_json::to_string_pretty(&generated).unwrap() + "\n";
        std::fs::write(starter.join("specs/hazel.json"), text).unwrap();
    }
    assert!(
        read("specs/hazel.json") == generated,
        "examples/starter/specs/hazel.json is out of date; regenerate it with \
         `HAZEL_WRITE_SPECS=1 cargo test -p hazel-cms --test admin_ui starter_spec`"
    );
}
