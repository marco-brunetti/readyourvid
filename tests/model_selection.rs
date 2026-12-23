//! Model selection: catalogue parsing, `readyourvid models`, `--model` precedence, the web validator,
//! the `(video, model)` cache key, and the index dropdown.
//!
//! Every case is offline and deterministic: a loopback mock provider stands in for the endpoint
//! and a fake `yt-dlp` stands in for ingestion.

mod common;

use std::io::Write;
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use common::{
    FakeYtDlp, MockServer, RecordedRequest, TempDir, UNREACHABLE_LLM, WebServer,
    model_catalogue_json, readyourvid_command, send_text_with_retry, send_with_retry,
    success_provider, write_executable, write_file,
};
use readyourvid::llm::{fetch_models_async, parse_model_list};
use reqwest::redirect::Policy;
use serde_json::{Value, json};

const VIDEO_ID: &str = "testvideo03";

fn ids(models: &[readyourvid::llm::ModelInfo]) -> Vec<&str> {
    models.iter().map(|model| model.id.as_str()).collect()
}

// ---- Catalogue parsing and best-effort fetch ----

#[test]
fn parse_model_list_accepts_data_models_and_bare_arrays() {
    let data = json!({ "data": [{ "id": "from-data" }] });
    let models = json!({ "models": [{ "id": "from-models" }] });
    let bare = json!([{ "id": "from-bare" }]);

    assert_eq!(ids(&parse_model_list(&data)), vec!["from-data"]);
    assert_eq!(ids(&parse_model_list(&models)), vec!["from-models"]);
    assert_eq!(ids(&parse_model_list(&bare)), vec!["from-bare"]);
}

#[test]
fn parse_model_list_reads_nested_limits_and_prices() {
    let document = json!({
        "data": [{
            "id": "deepseek-v4.1-flash",
            "name": "DeepSeek V4.1 Flash",
            "limit": { "context": 131072, "output": 16384 },
            "cost": {
                "text": {
                    "input": { "price": 0.27 },
                    "output": { "price": 1.1 }
                }
            }
        }]
    });

    let models = parse_model_list(&document);

    assert_eq!(models.len(), 1);
    let model = &models[0];
    assert_eq!(model.id, "deepseek-v4.1-flash");
    assert_eq!(model.name.as_deref(), Some("DeepSeek V4.1 Flash"));
    assert_eq!(model.context_length, Some(131_072));
    assert_eq!(model.output_limit, Some(16_384));
    assert!(
        (model.input_price.expect("input price") - 0.27).abs() < 1e-12,
        "unexpected input price: {:?}",
        model.input_price
    );
    assert!(
        (model.output_price.expect("output price") - 1.1).abs() < 1e-12,
        "unexpected output price: {:?}",
        model.output_price
    );
}

#[test]
fn parse_model_list_keeps_missing_fields_absent_never_zero() {
    let document = json!({
        "data": [
            { "id": "bare" },
            { "id": "context-only", "limit": { "context": 4096 } }
        ]
    });

    let models = parse_model_list(&document);

    assert_eq!(models.len(), 2);
    let bare = &models[0];
    assert_eq!(bare.name, None);
    assert_eq!(bare.context_length, None);
    assert_eq!(bare.output_limit, None);
    assert_eq!(bare.input_price, None);
    assert_eq!(bare.output_price, None);

    let context_only = &models[1];
    assert_eq!(context_only.context_length, Some(4096));
    assert_eq!(context_only.output_limit, None);
    assert_eq!(context_only.input_price, None);
    assert_eq!(context_only.output_price, None);
}

#[test]
fn parse_model_list_skips_entries_without_an_id() {
    let document = json!({
        "data": [
            { "name": "no id" },
            { "id": "" },
            { "id": "   " },
            { "id": 42 },
            "not an object",
            { "id": "kept" }
        ]
    });

    assert_eq!(ids(&parse_model_list(&document)), vec!["kept"]);
}

#[tokio::test]
async fn fetch_models_returns_the_catalogue_without_credentials() {
    let server = MockServer::start(|_| (200, model_catalogue_json()));

    let models = fetch_models_async(&server.url(), None).await;

    assert_eq!(ids(&models), vec!["test-model", "other-model"]);
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, "GET");
    assert_eq!(requests[0].path, "/models");
    assert_eq!(
        requests[0].header("authorization"),
        None,
        "a public catalogue fetch must not invent a bearer token"
    );
}

