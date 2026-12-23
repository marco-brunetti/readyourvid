//! A 5xx provider body keeps useful text, redacts credentials, and is capped in length.

mod common;

use std::time::Duration;

use common::MockServer;
use readyourvid::config::{ApiKey, LlmConfig};
use readyourvid::error::Error;
use readyourvid::llm::LlmClient;

fn config(base_url: String) -> LlmConfig {
    LlmConfig {
        base_url,
        model: "test-model".to_owned(),
        api_key: ApiKey::new("test-secret-key"),
        reasoning_effort: None,
    }
}

async fn server_error_detail(body: String) -> String {
    let server = MockServer::start(move |_| (500, body.clone()));
    let client = LlmClient::new(&config(server.url()), Duration::from_secs(5)).expect("client");
    let error = client
        .complete_async("a prompt")
        .await
        .expect_err("a 5xx fails");
    match error {
        Error::LlmRequestFailed { detail, .. } => detail,
        other => panic!("unexpected error: {other}"),
    }
}

#[tokio::test]
async fn a_server_error_body_keeps_useful_text_but_redacts_credentials() {
    let body = format!(
        "upstream is having trouble: sk-secret-value-1234 Bearer abc.def {}",
        "x".repeat(1800)
    );

    let detail = server_error_detail(body).await;

    assert!(
        detail.contains("upstream is having trouble"),
        "useful body text must survive: {detail}"
    );
    assert!(
        !detail.contains("sk-secret-value-1234") && !detail.contains("sk-"),
        "api key leaked: {detail}"
    );
    assert!(
        !detail.contains("abc.def") && !detail.contains("Bearer abc.def"),
        "bearer token leaked: {detail}"
    );
}

#[tokio::test]
async fn bearer_tokens_with_any_separator_are_redacted() {
    let body = "err Bearer\talpha-secret-token and Bearer\nbeta-secret-token and \
                Bearer  gamma-secret-token and bearer delta-secret-token done"
        .to_owned();

    let detail = server_error_detail(body).await;

    for token in [
        "alpha-secret-token",
        "beta-secret-token",
        "gamma-secret-token",
        "delta-secret-token",
    ] {
        assert!(!detail.contains(token), "token `{token}` leaked: {detail}");
    }
    assert!(
        !detail.to_ascii_lowercase().contains("bearer"),
        "the keyword must be consumed by redaction: {detail}"
    );
    assert!(
        detail.contains("err") && detail.contains("done"),
        "surrounding text must survive: {detail}"
    );
}

#[tokio::test]
async fn sk_keys_are_redacted_on_token_boundaries_only() {
    let body = "key sk-abc123 here while task-force and disk-usage stay".to_owned();

    let detail = server_error_detail(body).await;

    assert!(
        !detail.contains("sk-abc123"),
        "short api key leaked: {detail}"
    );
    assert!(
        detail.contains("[redacted]"),
        "the key should be replaced with the marker: {detail}"
    );
    assert!(
        detail.contains("task-force"),
        "prose must not be treated as a key: {detail}"
    );
    assert!(
        detail.contains("disk-usage"),
        "prose must not be treated as a key: {detail}"
    );
}

#[tokio::test]
async fn a_server_error_body_is_capped_at_the_documented_length() {
    let body = "x".repeat(2000);

    let detail = server_error_detail(body).await;

    let scrubbed = detail
        .strip_prefix("HTTP 500: ")
        .unwrap_or_else(|| panic!("unexpected detail shape: {detail}"));
    let length = scrubbed.chars().count();
    assert!(
        length <= 503,
        "scrubbed body is {length} chars, above the 503 cap: {scrubbed}"
    );
    assert!(
        length > 500,
        "a 2000-character body should reach the cap, got {length}"
    );
    assert!(
        scrubbed.ends_with("..."),
        "a truncated body should be marked: {scrubbed}"
    );
}
