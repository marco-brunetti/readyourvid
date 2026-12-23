//! Sign in with ChatGPT OAuth flow, token refresh, and credential storage.

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use axum::http::StatusCode;
use serde_json::Value;

use crate::config::{self, LlmProvider};

use super::credentials::ChatGptCredentials;
use super::crypto::{generate_agent_host_id, generate_pkce, generate_random_token};
use super::id_token::{
    IdTokenClaims, validate_id_token_with_jwks_async, validate_refreshed_id_token_with_jwks_async,
};
use super::pages::html_page;
use super::state::{OAuthStateStore, PendingChatGpt, PendingFlow};
use super::{
    CHATGPT_CONNECT_HINT, MAX_OAUTH_RESPONSE_BYTES, OAuthEndpoints, OAuthError, OAuthErrorKind,
    OAuthResult, build_query, error_page, now_unix_seconds, oauth_http_client, parse_query,
    query_value, read_text_bounded, safe_provider_error_code,
};

const CHATGPT_DYNAMIC_CLIENT_ID: &str = "dynamic_agent_client";
const CHATGPT_AGENT_NAME_HINT: &str = "readyourvid";
const CHATGPT_SCOPE: &str =
    "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
const CHATGPT_PLAN_SCOPE: &str = "chatgpt.tokens.use.direct";
const CHATGPT_CALLBACK_PATH: &str = "/auth/callback";
const CHATGPT_RESOURCE: &str = "https://api.openai.com/v1";
const DEFAULT_TOKEN_LIFETIME_SECONDS: u64 = 3600;

/// Token endpoint response fields needed by the caller and refresh path.
#[derive(Clone, PartialEq, Eq)]
pub struct ChatGptTokenResponse {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub id_token: Option<String>,
    pub expires_in: Option<u64>,
    pub scope: Option<String>,
    pub token_type: Option<String>,
    pub client_id: Option<String>,
}

impl fmt::Debug for ChatGptTokenResponse {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("ChatGptTokenResponse(<redacted>)")
    }
}

