//! Uploads in parts: a large file that is stored without being looked into (`?opaque=true` for a whole one) comes in
//! several requests, one after another. A connection that breaks costs the part under way, a proxy need not let a large
//! request through, and a client can make the file while it sends it.
//!
//! What has come is in a file without a name beside the database, and which uploads there are is in memory: a restart ends
//! them, and so does an hour without a part.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use hazel_cms_core::FieldError;
use hazel_cms_store::Media;
use serde::Serialize;
use serde_json::{Value, json};
use utoipa::ToSchema;

use crate::auth::{Access, Action};
use crate::body::json_body;
use crate::error::ApiError;
use crate::media::{self, Incoming, MediaBody, Spool};
use crate::state::AppState;

/// The largest part, in bytes. It is held in memory until all of it has come.
pub const MAX_PART: usize = 8 << 20;
/// How long an upload waits for its next part.
const IDLE: Duration = Duration::from_secs(60 * 60);
/// Uploads one person can have under way; another one ends the one that has waited longest.
const MAX_OPEN: usize = 16;
/// Says which byte of the file a part begins with.
const OFFSET: &str = "upload-offset";

/// The uploads under way, by id.
#[derive(Default)]
pub(crate) struct Uploads(Mutex<HashMap<String, Arc<Upload>>>);

struct Upload {
    by: String,
    /// The scope of the space the file is for.
    space: Option<String>,
    filename: String,
    alt: String,
    size: u64,
    touched: Mutex<Instant>,
    progress: Arc<tokio::sync::Mutex<Progress>>,
}

#[derive(Default)]
enum Progress {
    Coming(Spool),
    Stored(Box<Media>),
    /// It could not be written.
    #[default]
    Lost,
}

impl Upload {
    fn idle(&self) -> Duration {
        self.touched.lock().expect("upload lock").elapsed()
    }
    fn touch(&self) {
        *self.touched.lock().expect("upload lock") = Instant::now();
    }
}

impl Uploads {
    fn add(&self, id: String, upload: Upload) {
        let mut all = self.0.lock().expect("uploads lock");
        all.retain(|_, u| u.idle() < IDLE);
        let mine: Vec<_> = all.iter().filter(|(_, u)| u.by == upload.by).collect();
        if mine.len() >= MAX_OPEN {
            let longest = mine.iter().max_by_key(|(_, u)| u.idle()).map(|(id, _)| (*id).clone());
            longest.and_then(|id| all.remove(&id));
        }
        all.insert(id, Arc::new(upload));
    }

    fn get(&self, id: &str) -> Option<Arc<Upload>> {
        self.0.lock().expect("uploads lock").get(id).cloned()
    }

    fn forget_idle(&self) {
        self.0.lock().expect("uploads lock").retain(|_, u| u.idle() < IDLE);
    }

    fn remove(&self, id: &str) {
        self.0.lock().expect("uploads lock").remove(id);
    }
}

/// Forgets the uploads that nobody goes on with, and what had come of them.
pub fn forget_idle_uploads(state: &AppState) {
    state.uploads().forget_idle();
    state.mcp_uploads().forget_old();
}

/// A file that is to come in parts.
#[derive(ToSchema)]
#[allow(dead_code)] // documents the request body only
pub struct UploadStart {
    #[schema(min_length = 1, max_length = 200)]
    filename: String,
    /// The size of the whole file, in bytes.
    #[schema(minimum = 1)]
    size: u64,
    #[schema(max_length = 1000)]
    alt: Option<String>,
}

/// An upload in parts.
#[derive(Debug, Serialize, ToSchema)]
pub struct UploadBody {
    pub id: String,
    /// How many bytes of the file have come: where the next part begins.
    pub offset: u64,
    /// The size of the whole file.
    pub size: u64,
    /// The largest part that is taken, in bytes.
    pub max_part: u64,
}

/// 409: the part does not begin where the upload is, or the file is not all there yet.
#[derive(Debug, Serialize, ToSchema)]
pub struct UploadConflictBody {
    /// Always `upload_offset`.
    pub code: String,
    pub message: String,
    /// Where the next part begins.
    pub offset: u64,
}

fn elsewhere(offset: u64) -> ApiError {
    ApiError {
        status: StatusCode::CONFLICT,
        body: json!(UploadConflictBody {
            code: "upload_offset".to_owned(),
            message: format!("the next part begins at byte {offset}"),
            offset,
        }),
    }
}

