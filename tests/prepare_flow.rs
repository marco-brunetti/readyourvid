//! Prepare page, caption language queries, localized metadata, and cancellation routes.
//!
//! Every test drives a real `readyourvid serve` child with isolated cwd/HOME/cache, a fake `yt-dlp`, and
//! loopback mock providers. Nothing here touches the real network or wall clock.

mod common;

use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;

use common::{
    FakeYtDlp, MockServer, UNREACHABLE_LLM, WebServer, chat_completion, model_catalogue_json,
    send_text_with_retry, send_with_retry, success_provider,
};
use readyourvid::youtube::{VideoInfo, select_caption_language};
use reqwest::StatusCode;
use reqwest::redirect::Policy;
use serde_json::json;
use tokio::sync::Notify;

const VIDEO_ID: &str = "testvideo03";

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(Policy::none())
        .build()
        .expect("build HTTP client")
}

async fn get_text(server: &WebServer, path: &str) -> (StatusCode, String) {
    let url = server.url(path);
    let client = client();
    send_text_with_retry(|| client.get(&url).send())
        .await
        .expect("GET request")
}

/// The `<dt>label</dt>` value that follows it in the article facts list.
fn fact_value<'a>(body: &'a str, label: &str) -> &'a str {
    let marker = format!("<dt>{label}</dt>");
    let start = body
        .find(&marker)
        .unwrap_or_else(|| panic!("missing `{label}` row in:\n{body}"))
        + marker.len();
    let rest = &body[start..];
    let value_start = rest
        .find("<dd>")
        .unwrap_or_else(|| panic!("missing `<dd>` after `{label}` in:\n{body}"))
        + "<dd>".len();
    let rest = &rest[value_start..];
    let value_end = rest
        .find("</dd>")
        .unwrap_or_else(|| panic!("missing `</dd>` after `{label}` in:\n{body}"));
    rest[..value_end].trim()
}

/// Parse `(code, label, selected)` for each `<option>` in a rendered `<optgroup>` block.
fn select_options(block: &str) -> Vec<(String, String, bool)> {
    block
        .split("<option ")
        .skip(1)
        .filter_map(|chunk| {
            let (attrs_and_label, _) = chunk.split_once("</option>")?;
            let (attrs, label) = attrs_and_label.split_once('>')?;
            let value = attrs
                .strip_prefix("value=\"")?
                .split('"')
                .next()?
                .to_owned();
            Some((value, label.to_owned(), attrs.contains(" selected")))
        })
        .collect()
}

fn language_fake() -> FakeYtDlp {
    FakeYtDlp {
        title: "Language Title".to_owned(),
        subtitles: Some(json!({
            "en": [{ "ext": "vtt", "url": "http://example.invalid/c", "name": "English" }],
            "pt-BR": [{ "ext": "vtt", "url": "http://example.invalid/c", "name": "Portuguese (Brazil)" }]
        })),
        automatic_captions: Some(json!({
            "en-orig": [{ "ext": "vtt", "url": "http://example.invalid/c", "name": "English (Original)" }],
            "fr-orig": [{ "ext": "vtt", "url": "http://example.invalid/c" }]
        })),
        ..FakeYtDlp::new(VIDEO_ID)
    }
}