fn non_empty_string(value: &Value, field: &str) -> Option<String> {
    value
        .get(field)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

fn optional_u64(value: &Value, field: &str) -> Option<u64> {
    let raw = value.get(field)?;
    raw.as_u64().or_else(|| {
        raw.as_str()
            .and_then(|text| text.trim().parse::<u64>().ok())
    })
}

fn parse_token_response(body: &str) -> Result<ChatGptTokenResponse, OAuthError> {
    let value: Value = serde_json::from_str(body).map_err(|_| {
        OAuthError::new(
            OAuthErrorKind::ExchangeFailed,
            "the ChatGPT token response was not valid JSON",
        )
    })?;
    let Some(access_token) = non_empty_string(&value, "access_token") else {
        return Err(OAuthError::new(
            OAuthErrorKind::ExchangeFailed,
            "the ChatGPT token response did not include an access token",
        ));
    };
    Ok(ChatGptTokenResponse {
        access_token,
        refresh_token: non_empty_string(&value, "refresh_token"),
        id_token: non_empty_string(&value, "id_token"),
        expires_in: optional_u64(&value, "expires_in"),
        scope: non_empty_string(&value, "scope"),
        token_type: non_empty_string(&value, "token_type"),
        client_id: non_empty_string(&value, "client_id"),
    })
}

/// Build the OpenAI authorization redirect URL with the exact SIWC parameters.
#[allow(clippy::too_many_arguments)]
pub fn build_chatgpt_authorize_url(
    endpoints: &OAuthEndpoints,
    redirect_uri: &str,
    state: &str,
    nonce: &str,
    code_challenge: &str,
    client_id: &str,
    ext_agent_host_id: &str,
    agent_name_hint: Option<&str>,
    id_token_hint: Option<&str>,
) -> String {
    let resource = CHATGPT_RESOURCE;
    let mut params: Vec<(&str, &str)> = vec![
        ("client_id", client_id),
        ("response_type", "code"),
        ("redirect_uri", redirect_uri),
        ("scope", CHATGPT_SCOPE),
        ("resource", resource),
        ("state", state),
        ("nonce", nonce),
        ("code_challenge_method", "S256"),
        ("code_challenge", code_challenge),
        ("ext_agent_host_id", ext_agent_host_id),
    ];
    if let Some(hint) = agent_name_hint {
        params.push(("agent_name_hint", hint));
    }
    if let Some(hint) = id_token_hint {
        params.push(("id_token_hint", hint));
    }
    format!(
        "{}?{}",
        endpoints.chatgpt_authorize_url(),
        build_query(&params)
    )
}

/// Exchange an authorization code for ChatGPT tokens at the injectable token endpoint.
pub async fn exchange_chatgpt_code_async(
    endpoints: &OAuthEndpoints,
    redirect_uri: &str,
    code: &str,
    code_verifier: &str,
    client_id: &str,
) -> Result<ChatGptTokenResponse, OAuthError> {
    let client = oauth_http_client()?;
    let form = build_query(&[
        ("grant_type", "authorization_code"),
        ("code", code),
        ("code_verifier", code_verifier),
        ("redirect_uri", redirect_uri),
        ("client_id", client_id),
        ("resource", CHATGPT_RESOURCE),
    ]);
    let response = client
        .post(endpoints.chatgpt_token_url())
        .header(
            reqwest::header::CONTENT_TYPE,
            "application/x-www-form-urlencoded",
        )
        .header(reqwest::header::ACCEPT, "application/json")
        .body(form)
        .send()
        .await
        .map_err(|_| {
            OAuthError::new(
                OAuthErrorKind::ExchangeFailed,
                "could not reach the ChatGPT token endpoint",
            )
        })?;
    let status = response.status();
    let body = read_text_bounded(response, MAX_OAUTH_RESPONSE_BYTES).await?;
    if !status.is_success() {
        let detail = match safe_provider_error_code(&body) {
            Some(code) => format!(
                "ChatGPT token exchange failed (HTTP {}, `{code}`)",
                status.as_u16()
            ),
            None => format!("ChatGPT token exchange failed (HTTP {})", status.as_u16()),
        };
        return Err(OAuthError::new(OAuthErrorKind::ExchangeFailed, detail));
    }
    parse_token_response(&body)
        .map_err(|error| OAuthError::new(OAuthErrorKind::ExchangeFailed, error.detail))
}

fn refresh_lock_key(path: &Path) -> PathBuf {
    if let Ok(canonical) = std::fs::canonicalize(path) {
        return canonical;
    }
    if let (Some(parent), Some(file_name)) = (path.parent(), path.file_name())
        && let Ok(canonical_parent) = std::fs::canonicalize(parent)
    {
        return canonical_parent.join(file_name);
    }
    path.to_path_buf()
}

fn process_refresh_lock(path: &Path) -> Arc<tokio::sync::Mutex<()>> {
    static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Weak<tokio::sync::Mutex<()>>>>> = OnceLock::new();
    let locks = LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = locks
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    guard.retain(|_, weak| weak.strong_count() > 0);
    let key = refresh_lock_key(path);
    if let Some(existing) = guard.get(&key).and_then(Weak::upgrade) {
        return existing;
    }
    let lock = Arc::new(tokio::sync::Mutex::new(()));
    guard.insert(key, Arc::downgrade(&lock));
    lock
}

async fn acquire_refresh_file_lock_async(
    credentials_path: &Path,
) -> Result<std::fs::File, OAuthError> {
    let lock_path = PathBuf::from(format!("{}.lock", credentials_path.display()));
    let join_result = tokio::task::spawn_blocking(move || -> std::io::Result<std::fs::File> {
        if let Some(parent) = lock_path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent)?;
        }
        let file = std::fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)?;
        file.lock()?;
        Ok(file)
    })
    .await;
    let outcome = match join_result {
        Ok(outcome) => outcome,
        Err(_) => {
            return Err(OAuthError::new(
                OAuthErrorKind::RefreshFailed,
                "could not acquire the ChatGPT refresh lock",
            ));
        }
    };
    outcome.map_err(|_| {
        OAuthError::new(
            OAuthErrorKind::RefreshFailed,
            "could not acquire the ChatGPT refresh lock. Close other readyourvid processes and retry.",
        )
    })
}

