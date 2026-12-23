//! OpenAI Responses adapter for Sign in with ChatGPT plan usage.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::error::{Error, Result};
use crate::oauth::{
    ChatGptCredentials, OAuthEndpoints, OAuthError, OAuthErrorKind,
    refresh_chatgpt_credentials_async,
};

use super::{AttemptError, Completion, CompletionUsage, LlmClient, json_u64, scrub_with_secrets};

const RESPONSES_PATH: &str = "/responses";

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

pub(super) async fn complete_async(client: &LlmClient, prompt: &str) -> Result<Completion> {
    let Some(path) = client.oauth_credentials_path.as_deref() else {
        return Err(Error::ChatGptNotConnected);
    };
    let access_token = access_token_async(&client.client, path, &client.oauth_endpoints).await?;
    let endpoint = format!(
        "{}{RESPONSES_PATH}",
        client.config.base_url.trim_end_matches('/')
    );
    let body = json!({
        "model": client.config.model,
        "input": [{ "role": "user", "content": prompt }],
        "store": false,
        "stream": true,
    })
    .to_string();
    let http = client.client.clone();
    let token = access_token.clone();
    client
        .complete_with_retry_async(move |_attempt| {
            let http = http.clone();
            let endpoint = endpoint.clone();
            let token = token.clone();
            let body = body.clone();
            async move { send_responses_once(&http, &endpoint, &token, &body).await }
        })
        .await
}

/// Load a usable ChatGPT access token, refreshing it under the shared lock when it has expired.
///
/// Inference and model-catalogue fetches both use this helper so cached credentials missing the
/// plan-usage scope fail before any provider request, and an expired token refreshes once across
/// clients and processes.
pub(super) async fn access_token_async(
    http: &reqwest::Client,
    credentials_path: &Path,
    endpoints: &OAuthEndpoints,
) -> Result<String> {
    let credentials = load_credentials(credentials_path)?;
    ensure_plan_scope(&credentials)?;
    if !credentials.needs_refresh(unix_now()) {
        return Ok(credentials.access_token);
    }
    let refreshed = refresh_chatgpt_credentials_async(http, credentials_path, endpoints)
        .await
        .map_err(map_oauth_error)?;
    ensure_plan_scope(&refreshed)?;
    Ok(refreshed.access_token)
}

fn load_credentials(path: &Path) -> Result<ChatGptCredentials> {
    let credentials = ChatGptCredentials::load(path).map_err(map_oauth_error)?;
    if !credentials.has_usable_tokens() {
        return Err(Error::ChatGptCredentialsUnreadable);
    }
    Ok(credentials)
}

fn ensure_plan_scope(credentials: &ChatGptCredentials) -> Result<()> {
    if credentials.has_plan_scope() {
        Ok(())
    } else {
        Err(Error::ChatGptMissingPlanScope)
    }
}

fn map_oauth_error(error: OAuthError) -> Error {
    match error.kind {
        OAuthErrorKind::NotConnected => Error::ChatGptNotConnected,
        OAuthErrorKind::InvalidCredentials => Error::ChatGptCredentialsUnreadable,
        _ => Error::ChatGptRefreshFailed {
            detail: error.detail,
        },
    }
}

async fn send_responses_once(
    http: &reqwest::Client,
    endpoint: &str,
    access_token: &str,
    body: &str,
) -> std::result::Result<Completion, AttemptError> {
    let response = http
        .post(endpoint)
        .bearer_auth(access_token)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .header(reqwest::header::ACCEPT, "text/event-stream")
        .body(body.to_owned())
        .send()
        .await
        .map_err(AttemptError::Transport)?;
    let status = response.status();
    if !status.is_success() {
        let body = response.text().await.unwrap_or_default();
        return Err(AttemptError::Status {
            code: status.as_u16(),
            body: scrub_with_secrets(&body, &[access_token]),
        });
    }
    let raw = response.text().await.map_err(AttemptError::Transport)?;
    parse_sse_completion(&raw, access_token)
}