fn article_reply(body: &str) -> (u16, String) {
    if body.contains("You split a YouTube transcript") {
        (
            200,
            chat_completion(r#"{"sections":[{"title":"A","start":0},{"title":"B","start":60}]}"#),
        )
    } else if body.contains("You summarise a YouTube transcript") {
        (
            200,
            chat_completion(r#"{"summary":"A summary.","key_points":["one"]}"#),
        )
    } else if body.contains("You rewrite one section") {
        (200, chat_completion("Grounded prose without citations."))
    } else {
        (500, "unexpected prompt".to_owned())
    }
}

// ---- Prepare page ----

#[tokio::test]
async fn prepare_page_renders_title_grouped_languages_default_form_and_hidden_model() {
    let fake = language_fake();
    let mock = success_provider();
    let mut server = WebServer::start(&fake, &mock.url());

    let (status, body) = get_text(&server, &format!("/prepare/{VIDEO_ID}?model=other-model")).await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("<h1>Language Title</h1>"), "{body}");
    assert!(
        body.contains("<label for=\"lang\">Article language</label>"),
        "{body}"
    );
    let original_group = body
        .find("label=\"Original languages\"")
        .unwrap_or_else(|| panic!("missing original option group: {body}"));
    let translated_group = body
        .find("label=\"Translated articles\"")
        .unwrap_or_else(|| panic!("missing translated option group: {body}"));
    assert!(original_group < translated_group, "{body}");
    let original_block = &body[original_group..];
    let original_block = &original_block[..original_block
        .find("</optgroup>")
        .expect("original optgroup closes")];
    let translated_block = &body[translated_group..];
    let translated_block = &translated_block[..translated_block
        .find("</optgroup>")
        .expect("translated optgroup closes")];

    let original = select_options(original_block);
    assert_eq!(
        original
            .iter()
            .map(|(code, label, _)| (code.as_str(), label.as_str()))
            .collect::<Vec<_>>(),
        vec![
            ("en", "English"),
            ("en-orig", "English (Original)"),
            ("fr-orig", "fr-orig"),
            ("pt-BR", "Portuguese (Brazil)"),
        ],
        "original languages must be alphabetical by label: {original_block}"
    );
    assert_eq!(
        original
            .iter()
            .filter(|(_, _, selected)| *selected)
            .map(|(code, _, _)| code.as_str())
            .collect::<Vec<_>>(),
        vec!["en-orig"],
        "only the default original language is selected: {original_block}"
    );

    let translated = select_options(translated_block);
    let labels: Vec<&str> = translated
        .iter()
        .map(|(_, label, _)| label.as_str())
        .collect();
    let mut sorted = labels.clone();
    sorted.sort_by_key(|label| label.to_lowercase());
    assert_eq!(
        labels, sorted,
        "translated articles must be alphabetical by label: {translated_block}"
    );
    assert!(
        translated.iter().all(|(_, _, selected)| !selected),
        "a translated language must not be selected by default: {translated_block}"
    );
    for excluded_primary in ["en", "fr", "pt"] {
        assert!(
            translated
                .iter()
                .all(|(code, _, _)| { code.split('-').next().unwrap_or(code) != excluded_primary }),
            "translated choices must exclude original primary `{excluded_primary}`: {translated_block}"
        );
    }
    for excluded_label in ["English", "French", "Portuguese"] {
        assert!(
            translated
                .iter()
                .all(|(_, label, _)| !label.starts_with(excluded_label)),
            "translated choices must not list `{excluded_label}`: {translated_block}"
        );
    }
    for (code, label) in [("de", "German"), ("es", "Spanish"), ("ja", "Japanese")] {
        assert!(
            translated
                .iter()
                .any(|(option_code, option_label, _)| option_code == code && option_label == label),
            "translated choices must include {label}: {translated_block}"
        );
    }
    assert!(
        body.contains(
            "<p class=\"hint\">Original languages use the video's captions. Translated articles are written by the model in the chosen language from the original transcript.</p>"
        ),
        "{body}"
    );
    assert_eq!(
        body.matches(" selected>").count(),
        1,
        "only the default option is selected: {body}"
    );
    let info = VideoInfo::from_json(&fake.info_json(), VIDEO_ID).expect("fixture metadata parses");
    let selected_code = select_caption_language(&info, None)
        .expect("fixture has a default caption")
        .code;
    assert_eq!(selected_code, "en-orig");
    assert!(
        body.contains(&format!("<option value=\"{selected_code}\" selected>")),
        "the default code must be selected: {body}"
    );
    assert!(
        body.contains(&format!(
            "<form class=\"card prepare-form\" method=\"get\" action=\"/article/{VIDEO_ID}\" data-loading=\"Preparing the article\">"
        )),
        "{body}"
    );
    assert!(
        body.contains("<input type=\"hidden\" name=\"model\" value=\"other-model\">"),
        "{body}"
    );
    assert!(
        body.contains("<button type=\"submit\">Read it</button>"),
        "{body}"
    );
    assert!(
        body.contains("<a class=\"link-secondary\" href=\"/\">Cancel</a>"),
        "{body}"
    );

    let (status, body) = get_text(&server, &format!("/prepare/{VIDEO_ID}")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        !body.contains("name=\"model\""),
        "a prepare page without a model query must not keep a hidden model: {body}"
    );

    server.stop_and_assert_free();
}

#[tokio::test]
async fn prepare_metadata_fetch_uses_metadata_flags_and_writes_the_info_cache() {
    let fake = FakeYtDlp {
        title: "Cached Metadata Title".to_owned(),
        ..FakeYtDlp::new(VIDEO_ID)
    };
    let mut server = WebServer::start(&fake, UNREACHABLE_LLM);

    let (status, body) = get_text(&server, &format!("/prepare/{VIDEO_ID}")).await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("<h1>Cached Metadata Title</h1>"), "{body}");
    let invocations = server.yt_dlp_invocations();
    assert_eq!(invocations.len(), 1, "{invocations:?}");
    let command = &invocations[0];
    assert!(command.contains("-J"), "{command}");
    assert!(command.contains("--skip-download"), "{command}");
    assert!(command.contains("--no-playlist"), "{command}");
    assert!(
        !command.contains("--extractor-args"),
        "prepare requests metadata without a language tag: {command}"
    );
    assert!(
        command.contains(&format!("watch?v={VIDEO_ID}")),
        "{command}"
    );
    let info_path = server
        .cache_home()
        .join("readyourvid")
        .join(VIDEO_ID)
        .join("info.json");
    let cached = std::fs::read_to_string(&info_path)
        .unwrap_or_else(|error| panic!("read {}: {error}", info_path.display()));
    assert_eq!(
        cached.trim(),
        fake.info_json(),
        "info.json must hold the raw metadata JSON"
    );
    let info_lang_path = server
        .cache_home()
        .join("readyourvid")
        .join(VIDEO_ID)
        .join("info.lang");
    let info_lang = std::fs::read_to_string(&info_lang_path)
        .unwrap_or_else(|error| panic!("read {}: {error}", info_lang_path.display()));
    assert_eq!(
        info_lang, "",
        "prepare metadata is unlocalized and must write an empty info.lang sidecar"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn prepare_metadata_failure_renders_a_safe_error_with_retry_preserving_model() {
    let marker = "RAW_PREPARE_STDERR /private/secret/prepare-path";
    let fake = FakeYtDlp {
        fail_first: 100,
        stderr: Some(marker.to_owned()),
        ..FakeYtDlp::new(VIDEO_ID)
    };
    let mock = success_provider();
    let mut server = WebServer::start(&fake, &mock.url());
    let home = server.home().to_string_lossy().to_string();

    let (status, body) = get_text(&server, &format!("/prepare/{VIDEO_ID}?model=other-model")).await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("class=\"error\""), "{body}");
    assert!(body.contains("yt-dlp failed"), "{body}");
    assert!(
        body.contains(&format!(
            "<a class=\"link-button\" href=\"/prepare/{VIDEO_ID}?model=other-model\" data-loading=\"Loading video\">Retry</a>"
        )),
        "{body}"
    );
    assert!(
        body.contains("<a class=\"link-secondary\" href=\"/\">Cancel</a>"),
        "{body}"
    );
    assert!(
        !body.contains("prepare-form")
            && !body.contains("name=\"lang\"")
            && !body.contains("<select"),
        "the error state offers Retry instead of the language form: {body}"
    );
    assert!(!body.contains(marker), "raw stderr leaked: {body}");
    assert!(!body.contains("/private/secret/prepare-path"), "{body}");
    assert!(!body.contains("simulated yt-dlp failure"), "{body}");
    assert!(!body.contains(&home), "local path leaked: {body}");
    let info_path = server
        .cache_home()
        .join("readyourvid")
        .join(VIDEO_ID)
        .join("info.json");
    assert!(
        !info_path.exists(),
        "a failed metadata fetch must not write info.json"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn prepare_page_reports_no_usable_captions_without_a_language_form() {
    let fake = FakeYtDlp {
        subtitles: Some(json!({
            "live_chat": [{ "ext": "json", "url": "http://example.invalid/chat" }]
        })),
        ..FakeYtDlp::new(VIDEO_ID)
    };
    let mut server = WebServer::start(&fake, UNREACHABLE_LLM);

    let (status, body) = get_text(&server, &format!("/prepare/{VIDEO_ID}")).await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains("No captions available for this video."),
        "{body}"
    );
    assert!(
        !body.contains("prepare-form")
            && !body.contains("name=\"lang\"")
            && !body.contains("<select"),
        "no language form without caption options: {body}"
    );
    assert!(
        body.contains("<a class=\"link-secondary\" href=\"/\">Cancel</a>"),
        "{body}"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn prepare_rejects_cross_origin_requests_and_accepts_headerless_requests() {
    let fake = FakeYtDlp::new(VIDEO_ID);
    let mock = success_provider();
    let mut server = WebServer::start(&fake, &mock.url());
    let url = server.url(&format!("/prepare/{VIDEO_ID}"));
    let client = client();

    for (header, value) in [
        ("Origin", "https://evil.example"),
        ("Sec-Fetch-Site", "cross-site"),
        ("Sec-Fetch-Site", "same-site"),
    ] {
        let response = send_with_retry(|| client.get(&url).header(header, value).send())
            .await
            .expect("GET prepare");
        assert_eq!(
            response.status(),
            StatusCode::BAD_REQUEST,
            "{header}: {value}"
        );
    }
    assert!(
        server.yt_dlp_invocations().is_empty(),
        "a rejected prepare request must not call yt-dlp: {:?}",
        server.yt_dlp_invocations()
    );

    let (status, body) = get_text(&server, &format!("/prepare/{VIDEO_ID}")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("<h1>Fake video</h1>"), "{body}");
    assert_eq!(server.yt_dlp_invocations().len(), 1);
    server.stop_and_assert_free();
}

#[tokio::test]
async fn prepare_rejects_invalid_video_id_and_unknown_model_with_400() {
    let fake = FakeYtDlp::new(VIDEO_ID);
    let mock = success_provider();
    let mut server = WebServer::start(&fake, &mock.url());

    for path in [
        "/prepare/not-an-id".to_owned(),
        format!("/prepare/{VIDEO_ID}?model=not-in-the-list"),
    ] {
        let (status, _) = get_text(&server, &path).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}");
    }
    assert!(
        server.yt_dlp_invocations().is_empty(),
        "an invalid prepare request must not call yt-dlp: {:?}",
        server.yt_dlp_invocations()
    );
    server.stop_and_assert_free();
}

// ---- Article page language and metadata title ----

#[tokio::test]
async fn article_page_with_original_language_localizes_metadata_and_shows_language() {
    let fake = FakeYtDlp {
        title: "Localized Title".to_owned(),
        ..FakeYtDlp::new(VIDEO_ID)
    };
    let mut server = WebServer::start(&fake, UNREACHABLE_LLM);

    let (status, body) = get_text(&server, &format!("/article/{VIDEO_ID}?lang=en-orig")).await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("data-language=\"en-orig\""), "{body}");
    assert!(body.contains("<h1>Localized Title</h1>"), "{body}");
    assert!(
        !body.contains(&format!("YouTube video {VIDEO_ID}")),
        "metadata title must replace the placeholder: {body}"
    );
    assert_eq!(fact_value(&body, "Language"), "en");
    let invocations = server.yt_dlp_invocations();
    assert_eq!(invocations.len(), 1, "{invocations:?}");
    assert!(
        invocations[0].contains("--extractor-args youtube:lang=en"),
        "metadata fetch must ask for the stripped language tag: {invocations:?}"
    );
    assert!(
        invocations[0].contains("--skip-download"),
        "{invocations:?}"
    );
    assert!(invocations[0].contains("--no-playlist"), "{invocations:?}");
    let info_path = server
        .cache_home()
        .join("readyourvid")
        .join(VIDEO_ID)
        .join("info.json");
    assert!(
        info_path.is_file(),
        "localized metadata fetch must write info.json"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn article_page_rejects_invalid_language_and_treats_blank_language_as_absent() {
    let fake = FakeYtDlp::new(VIDEO_ID);
    let mut server = WebServer::start(&fake, UNREACHABLE_LLM);

    for path in [
        format!("/article/{VIDEO_ID}?lang=bad!code"),
        format!("/article/{VIDEO_ID}?lang=bad%20code"),
    ] {
        let (status, _) = get_text(&server, &path).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}");
    }
    assert!(
        server.yt_dlp_invocations().is_empty(),
        "an invalid language must be refused before metadata fetch: {:?}",
        server.yt_dlp_invocations()
    );

    for path in [
        format!("/article/{VIDEO_ID}?lang="),
        format!("/article/{VIDEO_ID}?lang=+++"),
    ] {
        let (status, body) = get_text(&server, &path).await;
        assert_eq!(status, StatusCode::OK, "{path}: {body}");
        assert!(
            !body.contains("data-language="),
            "a blank language is no override: {body}"
        );
        assert!(
            !body.contains("<dt>Language</dt>"),
            "a blank language adds no display language: {body}"
        );
    }
    server.stop_and_assert_free();
}

#[tokio::test]
async fn uncached_article_page_uses_metadata_title_and_falls_back_when_metadata_fails() {
    let fake = FakeYtDlp {
        title: "Real Metadata Title".to_owned(),
        ..FakeYtDlp::new(VIDEO_ID)
    };
    let mut server = WebServer::start(&fake, UNREACHABLE_LLM);

    let (status, body) = get_text(&server, &format!("/article/{VIDEO_ID}")).await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("<h1>Real Metadata Title</h1>"), "{body}");
    assert!(
        body.contains("<title>Real Metadata Title - Read Your Vid</title>"),
        "{body}"
    );
    assert!(
        !body.contains(&format!("YouTube video {VIDEO_ID}")),
        "the shell must not show the placeholder when metadata succeeds: {body}"
    );
    server.stop_and_assert_free();
    drop(server);

    let marker = "RAW_UNREACHABLE_STDERR /private/secret/meta";
    let failing = FakeYtDlp {
        fail_first: 100,
        stderr: Some(marker.to_owned()),
        ..FakeYtDlp::new(VIDEO_ID)
    };
    let mut server = WebServer::start(&failing, UNREACHABLE_LLM);

    let (status, body) = get_text(&server, &format!("/article/{VIDEO_ID}")).await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains(&format!("<h1>YouTube video {VIDEO_ID}</h1>")),
        "{body}"
    );
    assert!(body.contains("new EventSource"), "{body}");
    assert!(!body.contains(marker), "raw stderr leaked: {body}");
    assert!(!body.contains("/private/secret/meta"), "{body}");
    assert!(!body.contains("simulated yt-dlp failure"), "{body}");
    server.stop_and_assert_free();
}

#[tokio::test]
async fn article_page_rejects_cross_origin_requests_and_accepts_same_origin_and_headerless() {
    let fake = FakeYtDlp::new(VIDEO_ID);
    let mock = success_provider();
    let mut server = WebServer::start(&fake, &mock.url());
    let url = server.url(&format!("/article/{VIDEO_ID}"));
    let client = client();

    for (header, value) in [
        ("Origin", "https://evil.example"),
        ("Sec-Fetch-Site", "cross-site"),
        ("Sec-Fetch-Site", "same-site"),
    ] {
        let response = send_with_retry(|| client.get(&url).header(header, value).send())
            .await
            .expect("GET article");
        assert_eq!(
            response.status(),
            StatusCode::BAD_REQUEST,
            "{header}: {value}"
        );
    }
    assert!(
        server.yt_dlp_invocations().is_empty(),
        "a rejected article request must not call yt-dlp metadata: {:?}",
        server.yt_dlp_invocations()
    );

    let origin = format!("http://127.0.0.1:{}", server.port);
    let response = send_with_retry(|| client.get(&url).header("Origin", origin.as_str()).send())
        .await
        .expect("GET same-origin article");
    assert_eq!(response.status(), StatusCode::OK);
    let body = response.text().await.expect("read same-origin body");
    assert!(body.contains("<h1>Fake video</h1>"), "{body}");

    let response = send_with_retry(|| {
        client
            .get(&url)
            .header("Sec-Fetch-Site", "same-origin")
            .send()
    })
    .await
    .expect("GET same-origin fetch metadata article");
    assert_eq!(response.status(), StatusCode::OK);

    let (status, body) = get_text(&server, &format!("/article/{VIDEO_ID}")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("<h1>Fake video</h1>"), "{body}");
    assert!(
        body.contains("new EventSource"),
        "an uncached article shell still streams: {body}"
    );
    assert_eq!(
        server.yt_dlp_invocations().len(),
        3,
        "each accepted article request fetches metadata"
    );
    server.stop_and_assert_free();
}

// ---- Stream language query ----

#[tokio::test]
async fn article_stream_uses_language_for_generation_and_cache_key() {
    let mock = success_provider();
    let fake = FakeYtDlp {
        title: "Stream Title".to_owned(),
        automatic_captions: Some(json!({
            "en-orig": [{ "ext": "vtt", "url": "http://example.invalid/c", "name": "English (Original)" }]
        })),
        vtt_language: "en-orig".to_owned(),
        ..FakeYtDlp::new(VIDEO_ID)
    };
    let mut server = WebServer::start(&fake, &mock.url());

    let (status, stream_body) = get_text(
        &server,
        &format!("/api/article/{VIDEO_ID}/stream?lang=en-orig"),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    assert!(stream_body.contains("event: done"), "{stream_body}");
    let invocations = server.yt_dlp_invocations();
    assert_eq!(
        invocations.len(),
        2,
        "a cold run probes metadata then fetches captions: {invocations:?}"
    );
    assert!(
        invocations[0].contains("--skip-download") && !invocations[0].contains("--write-subs"),
        "the first invocation is the metadata probe: {invocations:?}"
    );
    assert!(
        invocations[1].contains("--sub-langs en-orig"),
        "the caption fetch must request the selected key: {invocations:?}"
    );
    assert!(
        invocations[1].contains("--extractor-args youtube:lang=en"),
        "the caption fetch must request the stripped language tag: {invocations:?}"
    );
    let chat_requests: Vec<_> = mock
        .requests()
        .into_iter()
        .filter(|request| request.is_chat_completion())
        .collect();
    assert_eq!(
        chat_requests.len(),
        4,
        "the requested language drives one generation"
    );
    for request in &chat_requests {
        assert!(
            request.body.contains("ARTICLE LANGUAGE: en"),
            "every prompt must name the stripped output language: {}",
            request.body
        );
        assert!(
            !request.body.contains("ARTICLE LANGUAGE: en-orig"),
            "prompts must not keep the -orig suffix: {}",
            request.body
        );
    }

    let (status, cached) = get_text(&server, &format!("/article/{VIDEO_ID}?lang=en-orig")).await;
    assert_eq!(status, StatusCode::OK, "{cached}");
    assert!(cached.contains("data-language=\"en-orig\""), "{cached}");
    assert!(cached.contains("A summary."), "{cached}");
    assert!(
        !cached.contains("new EventSource"),
        "the article is cached under language en-orig: {cached}"
    );
    assert_eq!(fact_value(&cached, "Language"), "en");

    let (status, shell) = get_text(&server, &format!("/article/{VIDEO_ID}")).await;
    assert_eq!(status, StatusCode::OK, "{shell}");
    assert!(
        shell.contains("new EventSource"),
        "a no-language request must not reuse the en-orig cache entry: {shell}"
    );
    assert!(!shell.contains("A summary."), "{shell}");
    assert_eq!(
        mock.requests()
            .iter()
            .filter(|request| request.is_chat_completion())
            .count(),
        chat_requests.len(),
        "cache hits and unfetched shells must not call the LLM"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn article_stream_rejects_invalid_language_with_400() {
    let mock = success_provider();
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), &mock.url());

    for path in [
        format!("/api/article/{VIDEO_ID}/stream?lang=bad!code"),
        format!("/api/article/{VIDEO_ID}/stream?lang=bad%20code"),
    ] {
        let (status, body) = get_text(&server, &path).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {body}");
    }
    assert!(
        server.yt_dlp_invocations().is_empty(),
        "an invalid language must not call yt-dlp: {:?}",
        server.yt_dlp_invocations()
    );
    assert!(
        !mock
            .requests()
            .iter()
            .any(|request| request.is_chat_completion()),
        "an invalid language must not start generation"
    );
    server.stop_and_assert_free();
}

// ---- Cancel endpoint ----

#[tokio::test]
async fn cancel_returns_204_when_no_generation_is_active_and_is_idempotent() {
    let mock = success_provider();
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), &mock.url());
    let client = client();

    let paths = [
        format!("/api/article/{VIDEO_ID}/cancel"),
        format!("/api/article/{VIDEO_ID}/cancel?model=test-model&lang=en"),
    ];
    for path in &paths {
        for attempt in 0..2 {
            let response = send_with_retry(|| client.post(server.url(path)).send())
                .await
                .expect("POST cancel");
            assert_eq!(
                response.status(),
                StatusCode::NO_CONTENT,
                "{path} attempt {attempt}"
            );
            let body = response.bytes().await.expect("read cancel body");
            assert!(body.is_empty(), "204 must have no body");
        }
    }
    server.stop_and_assert_free();
}

