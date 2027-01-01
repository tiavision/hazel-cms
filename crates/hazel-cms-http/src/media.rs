//! Media: uploads into the media library, their records, and the files themselves.
//!
//! The type of an upload is read from its bytes, never from the client's header or filename,
//! and must be on the allow-list. Files are served with `X-Content-Type-Options: nosniff` and a
//! `Content-Disposition`; only raster images, PDF, audio and video are ever inline, so an
//! uploaded SVG or HTML file is always a download.
//!
//! An upload with `?opaque=true` is not looked into at all, if the allow-list names
//! `application/octet-stream`: any bytes, stored as they came, and always a download.
//!
//! A media file is public once a published entry of a public model refers to it (a media field,
//! or its URL in Markdown). Until then only callers who may read the media library can fetch it.
//! Someone limited to some collections has only a part of the library: what they uploaded, and
//! what entries of those collections use.
//!
//! A file can belong to a space instead (for pages kept in spaces): then those in the space see it.
//! It is not in the shared library, cannot be used outside its space, and is public only while an entry of
//! that space that was made public uses it. Those who only read in the space see the files that something
//! published there uses.

use axum::Json;
use axum::extract::{Multipart, Path, RawQuery, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use hazel_cms_core::{FieldError, Model};
use hazel_cms_store::{Media, MediaQuery, MediaScope, MediaUse, StoreError};
use serde::Serialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;
use utoipa::ToSchema;

use crate::auth::{Access, Action, PublicAccess};
use crate::body::json_body;
use crate::error::ApiError;
use crate::state::AppState;

/// The media types accepted when the configuration names none.
pub const DEFAULT_ALLOWED_TYPES: &[&str] = &[
    "image/png",
    "image/jpeg",
    "image/gif",
    "image/webp",
    "image/avif",
    "application/pdf",
];

/// The type of a file that was stored without being looked into (`?opaque=true`). Uploads can ask for that only where
/// the allow-list names this very type: `*/*` does not cover it.
pub const OPAQUE_TYPE: &str = "application/octet-stream";

/// How often unused files are looked for. It reads every entry with its history.
const CLEAN_EVERY: std::time::Duration = std::time::Duration::from_secs(60 * 60);

/// Upload limits, and what happens to files that nothing uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaSettings {
    /// The largest upload, in bytes (default 20 MB). It is held in memory while it is looked into.
    pub max_bytes: u64,
    /// The largest upload that is stored without being looked into (`?opaque=true`): it goes to disk as it comes, so
    /// this can be much more. `None`: as `max_bytes`.
    pub opaque_max_bytes: Option<u64>,
    /// Accepted media types, as sniffed from the bytes: `image/png`, or `image/*` for a family.
    /// [`OPAQUE_TYPE`], named as such, lets uploads ask to be stored without being looked into.
    pub allowed_types: Vec<String>,
    /// Files that nothing has used for this long are deleted. `None`: they stay.
    pub delete_unused_after: Option<std::time::Duration>,
}

impl Default for MediaSettings {
    fn default() -> Self {
        Self {
            max_bytes: 20 * 1024 * 1024,
            opaque_max_bytes: None,
            allowed_types: DEFAULT_ALLOWED_TYPES.iter().map(|s| s.to_string()).collect(),
            delete_unused_after: None,
        }
    }
}

/// Whether `mime` matches a pattern such as `image/png`, `image/*` or `*/*`.
pub fn type_matches(pattern: &str, mime: &str) -> bool {
    let pattern = pattern.trim();
    if pattern == "*" || pattern == "*/*" {
        return true;
    }
    match pattern.strip_suffix("/*") {
        Some(family) => mime.split('/').next() == Some(family),
        None => pattern.eq_ignore_ascii_case(mime),
    }
}

/// Whether `mime` matches any of a comma-separated list of patterns (`x-cms-media`).
pub fn accepts(patterns: &str, mime: &str) -> bool {
    patterns.split(',').any(|p| type_matches(p, mime))
}

/// The media type of a file, read from its first bytes.
pub fn sniff(bytes: &[u8]) -> Option<&'static str> {
    let found = infer::get(bytes).map(|t| t.mime_type());
    if let Some(t) = found.filter(|t| !t.ends_with("/xml") && *t != "text/html") {
        return Some(t);
    }
    // Text formats infer does not know. Both are only ever served as downloads.
    let head = &bytes[..bytes.len().min(1024)];
    let text = std::str::from_utf8(head)
        .or_else(|e| std::str::from_utf8(&head[..e.valid_up_to()]))
        .ok()?
        .trim_start_matches('\u{feff}')
        .trim_start()
        .to_ascii_lowercase();
    if text.starts_with("<!doctype html") || text.starts_with("<html") {
        return Some("text/html");
    }
    if text.starts_with('<') && text.contains("<svg") {
        return Some("image/svg+xml");
    }
    found
}

/// Shown in the page rather than downloaded. Never SVG or HTML: they can carry script.
fn inline(mime: &str) -> bool {
    matches!(
        mime,
        "image/png" | "image/jpeg" | "image/gif" | "image/webp" | "image/avif" | "application/pdf"
    ) || mime.starts_with("video/")
        || mime.starts_with("audio/")
}

/// A filename safe to store and to send back: the last path segment, without control
/// characters or quotes, at most 200 characters.
pub fn clean_filename(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or("");
    let cleaned: String = last
        .chars()
        .filter(|c| !c.is_control())
        .map(|c| if matches!(c, '"' | ';') { '_' } else { c })
        .take(200)
        .collect();
    let cleaned = cleaned.trim().trim_start_matches('.').trim();
    if cleaned.is_empty() {
        "file".into()
    } else {
        cleaned.to_owned()
    }
}

impl MediaSettings {
    /// The largest upload of its kind.
    pub(crate) fn largest(&self, opaque: bool) -> u64 {
        match self.opaque_max_bytes {
            Some(max) if opaque => max,
            _ => self.max_bytes,
        }
    }

    /// The largest upload of any kind.
    pub(crate) fn largest_of_all(&self) -> u64 {
        match takes_opaque(self) {
            true => self.max_bytes.max(self.largest(true)),
            false => self.max_bytes,
        }
    }
}

pub(crate) fn too_large(max: u64) -> ApiError {
    ApiError::payload_too_large(format!(
        "the file is larger than the upload limit of {} MB",
        max.div_ceil(1024 * 1024)
    ))
}

/// A file that is written to disk as it comes, and hashed on the way.
pub(crate) struct Spool {
    /// `None` only counts and hashes.
    file: Option<std::fs::File>,
    /// Its beginning, which tells what it is.
    head: Vec<u8>,
    size: u64,
    hasher: Sha256,
}

impl Spool {
    pub(crate) fn new(file: Option<std::fs::File>) -> Self {
        Self {
            file,
            head: Vec::new(),
            size: 0,
            hasher: Sha256::new(),
        }
    }

    /// How much of the file there is.
    pub(crate) fn size(&self) -> u64 {
        self.size
    }

    /// Writes `pieces` where that may take its time.
    pub(crate) async fn take(mut self, pieces: Vec<Bytes>) -> Result<Self, ApiError> {
        use std::io::Write;
        tokio::task::spawn_blocking(move || pieces.iter().try_for_each(|p| self.write_all(p)).map(|()| self))
            .await
            .map_err(|e| ApiError::internal(format!("storing a file stopped: {e}")))?
            .map_err(|e| ApiError::internal(format!("a file could not be written: {e}")))
    }
}