#[tokio::test]
async fn fetch_models_returns_an_empty_list_on_404() {
    let server = MockServer::start(|_| (404, "not found".to_owned()));

    let models = fetch_models_async(&server.url(), None).await;

    assert!(
        models.is_empty(),
        "a 404 must yield an empty list: {models:?}"
    );
}

#[tokio::test]
async fn fetch_models_returns_an_empty_list_on_invalid_json() {
    let server = MockServer::start(|_| (200, "not json".to_owned()));

    let models = fetch_models_async(&server.url(), None).await;

    assert!(
        models.is_empty(),
        "invalid JSON must yield an empty list: {models:?}"
    );
}

#[tokio::test]
async fn fetch_models_returns_an_empty_list_when_the_body_exceeds_four_mebibytes() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind an oversized provider");
    let address = listener.local_addr().expect("oversized provider address");
    let worker = thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let response = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\
                Content-Length: 4194305\r\nConnection: close\r\n\r\n";
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
        }
    });

    let models = fetch_models_async(&format!("http://{address}"), None).await;

    let _ = worker.join();
    assert!(
        models.is_empty(),
        "an oversized body must yield an empty catalogue: {} entries",
        models.len()
    );
}

#[tokio::test]
async fn fetch_models_returns_an_empty_list_when_the_catalogue_exceeds_500_entries() {
    let entries: Vec<Value> = (0..501)
        .map(|index| json!({ "id": format!("model-{index}") }))
        .collect();
    let body = json!({ "data": entries }).to_string();
    let server = MockServer::start(move |_| (200, body.clone()));

    let models = fetch_models_async(&server.url(), None).await;

    assert!(
        models.is_empty(),
        "a catalogue with more than 500 entries must yield an empty list: {} entries",
        models.len()
    );
}

#[tokio::test]
async fn fetch_models_returns_an_empty_list_on_timeout() {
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

    let models = fetch_models_async(&format!("http://{address}"), None).await;

    stop.store(true, Ordering::SeqCst);
    let _ = worker.join();
    assert!(
        models.is_empty(),
        "a timed-out fetch must yield an empty list: {models:?}"
    );
}

// ---- `readyourvid models` CLI ----

