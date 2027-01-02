use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use hazel_cms_core::{Model, Models, Role, SpaceRole};
use hazel_cms_http::spaces::{self, SpaceError};
use hazel_cms_http::{
    ApiError, AppState, AuthConfig, BASE_PATH_HEADER, Identity, NotificationList, NotificationsQuery, Principal,
    SecretKey, StateConfig,
};
use hazel_cms_store::{
    Content, ContentEvent, ListQuery, NewNotification, ReadUpTo, Sort, SortKey, Source, Space, SpaceData, SpaceMember,
    SqliteStore, Store,
};
use sqlx::SqlitePool;
use tokio_util::sync::CancellationToken;

use crate::Config;

/// Where the CMS keeps its data.
pub enum Database {
    /// A database file of its own, opened in WAL mode (the recommended default).
    Path(PathBuf),
    /// The host's pool. The CMS's tables are prefixed `hazel_` and its migrations are
    /// recorded in `hazel_migrations`, so they never collide with the host's.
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

/// Where uploaded media go. Files are stored by their SHA-256 (`ab/cd/<hash>`), so the same
/// bytes are kept once.
#[derive(Clone, Default)]
pub enum Media {
    /// No media storage: the media endpoints answer 404.
    #[default]
    None,
    /// A directory on the local filesystem.
    Fs(PathBuf),
    /// An S3 bucket, or an S3-compatible store (needs the `s3` feature).
    S3(S3Media),
    /// A custom backend.
    Store(Arc<dyn hazel_cms_store::BlobStore>),
}

impl std::fmt::Debug for Media {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Media::None => f.write_str("None"),
            Media::Fs(p) => f.debug_tuple("Fs").field(p).finish(),
            Media::S3(c) => f.debug_tuple("S3").field(&c.bucket).finish(),
            Media::Store(_) => f.write_str("Store(..)"),
        }
    }
}

/// Where an S3 bucket is; see [`Media::S3`]. Credentials not given come from the `AWS_*`
/// environment variables.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct S3Media {
    pub bucket: String,
    pub region: Option<String>,
    /// For S3-compatible stores, e.g. `https://s3.example.com` or `http://localhost:9000`.
    pub endpoint: Option<String>,
    /// A folder in the bucket, e.g. `cms/media`.
    pub prefix: Option<String>,
    pub access_key_id: Option<String>,
    pub secret_access_key: Option<String>,
    /// Address the bucket in the path (`endpoint/bucket/key`), as many S3-compatible stores need.
    pub path_style: bool,
}

impl Media {
    pub fn fs(dir: impl Into<PathBuf>) -> Self {
        Media::Fs(dir.into())
    }

    pub fn s3(config: S3Media) -> Self {
        Media::S3(config)
    }

    fn open(self) -> Result<Option<Arc<dyn hazel_cms_store::BlobStore>>, Error> {
        Ok(match self {
            Media::None => None,
            Media::Fs(dir) => Some(Arc::new(hazel_cms_store::FsBlobStore::new(dir))),
            Media::Store(s) => Some(s),
            #[cfg(feature = "s3")]
            Media::S3(c) => {
                if c.bucket.is_empty() {
                    return Err(Error::Config("media.s3.bucket is empty".into()));
                }
                let store = hazel_cms_store::S3BlobStore::new(&hazel_cms_store::S3Config {
                    bucket: c.bucket,
                    region: c.region,
                    endpoint: c.endpoint,
                    prefix: c.prefix,
                    access_key_id: c.access_key_id,
                    secret_access_key: c.secret_access_key,
                    path_style: c.path_style,
                })?;
                Some(Arc::new(store))
            }
            #[cfg(not(feature = "s3"))]
            Media::S3(_) => {
                return Err(Error::Config("media in S3 needs hazel-cms's `s3` feature".into()));
            }
        })
    }
}

/// Where the key that encrypts webhook signing secrets comes from.
#[derive(Debug, Clone)]
enum SecretKeySource {
    Key(SecretKey),
    /// A file holding the key in base64, created with a new random key when missing.
    File(PathBuf),
    /// A configured key that does not parse.
    Invalid(String),
}