impl std::io::Write for Spool {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let n = match &mut self.file {
            Some(f) => f.write(bytes)?,
            None => bytes.len(),
        };
        let head = n.min(HEAD.saturating_sub(self.head.len()));
        self.head.extend_from_slice(&bytes[..head]);
        self.hasher.update(&bytes[..n]);
        self.size += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// How much of a spooled file is kept to tell its type.
const HEAD: usize = 8 << 10;
/// An upload is written to disk in pieces of about this size.
const SPOOL_AT_ONCE: usize = 1 << 20;

/// A file before it is stored.
pub(crate) enum Incoming {
    /// One that is looked into.
    Looked(Bytes),
    /// One that is not: a small one, and one on disk.
    Small(Bytes),
    Spooled(Spool),
}

impl Incoming {
    pub(crate) fn hash(&self) -> String {
        match self {
            Self::Looked(bytes) | Self::Small(bytes) => crate::auth::keys::hex(&Sha256::digest(bytes)),
            Self::Spooled(s) => crate::auth::keys::hex(&s.hasher.clone().finalize()),
        }
    }
}

/// `Content-Disposition` for a file with this name.
pub(crate) fn content_disposition(kind: &str, filename: &str) -> HeaderValue {
    let ascii: String = filename
        .chars()
        .map(|c| if c.is_ascii_graphic() || c == ' ' { c } else { '_' })
        .collect();
    let value = format!(
        "{kind}; filename=\"{}\"; filename*=UTF-8''{}",
        ascii.replace(['"', '\\'], "_"),
        percent_encode(filename)
    );
    HeaderValue::from_str(&value).unwrap_or_else(|_| HeaderValue::from_static("attachment"))
}

pub(crate) fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// A media item, as both APIs show it.
#[derive(Debug, Serialize, ToSchema)]
pub struct MediaBody {
    pub id: String,
    pub filename: String,
    /// Read from the bytes when uploaded; `application/octet-stream` for a file stored without being looked into.
    pub mime_type: String,
    /// In bytes.
    pub size: i64,
    /// Images only.
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub alt: String,
    /// Images: `photo` or `graphic`, how resized variants (`/img`) are encoded. Null for other
    /// files, and for images uploaded before image sizes until their first resize.
    #[schema(pattern = "^(photo|graphic)$")]
    pub kind: Option<String>,
    /// Images: the dominant colour (`#rrggbb`), a placeholder while the image loads. Null for
    /// images with see-through pixels.
    #[schema(pattern = "^#[0-9a-f]{6}$")]
    pub color: Option<String>,
    /// The file, root-relative: `<base_path>/media/<id>/<filename>`.
    pub url: String,
    /// SHA-256 of the bytes (admin API only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_by: Option<String>,
    /// Only the uploader sees it: it is in their personal space (admin API only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub personal: Option<bool>,
    /// The space it belongs to, `home` for the caller's personal one. Left out for the shared
    /// library.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub space: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

impl MediaBody {
    fn new(state: &AppState, m: &Media, access: Option<&Access>) -> Self {
        let admin = access.is_some();
        let home = m.space.is_some() && m.space.as_deref() == access.map(|a| a.id.as_str());
        let entered = access.and_then(|a| a.space.as_ref());
        Self {
            id: m.id.clone(),
            filename: m.filename.clone(),
            mime_type: m.mime_type.clone(),
            size: m.size,
            width: m.width,
            height: m.height,
            alt: m.alt.clone(),
            kind: m.kind.clone(),
            color: m.color.clone(),
            url: media_url(state, m),
            sha256: admin.then(|| m.hash.clone()),
            created_by: admin.then(|| m.created_by.clone()),
            personal: admin.then_some(home),
            space: if home {
                Some(hazel_cms_core::HOME_SPACE.to_owned())
            } else {
                entered
                    .filter(|s| m.space.as_deref() == Some(&s.scope))
                    .map(|s| s.id.clone())
            },
            created_at: m.created_at.clone(),
            updated_at: m.updated_at.clone(),
        }
    }
}

pub(crate) fn media_url(state: &AppState, m: &Media) -> String {
    state.url(&format!("/media/{}/{}", m.id, percent_encode(&m.filename)))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct MediaList {
    pub items: Vec<MediaBody>,
    /// Pass as `cursor` for the next page; `null` on the last.
    pub next: Option<String>,
}

/// An entry that refers to a media item.
#[derive(Debug, Serialize, ToSchema)]
pub struct MediaUseBody {
    pub collection: String,
    /// The space the entry is in, when it is in one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub space: Option<String>,
    pub id: String,
    /// The entry's title, when its model has a title field.
    pub title: Option<String>,
    /// Whether the published copy refers to it (else only the draft does).
    pub published: bool,
    /// The entry is in the trash: restored, it would use the file again. Left out for the others.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trashed: Option<bool>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct MediaUsage {
    pub items: Vec<MediaUseBody>,
}

/// 409 on delete: entries still refer to the media item.
#[derive(Debug, Serialize, ToSchema)]
pub struct MediaInUseBody {
    /// Always `media_in_use`.
    pub code: String,
    pub message: String,
    pub uses: Vec<MediaUseBody>,
}

/// The multipart form of an upload.
#[derive(ToSchema)]
#[allow(dead_code)] // documents the request body only
pub struct MediaUpload {
    /// The file. Its type is read from its bytes.
    #[schema(value_type = String, format = Binary)]
    file: Vec<u8>,
    /// Alt text for images.
    #[schema(max_length = 1000)]
    alt: Option<String>,
    /// `true` puts the file in the uploader's personal space, like `?space=home`. It cannot be
    /// moved later.
    #[schema(pattern = "^(true|false)$")]
    personal: Option<String>,
}

/// Changes to a media item. Fields left out keep their value.
#[derive(ToSchema)]
#[allow(dead_code)] // documents the request body only
pub struct MediaUpdate {
    #[schema(max_length = 1000)]
    alt: Option<String>,
    #[schema(min_length = 1, max_length = 200)]
    filename: Option<String>,
}

pub(crate) fn blobs(state: &AppState) -> Result<&std::sync::Arc<dyn hazel_cms_store::BlobStore>, ApiError> {
    state
        .blobs()
        .ok_or_else(|| ApiError::not_found("this CMS has no media storage configured"))
}

/// The part of the shared library `access` is limited to; `None` when it sees all of it.
async fn scope(state: &AppState, access: &Access) -> Result<Option<MediaScope>, ApiError> {
    if access.sees_all_media() {
        return Ok(None);
    }
    let mut models = state.readable_models(&access.outside());
    models.extend(crate::spaces::models_of_all(state, access).await?);
    let mut collections: Vec<String> = models.iter().map(|m| m.key().to_owned()).collect();
    collections.sort();
    collections.dedup();
    Ok(Some(MediaScope {
        uploader: access.id.clone(),
        collections,
    }))
}

/// `access` as it applies to `m`, when it is a file they may know of: those of the spaces they are
/// in (with their role there; those who only read, the files that something published uses; and unless a limit to some collections shuts them out), and the shared
/// ones, for someone limited to some collections only those they uploaded or these collections use.
async fn reach(state: &AppState, access: &Access, m: &Media) -> Result<Option<Access>, ApiError> {
    if let Some(space) = &m.space {
        let Some(inside) = crate::spaces::enter_scope(state, access, space).await? else {
            return Ok(None);
        };
        let sees = inside.check(Action::ReadMedia).is_ok()
            && (inside.sees_drafts() || is_published_in(state, &inside, &m.id).await?);
        return Ok(sees.then_some(inside));
    }
    let sees = match scope(state, access).await? {
        None => true,
        Some(s) if s.uploader == m.created_by => true,
        Some(s) => state.store().media_is_used(&m.id, &s.collections).await?,
    };
    Ok(sees.then(|| access.outside()))
}

/// The keys of the collections `access` reads in the space it is about.
fn space_keys(state: &AppState, access: &Access) -> Vec<String> {
    let models = state.readable_models(access);
    models
        .iter()
        .filter(|m| m.is_scoped())
        .map(|m| m.key().to_owned())
        .collect()
}

/// Whether something published in the space that `access` is about refers to a file.
async fn is_published_in(state: &AppState, access: &Access, id: &str) -> Result<bool, ApiError> {
    let keys = space_keys(state, access);
    let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
    Ok(state.store().media_is_published(id, &keys, false).await?)
}

/// Whether the caller, if any, may fetch the file of a media item that is not public.
pub(crate) async fn may_fetch(state: &AppState, access: Result<Access, ApiError>, m: &Media) -> Result<bool, ApiError> {
    match access {
        Ok(a) if a.check(Action::ReadMedia).is_ok() => Ok(reach(state, &a, m).await?.is_some()),
        _ => Ok(false),
    }
}

/// Refuses data that refers to shared files `access` may not see: a file is open to whoever reads
/// an entry that uses it, so naming one in an entry of one's own would open it.
///
/// Files the entry already uses are visible through it. A restored revision needs no check: what
/// is in the history was checked when it was saved.
pub(crate) async fn check_media_reach(
    state: &AppState,
    access: &Access,
    data: &Map<String, Value>,
) -> Result<(), ApiError> {
    if access.sees_all_media() {
        return Ok(());
    }
    let mut errors = vec![];
    for (field, value) in data {
        // As it is stored, since that is what uses are looked up in.
        let text = json!({ field: value }).to_string();
        let mut ids = Default::default();
        hazel_cms_core::entry::collect_ids(&text, &mut ids);
        let ids: Vec<String> = ids.into_iter().collect();
        for m in state.store().get_media_many(&ids).await? {
            if m.space.is_none() && reach(state, access, &m).await?.is_none() && !is_public(state, &m).await? {
                errors.push(FieldError::new(
                    format!("/data/{field}"),
                    format!("you have no file {} in your library", m.id),
                ));
            }
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(ApiError::validation(errors))
    }
}

/// A media item, with [`reach`].
async fn load(state: &AppState, access: &Access, id: &str) -> Result<(Media, Access), ApiError> {
    if let Some(m) = state.store().get_media(id).await?
        && let Some(access) = reach(state, access, &m).await?
    {
        return Ok((m, access));
    }
    Err(ApiError::not_found("no such media"))
}

/// Upload a file into the media library, or with `space` into a space.
#[utoipa::path(
    post,
    path = "/admin/api/media",
    operation_id = "uploadMedia",
    tags = ["Media"],
    params(("space" = Option<String>, Query, description = "The space the file is for: only those in it see it, and only its entries can use it."),
        ("opaque" = Option<bool>, Query, description = "`true` stores the file as it is, without looking into it: its type is `application/octet-stream`, it has no size in pixels, a photo keeps its location, and it is always served as a download. Only where the CMS's `allowed_types` name `application/octet-stream`."),
        ("prepare" = Option<String>, Query, description = "Sizes of an image to make in the background, so that the first to ask `/img` for them need not wait: up to 8, separated by commas, each a width (`480`) or a width and a height to crop to (`320x320`). Nothing happens for files `/img` does not resize. Not with `opaque`.")),
    request_body(content = MediaUpload, content_type = "multipart/form-data"),
    responses(
        (status = 201, description = "Uploaded", body = MediaBody,
         headers(("Location" = String, description = "The new item"))),
        (status = 400, description = "Not a multipart form with a `file`, or a bad query", body = crate::error::ErrorBody),
        (status = 401, description = "Not signed in", body = crate::error::UnauthenticatedBody),
        (status = 403, description = "Not allowed", body = crate::error::ErrorBody),
        (status = 404, description = "No such space", body = crate::error::ErrorBody),
        (status = 413, description = "Larger than the upload limit", body = crate::error::ErrorBody),
        (status = 415, description = "A file type that is not allowed", body = crate::error::ErrorBody),
        (status = 422, description = "Alt text too long", body = crate::error::ValidationErrorBody),
    )
)]
pub async fn upload_media(
    State(state): State<AppState>,
    access: Access,
    RawQuery(query): RawQuery,
    form: Result<Multipart, axum::extract::multipart::MultipartRejection>,
) -> Result<Response, ApiError> {
    // Permission first: a caller who may not upload hears so whatever the body.
    access.require(Action::UploadMedia)?;
    let blobs = blobs(&state)?.clone();
    let opaque = asks_for_opaque(query.as_deref().unwrap_or(""))?;
    let prepare = crate::images::sizes_to_prepare(query.as_deref().unwrap_or(""))?;
    if opaque {
        require_opaque(&state)?;
        if !prepare.is_empty() {
            return Err(ApiError::bad_request(
                "`prepare` needs an image the CMS looks into; leave out `opaque`",
            ));
        }
    }
    let mut form = form.map_err(|e| ApiError::bad_request(format!("send a multipart form with a `file`: {e}")))?;
    let max = state.media_settings().largest(opaque);
    let mut file: Option<(String, Incoming)> = None;
    let mut alt = String::new();
    let mut personal = false;
    loop {
        let field = match form.next_field().await {
            Ok(Some(f)) => f,
            Ok(None) => break,
            Err(e) if e.status() == StatusCode::PAYLOAD_TOO_LARGE => return Err(too_large(max)),
            Err(e) => return Err(ApiError::bad_request(format!("not a valid multipart form: {e}"))),
        };
        match field.name() {
            Some("file") => {
                let name = clean_filename(field.file_name().unwrap_or(""));
                let mut spool = match opaque {
                    true => Some(Spool::new(Some(crate::transfer::scratch(&state)?))),
                    false => None,
                };
                // What came and is not on disk yet; all of it for a file that is looked into.
                let (mut pieces, mut waiting, mut size) = (Vec::new(), 0, 0);
                let mut field = field;
                loop {
                    match field.chunk().await {
                        Ok(Some(c)) => {
                            size += c.len() as u64;
                            if size > max {
                                return Err(too_large(max));
                            }
                            waiting += c.len();
                            pieces.push(c);
                            if waiting >= SPOOL_AT_ONCE
                                && let Some(s) = spool
                            {
                                spool = Some(s.take(std::mem::take(&mut pieces)).await?);
                                waiting = 0;
                            }
                        }
                        Ok(None) => break,
                        Err(e) if e.status() == StatusCode::PAYLOAD_TOO_LARGE => return Err(too_large(max)),
                        Err(e) => return Err(ApiError::bad_request(format!("could not read the file: {e}"))),
                    }
                }
                if size == 0 {
                    return Err(ApiError::bad_request("the file is empty"));
                }
                let content = match spool {
                    Some(s) => Incoming::Spooled(s.take(pieces).await?),
                    None => Incoming::Looked(pieces.concat().into()),
                };
                file = Some((name, content));
            }
            Some("alt") => {
                alt = field
                    .text()
                    .await
                    .map_err(|e| ApiError::bad_request(format!("could not read `alt`: {e}")))?;
            }
            Some("personal") => {
                let v = field
                    .text()
                    .await
                    .map_err(|e| ApiError::bad_request(format!("could not read `personal`: {e}")))?;
                personal = match v.as_str() {
                    "true" => true,
                    "false" => false,
                    _ => return Err(ApiError::bad_request("`personal` is `true` or `false`")),
                };
            }
            other => {
                return Err(ApiError::bad_request(format!(
                    "unknown form field `{}`; send `file` and optionally `alt` and `personal`",
                    other.unwrap_or("")
                )));
            }
        }
    }
    let Some((filename, content)) = file else {
        return Err(ApiError::bad_request("the form has no `file`"));
    };
    let content = match content {
        Incoming::Looked(bytes) => Incoming::Looked(without_location(bytes).await?),
        opaque => opaque,
    };
    let space = match &access.space {
        Some(s) if personal && !s.is_home() => {
            return Err(ApiError::bad_request(
                "a personal file is not in a shared space; send either `personal` or `space`",
            ));
        }
        Some(s) => Some(s.scope.clone()),
        None if personal && !access.is_person() => {
            return Err(ApiError::forbidden(
                "personal",
                "only a signed-in person can have personal files",
            ));
        }
        None => personal.then(|| access.id.clone()),
    };
    // The file may have taken minutes to arrive: the caller must still be in the space.
    if let Some(s) = &access.space {
        crate::spaces::enter(&state, &access.outside(), &s.id)
            .await?
            .require(Action::UploadMedia)?;
    }
    let media = store_media(&state, &blobs, None, filename, content, &alt, &access.id, space).await?;
    if media.space.is_none() {
        state
            .audit(&access.id, "media.upload", None, Some(&media.id), None)
            .await;
    }
    if !prepare.is_empty() {
        crate::images::prepare(&state, &media, prepare);
    }
    Ok(created(&state, &media, &access))
}

/// The answer to an upload.
pub(crate) fn created(state: &AppState, media: &Media, access: &Access) -> Response {
    let location = state.url(&format!("/admin/api/media/{}", media.id));
    let mut res = (StatusCode::CREATED, Json(MediaBody::new(state, media, Some(access)))).into_response();
    if let Ok(v) = HeaderValue::from_str(&location) {
        res.headers_mut().insert(header::LOCATION, v);
    }
    res
}

/// Refuses what is stored without being looked into where the settings do not allow it.
pub(crate) fn require_opaque(state: &AppState) -> Result<(), ApiError> {
    if takes_opaque(state.media_settings()) {
        return Ok(());
    }
    Err(ApiError::unsupported_type(format!(
        "this CMS looks into every file; `opaque` needs {OPAQUE_TYPE} among the allowed types"
    )))
}

/// Whether an upload's query says `opaque=true`.
fn asks_for_opaque(query: &str) -> Result<bool, ApiError> {
    let pairs: Vec<(String, String)> =
        serde_urlencoded::from_str(query).map_err(|_| ApiError::bad_request("malformed query string"))?;
    let mut values = pairs.iter().filter(|(k, _)| k == "opaque").map(|(_, v)| v.as_str());
    match (values.next(), values.next()) {
        (None | Some("false"), None) => Ok(false),
        (Some("true"), None) => Ok(true),
        _ => Err(ApiError::bad_request("`opaque` is true or false")),
    }
}

/// Whether the allow-list names [`OPAQUE_TYPE`] itself; a pattern such as `*/*` is for files whose type is known.
pub(crate) fn takes_opaque(settings: &MediaSettings) -> bool {
    settings
        .allowed_types
        .iter()
        .any(|p| p.trim().eq_ignore_ascii_case(OPAQUE_TYPE))
}

/// An uploaded photo without the position it was taken at: once an entry uses it, anyone can fetch the file.
pub(crate) async fn without_location(bytes: Bytes) -> Result<Bytes, ApiError> {
    if !sniff(&bytes).is_some_and(|m| m.starts_with("image/")) {
        return Ok(bytes);
    }
    tokio::task::spawn_blocking(move || hazel_cms_images::without_location(&bytes).map_or(bytes, Bytes::from))
        .await
        .map_err(|e| ApiError::internal(format!("reading an image stopped: {e}")))
}

/// HEIC, as phones make it, or TIFF, which most cameras' RAW files are, too.
fn is_camera_format(bytes: &[u8]) -> bool {
    let brand = bytes.get(4..12).unwrap_or_default();
    bytes.starts_with(b"II*\0")
        || bytes.starts_with(b"MM\0*")
        || [b"ftyphei", b"ftyphev", b"ftypmif", b"ftypcrx"]
            .iter()
            .any(|b| brand.starts_with(*b))
}

/// What [`Incoming`] is stored as when nobody asked for `opaque`: a file of an import. One that is not accepted by its type, or
/// is larger than what is looked into, is stored all the same where the settings allow that. Pictures are not: a
/// page would show them, and cannot.
pub(crate) fn of_any_kind(settings: &MediaSettings, content: Incoming) -> Result<Incoming, ApiError> {
    if !takes_opaque(settings) {
        return Ok(content);
    }
    let picture = |head: &[u8]| is_camera_format(head) || sniff(head).is_some_and(|m| m.starts_with("image/"));
    match content {
        Incoming::Looked(bytes) => {
            let known = sniff(&bytes).is_some_and(|m| settings.allowed_types.iter().any(|p| type_matches(p, m)));
            if known || bytes.is_empty() || picture(&bytes) {
                return Ok(Incoming::Looked(bytes));
            }
            Ok(Incoming::Small(bytes))
        }
        Incoming::Spooled(s) if picture(&s.head) => Err(too_large(settings.max_bytes)),
        opaque => Ok(opaque),
    }
}

/// Checks and stores an uploaded file as a new media item (with `id`, or a new one). An `opaque` one is stored whatever
/// it is; the caller has checked that the settings allow that.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn store_media(
    state: &AppState,
    blobs: &std::sync::Arc<dyn hazel_cms_store::BlobStore>,
    id: Option<String>,
    filename: String,
    content: Incoming,
    alt: &str,
    by: &str,
    space: Option<String>,
) -> Result<Media, ApiError> {
    let alt = alt.trim().to_owned();
    if alt.chars().count() > 1000 {
        return Err(ApiError::validation(vec![
            FieldError::new("/alt", "keep alt text under 1000 characters").with_code("maxLength"),
        ]));
    }
    let (size, looked) = match &content {
        Incoming::Looked(bytes) => (bytes.len() as u64, Some(bytes.clone())),
        Incoming::Small(bytes) => (bytes.len() as u64, None),
        Incoming::Spooled(s) => (s.size, None),
    };
    let max = state.media_settings().largest(looked.is_none());
    if size > max {
        return Err(too_large(max));
    }
    let allowed = &state.media_settings().allowed_types;
    let mime = match &looked {
        None => OPAQUE_TYPE,
        Some(bytes) => sniff(bytes)
            .filter(|m| allowed.iter().any(|p| type_matches(p, m)))
            .ok_or_else(|| {
                ApiError::unsupported_type(if is_camera_format(bytes) {
                    "browsers cannot show this kind of photo (HEIC, TIFF, RAW); export it as JPEG and upload that"
                        .to_owned()
                } else {
                    format!("this file type is not accepted; allowed: {}", allowed.join(", "))
                })
            })?,
    };
    let picture = looked.filter(|_| mime.starts_with("image/"));
    let (mut width, mut height) = picture
        .as_ref()
        .and_then(|bytes| imagesize::blob_size(bytes).ok())
        .map(|s| (Some(s.width as i64), Some(s.height as i64)))
        .unwrap_or((None, None));
    // Kind, dominant colour and alpha for resized variants (`/img`), and the size after EXIF
    // orientation, which is how the image is shown.
    let image = match picture.filter(|_| hazel_cms_images::resizable(mime)) {
        Some(bytes) => crate::images::analyze(bytes).await,
        None => None,
    };
    if let Some(i) = &image {
        (width, height) = (Some(i.width), Some(i.height));
    }
    let hash = content.hash();
    // Until the record is there, nobody may delete the same bytes as unused.
    let storing = state.storing_files().await;
    match content {
        Incoming::Looked(bytes) | Incoming::Small(bytes) => blobs.put(&hash, bytes).await?,
        Incoming::Spooled(s) => match s.file {
            Some(file) => blobs.put_file(&hash, file).await?,
            None => return Err(ApiError::internal("a file was read and not kept")),
        },
    }
    let now = hazel_cms_core::time::now();
    let media = Media {
        id: id.unwrap_or_else(hazel_cms_core::entry::new_id),
        hash,
        filename,
        mime_type: mime.to_owned(),
        size: size as i64,
        width,
        height,
        alt,
        created_by: by.to_owned(),
        created_at: now.clone(),
        updated_at: now,
        kind: image.as_ref().map(|i| i.kind.clone()),
        color: image.as_ref().and_then(|i| i.color.clone()),
        alpha: image.as_ref().map(|i| i.alpha),
        space,
    };
    let created = state.store().create_media(media.clone()).await;
    drop(storing);
    match created {
        Ok(()) => Ok(media),
        // Its space was deleted a moment ago, and the file goes with it.
        Err(StoreError::NotFound) => {
            delete_file(state, &media.hash).await;
            Err(ApiError::not_found("no such space"))
        }
        Err(e) => Err(e.into()),
    }
}

/// Deletes the bytes of a file and its resized copies, unless a media item has them (again).
pub(crate) async fn delete_file(state: &AppState, hash: &str) {
    let _alone = state.deleting_file().await;
    match state.store().media_hash_is_used(hash).await {
        Ok(false) => {}
        Ok(true) => return,
        Err(e) => {
            tracing::warn!(error = %e, %hash, "could not look up whether a media file is still used");
            return;
        }
    }
    // The record is gone either way; a blob left behind is only wasted space.
    if let Some(blobs) = state.blobs()
        && let Err(e) = blobs.delete(hash).await
    {
        tracing::warn!(error = %e, %hash, "could not delete a media file");
    }
    crate::images::delete_variants(state, hash).await;
}

/// Deletes the files that nothing has used for as long as the settings say; returns how many. Does nothing when they
/// say that unused files stay.
pub async fn delete_unused(state: &AppState) -> usize {
    let Some(after) = state.media_settings().delete_unused_after else {
        return 0;
    };
    // What was typed in the last second counts, too.
    crate::live::keep_live_drafts(state).await;
    let Some(before) = hazel_cms_core::time::ago(after) else {
        return 0;
    };
    let now = hazel_cms_core::time::now();
    let gone = match state.store().delete_unused_media(&before, &now).await {
        Ok(g) => g,
        Err(e) => {
            tracing::warn!(error = %e, "could not delete unused media files");
            return 0;
        }
    };
    for hash in &gone.unused_hashes {
        delete_file(state, hash).await;
    }
    for m in gone.files.iter().filter(|m| m.space.is_none()) {
        state
            .audit(
                "system",
                "media.delete",
                None,
                Some(&m.id),
                Some(json!({ "unused": true })),
            )
            .await;
    }
    if !gone.files.is_empty() {
        tracing::info!(files = gone.files.len(), "deleted unused media files");
    }
    gone.files.len()
}

/// Runs [`delete_unused`] every hour until `shutdown`, when the settings ask for it.
pub async fn run_cleanup(state: AppState, shutdown: CancellationToken) {
    if state.media_settings().delete_unused_after.is_none() {
        return;
    }
    let mut tick = tokio::time::interval(CLEAN_EVERY);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = shutdown.cancelled() => return,
            _ = tick.tick() => {
                delete_unused(&state).await;
            }
        }
    }
}

