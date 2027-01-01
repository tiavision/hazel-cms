//! `GET /img`: resized images of the CMS's own media, in the shape sinter's `images.remote`
//! expects (`/img?url={url}&w={w}&q={q}`, and `&h={h}&fit=cover` for a crop), so a sinter site
//! gets `srcset`s of CMS images with
//!
//! ```js
//! sinter({ images: { remote: {
//!   url: 'https://cms.example.com/img?url={url}&w={w}&q={q}',
//!   cover: 'https://cms.example.com/img?url={url}&w={w}&h={h}&fit=cover&q={q}',
//!   origins: ['https://cms.example.com'],
//! } } })
//! ```
//!
//! Only media of this CMS are resized: `url` must name one of its `/media/<id>/…` files (any
//! host, since only the id is used), so this is no open proxy. Who may read the file may read its
//! variants. Widths round up to the steps of [`hazel_cms_images::WIDTHS`] and never exceed the
//! original, and the encoder settings are sinter's (see `hazel-cms-images`), so `q` is accepted for
//! the template's sake but not used. `quality=high` is for photos shown for their own sake. Each variant is encoded once and kept in the blob store
//! beside the original.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use bytes::Bytes;
use hazel_cms_images::{Format, Info, Kind, Quality};
use hazel_cms_store::{BlobStore, Media, MediaImageInfo};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::sync::{Mutex, Semaphore};

use crate::auth::Access;
use crate::error::ApiError;
use crate::state::AppState;

/// Variants kept per original. Past this one (a site asking for many crop ratios, or someone
/// trying), variants are still made but not stored.
pub const MAX_STORED_VARIANTS: u64 = 100;

/// Encodes at a time. An AVIF encode already uses every core.
static ENCODES: Semaphore = Semaphore::const_new(2);

/// Requests that wait for an encode, or run one. More than this get a 503.
static WAITING: Semaphore = Semaphore::const_new(256);

/// Image analyses at a time (uploads, and old files on their first `/img`). Each holds a decoded
/// image in memory.
static ANALYSES: Semaphore = Semaphore::const_new(2);

/// One encode per variant at a time: a page's first visitors wait for the same encode.
static IN_FLIGHT: LazyLock<std::sync::Mutex<HashMap<String, Arc<Mutex<()>>>>> = LazyLock::new(Default::default);

/// A place in [`IN_FLIGHT`], given up when the last request for the variant ends or goes away.
struct Flight {
    key: String,
    lock: Arc<Mutex<()>>,
}

impl Flight {
    fn join(key: &str) -> Self {
        let mut map = IN_FLIGHT.lock().expect("not poisoned");
        Self {
            key: key.to_owned(),
            lock: map.entry(key.to_owned()).or_default().clone(),
        }
    }
}

impl Drop for Flight {
    fn drop(&mut self) {
        let mut map = IN_FLIGHT.lock().expect("not poisoned");
        if Arc::strong_count(&self.lock) == 2 {
            map.remove(&self.key);
        }
    }
}

fn busy() -> Response {
    let e = ApiError::unavailable("busy", "too many images are being resized; try again shortly");
    let mut res = e.into_response();
    res.headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from_static("10"));
    res
}

#[derive(Debug, Deserialize)]
pub struct ImgQuery {
    url: Option<String>,
    w: Option<String>,
    h: Option<String>,
    fit: Option<String>,
    quality: Option<String>,
    q: Option<String>,
}

/// 422 for a file that is not an image this server can resize.
fn unprocessable(message: &str) -> ApiError {
    ApiError {
        status: StatusCode::UNPROCESSABLE_ENTITY,
        body: serde_json::json!({ "code": "not_resizable", "message": message }),
    }
}

fn number(name: &str, v: &str, max: u32) -> Result<u32, ApiError> {
    v.parse::<u32>()
        .ok()
        .filter(|n| (1..=max).contains(n))
        .ok_or_else(|| ApiError::bad_request(format!("`{name}` is a whole number from 1 to {max}")))
}

