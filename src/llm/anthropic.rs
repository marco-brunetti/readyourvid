//! Anthropic Messages adapter.

use serde_json::{Value, json};

use super::{
    ANTHROPIC_VERSION, AttemptError, Completion, CompletionUsage, LlmClient, json_u64, positive,
    scrub_with_secrets,
};

const MESSAGES_PATH: &str = "/v1/messages";
const MAX_TOKENS: u64 = 8192;

pub(super) async fn complete_async(
    client: &LlmClient,
    prompt: &str,
) -> crate::error::Result<Completion> {
    let endpoint = format!(
        "{}{MESSAGES_PATH}",
        client.config.base_url.trim_end_matches('/')
    );
    let body = json!({
        "model": client.config.model,
        "max_tokens": MAX_TOKENS,
        "messages": [{ "role": "user", "content": prompt }],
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
        .header("x-api-key", api_key)
        .header("anthropic-version", ANTHROPIC_VERSION)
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
        .get("content")
        .and_then(Value::as_array)
        .map(|blocks| {
            blocks
                .iter()
                .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
                .filter_map(|block| block.get("text").and_then(Value::as_str))
                .collect()
        })
        .unwrap_or_default();
    if content.trim().is_empty() {
        return Err(AttemptError::Empty);
    }
    let usage = parse_usage(document.get("usage"));
    Ok(Completion { content, usage })
}

fn parse_usage(usage: Option<&Value>) -> CompletionUsage {
    let Some(usage) = usage else {
        return CompletionUsage::default();
    };
    let cache_creation_tokens = json_u64(usage.get("cache_creation_input_tokens"));
    let cache_read_tokens = json_u64(usage.get("cache_read_input_tokens"));
    // Anthropic reports cache creation and cache read tokens separately from `input_tokens`, so
    // add them to the prompt total; `cached_tokens` remains the cache-read subset.
    let prompt_tokens = json_u64(usage.get("input_tokens"))
        .saturating_add(cache_creation_tokens)
        .saturating_add(cache_read_tokens);
    CompletionUsage {
        prompt_tokens,
        completion_tokens: json_u64(usage.get("output_tokens")),
        cached_tokens: cache_read_tokens,
        reasoning_tokens: 0,
        cost_usd: positive(
            usage
                .get("cost")
                .or_else(|| usage.get("cost_usd"))
                .and_then(Value::as_f64),
        ),
    }
}
