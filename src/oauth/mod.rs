//! Loopback OAuth helpers and routes for ChatGPT and OpenRouter.

mod chatgpt;
mod credentials;
mod crypto;
mod id_token;
mod openrouter;
mod pages;
mod state;

use std::time::Duration;

use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};

pub use chatgpt::{
    ChatGptTokenResponse, build_chatgpt_authorize_url, callback_chatgpt_async,
    exchange_chatgpt_code_async, refresh_chatgpt_credentials_async, start_chatgpt_async,
};
pub use credentials::ChatGptCredentials;
pub use crypto::{
    PkcePair, generate_agent_host_id, generate_pkce, generate_random_token, generate_uuid_v4,
    pkce_challenge,
};
pub use id_token::{
    IdTokenClaims, fetch_jwks_async, validate_id_token, validate_id_token_with_jwks_async,
};
pub use openrouter::{
    build_openrouter_authorize_url, callback_openrouter_async, choose_openrouter_model_async,
    exchange_openrouter_code_async, fetch_openrouter_models_async, start_openrouter_async,
};
pub use state::{OAuthStateStore, PendingFlow};

pub(crate) const MAX_OAUTH_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
pub(crate) const OAUTH_HTTP_TIMEOUT: Duration = Duration::from_secs(15);
pub(crate) const CHATGPT_CONNECT_HINT: &str = "Continue with ChatGPT in Settings on Android, or \
    run `readyourvid serve` and open `/oauth/chatgpt/start` on loopback, then retry.";
pub(crate) const OPENROUTER_CONNECT_HINT: &str = "Connect OpenRouter in Settings on Android, or \
    run `readyourvid serve` and open `/oauth/openrouter/start` on loopback, then retry.";

/// Provider endpoints used by OAuth flows. Tests can point these at loopback mock servers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuthEndpoints {
    pub chatgpt_auth_base: String,
    pub chatgpt_api_base: String,
    pub openrouter_base: String,
}

impl Default for OAuthEndpoints {
    fn default() -> Self {
        Self {
            chatgpt_auth_base: "https://auth.openai.com".to_owned(),
            chatgpt_api_base: "https://api.openai.com/v1".to_owned(),
            openrouter_base: "https://openrouter.ai".to_owned(),
        }
    }
}

impl OAuthEndpoints {
    fn trim_base(base: &str) -> &str {
        base.trim_end_matches('/')
    }

    pub fn chatgpt_authorize_url(&self) -> String {
        format!(
            "{}/api/accounts/authorize",
            Self::trim_base(&self.chatgpt_auth_base)
        )
    }

    pub fn chatgpt_token_url(&self) -> String {
        format!(
            "{}/api/accounts/oauth/token",
            Self::trim_base(&self.chatgpt_auth_base)
        )
    }

    pub fn chatgpt_jwks_url(&self) -> String {
        format!(
            "{}/.well-known/jwks.json",
            Self::trim_base(&self.chatgpt_auth_base)
        )
    }

    pub fn chatgpt_models_url(&self) -> String {
        format!("{}/models", Self::trim_base(&self.chatgpt_api_base))
    }

    pub fn openrouter_authorize_url(&self) -> String {
        format!("{}/auth", Self::trim_base(&self.openrouter_base))
    }

    pub fn openrouter_token_url(&self) -> String {
        format!(
            "{}/api/v1/auth/keys",
            Self::trim_base(&self.openrouter_base)
        )
    }

    pub fn openrouter_models_url(&self) -> String {
        format!("{}/api/v1/models", Self::trim_base(&self.openrouter_base))
    }

    pub fn openrouter_api_base(&self) -> String {
        format!("{}/api/v1", Self::trim_base(&self.openrouter_base))
    }
}

/// A safe, categorized OAuth failure. `detail` never contains tokens, codes, or keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OAuthErrorKind {
    NotConnected,
    InvalidCredentials,
    ExchangeFailed,
    RefreshFailed,
    ValidationFailed,
    Http,
    Random,
    ConfigWrite,
    Internal,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuthError {
    pub kind: OAuthErrorKind,
    pub detail: String,
}

impl OAuthError {
    pub(crate) fn new(kind: OAuthErrorKind, detail: impl Into<String>) -> Self {
        Self {
            kind,
            detail: detail.into(),
        }
    }
}

impl std::fmt::Display for OAuthError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.detail)
    }
}

impl std::error::Error for OAuthError {}

/// Result returned by OAuth route helpers; converts to an axum response.
#[derive(Debug, Clone)]
pub struct OAuthResult {
    pub status: StatusCode,
    pub location: Option<String>,
    pub html: Option<String>,
}

impl OAuthResult {
    pub fn redirect(location: impl Into<String>) -> Self {
        Self {
            status: StatusCode::FOUND,
            location: Some(location.into()),
            html: None,
        }
    }

    pub fn page(status: StatusCode, html: String) -> Self {
        Self {
            status,
            location: None,
            html: Some(html),
        }
    }

