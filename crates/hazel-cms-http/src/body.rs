use axum::body::Bytes;
use http::HeaderMap;
use serde_json::Value;

use crate::error::ApiError;

/// Parses a JSON request body. The admin API accepts JSON only (part of its CSRF defence).
pub fn json_body(headers: &HeaderMap, bytes: &Bytes) -> Result<Value, ApiError> {
    let is_json = headers
        .get(http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .map(|m| {
            let m = m.trim().to_ascii_lowercase();
            m == "application/json" || (m.starts_with("application/") && m.ends_with("+json"))
        })
        .unwrap_or(false);
    if !is_json {
        return Err(ApiError::unsupported_media_type());
    }
    serde_json::from_slice(bytes).map_err(|e| ApiError::bad_request(format!("the body is not valid JSON: {e}")))
}

/// Whether the request is to make something new only (`If-None-Match: *`).
pub fn only_new(headers: &HeaderMap) -> Result<bool, ApiError> {
    match headers.get(http::header::IF_NONE_MATCH) {
        None => Ok(false),
        Some(v) if v.as_bytes().trim_ascii() == b"*" => Ok(true),
        Some(_) => Err(ApiError::bad_request("If-None-Match can only be `*`")),
    }
}

/// Reads `If-Match` as an entry revision. Accepts `7` and `"7"` (the ETag form).
pub fn if_match(headers: &HeaderMap) -> Result<Option<i64>, ApiError> {
    let Some(v) = headers.get(http::header::IF_MATCH) else {
        return Ok(None);
    };
    let bad = || ApiError::bad_request("If-Match must be a revision number, e.g. `7` or `\"7\"`");
    let s = v.to_str().map_err(|_| bad())?.trim();
    let s = s.strip_prefix("W/").unwrap_or(s);
    let s = match s.strip_prefix('"') {
        Some(inner) => inner.strip_suffix('"').ok_or_else(bad)?,
        None => s,
    };
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(bad());
    }
    s.parse::<i64>().map(Some).map_err(|_| bad())
}