/// The media id in a URL of this CMS's media: `[scheme://host]<base_path>/media/<id>[/<file>]`.
fn media_id<'a>(url: &'a str, base_path: &str) -> Option<&'a str> {
    let path = match url.split_once("://") {
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https") => {
            &rest[rest.find('/')?..]
        }
        Some(_) => return None,
        None => url,
    };
    let path = path.split(['?', '#']).next()?;
    let rest = path.strip_prefix(base_path)?.strip_prefix("/media/")?;
    let id = rest.split('/').next()?;
    let ok =
        !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    ok.then_some(id)
}

/// Whether the `Accept` header names a type (sinter's `<source>` types are what browsers list).
fn accepts(headers: &HeaderMap, mime: &str) -> bool {
    headers
        .get_all(header::ACCEPT)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .any(|t| {
            let mut parts = t.split(';');
            let ty = parts.next().unwrap_or("").trim();
            let refused = parts.any(|p| {
                p.trim()
                    .strip_prefix("q=")
                    .and_then(|q| q.trim().parse::<f32>().ok())
                    .is_some_and(|q| q == 0.0)
            });
            ty.eq_ignore_ascii_case(mime) && !refused
        })
}

fn info_of(m: &Media) -> Option<Info> {
    Some(Info {
        width: u32::try_from(m.width?).ok()?,
        height: u32::try_from(m.height?).ok()?,
        alpha: m.alpha?,
        kind: Kind::parse(m.kind.as_deref()?)?,
        color: m.color.clone(),
    })
}

/// Analyses an image's bytes (on a blocking thread). `None` when they are not an image this
/// server reads.
pub(crate) async fn analyze(bytes: Bytes) -> Option<MediaImageInfo> {
    let permit = ANALYSES.acquire().await.expect("never closed");
    // The permit goes along: the work goes on when the request is cancelled.
    let info = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        hazel_cms_images::analyze(&bytes)
    })
    .await
    .ok()?
    .map_err(|e| tracing::debug!(error = %e, "image analysis failed"))
    .ok()?;
    Some(MediaImageInfo {
        width: i64::from(info.width),
        height: i64::from(info.height),
        kind: info.kind.as_str().to_owned(),
        color: info.color,
        alpha: info.alpha,
    })
}

/// The blob key of a variant: a SHA-256 of the original's hash and every setting that changes it.
pub fn variant_key(hash: &str, format: Format, width: u32, height: u32, kind: Kind, quality: Quality) -> String {
    // Only a photo's lossy formats have a choice.
    let high = quality == Quality::High && kind == Kind::Photo && matches!(format, Format::Avif | Format::Jpeg);
    let id = format!(
        "hazel-cms-img/{}/{hash}/{}/{}/{width}x{height}{}",
        hazel_cms_images::SETTINGS,
        kind.as_str(),
        format.as_str(),
        if high { "/high" } else { "" }
    );
    crate::auth::keys::hex(&Sha256::digest(id.as_bytes()))
}

/// Deletes the stored variants of a file's bytes (when the last record holding them is deleted).
pub(crate) async fn delete_variants(state: &AppState, hash: &str) {
    let keys = match state.store().take_media_variants(hash).await {
        Ok(k) => k,
        Err(e) => {
            tracing::warn!(error = %e, hash, "could not list a file's image variants");
            return;
        }
    };
    if let Some(blobs) = state.blobs() {
        for key in keys {
            if let Err(e) = blobs.delete(&key).await {
                tracing::warn!(error = %e, key, "could not delete an image variant");
            }
        }
    }
}

