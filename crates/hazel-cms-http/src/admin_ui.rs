//! The admin UI: the sinter build in `admin-dist/`, embedded in the binary and served under
//! `{base_path}/admin/`.
//!
//! The build writes every URL with the placeholder [`PLACEHOLDER`] in front (`/__hazel__/admin/…`,
//! `/__hazel__/admin/api/…`), since the base path is only known at run time. [`AdminUi::new`]
//! replaces it once, in every text file, so one build serves any mount point. The build's
//! `_redirects` lists the pages' URL patterns (`/admin/c/:collection` → `collection.html`); they are
//! followed here as a host would.
//!
//! The pages exist once per language, in a folder each (`en/`, `de/`): whoever asks gets them in the
//! language their browser is set to, at the same address. English is for everyone who reads neither.

use std::collections::HashMap;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use include_dir::{Dir, include_dir};
use sha2::{Digest, Sha256};

static DIST: Dir<'_> = include_dir!("$CARGO_MANIFEST_DIR/admin-dist");

/// What the build writes where the base path goes.
pub const PLACEHOLDER: &str = "/__hazel__";

/// What the admin's pages may load. Scripts come from the build alone (its speculation rules are
/// inline); a Markdown preview may show images and video from anywhere.
const CSP: &str = "default-src 'self'; script-src 'self' 'inline-speculation-rules'; \
    style-src 'self' 'unsafe-inline'; img-src * data: blob:; media-src * data: blob:; object-src 'none'; \
    base-uri 'none'; form-action 'self'; frame-ancestors 'none'";

/// The languages there are pages in; the first is for a browser that asks for none of them.
const LANGUAGES: [&str; 2] = ["en", "de"];

/// The language to answer in: the one of [`LANGUAGES`] the browser likes best (`Accept-Language`).
fn language(headers: &HeaderMap) -> &'static str {
    let mut asked: Vec<(f32, &str)> = headers
        .get_all(header::ACCEPT_LANGUAGE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .filter_map(|one| {
            let (tag, rest) = one.split_once(';').unwrap_or((one, ""));
            let weight = rest
                .trim()
                .strip_prefix("q=")
                .map_or(1.0, |q| q.trim().parse().unwrap_or(0.0));
            (weight > 0.0).then_some((weight, tag.trim()))
        })
        .collect();
    // Those with the same weight stay in their order.
    asked.sort_by(|a, b| b.0.total_cmp(&a.0));
    asked
        .into_iter()
        .find_map(|(_, tag)| {
            let main = tag.split('-').next().unwrap_or(tag);
            LANGUAGES.into_iter().find(|l| main.eq_ignore_ascii_case(l))
        })
        .unwrap_or(LANGUAGES[0])
}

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
        DIST.get_file("en/index.html").is_some()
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

    /// A page in a language, or another file, which is the same for all.
    fn file(&self, name: &str, language: &str) -> Option<&str> {
        let key = if name.ends_with(".html") {
            format!("{language}/{name}")
        } else {
            name.to_owned()
        };
        self.files.get_key_value(key.as_str()).map(|(k, _)| k.as_str())
    }

    /// The file a request path (relative to the base path, e.g. `/admin/c/pages`) is served from.
    fn resolve(&self, path: &str, language: &str) -> Option<&str> {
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
            if let Some(file) = self.file(&c, language) {
                return Some(file);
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
            .and_then(|r| self.file(&r.file, language))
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
        let Some(file) = self.resolve(path, language(headers)) else {
            return (
                StatusCode::NOT_FOUND,
                [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
                "Not found",
            )
                .into_response();
        };
        let asset = &self.files[file];
        let page = asset.mime.starts_with("text/html");
        // A cache keeps a page for each language it was asked in.
        let vary = HeaderValue::from_static("accept-language");
        if headers.get(header::IF_NONE_MATCH) == Some(&asset.etag) {
            let mut res = (StatusCode::NOT_MODIFIED, [(header::ETAG, asset.etag.clone())]).into_response();
            if page {
                res.headers_mut().insert(header::VARY, vary);
            }
            return res;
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
        if page {
            h.insert(header::VARY, vary);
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
    fn the_language_a_browser_likes_best() {
        for (asked, answered) in [
            ("de-DE,de;q=0.9,en;q=0.8", "de"),
            ("en-GB,en;q=0.9,de;q=0.8", "en"),
            ("fr-FR,fr;q=0.9,de;q=0.5,en;q=0.3", "de"),
            ("en;q=0.2, DE;q=0.7", "de"),
            ("de;q=0, fr", "en"),
            ("fr,*;q=0.1", "en"),
            ("", "en"),
        ] {
            let mut headers = HeaderMap::new();
            headers.insert(header::ACCEPT_LANGUAGE, HeaderValue::from_static(asked));
            assert_eq!(language(&headers), answered, "{asked}");
        }
        assert_eq!(language(&HeaderMap::new()), "en");
    }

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