fn gone() -> ApiError {
    ApiError::not_found("no such upload; start it again")
}

fn scope(access: &Access) -> Option<String> {
    access.space.as_ref().map(|s| s.scope.clone())
}

/// The upload `id`, if the caller began it for the space the request names.
fn own(state: &AppState, access: &Access, id: &str) -> Result<Arc<Upload>, ApiError> {
    access.require(Action::UploadMedia)?;
    let upload = state.uploads().get(id).filter(|u| u.idle() < IDLE).ok_or_else(gone)?;
    if upload.by != access.id || upload.space != scope(access) {
        return Err(gone());
    }
    upload.touch();
    Ok(upload)
}

fn shown(id: String, upload: &Upload, progress: &Progress) -> Result<UploadBody, ApiError> {
    Ok(UploadBody {
        id,
        offset: match progress {
            Progress::Coming(s) => s.size(),
            Progress::Stored(_) => upload.size,
            Progress::Lost => return Err(gone()),
        },
        size: upload.size,
        max_part: MAX_PART as u64,
    })
}

/// Work that goes on when the request it came with is broken off: the file and what is said about it stay as one.
async fn finished<T: Send + 'static>(
    work: impl Future<Output = Result<T, ApiError>> + Send + 'static,
) -> Result<T, ApiError> {
    tokio::spawn(work)
        .await
        .map_err(|e| ApiError::internal(format!("an upload stopped: {e}")))?
}

/// Begin an upload in parts, for a large file that is stored as it is (as with `opaque=true` on an upload in one request).
/// Send the parts one after another, then finish it. An upload ends an hour after its last part, and when the CMS restarts.
#[utoipa::path(
    post,
    path = "/admin/api/media/uploads",
    operation_id = "startUpload",
    tags = ["Media"],
    params(("space" = Option<String>, Query, description = "The space the file is for. The other requests of this upload name it, too.")),
    request_body(content = UploadStart),
    responses(
        (status = 201, description = "Begun", body = UploadBody),
        (status = 400, description = "Not JSON, or a bad query", body = crate::error::ErrorBody),
        (status = 401, description = "Not signed in", body = crate::error::UnauthenticatedBody),
        (status = 403, description = "Not allowed", body = crate::error::ErrorBody),
        (status = 404, description = "No such space", body = crate::error::ErrorBody),
        (status = 413, description = "Larger than the upload limit", body = crate::error::ErrorBody),
        (status = 415, description = "The body is not JSON, or this CMS looks into every file", body = crate::error::ErrorBody),
        (status = 422, description = "Invalid values", body = crate::error::ValidationErrorBody),
    )
)]
pub async fn start_upload(
    State(state): State<AppState>,
    access: Access,
    headers: HeaderMap,
    bytes: Bytes,
) -> Result<Response, ApiError> {
    access.require(Action::UploadMedia)?;
    media::blobs(&state)?;
    media::require_opaque(&state)?;
    let Value::Object(body) = json_body(&headers, &bytes)? else {
        return Err(ApiError::validation(vec![FieldError::new("", "send an object")]));
    };
    let (mut filename, mut size, mut alt, mut errors) = (None, None, String::new(), vec![]);
    for (k, v) in &body {
        match (k.as_str(), v) {
            ("filename", Value::String(s)) if !s.trim().is_empty() && s.chars().count() <= 200 => {
                filename = Some(media::clean_filename(s));
            }
            ("filename", _) => {
                errors.push(FieldError::new("/filename", "a name of 1 to 200 characters").with_code("name"))
            }
            ("size", v) if v.as_u64().is_some_and(|n| n > 0) => size = v.as_u64(),
            ("size", _) => errors.push(FieldError::new("/size", "a number of bytes, at least 1")),
            ("alt", Value::Null) => {}
            ("alt", Value::String(s)) if s.chars().count() <= 1000 => alt = s.trim().to_owned(),
            ("alt", _) => errors.push(FieldError::new("/alt", "a text of at most 1000 characters")),
            (other, _) => errors.push(FieldError::new(format!("/{other}"), "unknown property")),
        }
    }
    for (missing, name) in [(filename.is_none(), "filename"), (size.is_none(), "size")] {
        if missing && !body.contains_key(name) {
            errors.push(FieldError::new(format!("/{name}"), "required").with_code("required"));
        }
    }
    let (Some(filename), Some(size), true) = (filename, size, errors.is_empty()) else {
        return Err(ApiError::validation(errors));
    };
    let max = state.media_settings().largest(true);
    if size > max {
        return Err(media::too_large(max));
    }
    let id = hazel_cms_core::entry::new_id();
    let progress = Progress::Coming(Spool::new(Some(crate::transfer::scratch(&state)?)));
    let upload = Upload {
        by: access.id.clone(),
        space: scope(&access),
        filename,
        alt,
        size,
        touched: Mutex::new(Instant::now()),
        progress: Arc::default(),
    };
    let body = shown(id.clone(), &upload, &progress)?;
    *upload.progress.lock().await = progress;
    state.uploads().add(id, upload);
    Ok((StatusCode::CREATED, Json(body)).into_response())
}

