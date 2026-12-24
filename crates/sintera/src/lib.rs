//! # sintera CMS
//!
//! A small headless CMS for axum and SQLite, built to be embedded. A host app builds a [`Cms`],
//! nests its router under a prefix and ships one binary; the standalone `sintera` binary is
//! the same library with a TOML config and the router at `/`.
//!
//! ```no_run
//! # async fn demo() -> Result<(), Box<dyn std::error::Error>> {
//! use axum::Router;
//! use tokio_util::sync::CancellationToken;
//!
//! let cms = sintera::Cms::builder()
//!     .base_path("/cms")
//!     .models_dir("models")
//!     .database(sintera::Database::path("data/cms.db"))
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
//! Every table the CMS creates is prefixed `sintera_`, and its migrations are recorded in
//! `sintera_migrations`, so it can share a database file with a host's own sqlx migrations. A
//! separate file is still the recommended default: SQLite has one writer at a time.

mod cms;
pub mod config;

pub use cms::{Cms, CmsBuilder, Database, Error, Media};
pub use config::Config;

pub use sintera_core::{Model, ModelKind, Models, Role};
pub use sintera_http::{BASE_PATH_HEADER, Identity, Principal};

/// OpenAPI specs without a running server, as `sintera openapi` writes them.
pub mod openapi {
    use sintera_core::Models;
    use sintera_http::{StateConfig, openapi, state_server_url};

    /// The public API spec for a set of models.
    pub fn public(models: &Models, base_path: &str, public_url: Option<&str>) -> serde_json::Value {
        openapi::public_spec(models, &server(base_path, public_url))
    }

    /// The admin API spec for a set of models.
    pub fn admin(models: &Models, base_path: &str, public_url: Option<&str>) -> serde_json::Value {
        openapi::admin_spec(models, &server(base_path, public_url))
    }

    fn server(base_path: &str, public_url: Option<&str>) -> String {
        state_server_url(&StateConfig {
            base_path: crate::cms::normalize_base_path(base_path),
            public_url: public_url.map(str::to_owned),
        })
    }
}