fn load_refreshable_credentials(path: &Path) -> Result<ChatGptCredentials, OAuthError> {
    let credentials = ChatGptCredentials::load(path)?;
    if !credentials.has_usable_tokens() {
        return Err(OAuthError::new(
            OAuthErrorKind::InvalidCredentials,
            format!("saved ChatGPT credentials are incomplete. {CHATGPT_CONNECT_HINT}"),
        ));
    }
    if credentials.refresh_token.trim().is_empty() {
        return Err(OAuthError::new(
            OAuthErrorKind::InvalidCredentials,
            "saved ChatGPT credentials cannot be refreshed",
        ));
    }
    Ok(credentials)
}

async fn refresh_tokens_async(
    client: &reqwest::Client,
    current: &ChatGptCredentials,
    endpoints: &OAuthEndpoints,
) -> Result<ChatGptCredentials, OAuthError> {
    let resource = CHATGPT_RESOURCE;
    let form = build_query(&[
        ("grant_type", "refresh_token"),
        ("client_id", current.client_id.as_str()),
        ("refresh_token", current.refresh_token.as_str()),
        ("resource", resource),
    ]);
    let response = client
        .post(endpoints.chatgpt_token_url())
        .header(
            reqwest::header::CONTENT_TYPE,
            "application/x-www-form-urlencoded",
        )
        .header(reqwest::header::ACCEPT, "application/json")
        .body(form)
        .send()
        .await
        .map_err(|_| {
            OAuthError::new(
                OAuthErrorKind::RefreshFailed,
                "could not reach the ChatGPT token endpoint",
            )
        })?;
    let status = response.status();
    let body = read_text_bounded(response, MAX_OAUTH_RESPONSE_BYTES)
        .await
        .map_err(|_| {
            OAuthError::new(
                OAuthErrorKind::RefreshFailed,
                "could not read the ChatGPT token refresh response",
            )
        })?;
    if !status.is_success() {
        let detail = match safe_provider_error_code(&body) {
            Some(code) => format!(
                "ChatGPT token refresh failed (HTTP {}, `{code}`)",
                status.as_u16()
            ),
            None => format!("ChatGPT token refresh failed (HTTP {})", status.as_u16()),
        };
        return Err(OAuthError::new(OAuthErrorKind::RefreshFailed, detail));
    }
    let token = parse_token_response(&body)
        .map_err(|error| OAuthError::new(OAuthErrorKind::RefreshFailed, error.detail))?;
    let now = now_unix_seconds();
    let expires_in = token.expires_in.unwrap_or(DEFAULT_TOKEN_LIFETIME_SECONDS);
    let scopes = match token.scope {
        Some(scope) => scope
            .split_whitespace()
            .map(str::to_owned)
            .collect::<Vec<_>>(),
        None => current.scopes.clone(),
    };
    if !scopes.iter().any(|scope| scope == CHATGPT_PLAN_SCOPE) {
        return Err(OAuthError::new(
            OAuthErrorKind::RefreshFailed,
            format!("the refreshed ChatGPT token did not grant plan usage. {CHATGPT_CONNECT_HINT}"),
        ));
    }
    let (id_token, subject, email) = match token.id_token {
        Some(new_id_token) => {
            let claims = validate_refreshed_id_token_with_jwks_async(
                client,
                endpoints,
                &new_id_token,
                &current.client_id,
            )
            .await
            .map_err(|error| {
                OAuthError::new(
                    OAuthErrorKind::RefreshFailed,
                    format!(
                        "the refreshed ChatGPT ID token could not be verified: {}",
                        error.detail
                    ),
                )
            })?;
            (
                new_id_token,
                claims.subject.or_else(|| current.subject.clone()),
                claims.email.or_else(|| current.email.clone()),
            )
        }
        None => (
            current.id_token.clone(),
            current.subject.clone(),
            current.email.clone(),
        ),
    };
    Ok(ChatGptCredentials {
        client_id: current.client_id.clone(),
        ext_agent_host_id: current.ext_agent_host_id.clone(),
        subject,
        email,
        id_token,
        access_token: token.access_token,
        refresh_token: token
            .refresh_token
            .unwrap_or_else(|| current.refresh_token.clone()),
        token_type: token
            .token_type
            .unwrap_or_else(|| current.token_type.clone()),
        expires_at: now.saturating_add(expires_in),
        scopes,
        saved_at: now,
    })
}

