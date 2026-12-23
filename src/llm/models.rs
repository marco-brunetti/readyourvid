//! Provider-aware model catalogue parsing and best-effort fetching.
//!
//! A catalogue is informational: failures, oversized bodies, too many entries, or malformed JSON
//! yield an empty list and never fail a run or block server startup.

use std::path::Path;
use std::time::Duration;

use serde::Serialize;
use serde_json::Value;

use crate::config::{ApiKey, Config, LlmProvider};
use crate::oauth::OAuthEndpoints;

const MODELS_PATH: &str = "/models";
const ANTHROPIC_MODELS_PATH: &str = "/v1/models?limit=1000";
const GEMINI_MODELS_PATH: &str = "/models?pageSize=1000";
/// The catalogue is informational, so a slow endpoint must not stall the CLI.
const MODEL_LIST_TIMEOUT: Duration = Duration::from_secs(5);
/// Bound the catalogue response so a hostile or broken endpoint cannot exhaust memory.
const MAX_MODEL_LIST_BYTES: usize = 4 * 1024 * 1024;
/// A catalogue larger than this is treated as unusable rather than truncated.
const MAX_MODEL_LIST_ENTRIES: usize = 500;
/// OpenRouter publishes a catalogue of several hundred models, so it gets a higher bound.
const MAX_OPENROUTER_MODEL_LIST_ENTRIES: usize = 2000;

/// One entry from a provider model catalogue.
///
/// Every field except `id` is optional: providers omit different metadata, and a missing value is
/// represented as `None` rather than zero so callers can omit it from display.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ModelInfo {
    pub id: String,
    pub name: Option<String>,
    pub context_length: Option<u64>,
    pub output_limit: Option<u64>,
    pub input_price: Option<f64>,
    pub output_price: Option<f64>,
}

/// Fetch `GET {base_url}/models` for the legacy OpenAI-compatible path under a short timeout.
///
/// Any failure, a non-success status, a body over `MAX_MODEL_LIST_BYTES`, a catalogue over
/// `MAX_MODEL_LIST_ENTRIES`, or unparseable JSON yields an empty list; the fetch is informational
/// and never blocks a run. When `api_key` is present it is sent as Bearer auth; a missing key is
/// allowed so a public catalogue works without credentials.
pub async fn fetch_models_async(base_url: &str, api_key: Option<&ApiKey>) -> Vec<ModelInfo> {
    fetch_models_for_provider_async(
        LlmProvider::OpenAiCompatible,
        base_url,
        api_key.map(ApiKey::expose_secret),
        None,
    )
    .await
}

/// Fetch the configured provider's model catalogue with the credentials that provider needs.
///
/// This is best effort: missing ChatGPT credentials, a failed request, or a malformed response
/// yields an empty list.
pub async fn fetch_models_for_config_async(config: &Config) -> Vec<ModelInfo> {
    fetch_models_for_config_with_endpoints_async(config, &OAuthEndpoints::default()).await
}

/// Fetch the configured provider's catalogue using injectable OAuth endpoints.
pub async fn fetch_models_for_config_with_endpoints_async(
    config: &Config,
    endpoints: &OAuthEndpoints,
) -> Vec<ModelInfo> {
    let secret = config.llm.api_key.expose_secret();
    let api_key = (!secret.trim().is_empty()).then_some(secret);
    fetch_models_for_provider_with_endpoints_async(
        config.provider,
        &config.llm.base_url,
        api_key,
        config.oauth_credentials_path.as_deref(),
        endpoints,
    )
    .await
}

/// Fetch and normalize a model catalogue for one provider.
///
/// `api_key` is used by providers with API-key auth. `oauth_credentials_path` is used only by
/// ChatGPT; when it is absent or unreadable the fetch yields an empty list.
pub async fn fetch_models_for_provider_async(
    provider: LlmProvider,
    base_url: &str,
    api_key: Option<&str>,
    oauth_credentials_path: Option<&Path>,
) -> Vec<ModelInfo> {
    fetch_models_for_provider_with_endpoints_async(
        provider,
        base_url,
        api_key,
        oauth_credentials_path,
        &OAuthEndpoints::default(),
    )
    .await
}

