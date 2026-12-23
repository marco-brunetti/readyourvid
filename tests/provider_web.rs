//! Provider-aware web catalogue, model selection, ChatGPT Responses pipeline, and cache identity.

mod common;

use std::net::Ipv4Addr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use common::{FakeYtDlp, MockServer, TempDir, WebServer, send_text_with_retry, write_file};
use readyourvid::article::{Article, ArticleSection, CompressionBand, Summary, Usage};
use readyourvid::config::{LlmProvider, oauth_credentials_path_for};
use readyourvid::oauth::ChatGptCredentials;
use readyourvid::segment::{Section, SegmentationMode};
use readyourvid::web::cache::ArticleCache;
use readyourvid::web::{ServerHandle, start_server_async};
use serde_json::{Value, json};

const VIDEO_ID: &str = "testvideo03";

fn now_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

fn client() -> reqwest::Client {
    reqwest::Client::new()
}

async fn get_text(server: &WebServer, path: &str) -> (reqwest::StatusCode, String) {
    let client = client();
    let url = server.url(path);
    send_text_with_retry(|| client.get(&url).send())
        .await
        .unwrap_or_else(|error| panic!("GET {path}: {error}"))
}

async fn stop_server(mut handle: ServerHandle) {
    handle.shutdown();
    handle
        .wait_async()
        .await
        .expect("server shuts down cleanly");
}

fn done_event(body: &str) -> Value {
    for chunk in body.split("\n\n") {
        let mut event = None;
        let mut data = String::new();
        for line in chunk.lines() {
            if let Some(value) = line.strip_prefix("event:") {
                event = Some(value.trim().to_owned());
            } else if let Some(value) = line.strip_prefix("data:") {
                if !data.is_empty() {
                    data.push('\n');
                }
                data.push_str(value.trim_start());
            }
        }
        if event.as_deref() == Some("done") {
            return serde_json::from_str(&data).expect("done event JSON");
        }
    }
    panic!("no done event in stream:\n{body}");
}