/// The media library, newest first.
#[utoipa::path(
    get,
    path = "/admin/api/media",
    operation_id = "listMedia",
    tags = ["Media"],
    params(
        ("q" = Option<String>, Query, description = "Part of the filename or alt text"),
        ("type" = Option<String>, Query, description = "A family such as `image`, or a whole type such as `application/pdf`", pattern = "^[a-z]+(/[a-z0-9.+-]+)?$"),
        ("mine" = Option<bool>, Query, description = "Only the caller's own uploads"),
        ("personal" = Option<bool>, Query, description = "`false` leaves out the caller's personal files, which shared entries cannot use"),
        ("space" = Option<String>, Query, description = "The files of this space only. Without it: the shared library, and the caller's personal files"),
        ("shared" = Option<bool>, Query, description = "With `space`: `true` adds the shared library, whose files entries of the space can use too"),
        ("limit" = Option<u32>, Query, minimum = 1, maximum = 100),
        ("cursor" = Option<String>, Query, description = "The `next` value of the previous page", pattern = "^[0-9A-Z]{26}$"),
        ("direction" = Option<String>, Query, description = "Sent by the admin UI's pager; lists only go forward, by `cursor`.", pattern = "^(first|next)$"),
    ),
    responses(
        (status = 200, description = "Media", body = MediaList),
        (status = 400, description = "Bad query", body = crate::error::ErrorBody),
        (status = 401, description = "Not signed in", body = crate::error::UnauthenticatedBody),
        (status = 403, description = "Not allowed", body = crate::error::ErrorBody),
        (status = 404, description = "No such space", body = crate::error::ErrorBody),
    )
)]
pub async fn list_media(
    State(state): State<AppState>,
    access: Access,
    RawQuery(query): RawQuery,
) -> Result<Json<MediaList>, ApiError> {
    access.require(Action::ReadMedia)?;
    let pairs: Vec<(String, String)> = serde_urlencoded::from_str(query.as_deref().unwrap_or(""))
        .map_err(|_| ApiError::bad_request("malformed query string"))?;
    let mut q = MediaQuery {
        limit: 50,
        space: match &access.space {
            Some(s) => Some(s.scope.clone()),
            None => access.is_person().then(|| access.id.clone()),
        },
        space_only: access.space.is_some(),
        scope: scope(&state, &access).await?,
        published_in: (!access.sees_drafts()).then(|| space_keys(&state, &access)),
        ..Default::default()
    };
    for (k, v) in pairs {
        match k.as_str() {
            "q" => q.search = Some(v),
            "type" => {
                // `^[a-z]+(/[a-z0-9.+-]+)?$`
                let (family, sub) = v.split_once('/').map_or((v.as_str(), None), |(f, s)| (f, Some(s)));
                let ok = !family.is_empty()
                    && family.chars().all(|c| c.is_ascii_lowercase())
                    && sub.is_none_or(|s| {
                        !s.is_empty()
                            && s.chars()
                                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || ".+-".contains(c))
                    });
                if !ok {
                    return Err(ApiError::bad_request(
                        "`type` is a family such as `image`, or a whole type",
                    ));
                }
                q.mime_prefix = Some(if v.contains('/') { v } else { format!("{v}/") });
            }
            "mine" => match v.as_str() {
                "true" => q.created_by = Some(access.id.clone()),
                "false" => {}
                _ => return Err(ApiError::bad_request("`mine` is true or false")),
            },
            "shared" if access.space.is_some() => match v.as_str() {
                "true" => q.space_only = false,
                "false" => {}
                _ => return Err(ApiError::bad_request("`shared` is true or false")),
            },
            "personal" if access.space.is_none() => match v.as_str() {
                "false" => q.space = None,
                "true" => {}
                _ => return Err(ApiError::bad_request("`personal` is true or false")),
            },
            "limit" => {
                q.limit = v
                    .parse()
                    .ok()
                    .filter(|n| (1..=100).contains(n))
                    .ok_or_else(|| ApiError::bad_request("`limit` is 1 to 100"))?;
            }
            "cursor" => {
                if v.len() != 26 || !v.chars().all(|c| c.is_ascii_digit() || c.is_ascii_uppercase()) {
                    return Err(ApiError::bad_request("`cursor` is not valid"));
                }
                q.before = Some(v);
            }
            "direction" if v == "first" || v == "next" => {}
            "direction" => return Err(ApiError::bad_request("`direction` is first or next")),
            _ => return Err(ApiError::bad_request(format!("unknown query parameter `{k}`"))),
        }
    }
    let limit = q.limit as usize;
    q.limit += 1;
    let mut rows = state.store().list_media(&q).await?;
    let next = (rows.len() > limit).then(|| {
        rows.truncate(limit);
        rows.last().map(|m| m.id.clone())
    });
    Ok(Json(MediaList {
        items: rows.iter().map(|m| MediaBody::new(&state, m, Some(&access))).collect(),
        next: next.flatten(),
    }))
}

