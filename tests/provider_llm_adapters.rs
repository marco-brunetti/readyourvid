//! Provider adapters: Anthropic Messages, Gemini generateContent, and ChatGPT Responses SSE.

mod common;

use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use common::{ConcurrentMockServer, MockServer, TempDir, readyourvid_command, write_file};
use readyourvid::config::{ApiKey, Config, LlmConfig, LlmProvider, ProposeStructure};
use readyourvid::error::Error;
use readyourvid::llm::{
    LlmClient, fetch_models_for_config_async, fetch_models_for_config_with_endpoints_async,
    fetch_models_for_provider_with_endpoints_async, parse_model_list, parse_models_for_provider,
};
use readyourvid::oauth::{ChatGptCredentials, OAuthEndpoints};
use serde_json::{Value, json};

fn now_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

fn base_config(provider: LlmProvider, base_url: String, model: &str, key: &str) -> Config {
    Config {
        llm: LlmConfig {
            base_url,
            model: model.to_owned(),
            api_key: ApiKey::new(key),
            reasoning_effort: None,
        },
        request_timeout: Duration::from_secs(5),
        context_budget_tokens: 100_000,
        section_concurrency: 3,
        propose_structure: ProposeStructure::Auto,
        provider,
        oauth_credentials_path: None,
    }
}

fn chatgpt_config(base_url: String, auth_path: Option<PathBuf>, model: &str) -> Config {
    Config {
        llm: LlmConfig {
            base_url,
            model: model.to_owned(),
            api_key: ApiKey::new(""),
            reasoning_effort: None,
        },
        request_timeout: Duration::from_secs(5),
        context_budget_tokens: 100_000,
        section_concurrency: 3,
        propose_structure: ProposeStructure::Auto,
        provider: LlmProvider::ChatGpt,
        oauth_credentials_path: auth_path,
    }
}

fn client_for(config: &Config) -> LlmClient {
    LlmClient::new_for_config(config).expect("build LLM client")
}

fn client_with_endpoints(config: &Config, endpoints: OAuthEndpoints) -> LlmClient {
    LlmClient::new_for_config_with_endpoints(config, endpoints).expect("build LLM client")
}

fn credentials_with_tokens(access: &str, refresh: &str, expires_at: u64) -> ChatGptCredentials {
    ChatGptCredentials {
        client_id: "oaiapp_test_client".to_owned(),
        ext_agent_host_id: "urn:uuid:11111111-1111-4111-8111-111111111111".to_owned(),
        subject: Some("user-123".to_owned()),
        email: Some("user@example.test".to_owned()),
        id_token: "old-id-token".to_owned(),
        access_token: access.to_owned(),
        refresh_token: refresh.to_owned(),
        token_type: "Bearer".to_owned(),
        expires_at,
        scopes: vec!["openid".to_owned(), "chatgpt.tokens.use.direct".to_owned()],
        saved_at: 1,
    }
}

fn save_credentials(path: &Path, credentials: &ChatGptCredentials) {
    credentials.save(path).expect("save test credentials");
}

fn fresh_credentials(path: &Path, access: &str, refresh: &str) {
    save_credentials(
        path,
        &credentials_with_tokens(access, refresh, now_seconds() + 3600),
    );
}

fn refreshed_id_token(audience: &str) -> String {
    common::signing::sign_rs256(&json!({
        "iss": "https://auth.openai.com",
        "aud": audience,
        "exp": now_seconds() + 3600,
        "sub": "refreshed-user",
        "email": "refreshed@example.test"
    }))
}

fn sse_body(events: &[Value]) -> String {
    let mut body = String::from(": keepalive\n\n");
    for event in events {
        let kind = event
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("message");
        body.push_str(&format!("event: {kind}\n"));
        body.push_str(&format!("data: {event}\n\n"));
    }
    body
}

fn chatgpt_success_sse(content: &str) -> String {
    sse_body(&[
        json!({"type": "response.created", "response": {"id": "resp_test"}}),
        json!({"type": "response.output_text.delta", "delta": content}),
        json!({
            "type": "response.completed",
            "response": {
                "id": "resp_test",
                "usage": {
                    "input_tokens": 17,
                    "output_tokens": 9,
                    "input_tokens_details": { "cached_tokens": 5 },
                    "output_tokens_details": { "reasoning_tokens": 2 }
                }
            }
        }),
    ])
}

fn ids(models: &[readyourvid::llm::ModelInfo]) -> Vec<&str> {
    models.iter().map(|model| model.id.as_str()).collect()
}

fn assert_amount(actual: Option<f64>, expected: f64) {
    let actual = actual.expect("expected a known amount");
    assert!(
        (actual - expected).abs() < 1e-12,
        "expected {expected}, got {actual}"
    );
}

// ---- Anthropic ----

#[tokio::test]
async fn anthropic_posts_messages_with_headers_and_concatenates_text_usage() {
    let response = json!({
        "id": "msg_test",
        "type": "message",
        "role": "assistant",
        "content": [
            { "type": "text", "text": "Hello " },
            { "type": "tool_use", "id": "tu_1", "name": "unused", "input": {} },
            { "type": "text", "text": "Anthropic" }
        ],
        "usage": {
            "input_tokens": 11,
            "output_tokens": 7,
            "cache_read_input_tokens": 3,
            "cache_creation_input_tokens": 2,
            "cost_usd": 0.0042
        }
    })
    .to_string();
    let server = MockServer::start(move |_| (200, response.clone()));
    let config = base_config(
        LlmProvider::Anthropic,
        format!("{}/", server.url()),
        "claude-test",
        "anth-secret-key",
    );
    let client = client_for(&config);

    let completion = client
        .complete_async("hello prompt")
        .await
        .expect("anthropic completion");

    assert_eq!(completion.content, "Hello Anthropic");
    // Anthropic reports cache creation and cache read tokens on top of `input_tokens`.
    assert_eq!(completion.usage.prompt_tokens, 16);
    assert_eq!(completion.usage.completion_tokens, 7);
    assert_eq!(completion.usage.cached_tokens, 3);
    assert_eq!(completion.usage.reasoning_tokens, 0);
    assert_amount(completion.usage.cost_usd, 0.0042);

    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.method, "POST");
    assert_eq!(request.path, "/v1/messages");
    assert_eq!(request.header("x-api-key"), Some("anth-secret-key"));
    assert_eq!(request.header("anthropic-version"), Some("2026-10-21"));
    assert_eq!(request.header("content-type"), Some("application/json"));
    assert_eq!(
        request.header("authorization"),
        None,
        "anthropic must not send a bearer header"
    );
    let body: Value = serde_json::from_str(&request.body).expect("request JSON");
    assert_eq!(body["model"], "claude-test");
    assert_eq!(body["max_tokens"], 8192);
    assert_eq!(body["messages"][0]["role"], "user");
    assert_eq!(body["messages"][0]["content"], "hello prompt");
}

#[tokio::test]
async fn anthropic_retries_retryable_statuses_and_reports_attempt_budget() {
    for status in [429u16, 500] {
        let response = json!({
            "content": [{ "type": "text", "text": "recovered" }],
            "usage": { "input_tokens": 1, "output_tokens": 1 }
        })
        .to_string();
        let server = MockServer::start(move |request| {
            if request.index == 0 {
                (status, "temporary provider failure".to_owned())
            } else {
                (200, response.clone())
            }
        });
        let config = base_config(
            LlmProvider::Anthropic,
            server.url(),
            "claude-test",
            "anth-secret-key",
        );
        let client = client_for(&config);

        let completion = client
            .complete_async("prompt")
            .await
            .unwrap_or_else(|error| panic!("status {status} should retry: {error}"));

        assert_eq!(completion.content, "recovered", "status {status}");
        assert_eq!(
            server.requests().len(),
            2,
            "status {status} needs two attempts"
        );
    }

    let server = MockServer::start(|_| (500, "still failing anth-secret-key".to_owned()));
    let config = base_config(
        LlmProvider::Anthropic,
        server.url(),
        "claude-test",
        "anth-secret-key",
    );
    let client = client_for(&config);
    let error = client
        .complete_async("prompt")
        .await
        .expect_err("repeated 500 fails");

    match error {
        Error::LlmRequestFailed { attempts, detail } => {
            assert_eq!(attempts, 3);
            assert!(detail.contains("HTTP 500"), "{detail}");
            assert!(detail.contains("still failing"), "{detail}");
            assert!(detail.contains("[redacted]"), "{detail}");
            assert!(!detail.contains("anth-secret-key"), "{detail}");
        }
        other => panic!("unexpected error: {other}"),
    }
    assert_eq!(server.requests().len(), 3);
}

#[tokio::test]
async fn anthropic_errors_are_classified_and_credentials_never_leak() {
    for status in [401u16, 403] {
        let server = MockServer::start(move |_| {
            (
                status,
                "provider-marker sk-echoed-123 anth-secret-key".to_owned(),
            )
        });
        let config = base_config(
            LlmProvider::Anthropic,
            server.url(),
            "claude-test",
            "anth-secret-key",
        );
        let client = client_for(&config);
        let error = client
            .complete_async("prompt")
            .await
            .expect_err("auth failure");

        let detail = match error {
            Error::LlmRequestFailed { attempts, detail } => {
                assert_eq!(attempts, 1, "auth failures must not retry");
                detail
            }
            other => panic!("unexpected error: {other}"),
        };
        assert!(detail.contains(&format!("HTTP {status}")), "{detail}");
        assert!(detail.contains("api_key"), "{detail}");
        assert!(!detail.contains("provider-marker"), "{detail}");
        assert!(!detail.contains("anth-secret-key"), "{detail}");
        assert!(!detail.contains("sk-echoed"), "{detail}");
        assert_eq!(server.requests().len(), 1);
    }

    let server = MockServer::start(|_| {
        (
            400,
            "bad request: anth-secret-key and Bearer abc.def".to_owned(),
        )
    });
    let config = base_config(
        LlmProvider::Anthropic,
        server.url(),
        "claude-test",
        "anth-secret-key",
    );
    let client = client_for(&config);
    let error = client
        .complete_async("prompt")
        .await
        .expect_err("400 fails without retry");
    let detail = match error {
        Error::LlmRequestFailed { attempts, detail } => {
            assert_eq!(attempts, 1);
            detail
        }
        other => panic!("unexpected error: {other}"),
    };
    assert!(detail.contains("bad request"), "{detail}");
    assert!(detail.contains("[redacted]"), "{detail}");
    assert!(!detail.contains("anth-secret-key"), "{detail}");
    assert!(!detail.contains("abc.def"), "{detail}");
    assert_eq!(server.requests().len(), 1);
}

