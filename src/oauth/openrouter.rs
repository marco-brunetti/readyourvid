//! OpenRouter OAuth PKCE flow that stores the returned API key in the config.

use std::path::Path;

use axum::http::StatusCode;
use serde_json::Value;

use crate::config::{self, LlmProvider};
use crate::llm::{ModelInfo, parse_models_for_provider};

use super::crypto::{generate_pkce, generate_random_token};
use super::pages::html_page;
use super::state::{OAuthStateStore, PendingFlow, PendingOpenRouter};
use super::{
    MAX_OAUTH_RESPONSE_BYTES, OAuthEndpoints, OAuthError, OAuthErrorKind, OAuthResult,
    OPENROUTER_CONNECT_HINT, build_query, error_page, oauth_http_client, parse_query, query_value,
    read_text_bounded, safe_provider_error_code,
};

const OPENROUTER_CALLBACK_PATH: &str = "/oauth/openrouter/callback";
const OPENROUTER_DEFAULT_MODEL: &str = "openrouter/auto";
const OPENROUTER_KEY_LABEL: &str = "readyourvid";
const OPENROUTER_API_BASE: &str = "https://openrouter.ai/api/v1";

/// Build the OpenRouter authorization redirect URL with a PKCE S256 challenge.
pub fn build_openrouter_authorize_url(
    endpoints: &OAuthEndpoints,
    callback_url: &str,
    state: &str,
    code_challenge: &str,
) -> String {
    format!(
        "{}?{}",
        endpoints.openrouter_authorize_url(),
        build_query(&[
            ("callback_url", callback_url),
            ("code_challenge", code_challenge),
            ("code_challenge_method", "S256"),
            ("state", state),
            ("key_label", OPENROUTER_KEY_LABEL),
        ])
    )
}

/// Exchange an authorization code for an OpenRouter API key.
pub async fn exchange_openrouter_code_async(
    endpoints: &OAuthEndpoints,
    code: &str,
    code_verifier: &str,
) -> Result<String, OAuthError> {
    let client = oauth_http_client()?;
    let body = serde_json::json!({
        "code": code,
        "code_verifier": code_verifier,
        "code_challenge_method": "S256",
    });
    let response = client
        .post(endpoints.openrouter_token_url())
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .header(reqwest::header::ACCEPT, "application/json")
        .body(body.to_string())
        .send()
        .await
        .map_err(|_| {
            OAuthError::new(
                OAuthErrorKind::ExchangeFailed,
                "could not reach the OpenRouter token endpoint",
            )
        })?;
    let status = response.status();
    let text = read_text_bounded(response, MAX_OAUTH_RESPONSE_BYTES).await?;
    if !status.is_success() {
        let detail = match safe_provider_error_code(&text) {
            Some(code) => format!(
                "OpenRouter authorization failed (HTTP {}, `{code}`)",
                status.as_u16()
            ),
            None => format!("OpenRouter authorization failed (HTTP {})", status.as_u16()),
        };
        return Err(OAuthError::new(OAuthErrorKind::ExchangeFailed, detail));
    }
    let document: Value = serde_json::from_str(&text).map_err(|_| {
        OAuthError::new(
            OAuthErrorKind::ExchangeFailed,
            "the OpenRouter token response was not valid JSON",
        )
    })?;
    document
        .get("key")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|key| !key.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| {
            OAuthError::new(
                OAuthErrorKind::ExchangeFailed,
                "the OpenRouter token response did not include an API key",
            )
        })
}

/// Fetch OpenRouter's model list with the returned key; failures yield an empty list.
pub async fn fetch_openrouter_models_async(
    endpoints: &OAuthEndpoints,
    api_key: &str,
) -> Vec<ModelInfo> {
    let Ok(client) = oauth_http_client() else {
        return Vec::new();
    };
    let Ok(response) = client
        .get(endpoints.openrouter_models_url())
        .bearer_auth(api_key)
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .await
    else {
        return Vec::new();
    };
    if !response.status().is_success() {
        return Vec::new();
    }
    let Ok(text) = read_text_bounded(response, MAX_OAUTH_RESPONSE_BYTES).await else {
        return Vec::new();
    };
    let Ok(document) = serde_json::from_str::<Value>(&text) else {
        return Vec::new();
    };
    parse_models_for_provider(LlmProvider::OpenRouter, &document)
}