#[tokio::test]
async fn cancel_rejects_cross_origin_requests_and_accepts_headerless_requests() {
    let mock = success_provider();
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), &mock.url());
    let url = server.url(&format!("/api/article/{VIDEO_ID}/cancel"));
    let client = client();

    for (header, value) in [
        ("Origin", "https://evil.example"),
        ("Sec-Fetch-Site", "cross-site"),
        ("Sec-Fetch-Site", "same-site"),
    ] {
        let response = send_with_retry(|| client.post(&url).header(header, value).send())
            .await
            .expect("POST cancel");
        assert_eq!(
            response.status(),
            StatusCode::BAD_REQUEST,
            "{header}: {value}"
        );
    }

    let response = send_with_retry(|| client.post(&url).send())
        .await
        .expect("POST headerless cancel");
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    server.stop_and_assert_free();
}

#[tokio::test]
async fn cancel_rejects_invalid_video_model_and_language_with_400() {
    let mock = success_provider();
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), &mock.url());
    let client = client();

    for path in [
        "/api/article/not-an-id/cancel".to_owned(),
        format!("/api/article/{VIDEO_ID}/cancel?model=not-in-the-list"),
        format!("/api/article/{VIDEO_ID}/cancel?lang=bad!code"),
        format!("/api/article/{VIDEO_ID}/cancel?lang=bad%20code"),
    ] {
        let response = send_with_retry(|| client.post(server.url(&path)).send())
            .await
            .expect("POST cancel");
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{path}");
    }
    server.stop_and_assert_free();
}