#[tokio::test]
async fn anthropic_catalogue_uses_native_endpoint_headers_and_probe_reads_limits() {
    let catalogue = json!({
        "data": [
            {
                "id": "claude-a",
                "display_name": "Claude A",
                "max_input_tokens": 200000,
                "max_output_tokens": 8192
            },
            { "id": "claude-b", "type": "model" },
            { "display_name": "no id" }
        ],
        "has_more": false
    })
    .to_string();
    let server = MockServer::start(move |_| (200, catalogue.clone()));
    let config = base_config(LlmProvider::Anthropic, server.url(), "claude-a", "anth-key");
    let client = client_for(&config);

    let probe = client.probe_context_length_async().await;
    assert_eq!(probe, Some(200_000));

    let models = fetch_models_for_config_async(&config).await;
    assert_eq!(ids(&models), vec!["claude-a", "claude-b"]);
    assert_eq!(models[0].name.as_deref(), Some("Claude A"));
    assert_eq!(models[0].context_length, Some(200_000));
    assert_eq!(models[0].output_limit, Some(8192));
    assert_eq!(models[0].input_price, None);
    assert_eq!(models[0].output_price, None);
    assert_eq!(models[1].context_length, None);

    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    for request in &requests {
        assert_eq!(request.method, "GET");
        assert_eq!(request.path, "/v1/models?limit=1000");
        assert_eq!(request.header("x-api-key"), Some("anth-key"));
        assert_eq!(request.header("anthropic-version"), Some("2026-10-21"));
        assert_eq!(request.header("authorization"), None);
    }
}

// ---- Gemini ----

#[tokio::test]
async fn gemini_posts_generate_content_with_header_and_maps_parts_usage() {
    let response = json!({
        "candidates": [{
            "content": {
                "role": "model",
                "parts": [{ "text": "Hello " }, { "text": "Gemini" }]
            },
            "finishReason": "STOP"
        }],
        "usageMetadata": {
            "promptTokenCount": 21,
            "candidatesTokenCount": 13,
            "cachedContentTokenCount": 4,
            "thoughtsTokenCount": 2,
            "totalTokenCount": 40
        }
    })
    .to_string();
    let server = MockServer::start(move |_| (200, response.clone()));
    let config = base_config(
        LlmProvider::Gemini,
        format!("{}/v1beta/", server.url()),
        "gemini-test",
        "gem-secret-key",
    );
    let client = client_for(&config);

    let completion = client
        .complete_async("hello prompt")
        .await
        .expect("gemini completion");

    assert_eq!(completion.content, "Hello Gemini");
    assert_eq!(completion.usage.prompt_tokens, 21);
    assert_eq!(completion.usage.completion_tokens, 13);
    assert_eq!(completion.usage.cached_tokens, 4);
    assert_eq!(completion.usage.reasoning_tokens, 2);
    assert_eq!(completion.usage.cost_usd, None);

    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.method, "POST");
    assert_eq!(request.path, "/v1beta/models/gemini-test:generateContent");
    assert_eq!(request.header("x-goog-api-key"), Some("gem-secret-key"));
    assert_eq!(request.header("content-type"), Some("application/json"));
    assert_eq!(request.header("authorization"), None);
    let body: Value = serde_json::from_str(&request.body).expect("request JSON");
    assert_eq!(body["contents"][0]["role"], "user");
    assert_eq!(body["contents"][0]["parts"][0]["text"], "hello prompt");
}

#[tokio::test]
async fn gemini_strips_the_models_prefix_from_a_configured_model_name() {
    let server = MockServer::start(|_| {
        (
            200,
            json!({
                "candidates": [{ "content": { "parts": [{ "text": "ok" }] } }]
            })
            .to_string(),
        )
    });
    let config = base_config(
        LlmProvider::Gemini,
        format!("{}/v1beta", server.url()),
        "models/gemini-prefixed",
        "gem-key",
    );
    let client = client_for(&config);

    client
        .complete_async("prompt")
        .await
        .expect("prefixed model completion");

    assert_eq!(
        server.requests()[0].path,
        "/v1beta/models/gemini-prefixed:generateContent"
    );
}

#[tokio::test]
async fn gemini_retries_retryable_statuses_and_caps_retry_attempts() {
    for status in [429u16, 503] {
        let response = json!({
            "candidates": [{ "content": { "parts": [{ "text": "recovered" }] } }]
        })
        .to_string();
        let server = MockServer::start(move |request| {
            if request.index == 0 {
                (status, "temporary provider failure".to_owned())
            } else {
                (200, response.clone())
            }
        });
        let config = base_config(LlmProvider::Gemini, server.url(), "gemini-test", "gem-key");
        let client = client_for(&config);

        let completion = client
            .complete_async("prompt")
            .await
            .unwrap_or_else(|error| panic!("status {status} should retry: {error}"));

        assert_eq!(completion.content, "recovered", "status {status}");
        assert_eq!(server.requests().len(), 2, "status {status}");
    }

    let server = MockServer::start(|_| {
        (
            500,
            "gemini failure AIzaSyTestKey1234567890 gap-secret-key".to_owned(),
        )
    });
    let config = base_config(
        LlmProvider::Gemini,
        server.url(),
        "gemini-test",
        "gap-secret-key",
    );
    let client = client_for(&config);
    let error = client
        .complete_async("prompt")
        .await
        .expect_err("repeated 500 fails");

    let detail = match error {
        Error::LlmRequestFailed { attempts, detail } => {
            assert_eq!(attempts, 3);
            detail
        }
        other => panic!("unexpected error: {other}"),
    };
    assert!(detail.contains("HTTP 500"), "{detail}");
    assert!(detail.contains("[redacted]"), "{detail}");
    assert!(!detail.contains("AIzaSy"), "{detail}");
    assert!(!detail.contains("gap-secret-key"), "{detail}");
    assert_eq!(server.requests().len(), 3);
}

#[tokio::test]
async fn gemini_errors_are_classified_and_credentials_never_leak() {
    for status in [401u16, 403] {
        let server = MockServer::start(move |_| {
            (
                status,
                "provider-marker AIzaSyEchoedKey123456789 gap-secret-key".to_owned(),
            )
        });
        let config = base_config(
            LlmProvider::Gemini,
            server.url(),
            "gemini-test",
            "gap-secret-key",
        );
        let client = client_for(&config);
        let error = client
            .complete_async("prompt")
            .await
            .expect_err("auth failure");

        let detail = match error {
            Error::LlmRequestFailed { attempts, detail } => {
                assert_eq!(attempts, 1, "auth failures must not retry");
                detail
            }
            other => panic!("unexpected error: {other}"),
        };
        assert!(detail.contains(&format!("HTTP {status}")), "{detail}");
        assert!(detail.contains("api_key"), "{detail}");
        assert!(!detail.contains("provider-marker"), "{detail}");
        assert!(!detail.contains("gap-secret-key"), "{detail}");
        assert!(!detail.contains("AIzaSy"), "{detail}");
        assert_eq!(server.requests().len(), 1);
    }

    let server = MockServer::start(|_| {
        (
            400,
            "bad request: gap-secret-key and AIzaSyEchoedKey123456789".to_owned(),
        )
    });
    let config = base_config(
        LlmProvider::Gemini,
        server.url(),
        "gemini-test",
        "gap-secret-key",
    );
    let client = client_for(&config);
    let error = client
        .complete_async("prompt")
        .await
        .expect_err("400 fails without retry");
    let detail = match error {
        Error::LlmRequestFailed { attempts, detail } => {
            assert_eq!(attempts, 1);
            detail
        }
        other => panic!("unexpected error: {other}"),
    };
    assert!(detail.contains("bad request"), "{detail}");
    assert!(detail.contains("[redacted]"), "{detail}");
    assert!(!detail.contains("gap-secret-key"), "{detail}");
    assert!(!detail.contains("AIzaSy"), "{detail}");
    assert_eq!(server.requests().len(), 1);
}

