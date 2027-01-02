//! axum routers for hazel-cms: the public read API, the admin API and both OpenAPI specs.
//!
//! [`router`] returns a `Router` with its state applied; a host nests it under any prefix.

mod admin;
mod admin_auth;
#[cfg(feature = "admin-ui")]
pub mod admin_ui;
pub mod auth;
mod body;
mod changes;
mod comments;
mod compression;
mod content_types;
mod entry_json;
mod error;
mod events;
mod export;
mod identity;
mod images;
mod import;
mod listing;
mod live;
mod locales;
mod mcp;
mod media;
mod notifications;
pub mod openapi;
mod page_types;
mod passages;
mod public;
mod reading;
mod related;
mod revisions;
mod schedule;
mod shared_text;
mod shared_update;
pub mod spaces;
mod state;
mod transfer;
mod trash;
mod tree;
mod uploads;
mod webhooks;
mod wiki;

pub use admin::stop_sharing;
pub use admin_auth::issue_api_key;
pub use auth::{AuthConfig, OidcProviderConfig, RoleFromClaim};
pub use error::{ApiError, ConflictBody, ErrorBody, FieldErrorBody, UnauthenticatedBody, ValidationErrorBody};
pub use events::{ContentEventBody, HEARTBEAT};
pub use export::{ExportError, ExportReport, export};
pub use identity::{BackLink, Identity, Lookup, Principal};
pub use import::{ImportChange, ImportError, ImportOptions, ImportProblem, ImportReport, ImportedEntry, import};
pub use listing::index_fields;
pub use live::{LiveSaveBody, keep_live_drafts};
pub use media::{
    DEFAULT_ALLOWED_TYPES, MediaBody, MediaSettings, OPAQUE_TYPE, delete_unused as delete_unused_media,
    run_cleanup as run_media_cleanup,
};
pub use notifications::{
    NotificationBody, NotificationComment, NotificationList, NotificationSpace, NotificationsQuery,
    Reason as NotificationReason, notifications_of, read_notifications,
};
pub use schedule::{CHECK_EVERY, PREVIEW_SECONDS, publish_due, run as run_schedules};
pub use state::{AppState, CurrentModels, StateConfig, server_url as state_server_url};
pub use trash::prune_trash;
pub use uploads::{MAX_PART as MAX_UPLOAD_PART, forget_idle_uploads};
pub use webhooks::{
    DeliveryBody, MAX_ATTEMPTS, SecretKey, WebhookBody, WebhookEvent, WebhookPayload, backoff, deliver_due,
    http_client, queue_webhook_events, run_webhooks, signature,
};
pub use wiki::{reindex, reindex_model, stored_models};

use axum::Router;
use axum::extract::FromRequest;
use axum::response::IntoResponse;
use axum::routing::{any, get, post, put};

/// The header every response from the CMS router carries, naming its configured base path.
/// `hazel_cms::Cms::verify_mount` uses it to check that the router is nested where `base_path`
/// says.
pub const BASE_PATH_HEADER: &str = "x-hazel-base-path";

