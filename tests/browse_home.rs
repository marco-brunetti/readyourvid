//! Browse home: search form, search results, channel add/remove, channel pages, cross-origin
//! guards, and the public browse validation helpers.
//!
//! Every integration test drives a real `readyourvid serve` child with isolated cwd/HOME/cache and a fake
//! `yt-dlp` configured to answer search and channel feed calls. Tests are offline and deterministic.

mod common;

use std::path::PathBuf;

use common::{
    FakeYtDlp, UNREACHABLE_LLM, WebServer, raw_request, send_text_with_retry, send_with_retry,
    success_provider, write_file,
};
use readyourvid::Error;
use readyourvid::browse::{
    MAX_CHANNEL_INPUT_LENGTH, MAX_QUERY_LENGTH, is_valid_channel_id, parse_channel_id,
    validate_search_query,
};
use reqwest::StatusCode;
use reqwest::redirect::Policy;
use serde_json::{Value, json};

const VIDEO_ID: &str = "testvideo03";
const CHANNEL_ID: &str = "UCsyntheticChannel000001";
const OTHER_CHANNEL_ID: &str = "UC1234567890123456789012";
const THIRD_CHANNEL_ID: &str = "UCabcdefghijklmnopqrstuv";

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(Policy::none())
        .build()
        .expect("build HTTP client")
}

fn video_entry(
    id: &str,
    title: &str,
    channel: &str,
    duration: Option<f64>,
    views: Option<u64>,
) -> Value {
    let mut value = json!({
        "id": id,
        "title": title,
        "channel": channel,
    });
    if let Some(duration) = duration {
        value["duration"] = json!(duration);
    }
    if let Some(views) = views {
        value["view_count"] = json!(views);
    }
    value
}

fn search_payload(entries: Vec<Value>) -> String {
    json!({ "entries": entries }).to_string()
}

fn channel_payload(channel: &str, entries: Vec<Value>) -> String {
    json!({ "channel": channel, "entries": entries }).to_string()
}

fn fake_with_search(search_json: String) -> FakeYtDlp {
    FakeYtDlp {
        search_json: Some(search_json),
        ..FakeYtDlp::new(VIDEO_ID)
    }
}

fn fake_with_channel(channel_json: String) -> FakeYtDlp {
    FakeYtDlp {
        channel_json: Some(channel_json),
        ..FakeYtDlp::new(VIDEO_ID)
    }
}

fn location(response: &reqwest::Response) -> Option<String> {
    response
        .headers()
        .get("location")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
}

async fn get_response(server: &WebServer, path: &str) -> reqwest::Response {
    let url = server.url(path);
    let client = client();
    send_with_retry(|| client.get(&url).send())
        .await
        .expect("GET request")
}

async fn get_response_with_query(
    server: &WebServer,
    path: &str,
    key: &'static str,
    value: &str,
) -> reqwest::Response {
    let url = server.url(path);
    let client = client();
    let value = value.to_owned();
    send_with_retry(|| client.get(&url).query(&[(key, value.as_str())]).send())
        .await
        .expect("GET request with query")
}

async fn get_text(server: &WebServer, path: &str) -> (StatusCode, String) {
    let url = server.url(path);
    let client = client();
    send_text_with_retry(|| client.get(&url).send())
        .await
        .expect("GET request")
}

async fn get_text_with_query(
    server: &WebServer,
    path: &str,
    key: &'static str,
    value: &str,
) -> (StatusCode, String) {
    let response = get_response_with_query(server, path, key, value).await;
    let status = response.status();
    let body = response.text().await.expect("response body");
    (status, body)
}

async fn post_form(
    server: &WebServer,
    path: &str,
    fields: Vec<(&'static str, String)>,
) -> reqwest::Response {
    post_form_headers(server, path, fields, Vec::new()).await
}

async fn post_form_headers(
    server: &WebServer,
    path: &str,
    fields: Vec<(&'static str, String)>,
    headers: Vec<(&'static str, &'static str)>,
) -> reqwest::Response {
    let url = server.url(path);
    let client = client();
    send_with_retry(|| {
        let mut request = client.post(&url).form(&fields);
        for (name, value) in &headers {
            request = request.header(*name, *value);
        }
        request.send()
    })
    .await
    .expect("POST form")
}

fn channels_path(server: &WebServer) -> PathBuf {
    server.home().join(".readyourvid").join("channels.json")
}

fn channels_in_store(server: &WebServer) -> Vec<Value> {
    let path = channels_path(server);
    let raw = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    serde_json::from_str(&raw)
        .unwrap_or_else(|error| panic!("{} is not JSON: {error}: {raw}", path.display()))
}

/// The `<a class="video-card">...</a>` chunk for `video_id`.
fn card_for<'a>(body: &'a str, video_id: &str) -> &'a str {
    let marker = format!("href=\"/prepare/{video_id}\"");
    let marker_offset = body
        .find(&marker)
        .unwrap_or_else(|| panic!("missing card for {video_id}: {body}"));
    let anchor_start = body[..marker_offset]
        .rfind("<a ")
        .unwrap_or_else(|| panic!("card for {video_id} has no anchor start: {body}"));
    let anchor_end = body[anchor_start..]
        .find("</a>")
        .map(|offset| anchor_start + offset + "</a>".len())
        .unwrap_or_else(|| panic!("card for {video_id} has no closing anchor: {body}"));
    &body[anchor_start..anchor_end]
}

// ---- Home ----

#[tokio::test]
async fn home_renders_search_channels_and_paste_forms_without_calling_yt_dlp() {
    let mock = success_provider();
    let fake = FakeYtDlp {
        search_json: Some(search_payload(vec![video_entry(
            VIDEO_ID,
            "Search hit",
            "Channel",
            Some(60.0),
            Some(10),
        )])),
        channel_json: Some(channel_payload("Followed", Vec::new())),
        ..FakeYtDlp::new(VIDEO_ID)
    };
    let mut server = WebServer::start(&fake, &mock.url());

    let (status, body) = get_text(&server, "/").await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("action=\"/search\""), "{body}");
    assert!(body.contains("name=\"q\""), "{body}");
    assert!(
        body.contains("<button type=\"submit\" aria-label=\"Search\">"),
        "{body}"
    );
    assert!(
        body.contains("aria-hidden=\"true\" focusable=\"false\" fill=\"currentColor\""),
        "masthead search button must use the inline SVG magnifier: {body}"
    );
    assert!(body.contains("action=\"/channels\""), "{body}");
    assert!(body.contains("name=\"channel\""), "{body}");
    assert!(body.contains("No followed channels yet"), "{body}");
    assert!(body.contains("Add channel"), "{body}");
    assert!(body.contains("name=\"url\""), "{body}");
    assert!(body.contains("Read it"), "{body}");
    assert!(
        body.contains("<select id=\"model\" name=\"model\">"),
        "{body}"
    );
    assert!(body.contains("value=\"test-model\" selected"), "{body}");
    assert!(
        server.yt_dlp_invocations().is_empty(),
        "GET / must not call yt-dlp: {:?}",
        server.yt_dlp_invocations()
    );
    assert_eq!(server.yt_dlp_count(), 0);
    server.stop_and_assert_free();
}

