use axum::Json;
use axum::response::{IntoResponse, Response};
use hazel_cms_core::FieldError;
use hazel_cms_store::StoreError;
use http::StatusCode;
use serde::Serialize;
use serde_json::{Value, json};
use utoipa::ToSchema;

/// The body of every error response except 401, 409 and 422.
#[derive(Debug, Serialize, ToSchema)]
pub struct ErrorBody {
    /// A stable machine-readable code, e.g. `not_found`.
    pub code: String,
    pub message: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct FieldErrorBody {
    /// JSON Pointer into the request body, e.g. `/data/title`.
    pub path: String,
    pub message: String,
    /// What is wrong, for a program that says it in its own words: the schema's keyword (`maxLength`), or a word
    /// such as `taken`. Not every error has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// For a change to a content type: how many entries it concerns.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entries: Option<u64>,
}

/// 422: the request body does not match the model. One error per failing location.
#[derive(Debug, Serialize, ToSchema)]
pub struct ValidationErrorBody {
    /// Always `validation_failed`.
    pub code: String,
    pub message: String,
    pub errors: Vec<FieldErrorBody>,
}

/// 409: the entry changed since the revision given in `If-Match`, or the change is not possible
/// in the entry's current state.
#[derive(Debug, Serialize, ToSchema)]
pub struct ConflictBody {
    /// `conflict` (stale revision), `has_children` or `last_admin`.
    pub code: String,
    pub message: String,
    /// The entry as it is now, for a stale revision.
    #[schema(value_type = Option<Object>)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current: Option<Value>,
}

/// 401: no session, or an invalid API key. Send the user to `login_url`, then retry.
#[derive(Debug, Serialize, ToSchema)]
pub struct UnauthenticatedBody {
    /// `unauthenticated`, `invalid_api_key` or `api_key_required`.
    pub code: String,
    pub message: String,
    #[schema(nullable)]
    pub login_url: Option<String>,
}

/// An error response.
#[derive(Debug)]
pub struct ApiError {
    pub status: StatusCode,
    pub body: Value,
}

impl ApiError {
    pub(crate) fn plain(status: StatusCode, code: &str, message: impl Into<String>) -> Self {
        Self {
            status,
            body: json!({ "code": code, "message": message.into() }),
        }
    }
    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::plain(StatusCode::BAD_REQUEST, "bad_request", message)
    }
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::plain(StatusCode::NOT_FOUND, "not_found", message)
    }
    pub fn unsupported_media_type() -> Self {
        Self::plain(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "unsupported_media_type",
            "the request body must be JSON with `Content-Type: application/json`",
        )
    }
    /// 415 for an upload whose file type is not allowed.
    pub fn unsupported_type(message: impl Into<String>) -> Self {
        Self::plain(StatusCode::UNSUPPORTED_MEDIA_TYPE, "file_type_not_allowed", message)
    }
    pub fn payload_too_large(message: impl Into<String>) -> Self {
        Self::plain(StatusCode::PAYLOAD_TOO_LARGE, "too_large", message)
    }
    pub fn bad_gateway(message: impl Into<String>) -> Self {
        Self::plain(StatusCode::BAD_GATEWAY, "provider_unavailable", message)
    }
    /// 503: a feature that needs configuration the CMS does not have.
    pub fn unavailable(code: &str, message: impl Into<String>) -> Self {
        Self::plain(StatusCode::SERVICE_UNAVAILABLE, code, message)
    }
    pub fn internal(message: impl Into<String>) -> Self {
        Self::plain(StatusCode::INTERNAL_SERVER_ERROR, "internal", message)
    }
    pub fn validation(errors: Vec<FieldError>) -> Self {
        let n = errors.len();
        Self {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            body: json!({
                "code": "validation_failed",
                "message": if n == 1 { "1 field is invalid".to_string() } else { format!("{n} fields are invalid") },
                "errors": errors,
            }),
        }
    }
    pub fn field(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self::validation(vec![FieldError::new(path, message)])
    }
    /// One failing field, with a code for programs (see [`FieldError::code`]).
    pub fn coded_field(path: impl Into<String>, code: &str, message: impl Into<String>) -> Self {
        Self::validation(vec![FieldError::new(path, message).with_code(code)])
    }
    /// The failing fields, when that is what it is about.
    pub(crate) fn field_errors(&self) -> Option<Vec<FieldError>> {
        serde_json::from_value(self.body.get("errors")?.clone()).ok()
    }
    pub fn conflict(current: Value) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            body: json!({
                "code": "conflict",
                "message": "the entry was changed by someone else; reload it and apply your changes again",
                "current": current,
            }),
        }
    }
    pub fn has_children() -> Self {
        Self::plain(
            StatusCode::CONFLICT,
            "has_children",
            "the entry has child entries; move or delete them first",
        )
    }
    pub fn unauthenticated(login_url: Option<String>) -> Self {
        Self::unauthenticated_with("unauthenticated", "sign in to continue", login_url)
    }
    pub fn unauthenticated_with(code: &str, message: &str, login_url: Option<String>) -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            body: json!({ "code": code, "message": message, "login_url": login_url }),
        }
    }
    pub fn forbidden(code: &str, message: impl Into<String>) -> Self {
        Self::plain(StatusCode::FORBIDDEN, code, message)
    }
    pub fn last_admin() -> Self {
        Self::plain(
            StatusCode::CONFLICT,
            "last_admin",
            "this would leave the CMS without an admin",
        )
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(self.body)).into_response()
    }
}

impl From<StoreError> for ApiError {
    fn from(e: StoreError) -> Self {
        match e {
            StoreError::NotFound => ApiError::not_found("no such entry"),
            StoreError::HasChildren => ApiError::has_children(),
            StoreError::LastOwner => ApiError::plain(StatusCode::CONFLICT, "last_owner", e.to_string()),
            StoreError::LastAdmin => ApiError::last_admin(),
            StoreError::Exists => ApiError::plain(StatusCode::CONFLICT, "entry_exists", e.to_string()),
            StoreError::ParentNotFound => {
                ApiError::coded_field("/parent_id", "not_found", "no such parent entry in this collection")
            }
            StoreError::Cycle => {
                ApiError::coded_field("/parent_id", "below_itself", "an entry cannot be moved below itself")
            }
            StoreError::PublishedBelow => ApiError::coded_field("/parent_id", "published_below", e.to_string()),
            StoreError::TooManyComments => ApiError::plain(StatusCode::CONFLICT, "too_many_comments", e.to_string()),
            // Conflict and Duplicate need model context; handlers map them first.
            StoreError::Conflict(_) | StoreError::Duplicate(_) => ApiError::internal(e.to_string()),
            other => {
                tracing::error!(error = %other, "storage error");
                ApiError::internal("storage error")
            }
        }
    }
}

pub async fn fallback() -> ApiError {
    ApiError::not_found("no such route")
}

pub async fn method_not_allowed() -> ApiError {
    ApiError::plain(
        StatusCode::METHOD_NOT_ALLOWED,
        "method_not_allowed",
        "method not allowed on this route",
    )
}