/// One media item.
#[utoipa::path(
    get,
    path = "/admin/api/media/{id}",
    operation_id = "getMedia",
    tags = ["Media"],
    params(("id" = String, Path)),
    responses(
        (status = 200, description = "The media item", body = MediaBody),
        (status = 401, description = "Not signed in", body = crate::error::UnauthenticatedBody),
        (status = 403, description = "Not allowed", body = crate::error::ErrorBody),
        (status = 404, description = "No such media", body = crate::error::ErrorBody),
    )
)]
pub async fn get_media(
    State(state): State<AppState>,
    access: Access,
    Path(id): Path<String>,
) -> Result<Json<MediaBody>, ApiError> {
    access.require(Action::ReadMedia)?;
    let (m, access) = load(&state, &access, &id).await?;
    Ok(Json(MediaBody::new(&state, &m, Some(&access))))
}

/// Change a media item's alt text or filename. The bytes never change: upload a new item.
#[utoipa::path(
    patch,
    path = "/admin/api/media/{id}",
    operation_id = "updateMedia",
    tags = ["Media"],
    params(("id" = String, Path)),
    request_body(content = MediaUpdate),
    responses(
        (status = 200, description = "Updated", body = MediaBody),
        (status = 400, description = "Not JSON", body = crate::error::ErrorBody),
        (status = 401, description = "Not signed in", body = crate::error::UnauthenticatedBody),
        (status = 403, description = "Not allowed", body = crate::error::ErrorBody),
        (status = 404, description = "No such media", body = crate::error::ErrorBody),
        (status = 415, description = "The body is not JSON", body = crate::error::ErrorBody),
        (status = 422, description = "Invalid values", body = crate::error::ValidationErrorBody),
    )
)]
pub async fn update_media(
    State(state): State<AppState>,
    access: Access,
    Path(id): Path<String>,
    headers: HeaderMap,
    bytes: Bytes,
) -> Result<Json<MediaBody>, ApiError> {
    access.require(Action::ReadMedia)?;
    let (m, access) = load(&state, &access, &id).await?;
    access.require(Action::EditMedia { owner: &m.created_by })?;
    let body = json_body(&headers, &bytes)?;
    let Value::Object(body) = body else {
        return Err(ApiError::validation(vec![FieldError::new("", "send an object")]));
    };
    let mut errors = vec![];
    let mut alt = m.alt.clone();
    let mut filename = m.filename.clone();
    for (k, v) in &body {
        match (k.as_str(), v) {
            ("alt", Value::String(s)) if s.chars().count() <= 1000 => alt = s.trim().to_owned(),
            ("alt", _) => errors.push(FieldError::new("/alt", "a text of at most 1000 characters")),
            ("filename", Value::String(s)) if !s.trim().is_empty() && s.chars().count() <= 200 => {
                filename = clean_filename(s)
            }
            ("filename", _) => {
                errors.push(FieldError::new("/filename", "a name of 1 to 200 characters").with_code("name"))
            }
            (other, _) => errors.push(FieldError::new(format!("/{other}"), "unknown property")),
        }
    }
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }
    let m = state
        .store()
        .update_media(&id, &alt, &filename, &hazel_cms_core::time::now())
        .await?;
    Ok(Json(MediaBody::new(&state, &m, Some(&access))))
}

