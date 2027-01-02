//! An MCP server at `/mcp`, so AI agents can read the content, comment on it and, where that is turned on, write drafts.
//!
//! Streamable HTTP, stateless: every request is one POST answered with one JSON object. Both
//! protocol eras are served on the same endpoint: the per-request `_meta` revision (2026-07-28)
//! and the `initialize`-based revisions before it (2025-03-26 to 2025-11-25). Nothing is kept
//! between requests, so there are no session ids and no GET stream.
//!
//! Who may do what is the APIs' business: each tool is answered by requests to the public
//! or admin API, made inside the process with the caller's own headers. A caller that may read
//! drafts through the admin API (a session, the host's identity, a `read:drafts` key) may ask
//! for drafts; everyone else reads published content through the public API. So nothing is
//! visible here that the caller could not read there.
//!
//! The tools that write ([`write`]) exist with [`AppState::mcp_write_drafts`] only. [`upload`] takes files. Those for
//! [`comments`] are there while some collection takes comments.
//!
//! What is kept in spaces is read and written through the admin API only: a tool's `space` is sent along as `?space=`,
//! and the API decides whether the caller is in it.

mod comments;
pub(crate) mod upload;
mod write;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use hazel_cms_core::{FieldKind, Model};
use http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use serde_json::{Map, Value, json};
use tower::ServiceExt;

use crate::state::AppState;

/// The per-request (`_meta`) revision.
const MODERN: &str = "2026-07-28";
/// The `initialize`-based revisions served, newest first.
const LEGACY: [&str; 3] = ["2025-11-25", "2025-06-18", "2025-03-26"];
const META_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
const MAX_BODY: usize = 1024 * 1024;
const RESOURCES_PAGE: usize = 100;

const HEADER_MISMATCH: i64 = -32020;
const UNSUPPORTED_VERSION: i64 = -32022;

const INSTRUCTIONS: &str = "Access to the content of a hazel-cms server, such as a wiki. \
Start with `search` (full text, any language the site is set up for) or `tree` (the page \
hierarchy), then read pages with `get_page`. Markdown links of the form `entry:<id>~slug` point \
at other entries: pass the id to `get_page`. `list_models` and `describe_model` tell what \
collections exist and what their fields mean. Published content is the default; callers allowed \
to see drafts can pass `drafts: true`.";

/// The instructions of this server. They are the same for every caller, as they may be cached for all.
fn instructions(state: &AppState) -> String {
    let mut out = INSTRUCTIONS.to_owned();
    if has_shared_spaces(state) {
        out.push_str(
            " Some collections are kept in spaces, each with pages and files of its own: `list_spaces` names \
the caller's, and the other tools take the id as `space`. Without it, such a collection is the caller's personal one. \
In a space, drafts are always included for those who may edit there.",
        );
    }
    if comments::on(state) {
        out.push(' ');
        out.push_str(comments::INSTRUCTIONS);
    }
    if state.mcp_write_drafts() {
        out.push(' ');
        out.push_str(write::INSTRUCTIONS);
    }
    out
}

/// Whether there are collections that people share in spaces.
fn has_shared_spaces(state: &AppState) -> bool {
    state.models().iter().any(|m| m.spaces)
}

fn all_versions() -> Vec<&'static str> {
    std::iter::once(MODERN).chain(LEGACY).collect()
}

/// A JSON-RPC error with an HTTP status.
struct RpcError {
    status: StatusCode,
    code: i64,
    message: String,
    data: Option<Value>,
}

impl RpcError {
    fn new(status: StatusCode, code: i64, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
            data: None,
        }
    }
    fn invalid_params(message: impl Into<String>) -> Self {
        Self::new(StatusCode::OK, -32602, message)
    }
}

fn rpc_response(status: StatusCode, body: Value) -> Response {
    let mut r = (status, axum::Json(body)).into_response();
    r.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

fn error_response(id: &Value, e: RpcError) -> Response {
    let mut err = json!({ "code": e.code, "message": e.message });
    if let Some(d) = e.data {
        err["data"] = d;
    }
    let mut body = json!({ "jsonrpc": "2.0", "error": err });
    if !id.is_null() {
        body["id"] = id.clone();
    }
    rpc_response(e.status, body)
}

/// `GET` and `DELETE /mcp`: there is no stream and no session to end.
pub async fn not_allowed() -> Response {
    let mut r = error_response(
        &Value::Null,
        RpcError::new(
            StatusCode::METHOD_NOT_ALLOWED,
            -32600,
            "this MCP server answers POST requests only",
        ),
    );
    r.headers_mut().insert(header::ALLOW, HeaderValue::from_static("POST"));
    r
}

/// The caller, as far as the tools care.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reader {
    /// May read drafts through the admin API (within its role and collection limits).
    Drafts,
    /// Reads published content through the public API.
    Public,
}

/// The tools that the caller is offered, beside those that read content.
#[derive(Clone, Copy, Default)]
struct May {
    /// Those that write: they are turned on, and there is something the caller may write.
    write: bool,
    read_comments: bool,
    comment: bool,
}

/// What a request carries over to the API calls it makes.
#[derive(Clone)]
struct Ctx {
    state: AppState,
    headers: HeaderMap,
    extensions: http::Extensions,
    reader: Reader,
    may: May,
    /// The language a tool call asked for: sent as `locale` (with `fallback=true`) on every
    /// API call it makes.
    locale: Option<String>,
    /// The space a tool call is about: sent as `space` on every call to the admin API that takes one.
    space: Option<String>,
}

/// The routes of the admin API that take `?space=`, and that tools call.
fn takes_space(path: &str) -> bool {
    ["/admin/api/collections/", "/admin/api/search", "/admin/api/media"]
        .iter()
        .any(|p| path.starts_with(p))
}

/// An API call that failed: its status and message.
struct ApiFail {
    status: StatusCode,
    message: String,
    /// The error's body, as the API sent it.
    body: Value,
}

impl Ctx {
    /// `GET path` on the CMS router, as the caller.
    async fn get(&self, path: &str) -> Result<Value, ApiFail> {
        let path = match &self.locale {
            Some(l) => format!(
                "{path}{}locale={}&fallback=true",
                if path.contains('?') { '&' } else { '?' },
                enc(l)
            ),
            None => path.to_owned(),
        };
        self.request(Method::GET, &path, None, None).await
    }

