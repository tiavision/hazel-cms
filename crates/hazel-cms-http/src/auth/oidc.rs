//! The built-in OIDC login (Authorization Code flow with PKCE, done server-side), sessions in
//! the CMS's tables, and logout with RP-initiated logout where the provider supports it. The sign-in for your own
//! computer ([`local`]) starts the same sessions.

use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::{RawQuery, State};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hazel_cms_core::Role;
use hazel_cms_store::{LoginState, NewSession, User};
use http::request::Parts;
use http::{HeaderMap, HeaderValue, StatusCode, header};
use openidconnect::core::{CoreAuthenticationFlow, CoreClient, CoreProviderMetadata};
use openidconnect::{
    AccessTokenHash, AsyncHttpClient, AuthorizationCode, ClientId, ClientSecret, CsrfToken, HttpClientError,
    HttpRequest, HttpResponse, IssuerUrl, Nonce, OAuth2TokenResponse, PkceCodeChallenge, PkceCodeVerifier, RedirectUrl,
    Scope, TokenResponse,
};
use serde_json::{Value, json};

use super::{CSRF_HEADER, OidcProviderConfig, cookie, highest, keys, local};
use crate::admin_ui::AdminUi;
use crate::error::ApiError;
use crate::state::AppState;

/// How long a started login may take.
const LOGIN_TTL_SECS: i64 = 10 * 60;
/// How long discovery results (metadata and keys) are reused.
const DISCOVERY_TTL: Duration = Duration::from_secs(60 * 60);

struct Discovered {
    metadata: CoreProviderMetadata,
    end_session_endpoint: Option<String>,
    at: Instant,
}

/// A configured provider and its discovery cache.
pub struct Provider {
    pub config: OidcProviderConfig,
    secret: Option<String>,
    redirect: RedirectUrl,
    issuer: IssuerUrl,
    http: Http,
    discovered: Mutex<Option<Arc<Discovered>>>,
}

/// reqwest for openidconnect, whose own support for it is for an older version.
struct Http(reqwest::Client);

impl<'c> AsyncHttpClient<'c> for Http {
    type Error = HttpClientError<reqwest::Error>;
    type Future = Pin<Box<dyn Future<Output = Result<HttpResponse, Self::Error>> + Send + 'c>>;

    fn call(&'c self, request: HttpRequest) -> Self::Future {
        Box::pin(async move {
            let request = request.try_into().map_err(Box::new)?;
            let mut res = self.0.execute(request).await.map_err(Box::new)?;
            let mut answer = http::Response::builder().status(res.status()).version(res.version());
            if let Some(headers) = answer.headers_mut() {
                *headers = std::mem::take(res.headers_mut());
            }
            let body = res.bytes().await.map_err(Box::new)?;
            answer.body(body.to_vec()).map_err(HttpClientError::Http)
        })
    }
}