impl SecretKeySource {
    fn load(self) -> Result<SecretKey, Error> {
        match self {
            SecretKeySource::Key(k) => Ok(k),
            SecretKeySource::Invalid(e) => Err(Error::Config(e)),
            SecretKeySource::File(path) => match std::fs::read_to_string(&path) {
                Ok(text) => {
                    SecretKey::from_base64(&text).map_err(|e| Error::Config(format!("{}: {e}", path.display())))
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    let key = SecretKey::generate();
                    write_private(&path, &key.to_base64()).map_err(|e| {
                        Error::Config(format!("could not write the secret key to {}: {e}", path.display()))
                    })?;
                    tracing::info!(path = %path.display(), "created the key that encrypts webhook secrets; back it up with the database");
                    Ok(key)
                }
                Err(e) => Err(Error::Config(format!(
                    "could not read the secret key {}: {e}",
                    path.display()
                ))),
            },
        }
    }
}

/// Writes a new file readable by its owner only.
fn write_private(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut f = options.open(path)?;
    f.write_all(text.as_bytes())?;
    f.write_all(b"\n")?;
    f.sync_all()
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Models(#[from] hazel_cms_core::ModelError),
    #[error("database: {0}")]
    Store(#[from] hazel_cms_store::StoreError),
    #[error("configuration: {0}")]
    Config(String),
    #[error("mount check failed: {0}")]
    Mount(String),
    #[error("export: {0}")]
    Export(#[from] hazel_cms_http::ExportError),
    #[error("import: {0}")]
    Import(#[from] hazel_cms_http::ImportError),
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
    event_retention_days: u32,
    trash_days: u32,
    media_settings: hazel_cms_http::MediaSettings,
    secret_key: Option<SecretKeySource>,
    search_mode: Result<hazel_cms_core::search::SearchMode, String>,
    webhook_debounce: std::time::Duration,
    space_creators: Role,
    live_editing: bool,
    mcp: bool,
    mcp_write_drafts: bool,
    locales: Vec<String>,
    time_zone: Option<String>,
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

    /// The largest upload in bytes (default 20 MB).
    pub fn media_max_bytes(mut self, bytes: u64) -> Self {
        self.media_settings.max_bytes = bytes;
        self
    }

    /// The largest upload that is stored without being looked into (`?opaque=true`), in bytes. Such a file is never held in
    /// memory, so this can be much more than [`media_max_bytes`](Self::media_max_bytes), which is the limit without it.
    pub fn media_opaque_max_bytes(mut self, bytes: Option<u64>) -> Self {
        self.media_settings.opaque_max_bytes = bytes;
        self
    }

    /// The accepted upload types, sniffed from the bytes: `image/png`, or `image/*` for a family
    /// (default: PNG, JPEG, GIF, WebP, AVIF and PDF). SVG and HTML can be allowed, but are only
    /// ever served as downloads. `application/octet-stream`, named as such, lets an upload ask with `?opaque=true` to be
    /// stored without being looked into.
    pub fn media_types<S: Into<String>>(mut self, types: impl IntoIterator<Item = S>) -> Self {
        self.media_settings.allowed_types = types.into_iter().map(Into::into).collect();
        self
    }

    /// Deletes a file once no entry has used it for this long: not in its draft, its published copy, a version in its
    /// history or a text people are typing. The time is for texts that are not saved yet. `None` (the default) keeps
    /// unused files in the library. [`Cms::run`] looks every hour.
    pub fn delete_unused_media_after(mut self, time: Option<std::time::Duration>) -> Self {
        self.media_settings.delete_unused_after = time;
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

    /// Days the event log keeps changes for streams that reconnect (default 7; 0 keeps all).
    /// A client that comes back after longer gets a `reset` event and reloads.
    pub fn event_retention_days(mut self, days: u32) -> Self {
        self.event_retention_days = days;
        self
    }

    /// Days that deleted entries stay in the trash, where people can restore them (default 30; 0 keeps them until
    /// someone deletes them for good). [`Cms::run`] looks every 15 minutes.
    pub fn trash_days(mut self, days: u32) -> Self {
        self.trash_days = days;
        self
    }

    /// The key that encrypts webhook signing secrets in the database. Default: a file next to
    /// the database (`<name>.key`, created on first start) with [`Database::Path`]; with
    /// another database, webhooks are unavailable until a key is set.
    pub fn secret_key(mut self, key: SecretKey) -> Self {
        self.secret_key = Some(SecretKeySource::Key(key));
        self
    }

    /// Keeps the webhook secret key in this file (created with a new key when missing).
    pub fn secret_key_file(mut self, path: impl Into<PathBuf>) -> Self {
        self.secret_key = Some(SecretKeySource::File(path.into()));
        self
    }

    /// How full-text search treats words (default [`SearchMode::Default`]); a language mode
    /// stems words, e.g. `"german".parse()`, or `"german, english".parse()` for content in both. A change rebuilds the index at the next build.
    ///
    /// [`SearchMode::Default`]: hazel_cms_core::search::SearchMode::Default
    pub fn search_mode(mut self, mode: hazel_cms_core::search::SearchMode) -> Self {
        self.search_mode = Ok(mode);
        self
    }

    /// Changes within this window go out to a webhook as one delivery (default 2 s).
    pub fn webhook_debounce(mut self, window: std::time::Duration) -> Self {
        self.webhook_debounce = window;
        self
    }

    /// The least role that may create shared spaces. Default: `Role::Editor`.
    /// `Role::Viewer` is everyone with a role.
    pub fn space_creators(mut self, least: Role) -> Self {
        self.space_creators = least;
        self
    }

    /// Whether people who edit one entry at the same time see each other type (default on). Off, the
    /// editor merges their changes when they save.
    pub fn live_editing(mut self, enabled: bool) -> Self {
        self.live_editing = enabled;
        self
    }

    /// The content languages that are always there, the default first (e.g. `["en", "de"]`). More can be
    /// added while the CMS runs (`PUT /admin/api/locales`). Models with `localized: true` keep one version
    /// per language and need at least one.
    pub fn locales<I, S>(mut self, locales: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.locales = locales.into_iter().map(Into::into).collect();
        self
    }

    /// The time zone list filters work out `today` in, e.g. `Europe/Berlin`: an event without an
    /// end stays upcoming until the end of its day there. Default: the system's time zone.
    pub fn time_zone(mut self, name: impl Into<String>) -> Self {
        self.time_zone = Some(name.into());
        self
    }

    /// Serves the MCP endpoint at `{base_path}/mcp`, for AI agents (default off). It only reads,
    /// unless [`mcp_write_drafts`](Self::mcp_write_drafts) is on.
    pub fn mcp(mut self, enabled: bool) -> Self {
        self.mcp = enabled;
        self
    }

    /// Lets AI agents create pages and change drafts over MCP, as far as the caller's role or API
    /// key allows (default off). They cannot publish, move published pages or delete.
    pub fn mcp_write_drafts(mut self, enabled: bool) -> Self {
        self.mcp_write_drafts = enabled;
        self
    }

    /// Takes base path, public URL, models directory, database and media from a [`Config`].
    pub fn config(self, config: &Config) -> Self {
        let mut b = self
            .base_path(config.base_path.clone())
            .models_dir(config.models_dir.clone())
            .database(Database::path(config.database_path()))
            .media(match &config.media.s3 {
                Some(s3) => Media::S3(s3.clone()),
                None => Media::fs(config.media_path()),
            })
            .media_max_bytes(config.media.max_size_mb.saturating_mul(1024 * 1024))
            .media_opaque_max_bytes(match config.media.opaque_max_size_mb {
                0 => None,
                mb => Some(mb.saturating_mul(1024 * 1024)),
            })
            .media_types(config.media.allowed_types.clone())
            .delete_unused_media_after(match config.media.delete_unused_after_days {
                0 => None,
                days => Some(std::time::Duration::from_secs(u64::from(days) * 86_400)),
            })
            .auth(config.auth.clone())
            .admin_ui(config.admin_ui)
            .keep_revisions(config.keep_revisions)
            .event_retention_days(config.event_retention_days)
            .trash_days(config.trash_days)
            .webhook_debounce(std::time::Duration::from_millis(config.webhooks.debounce_ms))
            .space_creators(config.spaces.create)
            .live_editing(config.live_editing)
            .mcp(config.mcp.enabled)
            .mcp_write_drafts(config.mcp.write_drafts)
            .locales(config.locales.clone());
        b.time_zone = config.time_zone.clone();
        b.public_url = config.public_url.clone();
        b.search_mode = config.search.mode.parse().map_err(|e| format!("search.mode: {e}"));
        b.secret_key = Some(match &config.secret_key {
            Some(k) => match SecretKey::from_base64(k) {
                Ok(k) => SecretKeySource::Key(k),
                // Reported by build().
                Err(e) => SecretKeySource::Invalid(format!("secret_key: {e}")),
            },
            None => SecretKeySource::File(config.secret_key_path()),
        });
        b
    }

    /// Loads and checks the models, opens the database and runs the CMS's own migrations.
    pub async fn build(self) -> Result<Cms, Error> {
        let search_mode = self.search_mode.map_err(Error::Config)?;
        let fixed = match self.models {
            Some(ModelSource::Dir(dir)) => Models::read_dir(&dir)?,
            Some(ModelSource::Models(list)) => list,
            None => return Err(Error::Config("no models: call models_dir() or models()".into())),
        };
        let secret_key = match self.secret_key {
            Some(source) => Some(source.load()?),
            None => match &self.database {
                Some(Database::Path(p)) => Some(SecretKeySource::File(p.with_extension("key")).load()?),
                _ => None,
            },
        };
        let temp_dir = match &self.database {
            Some(Database::Path(p)) => p.parent().filter(|d| !d.as_os_str().is_empty()).map(Into::into),
            _ => None,
        };
        let store: Arc<dyn Store> = match self.database {
            Some(Database::Path(p)) => Arc::new(SqliteStore::open(&p).await?),
            Some(Database::Pool(pool)) => Arc::new(SqliteStore::from_pool(pool)),
            Some(Database::Store(s)) => s,
            None => return Err(Error::Config("no database: call database()".into())),
        };
        store.migrate().await?;
        // Content types created through the admin API come from the database, beside the files.
        let mut stored = std::collections::HashMap::new();
        let mut taken_over = Vec::new();
        let mut list = fixed;
        for m in store.list_models().await? {
            let model = hazel_cms_core::Model::from_definition(&m.name, m.definition.clone())
                .map_err(|e| Error::Config(format!("content type `{}` stored in the database: {e}", m.name)))?;
            if let Some(file) = list.iter().find(|f| f.name == m.name) {
                if file.schema != model.schema {
                    return Err(Error::Config(format!(
                        "content type `{}` is defined in a model file and, differently, in the admin. To keep it in \
                         the file, start without the file, download it in the admin (Content types) and put that one \
                         into the models directory; to keep it in the admin, remove the file",
                        m.name
                    )));
                }
                taken_over.push(m.name);
                continue;
            }
            list.push(model);
            stored.insert(m.name, m.definition);
        }
        if list.is_empty() {
            tracing::warn!("no content types yet: add model files, or create content types in the admin");
        }
        let models = Models::new(list)?;
        for name in taken_over {
            store.release_model(&name).await?;
            tracing::info!(model = %name, "the content type is defined in its model file from now on");
        }
        report_invalid_entries(store.as_ref(), &models).await?;
        // `subscribe()` receivers get every event after this point, even when run() starts later.
        let events_from = store.event_bounds().await?.map_or(0, |(_, max)| max);

        let time_zone = match &self.time_zone {
            Some(name) => jiff::tz::TimeZone::get(name).map_err(|_| {
                Error::Config(format!(
                    "time_zone: `{name}` is not a time zone such as `Europe/Berlin`"
                ))
            })?,
            None => jiff::tz::TimeZone::try_system().unwrap_or(jiff::tz::TimeZone::UTC),
        };
        let base_path = normalize_base_path(&self.base_path);
        let auth_copy = self.auth.clone();
        let blobs = self.media.open()?;
        let added = store.locales().await?;
        let state = AppState::new(
            store,
            blobs,
            models,
            stored,
            added,
            self.identity,
            StateConfig {
                temp_dir,
                base_path: base_path.clone(),
                public_url: self.public_url,
                auth: self.auth,
                admin_ui: self.admin_ui,
                keep_revisions: (self.keep_revisions > 0).then_some(self.keep_revisions),
                media: self.media_settings,
                secret_key,
                search_mode,
                webhook_debounce: self.webhook_debounce,
                space_creators: Some(self.space_creators),
                live_editing: self.live_editing,
                trash_days: self.trash_days,
                mcp: self.mcp,
                mcp_write_drafts: self.mcp_write_drafts,
                locales: self.locales,
                time_zone: Some(time_zone),
            },
        )
        .map_err(Error::Config)?;
        // Stored versions follow the models: a model that became localized gets the default
        // language for its existing entries.
        let mut moved = Vec::new();
        for m in hazel_cms_http::stored_models(&state).await? {
            let n = state
                .store()
                .normalize_locales(m.key(), m.localized, &state.default_locale())
                .await?;
            if n > 0 {
                moved.push(m.clone());
                tracing::info!(model = %m.name, entries = n, localized = m.localized, "updated entry languages");
            }
        }
        hazel_cms_http::index_fields(&state).await;
        // A new search mode, or new stemming rules (or the first start since M8), rebuilds the index.
        if state
            .store()
            .configure_search(&search_mode.index_name(), search_mode.tokenizer())
            .await?
        {
            tracing::info!("rebuilding the search index and links; with many entries this takes a few minutes");
            let n = hazel_cms_http::reindex(&state).await?;
            state.store().search_rebuilt(&search_mode.index_name()).await?;
            tracing::info!(
                mode = search_mode.name(),
                entries = n,
                "rebuilt the search index and links"
            );
        } else if search_mode.goes_by_language() {
            // These were indexed by the rules of another language than they are in now.
            for m in moved {
                hazel_cms_http::reindex_model(&state, &m).await?;
            }
        }
        Ok(Cms {
            inner: Arc::new(Inner {
                state,
                auth: auth_copy,
                event_retention_days: self.event_retention_days,
                events_from,
                events: tokio::sync::broadcast::channel(EVENT_CAPACITY).0,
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
            locale: None,
            fallback: None,
            parent: None,
            links: None,
            page_types: None,
            collection: m.name.clone(),
            source: Source::Draft,
            content: Content::Whole,
            status: None,
            scheduled: false,
            filters: vec![],
            compares: vec![],
            timeline: None,
            search: None,
            sort: Sort {
                key: SortKey::Column("created_at".into()),
                desc: false,
            },
            limit: 500,
            after: None,
        };
        if m.is_scoped() {
            // Whether people's entries in their spaces are valid is not for the server log.
            if store.list_entries(&query).await?.items.is_empty() {
                continue;
            }
            tracing::warn!(
                model = %m.name,
                "this model is kept in spaces now, but has shared entries from before; nobody sees them until `personal` or `spaces` is removed"
            );
            continue;
        }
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
    event_retention_days: u32,
    /// Where the [`Cms::subscribe`] pump starts.
    events_from: i64,
    events: tokio::sync::broadcast::Sender<ContentEvent>,
}

/// Days finished webhook deliveries stay in the log.
const WEBHOOK_LOG_DAYS: i64 = 30;
/// How long a notification is kept after it was read.
const READ_NOTIFICATION_DAYS: i64 = 30;

/// Events a [`Cms::subscribe`] receiver can fall behind by before it sees `Lagged`.
const EVENT_CAPACITY: usize = 1024;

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
            event_retention_days: 30,
            trash_days: 30,
            media_settings: hazel_cms_http::MediaSettings::default(),
            secret_key: None,
            search_mode: Ok(Default::default()),
            webhook_debounce: std::time::Duration::from_secs(2),
            space_creators: Role::Editor,
            live_editing: true,
            mcp: false,
            mcp_write_drafts: false,
            locales: Vec::new(),
            time_zone: None,
        }
    }

    /// Rebuilds the search index, the links table and the published pages' parsed Markdown
    /// from the entries (`hazel-cms reindex`). Returns the number of entries.
    pub async fn reindex(&self) -> Result<usize, Error> {
        Ok(hazel_cms_http::reindex(&self.inner.state).await?)
    }

    /// Writes the published content as Markdown files with YAML front matter under `out`
    /// (`hazel-cms export`): tree collections as nested folders, `entry:` links as relative file
    /// links, and the media that published entries mention under `media/`.
    pub async fn export(&self, out: &std::path::Path) -> Result<hazel_cms_http::ExportReport, Error> {
        Ok(hazel_cms_http::export(&self.inner.state, out).await?)
    }

    /// Reads Markdown files with YAML front matter from `from` (`hazel-cms import`), the other
    /// half of [`Cms::export`]: the export layout, or with `options.collection` a plain folder of
    /// notes. Folders become the page tree, ids are kept, relative links and `[[Page]]` links
    /// become `entry:` links, and media and embedded images are uploaded. Files that fail
    /// validation are skipped and listed in the report.
    pub async fn import(
        &self,
        from: &std::path::Path,
        options: &hazel_cms_http::ImportOptions,
    ) -> Result<hazel_cms_http::ImportReport, Error> {
        Ok(hazel_cms_http::import(&self.inner.state, from, options).await?)
    }

    /// The CMS router with its state applied: public API, admin API, event streams and the
    /// admin UI. Nest it at [`Cms::base_path`].
    pub fn router(&self) -> Router {
        hazel_cms_http::router(self.inner.state.clone())
    }

    /// Runs the CMS's background work until `shutdown` is cancelled. Spawn it once.
    ///
    /// It sends webhook deliveries (retrying failed ones), runs scheduled publishes and unpublishes
    /// (checked every 30 seconds), deletes unused files every hour if
    /// [asked to](CmsBuilder::delete_unused_media_after), prunes expired sessions, abandoned logins, old events, what has
    /// been in the trash for [long enough](CmsBuilder::trash_days), old webhook deliveries and expired preview links and tidies up the search index every 15 minutes, feeds
    /// [`Cms::subscribe`], and on shutdown ends the open event streams (with a hint to reconnect)
    /// so that graceful shutdown does not wait for them.
    pub async fn run(self, shutdown: CancellationToken) -> Result<(), Error> {
        let webhooks = hazel_cms_http::run_webhooks(self.inner.state.clone(), shutdown.clone());
        let schedules = hazel_cms_http::run_schedules(self.inner.state.clone(), shutdown.clone());
        let files = hazel_cms_http::run_media_cleanup(self.inner.state.clone(), shutdown.clone());
        let ((), (), (), result) = tokio::join!(webhooks, schedules, files, self.clone().run_main(shutdown));
        result
    }

    async fn run_main(self, shutdown: CancellationToken) -> Result<(), Error> {
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(15 * 60));
        let mut changes = self.store().changes();
        let mut cursor = self.inner.events_from;
        self.pump(&mut cursor).await;
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => break,
                _ = tick.tick() => {
                    self.prune().await;
                    // Also picks up events that another process wrote.
                    self.pump(&mut cursor).await;
                }
                changed = changes.changed() => match changed {
                    Ok(()) => self.pump(&mut cursor).await,
                    Err(_) => {
                        shutdown.cancelled().await;
                        break;
                    }
                },
            }
        }
        self.inner.state.close_streams();
        hazel_cms_http::keep_live_drafts(&self.inner.state).await;
        tracing::debug!("hazel-cms background tasks stopped");
        Ok(())
    }

    /// Sends the events after `cursor` to [`Cms::subscribe`] receivers.
    async fn pump(&self, cursor: &mut i64) {
        loop {
            match self.store().events_after(*cursor, 500).await {
                Ok(batch) if batch.is_empty() => return,
                Ok(batch) => {
                    for e in batch {
                        *cursor = e.seq;
                        if hazel_cms_core::is_space_key(&e.collection) {
                            continue;
                        }
                        // No receivers is fine.
                        let _ = self.inner.events.send(e);
                    }
                }
                Err(e) => {
                    tracing::warn!(error = %e, "could not read the event log");
                    return;
                }
            }
        }
    }

    /// Content changes as they commit, in order: every op of every collection, drafts included
    /// (filter on `public` for what the public API shows). Fed by [`Cms::run`], so it is
    /// silent until that runs. A receiver that falls more than 1024 events behind gets
    /// `RecvError::Lagged`; it can catch up from `store().events_after(seq, ..)`.
    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<ContentEvent> {
        self.inner.events.subscribe()
    }

    /// Whose notifications changed: the id of a person ([`Principal::id`]) for whom there is a new comment, or who has
    /// read something. Show them [`Cms::notifications`] again. A receiver that falls behind gets `RecvError::Lagged`.
    pub fn subscribe_notifications(&self) -> tokio::sync::broadcast::Receiver<String> {
        self.inner.state.notified_people()
    }

    /// What `principal` hears about comments, as `GET /admin/api/notifications` gives it: one item for each thread, and
    /// only where they may read now.
    pub async fn notifications(
        &self,
        principal: Principal,
        query: &NotificationsQuery,
    ) -> Result<NotificationList, ApiError> {
        hazel_cms_http::notifications_of(&self.inner.state, principal, query).await
    }

    /// Marks what the person `user` has read.
    pub async fn read_notifications(&self, user: &str, what: &ReadUpTo) -> Result<(), Error> {
        Ok(hazel_cms_http::read_notifications(&self.inner.state, user, what).await?)
    }

    /// That people heard about comments, the oldest first, after the one with this `seq`: to send each of them on once,
    /// such as to phones, also after a restart. Keep the `seq` of the last one. Whether someone may still read it, and
    /// what it says, is in [`Cms::notifications`].
    pub async fn notifications_after(&self, seq: i64, limit: u32) -> Result<Vec<NewNotification>, Error> {
        Ok(self.store().notifications_after(seq, limit).await?)
    }

    async fn prune(&self) {
        hazel_cms_http::forget_idle_uploads(&self.inner.state);
        let store = self.store();
        let idle = self.inner.auth.session_idle_minutes as i64 * 60;
        let now = hazel_cms_core::time::now();
        if let Err(e) = store.prune_sessions(&now, &hazel_cms_core::time::from_now(-idle)).await {
            tracing::warn!(error = %e, "could not prune sessions");
        }
        if let Err(e) = store.prune_login_states(&hazel_cms_core::time::from_now(-600)).await {
            tracing::warn!(error = %e, "could not prune login states");
        }
        let days = self.inner.event_retention_days;
        if days > 0 {
            let before = hazel_cms_core::time::from_now(-(i64::from(days) * 86_400));
            if let Err(e) = store.prune_events(&before).await {
                tracing::warn!(error = %e, "could not prune the event log");
            }
        }
        if let Err(e) = hazel_cms_http::prune_trash(&self.inner.state).await {
            tracing::warn!(error = %e, "could not empty the trash of what is due");
        }
        let before = hazel_cms_core::time::from_now(-(WEBHOOK_LOG_DAYS * 86_400));
        if let Err(e) = store.prune_webhook_deliveries(&before).await {
            tracing::warn!(error = %e, "could not prune the webhook delivery log");
        }
        let before = hazel_cms_core::time::from_now(-(READ_NOTIFICATION_DAYS * 86_400));
        if let Err(e) = store.prune_notifications(&before).await {
            tracing::warn!(error = %e, "could not prune read notifications");
        }
        if let Err(e) = store.prune_previews(&now).await {
            tracing::warn!(error = %e, "could not prune preview links");
        }
        if let Err(e) = store.tidy_search().await {
            tracing::warn!(error = %e, "could not tidy up the search index");
        }
    }

    /// Publishes and unpublishes the entries whose scheduled time has come; returns how many.
    /// [`Cms::run`] calls it every 30 seconds; a host that does not run the background tasks
    /// can call it itself.
    pub async fn publish_due(&self) -> usize {
        hazel_cms_http::publish_due(&self.inner.state).await
    }

    /// Deletes the files that nothing has used for as long as [`CmsBuilder::delete_unused_media_after`] says; returns how
    /// many. A file is first noted as unused, and deleted by a later call. [`Cms::run`] calls it every hour; a host that
    /// does not run the background tasks can call it itself.
    pub async fn delete_unused_media(&self) -> usize {
        hazel_cms_http::delete_unused_media(&self.inner.state).await
    }

    /// Creates an API key, e.g. for a first machine client before anyone has signed in.
    /// Returns the key's id and the full key, which is shown only here.
    pub async fn create_api_key(&self, name: &str, scopes: Vec<String>) -> Result<(String, String), Error> {
        let (key, secret) =
            hazel_cms_http::issue_api_key(self.store().as_ref(), &self.models(), name, scopes, None, "cli")
                .await
                .map_err(|e| Error::Config(e.body["errors"].to_string()))?;
        Ok((key.id, secret))
    }

    /// Creates an API key that acts for one person, such as for their AI agent: it may do what its scopes and
    /// that person's role both allow, and reaches their personal space and the shared ones they are in, with
    /// their role there. `user` is their email address or user id; they have signed in before. A person whose
    /// roles come from the host ([`Principal::roles`](crate::Principal)) has no user here that a key could act for.
    pub async fn create_personal_api_key(
        &self,
        user: &str,
        name: &str,
        scopes: Vec<String>,
    ) -> Result<(String, String), Error> {
        let mut found = self.store().list_users().await?;
        found.retain(|u| u.id == user || u.email.as_deref().is_some_and(|e| e.eq_ignore_ascii_case(user)));
        let user = match found.as_slice() {
            [u] => u.id.clone(),
            [] => {
                return Err(Error::Config(format!(
                    "nobody with the address or id `{user}` has signed in"
                )));
            }
            _ => {
                let ids: Vec<&str> = found.iter().map(|u| u.id.as_str()).collect();
                return Err(Error::Config(format!(
                    "several users have the address `{user}`; name one by id: {}",
                    ids.join(", ")
                )));
            }
        };
        let (key, secret) =
            hazel_cms_http::issue_api_key(self.store().as_ref(), &self.models(), name, scopes, Some(user), "cli")
                .await
                .map_err(|e| Error::Config(e.body["errors"].to_string()))?;
        Ok((key.id, secret))
    }

    /// The normalized base path, e.g. `/cms`, or empty for the root.
    pub fn base_path(&self) -> &str {
        self.inner.state.base_path()
    }

    /// The models as they are now: those from files or code, and the content types created
    /// through the admin API.
    pub fn models(&self) -> hazel_cms_http::CurrentModels {
        self.inner.state.models()
    }

    /// Ends that everyone can read an entry of a space, in all its languages. For the people in the space
    /// nothing changes. For a host that takes a page down, say after a complaint. The audit log names
    /// `by`. Returns whether it was public.
    pub async fn stop_sharing(&self, id: &str, by: &str) -> Result<bool, Error> {
        Ok(hazel_cms_http::stop_sharing(&self.inner.state, id, by).await?)
    }

    /// Deletes the personal space of one person: their entries in personal collections and in
    /// collections kept in spaces, and their personal media. They stay in shared spaces. A
    /// person's id is the CMS user id, or for a host's own [`Identity`](crate::Identity) the
    /// principal's id.
    pub async fn delete_personal(&self, user: &str) -> Result<SpaceData, Error> {
        Ok(spaces::delete_personal(&self.inner.state, user).await?)
    }

    /// Deletes what the CMS has of a person whose account is gone: their row in its role table,
    /// their personal space, the shared spaces nobody else is in, and their place in the others.
    /// What they wrote elsewhere stays. For hosts whose people the CMS has no list of; otherwise
    /// `DELETE /admin/api/users/{id}?force=true` does the same.
    ///
    /// Refused with [`StoreError::LastOwner`](hazel_cms_store::StoreError) while others are in a
    /// space that only this person owns.
    pub async fn delete_user(&self, user: &str) -> Result<SpaceData, Error> {
        Ok(spaces::delete_user(&self.inner.state, user).await?)
    }

    /// The shared spaces a person is in, with their role in each.
    pub async fn spaces_of(&self, user: &str) -> Result<Vec<(Space, SpaceRole)>, SpaceError> {
        Ok(self.store().list_spaces(user).await?)
    }

    /// Creates a shared space that `owner` owns. `owner_name` is what its members see until the
    /// owner opens it.
    pub async fn create_space(&self, name: &str, owner: &str, owner_name: Option<&str>) -> Result<Space, SpaceError> {
        spaces::create(&self.inner.state, name, owner, owner_name).await
    }

    /// Gives a shared space another name.
    pub async fn rename_space(&self, space: &str, name: &str) -> Result<Space, SpaceError> {
        spaces::rename(&self.inner.state, space, name).await
    }

    /// Deletes a shared space with everything in it, for good. The audit log names `by`, here and
    /// below.
    pub async fn delete_space(&self, space: &str, by: &str) -> Result<SpaceData, SpaceError> {
        spaces::delete(&self.inner.state, space, by).await
    }

    /// Who is in a shared space.
    pub async fn space_members(&self, space: &str) -> Result<Vec<SpaceMember>, SpaceError> {
        Ok(self.store().space_members(space).await?)
    }

    /// Adds a person to a shared space by their id.
    pub async fn add_space_member(
        &self,
        space: &str,
        user: &str,
        name: Option<&str>,
        role: SpaceRole,
        by: &str,
    ) -> Result<SpaceMember, SpaceError> {
        spaces::add_member(&self.inner.state, space, user, name, role, by).await
    }

    /// Changes what a member may do. The last owner stays one.
    pub async fn set_space_role(
        &self,
        space: &str,
        user: &str,
        role: SpaceRole,
        by: &str,
    ) -> Result<SpaceMember, SpaceError> {
        spaces::set_role(&self.inner.state, space, user, role, by).await
    }

    /// Takes a person out of a shared space. Their pages stay. The last owner cannot leave.
    pub async fn remove_space_member(&self, space: &str, user: &str, by: &str) -> Result<(), SpaceError> {
        spaces::remove_member(&self.inner.state, space, user, by).await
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