/// Choose `openrouter/auto` when present, otherwise the first listed model, otherwise auto.
pub async fn choose_openrouter_model_async(endpoints: &OAuthEndpoints, api_key: &str) -> String {
    let models = fetch_openrouter_models_async(endpoints, api_key).await;
    if models
        .iter()
        .any(|model| model.id == OPENROUTER_DEFAULT_MODEL)
    {
        return OPENROUTER_DEFAULT_MODEL.to_owned();
    }
    models
        .into_iter()
        .next()
        .map(|model| model.id)
        .unwrap_or_else(|| OPENROUTER_DEFAULT_MODEL.to_owned())
}

/// Start an OpenRouter sign-in with a PKCE challenge and local callback URL.
pub async fn start_openrouter_async(
    store: &OAuthStateStore,
    config_path: Option<&Path>,
    port: u16,
    endpoints: &OAuthEndpoints,
) -> OAuthResult {
    let Some(config_path) = config_path else {
        return error_page(
            StatusCode::BAD_REQUEST,
            "OpenRouter sign-in needs a config file path. Save one in Settings on Android, or run \
             `readyourvid serve --config <path>` and open `/oauth/openrouter/start` on loopback.",
        );
    };
    let Ok(pkce) = generate_pkce() else {
        return error_page(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not prepare secure sign-in parameters. Return to readyourvid and try again.",
        );
    };
    let Ok(state) = generate_random_token(32) else {
        return error_page(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not prepare secure sign-in parameters. Return to readyourvid and try again.",
        );
    };
    let callback_url = format!("http://127.0.0.1:{port}{OPENROUTER_CALLBACK_PATH}");
    let authorize_url =
        build_openrouter_authorize_url(endpoints, &callback_url, &state, &pkce.challenge);
    let pending = PendingOpenRouter {
        code_verifier: pkce.verifier,
        config_path: config_path.to_path_buf(),
    };
    if !store.insert(state, PendingFlow::OpenRouter(pending)) {
        return error_page(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not start the sign-in attempt. Return to readyourvid and try again.",
        );
    }
    OAuthResult::redirect(authorize_url)
}

/// Complete an OpenRouter sign-in: exchange the code and store the key in the config.
pub async fn callback_openrouter_async(
    store: &OAuthStateStore,
    raw_query: &str,
    endpoints: &OAuthEndpoints,
) -> OAuthResult {
    let pairs = match parse_query(raw_query) {
        Ok(pairs) => pairs,
        Err(()) => {
            return error_page(
                StatusCode::BAD_REQUEST,
                format!("Sign-in parameters are not valid. {OPENROUTER_CONNECT_HINT}"),
            );
        }
    };
    let Some(state) = query_value(&pairs, "state").filter(|value| !value.trim().is_empty()) else {
        return error_page(
            StatusCode::BAD_REQUEST,
            format!("The sign-in session is missing or expired. {OPENROUTER_CONNECT_HINT}"),
        );
    };
    let pending = match store.take(&state) {
        Some(PendingFlow::OpenRouter(pending)) => pending,
        _ => {
            return error_page(
                StatusCode::BAD_REQUEST,
                format!("The sign-in session is missing or expired. {OPENROUTER_CONNECT_HINT}"),
            );
        }
    };
    if let Some(error) = query_value(&pairs, "error") {
        let message = if error == "access_denied" {
            format!("OpenRouter sign-in was cancelled (access denied). {OPENROUTER_CONNECT_HINT}")
        } else {
            format!("OpenRouter sign-in did not complete. {OPENROUTER_CONNECT_HINT}")
        };
        return error_page(StatusCode::BAD_REQUEST, message);
    }
    let Some(code) = query_value(&pairs, "code").filter(|value| !value.trim().is_empty()) else {
        return error_page(
            StatusCode::BAD_REQUEST,
            format!("OpenRouter did not return an authorization code. {OPENROUTER_CONNECT_HINT}"),
        );
    };
    let api_key =
        match exchange_openrouter_code_async(endpoints, &code, &pending.code_verifier).await {
            Ok(key) => key,
            Err(error) => {
                return error_page(
                    StatusCode::BAD_GATEWAY,
                    format!(
                        "OpenRouter sign-in failed: {}. {OPENROUTER_CONNECT_HINT}",
                        error.detail
                    ),
                );
            }
        };
    let model = choose_openrouter_model_async(endpoints, &api_key).await;
    if let Err(error) = config::write_provider_config(
        &pending.config_path,
        LlmProvider::OpenRouter,
        OPENROUTER_API_BASE,
        &model,
        Some(&api_key),
    ) {
        return error_page(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!(
                "Could not update the readyourvid config: {}. Fix the config path and try again.",
                error.browser_message()
            ),
        );
    }
    OAuthResult::page(
        StatusCode::OK,
        html_page(
            "OpenRouter connected",
            &format!(
                "OpenRouter is connected. Your default model is {model}. You can return to readyourvid."
            ),
        ),
    )
}
