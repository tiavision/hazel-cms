use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use hazel_cms_core::{Model, Models, SchemaValidator};
use hazel_cms_store::Store;

use crate::auth::{AuthConfig, SpaceModels};
use crate::identity::Identity;
use crate::openapi;

/// Settings the router needs beyond the store and models.
#[derive(Debug, Clone, Default)]
pub struct StateConfig {
    /// Where archives are kept while they are exported or imported (default: the system's temporary directory).
    pub temp_dir: Option<std::path::PathBuf>,
    /// Where the router is nested, e.g. `/cms`, or empty for the root.
    pub base_path: String,
    /// The public origin, e.g. `https://cms.example.com`. Required for the OIDC login, whose
    /// redirect URI is `<public_url><base_path>/auth/callback`.
    pub public_url: Option<String>,
    pub auth: AuthConfig,
    /// Serve the admin UI under `/admin/` (with the `admin-ui` feature).
    pub admin_ui: bool,
    /// Revisions kept per entry, besides those that were published. `None` keeps all.
    pub keep_revisions: Option<u32>,
    /// Upload limits.
    pub media: crate::media::MediaSettings,
    /// Encrypts webhook signing secrets in the database. Without it, webhooks cannot be created.
    pub secret_key: Option<crate::webhooks::SecretKey>,
    /// How the search index is built and queried.
    pub search_mode: hazel_cms_core::search::SearchMode,
    /// Webhook events closer together than this go out as one delivery.
    pub webhook_debounce: std::time::Duration,
    /// Serve the MCP endpoint at `/mcp`.
    pub mcp: bool,
    /// The MCP endpoint also has tools that write drafts.
    pub mcp_write_drafts: bool,
    /// People who edit an entry at the same time see each other type (over a WebSocket).
    pub live_editing: bool,
    /// Days that deleted entries stay in the trash; 0 keeps them until someone deletes them for good.
    pub trash_days: u32,
    /// The content languages that are always there, the default first (e.g. `["en", "de"]`).
    /// More can be added while the CMS runs. Models with `localized: true` keep one variant per
    /// language; they need at least one.
    pub locales: Vec<String>,
    /// The least role that may create shared spaces. `None`: everyone with a role.
    pub space_creators: Option<hazel_cms_core::Role>,
    /// What `today` means in list filters (`upcoming`, `past`, `filter[f][after]=today`).
    /// `None`: UTC.
    pub time_zone: Option<jiff::tz::TimeZone>,
}

/// Whether `s` looks like a language tag: `de`, `en-GB`, `zh-Hant`, `pt-br`.
pub fn valid_locale(s: &str) -> bool {
    let mut parts = s.split('-');
    let first = parts.next().unwrap_or("");
    (2..=3).contains(&first.len())
        && first.chars().all(|c| c.is_ascii_lowercase())
        && parts.all(|p| (2..=8).contains(&p.len()) && p.chars().all(|c| c.is_ascii_alphanumeric()))
}

/// Request validators derived from one model, compiled once.
#[derive(Clone)]
pub(crate) struct ModelApi {
    pub model: Arc<Model>,
    pub create: Arc<SchemaValidator>,
    pub patch: Arc<SchemaValidator>,
    pub put: Arc<SchemaValidator>,
}

pub(crate) struct Spec {
    pub json: bytes::Bytes,
    pub etag: String,
}

/// Authentication settings resolved at startup.
pub(crate) struct AuthRuntime {
    pub config: AuthConfig,
    #[cfg_attr(not(feature = "oidc"), allow(dead_code))]
    pub secure_cookies: bool,
    #[cfg(feature = "oidc")]
    pub providers: Vec<crate::auth::oidc::Provider>,
}

struct Inner {
    store: Arc<dyn Store>,
    blobs: Option<Arc<dyn hazel_cms_store::BlobStore>>,
    /// The models and what is derived from them. Replaced as a whole when a content type is
    /// created or changed through the admin API.
    catalog: RwLock<Arc<Catalog>>,
    /// Read-locked while content is written, write-locked while a model change is checked and
    /// applied: so no entry is saved against a model that is being replaced.
    content: Arc<tokio::sync::RwLock<()>>,
    /// Read-locked while an upload's bytes and its record are stored, write-locked while the bytes of a deleted file go: the
    /// same bytes may be uploaded again at that moment.
    files: tokio::sync::RwLock<()>,
    identity: Option<Arc<dyn Identity>>,
    config: StateConfig,
    auth: AuthRuntime,
    closing: tokio_util::sync::CancellationToken,
    webhook_wake: crate::webhooks::Wake,
    live: crate::live::Live,
    uploads: crate::uploads::Uploads,
    mcp_uploads: crate::mcp::upload::Tickets,
    recent_events: Arc<crate::events::Recent>,
    comments: tokio::sync::broadcast::Sender<crate::comments::CommentChange>,
    agent_comments: crate::comments::AgentComments,
    /// Whose notifications changed.
    notified: tokio::sync::broadcast::Sender<String>,
}