async fn refresh_after_locks_async(
    client: &reqwest::Client,
    credentials_path: &Path,
    endpoints: &OAuthEndpoints,
) -> Result<ChatGptCredentials, OAuthError> {
    let process_lock = process_refresh_lock(credentials_path);
    let _process_guard = process_lock.lock().await;
    let current = load_refreshable_credentials(credentials_path)?;
    if !current.needs_refresh(now_unix_seconds()) {
        return Ok(current);
    }
    let _file_lock = acquire_refresh_file_lock_async(credentials_path).await?;
    let current = load_refreshable_credentials(credentials_path)?;
    if !current.needs_refresh(now_unix_seconds()) {
        return Ok(current);
    }
    let refreshed = refresh_tokens_async(client, &current, endpoints).await?;
    refreshed.save(credentials_path)?;
    Ok(refreshed)
}

/// Refresh a saved credential record atomically, serializing across tasks and processes.
///
/// Re-reads the record after both locks are held, so a refresh already completed by another
/// client or process is reused without another network call.
pub async fn refresh_chatgpt_credentials_async(
    client: &reqwest::Client,
    credentials_path: &Path,
    endpoints: &OAuthEndpoints,
) -> Result<ChatGptCredentials, OAuthError> {
    let current = load_refreshable_credentials(credentials_path)?;
    if !current.needs_refresh(now_unix_seconds()) {
        return Ok(current);
    }
    refresh_after_locks_async(client, credentials_path, endpoints).await
}

fn load_or_create_registration_credentials(credentials_path: &Path) -> ChatGptCredentials {
    // A missing, corrupt, or unreadable record starts a fresh partial record. Its contents are
    // never surfaced, and a failed write still returns a safe 500 page before any redirect.
    ChatGptCredentials::load(credentials_path).unwrap_or_default()
}

fn persist_registration_host_id(
    credentials_path: &Path,
    credentials: &mut ChatGptCredentials,
) -> Result<(), OAuthResult> {
    if credentials.ext_agent_host_id.trim().is_empty() {
        let host_id = generate_agent_host_id().map_err(|_| {
            error_page(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Could not prepare secure sign-in parameters. Return to readyourvid and try again.",
            )
        })?;
        credentials.ext_agent_host_id = host_id;
    }
    credentials.save(credentials_path).map_err(|_| {
        error_page(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not save the ChatGPT sign-in state. Check storage permissions and free space, \
             then try again.",
        )
    })
}

/// Start a ChatGPT sign-in: persist the host id, generate PKCE state, and redirect to OpenAI.
pub async fn start_chatgpt_async(
    store: &OAuthStateStore,
    config_path: Option<&Path>,
    port: u16,
    endpoints: &OAuthEndpoints,
) -> OAuthResult {
    let Some(config_path) = config_path else {
        return error_page(
            StatusCode::BAD_REQUEST,
            "ChatGPT sign-in needs a config file path. Save one in Settings on Android, or run \
             `readyourvid serve --config <path>` and open `/oauth/chatgpt/start` on loopback.",
        );
    };
    let credentials_path = config::oauth_credentials_path_for(config_path);
    let mut credentials = load_or_create_registration_credentials(&credentials_path);
    let is_new_registration = credentials.client_id.trim().is_empty();
    if let Err(page) = persist_registration_host_id(&credentials_path, &mut credentials) {
        return page;
    }
    let client_id = if is_new_registration {
        CHATGPT_DYNAMIC_CLIENT_ID.to_owned()
    } else {
        credentials.client_id.clone()
    };
    let agent_host_id = credentials.ext_agent_host_id.clone();
    let id_token_hint = (!is_new_registration && !credentials.id_token.trim().is_empty())
        .then(|| credentials.id_token.clone());
    let Ok(pkce) = generate_pkce() else {
        return error_page(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not prepare secure sign-in parameters. Return to readyourvid and try again.",
        );
    };
    let (Ok(state), Ok(nonce)) = (generate_random_token(32), generate_random_token(32)) else {
        return error_page(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not prepare secure sign-in parameters. Return to readyourvid and try again.",
        );
    };
    let redirect_uri = format!("http://127.0.0.1:{port}{CHATGPT_CALLBACK_PATH}");
    let authorize_url = build_chatgpt_authorize_url(
        endpoints,
        &redirect_uri,
        &state,
        &nonce,
        &pkce.challenge,
        &client_id,
        &agent_host_id,
        is_new_registration.then_some(CHATGPT_AGENT_NAME_HINT),
        id_token_hint.as_deref(),
    );
    let pending = PendingChatGpt {
        code_verifier: pkce.verifier,
        nonce,
        redirect_uri,
        requested_client_id: client_id,
        ext_agent_host_id: agent_host_id,
        is_new_registration,
        config_path: config_path.to_path_buf(),
    };
    if !store.insert(state, PendingFlow::ChatGpt(pending)) {
        return error_page(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not start the sign-in attempt. Return to readyourvid and try again.",
        );
    }
    OAuthResult::redirect(authorize_url)
}