impl Provider {
    pub fn new(config: OidcProviderConfig, callback: &str) -> Result<Self, String> {
        let secret = config.secret()?;
        let issuer =
            IssuerUrl::new(config.issuer.clone()).map_err(|e| format!("provider `{}`: issuer: {e}", config.id))?;
        let redirect = RedirectUrl::new(callback.to_owned()).map_err(|e| format!("redirect URI {callback}: {e}"))?;
        let http = reqwest::ClientBuilder::new()
            // Following redirects would open the client to SSRF.
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|e| format!("provider `{}`: {}", config.id, crate::webhooks::no_client(&e)))?;
        Ok(Self {
            config,
            secret,
            redirect,
            issuer,
            http: Http(http),
            discovered: Mutex::new(None),
        })
    }

    async fn discover(&self, refresh: bool) -> Result<Arc<Discovered>, ApiError> {
        if !refresh
            && let Some(d) = self.discovered.lock().expect("not poisoned").as_ref()
            && d.at.elapsed() < DISCOVERY_TTL
        {
            return Ok(d.clone());
        }
        let unavailable = |what: &str, e: &dyn std::fmt::Display| {
            tracing::error!(provider = %self.config.id, error = %e, "OIDC {what} failed");
            ApiError::bad_gateway(format!("the login provider `{}` is not reachable", self.config.id))
        };
        let metadata = CoreProviderMetadata::discover_async(self.issuer.clone(), &self.http)
            .await
            .map_err(|e| unavailable("discovery", &e))?;
        // `end_session_endpoint` is not part of the core metadata type.
        let url = format!(
            "{}/.well-known/openid-configuration",
            self.config.issuer.trim_end_matches('/')
        );
        let raw: Value = match self.http.0.get(&url).send().await {
            Ok(r) => r.json().await.unwrap_or(Value::Null),
            Err(_) => Value::Null,
        };
        let end_session_endpoint = raw
            .get("end_session_endpoint")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let d = Arc::new(Discovered {
            metadata,
            end_session_endpoint,
            at: Instant::now(),
        });
        *self.discovered.lock().expect("not poisoned") = Some(d.clone());
        Ok(d)
    }

    fn client(
        &self,
        d: &Discovered,
    ) -> CoreClient<
        openidconnect::EndpointSet,
        openidconnect::EndpointNotSet,
        openidconnect::EndpointNotSet,
        openidconnect::EndpointNotSet,
        openidconnect::EndpointMaybeSet,
        openidconnect::EndpointMaybeSet,
    > {
        CoreClient::from_provider_metadata(
            d.metadata.clone(),
            ClientId::new(self.config.client_id.clone()),
            self.secret.clone().map(ClientSecret::new),
        )
        .set_redirect_uri(self.redirect.clone())
    }
}

fn query_pairs(raw: Option<&str>) -> Vec<(String, String)> {
    serde_urlencoded::from_str(raw.unwrap_or("")).unwrap_or_default()
}

fn param<'a>(pairs: &'a [(String, String)], key: &str) -> Option<&'a str> {
    pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

fn provider<'a>(state: &'a AppState, id: Option<&str>) -> Result<&'a Provider, ApiError> {
    let providers = &state.auth().providers;
    match id {
        Some(id) => providers.iter().find(|p| p.config.id == id),
        None if providers.len() == 1 => providers.first(),
        None if providers.is_empty() => None,
        None => {
            let ids: Vec<&str> = providers.iter().map(|p| p.config.id.as_str()).collect();
            return Err(ApiError::bad_request(format!(
                "choose a provider: ?provider={}",
                ids.join(" | ")
            )));
        }
    }
    .ok_or_else(|| ApiError::not_found("no such login provider"))
}

/// Only same-site paths; never `//host` or a full URL. Browsers drop tabs and newlines from a
/// URL, so `/<tab>/host` would be `//host` too.
fn safe_return_to(state: &AppState, r: Option<&str>) -> String {
    match r {
        Some(r) if r.starts_with('/') && !r.starts_with("//") && !r.contains(|c: char| c == '\\' || c.is_control()) => {
            r.to_owned()
        }
        _ => state.url("/admin/"),
    }
}

