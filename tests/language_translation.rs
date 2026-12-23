//! Destination-language article generation end to end: caption base selection, cache, UI, and
//! prompt language.
//!
//! Every test drives a real `readyourvid serve` child with isolated cwd/HOME/cache, a fake `yt-dlp`, and
//! a loopback mock provider. Nothing touches the real network or wall clock.

mod common;

use common::{
    FakeYtDlp, MockServer, WebServer, send_text_with_retry, success_provider, write_file,
};
use reqwest::StatusCode;
use reqwest::redirect::Policy;
use serde_json::json;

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

fn translation_fake() -> FakeYtDlp {
    FakeYtDlp {
        title: "Localized Title".to_owned(),
        automatic_captions: Some(json!({
            "en-orig": [{ "ext": "vtt", "url": "http://example.invalid/en-orig", "name": "English (Original)" }],
            "fr": [{ "ext": "vtt", "url": "http://example.invalid/fr" }]
        })),
        vtt_language: "en-orig".to_owned(),
        ..FakeYtDlp::new(VIDEO_ID)
    }
}

fn concurrent_translation_fake() -> FakeYtDlp {
    FakeYtDlp {
        title: "Localized Title".to_owned(),
        automatic_captions: Some(json!({
            "en-orig": [{ "ext": "vtt", "url": "http://example.invalid/en-orig", "name": "English (Original)" }]
        })),
        vtt_language: "en-orig".to_owned(),
        caption_delay_ms: 200,
        ..FakeYtDlp::new(VIDEO_ID)
    }
}

fn prompt_contents(mock: &MockServer) -> Vec<String> {
    mock.requests()
        .into_iter()
        .filter(|request| request.is_chat_completion())
        .map(|request| {
            let body: serde_json::Value =
                serde_json::from_str(&request.body).expect("chat request body is JSON");
            body["messages"][0]["content"]
                .as_str()
                .expect("chat request carries a user prompt")
                .to_owned()
        })
        .collect()
}

fn assert_prompt_title(prompts: &[String], expected: &str) {
    let expected_line = format!("VIDEO TITLE: {expected}");
    let title_lines: Vec<&str> = prompts
        .iter()
        .flat_map(|prompt| prompt.lines())
        .filter(|line| line.starts_with("VIDEO TITLE: "))
        .collect();
    assert_eq!(
        title_lines.len(),
        2,
        "proposal and summary prompts must each carry the video title: {title_lines:?}"
    );
    for line in title_lines {
        assert_eq!(
            line, expected_line,
            "unexpected video title in generation prompts"
        );
    }
}

fn assert_generation_prompts(prompts: &[String], language: &str) {
    assert_eq!(
        prompts.len(),
        4,
        "one generation makes a proposal, a summary, and two section requests"
    );
    let expected = format!("ARTICLE LANGUAGE: {language}");
    for prompt in prompts {
        assert!(
            prompt.lines().any(|line| line == expected.as_str()),
            "every generation prompt must name `{expected}`:\n{prompt}"
        );
        assert!(
            !prompt.lines().any(|line| {
                line.starts_with("ARTICLE LANGUAGE: ") && line != expected.as_str()
            }),
            "prompt must carry only the requested article language:\n{prompt}"
        );
    }
    assert_eq!(
        prompts
            .iter()
            .filter(|prompt| prompt.contains("You split a YouTube transcript"))
            .count(),
        1,
        "the structure proposal prompt must carry the article language"
    );
    assert_eq!(
        prompts
            .iter()
            .filter(|prompt| prompt.contains("You summarise a YouTube transcript"))
            .count(),
        1,
        "the summary prompt must carry the article language"
    );
    assert_eq!(
        prompts
            .iter()
            .filter(|prompt| prompt.contains("You rewrite one section"))
            .count(),
        2,
        "each section prompt must carry the article language"
    );
}

