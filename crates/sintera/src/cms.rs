use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use sintera_core::{Model, Models};
use sintera_http::{AppState, AuthConfig, BASE_PATH_HEADER, Identity, StateConfig};
use sintera_store::{ListQuery, Sort, SortKey, Source, SqliteStore, Store};
use sqlx::SqlitePool;
use tokio_util::sync::CancellationToken;

use crate::Config;

/// Where the CMS keeps its data.
pub enum Database {
    /// A database file of its own, opened in WAL mode (the recommended default).
    Path(PathBuf),
    /// The host's pool. The CMS's tables are prefixed `sintera_` and its migrations are
    /// recorded in `sintera_migrations`, so they never collide with the host's.
    Pool(SqlitePool),
    /// A custom storage backend.
    Store(Arc<dyn Store>),
}

impl Database {
    pub fn path(path: impl Into<PathBuf>) -> Self {
        Database::Path(path.into())
    }
    pub fn pool(pool: SqlitePool) -> Self {
        Database::Pool(pool)
    }
    pub fn store(store: Arc<dyn Store>) -> Self {
        Database::Store(store)
    }
}

/// Where uploaded media go. Uploads arrive in M6; the slot is part of the builder from M1 so
/// host code does not change later.
#[derive(Debug, Clone, Default)]
pub enum Media {
    /// No media storage.
    #[default]
    None,
    /// A directory on the local filesystem.
    Fs(PathBuf),
}