/// `GET /img?url=…&w=…[&h=…&fit=cover][&quality=high][&q=…]`
pub async fn image(
    State(state): State<AppState>,
    access: Result<Access, ApiError>,
    query: Result<Query<ImgQuery>, axum::extract::rejection::QueryRejection>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let Query(q) = query.map_err(|e| ApiError::bad_request(e.body_text()))?;
    let url = q
        .url
        .as_deref()
        .filter(|u| !u.is_empty())
        .ok_or_else(|| ApiError::bad_request("`url` names a media file of this CMS"))?;
    let w = number(
        "w",
        q.w.as_deref().ok_or_else(|| ApiError::bad_request("`w` is required"))?,
        10_000,
    )?;
    let cover = match (q.fit.as_deref(), q.h.as_deref()) {
        (None, None) => None,
        (Some("cover"), Some(h)) => Some(number("h", h, 10_000)?),
        (Some("cover"), None) => return Err(ApiError::bad_request("`fit=cover` needs `h`")),
        (None, Some(_)) => return Err(ApiError::bad_request("`h` is only used with `fit=cover`")),
        (Some(_), _) => return Err(ApiError::bad_request("`fit` is `cover` or left out")),
    };
    let quality = match q.quality.as_deref() {
        None => Quality::Standard,
        Some("high") => Quality::High,
        Some(_) => return Err(ApiError::bad_request("`quality` is `high` or left out")),
    };
    if let Some(qv) = q.q.as_deref() {
        number("q", qv, 100)?;
    }
    let not_found = || ApiError::not_found("no such image");
    let id = media_id(url, state.base_path())
        .ok_or_else(|| ApiError::bad_request("`url` is not a media file of this CMS (`/media/<id>/<file>`)"))?;
    let mut m = state.store().get_media(id).await?.ok_or_else(not_found)?;
    let public = crate::media::is_public(&state, &m).await?;
    if !public && !crate::media::may_fetch(&state, access, &m).await? {
        return Err(not_found());
    }
    if !m.mime_type.starts_with("image/") {
        return Err(unprocessable("not an image"));
    }
    if !hazel_cms_images::resizable(&m.mime_type) {
        // GIF, AVIF and SVG are served as they are (sinter does not resize them either).
        return Ok(Redirect::temporary(&crate::media::media_url(&state, &m)).into_response());
    }
    let blobs = state
        .blobs()
        .ok_or_else(|| ApiError::not_found("this CMS has no media storage configured"))?
        .clone();
    let mut original: Option<Bytes> = None;
    let info = match info_of(&m) {
        Some(i) => i,
        None => {
            // uploaded before M13: analyse it now, once
            let bytes = blobs.get(&m.hash).await?.ok_or_else(|| file_missing(&m))?;
            let found = analyze(bytes.clone())
                .await
                .ok_or_else(|| unprocessable("this image cannot be read"))?;
            state.store().set_media_image_info(&m.hash, &found).await?;
            m.width = Some(found.width);
            m.height = Some(found.height);
            m.kind = Some(found.kind);
            m.color = found.color;
            m.alpha = Some(found.alpha);
            original = Some(bytes);
            info_of(&m).ok_or_else(|| unprocessable("this image cannot be read"))?
        }
    };
    let format = hazel_cms_images::pick_format(&info, accepts(&headers, "image/avif"), accepts(&headers, "image/webp"));
    let (vw, vh) = hazel_cms_images::variant_size(&info, w, cover);
    let key = variant_key(&m.hash, format, vw, vh, info.kind, quality);

    let etag = format!("\"{key}\"");
    let mut h = HeaderMap::new();
    h.insert(
        header::ETAG,
        HeaderValue::from_str(&etag).expect("hex is a valid header"),
    );
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(if public && m.space.is_some() {
            // As long as the file itself: whoever made a page public may stop that.
            "public, max-age=3600"
        } else if public {
            "public, max-age=31536000, immutable"
        } else {
            "private, max-age=3600"
        }),
    );
    h.insert(header::VARY, HeaderValue::from_static("Accept"));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(format.mime()));
    let matches = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.split(',').any(|t| t.trim() == etag || t.trim() == "*"));
    if matches {
        return Ok((StatusCode::NOT_MODIFIED, h).into_response());
    }
    if let Some(bytes) = blobs.get(&key).await? {
        return Ok((h, bytes).into_response());
    }

    let Ok(_waiting) = WAITING.try_acquire() else {
        return Ok(busy());
    };
    let variant = Variant {
        format,
        width: vw,
        height: vh,
        quality,
    };
    let bytes = make(&state, &blobs, &m, &info, &variant, &key, original).await?;
    Ok((h, bytes).into_response())
}