/// How far an upload is: where to go on after a connection broke.
#[utoipa::path(
    get,
    path = "/admin/api/media/uploads/{id}",
    operation_id = "getUpload",
    tags = ["Media"],
    params(("id" = String, Path), ("space" = Option<String>, Query, description = "The space it was begun for.")),
    responses(
        (status = 200, description = "The upload", body = UploadBody),
        (status = 400, description = "A bad query", body = crate::error::ErrorBody),
        (status = 401, description = "Not signed in", body = crate::error::UnauthenticatedBody),
        (status = 403, description = "Not allowed", body = crate::error::ErrorBody),
        (status = 404, description = "No such upload, or no longer", body = crate::error::ErrorBody),
    )
)]
pub async fn get_upload(
    State(state): State<AppState>,
    access: Access,
    Path(id): Path<String>,
) -> Result<Json<UploadBody>, ApiError> {
    let upload = own(&state, &access, &id)?;
    let progress = upload.progress.lock().await;
    Ok(Json(shown(id, &upload, &progress)?))
}

/// Send the next part of a file: its bytes as they are, at most `max_part`. A part that does not come whole does not count.
#[utoipa::path(
    patch,
    path = "/admin/api/media/uploads/{id}",
    operation_id = "sendUploadPart",
    tags = ["Media"],
    params(("id" = String, Path), ("space" = Option<String>, Query, description = "The space it was begun for."),
        ("Upload-Offset" = u64, Header, description = "Which byte of the file the part begins with: the `offset` of the answer before.")),
    request_body(content_type = "application/octet-stream", content = String, description = "The part"),
    responses(
        (status = 200, description = "The part is there", body = UploadBody),
        (status = 400, description = "An empty part, a bad offset or a bad query", body = crate::error::ErrorBody),
        (status = 401, description = "Not signed in", body = crate::error::UnauthenticatedBody),
        (status = 403, description = "Not allowed", body = crate::error::ErrorBody),
        (status = 404, description = "No such upload, or no longer", body = crate::error::ErrorBody),
        (status = 409, description = "The upload is elsewhere", body = UploadConflictBody),
        (status = 413, description = "The part is too large, or goes past the end of the file", body = crate::error::ErrorBody),
    )
)]
pub async fn send_upload_part(
    State(state): State<AppState>,
    access: Access,
    Path(id): Path<String>,
    headers: HeaderMap,
    part: Result<Bytes, axum::extract::rejection::BytesRejection>,
) -> Result<Json<UploadBody>, ApiError> {
    let upload = own(&state, &access, &id)?;
    let part = part.map_err(|e| match e.status() {
        StatusCode::PAYLOAD_TOO_LARGE => {
            ApiError::payload_too_large(format!("a part has at most {} MB", MAX_PART >> 20))
        }
        _ => ApiError::bad_request(format!("could not read the part: {e}")),
    })?;
    let offset: u64 = headers
        .get(OFFSET)
        .and_then(|v| v.to_str().ok()?.parse().ok())
        .ok_or_else(|| ApiError::bad_request("`Upload-Offset` says which byte the part begins with"))?;
    if part.is_empty() {
        return Err(ApiError::bad_request("the part is empty"));
    }
    let mut progress = upload.progress.clone().lock_owned().await;
    let size = upload.size;
    let answer = finished(async move {
        let at = match &*progress {
            Progress::Coming(s) => s.size(),
            Progress::Stored(_) => size,
            Progress::Lost => return Err(gone()),
        };
        if at != offset {
            return Err(elsewhere(at));
        }
        if part.len() as u64 > size - at {
            return Err(ApiError::payload_too_large(format!("the file has {size} bytes")));
        }
        if let Progress::Coming(spool) = std::mem::take(&mut *progress) {
            *progress = Progress::Coming(spool.take(vec![part]).await?);
        }
        shown(id, &upload, &progress).map(|body| (body, upload))
    });
    let (body, upload) = answer.await?;
    upload.touch();
    Ok(Json(body))
}

