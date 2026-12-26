//! Localization: which language variant a request reads or writes, the `locales` that responses
//! list, and the content languages themselves (`PUT /admin/api/locales`).
//!
//! `[cms] locales` names languages that are always there. More can be added while the CMS runs;
//! they are kept in the database, after those of the config.

use axum::Json;
use axum::body::Bytes;
use axum::extract::{FromRequestParts, State};
use hazel_cms_core::Model;
use hazel_cms_store::StoreError;
use http::request::Parts;
use http::{HeaderMap, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;

use crate::auth::{Access, Action};
use crate::body::json_body;
use crate::error::ApiError;
use crate::state::{AppState, valid_locale};

/// The content languages, the default first.
#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Locales {
    #[schema(example = json!(["en", "de"]))]
    pub locales: Vec<String>,
}

/// Set the content languages.
///
/// The whole list, the default first. It starts with those of the config (`[cms] locales`), if
/// any, which are changed there. The first language stays while a content type has a version per
/// language, and one that entries have versions in cannot be left out. In effect at once, also
/// after a restart. `GET /admin/api/models` lists the languages there are.
#[utoipa::path(
    put,
    path = "/admin/api/locales",
    operation_id = "putLocales",
    tags = ["Models"],
    request_body = Locales,
    responses(
        (status = 200, description = "The languages from now on", body = Locales),
        (status = 400, description = "Malformed JSON", body = crate::error::ErrorBody),
        (status = 401, description = "Not signed in", body = crate::error::UnauthenticatedBody),
        (status = 403, description = "Admins and keys with `manage:models` only", body = crate::error::ErrorBody),
        (status = 409, description = "A language is set in the config, or in use", body = crate::error::ErrorBody),
        (status = 415, description = "Not JSON", body = crate::error::ErrorBody),
        (status = 422, description = "Not a list of language tags", body = crate::error::ValidationErrorBody),
    )
)]
pub async fn put_locales(
    State(state): State<AppState>,
    access: Access,
    headers: HeaderMap,
    bytes: Bytes,
) -> Result<Json<Locales>, ApiError> {
    access.require(Action::ManageModels)?;
    let Locales { locales } = serde_json::from_value(json_body(&headers, &bytes)?)
        .map_err(|e| ApiError::field("", format!("invalid body: {e}")))?;
    for (i, l) in locales.iter().enumerate() {
        let at = format!("/locales/{i}");
        if !valid_locale(l) {
            return Err(ApiError::field(
                at,
                format!("`{l}` is not a language tag such as `en` or `de-CH`"),
            ));
        }
        if locales[..i].contains(l) {
            return Err(ApiError::field(at, format!("`{l}` is in the list twice")));
        }
    }
    let refused = |code: &str, message: String| ApiError {
        status: StatusCode::CONFLICT,
        body: json!({ "code": code, "message": message }),
    };
    let fixed = state.config_locales();
    if !locales.starts_with(fixed) {
        return Err(refused(
            "defined_in_config",
            format!(
                "the list has to start with the languages of the config: {}",
                fixed.join(", ")
            ),
        ));
    }

    let guard = state.lock_model_changes().await;
    let before = state.locales();
    if *before == *locales {
        return Ok(Json(Locales { locales }));
    }
    let localized: Vec<String> = crate::wiki::stored_models(&state)
        .await?
        .iter()
        .filter(|m| m.localized)
        .map(|m| m.key().to_owned())
        .collect();
    if before.first() != locales.first()
        && let Some(m) = state.models().iter().find(|m| m.localized)
    {
        return Err(refused(
            "in_use",
            format!(
                "`{}` stays the first language: `{}` has a version per language",
                state.default_locale(),
                m.name
            ),
        ));
    }
    for gone in before.iter().filter(|l| !locales.contains(l)) {
        let n = state.store().count_locale(&localized, gone).await?;
        if n > 0 {
            return Err(refused(
                "in_use",
                format!(
                    "{n} {} a version in `{gone}`",
                    if n == 1 { "entry has" } else { "entries have" }
                ),
            ));
        }
    }
    let prepared = state.prepare_locales(locales.clone()).map_err(ApiError::internal)?;
    // On a task of its own: a caller that hangs up must not leave the languages saved, but not served.
    let task = tokio::spawn({
        let (state, added) = (state.clone(), locales[fixed.len()..].to_vec());
        let default = locales.first().cloned().unwrap_or_default();
        async move {
            let _guard = guard;
            state.store().set_locales(&added, &default).await?;
            state.install_models(prepared);
            Ok::<_, StoreError>(())
        }
    });
    task.await.map_err(|e| ApiError::internal(e.to_string()))??;
    let detail = json!({ "from": &*before, "to": locales });
    state
        .audit(&access.id, "locales.update", None, None, Some(detail))
        .await;
    tracing::info!(locales = %locales.join(", "), "content languages saved");
    Ok(Json(Locales { locales }))
}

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
            out.push(state.default_locale());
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