    /// A request to the CMS router, as the caller: with their own headers, so what the admin API asks of a
    /// request that writes (`X-CMS-Request` with a session) is asked here, too. `rev` is sent as `If-Match`.
    async fn request(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
        rev: Option<i64>,
    ) -> Result<Value, ApiFail> {
        let json = body.as_ref().map(|_| HeaderValue::from_static("application/json"));
        let body = body.map_or_else(Body::empty, |b| Body::from(b.to_string()));
        self.send(method, path, json, body, rev).await
    }

    /// [`Ctx::request`] with a body of any kind.
    async fn send(
        &self,
        method: Method,
        path: &str,
        content_type: Option<HeaderValue>,
        body: Body,
        rev: Option<i64>,
    ) -> Result<Value, ApiFail> {
        let uri = match &self.space {
            Some(s) if takes_space(path) => {
                format!(
                    "{path}{}space={}",
                    if path.contains('?') { '&' } else { '?' },
                    segment(s)
                )
            }
            _ => path.to_owned(),
        };
        let mut req = http::Request::builder()
            .method(method)
            .uri(uri)
            .body(body)
            .expect("a valid request");
        let mut headers = self.headers.clone();
        for h in [
            header::CONTENT_TYPE,
            header::CONTENT_LENGTH,
            header::ACCEPT_ENCODING,
            header::IF_MATCH,
        ] {
            headers.remove(h);
        }
        if let Some(t) = content_type {
            headers.insert(header::CONTENT_TYPE, t);
        }
        if let Some(rev) = rev {
            headers.insert(header::IF_MATCH, HeaderValue::from(rev));
        }
        headers.insert(header::ACCEPT, HeaderValue::from_static("application/json"));
        *req.headers_mut() = headers;
        *req.extensions_mut() = self.extensions.clone();
        let res = crate::router(self.state.clone())
            .oneshot(req)
            .await
            .unwrap_or_else(|e| match e {});
        let status = res.status();
        let bytes = axum::body::to_bytes(res.into_body(), 64 * 1024 * 1024)
            .await
            .unwrap_or_default();
        let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        if status.is_success() {
            Ok(body)
        } else {
            let mut message = body["message"].as_str().unwrap_or("request failed").to_owned();
            if let Some(errs) = body["errors"].as_array() {
                let parts: Vec<String> = errs
                    .iter()
                    .filter_map(|e| {
                        let message = e["message"].as_str()?;
                        Some(match e["path"].as_str().filter(|p| !p.is_empty()) {
                            Some(path) => format!("{path}: {message}"),
                            None => message.to_owned(),
                        })
                    })
                    .collect();
                if !parts.is_empty() {
                    message = parts.join("; ");
                }
            }
            Err(ApiFail { status, message, body })
        }
    }
}