fn query_client_id(pairs: &[(String, String)]) -> Option<String> {
    query_value(pairs, "client_id")
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

fn parse_callback_query(raw_query: &str) -> Result<Vec<(String, String)>, OAuthResult> {
    parse_query(raw_query).map_err(|()| {
        error_page(
            StatusCode::BAD_REQUEST,
            format!("Sign-in parameters are not valid. {CHATGPT_CONNECT_HINT}"),
        )
    })
}

fn take_pending_chatgpt(
    store: &OAuthStateStore,
    pairs: &[(String, String)],
) -> Result<PendingChatGpt, OAuthResult> {
    let Some(state) = query_value(pairs, "state").filter(|value| !value.trim().is_empty()) else {
        return Err(error_page(
            StatusCode::BAD_REQUEST,
            format!("The sign-in session is missing or expired. {CHATGPT_CONNECT_HINT}"),
        ));
    };
    match store.take(&state) {
        Some(PendingFlow::ChatGpt(pending)) => Ok(pending),
        _ => Err(error_page(
            StatusCode::BAD_REQUEST,
            format!("The sign-in session is missing or expired. {CHATGPT_CONNECT_HINT}"),
        )),
    }
}

fn callback_code(pairs: &[(String, String)]) -> Result<String, OAuthResult> {
    if let Some(error) = query_value(pairs, "error") {
        let message = if error == "access_denied" {
            format!("ChatGPT sign-in was cancelled (access denied). {CHATGPT_CONNECT_HINT}")
        } else {
            format!("ChatGPT sign-in did not complete. {CHATGPT_CONNECT_HINT}")
        };
        return Err(error_page(StatusCode::BAD_REQUEST, message));
    }
    query_value(pairs, "code")
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| {
            error_page(
                StatusCode::BAD_REQUEST,
                format!("ChatGPT did not return an authorization code. {CHATGPT_CONNECT_HINT}"),
            )
        })
}

fn resolve_exchange_client_id(
    pending: &PendingChatGpt,
    callback_client_id: Option<&str>,
) -> Result<String, OAuthResult> {
    if pending.is_new_registration {
        return callback_client_id.map(str::to_owned).ok_or_else(|| {
            error_page(
                StatusCode::BAD_REQUEST,
                format!("ChatGPT did not return the issued client id. {CHATGPT_CONNECT_HINT}"),
            )
        });
    }
    if let Some(callback) = callback_client_id
        && callback != pending.requested_client_id
    {
        return Err(error_page(
            StatusCode::BAD_REQUEST,
            format!("ChatGPT sign-in returned a different client id. {CHATGPT_CONNECT_HINT}"),
        ));
    }
    Ok(pending.requested_client_id.clone())
}

fn validate_token_client_id(
    token: &ChatGptTokenResponse,
    exchange_client_id: &str,
) -> Result<(), OAuthResult> {
    let token_client_id = token
        .client_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if let Some(token_client_id) = token_client_id
        && token_client_id != exchange_client_id
    {
        return Err(error_page(
            StatusCode::BAD_REQUEST,
            format!("ChatGPT returned conflicting client ids. {CHATGPT_CONNECT_HINT}"),
        ));
    }
    Ok(())
}

struct ChatGptTokenFields {
    refresh_token: String,
    id_token: String,
    scopes: Vec<String>,
}

