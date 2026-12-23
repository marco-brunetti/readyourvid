//! Provider-aware LLM clients with bounded retries (decisions 20 and 26).
//!
//! The OpenAI-compatible Chat Completions path is used for generic endpoints, OpenRouter, and
//! OpenCode. ChatGPT uses the OpenAI Responses SSE API with OAuth credentials; Anthropic uses
//! Messages; Gemini uses `generateContent`. Transport failures, 429, and 5xx retry three times
//! with exponential backoff; other statuses fail immediately. Credentials only ever reach request
//! headers or protected local files; they are never logged or placed in an error.

mod anthropic;
mod chatgpt;
mod gemini;
mod models;

use std::future::Future;
use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::config::{ApiKey, Config, LlmConfig, LlmProvider};
use crate::error::{Error, Result};
use crate::oauth::OAuthEndpoints;
use crate::retry::{RetryPolicy, with_backoff};

pub use models::{
    ModelInfo, fetch_models_async, fetch_models_for_config_async,
    fetch_models_for_config_with_endpoints_async, fetch_models_for_provider_async,
    fetch_models_for_provider_with_endpoints_async, parse_model_list, parse_models_for_provider,
};

pub const LLM_ATTEMPTS: u32 = 3;
pub const LLM_BACKOFF: Duration = Duration::from_millis(500);
pub(crate) const ANTHROPIC_VERSION: &str = "2026-10-21";
const CHAT_COMPLETIONS_PATH: &str = "/chat/completions";
const CAPABILITIES_PATH: &str = "/models/capabilities";
const MAX_ERROR_BODY_CHARS: usize = 500;
const REDACTED: &str = "[redacted]";
/// The capability probe must never delay a run for long.
const CAPABILITY_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Token and cost accounting reported by one provider response.
///
/// Tokens default to zero when the provider omits them. `prompt_tokens` is the provider's input
/// total; providers such as Anthropic report cache creation and cache read tokens separately, so
/// the adapter adds them into `prompt_tokens` while keeping `cached_tokens` as the cached-read
/// subset. `cost_usd` is the provider's own price under the precedence allowance, then `cost`,
/// then `list_cost`; a missing or non-positive source stays `None` so the caller can fall back to
/// a catalogue estimate.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CompletionUsage {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub cached_tokens: u64,
    pub reasoning_tokens: u64,
    pub cost_usd: Option<f64>,
}

/// One provider reply: the assistant content plus its usage.
#[derive(Debug, Clone, PartialEq)]
pub struct Completion {
    pub content: String,
    pub usage: CompletionUsage,
}

/// One session id per client, derived from process and time so it needs no dependency.
fn new_session_id() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("readyourvid-{}-{nanos:x}", std::process::id())
}

/// Client for one configured provider endpoint.
#[derive(Debug, Clone)]
pub struct LlmClient {
    client: reqwest::Client,
    config: LlmConfig,
    provider: LlmProvider,
    oauth_credentials_path: Option<PathBuf>,
    oauth_endpoints: OAuthEndpoints,
    /// One id per client, shared by every call in a run. Sent as `x-opencode-session`, which
    /// OpenCode Go requires for routing and prompt caching.
    session_id: String,
}

impl LlmClient {
    /// Build an OpenAI-compatible client with the configured per-request timeout (decision 20).
    pub fn new(config: &LlmConfig, request_timeout: Duration) -> Result<Self> {
        Self::build(
            config.clone(),
            LlmProvider::OpenAiCompatible,
            None,
            OAuthEndpoints::default(),
            request_timeout,
        )
    }

    /// Build the provider-aware client selected by a loaded [`Config`].
    pub fn new_for_config(config: &Config) -> Result<Self> {
        Self::new_for_config_with_endpoints(config, OAuthEndpoints::default())
    }

    /// Build the provider-aware client with injectable OAuth endpoints for tests.
    pub fn new_for_config_with_endpoints(
        config: &Config,
        oauth_endpoints: OAuthEndpoints,
    ) -> Result<Self> {
        Self::build(
            config.llm.clone(),
            config.provider,
            config.oauth_credentials_path.clone(),
            oauth_endpoints,
            config.request_timeout,
        )
    }