#[tokio::test]
async fn gemini_catalogue_strips_model_prefix_filters_methods_and_reads_limits() {
    let catalogue = json!({
        "models": [
            {
                "name": "models/gemini-test",
                "displayName": "Gemini Test",
                "inputTokenLimit": 1048576,
                "outputTokenLimit": 8192,
                "supportedGenerationMethods": ["generateContent", "countTokens"]
            },
            {
                "name": "models/gemini-embed",
                "displayName": "Embedding",
                "supportedGenerationMethods": ["embedContent"]
            },
            {
                "name": "models/gemini-no-methods",
                "displayName": "No Methods Listed"
            }
        ]
    })
    .to_string();
    let server = MockServer::start(move |_| (200, catalogue.clone()));
    let config = base_config(
        LlmProvider::Gemini,
        format!("{}/v1beta", server.url()),
        "gemini-test",
        "gem-key",
    );
    let client = client_for(&config);

    let probe = client.probe_context_length_async().await;
    assert_eq!(probe, Some(1_048_576));

    let models = fetch_models_for_config_async(&config).await;
    assert_eq!(ids(&models), vec!["gemini-test", "gemini-no-methods"]);
    assert_eq!(models[0].name.as_deref(), Some("Gemini Test"));
    assert_eq!(models[0].context_length, Some(1_048_576));
    assert_eq!(models[0].output_limit, Some(8192));
    assert_eq!(models[0].input_price, None);
    assert_eq!(models[0].output_price, None);

    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    for request in &requests {
        assert_eq!(request.method, "GET");
        assert_eq!(request.path, "/v1beta/models?pageSize=1000");
        assert_eq!(request.header("x-goog-api-key"), Some("gem-key"));
        assert_eq!(request.header("authorization"), None);
    }
}

// ---- ChatGPT Responses ----

#[tokio::test]
async fn chatgpt_responses_request_is_streaming_stateless_and_aggregates_sse_deltas() {
    let server = MockServer::start(|_| {
        let body = sse_body(&[
            json!({"type": "response.created", "response": {"id": "resp_test"}}),
            json!({"type": "response.output_text.delta", "delta": "Hel"}),
            json!({"type": "response.output_text.delta", "delta": "lo"}),
            json!({
                "type": "response.completed",
                "response": {
                    "id": "resp_test",
                    "usage": {
                        "input_tokens": 17,
                        "output_tokens": 9,
                        "input_tokens_details": { "cached_tokens": 5 },
                        "output_tokens_details": { "reasoning_tokens": 2 }
                    }
                }
            }),
        ]);
        (200, body)
    });
    let temp = TempDir::new("chatgpt-success");
    let auth_path = temp.path().join("readyourvid.toml.auth.json");
    fresh_credentials(&auth_path, "cg-access-secret", "cg-refresh-secret");
    let config = chatgpt_config(server.url(), Some(auth_path), "gpt-test");
    let client = client_for(&config);

    let completion = client
        .complete_async("hello prompt")
        .await
        .expect("chatgpt completion");

    assert_eq!(completion.content, "Hello");
    assert_eq!(completion.usage.prompt_tokens, 17);
    assert_eq!(completion.usage.completion_tokens, 9);
    assert_eq!(completion.usage.cached_tokens, 5);
    assert_eq!(completion.usage.reasoning_tokens, 2);
    assert_eq!(
        completion.usage.cost_usd, None,
        "ChatGPT plan cost is unknown"
    );

    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.method, "POST");
    assert_eq!(request.path, "/responses");
    assert_eq!(
        request.header("authorization"),
        Some("Bearer cg-access-secret")
    );
    assert_eq!(request.header("content-type"), Some("application/json"));
    assert_eq!(request.header("accept"), Some("text/event-stream"));
    let body: Value = serde_json::from_str(&request.body).expect("request JSON");
    assert_eq!(body["model"], "gpt-test");
    assert_eq!(body["store"], false);
    assert_eq!(body["stream"], true);
    assert_eq!(body["input"].as_array().map(Vec::len), Some(1));
    assert_eq!(body["input"][0]["role"], "user");
    assert_eq!(body["input"][0]["content"], "hello prompt");
    for unsupported in [
        "background",
        "conversation",
        "max_output_tokens",
        "max_tool_calls",
        "metadata",
        "moderation",
        "multi_agent",
        "prompt",
        "prompt_cache_retention",
        "safety_identifier",
        "temperature",
        "top_logprobs",
        "top_p",
        "truncation",
        "user",
        "previous_response_id",
        "messages",
    ] {
        assert!(
            body.get(unsupported).is_none(),
            "unsupported Responses field `{unsupported}` was sent: {body}"
        );
    }
}

#[tokio::test]
async fn chatgpt_uses_completed_output_text_when_no_deltas_arrived() {
    let body = sse_body(&[json!({
        "type": "response.completed",
        "response": {
            "output": [{
                "type": "message",
                "role": "assistant",
                "content": [
                    { "type": "output_text", "text": "From " },
                    { "type": "output_text", "text": "output" }
                ]
            }],
            "usage": { "input_tokens": 3, "output_tokens": 2 }
        }
    })]);
    let server = MockServer::start(move |_| (200, body.clone()));
    let temp = TempDir::new("chatgpt-output");
    let auth_path = temp.path().join("readyourvid.toml.auth.json");
    fresh_credentials(&auth_path, "cg-access-secret", "cg-refresh-secret");
    let client = client_for(&chatgpt_config(server.url(), Some(auth_path), "gpt-test"));

    let completion = client
        .complete_async("prompt")
        .await
        .expect("completed output array fallback");

    assert_eq!(completion.content, "From output");
    assert_eq!(completion.usage.prompt_tokens, 3);
    assert_eq!(completion.usage.completion_tokens, 2);
    assert_eq!(completion.usage.cost_usd, None);
}

#[tokio::test]
async fn chatgpt_stream_failures_incomplete_and_error_events_fail_without_retry() {
    let cases = [
        (
            "response.failed",
            vec![json!({
                "type": "response.failed",
                "response": {
                    "error": {
                        "code": "subscription_sharing_usage_limit_exceeded",
                        "message": "Plan limit reached for cg-access-secret"
                    }
                }
            })],
            "subscription_sharing_usage_limit_exceeded",
            "Plan limit reached",
        ),
        (
            "response.incomplete",
            vec![json!({
                "type": "response.incomplete",
                "response": { "incomplete_details": { "reason": "max_output_tokens" } }
            })],
            "ChatGPT response incomplete",
            "max_output_tokens",
        ),
        (
            "error event",
            vec![json!({
                "type": "error",
                "code": "bad_event",
                "message": "stream broke"
            })],
            "bad_event",
            "stream broke",
        ),
        (
            "completed with error",
            vec![json!({
                "type": "response.completed",
                "response": { "error": { "code": "failed_after_stream", "message": "no completion" } }
            })],
            "failed_after_stream",
            "no completion",
        ),
    ];

    for (name, events, expected_code, expected_message) in cases {
        let body = sse_body(&events);
        let server = MockServer::start(move |_| (200, body.clone()));
        let temp = TempDir::new("chatgpt-stream-error");
        let auth_path = temp.path().join("readyourvid.toml.auth.json");
        fresh_credentials(&auth_path, "cg-access-secret", "cg-refresh-secret");
        let client = client_for(&chatgpt_config(server.url(), Some(auth_path), "gpt-test"));

        let error = client
            .complete_async("prompt")
            .await
            .expect_err("failure event must fail the completion");

        let detail = match error {
            Error::LlmRequestFailed { attempts, detail } => {
                assert_eq!(attempts, 1, "case `{name}` must not retry");
                detail
            }
            other => panic!("case `{name}` unexpected error: {other}"),
        };
        assert!(
            detail.contains(expected_code),
            "case `{name}` missing `{expected_code}`: {detail}"
        );
        assert!(
            detail.contains(expected_message),
            "case `{name}` missing `{expected_message}`: {detail}"
        );
        assert!(
            !detail.contains("cg-access-secret"),
            "case `{name}` leaked the access token: {detail}"
        );
        if name == "response.failed" {
            assert!(detail.contains("[redacted]"), "{detail}");
        }
        assert_eq!(server.requests().len(), 1, "case `{name}`");
    }
}

#[tokio::test]
async fn chatgpt_non_sse_json_error_is_reported_safely_without_retry() {
    let server = MockServer::start(|_| {
        (
            200,
            json!({
                "error": {
                    "code": "bad_body",
                    "message": "request failed for cg-access-secret"
                }
            })
            .to_string(),
        )
    });
    let temp = TempDir::new("chatgpt-json-error");
    let auth_path = temp.path().join("readyourvid.toml.auth.json");
    fresh_credentials(&auth_path, "cg-access-secret", "cg-refresh-secret");
    let client = client_for(&chatgpt_config(server.url(), Some(auth_path), "gpt-test"));

    let error = client
        .complete_async("prompt")
        .await
        .expect_err("JSON error body fails");

    let detail = match error {
        Error::LlmRequestFailed { attempts, detail } => {
            assert_eq!(attempts, 1);
            detail
        }
        other => panic!("unexpected error: {other}"),
    };
    assert!(detail.contains("bad_body"), "{detail}");
    assert!(detail.contains("request failed"), "{detail}");
    assert!(!detail.contains("cg-access-secret"), "{detail}");
    assert!(detail.contains("[redacted]"), "{detail}");
    assert_eq!(server.requests().len(), 1);
}

#[tokio::test]
async fn chatgpt_stream_ending_before_completion_fails_after_retries() {
    let body = sse_body(&[json!({"type": "response.output_text.delta", "delta": "partial"})]);
    let server = MockServer::start(move |_| (200, body.clone()));
    let temp = TempDir::new("chatgpt-incomplete-stream");
    let auth_path = temp.path().join("readyourvid.toml.auth.json");
    fresh_credentials(&auth_path, "cg-access-secret", "cg-refresh-secret");
    let client = client_for(&chatgpt_config(server.url(), Some(auth_path), "gpt-test"));

    let error = client
        .complete_async("prompt")
        .await
        .expect_err("stream without response.completed fails");

    match error {
        Error::LlmRequestFailed { attempts, detail } => {
            assert_eq!(attempts, 3);
            assert!(
                detail.contains("stream ended before response.completed"),
                "{detail}"
            );
            assert!(!detail.contains("cg-access-secret"), "{detail}");
        }
        other => panic!("unexpected error: {other}"),
    }
    assert_eq!(server.requests().len(), 3);
}

