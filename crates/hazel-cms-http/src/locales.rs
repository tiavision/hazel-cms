//! Localization: which language variant a request reads or writes, and the `locales` that
//! responses list.

use axum::extract::FromRequestParts;
use hazel_cms_core::Model;
use http::request::Parts;
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::state::AppState;

/// `?locale=` and `?fallback=` of a request. Other query parameters are left to the handler.
#[derive(Debug, Clone, Default)]
pub struct LocaleParams {
    pub locale: Option<String>,
    /// Serve the default language where the requested one is missing.
    pub fallback: bool,
}

impl<S: Send + Sync> FromRequestParts<S> for LocaleParams {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        let pairs: Vec<(String, String)> = serde_urlencoded::from_str(parts.uri.query().unwrap_or(""))
            .map_err(|_| ApiError::bad_request("malformed query string"))?;
        let mut out = LocaleParams::default();
        for (k, v) in pairs {
            match k.as_str() {
                "locale" if !v.is_empty() => out.locale = Some(v),
                "fallback" => {
                    out.fallback = match v.as_str() {
                        "true" => true,
                        "false" => false,
                        _ => return Err(ApiError::bad_request("`fallback` is `true` or `false`")),
                    }
                }
                _ => {}
            }
        }
        Ok(out)
    }
}

impl LocaleParams {
    /// The variant to use for model `m`: `""` when it is not localized.
    pub fn resolve(&self, state: &AppState, m: &Model) -> Result<String, ApiError> {
        state.locale_for(m, self.locale.as_deref())
    }

    /// The languages to try, in order: the requested one, then with `fallback` the default.
    pub fn chain(&self, state: &AppState, m: &Model) -> Result<Vec<String>, ApiError> {
        let locale = self.resolve(state, m)?;
        let mut out = vec![locale.clone()];
        if self.fallback && !locale.is_empty() && state.default_locale() != locale {
            out.push(state.default_locale().to_owned());
        }
        Ok(out)
    }
}

/// Adds `locales` to entries of a localized model: in the admin each variant with its status,
/// in the public API the languages that are published.
pub async fn add_locales(state: &AppState, m: &Model, items: &mut [Value], public: bool) -> Result<(), ApiError> {
    if !m.localized || items.is_empty() {
        return Ok(());
    }
    let mut ids: Vec<String> = items
        .iter()
        .filter_map(|v| v["id"].as_str().map(str::to_owned))
        .collect();
    ids.sort();
    ids.dedup();
    let variants = state.store().variant_status(m.key(), &ids).await?;
    for item in items.iter_mut() {
        let Some(id) = item["id"].as_str().map(str::to_owned) else {
            continue;
        };
        let mine = variants.iter().filter(|v| v.entry_id == id);
        item["locales"] = if public {
            json!(
                mine.filter(|v| v.status == "published")
                    .map(|v| v.locale.clone())
                    .collect::<Vec<_>>()
            )
        } else {
            json!(mine.collect::<Vec<_>>())
        };
    }
    Ok(())
}