/// Who is calling, and what they may do: asks `/admin/api/me` with the caller's headers.
async fn reader(
    state: &AppState,
    headers: &HeaderMap,
    extensions: &http::Extensions,
) -> Result<(Reader, May), RpcError> {
    let probe = Ctx {
        state: state.clone(),
        headers: headers.clone(),
        extensions: extensions.clone(),
        reader: Reader::Public,
        may: May::default(),
        locale: None,
        space: None,
    };
    let has_bearer = headers.contains_key(header::AUTHORIZATION);
    match probe.get("/admin/api/me").await {
        Ok(me) => {
            let scopes: Vec<&str> = me["scopes"]
                .as_array()
                .map(|s| s.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            let key = me["via"] == "api_key";
            let has = |starts: &[&str]| {
                let content = || scopes.iter().filter(|s| !s.ends_with(":media"));
                content().any(|s| starts.iter().any(|p| s.starts_with(p)))
            };
            let comments = comments::on(state);
            let drafts = if key {
                scopes
                    .iter()
                    .any(|s| *s == "read:drafts" || s.starts_with("write:") || s.starts_with("draft:"))
                    || has(&["comment:"])
            } else {
                !me["role"].is_null()
            };
            let writes = if key {
                has(&["write:", "draft:"])
            } else {
                match me["role"].as_str() {
                    None => false,
                    // A viewer writes in their personal space only.
                    Some("viewer") => state.models().iter().any(|m| m.is_scoped()),
                    Some(_) => true,
                }
            };
            if drafts {
                let may = May {
                    write: writes && state.mcp_write_drafts(),
                    read_comments: comments,
                    comment: comments && (!key || has(&["write:", "draft:", "comment:"])),
                };
                return Ok((Reader::Drafts, may));
            }
            if key && !scopes.contains(&"read:public") {
                return Err(RpcError::new(
                    StatusCode::FORBIDDEN,
                    -32600,
                    "the API key needs the scope read:public or read:drafts",
                ));
            }
            Ok((Reader::Public, May::default()))
        }
        Err(e) if has_bearer && e.status == StatusCode::UNAUTHORIZED => {
            Err(RpcError::new(StatusCode::UNAUTHORIZED, -32600, e.message))
        }
        Err(_) if state.auth().config.public_api_key_required => Err(RpcError::new(
            StatusCode::UNAUTHORIZED,
            -32600,
            "this MCP server needs an API key (Authorization: Bearer)",
        )),
        Err(_) => Ok((Reader::Public, May::default())),
    }
}

/// Whether the `Origin` header, when sent, is this server's own (DNS rebinding protection).
fn origin_ok(state: &AppState, headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else {
        return true;
    };
    if state
        .public_url()
        .is_some_and(|u| u.trim_end_matches('/').eq_ignore_ascii_case(origin))
    {
        return true;
    }
    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("");
    let origin_host = origin.split_once("://").map_or("", |(_, h)| h);
    !host.is_empty() && origin_host.eq_ignore_ascii_case(host)
}

/// Decodes the `=?base64?…?=` form of a header value.
fn header_text(v: &HeaderValue) -> Option<String> {
    let s = v.to_str().ok()?;
    match s.strip_prefix("=?base64?").and_then(|r| r.strip_suffix("?=")) {
        Some(b) => String::from_utf8(base64::engine::general_purpose::STANDARD.decode(b).ok()?).ok(),
        None => Some(s.to_owned()),
    }
}

/// `POST /mcp`.
pub async fn post(State(state): State<AppState>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    if !origin_ok(&state, &parts.headers) {
        return error_response(
            &Value::Null,
            RpcError::new(
                StatusCode::FORBIDDEN,
                -32600,
                "requests from this origin are not allowed",
            ),
        );
    }
    let Ok(bytes) = axum::body::to_bytes(body, MAX_BODY).await else {
        return error_response(
            &Value::Null,
            RpcError::new(StatusCode::PAYLOAD_TOO_LARGE, -32600, "the request is too large"),
        );
    };
    let msg: Value = match serde_json::from_slice(&bytes) {
        Ok(v @ Value::Object(_)) => v,
        Ok(_) => {
            return error_response(
                &Value::Null,
                RpcError::new(
                    StatusCode::BAD_REQUEST,
                    -32600,
                    "send one JSON-RPC request object (batches are not supported)",
                ),
            );
        }
        Err(e) => {
            return error_response(
                &Value::Null,
                RpcError::new(StatusCode::BAD_REQUEST, -32700, format!("not valid JSON: {e}")),
            );
        }
    };
    let method = msg["method"].as_str().unwrap_or("").to_owned();
    let Some(id) = msg.get("id").cloned() else {
        // A notification (`notifications/initialized`, `notifications/cancelled`): nothing to do.
        if method.starts_with("notifications/") {
            return StatusCode::ACCEPTED.into_response();
        }
        return error_response(
            &Value::Null,
            RpcError::new(StatusCode::BAD_REQUEST, -32600, "a request needs an `id`"),
        );
    };
    if msg["jsonrpc"] != "2.0" || method.is_empty() {
        return error_response(
            &id,
            RpcError::new(StatusCode::BAD_REQUEST, -32600, "not a JSON-RPC 2.0 request"),
        );
    }
    let params = match msg.get("params") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(p)) => p.clone(),
        Some(_) => return error_response(&id, RpcError::invalid_params("`params` must be an object")),
    };

    // Which era: a request that names its version in `_meta` is modern.
    let meta_version = params
        .get("_meta")
        .and_then(|m| m.get(META_VERSION))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let header_version = parts
        .headers
        .get("mcp-protocol-version")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let modern = meta_version.is_some() || method == "server/discover";
    if modern {
        if let Err(e) = check_modern_headers(
            &parts.headers,
            &method,
            &params,
            meta_version.as_deref(),
            header_version.as_deref(),
        ) {
            return error_response(&id, e);
        }
        let v = meta_version.as_deref().or(header_version.as_deref()).unwrap_or(MODERN);
        if v != MODERN {
            return error_response(&id, unsupported(v));
        }
    } else if method != "initialize"
        && let Some(v) = &header_version
        && !LEGACY.contains(&v.as_str())
    {
        return error_response(&id, unsupported(v));
    }

    let (reader, may) = match reader(&state, &parts.headers, &parts.extensions).await {
        Ok(r) => r,
        Err(e) => return error_response(&id, e),
    };
    let ctx = Ctx {
        may,
        state,
        headers: parts.headers,
        extensions: parts.extensions,
        reader,
        locale: None,
        space: None,
    };
    let result = match method.as_str() {
        "server/discover" => Ok(json!({
            "supportedVersions": [MODERN],
            "capabilities": capabilities(),
            "instructions": instructions(&ctx.state),
        })),
        "initialize" if !modern => {
            let asked = params.get("protocolVersion").and_then(Value::as_str).unwrap_or("");
            let version = if LEGACY.contains(&asked) { asked } else { LEGACY[0] };
            Ok(json!({
                "protocolVersion": version,
                "capabilities": capabilities(),
                "serverInfo": server_info(),
                "instructions": instructions(&ctx.state),
            }))
        }
        "ping" if !modern => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tools(&ctx.state, ctx.may) })),
        "tools/call" => call_tool(&ctx, &params).await,
        "resources/list" => list_resources(&ctx, &params).await,
        "resources/templates/list" => Ok(json!({ "resourceTemplates": [{
            "uriTemplate": "hazel-cms://{collection}/{path}",
            "name": "page",
            "title": "A published page by collection and path",
            "mimeType": "text/markdown",
        }] })),
        "resources/read" => read_resource(&ctx, &params, modern).await,
        _ => Err(RpcError::new(
            if modern { StatusCode::NOT_FOUND } else { StatusCode::OK },
            -32601,
            format!("no method `{method}`"),
        )),
    };
    match result {
        Ok(mut r) => {
            if modern {
                r["resultType"] = json!("complete");
                r["_meta"] = json!({ "io.modelcontextprotocol/serverInfo": server_info() });
                if matches!(
                    method.as_str(),
                    "server/discover" | "tools/list" | "resources/list" | "resources/read" | "resources/templates/list"
                ) {
                    let ttl = if method == "server/discover" || method == "tools/list" {
                        3_600_000
                    } else {
                        0
                    };
                    r["ttlMs"] = json!(ttl);
                    r["cacheScope"] = json!(if method == "server/discover" {
                        "public"
                    } else {
                        "private"
                    });
                }
            }
            rpc_response(StatusCode::OK, json!({ "jsonrpc": "2.0", "id": id, "result": r }))
        }
        Err(e) => error_response(&id, e),
    }
}

fn unsupported(requested: &str) -> RpcError {
    RpcError {
        status: StatusCode::BAD_REQUEST,
        code: UNSUPPORTED_VERSION,
        message: "Unsupported protocol version".into(),
        data: Some(json!({ "supported": all_versions(), "requested": requested })),
    }
}

/// The modern revision's header checks: `MCP-Protocol-Version`, `Mcp-Method` and `Mcp-Name`
/// must be sent and match the body.
fn check_modern_headers(
    headers: &HeaderMap,
    method: &str,
    params: &Map<String, Value>,
    meta_version: Option<&str>,
    header_version: Option<&str>,
) -> Result<(), RpcError> {
    let mismatch = |m: String| {
        RpcError::new(
            StatusCode::BAD_REQUEST,
            HEADER_MISMATCH,
            format!("Header mismatch: {m}"),
        )
    };
    match (header_version, meta_version) {
        (None, _) => return Err(mismatch("the MCP-Protocol-Version header is missing".into())),
        (Some(h), Some(m)) if h != m => {
            return Err(mismatch(format!(
                "MCP-Protocol-Version header value '{h}' does not match body value '{m}'"
            )));
        }
        _ => {}
    }
    match headers.get("mcp-method").and_then(header_text) {
        None => return Err(mismatch("the Mcp-Method header is missing".into())),
        Some(h) if h != method => {
            return Err(mismatch(format!(
                "Mcp-Method header value '{h}' does not match body value '{method}'"
            )));
        }
        _ => {}
    }
    let name_key = match method {
        "tools/call" | "prompts/get" => Some("name"),
        "resources/read" => Some("uri"),
        _ => None,
    };
    if let Some(key) = name_key {
        let body = params.get(key).and_then(Value::as_str).unwrap_or("");
        match headers.get("mcp-name").map(header_text) {
            None => return Err(mismatch("the Mcp-Name header is missing".into())),
            Some(None) => return Err(mismatch("the Mcp-Name header is not valid".into())),
            Some(Some(h)) if h != body => {
                return Err(mismatch(format!(
                    "Mcp-Name header value '{h}' does not match body value '{body}'"
                )));
            }
            _ => {}
        }
    }
    Ok(())
}