/// The CMS router: public API under `/api/v1`, admin API under `/admin/api`.
pub fn router(state: AppState) -> Router {
    let base = state.base_path().to_owned();
    // Lists that cover every collection take `?space=…`, and so do the routes of a collection.
    let for_space = axum::middleware::from_fn_with_state(state.clone(), spaces::space_parameter);
    let in_space = {
        let state = state.clone();
        let inner = collection_routes()
            .fallback(error::fallback)
            .method_not_allowed_fallback(error::method_not_allowed)
            .with_state(state.clone());
        any(move |req: axum::extract::Request| spaces::collections(state, inner, req))
    };
    let router = Router::new();
    #[cfg(feature = "oidc")]
    let router = router
        .route("/auth/login", get(auth::oidc::login))
        .route("/auth/callback", get(auth::oidc::callback))
        .route("/auth/logout", post(auth::oidc::logout))
        .route("/auth/providers", get(auth::oidc::providers));
    let router = router
        // Public API
        .route("/api/v1/openapi.json", get(public::openapi))
        .route("/api/v1/events", get(events::public_events))
        .route("/api/v1/media/{id}", get(media::public_media))
        .route("/img", get(images::image))
        .route("/media/{id}", get(media::serve_file))
        .route("/media/{id}/{filename}", get(media::serve_file))
        .route("/api/v1/{collection}", get(public::collection))
        .route("/api/v1/{collection}/by-slug/{slug}", get(public::by_slug))
        .route("/api/v1/{collection}/by-path", get(public::by_path))
        .route("/api/v1/search", get(wiki::public_search))
        .route("/api/v1/{collection}/tree", get(tree::public_tree))
        .route("/api/v1/{collection}/{id}", get(public::by_id))
        .route("/api/v1/{collection}/{id}/children", get(tree::public_children))
        .route("/api/v1/{collection}/{id}/backlinks", get(wiki::public_backlinks))
        // Admin API
        .route("/admin/api/openapi.json", get(admin::openapi))
        .route("/admin/api/me", get(admin_auth::me))
        .route("/admin/api/users", get(admin_auth::list_users))
        .route(
            "/admin/api/users/{id}",
            axum::routing::patch(admin_auth::update_user).delete(admin_auth::delete_user),
        )
        .route(
            "/admin/api/api-keys",
            get(admin_auth::list_api_keys).post(admin_auth::create_api_key),
        )
        .route(
            "/admin/api/api-keys/{id}",
            axum::routing::delete(admin_auth::revoke_api_key),
        )
        .route("/admin/api/audit", get(admin_auth::list_audit))
        .route(
            "/admin/api/changes",
            get(changes::list_changes).layer(for_space.clone()),
        )
        .route("/admin/api/events", get(events::admin_events).layer(for_space.clone()))
        .route("/admin/api/notifications", get(notifications::list_notifications))
        .route("/admin/api/notifications/read", post(notifications::mark_read))
        .route(
            "/admin/api/webhooks",
            get(webhooks::list_webhooks).post(webhooks::create_webhook),
        )
        .route(
            "/admin/api/webhooks/{id}",
            get(webhooks::get_webhook)
                .patch(webhooks::update_webhook)
                .delete(webhooks::delete_webhook),
        )
        .route("/admin/api/webhooks/{id}/secret", post(webhooks::rotate_secret))
        .route("/admin/api/webhooks/{id}/test", post(webhooks::test_webhook))
        .route("/admin/api/webhooks/{id}/deliveries", get(webhooks::list_deliveries))
        .route(
            "/admin/api/webhooks/{id}/deliveries/{delivery}/retry",
            post(webhooks::retry_delivery),
        )
        .route(
            "/admin/api/media",
            get(media::list_media)
                .post(media::upload_media)
                .layer(axum::extract::DefaultBodyLimit::max(
                    // The form around the file, too.
                    usize::try_from(state.media_settings().largest_of_all())
                        .unwrap_or(usize::MAX)
                        .saturating_add(64 * 1024),
                ))
                .layer(for_space.clone()),
        )
        .route(
            "/admin/api/media/uploads",
            post(uploads::start_upload).layer(for_space.clone()),
        )
        .route(
            "/admin/api/media/uploads/{id}",
            get(uploads::get_upload)
                .patch(uploads::send_upload_part)
                .delete(uploads::cancel_upload)
                .layer::<_, std::convert::Infallible>(for_space.clone())
                .layer(axum::extract::DefaultBodyLimit::max(uploads::MAX_PART)),
        )
        .route(
            "/admin/api/media/uploads/{id}/finish",
            post(uploads::finish_upload).layer(for_space.clone()),
        )
        .route(
            "/admin/api/media/{id}",
            get(media::get_media)
                .patch(media::update_media)
                .delete(media::delete_media),
        )
        .route("/admin/api/media/{id}/usage", get(media::media_usage))
        .route("/admin/api/models", get(admin::list_models))
        .route("/admin/api/locales", put(locales::put_locales))
        .route(
            "/admin/api/models/{name}",
            get(admin::get_model)
                .put(content_types::put_model)
                .delete(content_types::delete_model),
        )
        .route("/admin/api/models/{name}/file", get(content_types::model_file))
        .merge(collection_routes().layer(for_space.clone()))
        .route("/admin/api/spaces", get(spaces::list_spaces).post(spaces::create_space))
        .route(
            "/admin/api/spaces/{space}",
            get(spaces::get_space)
                .patch(spaces::update_space)
                .delete(spaces::delete_space),
        )
        .route(
            "/admin/api/spaces/{space}/members",
            get(spaces::list_members).post(spaces::add_space_member),
        )
        .route(
            "/admin/api/spaces/{space}/members/{user}",
            axum::routing::patch(spaces::update_member).delete(spaces::remove_space_member),
        )
        .route("/admin/api/spaces/{space}/collections/{*rest}", in_space)
        .route("/admin/api/search", get(wiki::admin_search).layer(for_space.clone()))
        .route("/admin/api/linked", get(wiki::admin_linked).layer(for_space))
        .route(
            "/admin/api/singletons/{name}/schedule",
            put(schedule::schedule_singleton),
        )
        .route(
            "/admin/api/singletons/{name}/preview",
            post(schedule::preview_singleton),
        )
        .route(
            "/admin/api/singletons/{name}/revisions",
            get(revisions::list_singleton_revisions),
        )
        .route(
            "/admin/api/singletons/{name}/revisions/{rev}",
            get(revisions::get_singleton_revision),
        )
        .route(
            "/admin/api/singletons/{name}/revisions/{rev}/restore",
            post(revisions::restore_singleton_revision),
        )
        .route(
            "/admin/api/singletons/{name}/comments",
            get(comments::list_singleton_comments).post(comments::add_singleton_comment),
        )
        .route("/admin/api/singletons/{name}/review", post(comments::review_singleton))
        .route(
            "/admin/api/singletons/{name}/mentionable",
            get(comments::mentionable_on_singleton),
        )
        .route(
            "/admin/api/singletons/{name}/comments/{comment}/apply",
            post(comments::apply_singleton_comment),
        )
        .route(
            "/admin/api/singletons/{name}/comments/{comment}",
            axum::routing::patch(comments::update_singleton_comment).delete(comments::delete_singleton_comment),
        )
        .route(
            "/admin/api/singletons/{name}",
            get(admin::get_singleton).put(admin::put_singleton),
        )
        .route("/admin/api/singletons/{name}/publish", post(admin::publish_singleton))
        .route(
            "/admin/api/singletons/{name}/unpublish",
            post(admin::unpublish_singleton),
        );
    let router = if state.mcp_enabled() {
        let router = router.route("/mcp", post(mcp::post).get(mcp::not_allowed).delete(mcp::not_allowed));
        if state.mcp_write_drafts() {
            router.route("/mcp/uploads/{ticket}", put(mcp::upload::receive))
        } else {
            router
        }
    } else {
        router
    };
    #[cfg(feature = "admin-ui")]
    let router = if state.admin_ui() && admin_ui::AdminUi::available() {
        router.merge(admin_ui::routes(&base))
    } else {
        router
    };
    router
        .fallback(error::fallback)
        .method_not_allowed_fallback(error::method_not_allowed)
        .layer(axum::middleware::map_response(
            move |mut res: axum::response::Response| {
                let base = base.clone();
                async move {
                    if let Ok(v) = http::HeaderValue::from_str(&base) {
                        res.headers_mut().insert(BASE_PATH_HEADER, v);
                    }
                    // JSON with someone's text in it is never to be read as a page or script.
                    res.headers_mut().insert(
                        http::header::X_CONTENT_TYPE_OPTIONS,
                        http::HeaderValue::from_static("nosniff"),
                    );
                    res
                }
            },
        ))
        .layer(axum::middleware::from_fn_with_state(state.clone(), content_writes))
        .layer(axum::middleware::from_fn(private_responses))
        .layer(compression::layer())
        .with_state(state)
}

