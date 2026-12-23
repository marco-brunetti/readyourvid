//! Usage and cost on the web surface: done payload, session totals, article facts, palette.

mod common;

use common::{FakeYtDlp, WebServer, send_text_with_retry, usage_provider};
use serde_json::{Value, json};

const VIDEO_ID: &str = "testvideo03";
const TWO_MODELS: &str = r#"{"data":[{"id":"test-model","name":"Test Model"},{"id":"other-model","name":"Other Model"}]}"#;

#[derive(Debug)]
struct Frame {
    event: String,
    data: String,
}

fn parse_frames(body: &str) -> Vec<Frame> {
    body.split("\n\n")
        .filter_map(|chunk| {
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
            event.map(|event| Frame { event, data })
        })
        .collect()
}

fn json(frame: &Frame) -> Value {
    serde_json::from_str(&frame.data).expect("frame data is JSON")
}

fn done_event(frames: &[Frame]) -> Value {
    frames
        .iter()
        .find(|frame| frame.event == "done")
        .map(json)
        .unwrap_or_else(|| panic!("no done frame in {:?}", frames))
}

async fn collect_stream(server: &WebServer, query: &str) -> Vec<Frame> {
    let client = reqwest::Client::new();
    let url = server.url(&format!("/api/article/{VIDEO_ID}/stream{query}"));
    let (status, body) = send_text_with_retry(|| client.get(&url).send())
        .await
        .expect("GET stream");
    assert_eq!(status, reqwest::StatusCode::OK);
    parse_frames(&body)
}

fn provider() -> common::MockServer {
    // Every chat completion reports 100 prompt, 20 completion tokens, and $0.01; one article
    // makes four calls, so one article is 400/80 tokens and $0.04.
    usage_provider(TWO_MODELS.to_owned(), |_| {
        json!({
            "prompt_tokens": 100,
            "completion_tokens": 20,
            "prompt_tokens_details": { "cached_tokens": 0 },
            "completion_tokens_details": { "reasoning_tokens": 0 },
            "cost": 0.01
        })
    })
}

async fn get_text(server: &WebServer, path: &str) -> String {
    let client = reqwest::Client::new();
    let (status, body) = send_text_with_retry(|| client.get(server.url(path)).send())
        .await
        .expect("GET page");
    assert_eq!(status, reqwest::StatusCode::OK);
    body
}

fn assert_usage(usage: &Value, prompt: u64, completion: u64, cost: f64) {
    assert_eq!(usage["prompt_tokens"].as_u64(), Some(prompt));
    assert_eq!(usage["completion_tokens"].as_u64(), Some(completion));
    let actual = usage["cost_usd"].as_f64().expect("cost_usd is a number");
    assert!(
        (actual - cost).abs() < 1e-9,
        "expected cost {cost}, got {actual}"
    );
}

#[tokio::test]
async fn done_event_carries_article_usage_and_session_totals() {
    let mock = provider();
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), &mock.url());

    let frames = collect_stream(&server, "").await;
    let done = done_event(&frames);

    assert_eq!(done["event"].as_str(), Some("done"));
    assert_usage(&done["usage"], 400, 80, 0.04);
    assert_usage(&done["session"], 400, 80, 0.04);
    server.stop_and_assert_free();
}

#[tokio::test]
async fn session_totals_accumulate_and_a_cached_replay_does_not_add() {
    let mock = provider();
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), &mock.url());

    let first = done_event(&collect_stream(&server, "").await);
    assert_usage(&first["usage"], 400, 80, 0.04);
    assert_usage(&first["session"], 400, 80, 0.04);

    // A second model is a different cache key, so this is a second generation.
    let second = done_event(&collect_stream(&server, "?model=other-model").await);
    assert_usage(&second["usage"], 400, 80, 0.04);
    assert_usage(&second["session"], 800, 160, 0.08);

    // Replaying the first (cached) key reports its stored usage and the current session total.
    let replay = done_event(&collect_stream(&server, "").await);
    assert_usage(&replay["usage"], 400, 80, 0.04);
    assert_usage(&replay["session"], 800, 160, 0.08);
    server.stop_and_assert_free();
}

#[tokio::test]
async fn session_hooks_render_and_show_totals_on_server_pages() {
    let mock = provider();
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), &mock.url());

    let index_before = get_text(&server, "/").await;
    assert!(
        index_before.contains("id=\"session-tokens\""),
        "{index_before}"
    );
    assert!(
        index_before.contains("id=\"session-cost\""),
        "{index_before}"
    );

    let _ = collect_stream(&server, "").await;

    let index = get_text(&server, "/").await;
    assert!(
        index.contains("id=\"session-tokens\">480</span>"),
        "index header should show 480 tokens: {index}"
    );
    assert!(index.contains("$0.0400"), "{index}");

    let article = get_text(&server, &format!("/article/{VIDEO_ID}")).await;
    assert!(article.contains("id=\"session-tokens\""), "{article}");
    assert!(article.contains("id=\"session-cost\""), "{article}");
    assert!(article.contains("$0.0400"), "{article}");
    server.stop_and_assert_free();
}

