use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::FromRequestParts;
use http::request::Parts;
use sintera_core::{Model, Models, SchemaValidator};
use sintera_store::Store;

use crate::error::ApiError;
use crate::identity::{Identity, Principal};
use crate::openapi;

/// Settings the router needs beyond the store and models.
#[derive(Debug, Clone, Default)]
pub struct StateConfig {
    /// Where the router is nested, e.g. `/cms`, or empty for the root.
    pub base_path: String,
    /// The public origin, e.g. `https://cms.example.com`, for absolute URLs in the specs.
    pub public_url: Option<String>,
}

/// Request validators derived from one model, compiled once.
pub(crate) struct ModelApi {
    pub model: Arc<Model>,
    pub create: SchemaValidator,
    pub patch: SchemaValidator,
    pub put: SchemaValidator,
}

pub(crate) struct Spec {
    pub json: bytes::Bytes,
    pub etag: String,
}

struct Inner {
    store: Arc<dyn Store>,
    models: Models,
    apis: HashMap<String, ModelApi>,
    identity: Option<Arc<dyn Identity>>,
    config: StateConfig,
    public_spec: Spec,
    admin_spec: Spec,
}

/// Shared state of the CMS router. Cheap to clone.
#[derive(Clone)]
pub struct AppState(Arc<Inner>);

impl AppState {
    pub fn new(
        store: Arc<dyn Store>,
        models: Models,
        identity: Option<Arc<dyn Identity>>,
        config: StateConfig,
    ) -> Result<Self, String> {
        let mut apis = HashMap::new();
        for m in models.iter() {
            let compile = |schema: serde_json::Value| {
                SchemaValidator::new(&schema).map_err(|e| format!("model `{}`: {e}", m.name))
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
        let server = server_url(&config);
        let spec = |v: serde_json::Value, which: &str| Spec {
            json: serde_json::to_vec_pretty(&v).expect("spec serializes").into(),
            etag: format!("\"{}-{which}\"", models.revision()),
        };
        let public_spec = spec(openapi::public_spec(&models, &server), "public");
        let admin_spec = spec(openapi::admin_spec(&models, &server), "admin");
        Ok(Self(Arc::new(Inner {
            store,
            models,
            apis,
            identity,
            config,
            public_spec,
            admin_spec,
        })))
    }

    pub fn store(&self) -> &Arc<dyn Store> {
        &self.0.store
    }

    pub fn models(&self) -> &Models {
        &self.0.models
    }

    pub fn base_path(&self) -> &str {
        &self.0.config.base_path
    }

    pub(crate) fn api(&self, name: &str) -> Option<&ModelApi> {
        self.0.apis.get(name)
    }

    pub(crate) fn public_spec(&self) -> &Spec {
        &self.0.public_spec
    }

    pub(crate) fn admin_spec(&self) -> &Spec {
        &self.0.admin_spec
    }

    /// The absolute or root-relative path of a CMS route.
    pub(crate) fn url(&self, path: &str) -> String {
        format!("{}{}", self.0.config.base_path, path)
    }
}

/// The `servers[0].url` of both specs.
pub fn server_url(config: &StateConfig) -> String {
    let origin = config.public_url.as_deref().unwrap_or("").trim_end_matches('/');
    let url = format!("{origin}{}", config.base_path);
    if url.is_empty() { "/".into() } else { url }
}

/// The caller of an admin endpoint.
///
/// With an [`Identity`] configured, a request without a principal is refused with 401. Without
/// one (the standalone binary until OIDC lands in M2), callers act as `anonymous`.
pub(crate) struct Actor(pub Principal);

impl FromRequestParts<AppState> for Actor {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        match &state.0.identity {
            None => Ok(Actor(Principal::new("anonymous"))),
            Some(identity) => match identity.principal(parts).await {
                Some(p) => Ok(Actor(p)),
                None => Err(ApiError::unauthenticated(identity.login_url())),
            },
        }
    }
}
