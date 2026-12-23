//! OpenAI-compatible client behaviour against a local mock provider (decisions 20 and 26).

mod common;

use std::io::Write;
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use common::{MockServer, chat_completion};
use readyourvid::config::{ApiKey, LlmConfig};
use readyourvid::error::Error;
use readyourvid::llm::LlmClient;

const API_KEY: &str = "test-secret-key";

fn config(base_url: String) -> LlmConfig {
    LlmConfig {
        base_url,
        model: "test-model".to_owned(),
        api_key: ApiKey::new(API_KEY),
        reasoning_effort: None,
    }
}

fn probe_client(base_url: String) -> LlmClient {
    LlmClient::new(&config(base_url), Duration::from_secs(5)).expect("client")
}

#[tokio::test]
async fn successful_reply_is_returned_and_key_is_sent_as_bearer_auth() {
    let server = MockServer::start(|_| (200, chat_completion("hello from the model")));
    let client = LlmClient::new(&config(server.url()), Duration::from_secs(5)).expect("client");

    let completion = client
        .complete_async("a prompt")
        .await
        .expect("request succeeds");

    assert_eq!(completion.content, "hello from the model");
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].header("authorization"),
        Some("Bearer test-secret-key")
    );
}

#[tokio::test]
async fn server_error_then_success_is_retried() {
    let server = MockServer::start(|request| {
        if request.index == 0 {
            (500, "temporary failure".to_owned())
        } else {
            (200, chat_completion("recovered"))
        }
    });
    let client = LlmClient::new(&config(server.url()), Duration::from_secs(5)).expect("client");

    let completion = client
        .complete_async("a prompt")
        .await
        .expect("retry recovers");

    assert_eq!(completion.content, "recovered");
    assert_eq!(server.requests().len(), 2);
}

#[tokio::test]
async fn unauthorized_is_not_retried_and_key_never_leaks_into_the_error() {
    let server = MockServer::start(|_| (401, "unauthorized".to_owned()));
    let client = LlmClient::new(&config(server.url()), Duration::from_secs(5)).expect("client");

    let error = client
        .complete_async("a prompt")
        .await
        .expect_err("401 fails");

    assert_eq!(
        server.requests().len(),
        1,
        "non-retryable status must not retry"
    );
    match error {
        Error::LlmRequestFailed { attempts, detail } => {
            assert_eq!(attempts, 1);
            assert!(!detail.contains(API_KEY), "detail leaked the key: {detail}");
        }
        other => panic!("unexpected error: {other}"),
    }
}

#[tokio::test]
async fn probe_reads_context_length_from_a_model_keyed_map() {
    let server =
        MockServer::start(|_| (200, r#"{"test-model":{"context_length":64000}}"#.to_owned()));
    let client = probe_client(server.url());

    assert_eq!(client.probe_context_length_async().await, Some(64_000));
}

#[tokio::test]
async fn probe_reads_context_length_from_a_data_array() {
    let server = MockServer::start(|_| {
        (
            200,
            r#"{"data":[{"id":"other-model","context_length":4096},{"id":"test-model","context_length":32768}]}"#
                .to_owned(),
        )
    });
    let client = probe_client(server.url());

    assert_eq!(client.probe_context_length_async().await, Some(32_768));
}

#[tokio::test]
async fn probe_reads_context_length_from_a_single_model_object() {
    let server = MockServer::start(|_| {
        (
            200,
            r#"{"id":"test-model","context_length":8192}"#.to_owned(),
        )
    });
    let client = probe_client(server.url());

    assert_eq!(client.probe_context_length_async().await, Some(8_192));
}

#[tokio::test]
async fn probe_404_is_silent_and_returns_none() {
    let server = MockServer::start(|_| (404, "no capabilities route".to_owned()));
    let client = probe_client(server.url());

    assert_eq!(client.probe_context_length_async().await, None);
}

#[tokio::test]
async fn probe_timeout_is_silent_and_returns_none() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a hanging provider");
    let address = listener.local_addr().expect("hanging provider address");
    let stop = Arc::new(AtomicBool::new(false));
    let worker_stop = Arc::clone(&stop);
    let worker = thread::spawn(move || {
        let Ok((mut stream, _)) = listener.accept() else {
            return;
        };
        // Hold the connection open without answering, then unblock when the test is done.
        while !worker_stop.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(10));
        }
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n");
    });
    let client = probe_client(format!("http://{address}"));

    let detected = client.probe_context_length_async().await;

    stop.store(true, Ordering::SeqCst);
    let _ = worker.join();
    assert_eq!(detected, None);
}