fn server_info() -> Value {
    json!({ "name": "hazel-cms", "title": "hazel-cms", "version": env!("CARGO_PKG_VERSION") })
}

fn capabilities() -> Value {
    json!({ "tools": {}, "resources": {} })
}

// Tools ----------------------------------------------------------------------------------------

fn tool(name: &str, title: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    json!({
        "name": name,
        "title": title,
        "description": description,
        "inputSchema": {
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false,
        },
        "annotations": { "readOnlyHint": true, "openWorldHint": false, "idempotentHint": true },
    })
}

/// The tools, with a `locale` argument on those that read content when languages are configured.
/// Those that the caller may not use are left out.
fn tools(state: &AppState, may: May) -> Vec<Value> {
    let locales = &*state.locales();
    let mut list = base_tools();
    if !locales.is_empty() {
        for t in list
            .iter_mut()
            .filter(|t| !matches!(t["name"].as_str(), Some("list_models" | "describe_model")))
        {
            t["inputSchema"]["properties"]["locale"] = json!({
                "type": "string",
                "enum": locales,
                "description": format!(
                    "The language to read localized content in (default: {}). Pages missing in it come in the default language.",
                    locales[0]
                ),
            });
        }
    }
    if may.read_comments {
        list.extend(comments::tools(locales, may.comment));
    }
    if may.write {
        list.extend(write::tools(locales));
    }
    if has_shared_spaces(state) {
        for t in list
            .iter_mut()
            .filter(|t| !matches!(t["name"].as_str(), Some("list_models" | "describe_model")))
        {
            t["inputSchema"]["properties"]["space"] = json!({
                "type": "string",
                "minLength": 1,
                "description": "The id of a space (see list_spaces), for collections kept in spaces. Default: the caller's personal one.",
            });
        }
        list.push(tool(
            "list_spaces",
            "List spaces",
            "The spaces the caller is in, with their role in each: `home` is their personal one, the others are shared. `owner` and `editor` may write there, `viewer` reads what is published.",
            json!({}),
            &[],
        ));
    }
    list
}

fn base_tools() -> Vec<Value> {
    let collection = json!({ "type": "string", "description": "The collection (see list_models). Default: the first page tree, usually `pages`." });
    let drafts = json!({ "type": "boolean", "description": "Read drafts instead of published content (needs permission to read drafts)." });
    let page = |extra: &str| {
        json!({
            "id": { "type": "string", "description": format!("The entry id (from search results, the tree, or an `entry:<id>` link){extra}.") },
            "path": { "type": "string", "description": "The page path in a tree, such as `guides/setup`." },
            "collection": collection,
            "drafts": drafts,
        })
    };
    vec![
        tool(
            "search",
            "Search content",
            "Full-text search over titles, summaries and bodies. Returns the best matches with a snippet each.",
            json!({
                "query": { "type": "string", "minLength": 1, "description": "Words to look for." },
                "collection": { "type": "string", "description": "Only this collection (default: all that can be searched)." },
                "limit": { "type": "integer", "minimum": 1, "maximum": 50, "default": 10 },
                "cursor": { "type": "string", "description": "The `next` of a previous result, for more matches." },
                "drafts": drafts,
            }),
            &["query"],
        ),
        tool(
            "get_page",
            "Read a page",
            "One entry with all its fields; Markdown fields come as Markdown. Give `id` or `path` (or, for a singleton, only `collection`).",
            page(""),
            &[],
        ),
        tool(
            "tree",
            "Page tree",
            "The pages of a tree collection as an indented outline, optionally below one page and to a depth.",
            json!({
                "collection": collection,
                "root": { "type": "string", "description": "Only the pages below this one (an id or a path)." },
                "depth": { "type": "integer", "minimum": 1, "maximum": crate::tree::MAX_TREE_DEPTH, "description": "How many levels (default: all)." },
                "drafts": drafts,
            }),
            &[],
        ),
        tool(
            "list_children",
            "Child pages",
            "The pages right below one page, in order.",
            page(""),
            &[],
        ),
        tool(
            "backlinks",
            "Pages linking here",
            "The entries whose Markdown links to a page.",
            page(""),
            &[],
        ),
        tool(
            "list_models",
            "List collections",
            "The collections (content models) that can be read, with their kind and fields.",
            json!({}),
            &[],
        ),
        tool(
            "describe_model",
            "Describe a collection",
            "The fields of one collection: type, whether required, label and help text, and its page types.",
            json!({ "name": { "type": "string", "description": "The collection name from list_models." } }),
            &["name"],
        ),
    ]
}

/// A tool's failure, shown to the model as an error result (not a protocol error).
struct ToolFail(String);

impl From<ApiFail> for ToolFail {
    fn from(e: ApiFail) -> Self {
        ToolFail(match e.status {
            StatusCode::NOT_FOUND => format!("not found: {}", e.message),
            StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED => format!("not allowed: {}", e.message),
            _ => e.message,
        })
    }
}

