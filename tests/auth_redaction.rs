//! Authentication failures must name the status and point at `api_key` without leaking the body.

mod common;

use std::time::Duration;

use common::MockServer;
use readyourvid::config::{ApiKey, LlmConfig};
use readyourvid::error::Error;
use readyourvid::llm::LlmClient;

const SECRET_BODY: &str = "upstream said sk-secret-value is invalid";

fn config(base_url: String) -> LlmConfig {
    LlmConfig {
        base_url,
        model: "test-model".to_owned(),
        api_key: ApiKey::new("test-secret-key"),
        reasoning_effort: None,
    }
}

#[tokio::test]
async fn auth_errors_hide_the_provider_body_for_401_and_403() {
    for status in [401u16, 403] {
        let server = MockServer::start(move |_| (status, SECRET_BODY.to_owned()));
        let client = LlmClient::new(&config(server.url()), Duration::from_secs(5)).expect("client");

        let error = client
            .complete_async("a prompt")
            .await
            .expect_err("auth status fails");

        let detail = match error {
            Error::LlmRequestFailed { attempts, detail } => {
                assert_eq!(attempts, 1, "auth errors must not retry");
                detail
            }
            other => panic!("unexpected error: {other}"),
        };

        assert!(
            detail.contains(&format!("HTTP {status}")),
            "status not named: {detail}"
        );
        assert!(
            detail.contains("api_key"),
            "message must point at api_key: {detail}"
        );
        assert!(
            !detail.contains("sk-") && !detail.contains("sk-secret-value"),
            "provider body leaked: {detail}"
        );
        assert!(
            !detail.contains("upstream said"),
            "provider body leaked: {detail}"
        );
    }
}

#[tokio::test]
async fn auth_errors_do_not_include_even_a_scrubbed_body() {
    for status in [401u16, 403] {
        let body = "distinct-body-marker sk-secret-value-1234 Bearer abc.def".to_owned();
        let server = MockServer::start(move |_| (status, body.clone()));
        let client = LlmClient::new(&config(server.url()), Duration::from_secs(5)).expect("client");

        let error = client
            .complete_async("a prompt")
            .await
            .expect_err("auth status fails");

        let detail = match error {
            Error::LlmRequestFailed { detail, .. } => detail,
            other => panic!("unexpected error: {other}"),
        };

        assert!(
            !detail.contains("distinct-body-marker"),
            "auth errors must not carry the body: {detail}"
        );
        assert!(
            !detail.contains("[redacted]"),
            "auth errors must not carry a scrubbed body either: {detail}"
        );
        assert!(!detail.contains("sk-"), "api key leaked: {detail}");
        assert!(!detail.contains("abc.def"), "bearer token leaked: {detail}");
    }
}