/// A size of an image, as it is encoded.
struct Variant {
    format: Format,
    width: u32,
    height: u32,
    quality: Quality,
}

/// Encodes a variant that is not stored yet, and stores it. One encode of it at a time, at most [`ENCODES`] in all.
async fn make(
    state: &AppState,
    blobs: &Arc<dyn BlobStore>,
    m: &Media,
    info: &Info,
    variant: &Variant,
    key: &str,
    original: Option<Bytes>,
) -> Result<Bytes, ApiError> {
    let flight = Flight::join(key);
    let _guard = flight.lock.lock().await;
    if let Some(bytes) = blobs.get(key).await? {
        return Ok(bytes);
    }
    // Before the original is read, so that waiting requests hold no image.
    let permit = ENCODES.acquire().await.expect("never closed");
    let source = match original {
        Some(b) => b,
        None => blobs.get(&m.hash).await?.ok_or_else(|| file_missing(m))?,
    };
    let started = std::time::Instant::now();
    let &Variant {
        format,
        width,
        height,
        quality,
    } = variant;
    let info = info.clone();
    let encoded = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        hazel_cms_images::resize_with(&source, &info, format, width, height, quality)
    })
    .await
    .map_err(|e| ApiError::internal(format!("image encode stopped: {e}")))?
    .map_err(|e| {
        tracing::warn!(error = %e, id = %m.id, "could not resize an image");
        unprocessable("this image cannot be resized")
    })?;
    tracing::debug!(id = %m.id, format = format.as_str(), width, height, ms = started.elapsed().as_millis() as u64, "encoded an image variant");
    let bytes = Bytes::from(encoded);
    // The file may have been deleted meanwhile, and its variants with it: this one would stay forever.
    let _storing = state.storing_files().await;
    if !state.store().media_hash_is_used(&m.hash).await? {
        return Ok(bytes);
    }
    if state.store().media_variant_count(&m.hash).await? < MAX_STORED_VARIANTS {
        blobs.put(key, bytes.clone()).await?;
        state
            .store()
            .add_media_variant(&m.hash, key, bytes.len() as i64, &hazel_cms_core::time::now())
            .await?;
    } else {
        tracing::warn!(id = %m.id, "an image has {MAX_STORED_VARIANTS} stored variants; this one is not stored");
    }
    Ok(bytes)
}

fn file_missing(m: &Media) -> ApiError {
    tracing::error!(id = %m.id, hash = %m.hash, "a media file is missing from storage");
    ApiError::not_found("no such image")
}

/// A size an upload asks to have made ahead: a width, or a crop to a width and a height.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Size {
    width: u32,
    cover: Option<u32>,
}

/// Sizes one upload can ask for.
const MAX_PREPARED: usize = 8;

/// The sizes an upload's query asks for: `prepare=480,1440,320x320`.
pub(crate) fn sizes_to_prepare(query: &str) -> Result<Vec<Size>, ApiError> {
    let pairs: Vec<(String, String)> =
        serde_urlencoded::from_str(query).map_err(|_| ApiError::bad_request("malformed query string"))?;
    let mut values = pairs.iter().filter(|(k, _)| k == "prepare").map(|(_, v)| v.as_str());
    let (Some(list), rest) = (values.next(), values.next()) else {
        return Ok(vec![]);
    };
    let number = |n: &str| n.parse::<u32>().ok().filter(|n| (1..=10_000).contains(n));
    let size = |s: &str| match s.split_once('x') {
        None => number(s).map(|width| Size { width, cover: None }),
        Some((w, h)) => Some(Size {
            width: number(w)?,
            cover: Some(number(h)?),
        }),
    };
    list.split(',')
        .map(|s| size(s.trim()))
        .collect::<Option<Vec<_>>>()
        .filter(|sizes| sizes.len() <= MAX_PREPARED && rest.is_none())
        .ok_or_else(|| {
            ApiError::bad_request(format!(
                "`prepare` lists up to {MAX_PREPARED} sizes, each a width or a width and height to crop to: `480,1440,320x320`"
            ))
        })
}