async fn call_tool(ctx: &Ctx, params: &Map<String, Value>) -> Result<Value, RpcError> {
    let name = params.get("name").and_then(Value::as_str).unwrap_or("");
    let args = match params.get("arguments") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(a)) => a.clone(),
        Some(_) => return Err(RpcError::invalid_params("`arguments` must be an object")),
    };
    let comments_on = comments::on(&ctx.state);
    let all = May {
        write: ctx.state.mcp_write_drafts(),
        read_comments: comments_on,
        comment: comments_on,
    };
    let known = tools(&ctx.state, all);
    let Some(def) = known.iter().find(|t| t["name"] == name) else {
        return Err(RpcError::invalid_params(format!("no tool `{name}`")));
    };
    if !ctx.may.write && write::is_write(name) {
        return Ok(tool_error(
            "not allowed: writing needs a signed-in role that may write, or an API key with a `draft:` or `write:` scope".into(),
        ));
    }
    if !ctx.may.comment && comments::writes(name) {
        return Ok(tool_error(
            "not allowed: commenting needs a signed-in role, or an API key with a `comment:`, `draft:` or `write:` scope".into(),
        ));
    }
    if !ctx.may.read_comments && comments::is_comment_tool(name) {
        return Ok(tool_error(
            "not allowed: reading comments needs a signed-in role, or an API key with a `comment:` scope or read:drafts".into(),
        ));
    }
    let validator = hazel_cms_core::SchemaValidator::new(&def["inputSchema"]).expect("tool schemas compile");
    let errors = validator.errors(&Value::Object(args.clone()), "");
    if !errors.is_empty() {
        let msg: Vec<String> = errors.iter().map(|e| format!("{} {}", e.path, e.message)).collect();
        return Ok(tool_error(format!("invalid arguments: {}", msg.join("; "))));
    }
    let mut local = ctx.clone();
    local.locale = args.get("locale").and_then(Value::as_str).map(str::to_owned);
    local.space = arg(&args, "space").map(str::to_owned);
    let ctx = &local;
    if ctx.space.is_some() && ctx.reader != Reader::Drafts {
        return Ok(tool_error(IN_SPACES.into()));
    }
    let out = match name {
        "search" => search(ctx, &args).await,
        "get_page" => get_page(ctx, &args).await,
        "tree" => tree(ctx, &args, false).await,
        "list_children" => tree(ctx, &args, true).await,
        "backlinks" => backlinks(ctx, &args).await,
        "list_spaces" => list_spaces(ctx).await,
        "upload_file" => upload::upload_file(ctx, &args).await,
        "list_models" => Ok(list_models(ctx).await),
        "describe_model" => describe_model(ctx, &args).await,
        "list_comments" => comments::list_comments(ctx, &args).await,
        "add_review" => comments::add_review(ctx, &args).await,
        "reply_comment" => comments::reply_comment(ctx, &args).await,
        "resolve_comment" => comments::resolve_comment(ctx, &args).await,
        "create_page" => write::create_page(ctx, &args).await,
        "update_page" => write::update_page(ctx, &args).await,
        "start_translation" => write::start_translation(ctx, &args).await,
        _ => unreachable!("every listed tool is handled"),
    };
    Ok(match out {
        Ok((text, structured)) => json!({
            "content": [{ "type": "text", "text": text }],
            "structuredContent": structured,
            "isError": false,
        }),
        Err(ToolFail(m)) => tool_error(m),
    })
}

const IN_SPACES: &str = "not allowed: spaces are for people, and for API keys made for one person";

fn tool_error(message: String) -> Value {
    json!({ "content": [{ "type": "text", "text": message }], "isError": true })
}

type ToolOut = Result<(String, Value), ToolFail>;

fn arg<'a>(args: &'a Map<String, Value>, k: &str) -> Option<&'a str> {
    args.get(k).and_then(Value::as_str).filter(|s| !s.is_empty())
}

fn enc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b'/') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// A path segment; unlike [`enc`], which keeps `/`.
fn segment(s: &str) -> String {
    enc(s).replace('/', "%2F")
}

/// Whether to read drafts: asked for, and allowed.
fn wants_drafts(ctx: &Ctx, args: &Map<String, Value>) -> Result<bool, ToolFail> {
    let asked = args.get("drafts").and_then(Value::as_bool).unwrap_or(false);
    if asked && ctx.reader != Reader::Drafts {
        return Err(ToolFail(
            "not allowed: reading drafts needs a signed-in role or an API key with read:drafts".into(),
        ));
    }
    Ok(asked)
}

/// Whether to read a model through the admin API: drafts are wanted, or it is kept in spaces, which the public API
/// knows nothing of. There the API decides who sees drafts.
fn through_admin(ctx: &Ctx, args: &Map<String, Value>, m: &Model) -> Result<bool, ToolFail> {
    Ok(wants_drafts(ctx, args)? || m.is_scoped())
}

/// The model a tool is about: `collection`, else the first tree (or the only model).
fn model_of(ctx: &Ctx, args: &Map<String, Value>) -> Result<std::sync::Arc<Model>, ToolFail> {
    let models = ctx.state.models();
    let visible = |m: &&std::sync::Arc<Model>| ctx.reader == Reader::Drafts || m.public;
    match arg(args, "collection") {
        Some(name) => models
            .get(name)
            .filter(visible)
            .cloned()
            .ok_or_else(|| ToolFail(format!("there is no collection `{name}` (see list_models)"))),
        None => models
            .iter()
            .filter(visible)
            .filter(|m| ctx.space.is_none() || m.is_scoped())
            .find(|m| m.is_tree())
            .cloned()
            .ok_or_else(|| ToolFail("give a `collection` (see list_models)".into())),
    }
}

async fn search(ctx: &Ctx, args: &Map<String, Value>) -> ToolOut {
    // The public API knows nothing of spaces.
    let kept_in_spaces = ctx.space.is_some()
        || (ctx.reader == Reader::Drafts
            && arg(args, "collection").is_some_and(|c| ctx.state.models().get(c).is_some_and(|m| m.is_scoped())));
    let drafts = wants_drafts(ctx, args)? || kept_in_spaces;
    let q = arg(args, "query").unwrap_or("");
    let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(10);
    let mut path = format!(
        "{}?q={}&limit={limit}",
        if drafts { "/admin/api/search" } else { "/api/v1/search" },
        enc(q)
    );
    if let Some(c) = arg(args, "collection") {
        path.push_str(&format!("&collections={}", enc(c)));
    }
    if let Some(c) = arg(args, "cursor") {
        path.push_str(&format!("&cursor={}", enc(c)));
    }
    let r = ctx.get(&path).await?;
    let items = r["items"].as_array().cloned().unwrap_or_default();
    let mut text = if items.is_empty() {
        format!("No matches for “{q}”.")
    } else {
        String::new()
    };
    for (i, h) in items.iter().enumerate() {
        let place = h["path"].as_str().map(|p| format!(" — {p}")).unwrap_or_default();
        let status = h["status"].as_str().map(|s| format!(", {s}")).unwrap_or_default();
        // Found in the default language, for want of a version in the one that was asked for.
        let language = h["locale"]
            .as_str()
            .filter(|l| ctx.locale.as_deref().is_some_and(|asked| asked != *l))
            .map(|l| format!(", in {l}"))
            .unwrap_or_default();
        text.push_str(&format!(
            "{}. {}{place} ({}, id {}{status}{language})\n   {}\n",
            i + 1,
            h["title"].as_str().unwrap_or(""),
            h["collection"].as_str().unwrap_or(""),
            h["id"].as_str().unwrap_or(""),
            h["snippet"]["text"].as_str().unwrap_or("").replace('\n', " "),
        ));
    }
    if let Some(n) = r["next"].as_str() {
        text.push_str(&format!("\nMore matches: call search again with cursor \"{n}\"."));
    }
    Ok((text.trim_end().to_owned(), r))
}