/// Fetch and normalize a model catalogue for one provider using injectable OAuth endpoints.
///
/// ChatGPT credentials refresh through the shared lock/refresh helper; any credential or network
/// failure yields an empty list so the catalogue never blocks a run or server startup.
pub async fn fetch_models_for_provider_with_endpoints_async(
    provider: LlmProvider,
    base_url: &str,
    api_key: Option<&str>,
    oauth_credentials_path: Option<&Path>,
    endpoints: &OAuthEndpoints,
) -> Vec<ModelInfo> {
    let Ok(client) = reqwest::Client::builder()
        .user_agent(concat!("readyourvid/", env!("CARGO_PKG_VERSION")))
        .timeout(MODEL_LIST_TIMEOUT)
        .build()
    else {
        return Vec::new();
    };
    let normalized = base_url.trim_end_matches('/');
    let endpoint = match provider {
        LlmProvider::Anthropic => format!("{normalized}{ANTHROPIC_MODELS_PATH}"),
        LlmProvider::Gemini => format!("{normalized}{GEMINI_MODELS_PATH}"),
        _ => format!("{normalized}{MODELS_PATH}"),
    };
    let mut request = client.get(endpoint);
    match provider {
        LlmProvider::OpenAiCompatible | LlmProvider::OpenRouter | LlmProvider::OpenCode => {
            if let Some(key) = api_key.filter(|key| !key.trim().is_empty()) {
                request = request.bearer_auth(key);
            }
        }
        LlmProvider::ChatGpt => {
            let Some(path) = oauth_credentials_path else {
                return Vec::new();
            };
            let Ok(access_token) =
                super::chatgpt::access_token_async(&client, path, endpoints).await
            else {
                return Vec::new();
            };
            request = request.bearer_auth(access_token);
        }
        LlmProvider::Anthropic => {
            if let Some(key) = api_key.filter(|key| !key.trim().is_empty()) {
                request = request.header("x-api-key", key);
            }
            request = request.header("anthropic-version", super::ANTHROPIC_VERSION);
        }
        LlmProvider::Gemini => {
            if let Some(key) = api_key.filter(|key| !key.trim().is_empty()) {
                request = request.header("x-goog-api-key", key);
            }
        }
    }
    let Some(document) = fetch_bounded_json(request).await else {
        return Vec::new();
    };
    parse_models_for_provider(provider, &document)
}

async fn fetch_bounded_json(request: reqwest::RequestBuilder) -> Option<Value> {
    let Ok(mut response) = request.send().await else {
        return None;
    };
    if !response.status().is_success() {
        return None;
    }
    if response
        .content_length()
        .is_some_and(|length| length > MAX_MODEL_LIST_BYTES as u64)
    {
        return None;
    }
    let mut body = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                if body.len() + chunk.len() > MAX_MODEL_LIST_BYTES {
                    return None;
                }
                body.extend_from_slice(&chunk);
            }
            Ok(None) => break,
            Err(_) => return None,
        }
    }
    serde_json::from_slice(&body).ok()
}

/// Parse a model catalogue document into typed entries using the provider's native shape.
pub fn parse_models_for_provider(provider: LlmProvider, document: &Value) -> Vec<ModelInfo> {
    match provider {
        LlmProvider::OpenRouter => {
            parse_model_list_with_cap(document, MAX_OPENROUTER_MODEL_LIST_ENTRIES)
        }
        LlmProvider::OpenAiCompatible | LlmProvider::OpenCode => {
            parse_model_list_with_cap(document, MAX_MODEL_LIST_ENTRIES)
        }
        LlmProvider::ChatGpt => parse_chatgpt_model_list(document),
        LlmProvider::Anthropic => parse_anthropic_model_list(document),
        LlmProvider::Gemini => parse_gemini_model_list(document),
    }
}

/// Parse a model catalogue document into typed entries, skipping entries without an id.
///
/// Accepts a `data` array (the OpenAI shape), a `models` array, or a bare array. Each entry may
/// carry the flat `context_length` style or the nested `limit.context`, `limit.output`,
/// `cost.text.input.price`, and `cost.text.output.price` fields seen on OpenCode Go, plus the
/// `pricing.prompt` and `pricing.completion` per-token strings OpenRouter returns.
pub fn parse_model_list(document: &Value) -> Vec<ModelInfo> {
    parse_model_list_with_cap(document, MAX_MODEL_LIST_ENTRIES)
}

fn parse_model_list_with_cap(document: &Value, max_entries: usize) -> Vec<ModelInfo> {
    let entries = document
        .get("data")
        .and_then(Value::as_array)
        .or_else(|| document.get("models").and_then(Value::as_array))
        .or_else(|| document.as_array());
    let Some(entries) = entries else {
        return Vec::new();
    };
    if entries.len() > max_entries {
        return Vec::new();
    }
    entries.iter().filter_map(parse_model_entry).collect()
}