/// The models a CMS serves at one moment, with their request validators and both specs.
pub(crate) struct Catalog {
    models: Models,
    /// The content languages, the default first: the config's, then those added since.
    locales: Arc<[String]>,
    apis: HashMap<String, ModelApi>,
    /// The names of the models kept in spaces.
    in_spaces: Arc<SpaceModels>,
    public_spec: Arc<Spec>,
    admin_spec: Arc<Spec>,
    /// Models stored in the database (created through the admin API), with their definitions;
    /// the others come from files or code and cannot be changed while the CMS runs.
    stored: HashMap<String, serde_json::Value>,
}

impl Catalog {
    fn new(
        models: Models,
        stored: HashMap<String, serde_json::Value>,
        locales: Arc<[String]>,
        config: &StateConfig,
    ) -> Result<Catalog, String> {
        if let Some(m) = models.iter().find(|m| m.localized)
            && locales.is_empty()
        {
            return Err(format!(
                "model `{}` is localized, but there are no languages (`[cms] locales = [\"en\", \"de\"]`, or `PUT /admin/api/locales`)",
                m.name
            ));
        }
        let mut apis = HashMap::new();
        for m in models.iter() {
            let compile = |schema: serde_json::Value| {
                SchemaValidator::new(&schema)
                    .map(Arc::new)
                    .map_err(|e| format!("model `{}`: {e}", m.name))
            };
            apis.insert(
                m.name.clone(),
                ModelApi {
                    model: m.clone(),
                    create: compile(openapi::create_body_schema(m, openapi::inline_data(m)))?,
                    patch: compile(openapi::patch_body_schema(m, openapi::patch_data(m)))?,
                    put: compile(openapi::put_body_schema(openapi::inline_data(m)))?,
                },
            );
        }
        let server = server_url(config);
        // The spec names the languages, which can change without a model.
        let languages: String = locales.iter().map(|l| format!("-{l}")).collect();
        let spec = |v: serde_json::Value, which: &str| {
            Arc::new(Spec {
                json: serde_json::to_vec_pretty(&v).expect("spec serializes").into(),
                etag: format!("\"{}{}-{which}\"", models.revision(), languages),
            })
        };
        let public_spec = spec(openapi::public_spec(&models, &server, &config.auth, &locales), "public");
        let admin_spec = spec(openapi::admin_spec(&models, &server, &config.auth, &locales), "admin");
        Ok(Catalog {
            in_spaces: Arc::new(SpaceModels::of(&models)),
            models,
            locales,
            apis,
            public_spec,
            admin_spec,
            stored,
        })
    }
}

/// A set of models compiled by [`AppState::prepare_models`], ready to serve.
pub(crate) struct PreparedModels(Arc<Catalog>);

/// The models as they were when [`AppState::models`] was called. A content type created or
/// changed afterwards shows up on the next call.
#[derive(Clone)]
pub struct CurrentModels(Arc<Catalog>);

impl std::ops::Deref for CurrentModels {
    type Target = Models;
    fn deref(&self) -> &Models {
        &self.0.models
    }
}

impl CurrentModels {
    /// Whether a model is stored in the database, so it can be changed through the admin API.
    pub fn is_stored(&self, name: &str) -> bool {
        self.0.stored.contains_key(name)
    }

    /// The definition of a model stored in the database, as it was saved.
    pub fn definition(&self, name: &str) -> Option<&serde_json::Value> {
        self.0.stored.get(name)
    }

    /// Every stored model's definition, by name.
    pub fn definitions(&self) -> &HashMap<String, serde_json::Value> {
        &self.0.stored
    }
}

/// Shared state of the CMS router. Cheap to clone.
#[derive(Clone)]
pub struct AppState(Arc<Inner>);