/// The id of the page at `path` in a tree.
async fn id_of_path(ctx: &Ctx, m: &Model, path: &str, drafts: bool) -> Result<String, ToolFail> {
    let p = path.trim_matches('/');
    if drafts {
        let tree = ctx
            .get(&format!("/admin/api/collections/{}/tree", enc(&m.name)))
            .await?;
        tree["items"]
            .as_array()
            .and_then(|items| items.iter().find(|n| n["path"] == p))
            .and_then(|n| n["id"].as_str())
            .map(str::to_owned)
            .ok_or_else(|| ToolFail(format!("not found: no page at `{p}` in {}", m.name)))
    } else {
        let e = ctx
            .get(&format!("/api/v1/{}/by-path?path={}", enc(&m.name), enc(p)))
            .await?;
        Ok(e["id"].as_str().unwrap_or_default().to_owned())
    }
}

/// The entry a tool names by `id` or `path`.
async fn page_id(ctx: &Ctx, m: &Model, args: &Map<String, Value>, drafts: bool) -> Result<String, ToolFail> {
    match (arg(args, "id"), arg(args, "path")) {
        (Some(id), _) => Ok(id.to_owned()),
        (None, Some(p)) if m.is_tree() => id_of_path(ctx, m, p, drafts).await,
        (None, Some(_)) => Err(ToolFail(format!("{} is not a tree; give the `id`", m.name))),
        (None, None) => Err(ToolFail("give the page's `id` or `path`".into())),
    }
}

async fn get_page(ctx: &Ctx, args: &Map<String, Value>) -> ToolOut {
    let m = model_of(ctx, args)?;
    let drafts = through_admin(ctx, args, &m)?;
    let e = if m.is_singleton() {
        if drafts {
            ctx.get(&format!("/admin/api/singletons/{}", enc(&m.name))).await?
        } else {
            let raw = if !m.has_markdown() { "" } else { "?links=raw" };
            ctx.get(&format!("/api/v1/{}{raw}", enc(&m.name))).await?
        }
    } else if drafts {
        let id = page_id(ctx, &m, args, true).await?;
        ctx.get(&format!("/admin/api/collections/{}/entries/{}", enc(&m.name), enc(&id)))
            .await?
    } else {
        let raw = if !m.has_markdown() { "" } else { "?links=raw" };
        match (arg(args, "id"), arg(args, "path")) {
            (None, Some(p)) if m.is_tree() => {
                ctx.get(&format!(
                    "/api/v1/{}/by-path?path={}{}",
                    enc(&m.name),
                    enc(p.trim_matches('/')),
                    raw.replace('?', "&")
                ))
                .await?
            }
            _ => {
                let id = page_id(ctx, &m, args, false).await?;
                ctx.get(&format!("/api/v1/{}/{}{raw}", enc(&m.name), enc(&id))).await?
            }
        }
    };
    Ok((page_markdown(&m, &e), e))
}

/// A blocks field as a section with one subsection per item: its fields as a list, then its
/// Markdown fields as text.
fn blocks_markdown(f: &hazel_cms_core::model::Field, items: &[Value]) -> String {
    let label = f.schema["x-cms-label"].as_str().unwrap_or(&f.name);
    let mut out = format!("\n## {label}\n");
    for (i, item) in items.iter().enumerate() {
        let Some(kind) = hazel_cms_core::blocks::kind_of(&f.schema, item) else {
            continue;
        };
        out.push_str(&format!("\n### {}. {}\n\n", i + 1, kind.label));
        let mut texts = Vec::new();
        for (sub, schema) in kind.fields() {
            let Some(v) = item.get(sub) else { continue };
            if schema["x-cms-widget"] == "markdown"
                && let Some(t) = v.as_str()
            {
                texts.push(t.trim_end().to_owned());
                continue;
            }
            let sub_label = schema["x-cms-label"].as_str().unwrap_or(sub);
            let text = match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            out.push_str(&format!("- {sub_label} (`{sub}`): {text}\n"));
        }
        for t in texts {
            out.push_str(&format!("\n{t}\n"));
        }
    }
    out
}

/// An entry as a Markdown document: title, facts, other fields, then the Markdown fields.
fn page_markdown(m: &Model, e: &Value) -> String {
    let data = e["data"].as_object().cloned().unwrap_or_default();
    let title = m
        .title_field
        .as_ref()
        .and_then(|t| data.get(t))
        .and_then(Value::as_str)
        .unwrap_or(&m.label);
    let mut out = format!("# {title}\n\n");
    let mut facts = vec![
        format!("id: {}", e["id"].as_str().unwrap_or("")),
        format!("collection: {}", m.name),
    ];
    for k in ["path", "moved_from", "type", "status", "published_at", "updated_at"] {
        if let Some(v) = e.get(k).and_then(Value::as_str) {
            facts.push(format!("{k}: {v}"));
        }
    }
    for f in facts {
        out.push_str(&format!("- {f}\n"));
    }
    if let Some(rev) = e["rev"].as_i64() {
        out.push_str(&format!("- rev: {rev}\n"));
    }
    if e["changed"] == true {
        out.push_str("- this draft has changes that are not published\n");
    }
    let md = m.markdown_fields();
    let shown_title = m.title_field.as_deref();
    let others: Vec<(&String, &Value)> = data
        .iter()
        .filter(|(k, _)| Some(k.as_str()) != shown_title && !md.contains(&k.as_str()))
        .filter(|(k, _)| !m.field(k).is_some_and(|f| hazel_cms_core::blocks::is_blocks(&f.schema)))
        .collect();
    if !others.is_empty() {
        out.push_str("\n## Fields\n\n");
        for (k, v) in others {
            let label = m.field(k).and_then(|f| f.schema["x-cms-label"].as_str()).unwrap_or(k);
            let text = match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            out.push_str(&format!("- {label} (`{k}`): {text}\n"));
        }
    }
    for (i, f) in md.iter().enumerate() {
        let Some(text) = data.get(*f).and_then(Value::as_str) else {
            continue;
        };
        if i == 0 && (*f == "body" || md.len() == 1) {
            out.push_str(&format!("\n---\n\n{}\n", text.trim_end()));
        } else {
            out.push_str(&format!("\n## {f}\n\n{}\n", text.trim_end()));
        }
    }
    for f in m.blocks_fields() {
        if let Some(Value::Array(items)) = data.get(&f.name) {
            out.push_str(&blocks_markdown(f, items));
        }
    }
    if let Some(links) = e["links"].as_object().filter(|l| !l.is_empty()) {
        out.push_str("\n## Linked entries\n\n");
        for (id, l) in links {
            let missing = if l["exists"] == false {
                " (missing or unpublished)"
            } else {
                ""
            };
            out.push_str(&format!(
                "- `entry:{id}`: {}{}{missing}\n",
                l["title"].as_str().unwrap_or("?"),
                l["url"].as_str().map(|u| format!(" — {u}")).unwrap_or_default()
            ));
        }
    }
    out.trim_end().to_owned()
}