#[tokio::test]
async fn translated_stream_fetches_base_caption_and_separates_article_cache_keys() {
    let fake = translation_fake();
    let mock = success_provider();
    let mut server = WebServer::start(&fake, &mock.url());

    let (status, stream_body) =
        get_text(&server, &format!("/api/article/{VIDEO_ID}/stream?lang=fr")).await;
    assert_eq!(status, StatusCode::OK, "{stream_body}");
    assert!(stream_body.contains("event: done"), "{stream_body}");

    let invocations = server.yt_dlp_invocations();
    assert_eq!(
        invocations.len(),
        2,
        "a cold translation probes metadata then fetches the base caption: {invocations:?}"
    );
    assert!(
        !invocations[0].contains("--sub-langs")
            && !invocations[0].contains("--extractor-args youtube:lang"),
        "the metadata probe must not ask for a caption track or frozen language: {invocations:?}"
    );
    assert!(
        invocations[1].contains("--sub-langs en-orig"),
        "translation must fetch the original base caption: {invocations:?}"
    );
    assert!(
        !invocations[1].contains("--sub-langs fr"),
        "YouTube auto-translated captions must never be requested: {invocations:?}"
    );
    assert!(
        invocations[1].contains("--extractor-args youtube:lang=fr"),
        "metadata localization uses the destination tag: {invocations:?}"
    );
    assert!(
        !invocations[1].contains("--extractor-args youtube:lang=en-orig"),
        "metadata localization must not keep the caption -orig suffix: {invocations:?}"
    );

    let cache_dir = server.cache_home().join("readyourvid").join(VIDEO_ID);
    assert!(
        cache_dir.join("en-orig.vtt").is_file(),
        "the base caption VTT must be cached under its caption code"
    );
    assert!(
        !cache_dir.join("fr.vtt").exists(),
        "the destination language must not be downloaded as a VTT"
    );
    assert!(
        !cache_dir.join("en.vtt").exists(),
        "the base caption must not use the stripped tag as its file key"
    );
    let info_lang = std::fs::read_to_string(cache_dir.join("info.lang"))
        .expect("cold translation must write info.lang");
    assert_eq!(
        info_lang, "fr",
        "info.lang must hold the mapped metadata language tag"
    );

    let prompts = prompt_contents(&mock);
    assert_generation_prompts(&prompts, "fr");

    let (status, cached) = get_text(&server, &format!("/article/{VIDEO_ID}?lang=fr")).await;
    assert_eq!(status, StatusCode::OK, "{cached}");
    assert!(cached.contains("data-language=\"fr\""), "{cached}");
    assert!(cached.contains("A summary."), "{cached}");
    assert!(
        !cached.contains("new EventSource"),
        "the fr article must be cached: {cached}"
    );
    assert_eq!(fact_value(&cached, "Language"), "fr");
    assert_eq!(
        server.yt_dlp_invocations().len(),
        2,
        "a cached article page must not call yt-dlp"
    );
    assert_eq!(
        prompt_contents(&mock).len(),
        4,
        "cache hits must not call the LLM"
    );

    let (status, original_shell) =
        get_text(&server, &format!("/article/{VIDEO_ID}?lang=en-orig")).await;
    assert_eq!(status, StatusCode::OK, "{original_shell}");
    assert!(
        original_shell.contains("new EventSource"),
        "the original-language request must not reuse the fr cache: {original_shell}"
    );
    assert!(
        !original_shell.contains("A summary."),
        "the uncached original shell must not render the translated article: {original_shell}"
    );
    assert!(
        original_shell.contains("data-language=\"en-orig\""),
        "{original_shell}"
    );
    assert_eq!(fact_value(&original_shell, "Language"), "en");
    let invocations = server.yt_dlp_invocations();
    assert_eq!(
        invocations.len(),
        3,
        "the shell metadata prefetch adds one localized metadata call: {invocations:?}"
    );
    assert!(
        invocations[2].contains("--extractor-args youtube:lang=en"),
        "shell metadata prefetch uses the stripped original tag: {invocations:?}"
    );

    let (status, original_stream) = get_text(
        &server,
        &format!("/api/article/{VIDEO_ID}/stream?lang=en-orig"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{original_stream}");
    assert!(original_stream.contains("event: done"), "{original_stream}");
    assert_eq!(
        server.yt_dlp_invocations().len(),
        3,
        "the cached base VTT must serve original-language generation without new yt-dlp calls: {:?}",
        server.yt_dlp_invocations()
    );

    let prompts = prompt_contents(&mock);
    assert_eq!(
        prompts.len(),
        8,
        "the original-language key must generate its own article"
    );
    assert_generation_prompts(&prompts[4..], "en");

    let (status, original_cached) =
        get_text(&server, &format!("/article/{VIDEO_ID}?lang=en-orig")).await;
    assert_eq!(status, StatusCode::OK, "{original_cached}");
    assert!(
        original_cached.contains("data-language=\"en-orig\""),
        "{original_cached}"
    );
    assert!(original_cached.contains("A summary."), "{original_cached}");
    assert!(
        !original_cached.contains("new EventSource"),
        "the en-orig article must now be cached: {original_cached}"
    );
    assert_eq!(fact_value(&original_cached, "Language"), "en");

    let (status, fr_again) = get_text(&server, &format!("/article/{VIDEO_ID}?lang=fr")).await;
    assert_eq!(status, StatusCode::OK, "{fr_again}");
    assert!(!fr_again.contains("new EventSource"), "{fr_again}");
    assert_eq!(fact_value(&fr_again, "Language"), "fr");
    assert_eq!(server.yt_dlp_invocations().len(), 3);
    assert_eq!(prompt_contents(&mock).len(), 8);
    server.stop_and_assert_free();
}

#[tokio::test]
async fn concurrent_destination_streams_share_one_base_caption_fetch_and_leave_no_temp_files() {
    let fake = concurrent_translation_fake();
    let mock = success_provider();
    let mut server = WebServer::start(&fake, &mock.url());

    let fr_path = format!("/api/article/{VIDEO_ID}/stream?lang=fr");
    let de_path = format!("/api/article/{VIDEO_ID}/stream?lang=de");
    let (fr, de) = tokio::join!(get_text(&server, &fr_path), get_text(&server, &de_path));
    let (fr_status, fr_body) = fr;
    let (de_status, de_body) = de;

    assert_eq!(fr_status, StatusCode::OK, "{fr_body}");
    assert_eq!(de_status, StatusCode::OK, "{de_body}");
    assert!(
        fr_body.contains("event: done"),
        "fr stream must finish: {fr_body}"
    );
    assert!(
        de_body.contains("event: done"),
        "de stream must finish: {de_body}"
    );

    let invocations = server.yt_dlp_invocations();
    assert_eq!(
        invocations.len(),
        2,
        "concurrent destination streams must share one probe and one base caption fetch: {invocations:?}"
    );
    assert!(
        !invocations[0].contains("--sub-langs")
            && !invocations[0].contains("--extractor-args youtube:lang"),
        "the first invocation must be the shared metadata probe: {invocations:?}"
    );
    assert!(
        invocations[1].contains("--sub-langs en-orig"),
        "the second invocation must fetch the shared base caption: {invocations:?}"
    );
    assert!(
        !invocations[1].contains("--sub-langs fr") && !invocations[1].contains("--sub-langs de"),
        "destination languages must never be fetched from YouTube: {invocations:?}"
    );
    assert_eq!(
        server.yt_dlp_count(),
        2,
        "the second stream must reuse the cache without another yt-dlp call"
    );

    let cache_dir = server.cache_home().join("readyourvid").join(VIDEO_ID);
    assert!(
        cache_dir.join("en-orig.vtt").is_file(),
        "the shared base caption VTT must be cached"
    );
    assert!(
        !cache_dir.join("fr.vtt").exists() && !cache_dir.join("de.vtt").exists(),
        "destination languages must not be cached as VTT files"
    );
    let temp_files: Vec<String> = std::fs::read_dir(&cache_dir)
        .expect("read video cache directory")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".tmp"))
        .collect();
    assert!(
        temp_files.is_empty(),
        "atomic cache writes must not leave temp files behind: {temp_files:?}"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn article_shell_for_a_destination_language_localizes_metadata_and_shows_the_language() {
    let fake = translation_fake();
    let mock = success_provider();
    let mut server = WebServer::start(&fake, &mock.url());

    let (status, body) = get_text(&server, &format!("/article/{VIDEO_ID}?lang=fr")).await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains("data-language=\"fr\""),
        "the shell must carry the destination language code: {body}"
    );
    assert!(
        body.contains("<h1>Localized Title</h1>"),
        "the shell must show the localized metadata title: {body}"
    );
    assert!(
        body.contains("new EventSource"),
        "an uncached destination article shell still streams: {body}"
    );
    assert_eq!(
        fact_value(&body, "Language"),
        "fr",
        "the facts row must display the destination language"
    );

    let invocations = server.yt_dlp_invocations();
    assert_eq!(
        invocations.len(),
        1,
        "the shell runs one metadata fetch: {invocations:?}"
    );
    assert!(
        invocations[0].contains("--extractor-args youtube:lang=fr"),
        "the shell metadata fetch must pass the destination language tag: {invocations:?}"
    );
    assert!(
        invocations[0].contains("--skip-download") && !invocations[0].contains("--write-subs"),
        "the shell must fetch metadata only, never captions: {invocations:?}"
    );
    assert!(
        prompt_contents(&mock).is_empty(),
        "rendering the shell must not call the LLM"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn direct_article_flow_keeps_the_default_title_with_an_unlocalized_sidecar() {
    const DEFAULT_TITLE: &str = "Fake video";
    let fake = FakeYtDlp::new(VIDEO_ID);
    let mock = success_provider();
    let mut server = WebServer::start(&fake, &mock.url());
    let cache_dir = server.cache_home().join("readyourvid").join(VIDEO_ID);
    write_file(&cache_dir.join("en.vtt"), &fake.vtt());

    let (status, shell) = get_text(&server, &format!("/article/{VIDEO_ID}")).await;

    assert_eq!(status, StatusCode::OK, "{shell}");
    assert!(shell.contains("<h1>Fake video</h1>"), "{shell}");
    assert_eq!(
        std::fs::read_to_string(cache_dir.join("info.lang"))
            .expect("the shell metadata fetch must write info.lang"),
        "",
        "unlocalized shell metadata must write an empty info.lang sidecar"
    );
    assert_eq!(
        server.yt_dlp_invocations().len(),
        1,
        "the shell runs one metadata fetch: {:?}",
        server.yt_dlp_invocations()
    );
    assert!(
        !server.yt_dlp_invocations()[0].contains("--extractor-args"),
        "direct article shell metadata must be unlocalized: {:?}",
        server.yt_dlp_invocations()
    );

    let (status, stream) = get_text(&server, &format!("/api/article/{VIDEO_ID}/stream")).await;

    assert_eq!(status, StatusCode::OK, "{stream}");
    assert!(stream.contains("event: done"), "{stream}");
    assert_eq!(
        server.yt_dlp_invocations().len(),
        1,
        "the cached metadata and base VTT must skip all further yt-dlp calls: {:?}",
        server.yt_dlp_invocations()
    );
    assert_eq!(
        std::fs::read_to_string(cache_dir.join("info.lang"))
            .expect("info.lang must remain present after streaming"),
        "",
        "streaming must leave the unlocalized sidecar empty"
    );

    let fallback = format!("YouTube video {VIDEO_ID}");
    let prompts = prompt_contents(&mock);
    assert_eq!(
        prompts.len(),
        4,
        "one generation makes a proposal, a summary, and two section requests"
    );
    assert_prompt_title(&prompts, DEFAULT_TITLE);
    for prompt in &prompts {
        assert!(
            !prompt.contains(&fallback),
            "the default cached title must not fall back to the generic title:\n{prompt}"
        );
    }

    let (status, article) = get_text(&server, &format!("/article/{VIDEO_ID}")).await;
    assert_eq!(status, StatusCode::OK, "{article}");
    assert!(article.contains("<h1>Fake video</h1>"), "{article}");
    assert!(
        !article.contains(&fallback),
        "the generated article must keep the default title: {article}"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn article_shell_metadata_fetch_writes_the_localized_sidecar_for_a_cached_base_stream() {
    let fake = translation_fake();
    let mock = success_provider();
    let mut server = WebServer::start(&fake, &mock.url());
    let cache_dir = server.cache_home().join("readyourvid").join(VIDEO_ID);

    let (status, shell) = get_text(&server, &format!("/article/{VIDEO_ID}?lang=fr")).await;

    assert_eq!(status, StatusCode::OK, "{shell}");
    assert!(shell.contains("<h1>Localized Title</h1>"), "{shell}");
    let info_lang = std::fs::read_to_string(cache_dir.join("info.lang"))
        .expect("article shell metadata fetch must write info.lang");
    assert_eq!(
        info_lang, "fr",
        "the shell metadata fetch must record the mapped metadata language"
    );
    assert_eq!(
        server.yt_dlp_invocations().len(),
        1,
        "the shell runs one metadata fetch: {:?}",
        server.yt_dlp_invocations()
    );

    write_file(&cache_dir.join("en-orig.vtt"), &fake.vtt());

    let (status, stream) =
        get_text(&server, &format!("/api/article/{VIDEO_ID}/stream?lang=fr")).await;

    assert_eq!(status, StatusCode::OK, "{stream}");
    assert!(stream.contains("event: done"), "{stream}");
    assert_eq!(
        server.yt_dlp_invocations().len(),
        1,
        "the cached metadata sidecar and base VTT must skip all further yt-dlp calls: {:?}",
        server.yt_dlp_invocations()
    );
    let prompts = prompt_contents(&mock);
    assert_generation_prompts(&prompts, "fr");
    assert_prompt_title(&prompts, "Localized Title");

    let (status, cached) = get_text(&server, &format!("/article/{VIDEO_ID}?lang=fr")).await;
    assert_eq!(status, StatusCode::OK, "{cached}");
    assert!(cached.contains("<h1>Localized Title</h1>"), "{cached}");
    assert!(
        !cached.contains(&format!("YouTube video {VIDEO_ID}")),
        "a matching sidecar must preserve the localized title: {cached}"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn chinese_destination_stream_maps_metadata_language_to_a_yt_dlp_supported_code() {
    let fake = translation_fake();
    let mock = success_provider();
    let mut server = WebServer::start(&fake, &mock.url());

    let (status, stream_body) = get_text(
        &server,
        &format!("/api/article/{VIDEO_ID}/stream?lang=zh-Hans"),
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{stream_body}");
    assert!(
        stream_body.contains("event: done"),
        "the zh-Hans stream must finish: {stream_body}"
    );

    let invocations = server.yt_dlp_invocations();
    assert_eq!(
        invocations.len(),
        2,
        "a cold zh-Hans translation probes metadata then fetches the base caption: {invocations:?}"
    );
    for invocation in &invocations {
        assert!(
            !invocation.contains("youtube:lang=zh-Hans"),
            "no yt-dlp invocation may carry the unsupported zh-Hans metadata tag: {invocations:?}"
        );
    }
    assert!(
        invocations[1].contains("--sub-langs en-orig"),
        "translation must fetch the original base caption: {invocations:?}"
    );
    assert!(
        !invocations[1].contains("--sub-langs zh-Hans"),
        "the destination language must never be requested as a caption track: {invocations:?}"
    );
    assert!(
        invocations[1].contains("--extractor-args youtube:lang=zh-CN"),
        "zh-Hans metadata localization must map to zh-CN: {invocations:?}"
    );

    let cache_dir = server.cache_home().join("readyourvid").join(VIDEO_ID);
    assert!(
        cache_dir.join("en-orig.vtt").is_file(),
        "the base caption VTT must be cached under its caption code"
    );
    assert!(
        !cache_dir.join("zh-Hans.vtt").exists(),
        "the destination language must not be cached as a VTT file"
    );
    let info_lang = std::fs::read_to_string(cache_dir.join("info.lang"))
        .expect("cold zh-Hans translation must write info.lang");
    assert_eq!(
        info_lang, "zh-CN",
        "info.lang must hold the mapped metadata language tag"
    );

    let prompts = prompt_contents(&mock);
    assert_generation_prompts(&prompts, "zh-Hans");

    let (status, cached) = get_text(&server, &format!("/article/{VIDEO_ID}?lang=zh-Hans")).await;
    assert_eq!(status, StatusCode::OK, "{cached}");
    assert!(
        !cached.contains("new EventSource"),
        "the zh-Hans article must be cached: {cached}"
    );
    assert_eq!(fact_value(&cached, "Language"), "zh-Hans");
    assert_eq!(
        server.yt_dlp_invocations().len(),
        2,
        "a cached zh-Hans article must not call yt-dlp again"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn article_shell_maps_chinese_destination_to_a_supported_metadata_language_tag() {
    let fake = translation_fake();
    let mock = success_provider();
    let mut server = WebServer::start(&fake, &mock.url());

    let (status, body) = get_text(&server, &format!("/article/{VIDEO_ID}?lang=zh-Hans")).await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains("data-language=\"zh-Hans\""),
        "the shell must carry the standard destination language code: {body}"
    );
    assert!(
        body.contains("<h1>Localized Title</h1>"),
        "the shell must show the fake metadata title: {body}"
    );
    assert!(
        body.contains("new EventSource"),
        "an uncached destination article shell still streams: {body}"
    );
    assert_eq!(
        fact_value(&body, "Language"),
        "zh-Hans",
        "the facts row must display the standard destination language"
    );

    let invocations = server.yt_dlp_invocations();
    assert_eq!(
        invocations.len(),
        1,
        "the shell runs one metadata fetch: {invocations:?}"
    );
    assert!(
        invocations[0].contains("--extractor-args youtube:lang=zh-CN"),
        "the shell metadata fetch must map zh-Hans to zh-CN: {invocations:?}"
    );
    assert!(
        !invocations[0].contains("youtube:lang=zh-Hans"),
        "the shell metadata fetch must not send the unsupported zh-Hans tag: {invocations:?}"
    );
    assert!(
        invocations[0].contains("--skip-download") && !invocations[0].contains("--write-subs"),
        "the shell must fetch metadata only, never captions: {invocations:?}"
    );
    assert!(
        prompt_contents(&mock).is_empty(),
        "rendering the shell must not call the LLM"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn article_shell_omits_extractor_args_for_an_unsupported_language_code() {
    let fake = translation_fake();
    let mock = success_provider();
    let mut server = WebServer::start(&fake, &mock.url());

    let (status, body) = get_text(&server, &format!("/article/{VIDEO_ID}?lang=xx")).await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains("<h1>Localized Title</h1>"),
        "metadata must still render when the language tag has no supported mapping: {body}"
    );
    assert!(
        body.contains("data-language=\"xx\""),
        "the shell must keep the requested language code: {body}"
    );
    assert_eq!(
        fact_value(&body, "Language"),
        "xx",
        "the facts row must display the requested language code"
    );
    assert!(
        body.contains("new EventSource"),
        "the shell still streams for a format-valid unsupported code: {body}"
    );

    let invocations = server.yt_dlp_invocations();
    assert_eq!(
        invocations.len(),
        1,
        "the shell runs one metadata fetch: {invocations:?}"
    );
    assert!(
        !invocations[0].contains("--extractor-args") && !invocations[0].contains("youtube:lang="),
        "an unsupported language code must omit metadata localization: {invocations:?}"
    );
    assert!(
        invocations[0].contains("--skip-download") && !invocations[0].contains("--write-subs"),
        "the shell must fetch metadata only, never captions: {invocations:?}"
    );
    assert!(
        prompt_contents(&mock).is_empty(),
        "rendering the shell must not call the LLM"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn stream_for_an_unsupported_original_caption_code_omits_extractor_args() {
    let fake = FakeYtDlp {
        title: "Localized Title".to_owned(),
        subtitles: Some(json!({
            "xx": [{ "ext": "vtt", "url": "http://example.invalid/xx", "name": "Unknown" }]
        })),
        vtt_language: "xx".to_owned(),
        ..FakeYtDlp::new(VIDEO_ID)
    };
    let mock = success_provider();
    let mut server = WebServer::start(&fake, &mock.url());

    let (status, stream_body) =
        get_text(&server, &format!("/api/article/{VIDEO_ID}/stream?lang=xx")).await;

    assert_eq!(status, StatusCode::OK, "{stream_body}");
    assert!(
        stream_body.contains("event: done"),
        "the unsupported-code stream must finish: {stream_body}"
    );

    let invocations = server.yt_dlp_invocations();
    assert_eq!(
        invocations.len(),
        2,
        "a cold stream probes metadata then fetches the caption: {invocations:?}"
    );
    for invocation in &invocations {
        assert!(
            !invocation.contains("--extractor-args") && !invocation.contains("youtube:lang="),
            "an unsupported original caption code must omit metadata localization: {invocations:?}"
        );
    }
    assert!(
        invocations[1].contains("--sub-langs xx"),
        "the caption fetch must still request the original caption track: {invocations:?}"
    );

    let cache_dir = server.cache_home().join("readyourvid").join(VIDEO_ID);
    assert!(
        cache_dir.join("xx.vtt").is_file(),
        "the original caption VTT must be cached under its caption code"
    );

    let prompts = prompt_contents(&mock);
    assert_generation_prompts(&prompts, "xx");
    server.stop_and_assert_free();
}