/// The uses with their entries' titles, which are left out for collections the caller may not
/// read. Uses in spaces the caller is not in are not listed at all: they neither show nor keep a
/// shared file from being deleted.
async fn uses_with_titles(
    state: &AppState,
    access: &Access,
    uses: Vec<MediaUse>,
) -> Result<Vec<MediaUseBody>, ApiError> {
    let own = if uses.iter().any(|u| hazel_cms_core::is_space_key(&u.collection)) {
        crate::spaces::models_of_all(state, access).await?
    } else {
        vec![]
    };
    let mut out = Vec::with_capacity(uses.len());
    let drafts = access.sees_drafts();
    for u in uses.into_iter().filter(|u| drafts || u.published) {
        let mine = own.iter().find(|m| m.key() == u.collection);
        if mine.is_none() && hazel_cms_core::is_space_key(&u.collection) {
            continue;
        }
        let model = mine
            .cloned()
            .or_else(|| state.models().get(&u.collection).cloned())
            .filter(|m| access.may_read(&m.name));
        let title = match model {
            Some(_) if u.trashed => u.title,
            Some(model) => {
                let lookup = if model.is_singleton() {
                    hazel_cms_store::Lookup::Singleton
                } else {
                    hazel_cms_store::Lookup::Id(&u.id)
                };
                state
                    .store()
                    .get_entry(model.key(), &u.locale, lookup)
                    .await?
                    .and_then(|e| title_of(&model, if drafts { &e.data } else { e.published.as_ref()? }))
            }
            None => None,
        };
        out.push(MediaUseBody {
            space: mine.and_then(|m| m.space()).map(str::to_owned),
            collection: mine.map_or(u.collection, |m| m.name.clone()),
            id: u.id,
            title,
            published: u.published,
            trashed: u.trashed.then_some(true),
        });
    }
    Ok(out)
}