    fn build(
        config: LlmConfig,
        provider: LlmProvider,
        oauth_credentials_path: Option<PathBuf>,
        oauth_endpoints: OAuthEndpoints,
        request_timeout: Duration,
    ) -> Result<Self> {
        let client = reqwest::Client::builder()
            .user_agent(concat!("readyourvid/", env!("CARGO_PKG_VERSION")))
            .timeout(request_timeout)
            .build()
            .map_err(|source| Error::LlmClient { source })?;
        Ok(Self {
            client,
            config,
            provider,
            oauth_credentials_path,
            oauth_endpoints,
            session_id: new_session_id(),
        })
    }

    /// Send one prompt and return the assistant content plus the provider's usage.
    pub async fn complete_async(&self, prompt: &str) -> Result<Completion> {
        match self.provider {
            LlmProvider::OpenAiCompatible | LlmProvider::OpenRouter | LlmProvider::OpenCode => {
                self.complete_chat_async(prompt).await
            }
            LlmProvider::ChatGpt => chatgpt::complete_async(self, prompt).await,
            LlmProvider::Anthropic => anthropic::complete_async(self, prompt).await,
            LlmProvider::Gemini => gemini::complete_async(self, prompt).await,
        }
    }

    async fn complete_chat_async(&self, prompt: &str) -> Result<Completion> {
        let endpoint = format!(
            "{}{CHAT_COMPLETIONS_PATH}",
            self.config.base_url.trim_end_matches('/')
        );
        let body = ChatRequest {
            model: &self.config.model,
            messages: vec![ChatMessage {
                role: "user",
                content: prompt,
            }],
            reasoning_effort: self.config.reasoning_effort.as_deref(),
        };
        let body_json =
            serde_json::to_string(&body).map_err(|source| Error::LlmRequestEncoding { source })?;

        let client = self.client.clone();
        let api_key = self.config.api_key.clone();
        let session_id = self.session_id.clone();
        self.complete_with_retry_async(move |_attempt| {
            let client = client.clone();
            let api_key = api_key.clone();
            let endpoint = endpoint.clone();
            let body = body_json.clone();
            let session_id = session_id.clone();
            async move { send_chat_once(&client, &endpoint, &api_key, &body, &session_id).await }
        })
        .await
    }

    /// Best-effort lookup of the configured model's context window.
    ///
    /// OpenAI-compatible endpoints are probed at `GET {base_url}/models/capabilities`; other
    /// providers read their model catalogue. Any failure, a missing route, or an absent model
    /// returns `None`; the caller keeps its configured budget and prints nothing alarming.
    pub async fn probe_context_length_async(&self) -> Option<u64> {
        match self.provider {
            LlmProvider::OpenAiCompatible | LlmProvider::OpenCode => {
                self.probe_capabilities_async().await
            }
            LlmProvider::ChatGpt
            | LlmProvider::OpenRouter
            | LlmProvider::Anthropic
            | LlmProvider::Gemini => {
                let secret = self.config.api_key.expose_secret();
                let api_key = (!secret.trim().is_empty()).then_some(secret);
                let models = models::fetch_models_for_provider_with_endpoints_async(
                    self.provider,
                    &self.config.base_url,
                    api_key,
                    self.oauth_credentials_path.as_deref(),
                    &self.oauth_endpoints,
                )
                .await;
                let wanted = if self.provider == LlmProvider::Gemini {
                    self.config
                        .model
                        .strip_prefix("models/")
                        .unwrap_or(&self.config.model)
                } else {
                    &self.config.model
                };
                models
                    .into_iter()
                    .find(|entry| entry.id == wanted)
                    .and_then(|entry| entry.context_length)
            }
        }
    }

    async fn probe_capabilities_async(&self) -> Option<u64> {
        let endpoint = format!(
            "{}{CAPABILITIES_PATH}",
            self.config.base_url.trim_end_matches('/')
        );
        let request = self
            .client
            .get(endpoint)
            .bearer_auth(self.config.api_key.expose_secret())
            .send();
        let response = tokio::time::timeout(CAPABILITY_PROBE_TIMEOUT, request)
            .await
            .ok()?
            .ok()?;
        if !response.status().is_success() {
            return None;
        }
        let body = tokio::time::timeout(CAPABILITY_PROBE_TIMEOUT, response.text())
            .await
            .ok()?
            .ok()?;
        let document: serde_json::Value = serde_json::from_str(&body).ok()?;
        context_length_for_model(&document, &self.config.model)
    }