impl AppState {
    /// `stored` holds the definitions of the models that come from the database (created through
    /// the admin API), `added` the content languages kept there (see [`Store::locales`]).
    pub fn new(
        store: Arc<dyn Store>,
        blobs: Option<Arc<dyn hazel_cms_store::BlobStore>>,
        models: Models,
        stored: HashMap<String, serde_json::Value>,
        added: Vec<String>,
        identity: Option<Arc<dyn Identity>>,
        config: StateConfig,
    ) -> Result<Self, String> {
        for l in &config.locales {
            if !valid_locale(l) {
                return Err(format!("locales: `{l}` is not a language tag such as `en` or `de-CH`"));
            }
        }
        let mut locales = config.locales.clone();
        for l in added {
            if !locales.contains(&l) {
                locales.push(l);
            }
        }
        let catalog = Catalog::new(models, stored, locales.into(), &config)?;
        let auth = auth_runtime(&config)?;
        if auth.config.local_sign_in && identity.is_some() {
            return Err("auth: `local_sign_in` does nothing in an app that signs people in itself; remove it".into());
        }
        Ok(Self(Arc::new(Inner {
            store,
            blobs,
            catalog: RwLock::new(Arc::new(catalog)),
            content: Default::default(),
            files: Default::default(),
            identity,
            config,
            auth,
            closing: tokio_util::sync::CancellationToken::new(),
            webhook_wake: Default::default(),
            live: Default::default(),
            uploads: Default::default(),
            mcp_uploads: Default::default(),
            recent_events: Default::default(),
            comments: tokio::sync::broadcast::channel(256).0,
            agent_comments: Default::default(),
            notified: tokio::sync::broadcast::channel(1024).0,
        })))
    }

    fn catalog(&self) -> Arc<Catalog> {
        self.0.catalog.read().expect("catalog lock").clone()
    }

    /// Compiles a new set of models (validators and specs) without serving it yet.
    pub(crate) fn prepare_models(
        &self,
        models: Models,
        stored: HashMap<String, serde_json::Value>,
    ) -> Result<PreparedModels, String> {
        Catalog::new(models, stored, self.locales(), &self.0.config).map(|c| PreparedModels(Arc::new(c)))
    }

    /// The same models with these content languages.
    pub(crate) fn prepare_locales(&self, locales: Vec<String>) -> Result<PreparedModels, String> {
        let now = self.catalog();
        Catalog::new(now.models.clone(), now.stored.clone(), locales.into(), &self.0.config)
            .map(|c| PreparedModels(Arc::new(c)))
    }

    /// Serves prepared models from now on (after a content type was created, changed or
    /// deleted). Requests that already started finish with the models they began with.
    pub(crate) fn install_models(&self, prepared: PreparedModels) {
        *self.0.catalog.write().expect("catalog lock") = prepared.0;
        self.access_changed();
    }

    /// Held while a model change is checked and applied: waits for content being written, and
    /// keeps new writes waiting.
    pub(crate) async fn lock_model_changes(&self) -> tokio::sync::OwnedRwLockWriteGuard<()> {
        self.0.content.clone().write_owned().await
    }

    /// Held while content is written. Not reentrant: taking it twice in one task can deadlock
    /// with a waiting model change, so only the router's middleware, scheduled publishing and
    /// import take it.
    pub(crate) async fn lock_content(&self) -> tokio::sync::OwnedRwLockReadGuard<()> {
        self.0.content.clone().read_owned().await
    }

    pub fn store(&self) -> &Arc<dyn Store> {
        &self.0.store
    }

    /// Where media bytes are stored; `None` when the CMS has no media storage.
    pub fn blobs(&self) -> Option<&Arc<dyn hazel_cms_store::BlobStore>> {
        self.0.blobs.as_ref()
    }

    pub(crate) fn mcp_uploads(&self) -> &crate::mcp::upload::Tickets {
        &self.0.mcp_uploads
    }

    pub(crate) fn uploads(&self) -> &crate::uploads::Uploads {
        &self.0.uploads
    }