#[tokio::test]
async fn cancel_stops_an_in_flight_generation_and_the_stream_ends_with_cancelled() {
    let started = Arc::new(Notify::new());
    let started_for_mock = Arc::clone(&started);
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let mock = MockServer::start(move |request| {
        if request.method == "GET" && request.path == "/models" {
            return (200, model_catalogue_json());
        }
        if request.is_chat_completion() {
            started_for_mock.notify_one();
            let _ = release_rx.recv();
        }
        article_reply(&request.body)
    });
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), &mock.url());
    let client = reqwest::Client::new();
    let stream_url = server.url(&format!("/api/article/{VIDEO_ID}/stream?lang=en"));
    let cancel_url = server.url(&format!("/api/article/{VIDEO_ID}/cancel?lang=en"));
    let stream_client = client.clone();
    let stream_task = tokio::spawn(async move {
        let response = stream_client
            .get(&stream_url)
            .send()
            .await
            .expect("send stream request");
        let status = response.status();
        let body = response.text().await.expect("read stream body");
        (status, body)
    });

    tokio::time::timeout(Duration::from_secs(10), started.notified())
        .await
        .expect("generation must reach the LLM before cancellation");
    let outcome = tokio::time::timeout(Duration::from_secs(10), async {
        let cancel_response = client
            .post(&cancel_url)
            .send()
            .await
            .expect("POST cancel in flight");
        let cancel_status = cancel_response.status();
        let (stream_status, stream_body) = stream_task.await.expect("join stream task");
        (cancel_status, stream_status, stream_body)
    })
    .await;
    release_tx.send(()).ok();
    let (cancel_status, stream_status, stream_body) =
        outcome.expect("the stream must end after cancellation");

    assert_eq!(cancel_status, StatusCode::NO_CONTENT);
    assert_eq!(stream_status, StatusCode::OK);
    assert!(
        stream_body.contains("event: error"),
        "cancelled stream must end with an error event: {stream_body}"
    );
    assert!(
        stream_body.contains("\"message\":\"Generation cancelled.\""),
        "cancelled stream must carry the cancellation message: {stream_body}"
    );
    assert!(
        !stream_body.contains("event: done"),
        "a cancelled stream must not finish with done: {stream_body}"
    );
    server.stop_and_assert_free();
}