fn run_models(base_url: &str, model: Option<&str>) -> Output {
    let temp = TempDir::new("models-cli");
    let bin_dir = temp.path().join("bin");
    let home = temp.path().join("home");
    let cache = temp.path().join("cache");
    for dir in [&bin_dir, &home, &cache] {
        std::fs::create_dir_all(dir).expect("create models fixture dir");
    }
    let config_path = temp.path().join("config.toml");
    let mut config = format!("base_url = \"{base_url}\"\n");
    if let Some(model) = model {
        config.push_str(&format!("model = \"{model}\"\n"));
    }
    write_file(&config_path, &config);

    let mut command = readyourvid_command(&bin_dir, &home, &cache, temp.path());
    command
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

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn readyourvid_models_lists_ids_and_marks_the_default() {
    let server = MockServer::start(|_| (200, model_catalogue_json()));

    let output = run_models(&server.url(), Some("test-model"));

    assert!(
        output.status.success(),
        "readyourvid models failed: {}",
        stderr(&output)
    );
    let text = stdout(&output);
    let default_line = text
        .lines()
        .find(|line| line.starts_with("test-model"))
        .unwrap_or_else(|| panic!("default model missing from:\n{text}"));
    assert!(
        default_line.contains("[default]"),
        "the configured model must be marked: {default_line}"
    );
    assert!(default_line.contains("context: 128000"), "{default_line}");
    assert!(default_line.contains("input: $0.15/M"), "{default_line}");
    assert!(default_line.contains("output: $0.30/M"), "{default_line}");

    let other_line = text
        .lines()
        .find(|line| line.starts_with("other-model"))
        .unwrap_or_else(|| panic!("second model missing from:\n{text}"));
    assert!(
        !other_line.contains("[default]"),
        "only the configured model is the default: {other_line}"
    );
}

#[test]
fn readyourvid_models_reports_an_empty_catalogue() {
    let server = MockServer::start(|_| (200, r#"{"data":[]}"#.to_owned()));

    let output = run_models(&server.url(), Some("test-model"));

    assert!(
        output.status.success(),
        "an empty catalogue is not a failure: {}",
        stderr(&output)
    );
    let text = stdout(&output);
    let expected = format!("No models were returned by {}/models.", server.url());
    assert!(text.contains(&expected), "got:\n{text}");
}

#[test]
fn readyourvid_models_reports_a_default_missing_from_the_catalogue() {
    let server = MockServer::start(|_| {
        (
            200,
            json!({ "data": [{ "id": "other-model" }] }).to_string(),
        )
    });

    let output = run_models(&server.url(), Some("test-model"));

    assert!(
        output.status.success(),
        "a missing default is a notice, not a failure: {}",
        stderr(&output)
    );
    let text = stdout(&output);
    assert!(text.contains("other-model"), "got:\n{text}");
    let expected = format!(
        "Configured default model `test-model` is not in the list returned by {}/models.",
        server.url()
    );
    assert!(text.contains(&expected), "got:\n{text}");
}

// ---- CLI `--model` precedence ----

struct CliSandbox {
    temp: TempDir,
    bin_dir: PathBuf,
    home: PathBuf,
    cache: PathBuf,
    log: PathBuf,
}

impl CliSandbox {
    fn new(fake: &FakeYtDlp) -> Self {
        let temp = TempDir::new("model-cli");
        let bin_dir = temp.path().join("bin");
        let home = temp.path().join("home");
        let cache = temp.path().join("cache");
        for dir in [&bin_dir, &home, &cache] {
            std::fs::create_dir_all(dir).expect("create CLI fixture dir");
        }
        let log = temp.path().join("yt-dlp.log");
        write_executable(&bin_dir.join("yt-dlp"), &fake.script());
        Self {
            temp,
            bin_dir,
            home,
            cache,
            log,
        }
    }

    fn write_config(&self, base_url: &str, model: Option<&str>) {
        let mut config = format!("base_url = \"{base_url}\"\napi_key = \"test-secret-key\"\n");
        if let Some(model) = model {
            config.push_str(&format!("model = \"{model}\"\n"));
        }
        write_file(&self.temp.path().join("readyourvid.toml"), &config);
    }

    fn command(&self) -> Command {
        let mut command =
            readyourvid_command(&self.bin_dir, &self.home, &self.cache, self.temp.path());
        command
            .env_remove("READYOURVID_LLM_BASE_URL")
            .env_remove("READYOURVID_LLM_MODEL")
            .env_remove("READYOURVID_LLM_API_KEY")
            .env("FAKE_YT_DLP_LOG", &self.log);
        command
    }
}

fn chat_requests(server: &MockServer) -> Vec<RecordedRequest> {
    server
        .requests()
        .into_iter()
        .filter(|request| request.is_chat_completion())
        .collect()
}

fn request_model(request: &RecordedRequest) -> Option<String> {
    serde_json::from_str::<Value>(&request.body)
        .ok()
        .and_then(|value| value["model"].as_str().map(str::to_owned))
}

#[test]
fn cli_model_override_beats_the_config_and_reaches_every_request() {
    let sandbox = CliSandbox::new(&FakeYtDlp::new(VIDEO_ID));
    let server = success_provider();
    sandbox.write_config(&server.url(), Some("config-model"));

    let output = sandbox
        .command()
        .args([VIDEO_ID, "--lang", "en", "--model", "cli-model"])
        .output()
        .expect("run readyourvid");

    assert!(output.status.success(), "run failed: {}", stderr(&output));
    let rendered = stdout(&output);
    assert!(
        rendered.contains("model: \"cli-model\""),
        "front matter must record the override:\n{rendered}"
    );
    let requests = chat_requests(&server);
    assert_eq!(
        requests.len(),
        4,
        "one proposal, one summary, and two sections"
    );
    for request in &requests {
        assert_eq!(
            request_model(request).as_deref(),
            Some("cli-model"),
            "every LLM request must use the override: {}",
            request.body
        );
    }
}

#[test]
fn configured_model_is_used_when_no_override_is_passed() {
    let sandbox = CliSandbox::new(&FakeYtDlp::new(VIDEO_ID));
    let server = success_provider();
    sandbox.write_config(&server.url(), Some("config-model"));

    let output = sandbox
        .command()
        .args([VIDEO_ID, "--lang", "en"])
        .output()
        .expect("run readyourvid");

    assert!(output.status.success(), "run failed: {}", stderr(&output));
    let rendered = stdout(&output);
    assert!(
        rendered.contains("model: \"config-model\""),
        "front matter must record the configured model:\n{rendered}"
    );
    let requests = chat_requests(&server);
    assert_eq!(requests.len(), 4);
    for request in &requests {
        assert_eq!(
            request_model(request).as_deref(),
            Some("config-model"),
            "every LLM request must use the configured model: {}",
            request.body
        );
    }
}

#[test]
fn missing_model_without_an_override_is_an_error() {
    let sandbox = CliSandbox::new(&FakeYtDlp::new(VIDEO_ID));
    sandbox.write_config(UNREACHABLE_LLM, None);

    let output = sandbox
        .command()
        .args([VIDEO_ID, "--lang", "en"])
        .output()
        .expect("run readyourvid");

    assert!(!output.status.success(), "a missing model must fail");
    assert_eq!(output.status.code(), Some(1));
    let message = stderr(&output);
    assert!(
        message.contains("LLM config is missing `model`"),
        "unexpected error: {message}"
    );
}

#[test]
fn json_output_records_the_selected_model() {
    let sandbox = CliSandbox::new(&FakeYtDlp::new(VIDEO_ID));
    let server = success_provider();
    sandbox.write_config(&server.url(), Some("config-model"));

    let output = sandbox
        .command()
        .args([VIDEO_ID, "--lang", "en", "--json", "--model", "json-model"])
        .output()
        .expect("run readyourvid");

    assert!(output.status.success(), "run failed: {}", stderr(&output));
    let value: Value = serde_json::from_str(&stdout(&output)).expect("stdout must be valid JSON");
    assert_eq!(value["model"].as_str(), Some("json-model"));
    let requests = chat_requests(&server);
    assert_eq!(requests.len(), 4);
    for request in &requests {
        assert_eq!(request_model(request).as_deref(), Some("json-model"));
    }
}

// ---- Web helpers ----

fn web_client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(Policy::none())
        .build()
        .expect("build HTTP client")
}

async fn post_form(server: &WebServer, fields: Vec<(&'static str, String)>) -> reqwest::Response {
    send_with_retry(|| web_client().post(server.url("/")).form(&fields).send())
        .await
        .expect("POST /")
}

async fn get_text(server: &WebServer, path: &str) -> (reqwest::StatusCode, String) {
    let client = reqwest::Client::new();
    let url = server.url(path);
    send_text_with_retry(|| client.get(&url).send())
        .await
        .expect("GET request")
}

fn sse_data(body: &str) -> Vec<Value> {
    body.split("\n\n")
        .flat_map(|chunk| chunk.lines())
        .filter_map(|line| line.strip_prefix("data:"))
        .map(|data| {
            serde_json::from_str::<Value>(data.trim_start())
                .unwrap_or_else(|error| panic!("SSE data is not JSON: {error}: {data}"))
        })
        .collect()
}

// ---- SSE payload shape ----

#[tokio::test]
async fn sse_payloads_do_not_carry_a_model_field() {
    let mock = success_provider();
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), &mock.url());

    let (status, body) = get_text(
        &server,
        &format!("/api/article/{VIDEO_ID}/stream?model=other-model"),
    )
    .await;

    assert_eq!(status, reqwest::StatusCode::OK);
    assert!(body.contains("event: done"), "{body}");
    let payloads = sse_data(&body);
    assert!(!payloads.is_empty(), "the stream must carry frames: {body}");
    for payload in &payloads {
        assert!(
            payload.get("model").is_none(),
            "an SSE payload must not carry model: {payload}"
        );
    }
    server.stop_and_assert_free();
}

// ---- Web validation ----

#[tokio::test]
async fn post_rejects_an_unknown_model_with_400() {
    let mock = success_provider();
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), &mock.url());

    let response = post_form(
        &server,
        vec![
            ("url", VIDEO_ID.to_owned()),
            ("model", "not-in-the-list".to_owned()),
        ],
    )
    .await;

    assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);
    assert!(
        response.headers().get("location").is_none(),
        "an unknown model must not redirect"
    );
    let body = response.text().await.expect("body");
    assert!(
        body.contains("That model is not in the endpoint") && body.contains("model list"),
        "{body}"
    );
    assert!(
        !mock
            .requests()
            .iter()
            .any(|request| request.is_chat_completion()),
        "an unknown model must not start generation"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn article_page_rejects_an_unknown_model_with_400() {
    let mock = success_provider();
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), &mock.url());

    let (status, _) = get_text(
        &server,
        &format!("/article/{VIDEO_ID}?model=not-in-the-list"),
    )
    .await;

    assert_eq!(status, reqwest::StatusCode::BAD_REQUEST);
    server.stop_and_assert_free();
}