    pub(crate) async fn storing_files(&self) -> tokio::sync::RwLockReadGuard<'_, ()> {
        self.0.files.read().await
    }

    pub(crate) async fn deleting_file(&self) -> tokio::sync::RwLockWriteGuard<'_, ()> {
        self.0.files.write().await
    }

    pub fn media_settings(&self) -> &crate::media::MediaSettings {
        &self.0.config.media
    }

    /// The models as they are now.
    pub fn models(&self) -> CurrentModels {
        CurrentModels(self.catalog())
    }

    pub fn base_path(&self) -> &str {
        &self.0.config.base_path
    }

    /// Ends every open event stream, each with a hint to reconnect soon. Call it when the server
    /// shuts down, or graceful shutdown waits for streams that never end. `hazel_cms::Cms::run`
    /// does it for you.
    pub fn close_streams(&self) {
        self.0.closing.cancel();
    }

    pub(crate) fn recent_events(&self) -> &Arc<crate::events::Recent> {
        &self.0.recent_events
    }

    /// Tells the admin's event streams.
    pub(crate) fn comment_changed(&self, change: crate::comments::CommentChange) {
        // An error says that nobody listens.
        let _ = self.0.comments.send(change);
    }

    pub(crate) fn comment_changes(&self) -> tokio::sync::broadcast::Receiver<crate::comments::CommentChange> {
        self.0.comments.subscribe()
    }

    pub(crate) fn agent_comments(&self) -> &crate::comments::AgentComments {
        &self.0.agent_comments
    }

    /// Tells these people's pages, and a host app, that there is something new or something was read.
    pub(crate) fn notified(&self, users: impl IntoIterator<Item = String>) {
        for user in users {
            let _ = self.0.notified.send(user);
        }
    }

    /// The ids of people whose notifications changed.
    pub fn notified_people(&self) -> tokio::sync::broadcast::Receiver<String> {
        self.0.notified.subscribe()
    }

    pub(crate) fn live(&self) -> &crate::live::Live {
        &self.0.live
    }

    pub(crate) fn trash_days(&self) -> u32 {
        self.0.config.trash_days
    }

    /// When something that was deleted at `at` leaves the trash by itself.
    pub(crate) fn purge_at(&self, at: &str) -> Option<String> {
        match self.trash_days() {
            0 => None,
            days => hazel_cms_core::time::after(at, i64::from(days) * 86_400),
        }
    }

    pub(crate) fn live_editing(&self) -> bool {
        self.0.config.live_editing
    }

    /// Someone's rights may have changed: everyone who is editing live is looked at again.
    pub(crate) fn access_changed(&self) {
        self.0.live.access_changed();
    }

    pub(crate) fn secret_key(&self) -> Option<&crate::webhooks::SecretKey> {
        self.0.config.secret_key.as_ref()
    }

    /// Makes the webhook worker look for due deliveries now.
    pub(crate) fn wake_webhooks(&self) {
        self.0.webhook_wake.notify_one();
    }

    pub(crate) fn webhook_wake(&self) -> crate::webhooks::Wake {
        self.0.webhook_wake.clone()
    }

    /// Where files that are needed for one request are kept; `None`: the system's directory for them.
    pub(crate) fn temp_dir(&self) -> Option<&std::path::Path> {
        self.0.config.temp_dir.as_deref()
    }

    pub(crate) fn closing(&self) -> &tokio_util::sync::CancellationToken {
        &self.0.closing
    }

    /// Whether the built-in admin UI is served (see [`StateConfig::admin_ui`]).
    pub fn admin_ui(&self) -> bool {
        self.0.config.admin_ui
    }

    /// What a save by `access` records in the entry's history.
    /// What a save records with its revision: the author's name, the edit summary, and how
    /// many revisions the model keeps (`x-cms-revisions`, else the configured default).
    pub(crate) fn revision_meta(
        &self,
        m: &hazel_cms_core::Model,
        access: &crate::auth::Access,
        message: Option<String>,
    ) -> hazel_cms_store::RevisionMeta {
        hazel_cms_store::RevisionMeta {
            by_name: access.name.clone(),
            also_by: Vec::new(),
            message,
            keep: m.revisions_kept().unwrap_or(self.0.config.keep_revisions),
        }
    }

    /// Revisions kept per entry when the model does not say (`None`: all).
    pub(crate) fn keep_revisions(&self) -> Option<u32> {
        self.0.config.keep_revisions
    }

    pub fn search_mode(&self) -> hazel_cms_core::search::SearchMode {
        self.0.config.search_mode
    }

    /// The content languages, the default first.
    pub fn locales(&self) -> Arc<[String]> {
        self.catalog().locales.clone()
    }

    /// Those of the config, which stay as they are.
    pub(crate) fn config_locales(&self) -> &[String] {
        &self.0.config.locales
    }

    /// The time zone list filters work out `today` in.
    pub fn time_zone(&self) -> &jiff::tz::TimeZone {
        static UTC: jiff::tz::TimeZone = jiff::tz::TimeZone::UTC;
        self.0.config.time_zone.as_ref().unwrap_or(&UTC)
    }

    /// The default language (`""` when there is none).
    pub fn default_locale(&self) -> String {
        self.locales().first().cloned().unwrap_or_default()
    }

    /// The variant a request asks for: `""` for a model that is not localized, else the
    /// requested language (422 at `at` if it is not configured), else the default.
    pub(crate) fn locale_for(
        &self,
        m: &hazel_cms_core::Model,
        requested: Option<&str>,
    ) -> Result<String, crate::error::ApiError> {
        if !m.localized {
            return Ok(String::new());
        }
        match requested.filter(|l| !l.is_empty()) {
            None => Ok(self.default_locale()),
            Some(l) if self.locales().iter().any(|c| c == l) => Ok(l.to_owned()),
            Some(l) => Err(crate::error::ApiError::bad_request(format!(
                "`locale`: `{l}` is not one of the languages: {}",
                self.locales().join(", ")
            ))),
        }
    }

    /// The languages to try for a link or relation from a variant in `locale`: that language,
    /// then the default.
    pub(crate) fn locale_chain(&self, locale: &str) -> Vec<String> {
        let mut out = Vec::new();
        if !locale.is_empty() {
            out.push(locale.to_owned());
        }
        let d = self.default_locale();
        if !d.is_empty() && d != locale {
            out.push(d);
        }
        out
    }

    pub fn mcp_enabled(&self) -> bool {
        self.0.config.mcp
    }

    /// Whether AI agents may write drafts over MCP (as far as their role or key allows).
    pub fn mcp_write_drafts(&self) -> bool {
        self.0.config.mcp_write_drafts
    }

    pub fn webhook_debounce(&self) -> std::time::Duration {
        self.0.config.webhook_debounce
    }

    #[cfg_attr(not(feature = "oidc"), allow(dead_code))]
    pub(crate) fn public_url(&self) -> Option<&str> {
        self.0.config.public_url.as_deref()
    }

    pub(crate) fn identity(&self) -> Option<&Arc<dyn Identity>> {
        self.0.identity.as_ref()
    }

    pub(crate) fn auth(&self) -> &AuthRuntime {
        &self.0.auth
    }

    /// Where an unauthenticated admin client should send its user.
    pub(crate) fn login_url(&self) -> Option<String> {
        if let Some(identity) = self.identity() {
            return identity.login_url();
        }
        let auth = &self.0.config.auth;
        (auth.local_sign_in || !auth.providers.is_empty()).then(|| self.url("/auth/login"))
    }

    pub(crate) fn api(&self, name: &str) -> Option<ModelApi> {
        self.catalog().apis.get(name).cloned()
    }

    /// The names of the models kept in spaces.
    pub(crate) fn space_models(&self) -> Arc<SpaceModels> {
        self.catalog().in_spaces.clone()
    }

    pub(crate) fn space_creators(&self) -> Option<hazel_cms_core::Role> {
        self.0.config.space_creators
    }

    /// A model as `access` sees it: one kept in spaces bound to the space the request is about,
    /// or else to the caller's personal one. `None` when there are no such entries: for an API
    /// key, which is in no space, and in a shared space, for a personal model.
    pub(crate) fn bind(&self, m: &Arc<Model>, access: &crate::auth::Access) -> Option<Arc<Model>> {
        if !m.is_scoped() {
            return Some(m.clone());
        }
        if !access.is_person() {
            return None;
        }
        match &access.space {
            Some(s) if m.personal && !s.is_home() => None,
            Some(s) => Some(Arc::new(m.in_space(&s.scope, &s.id))),
            None => Some(Arc::new(m.in_home_of(&access.id))),
        }
    }

    /// The models `access` may read, each as [`AppState::bind`] gives it. In a space, only those
    /// it has.
    pub(crate) fn readable_models(&self, access: &crate::auth::Access) -> Vec<Arc<Model>> {
        self.models()
            .iter()
            .filter(|m| access.space.is_none() || m.is_scoped())
            .filter(|m| access.may_read(&m.name))
            .filter_map(|m| self.bind(m, access))
            .collect()
    }

    pub(crate) fn public_spec(&self) -> Arc<Spec> {
        self.catalog().public_spec.clone()
    }

    pub(crate) fn admin_spec(&self) -> Arc<Spec> {
        self.catalog().admin_spec.clone()
    }

    /// The root-relative path of a CMS route.
    pub(crate) fn url(&self, path: &str) -> String {
        format!("{}{}", self.0.config.base_path, path)
    }

    /// Records an admin action, except in collections kept in spaces. Failures are logged, never
    /// returned: the action already happened.
    pub(crate) async fn audit(
        &self,
        actor: &str,
        action: &str,
        collection: Option<&str>,
        target: Option<&str>,
        detail: Option<serde_json::Value>,
    ) {
        // Admins read the audit log; what people do in their spaces is not theirs to see.
        if collection.is_some_and(|c| self.models().get(c).is_some_and(|m| m.is_scoped())) {
            return;
        }
        self.audit_public(actor, action, collection, target, detail).await;
    }

    /// Records what went public or stopped being it, in spaces too: that is no longer only the
    /// matter of the people in them. `detail` must not say more than visitors see.
    pub(crate) async fn audit_public(
        &self,
        actor: &str,
        action: &str,
        collection: Option<&str>,
        target: Option<&str>,
        detail: Option<serde_json::Value>,
    ) {
        let entry = hazel_cms_store::AuditEntry {
            seq: 0,
            at: hazel_cms_core::time::now(),
            actor: actor.to_owned(),
            action: action.to_owned(),
            collection: collection.map(str::to_owned),
            target_id: target.map(str::to_owned),
            detail,
        };
        if let Err(e) = self.0.store.append_audit(entry).await {
            tracing::error!(error = %e, action, "could not write the audit log");
        }
    }
}