fn redirect(to: &str) -> Response {
    let mut res = StatusCode::SEE_OTHER.into_response();
    if let Ok(v) = HeaderValue::from_str(to) {
        res.headers_mut().insert(header::LOCATION, v);
    }
    res.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

fn session_cookie(state: &AppState, value: &str, max_age: i64) -> HeaderValue {
    http_only_cookie(state, &state.auth().config.cookie_name, value, max_age)
}

/// Marks the browser that started a login, so that nobody can sign another person in to their own
/// account by sending them a callback link. One cookie per login: two tabs can sign in at once.
fn login_cookie_name(state: &AppState, login_state: &str) -> String {
    let hash = keys::sha256_hex(login_state);
    format!("{}_login_{}", state.auth().config.cookie_name, &hash[..32])
}

fn http_only_cookie(state: &AppState, name: &str, value: &str, max_age: i64) -> HeaderValue {
    let auth = state.auth();
    let path = if state.base_path().is_empty() {
        "/"
    } else {
        state.base_path()
    };
    let secure = if auth.secure_cookies { "; Secure" } else { "" };
    HeaderValue::from_str(&format!(
        "{name}={value}; Path={path}; Max-Age={max_age}; HttpOnly; SameSite=Lax{secure}"
    ))
    .expect("cookie is ASCII")
}

/// `GET /auth/login?provider=<id>&return_to=<path>`: starts a login at the provider.
pub async fn login(
    State(state): State<AppState>,
    RawQuery(query): RawQuery,
    parts: Parts,
) -> Result<Response, ApiError> {
    let pairs = query_pairs(query.as_deref());
    let return_to = param(&pairs, "return_to");
    let auth = state.auth();
    let is_local = auth.config.local_sign_in
        && match param(&pairs, "provider") {
            Some(id) => id == local::ID,
            None => auth.providers.is_empty(),
        };
    if !is_local {
        let started = start(&state, &pairs).await;
        return started.or_else(|e| on_sign_in_page(&state, &parts.headers, "failed", return_to, e));
    }
    if !local::is_from_here(&parts) {
        tracing::warn!("refused a local sign-in that was not sent to localhost");
        let error = ApiError::forbidden(
            "not_local",
            "this sign-in works only at localhost, on hazel's own computer",
        );
        return on_sign_in_page(&state, &parts.headers, "elsewhere", return_to, error);
    }
    if local::sent_by_another_site(&parts.headers) {
        let error = ApiError::forbidden("cross_site", "another website cannot start this sign-in");
        return on_sign_in_page(&state, &parts.headers, "failed", return_to, error);
    }
    sign_in_locally(&state, &safe_return_to(&state, return_to)).await
}

/// Signs in the one person there is on this computer, as an admin whatever role they had.
async fn sign_in_locally(state: &AppState, return_to: &str) -> Result<Response, ApiError> {
    let store = state.store();
    let now = hazel_cms_core::time::now();
    let mut user = store
        .upsert_user(local::ID, "admin", None, false, Some(local::PERSON), &now)
        .await?;
    if user.role != Some(Role::Admin) {
        user = store.set_user_role(&user.id, Some(Role::Admin), None).await?;
    }
    start_session(state, &user, local::ID, None, return_to).await
}

/// Starts a session for someone who has just signed in, and sends their browser on with its cookie.
async fn start_session(
    state: &AppState,
    user: &User,
    provider: &str,
    id_token: Option<String>,
    return_to: &str,
) -> Result<Response, ApiError> {
    let store = state.store();
    let now = hazel_cms_core::time::now();
    let session_token = keys::random_token(32);
    let max_age = state.auth().config.session_max_hours as i64 * 3600;
    store
        .create_session(NewSession {
            token_hash: keys::sha256_hex(&session_token),
            user_id: user.id.clone(),
            provider: provider.to_owned(),
            id_token,
            at: now.clone(),
            expires_at: hazel_cms_core::time::from_now(max_age),
        })
        .await?;
    store
        .prune_sessions(
            &now,
            &hazel_cms_core::time::from_now(-(state.auth().config.session_idle_minutes as i64) * 60),
        )
        .await?;
    state
        .audit(&user.id, "login", None, None, Some(json!({ "provider": provider })))
        .await;
    let mut res = redirect(return_to);
    res.headers_mut()
        .append(header::SET_COOKIE, session_cookie(state, &session_token, max_age));
    Ok(res)
}

/// A sign-in that failed, for a person: the sign-in page, which says so (`why`) and lets them try again. Others, and
/// everyone without that page, get the error.
fn on_sign_in_page(
    state: &AppState,
    headers: &HeaderMap,
    why: &str,
    return_to: Option<&str>,
    error: ApiError,
) -> Result<Response, ApiError> {
    let accept = headers.get(header::ACCEPT).and_then(|v| v.to_str().ok());
    if !accept.is_some_and(|a| a.contains("text/html")) || !state.admin_ui() || !AdminUi::available() {
        return Err(error);
    }
    let next: String =
        openidconnect::url::form_urlencoded::byte_serialize(safe_return_to(state, return_to).as_bytes()).collect();
    Ok(redirect(&state.url(&format!("/admin/login?problem={why}&next={next}"))))
}

async fn start(state: &AppState, pairs: &[(String, String)]) -> Result<Response, ApiError> {
    let p = provider(state, param(pairs, "provider"))?;
    let d = p.discover(false).await?;
    let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
    let client = p.client(&d);
    let mut req = client.authorize_url(
        CoreAuthenticationFlow::AuthorizationCode,
        CsrfToken::new_random,
        Nonce::new_random,
    );
    for s in p.config.scopes.iter().filter(|s| s.as_str() != "openid") {
        req = req.add_scope(Scope::new(s.clone()));
    }
    let (url, csrf, nonce) = req.set_pkce_challenge(challenge).url();
    let store = state.store();
    store
        .prune_login_states(&hazel_cms_core::time::from_now(-LOGIN_TTL_SECS))
        .await?;
    store
        .put_login_state(LoginState {
            state: csrf.secret().clone(),
            provider: p.config.id.clone(),
            nonce: nonce.secret().clone(),
            pkce_verifier: verifier.secret().clone(),
            return_to: Some(safe_return_to(state, param(pairs, "return_to"))),
            created_at: hazel_cms_core::time::now(),
        })
        .await?;
    let mut res = redirect(url.as_str());
    res.headers_mut().insert(
        header::SET_COOKIE,
        http_only_cookie(state, &login_cookie_name(state, csrf.secret()), "1", LOGIN_TTL_SECS),
    );
    Ok(res)
}

/// The ID token's claims as JSON. Only called after the token was verified.
fn raw_claims(id_token: &str) -> Value {
    id_token
        .split('.')
        .nth(1)
        .and_then(|p| URL_SAFE_NO_PAD.decode(p.trim_end_matches('=')).ok())
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(Value::Null)
}

fn claim_role(state: &AppState, claims: &Value) -> Option<Role> {
    let rule = state.auth().config.role_from_claim.as_ref()?;
    let values: Vec<&str> = match claims.get(&rule.claim)? {
        Value::String(s) => vec![s.as_str()],
        Value::Array(a) => a.iter().filter_map(Value::as_str).collect(),
        _ => return None,
    };
    highest(values.iter().filter_map(|v| rule.map.get(*v).copied()))
}

fn is_bootstrap_admin(state: &AppState, issuer: &str, subject: &str, claims: &Value) -> bool {
    let email = claims.get("email").and_then(Value::as_str);
    let verified = claims.get("email_verified").and_then(Value::as_bool) == Some(true);
    state
        .auth()
        .config
        .bootstrap_admins
        .iter()
        .any(|b| match b.split_once('|') {
            Some((i, s)) => i.trim_end_matches('/') == issuer.trim_end_matches('/') && s == subject,
            None => verified && email.is_some_and(|e| e.eq_ignore_ascii_case(b)),
        })
}

/// `GET /auth/callback`: finishes a login, starts a session and returns to the admin.
pub async fn callback(
    State(state): State<AppState>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let pairs = query_pairs(query.as_deref());
    if let Some(err) = param(&pairs, "error") {
        let desc = param(&pairs, "error_description").unwrap_or("");
        let error = ApiError::bad_request(format!("the login provider refused: {err} {desc}"));
        // The person's own "cancel" is no failure.
        let why = if err == "access_denied" {
            "cancelled"
        } else {
            tracing::warn!(error = %err, "the login provider refused: {desc}");
            "failed"
        };
        let ours = param(&pairs, "state").filter(|s| cookie(&headers, &login_cookie_name(&state, s)).is_some());
        let login = match ours {
            Some(s) => state.store().take_login_state(s).await?,
            None => None,
        };
        return on_sign_in_page(&state, &headers, why, login.and_then(|l| l.return_to).as_deref(), error);
    }
    let finished = finish(&state, &pairs, &headers).await;
    finished.or_else(|e| on_sign_in_page(&state, &headers, "failed", None, e))
}

async fn finish(state: &AppState, pairs: &[(String, String)], headers: &HeaderMap) -> Result<Response, ApiError> {
    let (Some(code), Some(state_param)) = (param(pairs, "code"), param(pairs, "state")) else {
        return Err(ApiError::bad_request("missing `code` or `state`"));
    };
    let login_cookie = login_cookie_name(state, state_param);
    if cookie(headers, &login_cookie).is_none() {
        return Err(ApiError::bad_request(
            "this login was not started in this browser, or it expired; start again",
        ));
    }
    let expired = || ApiError::bad_request("this login expired or was already used; start again");
    let login = state.store().take_login_state(state_param).await?.ok_or_else(expired)?;
    if login.created_at < hazel_cms_core::time::from_now(-LOGIN_TTL_SECS) {
        return Err(expired());
    }
    let p = provider(state, Some(&login.provider))?;
    let d = p.discover(false).await?;
    let mut client = p.client(&d);
    let failed = |what: &str, e: &dyn std::fmt::Display| {
        tracing::warn!(provider = %p.config.id, error = %e, "login failed: {what}");
        ApiError::unauthenticated_with("login_failed", &format!("login failed: {what}"), state.login_url())
    };
    let token = client
        .exchange_code(AuthorizationCode::new(code.to_owned()))
        .map_err(|e| failed("the provider has no token endpoint", &e))?
        .set_pkce_verifier(PkceCodeVerifier::new(login.pkce_verifier.clone()))
        .request_async(&p.http)
        .await
        .map_err(|e| failed("code exchange", &e))?;
    let id_token = token.id_token().ok_or_else(|| failed("no ID token", &"missing"))?;
    let nonce = Nonce::new(login.nonce.clone());
    // Signature, issuer, audience, expiry and nonce. On a key rotation, refresh the keys once.
    let known = id_token.claims(&client.id_token_verifier(), &nonce).cloned();
    let claims = match known {
        Ok(c) => c,
        Err(_) => {
            let d = p.discover(true).await?;
            // (the access token's hash is checked with the new keys, too)
            client = p.client(&d);
            id_token
                .claims(&client.id_token_verifier(), &nonce)
                .map_err(|e| failed("ID token", &e))?
                .clone()
        }
    };
    if let Some(expected) = claims.access_token_hash() {
        let verifier = client.id_token_verifier();
        let alg = id_token.signing_alg().map_err(|e| failed("ID token", &e))?;
        let key = id_token.signing_key(&verifier).map_err(|e| failed("ID token", &e))?;
        let actual = AccessTokenHash::from_token(token.access_token(), alg, key).map_err(|e| failed("at_hash", &e))?;
        if actual != *expected {
            return Err(failed("at_hash", &"mismatch"));
        }
    }

    let raw = raw_claims(&id_token.to_string());
    let issuer = p.config.issuer.clone();
    let subject = claims.subject().as_str().to_owned();
    let email = claims.email().map(|e| e.as_str().to_owned());
    let email_verified = claims.email_verified() == Some(true);
    let name = claims
        .name()
        .and_then(|n| n.get(None))
        .map(|n| n.as_str().to_owned())
        .or_else(|| claims.preferred_username().map(|u| u.as_str().to_owned()));
    let store = state.store();
    let now = hazel_cms_core::time::now();
    let mut user = store
        .upsert_user(
            &issuer,
            &subject,
            email.as_deref(),
            email_verified,
            name.as_deref(),
            &now,
        )
        .await?;
    let bootstrap = is_bootstrap_admin(state, &issuer, &subject, &raw);
    if user.role.is_none() && bootstrap {
        user = store.set_user_role(&user.id, Some(Role::Admin), None).await?;
        tracing::info!(user = %user.id, "bootstrap admin signed in");
    }
    if state.auth().config.role_from_claim.is_some() {
        let applied = match claim_role(state, &raw) {
            Some(role) if user.role != Some(role) || !user.role_from_claim => {
                store.set_claim_role(&user.id, Some(role)).await
            }
            // Without a role in the claim, a role the claim gave earlier goes away; one from an
            // admin stays.
            None if user.role_from_claim && bootstrap => store.set_user_role(&user.id, Some(Role::Admin), None).await,
            None if user.role_from_claim => store.set_claim_role(&user.id, None).await,
            _ => Ok(user.clone()),
        };
        match applied {
            Ok(u) => user = u,
            Err(e) => tracing::warn!(user = %user.id, error = %e, "could not apply the role from the claim"),
        }
    }

    let return_to = login.return_to.unwrap_or_else(|| state.url("/admin/"));
    let mut res = start_session(state, &user, &p.config.id, Some(id_token.to_string()), &return_to).await?;
    res.headers_mut()
        .append(header::SET_COOKIE, http_only_cookie(state, &login_cookie, "", 0));
    Ok(res)
}

/// `POST /auth/logout`: ends the session. Returns where to send the browser next: the
/// provider's logout page when it has one, else null.
pub async fn logout(State(state): State<AppState>, headers: HeaderMap) -> Result<Response, ApiError> {
    let mut redirect_to = None;
    if let Some(token) = cookie(&headers, &state.auth().config.cookie_name) {
        if headers.get(CSRF_HEADER).and_then(|v| v.to_str().ok()) != Some("1") {
            return Err(ApiError::forbidden(
                "csrf_header_missing",
                "logout needs the header `X-CMS-Request: 1`",
            ));
        }
        let hash = keys::sha256_hex(token);
        if let Some(session) = state.store().get_session(&hash).await? {
            state.store().delete_session(&hash).await?;
            state.access_changed();
            state.audit(&session.user_id, "logout", None, None, None).await;
            if let Ok(p) = provider(&state, Some(&session.provider))
                && let Ok(d) = p.discover(false).await
                && let Some(end) = &d.end_session_endpoint
            {
                let back = format!(
                    "{}{}",
                    state.public_url().unwrap_or("").trim_end_matches('/'),
                    state.url("/admin/")
                );
                let mut q = vec![
                    ("client_id", p.config.client_id.clone()),
                    ("post_logout_redirect_uri", back),
                ];
                if let Some(t) = session.id_token {
                    q.push(("id_token_hint", t));
                }
                let sep = if end.contains('?') { '&' } else { '?' };
                redirect_to = Some(format!(
                    "{end}{sep}{}",
                    serde_urlencoded::to_string(q).expect("encodes")
                ));
            }
        }
    }
    let mut res = (StatusCode::OK, axum::Json(json!({ "redirect": redirect_to }))).into_response();
    res.headers_mut()
        .insert(header::SET_COOKIE, session_cookie(&state, "", 0));
    Ok(res)
}

/// `GET /auth/providers`: the configured providers, for a login page.
pub async fn providers(State(state): State<AppState>) -> axum::Json<Value> {
    let auth = state.auth();
    let list: Vec<Value> = auth
        .config
        .local_sign_in
        .then_some((local::ID, local::NAME))
        .into_iter()
        .chain(auth.providers.iter().map(|p| {
            let id = p.config.id.as_str();
            (id, p.config.name.as_deref().unwrap_or(id))
        }))
        .map(|(id, name)| {
            json!({
                "id": id,
                "name": name,
                "login_url": state.url(&format!("/auth/login?provider={id}")),
            })
        })
        .collect();
    axum::Json(json!({ "items": list }))
}