#[tokio::test]
async fn stream_rejects_an_unknown_model_with_400() {
    let mock = success_provider();
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), &mock.url());

    let (status, _) = get_text(
        &server,
        &format!("/api/article/{VIDEO_ID}/stream?model=not-in-the-list"),
    )
    .await;

    assert_eq!(status, reqwest::StatusCode::BAD_REQUEST);
    assert!(
        !mock
            .requests()
            .iter()
            .any(|request| request.is_chat_completion()),
        "an unknown model must not start generation"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn post_redirects_a_known_non_default_model_to_prepare_with_the_model_query() {
    let mock = success_provider();
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), &mock.url());

    let response = post_form(
        &server,
        vec![
            ("url", VIDEO_ID.to_owned()),
            ("model", "other-model".to_owned()),
        ],
    )
    .await;

    assert_eq!(response.status(), reqwest::StatusCode::SEE_OTHER);
    let location = response
        .headers()
        .get("location")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    assert_eq!(
        location.as_deref(),
        Some(format!("/prepare/{VIDEO_ID}?model=other-model").as_str())
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn article_page_accepts_a_known_model() {
    let mock = success_provider();
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), &mock.url());

    let (status, body) = get_text(&server, &format!("/article/{VIDEO_ID}?model=other-model")).await;

    assert_eq!(status, reqwest::StatusCode::OK);
    assert!(body.contains("data-model=\"other-model\""), "{body}");
    server.stop_and_assert_free();
}

