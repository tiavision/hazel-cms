//! `upload_file`: how an agent adds a file.
//!
//! A small file comes with the call, as Base64. A model writes such text slowly and not without mistakes, so for
//! any other file the tool answers with an address, and the agent's own tools send the bytes there (`curl -T`). The
//! address stands for the call it was made in: the file is uploaded with the credentials of that call, which are
//! checked again when it comes. It works for one file and for a quarter of an hour; a restart ends it, too.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use futures_util::StreamExt;
use http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use serde_json::{Map, Value, json};

use super::{ApiFail, Ctx, ToolFail, ToolOut, arg};
use crate::error::ApiError;
use crate::state::AppState;

/// How long an address waits for its file.
const VALID: Duration = Duration::from_secs(15 * 60);
/// How many addresses one caller can have waiting; another one ends the oldest.
const MAX_WAITING: usize = 16;
/// The largest file that comes with the call, in Base64. The request as a whole may have [`super::MAX_BODY`].
const MAX_INLINE: usize = 900 * 1024;

/// The uploads that agents were given an address for.
#[derive(Default)]
pub(crate) struct Tickets(Mutex<HashMap<String, Ticket>>);

struct Ticket {
    by: String,
    /// What the call came with: the caller's credentials.
    headers: HeaderMap,
    extensions: http::Extensions,
    space: Option<String>,
    filename: String,
    alt: String,
    made: Instant,
}

impl Tickets {
    fn add(&self, id: String, ticket: Ticket) {
        let mut all = self.0.lock().expect("tickets lock");
        all.retain(|_, t| t.made.elapsed() < VALID);
        let mine = all.iter().filter(|(_, t)| t.by == ticket.by);
        if mine.clone().count() >= MAX_WAITING {
            let oldest = mine.min_by_key(|(_, t)| t.made).map(|(id, _)| id.clone());
            oldest.and_then(|id| all.remove(&id));
        }
        all.insert(id, ticket);
    }

    /// Takes a ticket out, so that it cannot be used twice.
    fn take(&self, id: &str) -> Option<Ticket> {
        let mut all = self.0.lock().expect("tickets lock");
        all.remove(id).filter(|t| t.made.elapsed() < VALID)
    }

    pub(crate) fn forget_old(&self) {
        let mut all = self.0.lock().expect("tickets lock");
        all.retain(|_, t| t.made.elapsed() < VALID);
    }

    /// Puts one back whose file was not stored, to be tried again.
    fn give_back(&self, id: String, ticket: Ticket) {
        self.0.lock().expect("tickets lock").insert(id, ticket);
    }
}

pub(super) fn tool() -> Value {
    super::write::tool(
        "upload_file",
        "Upload a file",
        "Adds a picture or another file to the media library, or with `space` to that space. Leave out `content`: the answer has an address to send the file to, for example with curl. The answer to that has the file's id, for media fields, and the Markdown that shows it in a page. Readers cannot see the file until a page that uses it is published.",
        json!({
            "filename": { "type": "string", "minLength": 1, "maxLength": 200, "description": "The name of the file, with its ending." },
            "alt": { "type": "string", "maxLength": 1000, "description": "For a picture: what it shows, for people who cannot see it." },
            "content": { "type": "string", "minLength": 1, "maxLength": MAX_INLINE, "description": "The whole file as Base64. Only for a very small file, or where you cannot send a request of your own." },
        }),
        &["filename"],
    )
}

pub(super) async fn upload_file(ctx: &Ctx, args: &Map<String, Value>) -> ToolOut {
    let filename = crate::media::clean_filename(arg(args, "filename").unwrap_or_default());
    let alt = arg(args, "alt").unwrap_or_default();
    if let Some(content) = arg(args, "content") {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(content.split_whitespace().collect::<String>())
            .map_err(|e| ToolFail(format!("`content` is not Base64: {e}. Nothing was uploaded")))?;
        let media = store(ctx, &filename, alt, Body::from(bytes)).await?;
        return Ok(uploaded(&media));
    }
    // Said now, not once the file has been sent.
    let by = may_upload(ctx).await.map_err(|e| {
        ToolFail(format!(
            "not allowed: {}",
            e.body["message"].as_str().unwrap_or("no upload")
        ))
    })?;
    let id = crate::auth::keys::random_token(32);
    let path = ctx.state.url(&format!("/mcp/uploads/{id}"));
    let origin = ctx.state.public_url().map(|u| u.trim_end_matches('/'));
    let url = format!("{}{path}", origin.unwrap_or_default());
    ctx.state.mcp_uploads().add(
        id,
        Ticket {
            by,
            headers: ctx.headers.clone(),
            extensions: ctx.extensions.clone(),
            space: ctx.space.clone(),
            filename: filename.clone(),
            alt: alt.to_owned(),
            made: Instant::now(),
        },
    );
    let minutes = VALID.as_secs() / 60;
    let whose = if origin.is_some() {
        ""
    } else {
        " (on the host of this MCP server)"
    };
    let text = format!(
        "Send the file as the body of a PUT request to this address{whose}:\n\n{url}\n\nFor example: curl -T '<path of the \
         file>' '{url}'\n\nIt takes one file, within {minutes} minutes, and needs no other sign-in, so do not pass it on. The answer has the \
         file's `id` and the `markdown` for a page."
    );
    let max = ctx.state.media_settings().largest(false);
    let out = json!({ "upload_url": url, "method": "PUT", "filename": filename, "expires_in": VALID.as_secs(), "max_bytes": max });
    Ok((text, out))
}