// ---- Search results ----

#[tokio::test]
async fn search_renders_video_cards_with_thumbnail_metadata_and_prepare_links() {
    let second_id = "abcdEFGH_12";
    let fake = fake_with_search(search_payload(vec![
        video_entry(
            VIDEO_ID,
            "First video title",
            "First channel",
            Some(120.0),
            Some(500),
        ),
        video_entry(
            second_id,
            "Second video title",
            "Second channel",
            Some(60.0),
            Some(4200),
        ),
    ]));
    let mut server = WebServer::start(&fake, UNREACHABLE_LLM);

    let (status, body) = get_text(&server, "/search?q=rust+async").await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body.matches("class=\"video-card\"").count(), 2, "{body}");
    assert!(body.contains("value=\"rust async\""), "{body}");
    assert!(
        !body.contains("?model="),
        "cards must not add a model query: {body}"
    );

    let first = card_for(&body, VIDEO_ID);
    assert!(
        first.starts_with(&format!(
            "<a class=\"video-card\" href=\"/prepare/{VIDEO_ID}\" data-loading=\"Loading video\">"
        )),
        "{first}"
    );
    assert!(
        first.contains(&format!(
            "src=\"https://i.ytimg.com/vi/{VIDEO_ID}/mqdefault.jpg\""
        )),
        "{first}"
    );
    assert!(first.contains("loading=\"lazy\""), "{first}");
    assert!(first.contains("alt=\"\""), "{first}");
    assert!(first.contains("First video title"), "{first}");
    assert!(first.contains("First channel"), "{first}");
    assert!(first.contains("2:00"), "{first}");
    assert!(first.contains("500 views"), "{first}");
    assert!(
        !first.contains("youtube.com") && !first.contains("target="),
        "a card must not link out to YouTube: {first}"
    );

    let second = card_for(&body, second_id);
    assert!(
        second.starts_with(&format!(
            "<a class=\"video-card\" href=\"/prepare/{second_id}\" data-loading=\"Loading video\">"
        )),
        "{second}"
    );
    assert!(second.contains("Second video title"), "{second}");
    assert!(second.contains("4.2K views"), "{second}");
    server.stop_and_assert_free();
}

#[tokio::test]
async fn search_with_no_entries_renders_the_empty_state_not_an_error() {
    let fake = fake_with_search(search_payload(Vec::new()));
    let mut server = WebServer::start(&fake, UNREACHABLE_LLM);

    let (status, body) = get_text(&server, "/search?q=no+results").await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("No videos found"), "{body}");
    assert!(!body.contains("class=\"error\""), "{body}");
    assert!(!body.contains("class=\"video-card\""), "{body}");
    assert!(body.contains("value=\"no results\""), "{body}");
    server.stop_and_assert_free();
}

#[tokio::test]
async fn search_cards_use_singular_views_and_carry_rounding_at_unit_boundaries() {
    let one = "ONEVIEW0001";
    let nine_ninety_nine = "VIEWS000999";
    let near_million = "VIEWS999950";
    let near_billion = "BILLION0001";
    let fake = fake_with_search(search_payload(vec![
        video_entry(one, "One view", "Channel", Some(60.0), Some(1)),
        video_entry(
            nine_ninety_nine,
            "999 views",
            "Channel",
            Some(60.0),
            Some(999),
        ),
        video_entry(
            near_million,
            "Near million",
            "Channel",
            Some(60.0),
            Some(999_950),
        ),
        video_entry(
            near_billion,
            "Near billion",
            "Channel",
            Some(60.0),
            Some(999_950_000),
        ),
    ]));
    let mut server = WebServer::start(&fake, UNREACHABLE_LLM);

    let (status, body) = get_text(&server, "/search?q=views").await;

    assert_eq!(status, StatusCode::OK, "{body}");
    let card = card_for(&body, one);
    assert!(
        card.contains("<p class=\"video-views\">1 view</p>"),
        "{card}"
    );
    assert!(!card.contains("1 views"), "{card}");

    let card = card_for(&body, nine_ninety_nine);
    assert!(
        card.contains("<p class=\"video-views\">999 views</p>"),
        "{card}"
    );

    let card = card_for(&body, near_million);
    assert!(
        card.contains("<p class=\"video-views\">1M views</p>"),
        "{card}"
    );
    assert!(!card.contains("1000K views"), "{card}");

    let card = card_for(&body, near_billion);
    assert!(
        card.contains("<p class=\"video-views\">1B views</p>"),
        "{card}"
    );
    assert!(!card.contains("1000M views"), "{card}");
    server.stop_and_assert_free();
}

#[tokio::test]
async fn search_cards_format_durations_and_view_counts() {
    let under_hour = "aaaaaaaaaaa";
    let over_hour = "bbbbbbbbbbb";
    let hidden = "ccccccccccc";
    let fake = fake_with_search(search_payload(vec![
        video_entry(
            under_hour,
            "Under an hour",
            "Channel",
            Some(959.0),
            Some(999),
        ),
        video_entry(
            over_hour,
            "Over an hour",
            "Channel",
            Some(3723.0),
            Some(3_100_000),
        ),
        video_entry(hidden, "No labels", "Channel", None, None),
    ]));
    let mut server = WebServer::start(&fake, UNREACHABLE_LLM);

    let (status, body) = get_text(&server, "/search?q=formatting").await;

    assert_eq!(status, StatusCode::OK, "{body}");
    let under = card_for(&body, under_hour);
    assert!(
        under.contains("<span class=\"duration-badge\">15:59</span>"),
        "{under}"
    );
    assert!(
        under.contains("<p class=\"video-views\">999 views</p>"),
        "{under}"
    );

    let over = card_for(&body, over_hour);
    assert!(
        over.contains("<span class=\"duration-badge\">1:02:03</span>"),
        "{over}"
    );
    assert!(
        over.contains("<p class=\"video-views\">3.1M views</p>"),
        "{over}"
    );

    let absent = card_for(&body, hidden);
    assert!(!absent.contains("duration-badge"), "{absent}");
    assert!(!absent.contains("video-views"), "{absent}");
    assert!(!absent.contains("views"), "{absent}");
    server.stop_and_assert_free();
}