#[tokio::test]
async fn stream_accepts_a_known_model_and_uses_it_for_every_request() {
    let mock = success_provider();
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), &mock.url());

    let (status, body) = get_text(
        &server,
        &format!("/api/article/{VIDEO_ID}/stream?model=other-model"),
    )
    .await;

    assert_eq!(status, reqwest::StatusCode::OK);
    assert!(body.contains("event: done"), "{body}");
    let requests = chat_requests(&mock);
    assert_eq!(requests.len(), 4);
    for request in &requests {
        assert_eq!(request_model(request).as_deref(), Some("other-model"));
    }
    server.stop_and_assert_free();
}

#[tokio::test]
async fn blank_model_means_the_default() {
    let mock = success_provider();
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), &mock.url());

    let response = post_form(
        &server,
        vec![("url", VIDEO_ID.to_owned()), ("model", String::new())],
    )
    .await;
    assert_eq!(response.status(), reqwest::StatusCode::SEE_OTHER);
    let location = response
        .headers()
        .get("location")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    assert_eq!(
        location.as_deref(),
        Some(format!("/prepare/{VIDEO_ID}").as_str()),
        "a blank model must redirect without a model query"
    );

    let (status, body) = get_text(&server, &format!("/article/{VIDEO_ID}?model=")).await;
    assert_eq!(status, reqwest::StatusCode::OK);
    assert!(body.contains("data-model=\"test-model\""), "{body}");
    server.stop_and_assert_free();
}