/// The entries of a collection. The same routes serve those of a space, below
/// `/admin/api/spaces/{space}` (see [`spaces::collections`]).
fn collection_routes() -> Router<AppState> {
    Router::new()
        .route(
            "/admin/api/collections/{collection}/entries",
            get(admin::list_entries).post(admin::create_entry),
        )
        .route(
            "/admin/api/collections/{collection}/entries/{id}",
            get(admin::get_entry)
                .patch(admin::update_entry)
                .delete(admin::delete_entry),
        )
        .route("/admin/api/collections/{collection}/tree", get(tree::admin_tree))
        .route(
            "/admin/api/collections/{collection}/export",
            get(transfer::export_collection),
        )
        .route(
            "/admin/api/collections/{collection}/import",
            post(transfer::import_collection).layer(axum::extract::DefaultBodyLimit::max(
                // The form around the archive, too.
                transfer::MAX_ARCHIVE as usize + 64 * 1024,
            )),
        )
        .route("/admin/api/collections/{collection}/by-path", get(reading::by_path))
        .route("/admin/api/collections/{collection}/trash", get(trash::list_trash))
        .route(
            "/admin/api/collections/{collection}/trash/{id}",
            axum::routing::delete(trash::delete_trashed),
        )
        .route(
            "/admin/api/collections/{collection}/trash/{id}/restore",
            post(trash::restore),
        )
        .route(
            "/admin/api/collections/{collection}/entries/{id}/backlinks",
            get(wiki::admin_backlinks),
        )
        .route(
            "/admin/api/collections/{collection}/entries/{id}/move",
            post(tree::move_entry),
        )
        .route(
            "/admin/api/collections/{collection}/entries/{id}/translations",
            post(admin::translate_entry),
        )
        .route(
            "/admin/api/collections/{collection}/entries/{id}/publish",
            post(admin::publish_entry),
        )
        .route(
            "/admin/api/collections/{collection}/entries/{id}/unpublish",
            post(admin::unpublish_entry),
        )
        .route(
            "/admin/api/collections/{collection}/entries/{id}/share",
            post(admin::share_entry),
        )
        .route(
            "/admin/api/collections/{collection}/entries/{id}/unshare",
            post(admin::unshare_entry),
        )
        .route(
            "/admin/api/collections/{collection}/entries/{id}/schedule",
            put(schedule::schedule_entry),
        )
        .route(
            "/admin/api/collections/{collection}/entries/{id}/live",
            get(live::connect).post(live::save).delete(live::discard),
        )
        .route(
            "/admin/api/collections/{collection}/entries/{id}/preview",
            post(schedule::preview_entry),
        )
        .route(
            "/admin/api/collections/{collection}/entries/{id}/revisions",
            get(revisions::list_entry_revisions),
        )
        .route(
            "/admin/api/collections/{collection}/entries/{id}/revisions/{rev}",
            get(revisions::get_entry_revision),
        )
        .route(
            "/admin/api/collections/{collection}/entries/{id}/revisions/{rev}/restore",
            post(revisions::restore_entry_revision),
        )
        .route(
            "/admin/api/collections/{collection}/entries/{id}/comments",
            get(comments::list_entry_comments).post(comments::add_entry_comment),
        )
        .route(
            "/admin/api/collections/{collection}/entries/{id}/review",
            post(comments::review_entry),
        )
        .route(
            "/admin/api/collections/{collection}/entries/{id}/mentionable",
            get(comments::mentionable_on_entry),
        )
        .route(
            "/admin/api/collections/{collection}/entries/{id}/comments/{comment}/apply",
            post(comments::apply_entry_comment),
        )
        .route(
            "/admin/api/collections/{collection}/entries/{id}/comments/{comment}",
            axum::routing::patch(comments::update_entry_comment).delete(comments::delete_entry_comment),
        )
}