impl Media {
    pub fn fs(dir: impl Into<PathBuf>) -> Self {
        Media::Fs(dir.into())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Models(#[from] sintera_core::ModelError),
    #[error("database: {0}")]
    Store(#[from] sintera_store::StoreError),
    #[error("configuration: {0}")]
    Config(String),
    #[error("mount check failed: {0}")]
    Mount(String),
}

enum ModelSource {
    Dir(PathBuf),
    Models(Vec<Model>),
}

/// Builds a [`Cms`]. Nothing is spawned in `build()`; background work runs in [`Cms::run`].
pub struct CmsBuilder {
    base_path: String,
    public_url: Option<String>,
    models: Option<ModelSource>,
    database: Option<Database>,
    media: Media,
    identity: Option<Arc<dyn Identity>>,
    auth: AuthConfig,
    admin_ui: bool,
    keep_revisions: u32,
}

impl CmsBuilder {
    /// Where the host nests the router, e.g. `/cms`. Used for URLs and the specs' servers.
    pub fn base_path(mut self, base_path: impl Into<String>) -> Self {
        self.base_path = base_path.into();
        self
    }

    /// The public origin, e.g. `https://cms.example.com`.
    pub fn public_url(mut self, url: impl Into<String>) -> Self {
        self.public_url = Some(url.into());
        self
    }

    /// Loads model files from a directory at build time.
    pub fn models_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.models = Some(ModelSource::Dir(dir.into()));
        self
    }

    /// Models built in code.
    pub fn models(mut self, models: Vec<Model>) -> Self {
        self.models = Some(ModelSource::Models(models));
        self
    }

    pub fn database(mut self, database: Database) -> Self {
        self.database = Some(database);
        self
    }

    pub fn media(mut self, media: Media) -> Self {
        self.media = media;
        self
    }

    /// Who is calling the admin API, decided by the host app (its own sessions). Without one,
    /// the CMS uses its built-in OIDC login (see [`CmsBuilder::auth`]). API keys work either
    /// way.
    pub fn identity(mut self, identity: impl Identity) -> Self {
        self.identity = Some(Arc::new(identity));
        self
    }

    /// Login providers, bootstrap admins, session lifetimes and API key rules.
    pub fn auth(mut self, auth: AuthConfig) -> Self {
        self.auth = auth;
        self
    }

    /// Serve the built-in admin UI under `<base_path>/admin/` (default: on, when the crate is
    /// built with the `admin-ui` feature).
    pub fn admin_ui(mut self, on: bool) -> Self {
        self.admin_ui = on;
        self
    }

    /// Revisions kept per entry besides every revision that was published (default 50; 0
    /// keeps all).
    pub fn keep_revisions(mut self, n: u32) -> Self {
        self.keep_revisions = n;
        self
    }

    /// Takes base path, public URL, models directory, database and media from a [`Config`].
    pub fn config(self, config: &Config) -> Self {
        let mut b = self
            .base_path(config.base_path.clone())
            .models_dir(config.models_dir.clone())
            .database(Database::path(config.database_path()))
            .media(Media::fs(config.media_path()))
            .auth(config.auth.clone())
            .admin_ui(config.admin_ui)
            .keep_revisions(config.keep_revisions);
        b.public_url = config.public_url.clone();
        b
    }

    /// Loads and checks the models, opens the database and runs the CMS's own migrations.
    pub async fn build(self) -> Result<Cms, Error> {
        let models = match self.models {
            Some(ModelSource::Dir(dir)) => Models::load_dir(&dir)?,
            Some(ModelSource::Models(list)) => Models::new(list)?,
            None => return Err(Error::Config("no models: call models_dir() or models()".into())),
        };
        let store: Arc<dyn Store> = match self.database {
            Some(Database::Path(p)) => Arc::new(SqliteStore::open(&p).await?),
            Some(Database::Pool(pool)) => Arc::new(SqliteStore::from_pool(pool)),
            Some(Database::Store(s)) => s,
            None => return Err(Error::Config("no database: call database()".into())),
        };
        store.migrate().await?;
        report_invalid_entries(store.as_ref(), &models).await?;

        let base_path = normalize_base_path(&self.base_path);
        let auth_copy = self.auth.clone();
        let state = AppState::new(
            store,
            models,
            self.identity,
            StateConfig {
                base_path: base_path.clone(),
                public_url: self.public_url,
                auth: self.auth,
                admin_ui: self.admin_ui,
                keep_revisions: (self.keep_revisions > 0).then_some(self.keep_revisions),
            },
        )
        .map_err(Error::Config)?;
        Ok(Cms {
            inner: Arc::new(Inner {
                state,
                auth: auth_copy,
                media: self.media,
            }),
        })
    }
}

/// `"/cms/"` and `"cms"` become `"/cms"`; `"/"` becomes `""`.
pub(crate) fn normalize_base_path(p: &str) -> String {
    let trimmed = p.trim().trim_matches('/');
    if trimmed.is_empty() {
        String::new()
    } else {
        format!("/{trimmed}")
    }
}

/// Logs entries that no longer match their model (after a model change). The CMS still starts.
async fn report_invalid_entries(store: &dyn Store, models: &Models) -> Result<(), Error> {
    for m in models.iter() {
        let mut query = ListQuery {
            collection: m.name.clone(),
            source: Source::Draft,
            status: None,
            filters: vec![],
            search: None,
            sort: Sort {
                key: SortKey::Column("created_at".into()),
                desc: false,
            },
            limit: 500,
            after: None,
        };
        let mut invalid = Vec::new();
        loop {
            let page = store.list_entries(&query).await?;
            for e in &page.items {
                if !m.is_valid(&serde_json::Value::Object(e.data.clone())) {
                    invalid.push(e.id.clone());
                }
            }
            match page.next {
                Some(next) => query.after = Some(next),
                None => break,
            }
        }
        if !invalid.is_empty() {
            tracing::warn!(
                model = %m.name,
                count = invalid.len(),
                entries = ?invalid.iter().take(20).collect::<Vec<_>>(),
                "entries no longer match their model; they cannot be published until fixed"
            );
        }
    }
    Ok(())
}

struct Inner {
    state: AppState,
    auth: AuthConfig,
    #[allow(dead_code)] // used from M6
    media: Media,
}

/// A built CMS. Cheap to clone.
#[derive(Clone)]
pub struct Cms {
    inner: Arc<Inner>,
}

impl Cms {
    pub fn builder() -> CmsBuilder {
        CmsBuilder {
            base_path: String::new(),
            public_url: None,
            models: None,
            database: None,
            media: Media::None,
            identity: None,
            auth: AuthConfig::default(),
            admin_ui: true,
            keep_revisions: 50,
        }
    }

    /// The CMS router with its state applied: public API, admin API (and, from later
    /// milestones, the admin UI, media and event streams). Nest it at [`Cms::base_path`].
    pub fn router(&self) -> Router {
        sintera_http::router(self.inner.state.clone())
    }

    /// Runs the CMS's background work until `shutdown` is cancelled. Spawn it once.
    ///
    /// Today that is pruning expired sessions and abandoned logins every 15 minutes. From M5 it
    /// also holds the event broadcast pump and webhook delivery.
    pub async fn run(self, shutdown: CancellationToken) -> Result<(), Error> {
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(15 * 60));
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => break,
                _ = tick.tick() => self.prune().await,
            }
        }
        tracing::debug!("sintera background tasks stopped");
        Ok(())
    }

    async fn prune(&self) {
        let store = self.store();
        let idle = self.inner.auth.session_idle_minutes as i64 * 60;
        let now = sintera_core::time::now();
        if let Err(e) = store.prune_sessions(&now, &sintera_core::time::from_now(-idle)).await {
            tracing::warn!(error = %e, "could not prune sessions");
        }
        if let Err(e) = store.prune_login_states(&sintera_core::time::from_now(-600)).await {
            tracing::warn!(error = %e, "could not prune login states");
        }
    }

    /// Creates an API key, e.g. for a first machine client before anyone has signed in.
    /// Returns the key's id and the full key, which is shown only here.
    pub async fn create_api_key(&self, name: &str, scopes: Vec<String>) -> Result<(String, String), Error> {
        let (key, secret) = sintera_http::issue_api_key(self.store().as_ref(), self.models(), name, scopes, "cli")
            .await
            .map_err(|e| Error::Config(e.body["errors"].to_string()))?;
        Ok((key.id, secret))
    }

    /// The normalized base path, e.g. `/cms`, or empty for the root.
    pub fn base_path(&self) -> &str {
        self.inner.state.base_path()
    }

    pub fn models(&self) -> &Models {
        self.inner.state.models()
    }

    /// The storage backend, for tools such as export and reindex.
    pub fn store(&self) -> &Arc<dyn Store> {
        self.inner.state.store()
    }

    /// Checks that `app` serves this CMS at its base path: call it at startup (or in a test)
    /// after nesting the router, so a mismatch between `base_path` and the nest prefix fails
    /// loudly instead of producing broken URLs.
    pub async fn verify_mount(&self, app: &Router) -> Result<(), Error> {
        use tower::ServiceExt;
        let uri = format!("{}/api/v1/openapi.json", self.base_path());
        let req = axum::http::Request::get(&uri)
            .body(axum::body::Body::empty())
            .map_err(|e| Error::Mount(e.to_string()))?;
        let Ok(res) = app.clone().oneshot(req).await;
        let header = res.headers().get(BASE_PATH_HEADER).and_then(|v| v.to_str().ok());
        match header.filter(|_| res.status().is_success()) {
            Some(b) if b == self.base_path() => Ok(()),
            Some(b) => Err(Error::Mount(format!(
                "the router answering {uri} has base_path `{b}`, but this CMS has `{}`",
                self.base_path()
            ))),
            None => Err(Error::Mount(format!(
                "no CMS router answers at {uri}; nest cms.router() at `{}` or change base_path",
                if self.base_path().is_empty() {
                    "/"
                } else {
                    self.base_path()
                }
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn base_paths() {
        assert_eq!(super::normalize_base_path(""), "");
        assert_eq!(super::normalize_base_path("/"), "");
        assert_eq!(super::normalize_base_path("cms"), "/cms");
        assert_eq!(super::normalize_base_path("/cms/"), "/cms");
        assert_eq!(super::normalize_base_path("/a/b"), "/a/b");
    }
}