#[tokio::test]
async fn chatgpt_missing_or_unreadable_credentials_fail_before_any_request() {
    let server = MockServer::start(|_| (500, "should not be called".to_owned()));
    let temp = TempDir::new("chatgpt-missing-creds");

    let no_path = client_for(&chatgpt_config(server.url(), None, "gpt-test"));
    let missing_path_config = chatgpt_config(
        server.url(),
        Some(temp.path().join("missing.auth.json")),
        "gpt-test",
    );
    let missing_path = client_for(&missing_path_config);

    let invalid_path = temp.path().join("invalid.auth.json");
    std::fs::write(&invalid_path, "not json").expect("write invalid credentials");
    let invalid = client_for(&chatgpt_config(
        server.url(),
        Some(invalid_path),
        "gpt-test",
    ));

    let empty_path = temp.path().join("empty.auth.json");
    save_credentials(
        &empty_path,
        &credentials_with_tokens("   ", "refresh", now_seconds() + 3600),
    );
    let empty = client_for(&chatgpt_config(server.url(), Some(empty_path), "gpt-test"));

    for (name, client, expected_not_connected) in [
        ("no path", no_path, true),
        ("missing file", missing_path, true),
        ("invalid json", invalid, false),
        ("blank access token", empty, false),
    ] {
        let error = client
            .complete_async("prompt")
            .await
            .expect_err("missing or unreadable credentials must fail");
        if expected_not_connected {
            assert!(
                matches!(error, Error::ChatGptNotConnected),
                "case `{name}` got: {error}"
            );
        } else {
            assert!(
                matches!(error, Error::ChatGptCredentialsUnreadable),
                "case `{name}` got: {error}"
            );
        }
    }
    assert_eq!(server.requests().len(), 0);

    let probe_config = chatgpt_config(server.url(), None, "gpt-test");
    let probe_client = client_for(&probe_config);
    assert_eq!(probe_client.probe_context_length_async().await, None);
    assert_eq!(server.requests().len(), 0);
}

#[tokio::test]
async fn chatgpt_status_errors_retry_5xx_hide_auth_bodies_and_redact_tokens() {
    for status in [401u16, 403] {
        let server = MockServer::start(move |_| {
            (
                status,
                "provider-marker cg-access-secret sk-echoed-123".to_owned(),
            )
        });
        let temp = TempDir::new("chatgpt-auth-status");
        let auth_path = temp.path().join("readyourvid.toml.auth.json");
        fresh_credentials(&auth_path, "cg-access-secret", "cg-refresh-secret");
        let client = client_for(&chatgpt_config(server.url(), Some(auth_path), "gpt-test"));

        let error = client
            .complete_async("prompt")
            .await
            .expect_err("auth status fails");

        let detail = match error {
            Error::LlmRequestFailed { attempts, detail } => {
                assert_eq!(attempts, 1, "status {status} must not retry");
                detail
            }
            other => panic!("unexpected error: {other}"),
        };
        assert!(detail.contains(&format!("HTTP {status}")), "{detail}");
        assert!(
            detail.contains("Continue with ChatGPT in Settings on Android"),
            "{detail}"
        );
        assert!(detail.contains("`readyourvid serve`"), "{detail}");
        assert!(detail.contains("/oauth/chatgpt/start"), "{detail}");
        assert!(
            !detail.contains("Open Settings") && !detail.contains("choose Continue"),
            "stale non-durable OAuth guidance survived: {detail}"
        );
        assert!(!detail.contains("provider-marker"), "{detail}");
        assert!(!detail.contains("cg-access-secret"), "{detail}");
        assert!(!detail.contains("sk-echoed"), "{detail}");
        assert_eq!(server.requests().len(), 1);
    }

    let recovered = chatgpt_success_sse("recovered");
    let server = MockServer::start(move |request| {
        if request.index == 0 {
            (500, "temporary failure cg-access-secret".to_owned())
        } else {
            (200, recovered.clone())
        }
    });
    let temp = TempDir::new("chatgpt-retry");
    let auth_path = temp.path().join("readyourvid.toml.auth.json");
    fresh_credentials(&auth_path, "cg-access-secret", "cg-refresh-secret");
    let client = client_for(&chatgpt_config(server.url(), Some(auth_path), "gpt-test"));

    let completion = client
        .complete_async("prompt")
        .await
        .expect("5xx then success retries");
    assert_eq!(completion.content, "recovered");
    assert_eq!(server.requests().len(), 2);

    let server = MockServer::start(|_| {
        (
            500,
            "still failing provider-marker cg-access-secret".to_owned(),
        )
    });
    let temp = TempDir::new("chatgpt-500");
    let auth_path = temp.path().join("readyourvid.toml.auth.json");
    fresh_credentials(&auth_path, "cg-access-secret", "cg-refresh-secret");
    let client = client_for(&chatgpt_config(server.url(), Some(auth_path), "gpt-test"));

    let error = client
        .complete_async("prompt")
        .await
        .expect_err("repeated 500 fails");
    match error {
        Error::LlmRequestFailed { attempts, detail } => {
            assert_eq!(attempts, 3);
            assert!(detail.contains("HTTP 500"), "{detail}");
            assert!(detail.contains("provider-marker"), "{detail}");
            assert!(detail.contains("[redacted]"), "{detail}");
            assert!(!detail.contains("cg-access-secret"), "{detail}");
        }
        other => panic!("unexpected error: {other}"),
    }
    assert_eq!(server.requests().len(), 3);
}

#[tokio::test]
async fn expired_chatgpt_token_refreshes_rotates_and_rewrites_credentials() {
    let recovered = chatgpt_success_sse("refreshed reply");
    let new_id_token = refreshed_id_token("oaiapp_test_client");
    let id_token_for_server = new_id_token.clone();
    let server = MockServer::start(move |request| match request.path.as_str() {
        "/api/accounts/oauth/token" => (
            200,
            json!({
                "access_token": "rotated-access-token",
                "refresh_token": "rotated-refresh-token",
                "id_token": id_token_for_server,
                "expires_in": 3600,
                "token_type": "Bearer",
                "scope": "openid chatgpt.tokens.use.direct"
            })
            .to_string(),
        ),
        "/.well-known/jwks.json" => (200, common::signing::jwks().to_string()),
        "/responses" => (200, recovered.clone()),
        _ => (404, "unexpected path".to_owned()),
    });
    let temp = TempDir::new("chatgpt-refresh");
    let auth_path = temp.path().join("readyourvid.toml.auth.json");
    save_credentials(
        &auth_path,
        &credentials_with_tokens("old-access-token", "old-refresh-token", 0),
    );
    let endpoints = OAuthEndpoints {
        chatgpt_auth_base: server.url(),
        chatgpt_api_base: format!("{}/v1", server.url()),
        openrouter_base: server.url(),
    };
    let config = chatgpt_config(server.url(), Some(auth_path.clone()), "gpt-test");
    let client = client_with_endpoints(&config, endpoints);

    let completion = client
        .complete_async("prompt after expiry")
        .await
        .expect("expired token refreshes and retries");

    assert_eq!(completion.content, "refreshed reply");
    let requests = server.requests();
    assert_eq!(
        requests.len(),
        3,
        "one token refresh, one JWKS validation, then one response"
    );
    let token_request = requests
        .iter()
        .find(|request| request.path == "/api/accounts/oauth/token")
        .expect("token refresh request");
    assert_eq!(token_request.method, "POST");
    assert_eq!(
        token_request.header("content-type"),
        Some("application/x-www-form-urlencoded")
    );
    for expected in [
        "grant_type=refresh_token",
        "client_id=oaiapp_test_client",
        "refresh_token=old-refresh-token",
        "resource=https%3A%2F%2Fapi.openai.com%2Fv1",
    ] {
        assert!(
            token_request.body.contains(expected),
            "refresh form missing `{expected}`: {}",
            token_request.body
        );
    }
    let responses_request = requests
        .iter()
        .find(|request| request.path == "/responses")
        .expect("responses request");
    assert_eq!(
        responses_request.header("authorization"),
        Some("Bearer rotated-access-token")
    );

    let saved = ChatGptCredentials::load(&auth_path).expect("saved rotated credentials");
    assert_eq!(saved.access_token, "rotated-access-token");
    assert_eq!(saved.refresh_token, "rotated-refresh-token");
    assert_eq!(saved.id_token, new_id_token);
    assert_eq!(saved.client_id, "oaiapp_test_client");
    assert_eq!(
        saved.ext_agent_host_id,
        "urn:uuid:11111111-1111-4111-8111-111111111111"
    );
    assert_eq!(saved.subject.as_deref(), Some("refreshed-user"));
    assert_eq!(saved.email.as_deref(), Some("refreshed@example.test"));
    assert!(
        saved.expires_at > now_seconds() + 3000,
        "{}",
        saved.expires_at
    );
    assert!(
        saved
            .scopes
            .iter()
            .any(|scope| scope == "chatgpt.tokens.use.direct")
    );
    assert!(saved.saved_at > 0);
}