#[tokio::test]
async fn search_drops_entries_with_invalid_video_ids_or_blank_titles() {
    let valid_one = "KEEP0000001";
    let valid_two = "valid_id-01";
    let missing_title = json!({
        "id": "MISSINGTTL1",
        "channel": "Channel"
    });
    let fake = fake_with_search(search_payload(vec![
        video_entry(valid_one, "Kept one", "Channel", Some(60.0), Some(1)),
        video_entry("short", "Invalid id", "Channel", Some(60.0), Some(1)),
        video_entry("bad*id12345", "Bad chars", "Channel", Some(60.0), Some(1)),
        video_entry("BLANKTITLE1", "   ", "Channel", Some(60.0), Some(1)),
        video_entry("NOTITLE0001", "", "Channel", Some(60.0), Some(1)),
        missing_title,
        json!("not an object"),
        video_entry(valid_two, "Kept two", "Channel", Some(60.0), Some(1)),
    ]));
    let mut server = WebServer::start(&fake, UNREACHABLE_LLM);

    let (status, body) = get_text(&server, "/search?q=dropping").await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body.matches("class=\"video-card\"").count(), 2, "{body}");
    assert!(
        body.contains(&format!("href=\"/prepare/{valid_one}\"")),
        "{body}"
    );
    assert!(
        body.contains(&format!("href=\"/prepare/{valid_two}\"")),
        "{body}"
    );
    assert!(body.contains("Kept one"), "{body}");
    assert!(body.contains("Kept two"), "{body}");
    for dropped in [
        "short",
        "bad*id12345",
        "BLANKTITLE1",
        "NOTITLE0001",
        "MISSINGTTL1",
    ] {
        assert!(
            !body.contains(&format!("href=\"/prepare/{dropped}\"")),
            "{dropped} should have been dropped: {body}"
        );
    }
    server.stop_and_assert_free();
}

#[tokio::test]
async fn search_caps_results_at_twelve() {
    let entries: Vec<Value> = (0..15)
        .map(|index| {
            let id = format!("cap{index:08}");
            video_entry(
                &id,
                &format!("Video {index}"),
                "Channel",
                Some(60.0),
                Some(1),
            )
        })
        .collect();
    let fake = fake_with_search(search_payload(entries));
    let mut server = WebServer::start(&fake, UNREACHABLE_LLM);

    let (status, body) = get_text(&server, "/search?q=limit").await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body.matches("class=\"video-card\"").count(), 12, "{body}");
    for index in 0..12 {
        let id = format!("cap{index:08}");
        assert!(
            body.contains(&format!("href=\"/prepare/{id}\"")),
            "result {index} should be shown: {body}"
        );
    }
    for index in 12..15 {
        let id = format!("cap{index:08}");
        assert!(
            !body.contains(&format!("href=\"/prepare/{id}\"")),
            "result {index} should be beyond the cap: {body}"
        );
    }
    server.stop_and_assert_free();
}

// ---- Search redirects and query validation ----