fn auth_runtime(config: &StateConfig) -> Result<AuthRuntime, String> {
    let auth = config.auth.clone();
    let secure_cookies = auth
        .secure_cookies
        .unwrap_or_else(|| !config.public_url.as_deref().is_some_and(|u| u.starts_with("http://")));
    let mut ids = std::collections::HashSet::new();
    for p in &auth.providers {
        if !ids.insert(p.id.as_str()) {
            return Err(format!("auth: provider id `{}` is used twice", p.id));
        }
        if p.id.is_empty() || !p.id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            return Err(format!(
                "auth: provider id `{}` may only use letters, digits, `-` and `_`",
                p.id
            ));
        }
    }
    if ids.contains(crate::auth::local::ID) {
        return Err(format!(
            "auth: provider id `{}` is taken, by `local_sign_in`",
            crate::auth::local::ID
        ));
    }
    if auth.local_sign_in
        && !config
            .public_url
            .as_deref()
            .is_some_and(crate::auth::local::is_local_url)
    {
        return Err(format!(
            "auth: `local_sign_in` lets everyone in as an admin, so it is only for hazel on your own computer and needs a \
             `public_url` such as \"http://localhost:8080\" ({}). Online, set up a provider in [[cms.auth.providers]] instead",
            match &config.public_url {
                Some(url) => format!("it is \"{url}\""),
                None => "it is not set".into(),
            }
        ));
    }
    if !auth.providers.is_empty() && config.public_url.is_none() {
        return Err("auth: OIDC login needs `public_url`, to build the redirect URI".into());
    }
    #[cfg(feature = "oidc")]
    let providers = {
        let callback = format!(
            "{}{}/auth/callback",
            config.public_url.as_deref().unwrap_or("").trim_end_matches('/'),
            config.base_path
        );
        auth.providers
            .iter()
            .map(|p| crate::auth::oidc::Provider::new(p.clone(), &callback))
            .collect::<Result<Vec<_>, _>>()?
    };
    #[cfg(not(feature = "oidc"))]
    if auth.local_sign_in || !auth.providers.is_empty() {
        return Err("auth: OIDC providers or `local_sign_in` are configured, but hazel-cms was built without the `oidc` feature".into());
    }
    Ok(AuthRuntime {
        config: auth,
        secure_cookies,
        #[cfg(feature = "oidc")]
        providers,
    })
}

/// The `servers[0].url` of both specs.
pub fn server_url(config: &StateConfig) -> String {
    let origin = config.public_url.as_deref().unwrap_or("").trim_end_matches('/');
    let url = format!("{origin}{}", config.base_path);
    if url.is_empty() { "/".into() } else { url }
}