#[tokio::test]
async fn concurrent_expired_chatgpt_requests_share_one_refresh() {
    let recovered = chatgpt_success_sse("ok");
    let server = ConcurrentMockServer::start(move |request| match request.path.as_str() {
        "/api/accounts/oauth/token" => {
            thread::sleep(Duration::from_millis(150));
            (
                200,
                json!({
                    "access_token": "shared-refreshed-access",
                    "refresh_token": "shared-refreshed-refresh",
                    "expires_in": 3600,
                    "token_type": "Bearer",
                    "scope": "openid chatgpt.tokens.use.direct"
                })
                .to_string(),
            )
        }
        "/responses" => (200, recovered.clone()),
        _ => (404, "unexpected path".to_owned()),
    });
    let temp = TempDir::new("chatgpt-refresh-concurrent");
    let auth_path = temp.path().join("readyourvid.toml.auth.json");
    save_credentials(
        &auth_path,
        &credentials_with_tokens("expired-access", "old-refresh-token", 0),
    );
    let endpoints = OAuthEndpoints {
        chatgpt_auth_base: server.url(),
        chatgpt_api_base: format!("{}/v1", server.url()),
        openrouter_base: server.url(),
    };
    let config = chatgpt_config(server.url(), Some(auth_path.clone()), "gpt-test");
    let client = client_with_endpoints(&config, endpoints);

    let (first, second, third, fourth) = tokio::join!(
        client.complete_async("prompt one"),
        client.complete_async("prompt two"),
        client.complete_async("prompt three"),
        client.complete_async("prompt four")
    );
    for (index, outcome) in [first, second, third, fourth].into_iter().enumerate() {
        let completion =
            outcome.unwrap_or_else(|error| panic!("completion {} failed: {error}", index + 1));
        assert_eq!(completion.content, "ok");
    }

    let requests = server.requests();
    let token_requests: Vec<_> = requests
        .iter()
        .filter(|request| request.path == "/api/accounts/oauth/token")
        .collect();
    assert_eq!(
        token_requests.len(),
        1,
        "expired credentials must refresh once across concurrent requests"
    );
    let response_requests: Vec<_> = requests
        .iter()
        .filter(|request| request.path == "/responses")
        .collect();
    assert_eq!(response_requests.len(), 4);
    for request in &response_requests {
        assert_eq!(
            request.header("authorization"),
            Some("Bearer shared-refreshed-access")
        );
    }
    let saved = ChatGptCredentials::load(&auth_path).expect("saved credentials");
    assert_eq!(saved.access_token, "shared-refreshed-access");
    assert_eq!(saved.refresh_token, "shared-refreshed-refresh");
}

#[tokio::test]
async fn chatgpt_refresh_failure_is_safe_and_redacted() {
    let server = MockServer::start(|request| match request.path.as_str() {
        "/api/accounts/oauth/token" => (
            400,
            json!({
                "error": {
                    "code": "invalid_grant",
                    "message": "old-refresh-token-secret is invalid"
                }
            })
            .to_string(),
        ),
        _ => (200, chatgpt_success_sse("should not be reached")),
    });
    let temp = TempDir::new("chatgpt-refresh-fail");
    let auth_path = temp.path().join("readyourvid.toml.auth.json");
    save_credentials(
        &auth_path,
        &credentials_with_tokens("old-access-token", "old-refresh-token-secret", 0),
    );
    let endpoints = OAuthEndpoints {
        chatgpt_auth_base: server.url(),
        chatgpt_api_base: format!("{}/v1", server.url()),
        openrouter_base: server.url(),
    };
    let config = chatgpt_config(server.url(), Some(auth_path), "gpt-test");
    let client = client_with_endpoints(&config, endpoints);

    let error = client
        .complete_async("prompt")
        .await
        .expect_err("refresh failure fails the request");

    let detail = match error {
        Error::ChatGptRefreshFailed { detail } => detail,
        other => panic!("unexpected error: {other}"),
    };
    assert!(detail.contains("HTTP 400"), "{detail}");
    assert!(detail.contains("invalid_grant"), "{detail}");
    assert!(!detail.contains("old-refresh-token-secret"), "{detail}");
    assert!(!detail.contains("is invalid"), "{detail}");
    let requests = server.requests();
    assert_eq!(
        requests.len(),
        1,
        "no inference call after a failed refresh"
    );
    assert_eq!(requests[0].path, "/api/accounts/oauth/token");
}

#[tokio::test]
async fn chatgpt_credentials_debug_and_missing_refresh_token_are_safe() {
    let temp = TempDir::new("chatgpt-creds-safe");
    let credentials = credentials_with_tokens("access-secret", "refresh-secret", 0);
    let debug = format!("{credentials:?}");
    assert_eq!(debug, "ChatGptCredentials(<redacted>)");
    assert!(!debug.contains("access-secret"));
    assert!(!debug.contains("refresh-secret"));

    let server = MockServer::start(|_| (500, "should not be called".to_owned()));
    let missing_refresh_path = temp.path().join("no-refresh.auth.json");
    save_credentials(
        &missing_refresh_path,
        &credentials_with_tokens("expired-access", "", 0),
    );
    let endpoints = OAuthEndpoints {
        chatgpt_auth_base: server.url(),
        chatgpt_api_base: format!("{}/v1", server.url()),
        openrouter_base: server.url(),
    };
    let config = chatgpt_config(server.url(), Some(missing_refresh_path), "gpt-test");
    let client = client_with_endpoints(&config, endpoints);

    let error = client
        .complete_async("prompt")
        .await
        .expect_err("expired credentials without refresh token cannot refresh");

    assert!(
        matches!(error, Error::ChatGptCredentialsUnreadable),
        "got: {error}"
    );
    assert_eq!(server.requests().len(), 0);
}

// ---- Provider-aware catalogue parsing and fetching ----

#[test]
fn parse_models_for_provider_normalizes_native_provider_shapes() {
    let openrouter = json!({
        "data": [{
            "id": "vendor/model",
            "name": "Vendor Model",
            "context_length": 64000,
            "pricing": { "prompt": "0.000001", "completion": "0.000002" }
        }]
    });
    let models = parse_models_for_provider(LlmProvider::OpenRouter, &openrouter);
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].id, "vendor/model");
    assert_eq!(models[0].context_length, Some(64000));
    assert_amount(models[0].input_price, 1.0);
    assert_amount(models[0].output_price, 2.0);
    assert_eq!(
        parse_models_for_provider(LlmProvider::OpenAiCompatible, &openrouter),
        models
    );

    let anthropic = json!({
        "data": [
            {
                "id": "claude-a",
                "display_name": "Claude A",
                "max_input_tokens": 200000,
                "max_output_tokens": 8192
            },
            { "display_name": "missing id" }
        ]
    });
    let models = parse_models_for_provider(LlmProvider::Anthropic, &anthropic);
    assert_eq!(ids(&models), vec!["claude-a"]);
    assert_eq!(models[0].name.as_deref(), Some("Claude A"));
    assert_eq!(models[0].context_length, Some(200_000));
    assert_eq!(models[0].output_limit, Some(8192));
    assert_eq!(models[0].input_price, None);

    let gemini = json!({
        "models": [
            {
                "name": "models/gemini-test",
                "displayName": "Gemini Test",
                "inputTokenLimit": 1048576,
                "outputTokenLimit": 8192,
                "supportedGenerationMethods": ["generateContent"]
            },
            {
                "name": "models/gemini-embed",
                "supportedGenerationMethods": ["embedContent"]
            }
        ]
    });
    let models = parse_models_for_provider(LlmProvider::Gemini, &gemini);
    assert_eq!(ids(&models), vec!["gemini-test"]);
    assert_eq!(models[0].name.as_deref(), Some("Gemini Test"));
    assert_eq!(models[0].context_length, Some(1_048_576));
    assert_eq!(models[0].output_limit, Some(8192));

    let chatgpt = json!({
        "models": [
            {
                "slug": "gpt-visible",
                "display_name": "GPT Visible",
                "visibility": "list",
                "context_length": 128000,
                "max_output_tokens": 8192
            },
            { "slug": "gpt-hidden", "visibility": "hidden" },
            { "id": "gpt-id-fallback", "visibility": "list" },
            { "display_name": "no id", "visibility": "list" }
        ]
    });
    let models = parse_models_for_provider(LlmProvider::ChatGpt, &chatgpt);
    assert_eq!(ids(&models), vec!["gpt-visible", "gpt-id-fallback"]);
    assert_eq!(models[0].name.as_deref(), Some("GPT Visible"));
    assert_eq!(models[0].context_length, Some(128000));
    assert_eq!(models[0].output_limit, Some(8192));
    assert_eq!(models[0].input_price, None);
    assert_eq!(models[0].output_price, None);
}