#[tokio::test]
async fn search_redirects_pasted_video_url_and_bare_video_id_to_the_prepare_page() {
    let fake = fake_with_search(search_payload(Vec::new()));
    let mut server = WebServer::start(&fake, UNREACHABLE_LLM);
    let expected = format!("/prepare/{VIDEO_ID}");

    let video_url = format!("https://www.youtube.com/watch?v={VIDEO_ID}");
    let response = get_response_with_query(&server, "/search", "q", &video_url).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response).as_deref(), Some(expected.as_str()));

    let response = get_response(&server, &format!("/search?q={VIDEO_ID}")).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response).as_deref(), Some(expected.as_str()));

    assert!(
        server.yt_dlp_invocations().is_empty(),
        "redirecting a video URL or ID must not search: {:?}",
        server.yt_dlp_invocations()
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn search_runs_plain_text_query_through_yt_dlp() {
    let fake = fake_with_search(search_payload(vec![video_entry(
        VIDEO_ID,
        "Plain search hit",
        "Channel",
        Some(60.0),
        Some(10),
    )]));
    let mut server = WebServer::start(&fake, UNREACHABLE_LLM);

    let response = get_response(&server, "/search?q=stdlib+async").await;

    assert_eq!(response.status(), StatusCode::OK);
    assert!(response.headers().get("location").is_none());
    let body = response.text().await.expect("body");
    assert!(
        body.contains(&format!("href=\"/prepare/{VIDEO_ID}\"")),
        "{body}"
    );
    let invocations = server.yt_dlp_invocations();
    assert_eq!(invocations.len(), 1, "{invocations:?}");
    assert!(
        invocations[0].contains("ytsearch12:stdlib async"),
        "{invocations:?}"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn search_rejects_invalid_queries_with_400_without_calling_yt_dlp() {
    let fake = fake_with_search(search_payload(Vec::new()));
    let mut server = WebServer::start(&fake, UNREACHABLE_LLM);
    let overlong = format!("/search?q={}", "a".repeat(MAX_QUERY_LENGTH + 1));
    let cases = [
        ("missing query", "/search".to_owned(), "Enter a search term"),
        (
            "blank query",
            "/search?q=+++".to_owned(),
            "Enter a search term",
        ),
        ("overlong query", overlong, "at most 200 characters"),
        (
            "control characters",
            "/search?q=hello%0Aworld".to_owned(),
            "control characters",
        ),
    ];

    for (label, path, expected) in cases {
        let (status, body) = get_text(&server, &path).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{label}: {body}");
        assert!(body.contains("class=\"error\""), "{label}: {body}");
        assert!(body.contains(expected), "{label}: {body}");
    }
    assert!(
        server.yt_dlp_invocations().is_empty(),
        "invalid queries must not call yt-dlp: {:?}",
        server.yt_dlp_invocations()
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn search_rejects_malformed_percent_encoding_with_400() {
    let fake = fake_with_search(search_payload(Vec::new()));
    let mut server = WebServer::start(&fake, UNREACHABLE_LLM);
    let port = server.port;

    for path in ["/search?q=%ZZ", "/search?q=%FF"] {
        let response = raw_request(
            port,
            &format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"),
        );
        assert_eq!(response.status, 400, "{path}: {}", response.body);
        assert!(
            response.body.contains("class=\"error\""),
            "{path}: {}",
            response.body
        );
    }
    assert!(server.yt_dlp_invocations().is_empty());
    server.stop_and_assert_free();
}

// ---- Search failures and escaping ----

#[tokio::test]
async fn search_renders_a_safe_error_when_yt_dlp_fails() {
    let marker = "RAW_YTDLP_MARKER /private/home/secret";
    let fake = FakeYtDlp {
        fail_first: 100,
        stderr: Some(marker.to_owned()),
        search_json: Some(search_payload(Vec::new())),
        ..FakeYtDlp::new(VIDEO_ID)
    };
    let mut server = WebServer::start(&fake, UNREACHABLE_LLM);
    let home = server.home().to_string_lossy().to_string();

    let (status, body) = get_text(&server, "/search?q=my+query").await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("class=\"error\""), "{body}");
    assert!(body.contains("yt-dlp failed"), "{body}");
    assert!(body.contains("value=\"my query\""), "{body}");
    assert!(body.contains("name=\"q\""), "{body}");
    assert!(!body.contains(marker), "raw stderr leaked: {body}");
    assert!(!body.contains("/private/home/secret"), "{body}");
    assert!(!body.contains("simulated yt-dlp failure"), "{body}");
    assert!(!body.contains(&home), "local path leaked: {body}");
    server.stop_and_assert_free();
}

#[tokio::test]
async fn search_renders_a_safe_error_for_malformed_json() {
    let fake = fake_with_search("{ this is not JSON".to_owned());
    let mut server = WebServer::start(&fake, UNREACHABLE_LLM);

    let (status, body) = get_text(&server, "/search?q=kept+query").await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("class=\"error\""), "{body}");
    assert!(
        body.contains("YouTube returned results that could not be read"),
        "{body}"
    );
    assert!(body.contains("value=\"kept query\""), "{body}");
    assert!(
        !body.contains("expected value"),
        "parser detail leaked: {body}"
    );
    assert!(!body.contains("line 1"), "parser detail leaked: {body}");
    assert!(
        !body.contains(&server.home().to_string_lossy().to_string()),
        "local path leaked: {body}"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn search_renders_a_safe_error_for_wrong_json_shape() {
    let fake = fake_with_search(r#"{"entries":"not-an-array"}"#.to_owned());
    let mut server = WebServer::start(&fake, UNREACHABLE_LLM);

    let (status, body) = get_text(&server, "/search?q=shape+query").await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("class=\"error\""), "{body}");
    assert!(
        body.contains("YouTube returned results that could not be read"),
        "{body}"
    );
    assert!(body.contains("value=\"shape query\""), "{body}");
    server.stop_and_assert_free();
}

#[tokio::test]
async fn search_escapes_html_in_returned_titles_channels_and_query() {
    let fake = fake_with_search(search_payload(vec![video_entry(
        VIDEO_ID,
        "<script>alert('title')</script>",
        "<img src=x onerror=alert(2)>",
        Some(60.0),
        Some(1),
    )]));
    let mut server = WebServer::start(&fake, UNREACHABLE_LLM);

    let (status, body) =
        get_text_with_query(&server, "/search", "q", "<script>alert(3)</script>").await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains("&#60;script&#62;alert") || body.contains("&lt;script&gt;alert"),
        "title/query script payload must be escaped: {body}"
    );
    assert!(
        body.contains("&#60;img src=x onerror=alert(2)&#62;")
            || body.contains("&lt;img src=x onerror=alert(2)&gt;"),
        "channel img payload must be escaped: {body}"
    );
    assert!(
        !body.contains("<script>alert"),
        "raw malicious script leaked: {body}"
    );
    assert!(
        !body.contains("<img src=x"),
        "raw malicious img leaked: {body}"
    );
    assert!(
        body.contains("alert(2)"),
        "escaped text should remain: {body}"
    );
    server.stop_and_assert_free();
}

// ---- Channel add and store ----

#[tokio::test]
async fn add_channel_accepts_full_url_schemeless_url_and_bare_id() {
    let fake = fake_with_channel(channel_payload(
        "Followed Channel",
        vec![video_entry(
            VIDEO_ID,
            "Video",
            "Followed Channel",
            Some(60.0),
            Some(5),
        )],
    ));
    let mut server = WebServer::start(&fake, UNREACHABLE_LLM);
    let inputs = [
        format!("https://www.youtube.com/channel/{CHANNEL_ID}"),
        format!("www.youtube.com/channel/{OTHER_CHANNEL_ID}"),
        THIRD_CHANNEL_ID.to_owned(),
    ];

    for input in &inputs {
        let response = post_form(&server, "/channels", vec![("channel", input.clone())]).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER, "{input}");
        assert_eq!(location(&response).as_deref(), Some("/"), "{input}");
    }

    let stored = channels_in_store(&server);
    assert_eq!(stored.len(), 3, "{stored:?}");
    for (entry, expected_id) in stored
        .iter()
        .zip([CHANNEL_ID, OTHER_CHANNEL_ID, THIRD_CHANNEL_ID])
    {
        assert_eq!(entry["id"].as_str(), Some(expected_id));
        assert_eq!(entry["title"].as_str(), Some("Followed Channel"));
    }
    let invocations = server.yt_dlp_invocations();
    assert_eq!(invocations.len(), 3, "{invocations:?}");
    for expected_id in [CHANNEL_ID, OTHER_CHANNEL_ID, THIRD_CHANNEL_ID] {
        let url = format!("https://www.youtube.com/channel/{expected_id}/videos");
        assert!(
            invocations.iter().any(|line| line.contains(&url)),
            "expected a feed fetch for {url}: {invocations:?}"
        );
    }
    server.stop_and_assert_free();
}

#[tokio::test]
async fn add_channel_fetches_once_stores_and_is_idempotent() {
    let fake = fake_with_channel(channel_payload(
        "Stored Channel",
        vec![video_entry(
            VIDEO_ID,
            "Video",
            "Stored Channel",
            Some(60.0),
            Some(5),
        )],
    ));
    let mut server = WebServer::start(&fake, UNREACHABLE_LLM);
    let url = format!("https://www.youtube.com/channel/{CHANNEL_ID}");

    let response = post_form(&server, "/channels", vec![("channel", url.clone())]).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response).as_deref(), Some("/"));

    let stored = channels_in_store(&server);
    assert_eq!(stored.len(), 1, "{stored:?}");
    assert_eq!(stored[0]["id"].as_str(), Some(CHANNEL_ID));
    assert_eq!(stored[0]["title"].as_str(), Some("Stored Channel"));
    let invocations = server.yt_dlp_invocations();
    assert_eq!(invocations.len(), 1, "{invocations:?}");
    assert!(
        invocations[0].contains(&format!(
            "https://www.youtube.com/channel/{CHANNEL_ID}/videos"
        )),
        "{invocations:?}"
    );

    let response = post_form(
        &server,
        "/channels",
        vec![("channel", CHANNEL_ID.to_owned())],
    )
    .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response).as_deref(), Some("/"));
    assert_eq!(channels_in_store(&server).len(), 1);
    assert_eq!(
        server.yt_dlp_invocations().len(),
        1,
        "a duplicate add must not fetch the feed again"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn add_channel_rejects_handle_wrong_host_invalid_id_and_overlong_input() {
    let fake = fake_with_channel(channel_payload("Unused", Vec::new()));
    let mut server = WebServer::start(&fake, UNREACHABLE_LLM);
    let cases = [
        (
            "handle URL",
            "https://www.youtube.com/@examplechannel".to_owned(),
        ),
        (
            "wrong host",
            format!("https://evil.example/channel/{CHANNEL_ID}"),
        ),
        (
            "invalid channel id",
            "https://www.youtube.com/channel/UCshort".to_owned(),
        ),
        ("overlong input", "a".repeat(MAX_CHANNEL_INPUT_LENGTH + 1)),
    ];

    for (label, input) in cases {
        let response = post_form(&server, "/channels", vec![("channel", input)]).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{label}");
        assert!(
            response.headers().get("location").is_none(),
            "{label}: invalid input must not redirect"
        );
        let body = response.text().await.expect("body");
        assert!(body.contains("class=\"error\""), "{label}: {body}");
        assert!(body.contains("not a YouTube channel"), "{label}: {body}");
    }
    assert!(
        server.yt_dlp_invocations().is_empty(),
        "invalid channel input must not call yt-dlp: {:?}",
        server.yt_dlp_invocations()
    );
    assert!(
        !channels_path(&server).exists(),
        "invalid input must not create the channel store"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn home_lists_an_added_channel_with_title_link_and_remove_form() {
    let fake = fake_with_channel(channel_payload("My Channel", Vec::new()));
    let mut server = WebServer::start(&fake, UNREACHABLE_LLM);
    let input = format!("https://www.youtube.com/channel/{CHANNEL_ID}");

    let response = post_form(&server, "/channels", vec![("channel", input)]).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let fetches_after_add = server.yt_dlp_invocations().len();
    assert_eq!(fetches_after_add, 1);

    let (status, body) = get_text(&server, "/").await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains(&format!("href=\"/channel/{CHANNEL_ID}\"")),
        "{body}"
    );
    assert!(body.contains("My Channel"), "{body}");
    assert!(
        body.contains(&format!("action=\"/channels/{CHANNEL_ID}/delete\"")),
        "{body}"
    );
    assert!(body.contains("Remove"), "{body}");
    assert!(!body.contains("No followed channels yet"), "{body}");
    assert_eq!(
        server.yt_dlp_invocations().len(),
        fetches_after_add,
        "GET / must not fetch channel feeds"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn removing_a_channel_deletes_it_from_the_store_and_home_shows_the_empty_state() {
    let fake = fake_with_channel(channel_payload("Remove Me", Vec::new()));
    let mut server = WebServer::start(&fake, UNREACHABLE_LLM);
    let input = format!("https://www.youtube.com/channel/{CHANNEL_ID}");
    let response = post_form(&server, "/channels", vec![("channel", input)]).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);

    let delete_path = format!("/channels/{CHANNEL_ID}/delete");
    let response = post_form(&server, &delete_path, Vec::new()).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response).as_deref(), Some("/"));
    assert!(
        channels_path(&server).exists(),
        "remove writes an empty channels list"
    );
    assert!(channels_in_store(&server).is_empty());

    let (status, body) = get_text(&server, "/").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("No followed channels yet"), "{body}");
    assert!(
        !body.contains(&format!("href=\"/channel/{CHANNEL_ID}\"")),
        "{body}"
    );
    assert!(
        !body.contains(&format!("action=\"/channels/{CHANNEL_ID}/delete\"")),
        "{body}"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn removing_an_absent_valid_channel_id_is_a_no_op() {
    let fake = FakeYtDlp::new(VIDEO_ID);
    let mut server = WebServer::start(&fake, UNREACHABLE_LLM);
    let path = channels_path(&server);
    let delete_path = format!("/channels/{CHANNEL_ID}/delete");

    let response = post_form(&server, &delete_path, Vec::new()).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response).as_deref(), Some("/"));
    assert!(
        !path.exists(),
        "removing a channel with no store must not create one"
    );

    let existing = format!("[{{\"id\":\"{OTHER_CHANNEL_ID}\",\"title\":\"Other\"}}]\n");
    write_file(&path, &existing);
    let response = post_form(&server, &delete_path, Vec::new()).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response).as_deref(), Some("/"));
    assert_eq!(
        std::fs::read_to_string(&path).expect("read channels file"),
        existing,
        "removing an absent id must leave the store bytes unchanged"
    );
    assert!(server.yt_dlp_invocations().is_empty());
    server.stop_and_assert_free();
}