/// Whether the caller may upload where the call is about, and who they are.
async fn may_upload(ctx: &Ctx) -> Result<String, ApiError> {
    use axum::extract::FromRequestParts;
    // As a request that writes, so a session needs its header here, too.
    let mut req = http::Request::new(());
    *req.method_mut() = Method::POST;
    *req.headers_mut() = ctx.headers.clone();
    *req.extensions_mut() = ctx.extensions.clone();
    let mut access = crate::auth::Access::from_request_parts(&mut req.into_parts().0, &ctx.state).await?;
    if let Some(space) = &ctx.space {
        access = crate::spaces::enter(&ctx.state, &access, space).await?;
    }
    access.require(crate::auth::Action::UploadMedia)?;
    crate::media::blobs(&ctx.state)?;
    Ok(access.id)
}

/// Uploads a file through the admin API, as the caller. `filename` is a clean one.
async fn store(ctx: &Ctx, filename: &str, alt: &str, file: Body) -> Result<Value, ApiFail> {
    let boundary = format!("hazel{}", crate::auth::keys::random_token(24));
    let before = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"alt\"\r\n\r\n{alt}\r\n--{boundary}\r\nContent-Disposition: \
         form-data; name=\"file\"; filename=\"{filename}\"\r\n\r\n"
    );
    let after = format!("\r\n--{boundary}--\r\n");
    let part = |s: String| futures_util::stream::iter([Ok::<_, axum::Error>(Bytes::from(s))]);
    let form = part(before).chain(file.into_data_stream()).chain(part(after));
    let form_type = HeaderValue::from_str(&format!("multipart/form-data; boundary={boundary}")).expect("ASCII");
    ctx.send(
        Method::POST,
        "/admin/api/media",
        Some(form_type),
        Body::from_stream(form),
        None,
    )
    .await
}

/// What an agent needs of a file it uploaded.
fn uploaded(media: &Value) -> (String, Value) {
    let mut out = json!({ "markdown": markdown(media) });
    for k in [
        "id",
        "filename",
        "mime_type",
        "size",
        "width",
        "height",
        "alt",
        "url",
        "space",
    ] {
        if let Some(v) = media.get(k).filter(|v| !v.is_null()) {
            out[k] = v.clone();
        }
    }
    let text = format!(
        "Uploaded {}.\n\n- id: {} (for a media field)\n- markdown: {}\n\nReaders cannot see it until a page that uses it is \
         published.",
        media["filename"].as_str().unwrap_or_default(),
        media["id"].as_str().unwrap_or_default(),
        out["markdown"].as_str().unwrap_or_default(),
    );
    (text, out)
}

/// A picture as an image, any other file as a link.
fn markdown(media: &Value) -> String {
    let get = |k: &str| media[k].as_str().unwrap_or_default();
    let is_image = get("mime_type").starts_with("image/");
    let text = if is_image { get("alt") } else { get("filename") };
    let mut label = String::new();
    for c in text.chars() {
        if matches!(c, '[' | ']' | '\\') {
            label.push('\\');
        }
        label.push(if c.is_control() { ' ' } else { c });
    }
    format!("{}[{label}]({})", if is_image { "!" } else { "" }, get("url"))
}

/// `PUT /mcp/uploads/{ticket}`: the file for an address that `upload_file` gave out.
pub(crate) async fn receive(State(state): State<AppState>, Path(id): Path<String>, body: Body) -> Response {
    let Some(ticket) = state.mcp_uploads().take(&id) else {
        return ApiError::not_found("this address has been used or is too old; call `upload_file` again")
            .into_response();
    };
    let ctx = Ctx {
        state: state.clone(),
        headers: ticket.headers.clone(),
        extensions: ticket.extensions.clone(),
        reader: super::Reader::Drafts,
        may: super::May::default(),
        locale: None,
        space: ticket.space.clone(),
    };
    let res = match store(&ctx, &ticket.filename, &ticket.alt, body).await {
        Ok(media) => (StatusCode::CREATED, axum::Json(uploaded(&media).1)).into_response(),
        Err(e) => {
            state.mcp_uploads().give_back(id, ticket);
            (e.status, axum::Json(e.body)).into_response()
        }
    };
    let mut headers = HeaderMap::new();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    (headers, res).into_response()
}