async fn tree(ctx: &Ctx, args: &Map<String, Value>, children: bool) -> ToolOut {
    let m = model_of(ctx, args)?;
    let drafts = through_admin(ctx, args, &m)?;
    if !m.is_tree() {
        return Err(ToolFail(format!("{} is not a page tree", m.name)));
    }
    let base = if drafts {
        format!("/admin/api/collections/{}/tree", enc(&m.name))
    } else {
        format!("/api/v1/{}/tree", enc(&m.name))
    };
    let mut q = Vec::new();
    let root = if children {
        Some(page_id(ctx, &m, args, drafts).await?)
    } else {
        arg(args, "root").map(str::to_owned)
    };
    if let Some(r) = &root {
        q.push(format!("root={}", enc(r)));
    }
    let depth = if children {
        Some(1)
    } else {
        args.get("depth").and_then(Value::as_u64)
    };
    if let Some(d) = depth {
        q.push(format!("depth={d}"));
    }
    let path = if q.is_empty() {
        base
    } else {
        format!("{base}?{}", q.join("&"))
    };
    let r = ctx.get(&path).await?;
    let items = r["items"].as_array().cloned().unwrap_or_default();
    let mut text = if items.is_empty() {
        "No pages.".to_owned()
    } else {
        String::new()
    };
    for n in &items {
        let depth = n["depth"].as_u64().unwrap_or(1).saturating_sub(1) as usize;
        let ty = n["type"].as_str().map(|t| format!(" [{t}]")).unwrap_or_default();
        let status = if drafts {
            n["status"].as_str().map(|s| format!(", {s}")).unwrap_or_default()
        } else {
            String::new()
        };
        let more = match n["children"].as_u64() {
            Some(c) if c > 0 && children => format!(", {c} child page(s)"),
            _ => String::new(),
        };
        text.push_str(&format!(
            "{}- {}{ty} — {} (id {}{status}{more})\n",
            "  ".repeat(depth),
            n["title"].as_str().unwrap_or(n["slug"].as_str().unwrap_or("")),
            n["path"].as_str().unwrap_or(""),
            n["id"].as_str().unwrap_or(""),
        ));
    }
    Ok((text.trim_end().to_owned(), r))
}

async fn backlinks(ctx: &Ctx, args: &Map<String, Value>) -> ToolOut {
    let m = model_of(ctx, args)?;
    let drafts = through_admin(ctx, args, &m)?;
    let id = page_id(ctx, &m, args, drafts).await?;
    let path = if drafts {
        format!("/admin/api/collections/{}/entries/{}/backlinks", enc(&m.name), enc(&id))
    } else {
        format!("/api/v1/{}/{}/backlinks", enc(&m.name), enc(&id))
    };
    let r = ctx.get(&path).await?;
    let items = r["items"].as_array().cloned().unwrap_or_default();
    let mut text = if items.is_empty() {
        "Nothing links here.".to_owned()
    } else {
        String::new()
    };
    for b in &items {
        text.push_str(&format!(
            "- {}{} ({}, id {})\n",
            b["title"].as_str().unwrap_or(""),
            b["path"].as_str().map(|p| format!(" — {p}")).unwrap_or_default(),
            b["collection"].as_str().unwrap_or(""),
            b["id"].as_str().unwrap_or(""),
        ));
    }
    Ok((text.trim_end().to_owned(), r))
}

/// The models the caller may read.
async fn readable_models(ctx: &Ctx) -> Vec<std::sync::Arc<Model>> {
    let models = ctx.state.models();
    if ctx.reader == Reader::Drafts {
        let allowed: Vec<String> = match ctx.get("/admin/api/models").await {
            Ok(v) => v["items"]
                .as_array()
                .map(|a| a.iter().filter_map(|m| m["name"].as_str().map(str::to_owned)).collect())
                .unwrap_or_default(),
            Err(_) => Vec::new(),
        };
        models.iter().filter(|m| allowed.contains(&m.name)).cloned().collect()
    } else {
        models.iter().filter(|m| m.public).cloned().collect()
    }
}

fn kind_word(k: &FieldKind) -> String {
    match k {
        FieldKind::Array(inner) => format!("list of {}", kind_word(inner)),
        other => format!("{other:?}").to_lowercase(),
    }
}

async fn list_spaces(ctx: &Ctx) -> ToolOut {
    if ctx.reader != Reader::Drafts {
        return Err(ToolFail(IN_SPACES.into()));
    }
    let r = ctx.get("/admin/api/spaces").await?;
    let mut text = String::new();
    let mut items = Vec::new();
    for s in r["items"].as_array().into_iter().flatten() {
        let name = match s["personal"] == true {
            true => "Personal space",
            false => s["name"].as_str().unwrap_or_default(),
        };
        text.push_str(&format!(
            "- {name} (id {}, {})\n",
            s["id"].as_str().unwrap_or_default(),
            s["role"].as_str().unwrap_or_default(),
        ));
        items.push(json!({ "id": s["id"], "name": name, "personal": s["personal"], "role": s["role"] }));
    }
    Ok((text.trim_end().to_owned(), json!({ "items": items })))
}

async fn list_models(ctx: &Ctx) -> (String, Value) {
    let models = readable_models(ctx).await;
    let mut text = String::new();
    let mut items = Vec::new();
    for m in &models {
        let fields: Vec<&str> = m.fields.iter().map(|f| f.name.as_str()).collect();
        text.push_str(&format!(
            "- {} ({}): {}; fields: {}\n",
            m.name,
            m.kind.as_str(),
            m.label,
            fields.join(", ")
        ));
        let mut item = json!({ "name": m.name, "label": m.label, "kind": m.kind.as_str(), "fields": fields });
        if m.is_scoped() {
            let kept = if m.spaces { "every space" } else { "personal spaces" };
            text.truncate(text.trim_end().len());
            text.push_str(&format!(" (kept in {kept})\n"));
            item["kept_in"] = json!(if m.spaces { "spaces" } else { "personal" });
        }
        items.push(item);
    }
    if models.is_empty() {
        text = "No collections can be read.".into();
    }
    (text.trim_end().to_owned(), json!({ "items": items }))
}