#[tokio::test]
async fn empty_catalogue_accepts_only_the_configured_default() {
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), UNREACHABLE_LLM);

    let unknown_post = post_form(
        &server,
        vec![
            ("url", VIDEO_ID.to_owned()),
            ("model", "other-model".to_owned()),
        ],
    )
    .await;
    assert_eq!(unknown_post.status(), reqwest::StatusCode::BAD_REQUEST);

    let unknown_article =
        get_text(&server, &format!("/article/{VIDEO_ID}?model=other-model")).await;
    assert_eq!(unknown_article.0, reqwest::StatusCode::BAD_REQUEST);

    let unknown_stream = get_text(
        &server,
        &format!("/api/article/{VIDEO_ID}/stream?model=other-model"),
    )
    .await;
    assert_eq!(unknown_stream.0, reqwest::StatusCode::BAD_REQUEST);

    let default_post = post_form(
        &server,
        vec![
            ("url", VIDEO_ID.to_owned()),
            ("model", "test-model".to_owned()),
        ],
    )
    .await;
    assert_eq!(default_post.status(), reqwest::StatusCode::SEE_OTHER);

    let default_article = get_text(&server, &format!("/article/{VIDEO_ID}?model=test-model")).await;
    assert_eq!(default_article.0, reqwest::StatusCode::OK);
    assert!(
        default_article.1.contains("data-model=\"test-model\""),
        "{}",
        default_article.1
    );
    server.stop_and_assert_free();
}

fn provider_without_the_configured_default() -> MockServer {
    MockServer::start(|request| {
        if request.method == "GET" && request.path == "/models" {
            return (
                200,
                json!({ "data": [{ "id": "other-model" }] }).to_string(),
            );
        }
        let body = &request.body;
        if body.contains("You split a YouTube transcript") {
            (
                200,
                common::chat_completion(
                    r#"{"sections":[{"title":"A","start":0},{"title":"B","start":60}]}"#,
                ),
            )
        } else if body.contains("You summarise a YouTube transcript") {
            (
                200,
                common::chat_completion(r#"{"summary":"A summary.","key_points":["one"]}"#),
            )
        } else if body.contains("You rewrite one section") {
            (
                200,
                common::chat_completion("Grounded prose without citations."),
            )
        } else {
            (500, "unexpected prompt".to_owned())
        }
    })
}

#[tokio::test]
async fn configured_default_absent_from_catalogue_still_generates_on_the_web() {
    let mock = provider_without_the_configured_default();
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), &mock.url());

    let (status, shell) = get_text(&server, &format!("/article/{VIDEO_ID}")).await;
    assert_eq!(status, reqwest::StatusCode::OK);
    assert!(
        shell.contains("data-model=\"test-model\""),
        "the shell must carry the configured default: {shell}"
    );

    let (status, body) = get_text(
        &server,
        &format!("/api/article/{VIDEO_ID}/stream?model=test-model"),
    )
    .await;
    assert_eq!(
        status,
        reqwest::StatusCode::OK,
        "the default the page streams must not be rejected: {body}"
    );
    assert!(body.contains("event: done"), "{body}");
    let requests = chat_requests(&mock);
    assert_eq!(requests.len(), 4);
    for request in &requests {
        assert_eq!(request_model(request).as_deref(), Some("test-model"));
    }
    server.stop_and_assert_free();
}

#[tokio::test]
async fn serve_model_override_becomes_the_server_default() {
    let mock = success_provider();
    let mut server =
        WebServer::start_with_model(&FakeYtDlp::new(VIDEO_ID), &mock.url(), "other-model");

    let (status, index) = get_text(&server, "/").await;
    assert_eq!(status, reqwest::StatusCode::OK);
    assert!(index.contains("value=\"other-model\" selected"), "{index}");
    assert!(
        !index.contains("value=\"test-model\" selected"),
        "the serve override replaces the configured default: {index}"
    );

    let (status, body) = get_text(&server, &format!("/api/article/{VIDEO_ID}/stream")).await;
    assert_eq!(status, reqwest::StatusCode::OK);
    assert!(body.contains("event: done"), "{body}");
    let requests = chat_requests(&mock);
    assert_eq!(requests.len(), 4);
    for request in &requests {
        assert_eq!(
            request_model(request).as_deref(),
            Some("other-model"),
            "the serve override must reach every LLM request: {}",
            request.body
        );
    }
    server.stop_and_assert_free();
}

// ---- Cache key separation ----