fn parse_model_entry(entry: &Value) -> Option<ModelInfo> {
    let id = entry
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())?
        .to_owned();
    let name = entry
        .get("name")
        .or_else(|| entry.get("display_name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned);
    Some(ModelInfo {
        id,
        name,
        context_length: pointer_u64(entry, "/limit/context")
            .or_else(|| pointer_u64(entry, "/context_length"))
            .or_else(|| pointer_u64(entry, "/top_provider/context_length")),
        output_limit: pointer_u64(entry, "/limit/output")
            .or_else(|| pointer_u64(entry, "/max_output_tokens"))
            .or_else(|| pointer_u64(entry, "/top_provider/max_completion_tokens")),
        input_price: pointer_price(entry, "/cost/text/input/price")
            .or_else(|| pricing_price_per_million(entry, "/pricing/prompt")),
        output_price: pointer_price(entry, "/cost/text/output/price")
            .or_else(|| pricing_price_per_million(entry, "/pricing/completion")),
    })
}

fn parse_chatgpt_model_list(document: &Value) -> Vec<ModelInfo> {
    let entries = document
        .get("models")
        .and_then(Value::as_array)
        .or_else(|| document.get("data").and_then(Value::as_array))
        .or_else(|| document.as_array());
    let Some(entries) = entries else {
        return Vec::new();
    };
    if entries.len() > MAX_MODEL_LIST_ENTRIES {
        return Vec::new();
    }
    entries
        .iter()
        .filter_map(parse_chatgpt_model_entry)
        .collect()
}

fn parse_chatgpt_model_entry(entry: &Value) -> Option<ModelInfo> {
    let id = entry
        .get("slug")
        .or_else(|| entry.get("id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())?
        .to_owned();
    if entry.get("visibility").and_then(Value::as_str) != Some("list") {
        return None;
    }
    let name = entry
        .get("display_name")
        .or_else(|| entry.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned);
    Some(ModelInfo {
        id,
        name,
        context_length: pointer_u64(entry, "/context_length")
            .or_else(|| pointer_u64(entry, "/context_window"))
            .or_else(|| pointer_u64(entry, "/max_context_tokens")),
        output_limit: pointer_u64(entry, "/max_output_tokens")
            .or_else(|| pointer_u64(entry, "/output_token_limit")),
        input_price: None,
        output_price: None,
    })
}

fn parse_anthropic_model_list(document: &Value) -> Vec<ModelInfo> {
    let entries = document
        .get("data")
        .and_then(Value::as_array)
        .or_else(|| document.get("models").and_then(Value::as_array))
        .or_else(|| document.as_array());
    let Some(entries) = entries else {
        return Vec::new();
    };
    if entries.len() > MAX_MODEL_LIST_ENTRIES {
        return Vec::new();
    }
    entries
        .iter()
        .filter_map(parse_anthropic_model_entry)
        .collect()
}

fn parse_anthropic_model_entry(entry: &Value) -> Option<ModelInfo> {
    let id = entry
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())?
        .to_owned();
    let name = entry
        .get("display_name")
        .or_else(|| entry.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned);
    Some(ModelInfo {
        id,
        name,
        context_length: pointer_u64(entry, "/context_length")
            .or_else(|| pointer_u64(entry, "/max_input_tokens"))
            .or_else(|| pointer_u64(entry, "/input_token_limit"))
            .or_else(|| pointer_u64(entry, "/context_window")),
        output_limit: pointer_u64(entry, "/max_output_tokens")
            .or_else(|| pointer_u64(entry, "/output_token_limit"))
            .or_else(|| pointer_u64(entry, "/max_tokens"))
            .or_else(|| pointer_u64(entry, "/limit/output")),
        input_price: None,
        output_price: None,
    })
}

fn parse_gemini_model_list(document: &Value) -> Vec<ModelInfo> {
    let entries = document
        .get("models")
        .and_then(Value::as_array)
        .or_else(|| document.as_array());
    let Some(entries) = entries else {
        return Vec::new();
    };
    if entries.len() > MAX_MODEL_LIST_ENTRIES {
        return Vec::new();
    }
    entries
        .iter()
        .filter_map(parse_gemini_model_entry)
        .collect()
}

fn parse_gemini_model_entry(entry: &Value) -> Option<ModelInfo> {
    let raw_name = entry.get("name").and_then(Value::as_str)?.trim();
    let id = raw_name.strip_prefix("models/").unwrap_or(raw_name).trim();
    if id.is_empty() {
        return None;
    }
    if let Some(methods) = entry
        .get("supportedGenerationMethods")
        .and_then(Value::as_array)
        && !methods
            .iter()
            .filter_map(Value::as_str)
            .any(|method| method == "generateContent")
    {
        return None;
    }
    let name = entry
        .get("displayName")
        .or_else(|| entry.get("display_name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned);
    Some(ModelInfo {
        id: id.to_owned(),
        name,
        context_length: pointer_u64(entry, "/inputTokenLimit")
            .or_else(|| pointer_u64(entry, "/context_length")),
        output_limit: pointer_u64(entry, "/outputTokenLimit")
            .or_else(|| pointer_u64(entry, "/output_token_limit")),
        input_price: None,
        output_price: None,
    })
}

fn pointer_u64(entry: &Value, pointer: &str) -> Option<u64> {
    let value = entry.pointer(pointer)?;
    value.as_u64().or_else(|| {
        value
            .as_f64()
            .filter(|number| number.is_finite() && *number >= 0.0 && number.fract() == 0.0)
            .map(|number| number as u64)
    })
}

fn pointer_price(entry: &Value, pointer: &str) -> Option<f64> {
    entry
        .pointer(pointer)?
        .as_f64()
        .filter(|price| price.is_finite() && *price >= 0.0)
}

fn pricing_price_per_million(entry: &Value, pointer: &str) -> Option<f64> {
    let value = entry.pointer(pointer)?;
    let per_token = match value {
        Value::Number(number) => number.as_f64()?,
        Value::String(text) => text.trim().parse::<f64>().ok()?,
        _ => return None,
    };
    let per_million = per_token * 1_000_000.0;
    (per_million.is_finite() && per_million >= 0.0).then_some(per_million)
}