#[tokio::test]
async fn cached_article_page_shows_token_and_cost_facts() {
    let mock = provider();
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), &mock.url());
    let _ = collect_stream(&server, "").await;

    let article = get_text(&server, &format!("/article/{VIDEO_ID}")).await;

    assert!(
        article.contains("<dd id=\"article-tokens\">480</dd>"),
        "article tokens fact missing: {article}"
    );
    assert!(
        article.contains("<dd id=\"article-cost\">$0.0400</dd>"),
        "article cost fact missing: {article}"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn streaming_shell_done_handler_fills_article_facts_and_session() {
    let mock = provider();
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), &mock.url());

    let shell = get_text(&server, &format!("/article/{VIDEO_ID}")).await;

    assert!(
        shell.contains("getElementById(\"article-tokens\")"),
        "{shell}"
    );
    assert!(
        shell.contains("getElementById(\"article-cost\")"),
        "{shell}"
    );
    assert!(
        shell.contains("getElementById(\"session-tokens\")"),
        "{shell}"
    );
    assert!(
        shell.contains("addEventListener(\"done\""),
        "missing done handler: {shell}"
    );
    assert!(shell.contains("updateArticleUsage(data.usage)"), "{shell}");
    assert!(shell.contains("updateSession(data.session)"), "{shell}");
    server.stop_and_assert_free();
}

#[tokio::test]
async fn served_pages_carry_the_approved_palette_variables() {
    let mock = provider();
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), &mock.url());

    let page = get_text(&server, "/").await;
    let style = style_block(&page);
    let light = css_block(style, ":root {");
    let dark_media = css_block(style, "@media (prefers-color-scheme: dark) {");
    let dark = css_block(dark_media, ":root {");

    assert!(
        light.contains("color-scheme: light;"),
        "unconditional root must declare the light color scheme: {light}"
    );
    assert!(
        !light.contains("color-scheme: dark"),
        "the unconditional root must not force the dark color scheme: {light}"
    );
    for token in [
        "--readyourvid-bg: #fff;",
        "--readyourvid-text: #0f0f0f;",
        "--readyourvid-additive: rgba(0, 0, 0, 0.05);",
        "--readyourvid-inverted: #0f0f0f;",
        "--readyourvid-cta: #065fd4;",
        "--readyourvid-error: #c30027;",
        "--readyourvid-error-bg: rgba(255, 85, 119, 0.2);",
        "--readyourvid-error-text: #990412;",
    ] {
        assert!(
            light.contains(token),
            "light token `{token}` missing: {light}"
        );
    }

    assert!(
        dark.contains("color-scheme: dark;"),
        "dark media root must declare the dark color scheme: {dark}"
    );
    for token in [
        "--readyourvid-bg: #0f0f0f;",
        "--readyourvid-text: #f1f1f1;",
        "--readyourvid-additive: rgba(255, 255, 255, 0.1);",
        "--readyourvid-inverted: #f1f1f1;",
        "--readyourvid-cta: #3ea6ff;",
        "--readyourvid-error: #f57;",
        "--readyourvid-error-bg: rgba(255, 85, 119, 0.2);",
        "--readyourvid-error-text: #ffbfbd;",
    ] {
        assert!(dark.contains(token), "dark token `{token}` missing: {dark}");
    }
    assert_eq!(
        style.matches("color-scheme: dark;").count(),
        1,
        "dark color-scheme declaration must only come from the dark media query:\n{style}"
    );

    let lowercase = style.to_ascii_lowercase();
    for banned in [
        "#f5b942",
        "#f3f1ec",
        "#e2685e",
        "#101010",
        "#1b1b1b",
        "--accent",
        "--serif",
        "var(--serif)",
    ] {
        assert!(
            !lowercase.contains(banned),
            "old palette token `{banned}` must not survive in the stylesheet"
        );
    }
    server.stop_and_assert_free();
}

fn style_block(body: &str) -> &str {
    let marker = "<style>";
    let start = body
        .find(marker)
        .map(|offset| offset + marker.len())
        .expect("served page must carry the inline stylesheet");
    let end = body[start..]
        .find("</style>")
        .map(|offset| start + offset)
        .expect("inline stylesheet must close");
    &body[start..end]
}

fn css_block<'a>(css: &'a str, marker: &str) -> &'a str {
    let start = css
        .find(marker)
        .unwrap_or_else(|| panic!("missing stylesheet block `{marker}` in:\n{css}"));
    let open = css[start..]
        .find('{')
        .map(|offset| start + offset)
        .unwrap_or_else(|| panic!("stylesheet block `{marker}` has no opening brace"));
    let mut depth = 0usize;
    for (offset, ch) in css[open..].char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return &css[start..=open + offset];
                }
            }
            _ => {}
        }
    }
    panic!("stylesheet block `{marker}` has no closing brace");
}