#[tokio::test]
async fn one_video_under_two_models_generates_and_caches_separately() {
    let mock = success_provider();
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), &mock.url());
    let other_path = format!("/api/article/{VIDEO_ID}/stream?model=other-model");
    let default_path = format!("/api/article/{VIDEO_ID}/stream?model=test-model");

    let (status, body) = get_text(&server, &other_path).await;
    assert_eq!(status, reqwest::StatusCode::OK);
    assert!(body.contains("event: done"), "{body}");
    let after_first = mock.requests();
    let first_chat: Vec<_> = after_first
        .iter()
        .filter(|request| request.is_chat_completion())
        .collect();
    assert_eq!(first_chat.len(), 4, "one generation for other-model");
    for request in &first_chat {
        assert_eq!(request_model(request).as_deref(), Some("other-model"));
    }

    let (status, body) = get_text(&server, &default_path).await;
    assert_eq!(status, reqwest::StatusCode::OK);
    assert!(body.contains("event: done"), "{body}");
    let after_second = mock.requests();
    let second_chat: Vec<_> = after_second[after_first.len()..]
        .iter()
        .filter(|request| request.is_chat_completion())
        .collect();
    assert_eq!(
        second_chat.len(),
        4,
        "the second model must generate its own article"
    );
    for request in &second_chat {
        assert_eq!(request_model(request).as_deref(), Some("test-model"));
    }
    assert_eq!(
        after_second
            .iter()
            .filter(|request| request.body.contains("You summarise a YouTube transcript"))
            .count(),
        2,
        "two models for one video must produce two generations"
    );

    let count_after_second = after_second.len();
    let (status, body) = get_text(&server, &other_path).await;
    assert_eq!(status, reqwest::StatusCode::OK);
    assert!(body.contains("event: done"), "{body}");
    assert_eq!(
        mock.requests().len(),
        count_after_second,
        "a second request for the same (video, model) must reuse the cache"
    );

    let other_article = get_text(&server, &format!("/article/{VIDEO_ID}?model=other-model")).await;
    assert_eq!(other_article.0, reqwest::StatusCode::OK);
    assert!(other_article.1.contains("data-model=\"other-model\""));
    let default_article = get_text(&server, &format!("/article/{VIDEO_ID}?model=test-model")).await;
    assert_eq!(default_article.0, reqwest::StatusCode::OK);
    assert!(default_article.1.contains("data-model=\"test-model\""));
    assert_eq!(
        mock.requests().len(),
        count_after_second,
        "cached article pages must not call the LLM"
    );
    server.stop_and_assert_free();
}

// ---- Index dropdown ----

#[tokio::test]
async fn index_renders_the_dropdown_with_the_default_selected() {
    let mock = success_provider();
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), &mock.url());

    let (status, body) = get_text(&server, "/").await;

    assert_eq!(status, reqwest::StatusCode::OK);
    assert!(
        body.contains("<select id=\"model\" name=\"model\">"),
        "{body}"
    );
    assert!(body.contains("value=\"test-model\" selected"), "{body}");
    assert!(body.contains("value=\"other-model\""), "{body}");
    assert!(
        !body.contains("value=\"other-model\" selected"),
        "only the configured default is selected: {body}"
    );
    assert!(body.contains("context 128,000"), "{body}");
    assert!(body.contains("input $0.15/M"), "{body}");
    assert!(body.contains("output $0.30/M"), "{body}");
    assert!(
        !body.contains("no model list was returned"),
        "a non-empty catalogue must not show the hint: {body}"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn index_hides_the_dropdown_and_shows_a_hint_when_the_catalogue_is_empty() {
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), UNREACHABLE_LLM);

    let (status, body) = get_text(&server, "/").await;

    assert_eq!(status, reqwest::StatusCode::OK);
    assert!(
        !body.contains("<select"),
        "an empty catalogue must render no selector: {body}"
    );
    assert!(
        !body.contains("name=\"model\""),
        "an empty catalogue must render no model field: {body}"
    );
    assert!(body.contains("no model list was returned"), "{body}");
    assert!(
        body.contains("test-model"),
        "the hint should name the configured model: {body}"
    );
    server.stop_and_assert_free();
}
