//! The admin UI: the sinter build in `admin-dist/`, embedded in the binary and served under
//! `{base_path}/admin/`.
//!
//! The build writes every URL with the placeholder [`PLACEHOLDER`] in front (`/__sintera__/admin/…`,
//! `/__sintera__/admin/api/…`), since the base path is only known at run time. [`AdminUi::new`]
//! replaces it once, in every text file, so one build serves any mount point. The build's
//! `_redirects` lists the pages' URL patterns (`/admin/c/:collection` → `collection.html`); they are
//! followed here as a host would.

use std::collections::HashMap;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use include_dir::{Dir, include_dir};
use sha2::{Digest, Sha256};

static DIST: Dir<'_> = include_dir!("$CARGO_MANIFEST_DIR/admin-dist");

/// What the build writes where the base path goes.
pub const PLACEHOLDER: &str = "/__sintera__";

/// What the admin's pages may load. Scripts come from the build alone (its speculation rules are
/// inline); a Markdown preview may show images and video from anywhere.
const CSP: &str = "default-src 'self'; script-src 'self' 'inline-speculation-rules'; \
    style-src 'self' 'unsafe-inline'; img-src * data: blob:; media-src * data: blob:; object-src 'none'; \
    base-uri 'none'; form-action 'self'; frame-ancestors 'none'";

struct Asset {
    body: bytes::Bytes,
    mime: &'static str,
    etag: HeaderValue,
    /// Content-hashed files under `assets/`: cached for good.
    immutable: bool,
}

/// One `_redirects` rule, relative to the base path: `/admin/c/:collection` → `collection.html`.
struct Rule {
    segments: Vec<String>,
    file: String,
}

/// The admin's files, with the base path filled in.
pub struct AdminUi {
    files: HashMap<String, Asset>,
    rules: Vec<Rule>,
    base: String,
}

fn mime(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ico" => "image/x-icon",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn is_text(path: &str) -> bool {
    matches!(
        path.rsplit('.').next(),
        Some("html" | "js" | "mjs" | "css" | "json" | "svg" | "txt" | "map")
    ) || path.ends_with("_redirects")
}

fn collect<'a>(dir: &'a Dir<'a>, out: &mut Vec<&'a include_dir::File<'a>>) {
    out.extend(dir.files());
    for d in dir.dirs() {
        collect(d, out);
    }
}

impl AdminUi {
    /// Whether the binary has an admin build (an empty `admin-dist/` has only its README).
    pub fn available() -> bool {
        DIST.get_file("index.html").is_some()
    }

    /// The files with `PLACEHOLDER` replaced by `base` (`""` or `/cms`).
    pub fn new(base: &str) -> Self {
        let mut all = Vec::new();
        collect(&DIST, &mut all);
        let mut files = HashMap::new();
        let mut redirects = String::new();
        for f in all {
            let path = f.path().to_string_lossy().replace('\\', "/");
            let body: bytes::Bytes = if is_text(&path) {
                let text = String::from_utf8_lossy(f.contents()).replace(PLACEHOLDER, base);
                if path == "_redirects" {
                    redirects = text.clone();
                }
                text.into()
            } else {
                bytes::Bytes::from_static(f.contents())
            };
            let hash = Sha256::digest(&body);
            let etag = HeaderValue::from_str(&format!("\"{}\"", hex(&hash[..12]))).expect("hex is ASCII");
            let immutable = path.starts_with("assets/");
            files.insert(
                path.clone(),
                Asset {
                    body,
                    mime: mime(&path),
                    etag,
                    immutable,
                },
            );
        }
        let rules = parse_redirects(&redirects, base);
        Self {
            files,
            rules,
            base: base.to_owned(),
        }
    }