fn token_fields(token: &ChatGptTokenResponse) -> Result<ChatGptTokenFields, OAuthResult> {
    let Some(refresh_token) = token
        .refresh_token
        .clone()
        .filter(|value| !value.trim().is_empty())
    else {
        return Err(error_page(
            StatusCode::BAD_GATEWAY,
            format!(
                "ChatGPT did not return a refresh token, so plan usage cannot stay connected. \
                 {CHATGPT_CONNECT_HINT}"
            ),
        ));
    };
    let Some(id_token) = token
        .id_token
        .clone()
        .filter(|value| !value.trim().is_empty())
    else {
        return Err(error_page(
            StatusCode::BAD_GATEWAY,
            format!("ChatGPT did not return an ID token to verify. {CHATGPT_CONNECT_HINT}"),
        ));
    };
    let scopes: Vec<String> = token
        .scope
        .as_deref()
        .unwrap_or_default()
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    if !scopes.iter().any(|scope| scope == CHATGPT_PLAN_SCOPE) {
        return Err(error_page(
            StatusCode::FORBIDDEN,
            format!(
                "ChatGPT was connected, but plan usage was not granted. {CHATGPT_CONNECT_HINT}"
            ),
        ));
    }
    Ok(ChatGptTokenFields {
        refresh_token,
        id_token,
        scopes,
    })
}

async fn exchange_token_async(
    endpoints: &OAuthEndpoints,
    pending: &PendingChatGpt,
    code: &str,
    exchange_client_id: &str,
) -> Result<ChatGptTokenResponse, OAuthResult> {
    exchange_chatgpt_code_async(
        endpoints,
        &pending.redirect_uri,
        code,
        &pending.code_verifier,
        exchange_client_id,
    )
    .await
    .map_err(|error| {
        error_page(
            StatusCode::BAD_GATEWAY,
            format!(
                "ChatGPT sign-in failed: {}. {CHATGPT_CONNECT_HINT}",
                error.detail
            ),
        )
    })
}

async fn verify_id_token_async(
    client: &reqwest::Client,
    endpoints: &OAuthEndpoints,
    fields: &ChatGptTokenFields,
    issued_client_id: &str,
    nonce: &str,
) -> Result<IdTokenClaims, OAuthResult> {
    validate_id_token_with_jwks_async(client, endpoints, &fields.id_token, issued_client_id, nonce)
        .await
        .map_err(|error| {
            error_page(
                StatusCode::BAD_REQUEST,
                format!(
                    "ChatGPT sign-in could not be verified: {}. {CHATGPT_CONNECT_HINT}",
                    error.detail
                ),
            )
        })
}

async fn fetch_model_or_page_async(
    client: &reqwest::Client,
    endpoints: &OAuthEndpoints,
    access_token: &str,
) -> Result<String, OAuthResult> {
    fetch_first_chatgpt_model_async(client, endpoints, access_token)
        .await
        .map_err(|error| {
            error_page(
                StatusCode::BAD_GATEWAY,
                format!(
                    "ChatGPT models could not be loaded: {}. {CHATGPT_CONNECT_HINT}",
                    error.detail
                ),
            )
        })
}

fn save_connection(
    pending: &PendingChatGpt,
    issued_client_id: String,
    token: &ChatGptTokenResponse,
    fields: ChatGptTokenFields,
    claims: IdTokenClaims,
    model_id: &str,
) -> Result<(), OAuthResult> {
    let now = now_unix_seconds();
    let expires_in = token.expires_in.unwrap_or(DEFAULT_TOKEN_LIFETIME_SECONDS);
    let credentials = ChatGptCredentials {
        client_id: issued_client_id,
        ext_agent_host_id: pending.ext_agent_host_id.clone(),
        subject: claims.subject,
        email: claims.email,
        id_token: fields.id_token,
        access_token: token.access_token.clone(),
        refresh_token: fields.refresh_token,
        token_type: token
            .token_type
            .clone()
            .unwrap_or_else(|| "Bearer".to_owned()),
        expires_at: now.saturating_add(expires_in),
        scopes: fields.scopes,
        saved_at: now,
    };
    let credentials_path = config::oauth_credentials_path_for(&pending.config_path);
    if credentials.save(&credentials_path).is_err() {
        return Err(error_page(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not save the ChatGPT credentials. Check storage permissions and free space, \
             then try again.",
        ));
    }
    if let Err(error) = config::write_provider_config(
        &pending.config_path,
        LlmProvider::ChatGpt,
        CHATGPT_RESOURCE,
        model_id,
        None,
    ) {
        return Err(error_page(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!(
                "Could not update the readyourvid config: {}. Fix the config path and try again.",
                error.browser_message()
            ),
        ));
    }
    Ok(())
}