    async fn complete_with_retry_async<F, Fut>(&self, mut attempt: F) -> Result<Completion>
    where
        F: FnMut(u32) -> Fut,
        Fut: Future<Output = std::result::Result<Completion, AttemptError>>,
    {
        let policy = RetryPolicy::new(LLM_ATTEMPTS, LLM_BACKOFF);
        let outcome = with_backoff(policy, AttemptError::is_retryable, move |attempt_no| {
            attempt(attempt_no)
        })
        .await;
        outcome.map_err(|failure| Error::LlmRequestFailed {
            attempts: failure.attempts,
            detail: failure.last.describe(self.provider),
        })
    }
}

/// Find the configured model's `context_length` in a capabilities document.
///
/// Accepts the common shapes: a map keyed by model id, a list under `data`, `models`, or
/// `capabilities`, or a single model object. Anything else returns `None`.
fn context_length_for_model(document: &serde_json::Value, model: &str) -> Option<u64> {
    if let Some(entry) = document.get(model)
        && let Some(length) = entry
            .get("context_length")
            .and_then(serde_json::Value::as_u64)
    {
        return Some(length);
    }

    for key in ["data", "models", "capabilities"] {
        let Some(serde_json::Value::Array(entries)) = document.get(key) else {
            continue;
        };
        for entry in entries {
            let id = entry
                .get("id")
                .or_else(|| entry.get("name"))
                .or_else(|| entry.get("model"))
                .and_then(serde_json::Value::as_str);
            if id == Some(model)
                && let Some(length) = entry
                    .get("context_length")
                    .and_then(serde_json::Value::as_u64)
            {
                return Some(length);
            }
        }
    }

    if document.get("id").and_then(serde_json::Value::as_str) == Some(model) {
        return document
            .get("context_length")
            .and_then(serde_json::Value::as_u64);
    }
    None
}

/// Estimated token count for a prompt (decision 7: characters divided by four).
///
/// This is a coarse guard, not a provider limit. `chars / 4` is reasonable for Latin text but
/// under-estimates CJK and other non-Latin scripts, where one character can cost more than one
/// token. The budget deliberately errs toward letting a prompt through, so a very large
/// non-Latin transcript can still exceed the provider's real limit.
pub fn estimate_tokens(text: &str) -> u64 {
    let characters = text.chars().count() as u64;
    characters.div_ceil(4)
}

/// Strip a leading and trailing Markdown code fence from model output.
pub fn strip_code_fences(raw: &str) -> &str {
    let text = raw.trim();
    let Some(rest) = text.strip_prefix("```") else {
        return text;
    };
    let body = rest.split_once('\n').map_or(rest, |(_, body)| body);
    body.trim()
        .strip_suffix("```")
        .unwrap_or_else(|| body.trim())
        .trim()
}

/// Extract the outermost JSON object or array from a model reply with fences or prose around it.
pub fn json_text(raw: &str) -> &str {
    let text = strip_code_fences(raw);
    let first = text.trim_start();
    let (open, close) = if first.starts_with('[') {
        ('[', ']')
    } else {
        ('{', '}')
    };
    let Some(start) = text.find(open) else {
        return text;
    };
    let Some(end) = text.rfind(close) else {
        return text;
    };
    if end < start {
        return text;
    }
    &text[start..=end]
}

async fn send_chat_once(
    client: &reqwest::Client,
    endpoint: &str,
    api_key: &ApiKey,
    body: &str,
    session_id: &str,
) -> std::result::Result<Completion, AttemptError> {
    let response = client
        .post(endpoint)
        .bearer_auth(api_key.expose_secret())
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .header("x-opencode-session", session_id)
        .body(body.to_owned())
        .send()
        .await
        .map_err(AttemptError::Transport)?;

    let status = response.status();
    if !status.is_success() {
        let body = response.text().await.unwrap_or_default();
        return Err(AttemptError::Status {
            code: status.as_u16(),
            body: scrub_with_secrets(&body, &[api_key.expose_secret()]),
        });
    }

    let raw = response.text().await.map_err(AttemptError::Transport)?;
    let parsed: ChatResponse = serde_json::from_str(&raw)
        .map_err(|error| AttemptError::InvalidResponse(error.to_string()))?;
    let content = parsed
        .choices
        .into_iter()
        .next()
        .and_then(|choice| choice.message.content)
        .unwrap_or_default();

    if content.trim().is_empty() {
        return Err(AttemptError::Empty);
    }
    let usage = parsed
        .usage
        .as_ref()
        .map(CompletionUsage::from_value)
        .unwrap_or_default();
    Ok(Completion { content, usage })
}