#[tokio::test]
async fn fetch_models_for_config_uses_provider_credentials_and_endpoints() {
    for provider in [
        LlmProvider::OpenAiCompatible,
        LlmProvider::OpenRouter,
        LlmProvider::OpenCode,
    ] {
        let body = json!({
            "data": [
                {
                    "id": "shared-model",
                    "name": "Shared Model",
                    "context_length": 64000
                }
            ]
        })
        .to_string();
        let server = MockServer::start(move |_| (200, body.clone()));
        let config = base_config(provider, server.url(), "shared-model", "key-secret");
        let client = client_for(&config);

        let probe = client.probe_context_length_async().await;
        assert_eq!(probe, Some(64_000), "{}", provider.as_str());

        let models = fetch_models_for_config_async(&config).await;
        assert_eq!(ids(&models), vec!["shared-model"], "{}", provider.as_str());
        let requests = server.requests();
        let expected_catalogue_requests = if provider == LlmProvider::OpenRouter {
            2
        } else {
            1
        };
        let catalogue_requests: Vec<_> = requests
            .iter()
            .filter(|request| request.path == "/models")
            .collect();
        assert_eq!(
            catalogue_requests.len(),
            expected_catalogue_requests,
            "{} should fetch the catalogue once (plus the OpenRouter probe)",
            provider.as_str()
        );
        for request in catalogue_requests {
            assert_eq!(request.method, "GET");
            assert_eq!(
                request.header("authorization"),
                Some("Bearer key-secret"),
                "{}",
                provider.as_str()
            );
            assert_eq!(request.header("x-api-key"), None);
            assert_eq!(request.header("x-goog-api-key"), None);
        }
    }

    let public_body = json!({ "data": [{ "id": "public-model" }] }).to_string();
    let server = MockServer::start(move |_| (200, public_body.clone()));
    let config = base_config(
        LlmProvider::OpenAiCompatible,
        server.url(),
        "public-model",
        "",
    );
    let models = fetch_models_for_config_async(&config).await;
    assert_eq!(ids(&models), vec!["public-model"]);
    assert_eq!(server.requests()[0].header("authorization"), None);

    let anthropic_body = json!({
        "data": [{ "id": "claude-config", "display_name": "Claude Config" }]
    })
    .to_string();
    let server = MockServer::start(move |_| (200, anthropic_body.clone()));
    let config = base_config(
        LlmProvider::Anthropic,
        server.url(),
        "claude-config",
        "anth-config-key",
    );
    let models = fetch_models_for_config_async(&config).await;
    assert_eq!(ids(&models), vec!["claude-config"]);
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].path, "/v1/models?limit=1000");
    assert_eq!(requests[0].header("x-api-key"), Some("anth-config-key"));
    assert_eq!(requests[0].header("anthropic-version"), Some("2026-10-21"));
    assert_eq!(requests[0].header("authorization"), None);

    let gemini_body = json!({
        "models": [{ "name": "models/gemini-config", "displayName": "Gemini Config" }]
    })
    .to_string();
    let server = MockServer::start(move |_| (200, gemini_body.clone()));
    let config = base_config(
        LlmProvider::Gemini,
        format!("{}/v1beta", server.url()),
        "gemini-config",
        "gem-config-key",
    );
    let models = fetch_models_for_config_async(&config).await;
    assert_eq!(ids(&models), vec!["gemini-config"]);
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].path, "/v1beta/models?pageSize=1000");
    assert_eq!(requests[0].header("x-goog-api-key"), Some("gem-config-key"));
    assert_eq!(requests[0].header("authorization"), None);
}

#[tokio::test]
async fn fetch_models_for_config_chatgpt_reads_credentials_and_handles_missing_ones() {
    let catalogue = json!({
        "models": [
            {
                "slug": "gpt-catalogue",
                "display_name": "GPT Catalogue",
                "visibility": "list",
                "context_length": 128000,
                "max_output_tokens": 4096
            },
            { "slug": "gpt-hidden", "visibility": "hidden" }
        ]
    })
    .to_string();
    let server = MockServer::start(move |_| (200, catalogue.clone()));
    let temp = TempDir::new("chatgpt-models");
    let auth_path = temp.path().join("readyourvid.toml.auth.json");
    fresh_credentials(&auth_path, "cg-models-token", "cg-refresh-token");
    let config = chatgpt_config(server.url(), Some(auth_path), "gpt-catalogue");

    let models = fetch_models_for_config_async(&config).await;

    assert_eq!(ids(&models), vec!["gpt-catalogue"]);
    assert_eq!(models[0].name.as_deref(), Some("GPT Catalogue"));
    assert_eq!(models[0].context_length, Some(128_000));
    assert_eq!(models[0].output_limit, Some(4096));
    assert_eq!(models[0].input_price, None);
    assert_eq!(models[0].output_price, None);
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, "GET");
    assert_eq!(requests[0].path, "/models");
    assert_eq!(
        requests[0].header("authorization"),
        Some("Bearer cg-models-token")
    );

    let missing_server = MockServer::start(|_| (500, "must not be requested".to_owned()));
    let missing_path = temp.path().join("missing.auth.json");
    let missing_config = chatgpt_config(missing_server.url(), Some(missing_path), "gpt-catalogue");
    assert!(
        fetch_models_for_config_async(&missing_config)
            .await
            .is_empty()
    );
    let no_path_config = chatgpt_config(missing_server.url(), None, "gpt-catalogue");
    assert!(
        fetch_models_for_config_async(&no_path_config)
            .await
            .is_empty()
    );
    assert!(
        missing_server.requests().is_empty(),
        "missing ChatGPT credentials must not issue a catalogue request"
    );
}

// ---- Review-fix coverage ----

#[tokio::test]
async fn generic_non_sk_api_key_is_redacted_from_a_provider_error_body() {
    let server = MockServer::start(|_| {
        (
            500,
            "provider failure custom-provider-key-7890 Bearer abc.def".to_owned(),
        )
    });
    let config = base_config(
        LlmProvider::OpenAiCompatible,
        server.url(),
        "test-model",
        "custom-provider-key-7890",
    );
    let client = client_for(&config);

    let error = client
        .complete_async("prompt")
        .await
        .expect_err("5xx fails after retries");

    let detail = match error {
        Error::LlmRequestFailed { attempts, detail } => {
            assert_eq!(attempts, 3);
            detail
        }
        other => panic!("unexpected error: {other}"),
    };
    assert!(detail.contains("provider failure"), "{detail}");
    assert!(detail.contains("[redacted]"), "{detail}");
    assert!(!detail.contains("custom-provider-key-7890"), "{detail}");
    assert!(!detail.contains("abc.def"), "{detail}");
    assert_eq!(server.requests().len(), 3);
}

#[tokio::test]
async fn separate_clients_sharing_credentials_refresh_once() {
    let recovered = chatgpt_success_sse("ok");
    let server = ConcurrentMockServer::start(move |request| match request.path.as_str() {
        "/api/accounts/oauth/token" => {
            thread::sleep(Duration::from_millis(150));
            (
                200,
                json!({
                    "access_token": "cross-client-access",
                    "refresh_token": "cross-client-refresh",
                    "expires_in": 3600,
                    "token_type": "Bearer",
                    "scope": "openid chatgpt.tokens.use.direct"
                })
                .to_string(),
            )
        }
        "/responses" => (200, recovered.clone()),
        _ => (404, "unexpected path".to_owned()),
    });
    let temp = TempDir::new("chatgpt-refresh-separate-clients");
    let auth_path = temp.path().join("readyourvid.toml.auth.json");
    save_credentials(
        &auth_path,
        &credentials_with_tokens("expired-access", "old-refresh-token", 0),
    );
    let endpoints = OAuthEndpoints {
        chatgpt_auth_base: server.url(),
        chatgpt_api_base: format!("{}/v1", server.url()),
        openrouter_base: server.url(),
    };
    let config = chatgpt_config(server.url(), Some(auth_path.clone()), "gpt-test");
    let first = client_with_endpoints(&config, endpoints.clone());
    let second = client_with_endpoints(&config, endpoints.clone());
    let third = client_with_endpoints(&config, endpoints);

    let (one, two, three) = tokio::join!(
        first.complete_async("prompt one"),
        second.complete_async("prompt two"),
        third.complete_async("prompt three")
    );
    for (index, outcome) in [one, two, three].into_iter().enumerate() {
        let completion =
            outcome.unwrap_or_else(|error| panic!("client {} failed: {error}", index + 1));
        assert_eq!(completion.content, "ok");
    }

    let requests = server.requests();
    let token_requests: Vec<_> = requests
        .iter()
        .filter(|request| request.path == "/api/accounts/oauth/token")
        .collect();
    assert_eq!(
        token_requests.len(),
        1,
        "separate clients sharing one credentials path must refresh once"
    );
    let response_requests: Vec<_> = requests
        .iter()
        .filter(|request| request.path == "/responses")
        .collect();
    assert_eq!(response_requests.len(), 3);
    for request in &response_requests {
        assert_eq!(
            request.header("authorization"),
            Some("Bearer cross-client-access")
        );
    }
    let saved = ChatGptCredentials::load(&auth_path).expect("saved credentials");
    assert_eq!(saved.access_token, "cross-client-access");
    assert_eq!(saved.refresh_token, "cross-client-refresh");
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn chatgpt_refresh_waits_for_the_sidecar_file_lock() {
    use std::fs::OpenOptions;

    let recovered = chatgpt_success_sse("unlocked reply");
    let server = MockServer::start(move |request| match request.path.as_str() {
        "/api/accounts/oauth/token" => (
            200,
            json!({
                "access_token": "after-lock-access",
                "refresh_token": "after-lock-refresh",
                "expires_in": 3600,
                "token_type": "Bearer",
                "scope": "openid chatgpt.tokens.use.direct"
            })
            .to_string(),
        ),
        "/responses" => (200, recovered.clone()),
        _ => (404, "unexpected path".to_owned()),
    });
    let temp = TempDir::new("chatgpt-refresh-file-lock");
    let auth_path = temp.path().join("readyourvid.toml.auth.json");
    save_credentials(
        &auth_path,
        &credentials_with_tokens("expired-access", "old-refresh-token", 0),
    );
    let lock_path = PathBuf::from(format!("{}.lock", auth_path.display()));
    let lock_file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)
        .expect("open sidecar lock file");
    lock_file.lock().expect("hold sidecar lock file");

    let endpoints = OAuthEndpoints {
        chatgpt_auth_base: server.url(),
        chatgpt_api_base: format!("{}/v1", server.url()),
        openrouter_base: server.url(),
    };
    let config = chatgpt_config(server.url(), Some(auth_path.clone()), "gpt-test");
    let client = client_with_endpoints(&config, endpoints);
    let mut join = tokio::spawn(async move { client.complete_async("wait for lock").await });

    match tokio::time::timeout(Duration::from_millis(250), &mut join).await {
        Ok(joined) => {
            drop(lock_file);
            panic!("refresh completed while the sidecar lock was held: {joined:?}");
        }
        Err(_) => {
            assert!(
                server.requests().is_empty(),
                "no token request may run before the sidecar lock is released"
            );
        }
    }
    drop(lock_file);

    let completion = tokio::time::timeout(Duration::from_secs(5), join)
        .await
        .expect("refresh unblocks after the sidecar lock is released")
        .expect("refresh task joins")
        .expect("refresh succeeds");
    assert_eq!(completion.content, "unlocked reply");
    let requests = server.requests();
    assert_eq!(
        requests
            .iter()
            .filter(|request| request.path == "/api/accounts/oauth/token")
            .count(),
        1
    );
    let saved = ChatGptCredentials::load(&auth_path).expect("saved credentials");
    assert_eq!(saved.access_token, "after-lock-access");
    assert_eq!(saved.refresh_token, "after-lock-refresh");
}