fn title_of(model: &Model, data: &Map<String, Value>) -> Option<String> {
    let field = model.title_field.as_deref()?;
    data.get(field).and_then(Value::as_str).map(str::to_owned)
}

/// The entries that refer to a media item, in their draft or published copy, and those in the trash that do.
#[utoipa::path(
    get,
    path = "/admin/api/media/{id}/usage",
    operation_id = "getMediaUsage",
    tags = ["Media"],
    params(("id" = String, Path)),
    responses(
        (status = 200, description = "Entries that refer to it", body = MediaUsage),
        (status = 401, description = "Not signed in", body = crate::error::UnauthenticatedBody),
        (status = 403, description = "Not allowed", body = crate::error::ErrorBody),
        (status = 404, description = "No such media", body = crate::error::ErrorBody),
    )
)]
pub async fn media_usage(
    State(state): State<AppState>,
    access: Access,
    Path(id): Path<String>,
) -> Result<Json<MediaUsage>, ApiError> {
    access.require(Action::ReadMedia)?;
    let (m, access) = load(&state, &access, &id).await?;
    let uses = state.store().media_uses(&m.id).await?;
    Ok(Json(MediaUsage {
        items: uses_with_titles(&state, &access, uses).await?,
    }))
}

/// Delete a media item. Refused while an entry refers to it.
#[utoipa::path(
    delete,
    path = "/admin/api/media/{id}",
    operation_id = "deleteMedia",
    tags = ["Media"],
    params(("id" = String, Path)),
    responses(
        (status = 204, description = "Deleted"),
        (status = 401, description = "Not signed in", body = crate::error::UnauthenticatedBody),
        (status = 403, description = "Not allowed", body = crate::error::ErrorBody),
        (status = 404, description = "No such media", body = crate::error::ErrorBody),
        (status = 409, description = "Entries still refer to it", body = MediaInUseBody),
    )
)]
pub async fn delete_media(
    State(state): State<AppState>,
    access: Access,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    access.require(Action::ReadMedia)?;
    let (m, access) = load(&state, &access, &id).await?;
    access.require(Action::DeleteMedia { owner: &m.created_by })?;
    let uses = state.store().media_uses(&m.id).await?;
    let uses = uses_with_titles(&state, &access, uses).await?;
    if !uses.is_empty() {
        let n = uses.len();
        return Err(ApiError {
            status: StatusCode::CONFLICT,
            body: json!(MediaInUseBody {
                code: "media_in_use".into(),
                message: format!(
                    "{n} {} still refer{} to this file{}",
                    if n == 1 { "entry" } else { "entries" },
                    if n == 1 { "s" } else { "" },
                    if uses.iter().all(|u| u.trashed.is_some()) {
                        ", in the trash; delete it there for good first"
                    } else {
                        "; remove it there first"
                    }
                ),
                uses,
            }),
        });
    }
    let shared = state.store().delete_media(&m.id).await?;
    if !shared {
        delete_file(&state, &m.hash).await;
    }
    if m.space.is_none() {
        state.audit(&access.id, "media.delete", None, Some(&m.id), None).await;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// A published media item's details. Media that no published entry refers to are not found.
#[utoipa::path(
    get,
    path = "/api/v1/media/{id}",
    operation_id = "getPublicMedia",
    tags = ["Media"],
    params(("id" = String, Path)),
    responses(
        (status = 200, description = "The media item", body = MediaBody),
        (status = 404, description = "No such media, or none that is published", body = crate::error::ErrorBody),
    )
)]
pub async fn public_media(
    State(state): State<AppState>,
    _access: PublicAccess,
    Path(id): Path<String>,
) -> Result<Json<MediaBody>, ApiError> {
    let m = state
        .store()
        .get_media(&id)
        .await?
        .ok_or_else(|| ApiError::not_found("no such media"))?;
    if !is_public(&state, &m).await? {
        return Err(ApiError::not_found("no such media"));
    }
    Ok(Json(MediaBody::new(&state, &m, None)))
}