/// Finish an upload whose parts are all there: the file is then in the library or its space. Asked again, it answers the same.
#[utoipa::path(
    post,
    path = "/admin/api/media/uploads/{id}/finish",
    operation_id = "finishUpload",
    tags = ["Media"],
    params(("id" = String, Path), ("space" = Option<String>, Query, description = "The space it was begun for.")),
    responses(
        (status = 201, description = "Uploaded", body = MediaBody,
         headers(("Location" = String, description = "The new item"))),
        (status = 400, description = "A bad query", body = crate::error::ErrorBody),
        (status = 401, description = "Not signed in", body = crate::error::UnauthenticatedBody),
        (status = 403, description = "Not allowed", body = crate::error::ErrorBody),
        (status = 404, description = "No such upload, or no longer", body = crate::error::ErrorBody),
        (status = 409, description = "Not all of the file is there", body = UploadConflictBody),
    )
)]
pub async fn finish_upload(
    State(state): State<AppState>,
    access: Access,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let upload = own(&state, &access, &id)?;
    let mut progress = upload.progress.clone().lock_owned().await;
    let (at, by) = (state.clone(), access.id.clone());
    let media = finished(async move {
        match &*progress {
            Progress::Stored(media) => return Ok((**media).clone()),
            Progress::Lost => return Err(gone()),
            Progress::Coming(s) if s.size() != upload.size => return Err(elsewhere(s.size())),
            Progress::Coming(_) => {}
        }
        let Progress::Coming(spool) = std::mem::take(&mut *progress) else {
            return Err(gone());
        };
        let blobs = media::blobs(&at)?.clone();
        let (name, space) = (upload.filename.clone(), upload.space.clone());
        let media = media::store_media(
            &at,
            &blobs,
            None,
            name,
            Incoming::Spooled(spool),
            &upload.alt,
            &by,
            space,
        )
        .await?;
        if media.space.is_none() {
            at.audit(&by, "media.upload", None, Some(&media.id), None).await;
        }
        *progress = Progress::Stored(Box::new(media.clone()));
        upload.touch();
        Ok(media)
    })
    .await?;
    Ok(media::created(&state, &media, &access))
}

/// Give up an upload: what has come of it is deleted. A finished one stays in the library.
#[utoipa::path(
    delete,
    path = "/admin/api/media/uploads/{id}",
    operation_id = "cancelUpload",
    tags = ["Media"],
    params(("id" = String, Path), ("space" = Option<String>, Query, description = "The space it was begun for.")),
    responses(
        (status = 204, description = "Given up"),
        (status = 400, description = "A bad query", body = crate::error::ErrorBody),
        (status = 401, description = "Not signed in", body = crate::error::UnauthenticatedBody),
        (status = 403, description = "Not allowed", body = crate::error::ErrorBody),
        (status = 404, description = "No such upload, or no longer", body = crate::error::ErrorBody),
    )
)]
pub async fn cancel_upload(
    State(state): State<AppState>,
    access: Access,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    own(&state, &access, &id)?;
    state.uploads().remove(&id);
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_upload_nobody_goes_on_with_is_forgotten() {
        let uploads = Uploads::default();
        for (id, minutes) in [("old", 60), ("new", 59)] {
            let touched = Instant::now().checked_sub(Duration::from_secs(minutes * 60)).unwrap();
            let upload = Upload {
                by: "ann".to_owned(),
                space: None,
                filename: "a".to_owned(),
                alt: String::new(),
                size: 1,
                touched: Mutex::new(touched),
                progress: Arc::default(),
            };
            uploads.0.lock().unwrap().insert(id.to_owned(), Arc::new(upload));
        }
        uploads.forget_idle();
        assert!(uploads.get("old").is_none() && uploads.get("new").is_some());
    }
}