#[tokio::test]
async fn deleting_an_invalid_channel_id_returns_400_and_leaves_the_store_unchanged() {
    let fake = FakeYtDlp::new(VIDEO_ID);
    let mut server = WebServer::start(&fake, UNREACHABLE_LLM);
    let path = channels_path(&server);
    let initial = format!("[{{\"id\":\"{CHANNEL_ID}\",\"title\":\"Keep Me\"}}]\n");
    write_file(&path, &initial);

    for invalid in ["not-an-id", "UCshort", "uc1234567890123456789012"] {
        let delete_path = format!("/channels/{invalid}/delete");
        let response = post_form(&server, &delete_path, Vec::new()).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{invalid}");
        assert!(
            response.headers().get("location").is_none(),
            "{invalid}: an invalid delete must not redirect"
        );
        let body = response.text().await.expect("body");
        assert!(body.contains("class=\"error\""), "{invalid}: {body}");
        assert!(body.contains("not a YouTube channel"), "{invalid}: {body}");
        assert_eq!(
            std::fs::read_to_string(&path).expect("read channels file"),
            initial,
            "{invalid}: an invalid delete must not change the store"
        );
    }
    assert_eq!(channels_in_store(&server).len(), 1);
    assert!(server.yt_dlp_invocations().is_empty());
    server.stop_and_assert_free();
}

#[tokio::test]
async fn home_reports_a_channels_store_read_failure_safely_and_keeps_the_forms() {
    let fake = FakeYtDlp::new(VIDEO_ID);
    let mut server = WebServer::start(&fake, UNREACHABLE_LLM);
    let path = channels_path(&server);
    std::fs::create_dir_all(&path).expect("create directory at the store path");
    let sentinel = path.join("sentinel");
    write_file(&sentinel, "keep");
    let home = server.home().to_string_lossy().to_string();

    let (status, body) = get_text(&server, "/").await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("class=\"error\""), "{body}");
    assert!(
        body.contains("could not read or write the followed channels file"),
        "{body}"
    );
    assert!(!body.contains(&home), "local path leaked: {body}");
    assert!(body.contains("action=\"/search\""), "{body}");
    assert!(body.contains("name=\"q\""), "{body}");
    assert!(body.contains("action=\"/channels\""), "{body}");
    assert!(body.contains("name=\"channel\""), "{body}");
    assert!(body.contains("Add channel"), "{body}");
    assert!(body.contains("name=\"url\""), "{body}");
    assert!(body.contains("Read it"), "{body}");
    assert!(path.is_dir(), "the store path directory must remain");
    assert_eq!(
        std::fs::read_to_string(&sentinel).expect("read sentinel"),
        "keep",
        "a failed store read must not delete or rewrite the store path"
    );
    assert!(server.yt_dlp_invocations().is_empty());
    server.stop_and_assert_free();
}