/// Whether anyone may fetch a media file: a published entry the public API serves refers to it. A
/// file of a space is only opened by an entry of that space that was made public.
pub(crate) async fn is_public(state: &AppState, m: &Media) -> Result<bool, ApiError> {
    let models = state.models();
    let keys: Vec<String> = match &m.space {
        None => models.iter().filter(|x| x.public).map(|x| x.name.clone()).collect(),
        Some(scope) => models
            .iter()
            .filter(|x| x.is_shareable())
            .map(|x| hazel_cms_core::space_key_prefix(&x.name) + scope)
            .collect(),
    };
    let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
    Ok(state.store().media_is_published(&m.id, &keys, true).await?)
}

/// Refuses that everyone gets to read an entry of a space that uses files of the shared library which are not
/// public: that would not open them, so visitors would see a page with holes.
pub(crate) async fn check_shared_files_are_public(
    state: &AppState,
    m: &Model,
    data: &Map<String, Value>,
) -> Result<(), ApiError> {
    let mut errors = vec![];
    for (field, value) in data {
        let mut ids = Default::default();
        hazel_cms_core::entry::collect_ids(&json!({ field: value }).to_string(), &mut ids);
        let ids: Vec<String> = ids.into_iter().collect();
        for file in state.store().get_media_many(&ids).await? {
            if file.space.is_none() && !is_public(state, &file).await? {
                errors.push(FieldError::new(
                    format!("/data/{field}"),
                    format!(
                        "“{}” is in the shared library and not public; upload it here to show it to everyone",
                        file.filename
                    ),
                ));
            }
        }
    }
    if errors.is_empty() {
        return Ok(());
    }
    tracing::debug!(model = %m.name, "not public: it uses files that are not public");
    Err(ApiError::validation(errors))
}