#[tokio::test]
async fn expired_chatgpt_provider_catalogue_refreshes_and_saves_rotated_credentials() {
    let catalogue = json!({
        "models": [
            {
                "slug": "gpt-catalogue",
                "display_name": "GPT Catalogue",
                "visibility": "list",
                "context_length": 128000,
                "max_output_tokens": 4096
            },
            { "slug": "gpt-hidden", "visibility": "hidden" }
        ]
    })
    .to_string();
    let server = MockServer::start(move |request| match request.path.as_str() {
        "/api/accounts/oauth/token" => (
            200,
            json!({
                "access_token": "catalogue-access",
                "refresh_token": "catalogue-refresh",
                "expires_in": 3600,
                "token_type": "Bearer",
                "scope": "openid chatgpt.tokens.use.direct"
            })
            .to_string(),
        ),
        "/v1/models" => (200, catalogue.clone()),
        _ => (404, "unexpected path".to_owned()),
    });
    let temp = TempDir::new("chatgpt-catalogue-refresh");
    let auth_path = temp.path().join("readyourvid.toml.auth.json");
    save_credentials(
        &auth_path,
        &credentials_with_tokens("expired-access", "old-refresh-token", 0),
    );
    let base = format!("{}/v1", server.url());
    let endpoints = OAuthEndpoints {
        chatgpt_auth_base: server.url(),
        chatgpt_api_base: base.clone(),
        openrouter_base: server.url(),
    };

    let models = fetch_models_for_provider_with_endpoints_async(
        LlmProvider::ChatGpt,
        &base,
        None,
        Some(&auth_path),
        &endpoints,
    )
    .await;

    assert_eq!(ids(&models), vec!["gpt-catalogue"]);
    assert_eq!(models[0].name.as_deref(), Some("GPT Catalogue"));
    assert_eq!(models[0].context_length, Some(128_000));
    assert_eq!(models[0].output_limit, Some(4096));
    let requests = server.requests();
    assert_eq!(requests.len(), 2, "token refresh then models request");
    let token_request = requests
        .iter()
        .find(|request| request.path == "/api/accounts/oauth/token")
        .expect("token refresh request");
    assert!(token_request.body.contains("grant_type=refresh_token"));
    assert!(token_request.body.contains("client_id=oaiapp_test_client"));
    let models_request = requests
        .iter()
        .find(|request| request.path == "/v1/models")
        .expect("models request");
    assert_eq!(models_request.method, "GET");
    assert_eq!(
        models_request.header("authorization"),
        Some("Bearer catalogue-access")
    );
    assert_eq!(models_request.header("x-api-key"), None);

    let saved = ChatGptCredentials::load(&auth_path).expect("saved credentials");
    assert_eq!(saved.access_token, "catalogue-access");
    assert_eq!(saved.refresh_token, "catalogue-refresh");
    assert!(saved.expires_at > now_seconds() + 3000);
    assert!(saved.has_plan_scope());
}

#[tokio::test]
async fn expired_chatgpt_config_catalogue_and_probe_refresh_with_injected_endpoints() {
    let catalogue = json!({
        "models": [
            {
                "slug": "gpt-probe",
                "display_name": "GPT Probe",
                "visibility": "list",
                "context_length": 128000,
                "max_output_tokens": 8192
            }
        ]
    })
    .to_string();
    let server = MockServer::start(move |request| match request.path.as_str() {
        "/api/accounts/oauth/token" => (
            200,
            json!({
                "access_token": "probe-access",
                "refresh_token": "probe-refresh",
                "expires_in": 3600,
                "token_type": "Bearer",
                "scope": "openid chatgpt.tokens.use.direct"
            })
            .to_string(),
        ),
        "/v1/models" => (200, catalogue.clone()),
        _ => (404, "unexpected path".to_owned()),
    });
    let temp = TempDir::new("chatgpt-config-probe-refresh");
    let auth_path = temp.path().join("readyourvid.toml.auth.json");
    let base = format!("{}/v1", server.url());
    let config = chatgpt_config(base.clone(), Some(auth_path.clone()), "gpt-probe");
    let endpoints = OAuthEndpoints {
        chatgpt_auth_base: server.url(),
        chatgpt_api_base: base,
        openrouter_base: server.url(),
    };

    save_credentials(
        &auth_path,
        &credentials_with_tokens("expired-access-one", "old-refresh-one", 0),
    );
    let models = fetch_models_for_config_with_endpoints_async(&config, &endpoints).await;
    assert_eq!(ids(&models), vec!["gpt-probe"]);
    assert_eq!(
        ChatGptCredentials::load(&auth_path)
            .expect("saved after config fetch")
            .access_token,
        "probe-access"
    );

    save_credentials(
        &auth_path,
        &credentials_with_tokens("expired-access-two", "old-refresh-two", 0),
    );
    let client = client_with_endpoints(&config, endpoints);
    assert_eq!(client.probe_context_length_async().await, Some(128_000));

    let requests = server.requests();
    assert_eq!(
        requests
            .iter()
            .filter(|request| request.path == "/api/accounts/oauth/token")
            .count(),
        2,
        "each expired catalogue/probe fetch refreshes once"
    );
    let model_requests: Vec<_> = requests
        .iter()
        .filter(|request| request.path == "/v1/models")
        .collect();
    assert_eq!(model_requests.len(), 2);
    for request in &model_requests {
        assert_eq!(request.header("authorization"), Some("Bearer probe-access"));
    }
    let saved = ChatGptCredentials::load(&auth_path).expect("saved after probe");
    assert_eq!(saved.access_token, "probe-access");
    assert_eq!(saved.refresh_token, "probe-refresh");
}

#[tokio::test]
async fn chatgpt_missing_plan_scope_and_partial_host_id_records_fail_before_requests() {
    let server = MockServer::start(|_| (500, "must not be requested".to_owned()));
    let temp = TempDir::new("chatgpt-invalid-cached");
    let endpoints = OAuthEndpoints {
        chatgpt_auth_base: server.url(),
        chatgpt_api_base: format!("{}/v1", server.url()),
        openrouter_base: server.url(),
    };

    let no_scope_path = temp.path().join("no-scope.auth.json");
    let no_scope = ChatGptCredentials {
        scopes: vec!["openid".to_owned()],
        ..credentials_with_tokens("fresh-access", "fresh-refresh", now_seconds() + 3600)
    };
    save_credentials(&no_scope_path, &no_scope);
    let no_scope_config = chatgpt_config(server.url(), Some(no_scope_path.clone()), "gpt-test");
    let no_scope_client = client_with_endpoints(&no_scope_config, endpoints.clone());
    let error = no_scope_client
        .complete_async("prompt")
        .await
        .expect_err("missing plan scope must fail before inference");
    assert!(
        matches!(error, Error::ChatGptMissingPlanScope),
        "got: {error}"
    );
    let display = error.to_string();
    assert!(
        display.contains("Continue with ChatGPT in Settings on Android")
            && display.contains("`readyourvid serve`")
            && display.contains("/oauth/chatgpt/start"),
        "missing plan scope guidance must name Android Settings and loopback serve: {display}"
    );
    assert!(
        fetch_models_for_config_with_endpoints_async(&no_scope_config, &endpoints)
            .await
            .is_empty(),
        "missing plan scope must fail before a catalogue request"
    );

    let partial_path = temp.path().join("partial-host-id.auth.json");
    let partial = ChatGptCredentials {
        client_id: String::new(),
        ext_agent_host_id: "urn:uuid:11111111-1111-4111-8111-111111111111".to_owned(),
        scopes: vec!["openid".to_owned(), "chatgpt.tokens.use.direct".to_owned()],
        ..ChatGptCredentials::default()
    };
    save_credentials(&partial_path, &partial);
    assert!(!partial.has_usable_tokens());
    let partial_config = chatgpt_config(server.url(), Some(partial_path), "gpt-test");
    let partial_client = client_with_endpoints(&partial_config, endpoints.clone());
    let error = partial_client
        .complete_async("prompt")
        .await
        .expect_err("partial host-id-only record must fail before inference");
    assert!(
        matches!(error, Error::ChatGptCredentialsUnreadable),
        "got: {error}"
    );
    assert_eq!(
        partial_client.probe_context_length_async().await,
        None,
        "a partial record must not probe the provider"
    );
    assert!(
        fetch_models_for_config_with_endpoints_async(&partial_config, &endpoints)
            .await
            .is_empty()
    );

    let no_client_path = temp.path().join("no-client-id.auth.json");
    let no_client = ChatGptCredentials {
        client_id: String::new(),
        ..credentials_with_tokens("access", "refresh", now_seconds() + 3600)
    };
    save_credentials(&no_client_path, &no_client);
    let no_client_config = chatgpt_config(server.url(), Some(no_client_path), "gpt-test");
    let no_client_client = client_with_endpoints(&no_client_config, endpoints);
    let error = no_client_client
        .complete_async("prompt")
        .await
        .expect_err("missing client_id must fail before inference");
    assert!(
        matches!(error, Error::ChatGptCredentialsUnreadable),
        "got: {error}"
    );

    assert!(
        server.requests().is_empty(),
        "invalid cached ChatGPT credentials must not issue any provider request"
    );
}