#[tokio::test]
async fn corrupt_channels_file_is_reported_safely_and_not_cleared() {
    let fake = FakeYtDlp::new(VIDEO_ID);
    let mut server = WebServer::start(&fake, UNREACHABLE_LLM);
    let path = channels_path(&server);
    let corrupt = "{ this is not valid JSON";
    write_file(&path, corrupt);
    let home = server.home().to_string_lossy().to_string();

    let (status, body) = get_text(&server, "/").await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("class=\"error\""), "{body}");
    assert!(
        body.contains("followed channels file is not valid"),
        "{body}"
    );
    assert!(!body.contains(&home), "local path leaked: {body}");
    assert!(body.contains("action=\"/search\""), "{body}");
    assert!(body.contains("action=\"/channels\""), "{body}");
    assert!(body.contains("name=\"channel\""), "{body}");
    assert!(body.contains("name=\"url\""), "{body}");
    assert!(body.contains("Read it"), "{body}");
    assert_eq!(
        std::fs::read_to_string(&path).expect("read channels file"),
        corrupt,
        "a corrupt store must not be cleared or rewritten"
    );
    assert!(server.yt_dlp_invocations().is_empty());
    server.stop_and_assert_free();
}

#[tokio::test]
async fn invalid_channel_id_in_the_store_is_reported_safely_and_not_cleared() {
    let fake = FakeYtDlp::new(VIDEO_ID);
    let mut server = WebServer::start(&fake, UNREACHABLE_LLM);
    let path = channels_path(&server);
    let stored = "[{\"id\":\"not-a-channel\",\"title\":\"Bad\"}]\n";
    write_file(&path, stored);
    let home = server.home().to_string_lossy().to_string();

    let (status, body) = get_text(&server, "/").await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("class=\"error\""), "{body}");
    assert!(
        body.contains("followed channels file is not valid"),
        "{body}"
    );
    assert!(!body.contains(&home), "local path leaked: {body}");
    assert!(body.contains("action=\"/search\""), "{body}");
    assert!(body.contains("action=\"/channels\""), "{body}");
    assert!(body.contains("name=\"channel\""), "{body}");
    assert!(body.contains("name=\"url\""), "{body}");
    assert!(body.contains("Read it"), "{body}");
    assert_eq!(
        std::fs::read_to_string(&path).expect("read channels file"),
        stored,
        "an invalid-id store must not be cleared or rewritten"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn add_channel_upstream_failure_renders_home_error_and_leaves_store_unchanged() {
    let marker = "RAW_ADD_STDERR_MARKER /private/tmp/secret";
    let fake = FakeYtDlp {
        fail_first: 100,
        stderr: Some(marker.to_owned()),
        channel_json: Some(channel_payload("Unused", Vec::new())),
        ..FakeYtDlp::new(VIDEO_ID)
    };
    let mut server = WebServer::start(&fake, UNREACHABLE_LLM);
    let path = channels_path(&server);
    let existing = format!("[{{\"id\":\"{OTHER_CHANNEL_ID}\",\"title\":\"Existing\"}}]\n");
    write_file(&path, &existing);
    let home = server.home().to_string_lossy().to_string();
    let input = format!("https://www.youtube.com/channel/{CHANNEL_ID}");

    let response = post_form(&server, "/channels", vec![("channel", input)]).await;

    assert_eq!(response.status(), StatusCode::OK);
    let body = response.text().await.expect("body");
    assert!(body.contains("class=\"error\""), "{body}");
    assert!(body.contains("yt-dlp failed"), "{body}");
    assert!(
        body.contains("Existing"),
        "existing channels still render: {body}"
    );
    assert!(body.contains("name=\"channel\""), "{body}");
    assert!(body.contains("name=\"url\""), "{body}");
    assert!(!body.contains(marker), "raw stderr leaked: {body}");
    assert!(!body.contains("/private/tmp/secret"), "{body}");
    assert!(!body.contains("simulated yt-dlp failure"), "{body}");
    assert!(!body.contains(&home), "local path leaked: {body}");
    assert_eq!(
        std::fs::read_to_string(&path).expect("read channels file"),
        existing,
        "a failed add must leave the store unchanged"
    );
    server.stop_and_assert_free();
}

// ---- Channel page ----

#[tokio::test]
async fn channel_page_renders_channel_title_and_video_cards() {
    let fake = fake_with_channel(channel_payload(
        "Channel Feed Title",
        vec![video_entry(
            VIDEO_ID,
            "Channel video",
            "Channel Feed Title",
            Some(125.0),
            Some(2400),
        )],
    ));
    let mut server = WebServer::start(&fake, UNREACHABLE_LLM);

    let (status, body) = get_text(&server, &format!("/channel/{CHANNEL_ID}")).await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("<h1>Channel Feed Title</h1>"), "{body}");
    let card = card_for(&body, VIDEO_ID);
    assert!(card.contains("Channel video"), "{card}");
    assert!(card.contains("2:05"), "{card}");
    assert!(card.contains("2.4K views"), "{card}");
    assert!(!body.contains("?model="), "{body}");
    let invocations = server.yt_dlp_invocations();
    assert_eq!(invocations.len(), 1, "{invocations:?}");
    let expected_url = format!("https://www.youtube.com/channel/{CHANNEL_ID}/videos");
    assert!(invocations[0].contains(&expected_url), "{invocations:?}");
    assert!(
        invocations[0].contains("--playlist-end 12"),
        "{invocations:?}"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn channel_page_strips_videos_suffix_from_a_playlist_title() {
    let fake =
        fake_with_channel(json!({ "title": "Playlist Name - Videos", "entries": [] }).to_string());
    let mut server = WebServer::start(&fake, UNREACHABLE_LLM);

    let (status, body) = get_text(&server, &format!("/channel/{CHANNEL_ID}")).await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("<h1>Playlist Name</h1>"), "{body}");
    assert!(!body.contains("Playlist Name - Videos"), "{body}");
    server.stop_and_assert_free();
}

#[tokio::test]
async fn channel_page_renders_empty_state_when_the_feed_has_no_entries() {
    let fake = fake_with_channel(channel_payload("Empty Channel", Vec::new()));
    let mut server = WebServer::start(&fake, UNREACHABLE_LLM);

    let (status, body) = get_text(&server, &format!("/channel/{CHANNEL_ID}")).await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("Empty Channel"), "{body}");
    assert!(body.contains("No videos found"), "{body}");
    assert!(!body.contains("class=\"video-card\""), "{body}");
    server.stop_and_assert_free();
}