/// `GET /media/{id}/{filename}` (and `/media/{id}`): the file. The filename in the URL is for
/// people and caches; the id alone picks the file.
pub async fn serve_file(
    State(state): State<AppState>,
    access: Result<Access, ApiError>,
    Path(params): Path<Vec<(String, String)>>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let id = params
        .iter()
        .find(|(k, _)| k == "id")
        .map(|(_, v)| v.as_str())
        .unwrap_or("");
    let not_found = || ApiError::not_found("no such file");
    let m = state.store().get_media(id).await?.ok_or_else(not_found)?;
    let public = is_public(&state, &m).await?;
    if !public && !may_fetch(&state, access, &m).await? {
        return Err(not_found());
    }
    let etag = format!("\"{}\"", m.hash);
    let cache = if public {
        "public, max-age=3600"
    } else {
        "private, max-age=3600"
    };
    let mut h = HeaderMap::new();
    h.insert(
        header::ETAG,
        HeaderValue::from_str(&etag).expect("hex is a valid header"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    let matches = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.split(',').any(|t| t.trim() == etag || t.trim() == "*"));
    if matches {
        return Ok((StatusCode::NOT_MODIFIED, h).into_response());
    }
    h.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    let size = u64::try_from(m.size).unwrap_or(0);
    // (a part of what the caller has the beginning of, unless that was another file)
    let same = headers
        .get(header::IF_RANGE)
        .is_none_or(|v| v.as_bytes() == etag.as_bytes());
    let asked = headers
        .get(header::RANGE)
        .filter(|_| same)
        .and_then(|v| v.to_str().ok());
    let part = asked.and_then(|v| asked_range(v, size));
    if part.as_ref().is_some_and(std::ops::Range::is_empty) {
        if let Ok(v) = HeaderValue::from_str(&format!("bytes */{size}")) {
            h.insert(header::CONTENT_RANGE, v);
        }
        return Ok((StatusCode::RANGE_NOT_SATISFIABLE, h).into_response());
    }
    let status = match &part {
        Some(r) => {
            if let Ok(v) = HeaderValue::from_str(&format!("bytes {}-{}/{size}", r.start, r.end - 1)) {
                h.insert(header::CONTENT_RANGE, v);
            }
            StatusCode::PARTIAL_CONTENT
        }
        None => StatusCode::OK,
    };
    let part = part.unwrap_or(0..size);
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(part.end - part.start));
    let file = blobs(&state)?.read(&m.hash, part).await?.ok_or_else(|| {
        tracing::error!(id = %m.id, hash = %m.hash, "a media file is missing from storage");
        not_found()
    })?;
    let disposition = if inline(&m.mime_type) { "inline" } else { "attachment" };
    h.insert(
        header::CONTENT_DISPOSITION,
        content_disposition(disposition, &m.filename),
    );
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(&m.mime_type).unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream")),
    );
    if m.mime_type != "application/pdf" {
        // Even opened directly, an uploaded file runs no script and loads nothing.
        h.insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static("default-src 'none'; style-src 'unsafe-inline'; sandbox"),
        );
    }
    Ok((status, h, axum::body::Body::from_stream(file)).into_response())
}

/// The one range a `Range` header asks for: an empty one when the file has no such part, `None` for a header that is left
/// aside (several ranges, another unit).
fn asked_range(header: &str, size: u64) -> Option<std::ops::Range<u64>> {
    let (from, to) = header.strip_prefix("bytes=")?.trim().split_once('-')?;
    let number = |s: &str| match s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        true => None,
        false => Some(s.parse::<u64>().unwrap_or(u64::MAX)),
    };
    let range = match (from, to) {
        // the last bytes
        ("", last) => size.saturating_sub(number(last)?)..size,
        (from, "") => number(from)?..size,
        (from, to) => {
            let (from, to) = (number(from)?, number(to)?);
            if to < from {
                return None;
            }
            from..to.saturating_add(1).min(size)
        }
    };
    Some(if range.start >= range.end { 0..0 } else { range })
}

/// Checks the media fields of an entry's data: each id names a media item of an accepted type.
pub(crate) async fn check_media_fields(state: &AppState, m: &Model, data: &Map<String, Value>) -> Result<(), ApiError> {
    let mut wanted: Vec<(String, String, &str)> = vec![]; // (pointer, id, accept)
    // Media fields at the top and in block items.
    for v in m.field_values(data) {
        let one = v.schema.get("x-cms-media").and_then(Value::as_str);
        let many = v
            .schema
            .get("items")
            .and_then(|i| i.get("x-cms-media"))
            .and_then(Value::as_str);
        match (v.value, one, many) {
            (Value::String(id), Some(accept), _) => wanted.push((format!("/data{}", v.pointer), id.clone(), accept)),
            (Value::Array(ids), None, Some(accept)) => {
                for (i, x) in ids.iter().enumerate() {
                    if let Value::String(id) = x {
                        wanted.push((format!("/data{}/{i}", v.pointer), id.clone(), accept));
                    }
                }
            }
            _ => {}
        }
    }
    if wanted.is_empty() {
        return Ok(());
    }
    let mut ids: Vec<String> = wanted.iter().map(|(_, id, _)| id.clone()).collect();
    ids.sort();
    ids.dedup();
    let found = state.store().get_media_many(&ids).await?;
    let mut errors = vec![];
    for (path, id, accept) in wanted {
        match found.iter().find(|x| x.id == id) {
            None => errors.push(FieldError::new(path, "no such media").with_code("not_found")),
            Some(x) if x.space.is_some() && x.space.as_deref() != m.scope() => errors.push(FieldError::new(
                path,
                "no such file here; a file of a space can only be used in that space",
            )),
            Some(x) if !accepts(accept, &x.mime_type) => errors.push(
                FieldError::new(path, format!("this field takes {accept}, not {}", x.mime_type)).with_code("file_type"),
            ),
            Some(_) => {}
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(ApiError::validation(errors))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn camera_formats_get_a_hint() {
        assert!(is_camera_format(b"\0\0\0\x18ftypheic\0\0\0\0"));
        assert!(is_camera_format(b"II*\0\x08\0\0\0"));
        for other in [&b"\0\0\0\x18ftypavif\0\0\0\0"[..], b"<svg", b""] {
            assert!(!is_camera_format(other));
        }
    }

    #[test]
    fn sniffing() {
        let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0";
        assert_eq!(sniff(png), Some("image/png"));
        assert_eq!(sniff(b"%PDF-1.7\n"), Some("application/pdf"));
        assert_eq!(
            sniff(b"\xef\xbb\xbf  <?xml version=\"1.0\"?><svg xmlns=\"\">"),
            Some("image/svg+xml")
        );
        assert_eq!(sniff(b"<!DOCTYPE html><p>"), Some("text/html"));
        assert_eq!(sniff(b"just text"), None);
    }

    #[test]
    fn patterns() {
        assert!(type_matches("image/*", "image/png"));
        assert!(!type_matches("image/*", "application/pdf"));
        assert!(type_matches("application/pdf", "application/pdf"));
        assert!(accepts("image/*, application/pdf", "application/pdf"));
        assert!(!inline("image/svg+xml") && !inline("text/html") && inline("image/png"));
    }

    #[test]
    fn only_the_type_itself_allows_opaque_files() {
        let with = |types: &[&str]| MediaSettings {
            allowed_types: types.iter().map(|t| t.to_string()).collect(),
            ..Default::default()
        };
        assert!(!takes_opaque(&MediaSettings::default()));
        assert!(!takes_opaque(&with(&["*/*", "*", "application/*"])));
        assert!(takes_opaque(&with(&["image/*", "application/octet-stream"])));
    }

    #[test]
    fn filenames() {
        assert_eq!(clean_filename("../../etc/passwd"), "passwd");
        assert_eq!(clean_filename("C:\\x\\a \"b\".png"), "a _b_.png");
        assert_eq!(clean_filename("..."), "file");
        assert_eq!(clean_filename("\u{0}a\nb.png"), "ab.png");
        assert_eq!(percent_encode("a b/ü.png"), "a%20b%2F%C3%BC.png");
    }
}