/// Scrub a provider error body: replace credentials, cap the length, and trim.
pub(crate) fn scrub_provider_body(text: &str) -> String {
    scrub_with_secrets(text, &[])
}

/// Scrub provider or OAuth error text, replacing known secret values before pattern redaction.
pub(crate) fn scrub_with_secrets(text: &str, secrets: &[&str]) -> String {
    let mut working = text.to_owned();
    for secret in secrets {
        if secret.len() >= 4 {
            working = working.replace(secret, REDACTED);
        }
    }
    truncate(&redact_secrets(&working))
}

/// Redact credential shapes a provider or proxy may echo in an error body.
///
/// Replaces `sk-` keys, `Bearer <token>`, JWT-shaped tokens, and Google API keys with
/// [`REDACTED`]. An `sk-` candidate must start on a token boundary and carry at least one key
/// character, so prose such as `task-force` or `disk-usage` is left alone. Applied before the
/// length cap so a secret is never truncated into a partial value that still leaks.
fn redact_secrets(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut output = String::with_capacity(text.len());
    let mut index = 0;

    while index < text.len() {
        if let Some(token_start) = bearer_token_start(bytes, index) {
            output.push_str(REDACTED);
            index = token_start;
            while index < bytes.len() && !bytes[index].is_ascii_whitespace() {
                index += 1;
            }
            continue;
        }

        if bytes[index..].starts_with(b"sk-") && is_key_boundary(bytes, index) {
            let mut end = index + 3;
            while end < bytes.len() && is_key_character(bytes[end]) {
                end += 1;
            }
            if end > index + 3 {
                output.push_str(REDACTED);
                index = end;
                continue;
            }
        }

        if (bytes[index..].starts_with(b"eyJ") || bytes[index..].starts_with(b"AIza"))
            && is_key_boundary(bytes, index)
        {
            let mut end = index;
            while end < bytes.len() && is_jwt_character(bytes[end]) {
                end += 1;
            }
            let candidate = &bytes[index..end];
            let is_jwt = bytes[index..].starts_with(b"eyJ")
                && candidate.len() >= 20
                && candidate.iter().filter(|&&byte| byte == b'.').count() >= 2;
            let is_google_key = bytes[index..].starts_with(b"AIza") && candidate.len() >= 20;
            if is_jwt || is_google_key {
                output.push_str(REDACTED);
                index = end;
                continue;
            }
        }

        let Some(character) = text[index..].chars().next() else {
            break;
        };
        output.push(character);
        index += character.len_utf8();
    }
    output
}

fn bearer_token_start(bytes: &[u8], index: usize) -> Option<usize> {
    const KEYWORD: &[u8] = b"Bearer";

    let keyword = bytes.get(index..index + KEYWORD.len())?;
    if !keyword.eq_ignore_ascii_case(KEYWORD) {
        return None;
    }

    let mut token_start = index + KEYWORD.len();
    let mut whitespace_count = 0;
    while token_start < bytes.len() && bytes[token_start].is_ascii_whitespace() {
        token_start += 1;
        whitespace_count += 1;
    }

    if whitespace_count == 0 || token_start >= bytes.len() {
        return None;
    }
    Some(token_start)
}

fn is_key_boundary(bytes: &[u8], index: usize) -> bool {
    match index.checked_sub(1) {
        Some(previous) => {
            !bytes[previous].is_ascii_alphanumeric()
                && bytes[previous] != b'_'
                && bytes[previous] != b'-'
        }
        None => true,
    }
}

fn is_key_character(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-'
}

fn is_jwt_character(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.')
}

fn truncate(text: &str) -> String {
    let mut truncated: String = text.chars().take(MAX_ERROR_BODY_CHARS).collect();
    if text.chars().count() > MAX_ERROR_BODY_CHARS {
        truncated.push_str("...");
    }
    truncated.trim().to_owned()
}

