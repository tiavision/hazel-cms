//! # hazel-cms
//!
//! A small headless CMS for axum and SQLite, built to be embedded. A host app builds a [`Cms`],
//! nests its router under a prefix and ships one binary; the standalone `hazel-cms` binary is
//! the same library with a TOML config and the router at `/`.
//!
//! ```no_run
//! # async fn demo() -> Result<(), Box<dyn std::error::Error>> {
//! use axum::Router;
//! use tokio_util::sync::CancellationToken;
//!
//! let cms = hazel_cms::Cms::builder()
//!     .base_path("/cms")
//!     .models_dir("models")
//!     .database(hazel_cms::Database::path("data/cms.db"))
//!     .build()
//!     .await?;
//!
//! let app = Router::new().nest("/cms", cms.router());
//! cms.verify_mount(&app).await?;
//!
//! let shutdown = CancellationToken::new();
//! let tasks = tokio::spawn(cms.clone().run(shutdown.clone()));
//! let listener = tokio::net::TcpListener::bind("127.0.0.1:8080").await?;
//! axum::serve(listener, app).with_graceful_shutdown(shutdown.clone().cancelled_owned()).await?;
//! tasks.await??;
//! # Ok(()) }
//! ```
//!
//! Every table the CMS creates is prefixed `hazel_`, and its migrations are recorded in
//! `hazel_migrations`, so it can share a database file with a host's own sqlx migrations. A
//! separate file is still the recommended default: SQLite has one writer at a time.

mod cms;
pub mod config;

pub use cms::{Cms, CmsBuilder, Database, Error, Media, S3Media};
pub use config::Config;
pub use hazel_cms_http::{ExportReport, ImportChange, ImportOptions, ImportProblem, ImportReport, ImportedEntry};
pub use hazel_cms_http::{SecretKey, WebhookEvent, WebhookPayload, signature as webhook_signature};

pub use hazel_cms_http::spaces::SpaceError;
pub use hazel_cms_http::{
    ApiError, NotificationBody, NotificationComment, NotificationList, NotificationReason, NotificationSpace,
    NotificationsQuery,
};
pub use hazel_cms_store::{ContentEvent, NewNotification, NotifyReason, ReadUpTo, Space, SpaceData, SpaceMember};

pub use hazel_cms_core::{Model, ModelKind, Models, Role, SpaceRole};
pub use hazel_cms_http::{
    AuthConfig, BASE_PATH_HEADER, BackLink, CurrentModels, Identity, Lookup, OidcProviderConfig, Principal,
    RoleFromClaim,
};

/// OpenAPI specs without a running server, as `hazel-cms openapi` writes them.
pub mod openapi {
    use hazel_cms_core::Models;
    use hazel_cms_http::{StateConfig, openapi, state_server_url};

    /// The public API spec for the models of a config.
    pub fn public(models: &Models, config: &crate::Config) -> serde_json::Value {
        openapi::public_spec(models, &server(config), &config.auth, &config.locales)
    }

    /// The admin API spec for the models of a config.
    pub fn admin(models: &Models, config: &crate::Config) -> serde_json::Value {
        openapi::admin_spec(models, &server(config), &config.auth, &config.locales)
    }

    /// The generic admin spec the admin UI is type-checked against: entry operations with
    /// `{collection}` and `{name}` parameters instead of one set per model.
    pub fn admin_ui(config: &crate::Config) -> serde_json::Value {
        openapi::admin_ui_spec(&server(config), &config.auth)
    }

    fn server(config: &crate::Config) -> String {
        state_server_url(&StateConfig {
            temp_dir: None,
            base_path: crate::cms::normalize_base_path(&config.base_path),
            public_url: config.public_url.clone(),
            auth: config.auth.clone(),
            admin_ui: false,
            keep_revisions: None,
            media: Default::default(),
            secret_key: None,
            search_mode: Default::default(),
            webhook_debounce: Default::default(),
            space_creators: None,
            live_editing: false,
            trash_days: 0,
            mcp: false,
            mcp_write_drafts: false,
            locales: Vec::new(),
            time_zone: Default::default(),
        })
    }
}