#[test]
fn chatgpt_model_entries_require_explicit_list_visibility() {
    let document = json!({
        "models": [
            { "slug": "gpt-listed", "visibility": "list", "display_name": "Listed" },
            { "slug": "gpt-missing-visibility", "display_name": "Missing" },
            { "slug": "gpt-hidden", "visibility": "hidden" },
            { "slug": "gpt-empty", "visibility": "" },
            { "id": "gpt-listed-id", "visibility": "list" }
        ]
    });
    let models = parse_models_for_provider(LlmProvider::ChatGpt, &document);
    assert_eq!(ids(&models), vec!["gpt-listed", "gpt-listed-id"]);
    assert_eq!(models[0].name.as_deref(), Some("Listed"));
}

#[test]
fn openrouter_catalogue_accepts_more_than_500_entries_while_generic_parser_stays_capped() {
    let entries: Vec<Value> = (0..600)
        .map(|index| json!({ "id": format!("model-{index}") }))
        .collect();
    let document = json!({ "data": entries });

    let openrouter = parse_models_for_provider(LlmProvider::OpenRouter, &document);
    assert_eq!(openrouter.len(), 600);
    assert_eq!(openrouter[599].id, "model-599");

    let generic = parse_models_for_provider(LlmProvider::OpenAiCompatible, &document);
    assert!(generic.is_empty(), "generic parser stays capped at 500");
    assert!(
        parse_model_list(&document).is_empty(),
        "legacy parser stays capped at 500"
    );

    let over_501: Vec<Value> = (0..501)
        .map(|index| json!({ "id": format!("model-{index}") }))
        .collect();
    let over_501 = json!({ "data": over_501 });
    assert!(parse_model_list(&over_501).is_empty());

    let over_openrouter: Vec<Value> = (0..2001)
        .map(|index| json!({ "id": format!("model-{index}") }))
        .collect();
    let over_openrouter = json!({ "data": over_openrouter });
    assert!(
        parse_models_for_provider(LlmProvider::OpenRouter, &over_openrouter).is_empty(),
        "OpenRouter parser still rejects catalogues over its higher cap"
    );
}

fn run_models_cli(config_contents: &str) -> std::process::Output {
    let temp = TempDir::new("provider-models-cli");
    let bin_dir = temp.path().join("bin");
    let home = temp.path().join("home");
    let cache = temp.path().join("cache");
    for dir in [&bin_dir, &home, &cache] {
        std::fs::create_dir_all(dir).expect("create models cli fixture dir");
    }
    let config_path = temp.path().join("config.toml");
    write_file(&config_path, config_contents);
    let mut command = readyourvid_command(&bin_dir, &home, &cache, temp.path());
    command
        .env_remove("READYOURVID_LLM_PROVIDER")
        .env_remove("READYOURVID_LLM_BASE_URL")
        .env_remove("READYOURVID_LLM_MODEL")
        .env_remove("READYOURVID_LLM_API_KEY");
    command
        .arg("models")
        .arg("--config")
        .arg(&config_path)
        .output()
        .expect("run readyourvid models")
}

#[test]
fn readyourvid_models_sends_native_auth_headers_for_anthropic_and_gemini_keys() {
    let anthropic_body = json!({
        "data": [{
            "id": "claude-models",
            "display_name": "Claude Models",
            "max_input_tokens": 200000,
            "max_output_tokens": 8192
        }]
    })
    .to_string();
    let anthropic_for_server = anthropic_body;
    let server = MockServer::start(move |request| {
        if request.method == "GET" && request.path == "/v1/models?limit=1000" {
            (200, anthropic_for_server.clone())
        } else {
            (404, "unexpected path".to_owned())
        }
    });
    let output = run_models_cli(&format!(
        "provider = \"anthropic\"\nbase_url = \"{}\"\nmodel = \"claude-models\"\n\
         api_key = \"anthropic-models-key\"\n",
        server.url()
    ));
    assert!(
        output.status.success(),
        "anthropic readyourvid models failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("claude-models"), "{stdout}");
    assert!(stdout.contains("[default]"), "{stdout}");
    assert!(stdout.contains("context: 200000"), "{stdout}");
    assert!(!stdout.contains("anthropic-models-key"), "{stdout}");
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].path, "/v1/models?limit=1000");
    assert_eq!(
        requests[0].header("x-api-key"),
        Some("anthropic-models-key")
    );
    assert_eq!(requests[0].header("anthropic-version"), Some("2026-10-21"));
    assert_eq!(requests[0].header("authorization"), None);

    let gemini_body = json!({
        "models": [{
            "name": "models/gemini-models",
            "displayName": "Gemini Models",
            "inputTokenLimit": 1048576,
            "outputTokenLimit": 8192,
            "supportedGenerationMethods": ["generateContent"]
        }]
    })
    .to_string();
    let gemini_for_server = gemini_body;
    let server = MockServer::start(move |request| {
        if request.method == "GET" && request.path == "/v1beta/models?pageSize=1000" {
            (200, gemini_for_server.clone())
        } else {
            (404, "unexpected path".to_owned())
        }
    });
    let output = run_models_cli(&format!(
        "provider = \"gemini\"\nbase_url = \"{}/v1beta\"\nmodel = \"gemini-models\"\n\
         api_key = \"gemini-models-key\"\n",
        server.url()
    ));
    assert!(
        output.status.success(),
        "gemini readyourvid models failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("gemini-models"), "{stdout}");
    assert!(stdout.contains("[default]"), "{stdout}");
    assert!(stdout.contains("context: 1048576"), "{stdout}");
    assert!(!stdout.contains("gemini-models-key"), "{stdout}");
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].path, "/v1beta/models?pageSize=1000");
    assert_eq!(
        requests[0].header("x-goog-api-key"),
        Some("gemini-models-key")
    );
    assert_eq!(requests[0].header("authorization"), None);

    let public_body = json!({ "data": [{ "id": "public-model" }] }).to_string();
    let public_for_server = public_body;
    let server = MockServer::start(move |request| {
        if request.method == "GET" && request.path == "/models" {
            (200, public_for_server.clone())
        } else {
            (404, "unexpected path".to_owned())
        }
    });
    let output = run_models_cli(&format!(
        "provider = \"openai_compatible\"\nbase_url = \"{}\"\nmodel = \"public-model\"\n",
        server.url()
    ));
    assert!(
        output.status.success(),
        "generic public readyourvid models failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("public-model"), "{stdout}");
    assert!(stdout.contains("[default]"), "{stdout}");
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].path, "/models");
    assert_eq!(requests[0].header("authorization"), None);
    assert_eq!(requests[0].header("x-api-key"), None);
    assert_eq!(requests[0].header("x-goog-api-key"), None);
}

#[test]
fn readyourvid_models_empty_catalogue_names_native_provider_endpoints() {
    let empty_data = json!({ "data": [] }).to_string();
    let anthropic_for_server = empty_data.clone();
    let server = MockServer::start(move |request| {
        if request.method == "GET" && request.path == "/v1/models?limit=1000" {
            (200, anthropic_for_server.clone())
        } else {
            (404, "unexpected path".to_owned())
        }
    });
    let output = run_models_cli(&format!(
        "provider = \"anthropic\"\nbase_url = \"{}\"\nmodel = \"claude-test\"\n\
         api_key = \"anthropic-key\"\n",
        server.url()
    ));
    assert!(
        output.status.success(),
        "anthropic empty catalogue must still exit 0: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let expected = format!(
        "No models were returned by {}/v1/models?limit=1000.",
        server.url()
    );
    assert!(stdout.contains(&expected), "{stdout}");
    assert_eq!(server.requests().len(), 1);
    assert_eq!(
        server.requests()[0].header("x-api-key"),
        Some("anthropic-key")
    );

    let empty_models = json!({ "models": [] }).to_string();
    let gemini_for_server = empty_models;
    let server = MockServer::start(move |request| {
        if request.method == "GET" && request.path == "/v1beta/models?pageSize=1000" {
            (200, gemini_for_server.clone())
        } else {
            (404, "unexpected path".to_owned())
        }
    });
    let output = run_models_cli(&format!(
        "provider = \"gemini\"\nbase_url = \"{}/v1beta\"\nmodel = \"gemini-test\"\n\
         api_key = \"gemini-key\"\n",
        server.url()
    ));
    assert!(
        output.status.success(),
        "gemini empty catalogue must still exit 0: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let expected = format!(
        "No models were returned by {}/v1beta/models?pageSize=1000.",
        server.url()
    );
    assert!(stdout.contains(&expected), "{stdout}");
    assert_eq!(server.requests().len(), 1);
    assert_eq!(
        server.requests()[0].header("x-goog-api-key"),
        Some("gemini-key")
    );

    let empty_public = json!({ "data": [] }).to_string();
    let public_for_server = empty_public;
    let server = MockServer::start(move |request| {
        if request.method == "GET" && request.path == "/models" {
            (200, public_for_server.clone())
        } else {
            (404, "unexpected path".to_owned())
        }
    });
    let output = run_models_cli(&format!(
        "provider = \"openai_compatible\"\nbase_url = \"{}\"\nmodel = \"public-model\"\n",
        server.url()
    ));
    assert!(
        output.status.success(),
        "generic empty catalogue must still exit 0: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let expected = format!("No models were returned by {}/models.", server.url());
    assert!(stdout.contains(&expected), "{stdout}");
    assert_eq!(server.requests().len(), 1);
    assert_eq!(server.requests()[0].header("authorization"), None);
}