#[tokio::test]
async fn channel_page_rejects_an_invalid_channel_id_with_400() {
    let fake = fake_with_channel(channel_payload("Unused", Vec::new()));
    let mut server = WebServer::start(&fake, UNREACHABLE_LLM);

    let (status, body) = get_text(&server, "/channel/not-an-id").await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.contains("not a YouTube channel"), "{body}");
    assert!(
        server.yt_dlp_invocations().is_empty(),
        "an invalid channel id must not call yt-dlp"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn channel_page_renders_a_safe_error_when_yt_dlp_fails() {
    let marker = "RAW_CHANNEL_STDERR_MARKER /private/tmp/channel-secret";
    let fake = FakeYtDlp {
        fail_first: 100,
        stderr: Some(marker.to_owned()),
        channel_json: Some(channel_payload("Unused", Vec::new())),
        ..FakeYtDlp::new(VIDEO_ID)
    };
    let mut server = WebServer::start(&fake, UNREACHABLE_LLM);
    let home = server.home().to_string_lossy().to_string();

    let (status, body) = get_text(&server, &format!("/channel/{CHANNEL_ID}")).await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("class=\"error\""), "{body}");
    assert!(body.contains("yt-dlp failed"), "{body}");
    assert!(body.contains(CHANNEL_ID), "{body}");
    assert!(!body.contains(marker), "raw stderr leaked: {body}");
    assert!(!body.contains("/private/tmp/channel-secret"), "{body}");
    assert!(!body.contains("simulated yt-dlp failure"), "{body}");
    assert!(!body.contains(&home), "local path leaked: {body}");
    server.stop_and_assert_free();
}

#[tokio::test]
async fn channel_page_renders_a_safe_error_for_malformed_json() {
    let fake = fake_with_channel("{ not valid JSON".to_owned());
    let mut server = WebServer::start(&fake, UNREACHABLE_LLM);

    let (status, body) = get_text(&server, &format!("/channel/{CHANNEL_ID}")).await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("class=\"error\""), "{body}");
    assert!(
        body.contains("YouTube returned results that could not be read"),
        "{body}"
    );
    assert!(body.contains(CHANNEL_ID), "{body}");
    assert!(
        !body.contains("expected value"),
        "parser detail leaked: {body}"
    );
    assert!(
        !body.contains(&server.home().to_string_lossy().to_string()),
        "local path leaked: {body}"
    );
    server.stop_and_assert_free();
}

// ---- Cross-origin guards ----

#[tokio::test]
async fn search_rejects_cross_origin_requests_but_accepts_headerless_requests() {
    let fake = fake_with_search(search_payload(vec![video_entry(
        VIDEO_ID,
        "Cross origin hit",
        "Channel",
        Some(60.0),
        Some(10),
    )]));
    let mut server = WebServer::start(&fake, UNREACHABLE_LLM);
    let url = server.url("/search?q=test");
    let client = client();
    let cases = [
        ("foreign origin", "Origin", "https://evil.example"),
        ("cross-site fetch metadata", "Sec-Fetch-Site", "cross-site"),
    ];

    for (label, header, value) in cases {
        let response = send_with_retry(|| client.get(&url).header(header, value).send())
            .await
            .expect("GET search");
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{label}");
    }
    assert!(
        server.yt_dlp_invocations().is_empty(),
        "a rejected search must not call yt-dlp: {:?}",
        server.yt_dlp_invocations()
    );

    let (status, body) = get_text(&server, "/search?q=test").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains(&format!("href=\"/prepare/{VIDEO_ID}\"")),
        "{body}"
    );
    assert_eq!(server.yt_dlp_invocations().len(), 1);
    server.stop_and_assert_free();
}

#[tokio::test]
async fn channel_page_rejects_cross_origin_requests_but_accepts_headerless_requests() {
    let fake = fake_with_channel(channel_payload(
        "Cross Origin Channel",
        vec![video_entry(
            VIDEO_ID,
            "Video",
            "Cross Origin Channel",
            Some(60.0),
            Some(1),
        )],
    ));
    let mut server = WebServer::start(&fake, UNREACHABLE_LLM);
    let url = server.url(&format!("/channel/{CHANNEL_ID}"));
    let client = client();
    let cases = [
        ("foreign origin", "Origin", "https://evil.example"),
        ("cross-site fetch metadata", "Sec-Fetch-Site", "cross-site"),
    ];

    for (label, header, value) in cases {
        let response = send_with_retry(|| client.get(&url).header(header, value).send())
            .await
            .expect("GET channel");
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{label}");
    }
    assert!(
        server.yt_dlp_invocations().is_empty(),
        "a rejected channel request must not call yt-dlp: {:?}",
        server.yt_dlp_invocations()
    );

    let (status, body) = get_text(&server, &format!("/channel/{CHANNEL_ID}")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("Cross Origin Channel"), "{body}");
    assert_eq!(server.yt_dlp_invocations().len(), 1);
    server.stop_and_assert_free();
}

#[tokio::test]
async fn add_channel_rejects_cross_origin_requests_but_accepts_headerless_requests() {
    let fake = fake_with_channel(channel_payload("Accepted Channel", Vec::new()));
    let mut server = WebServer::start(&fake, UNREACHABLE_LLM);
    let input = || {
        vec![(
            "channel",
            format!("https://www.youtube.com/channel/{CHANNEL_ID}"),
        )]
    };
    let cases = [
        ("foreign origin", vec![("Origin", "https://evil.example")]),
        (
            "cross-site fetch metadata",
            vec![("Sec-Fetch-Site", "cross-site")],
        ),
    ];

    for (label, headers) in cases {
        let response = post_form_headers(&server, "/channels", input(), headers).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{label}");
    }
    assert!(
        server.yt_dlp_invocations().is_empty(),
        "a rejected add must not call yt-dlp: {:?}",
        server.yt_dlp_invocations()
    );
    assert!(!channels_path(&server).exists());

    let response = post_form(&server, "/channels", input()).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response).as_deref(), Some("/"));
    assert_eq!(channels_in_store(&server).len(), 1);
    assert_eq!(server.yt_dlp_invocations().len(), 1);
    server.stop_and_assert_free();
}

#[tokio::test]
async fn delete_channel_rejects_cross_origin_requests_but_accepts_headerless_requests() {
    let fake = FakeYtDlp::new(VIDEO_ID);
    let mut server = WebServer::start(&fake, UNREACHABLE_LLM);
    let path = channels_path(&server);
    let initial = format!("[{{\"id\":\"{CHANNEL_ID}\",\"title\":\"Keep Me\"}}]\n");
    write_file(&path, &initial);
    let delete_path = format!("/channels/{CHANNEL_ID}/delete");
    let cases = [
        ("foreign origin", vec![("Origin", "https://evil.example")]),
        (
            "cross-site fetch metadata",
            vec![("Sec-Fetch-Site", "cross-site")],
        ),
    ];

    for (label, headers) in cases {
        let response = post_form_headers(&server, &delete_path, Vec::new(), headers).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{label}");
        assert_eq!(
            std::fs::read_to_string(&path).expect("read channels file"),
            initial,
            "{label}: a refused delete must not change the store"
        );
    }

    let response = post_form(&server, &delete_path, Vec::new()).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response).as_deref(), Some("/"));
    assert!(channels_in_store(&server).is_empty());
    server.stop_and_assert_free();
}