/// Requests that write content wait for a content type change to finish, and the other way
/// round (see [`AppState::lock_content`]).
async fn content_writes(
    axum::extract::State(state): axum::extract::State<AppState>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let path = req.uri().path();
    let writes = !req.method().is_safe()
        && (path.starts_with("/admin/api/collections/")
            || path.starts_with("/admin/api/singletons/")
            || (path.starts_with("/admin/api/spaces/") && path.contains("/collections/")));
    // An archive is not held in memory; its import waits by itself once it has arrived.
    let archive = path.ends_with("/import") && !path.contains("/entries/");
    if !writes || archive {
        return next.run(req).await;
    }
    // Read the body first: a slow upload must not keep a change waiting.
    let (parts, body) = req.into_parts();
    let whole = axum::extract::Request::from_parts(parts.clone(), body);
    let body = match axum::body::Bytes::from_request(whole, &()).await {
        Ok(b) => b,
        Err(rejection) => return rejection.into_response(),
    };
    let _guard = state.lock_content().await;
    next.run(axum::extract::Request::from_parts(parts, axum::body::Body::from(body)))
        .await
}

/// Keeps drafts, users and sign-in answers out of every cache.
async fn private_responses(req: axum::extract::Request, next: axum::middleware::Next) -> axum::response::Response {
    let path = req.uri().path();
    let private = path.starts_with("/admin/api/") || path.starts_with("/auth/");
    let mut res = next.run(req).await;
    if private {
        res.headers_mut()
            .entry(http::header::CACHE_CONTROL)
            .or_insert(http::HeaderValue::from_static("private, no-store"));
    }
    res
}
