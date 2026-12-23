//! Google Gemini `generateContent` adapter.

use serde_json::{Value, json};

use super::{AttemptError, Completion, CompletionUsage, LlmClient, json_u64, scrub_with_secrets};

const GENERATE_CONTENT_SUFFIX: &str = ":generateContent";

pub(super) async fn complete_async(
    client: &LlmClient,
    prompt: &str,
) -> crate::error::Result<Completion> {
    let base_url = client.config.base_url.trim_end_matches('/');
    let model = client
        .config
        .model
        .strip_prefix("models/")
        .unwrap_or(&client.config.model);
    let endpoint = format!("{base_url}/models/{model}{GENERATE_CONTENT_SUFFIX}");
    let body = json!({
        "contents": [{
            "role": "user",
            "parts": [{ "text": prompt }],
        }],
    })
    .to_string();
    let http = client.client.clone();
    let api_key = client.config.api_key.expose_secret().to_owned();
    client
        .complete_with_retry_async(move |_attempt| {
            let http = http.clone();
            let endpoint = endpoint.clone();
            let api_key = api_key.clone();
            let body = body.clone();
            async move { send_once(&http, &endpoint, &api_key, &body).await }
        })
        .await
}

async fn send_once(
    http: &reqwest::Client,
    endpoint: &str,
    api_key: &str,
    body: &str,
) -> std::result::Result<Completion, AttemptError> {
    let response = http
        .post(endpoint)
        .header("x-goog-api-key", api_key)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(body.to_owned())
        .send()
        .await
        .map_err(AttemptError::Transport)?;
    let status = response.status();
    if !status.is_success() {
        let body = response.text().await.unwrap_or_default();
        return Err(AttemptError::Status {
            code: status.as_u16(),
            body: scrub_with_secrets(&body, &[api_key]),
        });
    }
    let raw = response.text().await.map_err(AttemptError::Transport)?;
    let document: Value = serde_json::from_str(&raw)
        .map_err(|error| AttemptError::InvalidResponse(error.to_string()))?;
    let content: String = document
        .pointer("/candidates/0/content/parts")
        .and_then(Value::as_array)
        .map(|parts| {
            parts
                .iter()
                .filter_map(|part| part.get("text").and_then(Value::as_str))
                .collect()
        })
        .unwrap_or_default();
    if content.trim().is_empty() {
        return Err(AttemptError::Empty);
    }
    let usage = parse_usage(document.get("usageMetadata"));
    Ok(Completion { content, usage })
}

fn parse_usage(usage: Option<&Value>) -> CompletionUsage {
    let Some(usage) = usage else {
        return CompletionUsage::default();
    };
    CompletionUsage {
        prompt_tokens: json_u64(usage.get("promptTokenCount")),
        completion_tokens: json_u64(usage.get("candidatesTokenCount")),
        cached_tokens: json_u64(usage.get("cachedContentTokenCount")),
        reasoning_tokens: json_u64(usage.get("thoughtsTokenCount")),
        cost_usd: None,
    }
}