fn article_content_for_prompt(prompt: &str) -> Option<&'static str> {
    if prompt.contains("You split a YouTube transcript") {
        Some(r#"{"sections":[{"title":"A","start":0},{"title":"B","start":60}]}"#)
    } else if prompt.contains("You summarise a YouTube transcript") {
        Some(r#"{"summary":"A summary.","key_points":["one"]}"#)
    } else if prompt.contains("You rewrite one section") {
        Some("Grounded prose without citations.")
    } else {
        None
    }
}

fn provider_article_content(prompt: &str, summary: &str, prose: &str) -> Option<String> {
    if prompt.contains("You split a YouTube transcript") {
        Some(r#"{"sections":[{"title":"A","start":0},{"title":"B","start":60}]}"#.to_owned())
    } else if prompt.contains("You summarise a YouTube transcript") {
        Some(format!(r#"{{"summary":"{summary}","key_points":["one"]}}"#))
    } else if prompt.contains("You rewrite one section") {
        Some(prose.to_owned())
    } else {
        None
    }
}

fn chatgpt_sse(content: &str) -> String {
    let events = [
        json!({"type": "response.created", "response": {"id": "resp_web"}}),
        json!({"type": "response.output_text.delta", "delta": content}),
        json!({
            "type": "response.completed",
            "response": {
                "id": "resp_web",
                "usage": {
                    "input_tokens": 10,
                    "output_tokens": 5,
                    "input_tokens_details": { "cached_tokens": 1 },
                    "output_tokens_details": { "reasoning_tokens": 0 }
                }
            }
        }),
    ];
    events
        .iter()
        .map(|event| {
            format!(
                "event: {}\ndata: {}\n\n",
                event["type"].as_str().unwrap_or("message"),
                event
            )
        })
        .collect()
}

fn sample_article(id: &str, model: &str, title: &str, summary: &str) -> Article {
    Article {
        title: title.to_owned(),
        url: format!("https://www.youtube.com/watch?v={id}"),
        video_id: id.to_owned(),
        language: "en".to_owned(),
        segmentation: SegmentationMode::Proposed,
        prompt_hash: "hash".to_owned(),
        model: model.to_owned(),
        compression_band: CompressionBand::standard(),
        usage: Usage {
            prompt_tokens: 100,
            completion_tokens: 20,
            cached_tokens: 0,
            reasoning_tokens: 0,
            cost_usd: Some(0.01),
        },
        summary: Summary {
            summary: summary.to_owned(),
            key_points: vec!["a point".to_owned()],
        },
        sections: vec![ArticleSection {
            section: Section {
                title: "Part".to_owned(),
                start: 0.0,
                end: 60.0,
            },
            prose: "Prose.".to_owned(),
        }],
    }
}

async fn generate_cached(
    cache: &ArticleCache,
    video_id: &str,
    key_model: &str,
    language: &str,
    article: Article,
) -> bool {
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_clone = Arc::clone(&calls);
    let mut stream = cache.stream_with_language(video_id, key_model, language, move |_| {
        calls_clone.fetch_add(1, Ordering::SeqCst);
        async move { Ok(article) }
    });
    while stream.next_async().await.is_some() {}
    calls.load(Ordering::SeqCst) == 1
}

#[tokio::test]
async fn provider_qualified_cache_keys_keep_same_model_id_separate_and_metadata_real() {
    let cache = ArticleCache::new();
    let anthropic = sample_article(
        "vid",
        "shared-model",
        "Anthropic title",
        "Anthropic summary.",
    );
    assert!(generate_cached(&cache, "vid", "anthropic:shared-model", "en", anthropic,).await);
    assert!(
        cache
            .cached_for("vid", "anthropic:shared-model", "en")
            .is_some()
    );
    assert!(
        cache
            .cached_for("vid", "openrouter:shared-model", "en")
            .is_none(),
        "a different provider with the same model id must not share the cached article"
    );

    let openrouter = sample_article(
        "vid",
        "shared-model",
        "OpenRouter title",
        "OpenRouter summary.",
    );
    assert!(generate_cached(&cache, "vid", "openrouter:shared-model", "en", openrouter,).await);
    let anthropic_article = cache
        .cached_for("vid", "anthropic:shared-model", "en")
        .expect("anthropic article cached");
    let openrouter_article = cache
        .cached_for("vid", "openrouter:shared-model", "en")
        .expect("openrouter article cached");
    assert_eq!(anthropic_article.title, "Anthropic title");
    assert_eq!(openrouter_article.title, "OpenRouter title");
    assert_eq!(anthropic_article.model, "shared-model");
    assert_eq!(openrouter_article.model, "shared-model");

    assert!(
        cache
            .cached_for("vid", "anthropic:shared-model", "pt-BR")
            .is_none(),
        "language remains part of the qualified key"
    );

    let calls = Arc::new(AtomicUsize::new(0));
    let calls_clone = Arc::clone(&calls);
    let mut replay =
        cache.stream_with_language("vid", "anthropic:shared-model", "pt-BR", move |_| {
            calls_clone.fetch_add(1, Ordering::SeqCst);
            let article = sample_article("vid", "shared-model", "Translated", "Translated.");
            async move { Ok(article) }
        });
    while replay.next_async().await.is_some() {}
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        cache
            .cached_for("vid", "anthropic:shared-model", "pt-BR")
            .expect("translated article")
            .model,
        "shared-model"
    );

    // A cached provider-qualified key replays without generating again.
    let replay_calls = Arc::new(AtomicUsize::new(0));
    let replay_clone = Arc::clone(&replay_calls);
    let mut stream = cache.stream_with_language("vid", "anthropic:shared-model", "en", move |_| {
        replay_clone.fetch_add(1, Ordering::SeqCst);
        let article = sample_article("vid", "shared-model", "Should not run", "Nope.");
        async move { Ok(article) }
    });
    while stream.next_async().await.is_some() {}
    assert_eq!(
        replay_calls.load(Ordering::SeqCst),
        0,
        "same provider/model/language must reuse the cache"
    );
}

#[tokio::test]
async fn web_anthropic_catalogue_selection_and_generation_use_messages_adapter() {
    let server =
        MockServer::start(
            |request| match (request.method.as_str(), request.path.as_str()) {
                ("GET", "/v1/models?limit=1000") => (
                    200,
                    json!({
                        "data": [
                            {
                                "id": "claude-test",
                                "display_name": "Claude Test",
                                "max_input_tokens": 200000,
                                "max_output_tokens": 8192
                            },
                            {
                                "id": "claude-other",
                                "display_name": "Claude Other",
                                "max_input_tokens": 100000,
                                "max_output_tokens": 4096
                            }
                        ]
                    })
                    .to_string(),
                ),
                ("POST", "/v1/messages") => {
                    let body: Value =
                        serde_json::from_str(&request.body).expect("anthropic request JSON");
                    let prompt = body["messages"][0]["content"].as_str().unwrap_or("");
                    match article_content_for_prompt(prompt) {
                        Some(content) => (
                            200,
                            json!({
                                "content": [{ "type": "text", "text": content }],
                                "usage": { "input_tokens": 10, "output_tokens": 5 }
                            })
                            .to_string(),
                        ),
                        None => (500, "unexpected prompt".to_owned()),
                    }
                }
                _ => (404, "unexpected endpoint".to_owned()),
            },
        );
    let config = format!(
        "provider = \"anthropic\"\nbase_url = \"{}\"\nmodel = \"claude-test\"\napi_key = \"anth-web-secret\"\n",
        server.url()
    );
    let mut web_server = WebServer::start_with_config(&FakeYtDlp::new(VIDEO_ID), &config);

    let (status, index) = get_text(&web_server, "/").await;
    assert_eq!(status, reqwest::StatusCode::OK);
    assert!(
        index.contains("value=\"claude-test\" selected"),
        "default model missing from dropdown: {index}"
    );
    assert!(
        index.contains("value=\"claude-other\""),
        "secondary catalogue model missing: {index}"
    );
    assert!(
        index.contains("context 100,000"),
        "provider catalogue metadata missing: {index}"
    );
    assert!(
        !index.contains("anth-web-secret"),
        "key leaked into page: {index}"
    );

    let (status, stream) = get_text(
        &web_server,
        &format!("/api/article/{VIDEO_ID}/stream?model=claude-other"),
    )
    .await;
    assert_eq!(status, reqwest::StatusCode::OK, "{stream}");
    assert!(stream.contains("event: done"), "{stream}");
    let done = done_event(&stream);
    assert_eq!(done["usage"]["prompt_tokens"].as_u64(), Some(40));
    assert_eq!(done["usage"]["completion_tokens"].as_u64(), Some(20));
    assert!(done["usage"]["cost_usd"].is_null(), "{done}");
    assert!(done["session"]["cost_usd"].is_null(), "{done}");

    let requests = server.requests();
    let messages: Vec<_> = requests
        .iter()
        .filter(|request| request.method == "POST" && request.path == "/v1/messages")
        .collect();
    assert_eq!(messages.len(), 4, "proposal, summary, and two sections");
    for request in &messages {
        assert_eq!(request.header("x-api-key"), Some("anth-web-secret"));
        assert_eq!(request.header("anthropic-version"), Some("2026-10-21"));
        assert_eq!(request.header("authorization"), None);
        let body: Value = serde_json::from_str(&request.body).expect("request JSON");
        assert_eq!(body["model"], "claude-other");
        assert_eq!(body["max_tokens"], 8192);
    }

    let (status, article) = get_text(
        &web_server,
        &format!("/article/{VIDEO_ID}?model=claude-other"),
    )
    .await;
    assert_eq!(status, reqwest::StatusCode::OK);
    assert!(
        article.contains("data-model=\"claude-other\""),
        "article metadata leaked a qualified key or lost the model: {article}"
    );
    assert!(article.contains("<dd>claude-other</dd>"), "{article}");
    assert!(
        !article.contains("anthropic:claude-other"),
        "article metadata must keep the real model id: {article}"
    );
    assert!(
        article.contains("id=\"article-cost\" hidden"),
        "an unpriced provider must hide cost: {article}"
    );
    let after_article = server
        .requests()
        .iter()
        .filter(|request| request.method == "POST" && request.path == "/v1/messages")
        .count();
    assert_eq!(
        after_article, 4,
        "the cached article page must not trigger a new generation"
    );

    web_server.stop_and_assert_free();
}

#[tokio::test]
async fn web_chatgpt_uses_responses_unknown_cost_and_real_model_metadata() {
    let models_body = json!({
        "models": [
            {
                "slug": "shared-model",
                "display_name": "Shared Model",
                "visibility": "list",
                "context_length": 128000
            },
            { "slug": "hidden-model", "visibility": "hidden" }
        ]
    })
    .to_string();
    let models_for_server = models_body.clone();
    let server =
        MockServer::start(
            move |request| match (request.method.as_str(), request.path.as_str()) {
                ("GET", "/models") => {
                    if request.header("authorization") == Some("Bearer cg-web-access") {
                        (200, models_for_server.clone())
                    } else {
                        (401, "bad model credential".to_owned())
                    }
                }
                ("POST", "/responses") => {
                    if request.header("authorization") != Some("Bearer cg-web-access") {
                        return (401, "bad response credential".to_owned());
                    }
                    let body: Value =
                        serde_json::from_str(&request.body).expect("responses request JSON");
                    let prompt = body["input"][0]["content"].as_str().unwrap_or("");
                    match article_content_for_prompt(prompt) {
                        Some(content) => (200, chatgpt_sse(content)),
                        None => (500, "unexpected prompt".to_owned()),
                    }
                }
                _ => (404, "unexpected endpoint".to_owned()),
            },
        );
    let credentials = ChatGptCredentials {
        client_id: "oaiapp_web".to_owned(),
        ext_agent_host_id: "urn:uuid:bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb".to_owned(),
        subject: Some("web-user".to_owned()),
        email: Some("web@example.test".to_owned()),
        id_token: "web-id-token".to_owned(),
        access_token: "cg-web-access".to_owned(),
        refresh_token: "cg-web-refresh".to_owned(),
        token_type: "Bearer".to_owned(),
        expires_at: now_seconds() + 3600,
        scopes: vec!["openid".to_owned(), "chatgpt.tokens.use.direct".to_owned()],
        saved_at: now_seconds(),
    };
    let auth_json = serde_json::to_string(&credentials).expect("serialize test credentials");
    let config = format!(
        "provider = \"chatgpt\"\nbase_url = \"{}\"\nmodel = \"shared-model\"\ntimeout_seconds = 30\n",
        server.url()
    );
    let mut web_server =
        WebServer::start_with_config_and_auth(&FakeYtDlp::new(VIDEO_ID), &config, &auth_json);

    let (status, index) = get_text(&web_server, "/").await;
    assert_eq!(status, reqwest::StatusCode::OK);
    assert!(
        index.contains("value=\"shared-model\" selected"),
        "ChatGPT catalogue default missing: {index}"
    );
    assert!(
        !index.contains("hidden-model"),
        "hidden visibility model must be filtered: {index}"
    );
    assert!(
        !index.contains("cg-web-access") && !index.contains("cg-web-refresh"),
        "tokens leaked into page: {index}"
    );

    let (status, stream) = get_text(&web_server, &format!("/api/article/{VIDEO_ID}/stream")).await;
    assert_eq!(status, reqwest::StatusCode::OK, "{stream}");
    assert!(stream.contains("event: done"), "{stream}");
    let done = done_event(&stream);
    assert_eq!(done["usage"]["prompt_tokens"].as_u64(), Some(40));
    assert_eq!(done["usage"]["completion_tokens"].as_u64(), Some(20));
    assert_eq!(done["usage"]["cached_tokens"].as_u64(), Some(4));
    assert!(
        done["usage"]["cost_usd"].is_null(),
        "ChatGPT plan usage must keep cost unknown: {done}"
    );
    assert!(done["session"]["cost_usd"].is_null(), "{done}");

    let requests = server.requests();
    let responses: Vec<_> = requests
        .iter()
        .filter(|request| request.method == "POST" && request.path == "/responses")
        .collect();
    assert_eq!(responses.len(), 4);
    for request in &responses {
        assert_eq!(
            request.header("authorization"),
            Some("Bearer cg-web-access")
        );
        assert_eq!(request.header("accept"), Some("text/event-stream"));
        let body: Value = serde_json::from_str(&request.body).expect("responses JSON");
        assert_eq!(body["model"], "shared-model");
        assert_eq!(body["store"], false);
        assert_eq!(body["stream"], true);
        assert!(body.get("temperature").is_none());
        assert!(body.get("max_output_tokens").is_none());
        assert_eq!(body["input"][0]["role"], "user");
        assert!(
            body["input"][0]["content"]
                .as_str()
                .is_some_and(|content| !content.is_empty())
        );
    }
    assert!(
        !requests
            .iter()
            .any(|request| request.path == "/api/accounts/oauth/token"),
        "a fresh token must not trigger a refresh"
    );

    let (status, article) = get_text(&web_server, &format!("/article/{VIDEO_ID}")).await;
    assert_eq!(status, reqwest::StatusCode::OK);
    assert!(
        article.contains("data-model=\"shared-model\""),
        "cached article metadata must keep the real model id: {article}"
    );
    assert!(article.contains("<dd>shared-model</dd>"), "{article}");
    assert!(
        !article.contains("chatgpt:shared-model"),
        "provider-qualified cache key leaked into metadata: {article}"
    );
    assert!(
        article.contains("id=\"article-cost\" hidden"),
        "ChatGPT cost must stay hidden: {article}"
    );
    assert!(!article.contains("cg-web-access"), "{article}");
    assert_eq!(
        server
            .requests()
            .iter()
            .filter(|request| request.method == "POST" && request.path == "/responses")
            .count(),
        4,
        "cached article page must not regenerate"
    );

    let (status, replay) = get_text(&web_server, &format!("/api/article/{VIDEO_ID}/stream")).await;
    assert_eq!(status, reqwest::StatusCode::OK);
    let replay_done = done_event(&replay);
    assert_eq!(replay_done["usage"]["prompt_tokens"].as_u64(), Some(40));
    assert_eq!(replay_done["usage"]["completion_tokens"].as_u64(), Some(20));
    assert!(replay_done["usage"]["cost_usd"].is_null());
    assert!(
        replay_done["session"]["cost_usd"].is_null(),
        "{replay_done}"
    );
    assert_eq!(
        server
            .requests()
            .iter()
            .filter(|request| request.method == "POST" && request.path == "/responses")
            .count(),
        4,
        "a cached stream replay must not call the provider"
    );

    web_server.stop_and_assert_free();
}

#[tokio::test]
async fn web_index_renders_gemini_catalogue_from_native_shape() {
    let server = MockServer::start(|_| {
        (
            200,
            json!({
                "models": [
                    {
                        "name": "models/gemini-web",
                        "displayName": "Gemini Web",
                        "inputTokenLimit": 1048576,
                        "outputTokenLimit": 8192,
                        "supportedGenerationMethods": ["generateContent"]
                    },
                    {
                        "name": "models/gemini-embed",
                        "supportedGenerationMethods": ["embedContent"]
                    }
                ]
            })
            .to_string(),
        )
    });
    let temp = TempDir::new("gemini-web-index");
    let config_path = temp.path().join("readyourvid.toml");
    write_file(
        &config_path,
        &format!(
            "provider = \"gemini\"\nbase_url = \"{}/v1beta\"\nmodel = \"gemini-web\"\napi_key = \"gem-web-secret\"\n",
            server.url()
        ),
    );
    let handle = start_server_async(Ipv4Addr::LOCALHOST.into(), 0, Some(config_path), None)
        .await
        .expect("start in-process server");
    let url = format!("http://127.0.0.1:{}/", handle.port);
    let client = client();
    let (status, body) = send_text_with_retry(|| client.get(&url).send())
        .await
        .expect("GET /");
    assert_eq!(status, reqwest::StatusCode::OK);
    assert!(body.contains("value=\"gemini-web\" selected"), "{body}");
    assert!(body.contains("context 1,048,576"), "{body}");
    assert!(!body.contains("gemini-embed"), "{body}");
    assert!(!body.contains("gem-web-secret"), "{body}");

    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, "GET");
    assert_eq!(requests[0].path, "/v1beta/models?pageSize=1000");
    assert_eq!(requests[0].header("x-goog-api-key"), Some("gem-web-secret"));
    stop_server(handle).await;
}

#[tokio::test]
async fn web_server_reloads_rewritten_config_and_keeps_provider_cache_keys_separate() {
    let anthropic_a =
        MockServer::start(
            |request| match (request.method.as_str(), request.path.as_str()) {
                ("GET", "/v1/models?limit=1000") => (
                    200,
                    json!({
                        "data": [
                            {
                                "id": "shared-model",
                                "display_name": "Shared A",
                                "max_input_tokens": 128000
                            },
                            { "id": "only-a", "display_name": "Only A" }
                        ]
                    })
                    .to_string(),
                ),
                ("POST", "/v1/messages") => {
                    let body: Value =
                        serde_json::from_str(&request.body).expect("anthropic request JSON");
                    let prompt = body["messages"][0]["content"].as_str().unwrap_or("");
                    match provider_article_content(prompt, "Anthropic summary.", "Anthropic prose.")
                    {
                        Some(content) => (
                            200,
                            json!({ "content": [{ "type": "text", "text": content }] }).to_string(),
                        ),
                        None => (500, "unexpected prompt".to_owned()),
                    }
                }
                _ => (404, "unexpected endpoint".to_owned()),
            },
        );
    let openai_b =
        MockServer::start(
            |request| match (request.method.as_str(), request.path.as_str()) {
                ("GET", "/models") => (
                    200,
                    json!({
                        "data": [
                            { "id": "shared-model", "name": "Shared B", "context_length": 128000 },
                            { "id": "only-b", "name": "Only B" }
                        ]
                    })
                    .to_string(),
                ),
                ("POST", "/chat/completions") => {
                    let body: Value =
                        serde_json::from_str(&request.body).expect("chat completion request JSON");
                    let prompt = body["messages"][0]["content"].as_str().unwrap_or("");
                    match provider_article_content(
                        prompt,
                        "OpenAI-compatible summary.",
                        "OpenAI-compatible prose.",
                    ) {
                        Some(content) => (
                            200,
                            json!({ "choices": [{ "message": { "content": content } }] })
                                .to_string(),
                        ),
                        None => (500, "unexpected prompt".to_owned()),
                    }
                }
                _ => (404, "unexpected endpoint".to_owned()),
            },
        );
    let config_a = format!(
        "provider = \"anthropic\"\nbase_url = \"{}\"\nmodel = \"shared-model\"\n\
         api_key = \"key-a\"\n",
        anthropic_a.url()
    );
    let mut web_server = WebServer::start_with_config(&FakeYtDlp::new(VIDEO_ID), &config_a);

    let (status, index_a) = get_text(&web_server, "/").await;
    assert_eq!(status, reqwest::StatusCode::OK);
    assert!(
        index_a.contains("value=\"shared-model\" selected"),
        "{index_a}"
    );
    assert!(index_a.contains("only-a"), "{index_a}");
    assert!(!index_a.contains("only-b"), "{index_a}");
    let catalogue_a = anthropic_a
        .requests()
        .into_iter()
        .find(|request| request.path == "/v1/models?limit=1000")
        .expect("anthropic catalogue request");
    assert_eq!(catalogue_a.header("x-api-key"), Some("key-a"));
    assert_eq!(catalogue_a.header("anthropic-version"), Some("2026-10-21"));

    let stream_path = format!("/api/article/{VIDEO_ID}/stream?model=shared-model");
    let (status, stream_a) = get_text(&web_server, &stream_path).await;
    assert_eq!(status, reqwest::StatusCode::OK, "{stream_a}");
    assert!(stream_a.contains("event: done"), "{stream_a}");
    assert!(stream_a.contains("Anthropic summary."), "{stream_a}");
    assert_eq!(
        anthropic_a
            .requests()
            .iter()
            .filter(|request| request.path == "/v1/messages")
            .count(),
        4,
        "anthropic provider must serve the first generation"
    );
    assert!(openai_b.requests().is_empty());

    let config_b = format!(
        "provider = \"openai_compatible\"\nbase_url = \"{}\"\nmodel = \"shared-model\"\n\
         api_key = \"key-b\"\n",
        openai_b.url()
    );
    let config_path = web_server.config_path();
    write_file(&config_path, &config_b);

    let (status, index_b) = get_text(&web_server, "/").await;
    assert_eq!(status, reqwest::StatusCode::OK);
    assert!(
        index_b.contains("value=\"shared-model\" selected"),
        "the same model id stays the default under the new provider: {index_b}"
    );
    assert!(index_b.contains("only-b"), "{index_b}");
    assert!(
        !index_b.contains("only-a"),
        "the old provider catalogue must be replaced: {index_b}"
    );
    let catalogue_b = openai_b
        .requests()
        .into_iter()
        .find(|request| request.path == "/models")
        .expect("openai-compatible catalogue request");
    assert_eq!(catalogue_b.header("authorization"), Some("Bearer key-b"));

    let (status, _) = get_text(&web_server, &format!("/article/{VIDEO_ID}?model=only-a")).await;
    assert_eq!(
        status,
        reqwest::StatusCode::BAD_REQUEST,
        "a model from the previous provider's catalogue must be rejected"
    );
    let (status, shell_b) =
        get_text(&web_server, &format!("/article/{VIDEO_ID}?model=only-b")).await;
    assert_eq!(status, reqwest::StatusCode::OK, "{shell_b}");
    assert!(shell_b.contains("data-model=\"only-b\""), "{shell_b}");

    let (status, stream_b) = get_text(&web_server, &stream_path).await;
    assert_eq!(status, reqwest::StatusCode::OK, "{stream_b}");
    assert!(stream_b.contains("event: done"), "{stream_b}");
    assert!(
        stream_b.contains("OpenAI-compatible summary."),
        "switching provider with the same model id must miss the old cache: {stream_b}"
    );
    assert_eq!(
        openai_b
            .requests()
            .iter()
            .filter(|request| request.path == "/chat/completions")
            .count(),
        4,
        "the new provider must generate its own article"
    );
    assert_eq!(
        anthropic_a
            .requests()
            .iter()
            .filter(|request| request.path == "/v1/messages")
            .count(),
        4,
        "the old provider must not be called after the restart-free config switch"
    );
    for request in openai_b
        .requests()
        .into_iter()
        .filter(|request| request.path == "/chat/completions")
    {
        let body: Value =
            serde_json::from_str(&request.body).expect("chat completion request JSON");
        assert_eq!(body["model"].as_str(), Some("shared-model"));
        assert_eq!(request.header("authorization"), Some("Bearer key-b"));
    }

    let (status, article_b) = get_text(
        &web_server,
        &format!("/article/{VIDEO_ID}?model=shared-model"),
    )
    .await;
    assert_eq!(status, reqwest::StatusCode::OK, "{article_b}");
    assert!(
        article_b.contains("data-model=\"shared-model\""),
        "{article_b}"
    );
    assert!(
        !article_b.contains("openai_compatible:shared-model"),
        "qualified cache key must not leak into metadata: {article_b}"
    );
    assert!(
        article_b.contains("OpenAI-compatible summary."),
        "the cached article must come from the new provider: {article_b}"
    );
    assert_eq!(
        openai_b
            .requests()
            .iter()
            .filter(|request| request.path == "/chat/completions")
            .count(),
        4,
        "the cached article page must not regenerate"
    );

    web_server.stop_and_assert_free();
}

#[tokio::test]
async fn web_reloads_chatgpt_catalogue_when_the_credential_file_changes() {
    let server =
        MockServer::start(
            |request| match (request.method.as_str(), request.path.as_str()) {
                ("GET", "/models") => match request.header("authorization") {
                    Some("Bearer cg-catalogue-token-a") => (
                        200,
                        json!({
                            "models": [{
                                "slug": "gpt-catalog-a",
                                "display_name": "Catalogue A",
                                "visibility": "list",
                                "context_length": 128000
                            }]
                        })
                        .to_string(),
                    ),
                    Some("Bearer cg-catalogue-token-b") => (
                        200,
                        json!({
                            "models": [{
                                "slug": "gpt-catalog-b",
                                "display_name": "Catalogue B",
                                "visibility": "list",
                                "context_length": 64000
                            }]
                        })
                        .to_string(),
                    ),
                    _ => (401, "unexpected token".to_owned()),
                },
                _ => (404, "unexpected endpoint".to_owned()),
            },
        );
    let temp = TempDir::new("chatgpt-credentials-reload");
    let config_path = temp.path().join("readyourvid.toml");
    let auth_path = oauth_credentials_path_for(&config_path);
    write_file(
        &config_path,
        &format!(
            "provider = \"chatgpt\"\nbase_url = \"{}\"\nmodel = \"gpt-default\"\n",
            server.url()
        ),
    );
    let mut credentials = ChatGptCredentials {
        client_id: "oaiapp_web".to_owned(),
        ext_agent_host_id: "urn:uuid:bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb".to_owned(),
        subject: Some("web-user".to_owned()),
        email: Some("web@example.test".to_owned()),
        id_token: "cg-id-token-a".to_owned(),
        access_token: "cg-catalogue-token-a".to_owned(),
        refresh_token: "cg-refresh-a".to_owned(),
        token_type: "Bearer".to_owned(),
        expires_at: now_seconds() + 3600,
        scopes: vec!["openid".to_owned(), "chatgpt.tokens.use.direct".to_owned()],
        saved_at: now_seconds(),
    };
    credentials.save(&auth_path).expect("save credentials A");

    let handle = start_server_async(Ipv4Addr::LOCALHOST.into(), 0, Some(config_path), None)
        .await
        .expect("start in-process server");
    let port = handle.port;
    let client = client();
    let root = format!("http://127.0.0.1:{port}/");

    let (status, body_a) = send_text_with_retry(|| client.get(&root).send())
        .await
        .expect("GET / with credentials A");
    assert_eq!(status, reqwest::StatusCode::OK);
    assert!(body_a.contains("value=\"gpt-catalog-a\""), "{body_a}");
    assert!(!body_a.contains("gpt-catalog-b"), "{body_a}");
    assert!(!body_a.contains("cg-catalogue-token-a"), "{body_a}");
    let first_requests = server.requests();
    assert_eq!(first_requests.len(), 1);
    assert_eq!(first_requests[0].method, "GET");
    assert_eq!(first_requests[0].path, "/models");
    assert_eq!(
        first_requests[0].header("authorization"),
        Some("Bearer cg-catalogue-token-a")
    );

    // Rewriting only the non-expired credential file must invalidate the cached catalogue even
    // though the provider, base URL, model, and API key in readyourvid.toml are unchanged.
    credentials.id_token = "cg-id-token-b".to_owned();
    credentials.access_token = "cg-catalogue-token-b".to_owned();
    credentials.refresh_token = "cg-refresh-b".to_owned();
    credentials.saved_at = now_seconds();
    credentials.save(&auth_path).expect("save credentials B");

    let (status, body_b) = send_text_with_retry(|| client.get(&root).send())
        .await
        .expect("GET / with credentials B");
    assert_eq!(status, reqwest::StatusCode::OK);
    assert!(body_b.contains("value=\"gpt-catalog-b\""), "{body_b}");
    assert!(!body_b.contains("gpt-catalog-a"), "{body_b}");
    assert!(!body_b.contains("cg-catalogue-token-b"), "{body_b}");
    let requests = server.requests();
    assert_eq!(
        requests.len(),
        2,
        "a credential-file change must trigger exactly one catalogue reload"
    );
    assert_eq!(requests[1].method, "GET");
    assert_eq!(requests[1].path, "/models");
    assert_eq!(
        requests[1].header("authorization"),
        Some("Bearer cg-catalogue-token-b")
    );
    assert!(
        requests.iter().all(|request| request.path == "/models"),
        "a non-expired token change must not call the refresh endpoint: {requests:?}"
    );

    stop_server(handle).await;
}

#[tokio::test]
async fn web_server_applies_tuning_only_config_reload_to_new_generation() {
    let provider =
        MockServer::start(
            |request| match (request.method.as_str(), request.path.as_str()) {
                ("GET", "/models") => (
                    200,
                    json!({
                        "data": [
                            {
                                "id": "test-model",
                                "name": "Test Model",
                                "context_length": 128000
                            },
                            {
                                "id": "other-model",
                                "name": "Other Model",
                                "context_length": 64000
                            }
                        ]
                    })
                    .to_string(),
                ),
                ("POST", "/chat/completions") => {
                    let body: Value =
                        serde_json::from_str(&request.body).expect("chat completion request JSON");
                    let prompt = body["messages"][0]["content"].as_str().unwrap_or("");
                    match provider_article_content(prompt, "Tuning summary.", "Tuning prose.") {
                        Some(content) => (
                            200,
                            json!({ "choices": [{ "message": { "content": content } }] })
                                .to_string(),
                        ),
                        None => (500, "unexpected prompt".to_owned()),
                    }
                }
                _ => (404, "unexpected endpoint".to_owned()),
            },
        );
    let config = |effort: &str| {
        format!(
            "provider = \"openai_compatible\"\nbase_url = \"{}\"\nmodel = \"test-model\"\n\
             api_key = \"test-secret-key\"\nreasoning_effort = \"{effort}\"\n",
            provider.url()
        )
    };
    let mut web_server = WebServer::start_with_config(&FakeYtDlp::new(VIDEO_ID), &config("high"));

    let (status, stream_high) =
        get_text(&web_server, &format!("/api/article/{VIDEO_ID}/stream")).await;
    assert_eq!(status, reqwest::StatusCode::OK, "{stream_high}");
    assert!(stream_high.contains("event: done"), "{stream_high}");
    let chat_bodies = |records: Vec<common::RecordedRequest>| -> Vec<Value> {
        records
            .into_iter()
            .filter(|request| request.path == "/chat/completions")
            .map(|request| {
                serde_json::from_str(&request.body).expect("chat completion request JSON")
            })
            .collect()
    };
    let high_bodies = chat_bodies(provider.requests());
    assert_eq!(
        high_bodies.len(),
        4,
        "initial generation makes proposal, summary, and two section requests"
    );
    for body in &high_bodies {
        assert_eq!(body["model"].as_str(), Some("test-model"), "{body}");
        assert_eq!(
            body["reasoning_effort"].as_str(),
            Some("high"),
            "initial generation must send the configured reasoning_effort: {body}"
        );
    }

    let config_path = web_server.config_path();
    write_file(&config_path, &config("low"));

    let (status, stream_low) = get_text(
        &web_server,
        &format!("/api/article/{VIDEO_ID}/stream?model=other-model"),
    )
    .await;
    assert_eq!(status, reqwest::StatusCode::OK, "{stream_low}");
    assert!(stream_low.contains("event: done"), "{stream_low}");
    let all_bodies = chat_bodies(provider.requests());
    assert_eq!(
        all_bodies.len(),
        8,
        "the second cache-miss generation must add four more provider calls"
    );
    for body in &all_bodies[..4] {
        assert_eq!(body["reasoning_effort"].as_str(), Some("high"), "{body}");
    }
    for body in &all_bodies[4..] {
        assert_eq!(body["model"].as_str(), Some("other-model"), "{body}");
        assert_eq!(
            body["reasoning_effort"].as_str(),
            Some("low"),
            "editing only reasoning_effort must take effect without restarting the server: {body}"
        );
    }

    web_server.stop_and_assert_free();
}

#[test]
fn llm_provider_str_is_used_in_qualified_model_keys() {
    // Mirrors the web cache key shape: `<provider>:<model>`.
    let key = format!("{}:{}", LlmProvider::Anthropic.as_str(), "shared-model");
    assert_eq!(key, "anthropic:shared-model");
    assert_ne!(
        key,
        format!("{}:{}", LlmProvider::OpenRouter.as_str(), "shared-model")
    );
}