/// One prepared size at a time, so that a visitor's request waits for one of them at most, however many were uploaded.
static PREPARING: Semaphore = Semaphore::const_new(1);

/// Makes sizes of a new image in the background, in the format most browsers ask for. What is not ready yet, or is lost
/// because the server stops, is made when it is asked for, as any other size.
pub(crate) fn prepare(state: &AppState, m: &Media, sizes: Vec<Size>) {
    // (A file that `/img` does not resize has none.)
    let (Some(info), Some(blobs)) = (info_of(m), state.blobs().cloned()) else {
        return;
    };
    let (state, m) = (state.clone(), m.clone());
    tokio::spawn(async move {
        for size in sizes {
            let _turn = PREPARING.acquire().await.expect("never closed");
            let format = hazel_cms_images::pick_format(&info, true, true);
            let (width, height) = hazel_cms_images::variant_size(&info, size.width, size.cover);
            let quality = Quality::Standard;
            let key = variant_key(&m.hash, format, width, height, info.kind, quality);
            let variant = Variant {
                format,
                width,
                height,
                quality,
            };
            match state.store().media_hash_is_used(&m.hash).await {
                Ok(true) => {}
                // Deleted meanwhile.
                Ok(false) => return,
                Err(e) => {
                    tracing::warn!(error = %e, id = %m.id, "could not prepare an image's sizes");
                    return;
                }
            }
            if let Err(e) = make(&state, &blobs, &m, &info, &variant, &key, None).await {
                tracing::warn!(error = %e.body, id = %m.id, width, height, "could not prepare a size of an image");
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_urls() {
        assert_eq!(media_id("/media/01ABC/photo.jpg", ""), Some("01ABC"));
        assert_eq!(media_id("/media/01ABC", ""), Some("01ABC"));
        assert_eq!(
            media_id("https://cms.example.com/cms/media/01ABC/a.png?x=1", "/cms"),
            Some("01ABC")
        );
        assert_eq!(media_id("/cms/media/01ABC/a.png", "/cms"), Some("01ABC"));
        assert_eq!(media_id("/media/01ABC/a.png", "/cms"), None);
        assert_eq!(media_id("https://evil.example.com/other/a.png", ""), None);
        assert_eq!(media_id("file:///media/01ABC/a.png", ""), None);
        assert_eq!(media_id("/media/../etc/passwd", ""), None);
        assert_eq!(media_id("/media/", ""), None);
    }

    #[test]
    fn prepared_sizes() {
        let size = |width, cover| Size { width, cover };
        assert_eq!(sizes_to_prepare("space=a").unwrap(), []);
        assert_eq!(
            sizes_to_prepare("prepare=480,1440,320x200&space=a").unwrap(),
            [size(480, None), size(1440, None), size(320, Some(200))]
        );
        for bad in [
            "",
            "0",
            "480,",
            "480x",
            "x480",
            "1x2x3",
            "10001",
            "-1",
            "big",
            "1,2,3,4,5,6,7,8,9",
            "1&prepare=2",
        ] {
            assert!(sizes_to_prepare(&format!("prepare={bad}")).is_err(), "{bad}");
        }
    }

    #[test]
    fn accept_header() {
        let mut h = HeaderMap::new();
        h.insert(
            header::ACCEPT,
            HeaderValue::from_static("image/avif,image/webp,image/apng,image/*,*/*;q=0.8"),
        );
        assert!(accepts(&h, "image/avif"));
        assert!(accepts(&h, "image/webp"));
        h.insert(header::ACCEPT, HeaderValue::from_static("image/webp;q=0, image/png"));
        assert!(!accepts(&h, "image/webp"));
        assert!(!accepts(&h, "image/avif"));
    }
}