// ---- Public validation helpers ----

#[test]
fn validate_search_query_trims_surrounding_whitespace() {
    assert_eq!(
        validate_search_query("  rust async  ").expect("valid query"),
        "rust async"
    );
}

#[test]
fn validate_search_query_enforces_max_length_in_characters() {
    let at_max = "a".repeat(MAX_QUERY_LENGTH);
    assert_eq!(
        validate_search_query(&at_max).expect("at the limit"),
        at_max
    );

    let over = "a".repeat(MAX_QUERY_LENGTH + 1);
    assert!(matches!(
        validate_search_query(&over),
        Err(Error::SearchQueryTooLong { max_length }) if max_length == MAX_QUERY_LENGTH
    ));

    let unicode_at_max = "é".repeat(MAX_QUERY_LENGTH);
    assert_eq!(
        validate_search_query(&unicode_at_max)
            .expect("200 multi-byte characters are 200 characters")
            .chars()
            .count(),
        MAX_QUERY_LENGTH
    );
    let unicode_over = "é".repeat(MAX_QUERY_LENGTH + 1);
    assert!(matches!(
        validate_search_query(&unicode_over),
        Err(Error::SearchQueryTooLong { .. })
    ));
}

#[test]
fn validate_search_query_rejects_empty_and_control_characters() {
    for empty in ["", "   ", " \t\n "] {
        assert!(
            matches!(validate_search_query(empty), Err(Error::EmptySearchQuery)),
            "{empty:?} should be rejected as empty"
        );
    }
    for control in [
        "hello\nworld",
        "hello\tworld",
        "bad\u{0000}query",
        "del\u{007f}",
    ] {
        assert!(
            matches!(
                validate_search_query(control),
                Err(Error::SearchQueryControlCharacters)
            ),
            "{control:?} should be rejected as a control character"
        );
    }
}

#[test]
fn parse_channel_id_accepts_bare_ids_and_youtube_channel_urls() {
    assert_eq!(parse_channel_id(CHANNEL_ID).expect("bare id"), CHANNEL_ID);
    assert_eq!(
        parse_channel_id(&format!("  {CHANNEL_ID}  ")).expect("trimmed bare id"),
        CHANNEL_ID
    );

    let accepted = [
        format!("https://www.youtube.com/channel/{CHANNEL_ID}"),
        format!("http://youtube.com/channel/{CHANNEL_ID}"),
        format!("https://m.youtube.com/channel/{CHANNEL_ID}"),
        format!("www.youtube.com/channel/{CHANNEL_ID}"),
        format!("youtube.com/channel/{CHANNEL_ID}"),
        format!("https://WWW.YOUTUBE.COM/channel/{CHANNEL_ID}"),
        format!("https://www.youtube.com/channel/{CHANNEL_ID}?si=abc"),
        format!("https://www.youtube.com/channel/{CHANNEL_ID}#fragments"),
        format!("https://www.youtube.com/channel/{CHANNEL_ID}?si=abc#fragments"),
        format!("https://www.youtube.com/channel/{CHANNEL_ID}/videos"),
        format!("  https://www.youtube.com/channel/{CHANNEL_ID}  "),
    ];
    for input in accepted {
        assert_eq!(
            parse_channel_id(&input).unwrap_or_else(|error| panic!("{input}: {error}")),
            CHANNEL_ID,
            "{input}"
        );
    }

    let base = format!("https://www.youtube.com/channel/{CHANNEL_ID}");
    let mut at_max = base.clone();
    at_max.push_str("?pad=");
    at_max.push_str(&"a".repeat(MAX_CHANNEL_INPUT_LENGTH - at_max.len()));
    assert_eq!(at_max.len(), MAX_CHANNEL_INPUT_LENGTH);
    assert_eq!(
        parse_channel_id(&at_max).expect("at the input limit"),
        CHANNEL_ID
    );
}

fn assert_invalid_channel_input(input: &str) {
    assert!(
        matches!(parse_channel_id(input), Err(Error::InvalidChannelInput)),
        "{input:?} should be rejected as invalid channel input"
    );
}

#[test]
fn parse_channel_id_rejects_non_channel_urls_invalid_ids_and_overlong_input() {
    let invalid = [
        "https://www.youtube.com/@examplechannel".to_owned(),
        "https://www.youtube.com/c/SomeName".to_owned(),
        "https://www.youtube.com/user/SomeName".to_owned(),
        format!("https://evil.example/channel/{CHANNEL_ID}"),
        format!("https://youtube.com.evil.example/channel/{CHANNEL_ID}"),
        format!("https://www.youtube.com/watch?v={VIDEO_ID}"),
        "https://www.youtube.com/channel/UCshort".to_owned(),
        "https://www.youtube.com/channel/".to_owned(),
        format!("uc{}", "a".repeat(22)),
        format!("UC{}", "a".repeat(21)),
        format!("UC{}", "a".repeat(23)),
        format!("UC{}!", "a".repeat(21)),
        "not a channel".to_owned(),
    ];
    for input in invalid {
        assert_invalid_channel_input(&input);
    }

    let mut over_max = format!("https://www.youtube.com/channel/{CHANNEL_ID}");
    over_max.push_str("?pad=");
    over_max.push_str(&"a".repeat(MAX_CHANNEL_INPUT_LENGTH + 1 - over_max.len()));
    assert_eq!(over_max.len(), MAX_CHANNEL_INPUT_LENGTH + 1);
    assert_invalid_channel_input(&over_max);
}

#[test]
fn is_valid_channel_id_checks_exact_length_prefix_and_characters() {
    let with_punctuation = "UCabcXYZ019_-abcdefghijk";
    assert_eq!(with_punctuation.len(), 24);
    assert!(is_valid_channel_id(CHANNEL_ID));
    assert!(is_valid_channel_id(OTHER_CHANNEL_ID));
    assert!(is_valid_channel_id(with_punctuation));

    let invalid = [
        String::new(),
        "UC".to_owned(),
        format!("UC{}", "a".repeat(21)),
        format!("UC{}", "a".repeat(23)),
        format!("uc{}", "a".repeat(22)),
        format!("AB{}", "a".repeat(22)),
        format!("UC{}!", "a".repeat(21)),
        format!("UC{} ", "a".repeat(21)),
        format!("UC{}/", "a".repeat(21)),
        format!("UC{}é", "a".repeat(20)),
    ];
    for id in invalid {
        assert!(!is_valid_channel_id(&id), "{id:?} must be invalid");
    }
}