async fn describe_model(ctx: &Ctx, args: &Map<String, Value>) -> ToolOut {
    let name = arg(args, "name").unwrap_or("");
    let models = readable_models(ctx).await;
    let m = models
        .iter()
        .find(|m| m.name == name)
        .ok_or_else(|| ToolFail(format!("there is no collection `{name}` (see list_models)")))?;
    let mut text = format!("# {} (`{}`, {})\n\n", m.label, m.name, m.kind.as_str());
    if let Some(d) = m.schema["description"].as_str() {
        text.push_str(&format!("{d}\n\n"));
    }
    let mut fields = Vec::new();
    for f in &m.fields {
        let s = &f.schema;
        let word = if hazel_cms_core::blocks::is_blocks(s) {
            "blocks".to_owned()
        } else {
            kind_word(&f.kind)
        };
        let mut line = format!("- `{}` ({word}", f.name);
        if f.required {
            line.push_str(", required");
        }
        if s["x-cms-widget"] == "markdown" {
            line.push_str(", Markdown");
        }
        if let Some(r) = s["x-cms-relation"].as_str().or(s["items"]["x-cms-relation"].as_str()) {
            line.push_str(&format!(", links to {r}"));
        }
        if let Some(e) = s["enum"].as_array() {
            let v: Vec<String> = e.iter().map(|x| x.to_string()).collect();
            line.push_str(&format!(", one of {}", v.join(", ")));
        }
        line.push(')');
        if let Some(l) = s["x-cms-label"].as_str() {
            line.push_str(&format!(": {l}"));
        }
        if let Some(h) = s["x-cms-help"].as_str() {
            line.push_str(&format!(". {h}"));
        }
        text.push_str(&line);
        text.push('\n');
        let mut field = json!({
            "name": f.name, "kind": kind_word(&f.kind), "required": f.required,
            "label": s["x-cms-label"], "help": s["x-cms-help"],
        });
        if let Some(kinds) = hazel_cms_core::blocks::kinds(s).filter(|_| hazel_cms_core::blocks::is_blocks(s)) {
            text.push_str("  A list of items; each is an object whose `type` is one of:\n");
            let mut out = Vec::new();
            for k in kinds {
                let required: Vec<&str> = k.schema["required"]
                    .as_array()
                    .map(|r| r.iter().filter_map(Value::as_str).collect())
                    .unwrap_or_default();
                let subs: Vec<String> = k
                    .fields()
                    .map(|(n, _)| {
                        if required.contains(&n) {
                            format!("{n} (required)")
                        } else {
                            n.to_owned()
                        }
                    })
                    .collect();
                text.push_str(&format!("  - `{}` ({}): {}\n", k.name, k.label, subs.join(", ")));
                out.push(json!({ "type": k.name, "label": k.label, "fields": k.fields().map(|(n, _)| n).collect::<Vec<_>>() }));
            }
            field["kind"] = json!("blocks");
            field["blocks"] = Value::Array(out);
        }
        fields.push(field);
    }
    let mut types = Vec::new();
    if m.has_types() {
        text.push_str("\n## Page types\n\n");
        for t in &m.types {
            let children = t.children.as_ref().map_or("any type".to_owned(), |c| c.join(", "));
            text.push_str(&format!(
                "- `{}` ({}): own fields {}; children: {children}\n",
                t.name,
                t.label,
                if t.fields.is_empty() {
                    "none".to_owned()
                } else {
                    t.fields.join(", ")
                }
            ));
            types.push(json!({ "name": t.name, "label": t.label, "fields": t.fields, "children": t.children }));
        }
    }
    Ok((
        text.trim_end().to_owned(),
        json!({ "name": m.name, "label": m.label, "kind": m.kind.as_str(), "fields": fields, "types": types }),
    ))
}

// Resources -----------------------------------------------------------------------------------

/// Every published page of the public trees, as `hazel-cms://{collection}/{path}`.
async fn list_resources(ctx: &Ctx, params: &Map<String, Value>) -> Result<Value, RpcError> {
    let offset: usize = match params.get("cursor").and_then(Value::as_str) {
        None => 0,
        Some(c) => c
            .parse()
            .map_err(|_| RpcError::invalid_params("`cursor` is not valid; start again without it"))?,
    };
    let mut all = Vec::new();
    for m in ctx.state.models().iter().filter(|m| m.public && m.is_tree()) {
        let Ok(tree) = ctx.get(&format!("/api/v1/{}/tree", enc(&m.name))).await else {
            continue;
        };
        for n in tree["items"].as_array().cloned().unwrap_or_default() {
            let path = n["path"].as_str().unwrap_or("").to_owned();
            all.push(json!({
                "uri": format!("hazel-cms://{}/{path}", m.name),
                "name": path,
                "title": n["title"].as_str().unwrap_or(&path),
                "mimeType": "text/markdown",
            }));
        }
    }
    let page: Vec<Value> = all.iter().skip(offset).take(RESOURCES_PAGE).cloned().collect();
    let mut r = json!({ "resources": page });
    if offset + RESOURCES_PAGE < all.len() {
        r["nextCursor"] = json!((offset + RESOURCES_PAGE).to_string());
    }
    Ok(r)
}

async fn read_resource(ctx: &Ctx, params: &Map<String, Value>, modern: bool) -> Result<Value, RpcError> {
    let uri = params.get("uri").and_then(Value::as_str).unwrap_or("");
    let not_found = || {
        let mut e = RpcError::new(
            StatusCode::OK,
            if modern { -32602 } else { -32002 },
            format!("no resource `{uri}`"),
        );
        e.data = Some(json!({ "uri": uri }));
        e
    };
    let (collection, path) = uri
        .strip_prefix("hazel-cms://")
        .and_then(|r| r.split_once('/'))
        .ok_or_else(not_found)?;
    let m = ctx
        .state
        .models()
        .get(collection)
        .filter(|m| m.public && m.is_tree())
        .ok_or_else(not_found)?
        .clone();
    let raw = if !m.has_markdown() { "" } else { "&links=raw" };
    let e = ctx
        .get(&format!(
            "/api/v1/{}/by-path?path={}{raw}",
            enc(&m.name),
            enc(path.trim_matches('/'))
        ))
        .await
        .map_err(|_| not_found())?;
    Ok(json!({ "contents": [{ "uri": uri, "mimeType": "text/markdown", "text": page_markdown(&m, &e) }] }))
}