#[derive(Debug, Serialize)]
struct ChatRequest<'a> {
    model: &'a str,
    messages: Vec<ChatMessage<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_effort: Option<&'a str>,
}

#[derive(Debug, Serialize)]
struct ChatMessage<'a> {
    role: &'a str,
    content: &'a str,
}

#[derive(Debug, Deserialize)]
struct ChatResponse {
    choices: Vec<Choice>,
    /// Kept as raw JSON so a malformed or differently typed `usage` never fails a completion.
    #[serde(default)]
    usage: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct Choice {
    message: Message,
}

#[derive(Debug, Deserialize)]
struct Message {
    content: Option<String>,
}

impl CompletionUsage {
    /// Extract usage leniently from the provider's `usage` value.
    ///
    /// Nothing here can fail the completion: absent fields, strings, booleans, negative numbers,
    /// and non-integral token counts become zero; non-numeric or non-positive cost fields become
    /// `None`. Unknown keys and wrong-typed nested objects are ignored.
    fn from_value(value: &serde_json::Value) -> Self {
        let prompt_tokens = json_u64(value.get("prompt_tokens"));
        let completion_tokens = json_u64(value.get("completion_tokens"));
        let cached_tokens = json_u64(
            value
                .get("prompt_tokens_details")
                .and_then(|details| details.get("cached_tokens")),
        );
        let reasoning_tokens = json_u64(
            value
                .get("completion_tokens_details")
                .and_then(|details| details.get("reasoning_tokens")),
        );
        let allowance = value
            .get("opencode")
            .and_then(|opencode| opencode.get("allowance"))
            .and_then(serde_json::Value::as_f64);
        let cost = value.get("cost").and_then(serde_json::Value::as_f64);
        let list_cost = value
            .get("opencode")
            .and_then(|opencode| opencode.get("list_cost"))
            .and_then(serde_json::Value::as_f64);

        Self {
            prompt_tokens,
            completion_tokens,
            cached_tokens,
            reasoning_tokens,
            cost_usd: positive(allowance)
                .or_else(|| positive(cost))
                .or_else(|| positive(list_cost)),
        }
    }
}

pub(super) fn json_u64(value: Option<&serde_json::Value>) -> u64 {
    value
        .and_then(serde_json::Value::as_u64)
        .unwrap_or_default()
}

pub(super) fn positive(value: Option<f64>) -> Option<f64> {
    value.filter(|number| number.is_finite() && *number > 0.0)
}

pub(super) enum AttemptError {
    Transport(reqwest::Error),
    Status { code: u16, body: String },
    InvalidResponse(String),
    Empty,
    Provider { detail: String, retryable: bool },
}

impl AttemptError {
    pub(super) fn provider(detail: impl Into<String>, retryable: bool) -> Self {
        Self::Provider {
            detail: scrub_provider_body(&detail.into()),
            retryable,
        }
    }

    fn is_retryable(&self) -> bool {
        match self {
            Self::Transport(_) => true,
            Self::Status { code, .. } => *code == 429 || *code >= 500,
            Self::InvalidResponse(_) | Self::Empty => true,
            Self::Provider { retryable, .. } => *retryable,
        }
    }

    fn describe(self, provider: LlmProvider) -> String {
        match self {
            Self::Transport(error) => format!("request failed: {error}"),
            Self::Status { code, .. } if code == 401 || code == 403 => match provider {
                LlmProvider::ChatGpt => format!(
                    "HTTP {code}: authentication failed. Continue with ChatGPT in Settings on \
                     Android, or run `readyourvid serve` and open `/oauth/chatgpt/start` on loopback, \
                     then retry. The provider body is hidden to avoid leaking credentials."
                ),
                _ => format!(
                    "HTTP {code}: authentication failed, check `api_key` in the config file or \
                     READYOURVID_LLM_API_KEY. The provider body is hidden to avoid leaking credentials."
                ),
            },
            Self::Status { code, body } if body.is_empty() => {
                format!("HTTP {code} with an empty response body")
            }
            Self::Status { code, body } => format!("HTTP {code}: {body}"),
            Self::InvalidResponse(reason) => {
                format!("could not parse the provider response: {reason}")
            }
            Self::Empty => "the provider returned empty content".to_owned(),
            Self::Provider { detail, .. } => detail,
        }
    }
}