    pub fn into_response(self) -> Response {
        let mut response = match self.location {
            Some(location) => match HeaderValue::from_str(&location) {
                Ok(value) => {
                    let mut response = self.status.into_response();
                    response.headers_mut().insert(header::LOCATION, value);
                    response
                }
                Err(_) => (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    pages::html_page(
                        "Sign-in failed",
                        "The sign-in redirect could not be prepared. Return to readyourvid and try again.",
                    ),
                )
                    .into_response(),
            },
            None => {
                let body = self.html.unwrap_or_default();
                (self.status, Html(body)).into_response()
            }
        };
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        response.headers_mut().insert(
            header::REFERRER_POLICY,
            HeaderValue::from_static("no-referrer"),
        );
        response
    }
}

pub(crate) fn error_page(status: StatusCode, message: impl Into<String>) -> OAuthResult {
    let message = message.into();
    OAuthResult::page(status, pages::html_page("Sign-in error", &message))
}

pub(crate) fn oauth_http_client() -> Result<reqwest::Client, OAuthError> {
    reqwest::Client::builder()
        .user_agent(concat!("readyourvid/", env!("CARGO_PKG_VERSION")))
        .timeout(OAUTH_HTTP_TIMEOUT)
        .build()
        .map_err(|_| {
            OAuthError::new(
                OAuthErrorKind::Http,
                "could not prepare the sign-in HTTP client",
            )
        })
}

pub(crate) async fn read_response_bounded(
    mut response: reqwest::Response,
    max_bytes: usize,
) -> Result<Vec<u8>, OAuthError> {
    if response
        .content_length()
        .is_some_and(|length| length > max_bytes as u64)
    {
        return Err(OAuthError::new(
            OAuthErrorKind::Http,
            "the provider response was too large",
        ));
    }
    let mut body = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                if body.len() + chunk.len() > max_bytes {
                    return Err(OAuthError::new(
                        OAuthErrorKind::Http,
                        "the provider response was too large",
                    ));
                }
                body.extend_from_slice(&chunk);
            }
            Ok(None) => break,
            Err(_) => {
                return Err(OAuthError::new(
                    OAuthErrorKind::Http,
                    "could not read the provider response",
                ));
            }
        }
    }
    Ok(body)
}

pub(crate) async fn read_text_bounded(
    response: reqwest::Response,
    max_bytes: usize,
) -> Result<String, OAuthError> {
    let bytes = read_response_bounded(response, max_bytes).await?;
    String::from_utf8(bytes).map_err(|_| {
        OAuthError::new(
            OAuthErrorKind::Http,
            "the provider response was not valid UTF-8",
        )
    })
}

/// Parse a URL query string into decoded key/value pairs.
pub(crate) fn parse_query(query: &str) -> Result<Vec<(String, String)>, ()> {
    let mut pairs = Vec::new();
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (key, value) = match pair.split_once('=') {
            Some((key, value)) => (key, value),
            None => (pair, ""),
        };
        pairs.push((
            percent_decode_query(key).ok_or(())?,
            percent_decode_query(value).ok_or(())?,
        ));
    }
    Ok(pairs)
}

pub(crate) fn query_value(pairs: &[(String, String)], name: &str) -> Option<String> {
    pairs
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.clone())
}

fn percent_decode_query(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                decoded.push(b' ');
                index += 1;
            }
            b'%' => {
                let high = hex_value(*bytes.get(index + 1)?)?;
                let low = hex_value(*bytes.get(index + 2)?)?;
                decoded.push((high << 4) | low);
                index += 3;
            }
            byte => {
                decoded.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8(decoded).ok()
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

pub(crate) fn url_encode(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

pub(crate) fn build_query(params: &[(&str, &str)]) -> String {
    params
        .iter()
        .map(|(key, value)| format!("{}={}", url_encode(key), url_encode(value)))
        .collect::<Vec<_>>()
        .join("&")
}

pub(crate) fn now_unix_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

/// Extract a whole, safe provider error code from a JSON error body.
///
/// Free-form provider descriptions and echoed credentials are deliberately dropped. A value is
/// accepted only when the entire trimmed string matches a short identifier shape, so truncating
/// or filtering a longer free-form message can never leak a prefix of it.
pub(crate) fn safe_provider_error_code(body: &str) -> Option<String> {
    const MAX_CODE_CHARS: usize = 40;
    const REJECTED_PREFIXES: [&str; 9] = [
        "sk_", "pk_", "rk_", "ghp_", "gho_", "github_", "xoxb_", "xoxp_", "aiza",
    ];

    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    let raw = match value.get("error") {
        Some(serde_json::Value::String(text)) => Some(text.as_str()),
        Some(serde_json::Value::Object(object)) => object
            .get("code")
            .or_else(|| object.get("type"))
            .and_then(serde_json::Value::as_str),
        _ => value.get("code").and_then(serde_json::Value::as_str),
    }?;
    let candidate = raw.trim();
    if candidate.is_empty() || candidate.len() > MAX_CODE_CHARS {
        return None;
    }
    let mut characters = candidate.chars();
    let first = characters.next()?;
    if !first.is_ascii_alphabetic()
        || !characters.all(|character| character.is_ascii_alphanumeric() || character == '_')
    {
        return None;
    }
    let lowercase = candidate.to_ascii_lowercase();
    if lowercase.starts_with("eyj")
        || lowercase.starts_with("bearer")
        || REJECTED_PREFIXES
            .iter()
            .any(|prefix| lowercase.starts_with(prefix))
    {
        return None;
    }
    Some(candidate.to_owned())
}
