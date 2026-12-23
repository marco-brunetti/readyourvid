//! Provider usage parsing and the allowance / cost / list_cost precedence.

mod common;

use std::time::Duration;

use common::{MockServer, chat_completion, chat_completion_with_usage};
use readyourvid::config::{ApiKey, LlmConfig};
use readyourvid::llm::{CompletionUsage, LlmClient};
use serde_json::{Value, json};

const MODEL: &str = "test-model";

fn config(base_url: String) -> LlmConfig {
    LlmConfig {
        base_url,
        model: MODEL.to_owned(),
        api_key: ApiKey::new("test-secret-key"),
        reasoning_effort: None,
    }
}

async fn usage_for(usage: Value) -> CompletionUsage {
    let server = MockServer::start(move |_| (200, chat_completion_with_usage("ok", usage.clone())));
    let client = LlmClient::new(&config(server.url()), Duration::from_secs(5)).expect("client");
    client
        .complete_async("a prompt")
        .await
        .expect("request succeeds")
        .usage
}

#[tokio::test]
async fn usage_fields_are_parsed_and_unknown_keys_are_ignored() {
    let usage = usage_for(json!({
        "prompt_tokens": 120,
        "completion_tokens": 45,
        "prompt_tokens_details": { "cached_tokens": 10, "unknown_detail": true },
        "completion_tokens_details": { "reasoning_tokens": 5 },
        "unknown_top_level": { "nested": [1, 2, 3] }
    }))
    .await;

    assert_eq!(usage.prompt_tokens, 120);
    assert_eq!(usage.completion_tokens, 45);
    assert_eq!(usage.cached_tokens, 10);
    assert_eq!(usage.reasoning_tokens, 5);
    assert_eq!(usage.cost_usd, None);
}

#[tokio::test]
async fn absent_usage_fields_default_to_zero() {
    let usage = usage_for(json!({ "prompt_tokens": 7 })).await;

    assert_eq!(usage.prompt_tokens, 7);
    assert_eq!(usage.completion_tokens, 0);
    assert_eq!(usage.cached_tokens, 0);
    assert_eq!(usage.reasoning_tokens, 0);
    assert_eq!(usage.cost_usd, None);
}

#[tokio::test]
async fn a_reply_without_a_usage_object_defaults_every_token_count_to_zero() {
    let server = MockServer::start(|_| (200, chat_completion("ok")));
    let client = LlmClient::new(&config(server.url()), Duration::from_secs(5)).expect("client");

    let usage = client
        .complete_async("a prompt")
        .await
        .expect("request succeeds")
        .usage;

    assert_eq!(usage, CompletionUsage::default());
}

#[tokio::test]
async fn malformed_usage_never_fails_or_retries_a_completion() {
    let zero = CompletionUsage::default();
    let cases = [
        (
            "string token counts",
            json!({ "prompt_tokens": "12", "completion_tokens": "3" }),
            zero,
        ),
        (
            "negative token counts",
            json!({ "prompt_tokens": -5, "completion_tokens": -1 }),
            zero,
        ),
        (
            "float token counts",
            json!({ "prompt_tokens": 12.5, "completion_tokens": 3.0 }),
            zero,
        ),
        (
            "wrong-typed nested details",
            json!({
                "prompt_tokens": 12,
                "completion_tokens": 3,
                "prompt_tokens_details": "not-an-object",
                "completion_tokens_details": { "reasoning_tokens": "5" }
            }),
            CompletionUsage {
                prompt_tokens: 12,
                completion_tokens: 3,
                cached_tokens: 0,
                reasoning_tokens: 0,
                cost_usd: None,
            },
        ),
        ("null usage", Value::Null, zero),
        ("usage as a string", json!("not an object"), zero),
    ];

    for (name, usage_json, expected) in cases {
        let payload = chat_completion_with_usage("ok", usage_json);
        let server = MockServer::start(move |_| (200, payload.clone()));
        let client = LlmClient::new(&config(server.url()), Duration::from_secs(5)).expect("client");

        let completion = client
            .complete_async("a prompt")
            .await
            .unwrap_or_else(|error| panic!("case `{name}` failed: {error}"));

        assert_eq!(completion.content, "ok", "case `{name}`");
        assert_eq!(completion.usage, expected, "case `{name}`");
        assert_eq!(
            server.requests().len(),
            1,
            "case `{name}` must not retry malformed usage"
        );
    }
}

#[tokio::test]
async fn cost_resolution_prefers_allowance_then_cost_then_list_cost() {
    let cases = [
        (
            "allowance wins over both",
            json!({ "opencode": { "allowance": 0.5, "list_cost": 0.2 }, "cost": 0.3 }),
            Some(0.5),
        ),
        (
            "positive cost wins when allowance is absent",
            json!({ "opencode": { "list_cost": 0.2 }, "cost": 0.3 }),
            Some(0.3),
        ),
        (
            "zero allowance falls through to cost",
            json!({ "opencode": { "allowance": 0.0, "list_cost": 0.2 }, "cost": 0.3 }),
            Some(0.3),
        ),
        (
            "list_cost wins when allowance and cost are absent",
            json!({ "opencode": { "list_cost": 0.2 } }),
            Some(0.2),
        ),
        (
            "zero allowance and zero cost fall through to list_cost",
            json!({ "opencode": { "allowance": 0.0, "list_cost": 0.2 }, "cost": 0.0 }),
            Some(0.2),
        ),
        (
            "no cost fields stays unknown",
            json!({ "prompt_tokens": 1 }),
            None,
        ),
        (
            "all zero stays unknown",
            json!({ "opencode": { "allowance": 0.0, "list_cost": 0.0 }, "cost": 0.0 }),
            None,
        ),
    ];

    for (name, usage_json, expected) in cases {
        let usage = usage_for(usage_json).await;
        match (usage.cost_usd, expected) {
            (Some(actual), Some(want)) => assert!(
                (actual - want).abs() < 1e-12,
                "case `{name}`: expected {want}, got {actual}"
            ),
            (None, None) => {}
            (actual, expected) => panic!("case `{name}`: expected {expected:?}, got {actual:?}"),
        }
    }
}