    /// The file a request path (relative to the base path, e.g. `/admin/c/pages`) is served from.
    fn resolve(&self, path: &str) -> Option<&str> {
        let rel = path.strip_prefix("/admin/")?;
        let candidates = [
            if rel.is_empty() {
                "index.html".to_owned()
            } else {
                rel.to_owned()
            },
            format!("{}.html", rel.trim_end_matches('/')),
            format!("{rel}index.html"),
        ];
        for c in candidates {
            if c.ends_with(".html") && c.starts_with("assets/") {
                continue;
            }
            if let Some((k, _)) = self.files.get_key_value(c.as_str()) {
                return Some(k);
            }
        }
        let segments: Vec<&str> = path.trim_end_matches('/').split('/').collect();
        self.rules
            .iter()
            .find(|r| {
                r.segments.len() == segments.len()
                    && r.segments.iter().zip(&segments).all(
                        |(p, s)| {
                            if p.starts_with(':') { !s.is_empty() } else { p == s }
                        },
                    )
            })
            .and_then(|r| self.files.get_key_value(r.file.as_str()).map(|(k, _)| k.as_str()))
    }

    pub fn serve(&self, uri: &Uri, headers: &HeaderMap) -> Response {
        let path = uri.path();
        if path == "/admin" {
            let to = format!("{}/admin/", self.base);
            return (StatusCode::PERMANENT_REDIRECT, [(header::LOCATION, to)]).into_response();
        }
        if path.starts_with("/admin/api/") {
            return crate::error::ApiError::not_found("no such endpoint").into_response();
        }
        let Some(file) = self.resolve(path) else {
            return (
                StatusCode::NOT_FOUND,
                [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
                "Not found",
            )
                .into_response();
        };
        let asset = &self.files[file];
        if headers.get(header::IF_NONE_MATCH) == Some(&asset.etag) {
            return (StatusCode::NOT_MODIFIED, [(header::ETAG, asset.etag.clone())]).into_response();
        }
        let mut res = Response::new(Body::from(asset.body.clone()));
        let h = res.headers_mut();
        h.insert(header::CONTENT_TYPE, HeaderValue::from_static(asset.mime));
        h.insert(header::ETAG, asset.etag.clone());
        h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
        if asset.immutable {
            h.insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static("public, max-age=31536000, immutable"),
            );
        } else {
            h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
        }
        if asset.mime.starts_with("text/html") {
            h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(CSP));
            h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
            h.insert(header::REFERRER_POLICY, HeaderValue::from_static("same-origin"));
        }
        res
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The 200 rewrites of `_redirects`, made relative to the base path: `/cms/admin/c/:collection
/// /cms/admin/collection 200` → `/admin/c/:collection` served from `collection.html`.
fn parse_redirects(text: &str, base: &str) -> Vec<Rule> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| {
            let parts: Vec<&str> = l.split_whitespace().collect();
            let [from, to, "200"] = parts.as_slice() else {
                return None;
            };
            let from = from.strip_prefix(base)?;
            let to = to.strip_prefix(base)?.strip_prefix("/admin/")?;
            Some(Rule {
                segments: from.trim_end_matches('/').split('/').map(str::to_owned).collect(),
                file: format!("{}.html", to.trim_end_matches('/')),
            })
        })
        .collect()
}

/// The routes of the admin UI, for the CMS router.
pub fn routes<S: Clone + Send + Sync + 'static>(base: &str) -> axum::Router<S> {
    let ui = Arc::new(AdminUi::new(base));
    let serve = move |uri: Uri, headers: HeaderMap| {
        let ui = ui.clone();
        async move { ui.serve(&uri, &headers) }
    };
    axum::Router::new()
        .route("/admin", axum::routing::get(serve.clone()))
        .route("/admin/", axum::routing::get(serve.clone()))
        // Other methods fall through to the API's 404, as they did before the UI was mounted.
        .route(
            "/admin/{*path}",
            axum::routing::get(serve).fallback(crate::error::fallback),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redirects_relative_to_the_base() {
        let rules = parse_redirects(
            "# comment\n/cms/admin/c/:collection  /cms/admin/collection  200\n/x.html /x/ 301\n",
            "/cms",
        );
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].segments, ["", "admin", "c", ":collection"]);
        assert_eq!(rules[0].file, "collection.html");
        let rules = parse_redirects("/admin/s/:name  /admin/singleton  200\n", "");
        assert_eq!(rules[0].file, "singleton.html");
    }
}