/// Complete a ChatGPT sign-in: validate state and ID token, store tokens, write config.
pub async fn callback_chatgpt_async(
    store: &OAuthStateStore,
    raw_query: &str,
    endpoints: &OAuthEndpoints,
) -> OAuthResult {
    let pairs = match parse_callback_query(raw_query) {
        Ok(pairs) => pairs,
        Err(page) => return page,
    };
    let pending = match take_pending_chatgpt(store, &pairs) {
        Ok(pending) => pending,
        Err(page) => return page,
    };
    let code = match callback_code(&pairs) {
        Ok(code) => code,
        Err(page) => return page,
    };
    let callback_client_id = query_client_id(&pairs);
    let exchange_client_id =
        match resolve_exchange_client_id(&pending, callback_client_id.as_deref()) {
            Ok(client_id) => client_id,
            Err(page) => return page,
        };
    let token = match exchange_token_async(endpoints, &pending, &code, &exchange_client_id).await {
        Ok(token) => token,
        Err(page) => return page,
    };
    if let Err(page) = validate_token_client_id(&token, &exchange_client_id) {
        return page;
    }
    let fields = match token_fields(&token) {
        Ok(fields) => fields,
        Err(page) => return page,
    };
    let client = match oauth_http_client() {
        Ok(client) => client,
        Err(error) => return error_page(StatusCode::INTERNAL_SERVER_ERROR, error.detail),
    };
    let claims = match verify_id_token_async(
        &client,
        endpoints,
        &fields,
        &exchange_client_id,
        &pending.nonce,
    )
    .await
    {
        Ok(claims) => claims,
        Err(page) => return page,
    };
    let model_id = match fetch_model_or_page_async(&client, endpoints, &token.access_token).await {
        Ok(model_id) => model_id,
        Err(page) => return page,
    };
    if let Err(page) = save_connection(
        &pending,
        exchange_client_id,
        &token,
        fields,
        claims,
        &model_id,
    ) {
        return page;
    }
    OAuthResult::page(
        StatusCode::OK,
        html_page(
            "ChatGPT connected",
            &format!(
                "ChatGPT is connected. Your default model is {model_id}. You can return to readyourvid."
            ),
        ),
    )
}

const MAX_CHATGPT_MODELS: usize = 500;

fn first_listed_chatgpt_model_id(document: &Value) -> Option<String> {
    let entries = document
        .get("models")
        .and_then(Value::as_array)
        .or_else(|| document.get("data").and_then(Value::as_array))
        .or_else(|| document.as_array())?;
    if entries.len() > MAX_CHATGPT_MODELS {
        return None;
    }
    entries.iter().find_map(|entry| {
        if entry.get("visibility").and_then(Value::as_str) != Some("list") {
            return None;
        }
        entry
            .get("slug")
            .or_else(|| entry.get("id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
    })
}

async fn fetch_first_chatgpt_model_async(
    client: &reqwest::Client,
    endpoints: &OAuthEndpoints,
    access_token: &str,
) -> Result<String, OAuthError> {
    let response = client
        .get(endpoints.chatgpt_models_url())
        .bearer_auth(access_token)
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .await
        .map_err(|_| {
            OAuthError::new(
                OAuthErrorKind::Http,
                "could not reach the ChatGPT models endpoint",
            )
        })?;
    if !response.status().is_success() {
        return Err(OAuthError::new(
            OAuthErrorKind::Http,
            format!(
                "the models request failed (HTTP {})",
                response.status().as_u16()
            ),
        ));
    }
    let body = read_text_bounded(response, MAX_OAUTH_RESPONSE_BYTES).await?;
    let document: Value = serde_json::from_str(&body).map_err(|_| {
        OAuthError::new(
            OAuthErrorKind::Http,
            "the models response was not valid JSON",
        )
    })?;
    first_listed_chatgpt_model_id(&document).ok_or_else(|| {
        OAuthError::new(
            OAuthErrorKind::Http,
            "no eligible ChatGPT model was returned for this account",
        )
    })
}