fn parse_sse_completion(
    raw: &str,
    access_token: &str,
) -> std::result::Result<Completion, AttemptError> {
    let mut content = String::new();
    let mut completed = false;
    let mut usage = CompletionUsage::default();
    let mut failure: Option<String> = None;
    let mut saw_data = false;

    for line in raw.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() || line.starts_with(':') {
            continue;
        }
        let Some(data) = line.strip_prefix("data:") else {
            continue;
        };
        saw_data = true;
        let data = data.trim_start();
        if data.is_empty() || data == "[DONE]" {
            continue;
        }
        let Ok(event) = serde_json::from_str::<Value>(data) else {
            return Err(AttemptError::InvalidResponse(
                "stream event was not valid JSON".to_owned(),
            ));
        };
        let event_type = event.get("type").and_then(Value::as_str).unwrap_or("");
        if let Some(error_value) = event.get("error").filter(|value| !value.is_null()) {
            failure = Some(describe_provider_error(Some(error_value), None));
            continue;
        }
        match event_type {
            "response.output_text.delta" => {
                if let Some(delta) = event.get("delta").and_then(Value::as_str) {
                    content.push_str(delta);
                }
            }
            "response.completed" => {
                let response = event.get("response");
                if let Some(error_value) = response
                    .and_then(|response| response.get("error"))
                    .filter(|value| !value.is_null())
                {
                    failure = Some(describe_provider_error(Some(error_value), None));
                    continue;
                }
                completed = true;
                let usage_value = response
                    .and_then(|response| response.get("usage"))
                    .or_else(|| event.get("usage"));
                usage = parse_responses_usage(usage_value);
                if content.trim().is_empty()
                    && let Some(text) = response.and_then(extract_output_text)
                {
                    content = text;
                }
            }
            "response.failed" => {
                let response = event.get("response");
                let error_value = response
                    .and_then(|response| response.get("error"))
                    .filter(|value| !value.is_null());
                let reason = response
                    .and_then(|response| response.pointer("/incomplete_details/reason"))
                    .or_else(|| event.pointer("/incomplete_details/reason"))
                    .and_then(Value::as_str);
                failure = Some(describe_provider_error(error_value, reason));
            }
            "response.incomplete" => {
                let reason = event
                    .pointer("/response/incomplete_details/reason")
                    .or_else(|| event.pointer("/incomplete_details/reason"))
                    .and_then(Value::as_str)
                    .unwrap_or("the response ended before completion");
                failure = Some(format!("ChatGPT response incomplete: {reason}"));
            }
            "error" => {
                let error_value = event.get("error").or(Some(&event));
                failure = Some(describe_provider_error(error_value, None));
            }
            _ => {}
        }
    }

    if let Some(detail) = failure {
        let safe = scrub_with_secrets(&detail, &[access_token]);
        return Err(AttemptError::provider(safe, false));
    }
    if !saw_data
        && let Ok(value) = serde_json::from_str::<Value>(raw.trim())
        && let Some(error_value) = value.get("error").filter(|value| !value.is_null())
    {
        let detail = describe_provider_error(Some(error_value), None);
        let safe = scrub_with_secrets(&detail, &[access_token]);
        return Err(AttemptError::provider(safe, false));
    }
    if !completed {
        return Err(AttemptError::InvalidResponse(
            "stream ended before response.completed".to_owned(),
        ));
    }
    if content.trim().is_empty() {
        return Err(AttemptError::Empty);
    }
    Ok(Completion { content, usage })
}

fn describe_provider_error(error: Option<&Value>, fallback_reason: Option<&str>) -> String {
    let (code, message) = match error {
        Some(Value::String(text)) => (None, Some(text.trim())),
        Some(value) => {
            let code = value
                .get("code")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|code| !code.is_empty());
            let message = value
                .get("message")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|message| !message.is_empty());
            (code, message)
        }
        None => (None, None),
    };
    match (code, message, fallback_reason) {
        (Some(code), Some(message), _) => format!("ChatGPT error `{code}`: {message}"),
        (Some(code), None, _) => format!("ChatGPT error: {code}"),
        (None, Some(message), _) => message.to_owned(),
        (None, None, Some(reason)) => format!("ChatGPT error: {reason}"),
        (None, None, None) => "ChatGPT reported a failed response".to_owned(),
    }
}

fn parse_responses_usage(usage: Option<&Value>) -> CompletionUsage {
    let Some(usage) = usage else {
        return CompletionUsage::default();
    };
    let prompt_tokens = json_u64(usage.get("input_tokens"));
    let completion_tokens = json_u64(usage.get("output_tokens"));
    let cached_tokens = json_u64(
        usage
            .get("input_tokens_details")
            .and_then(|details| details.get("cached_tokens")),
    );
    let reasoning_tokens = json_u64(
        usage
            .get("output_tokens_details")
            .and_then(|details| details.get("reasoning_tokens")),
    );
    CompletionUsage {
        prompt_tokens,
        completion_tokens,
        cached_tokens,
        reasoning_tokens,
        cost_usd: None,
    }
}

fn extract_output_text(response: &Value) -> Option<String> {
    let items = response.get("output")?.as_array()?;
    let mut text = String::new();
    for item in items {
        let Some(parts) = item.get("content").and_then(Value::as_array) else {
            continue;
        };
        for part in parts {
            if let Some(piece) = part.get("text").and_then(Value::as_str) {
                text.push_str(piece);
            }
        }
    }
    (!text.trim().is_empty()).then_some(text)
}
