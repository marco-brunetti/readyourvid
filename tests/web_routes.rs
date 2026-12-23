//! Web routes: form, redirect, validation, shell, bind policy, and output escaping.
//!
//! Every test drives a real `readyourvid serve` child with isolated cwd/HOME/cache and a fake `yt-dlp`.

mod common;

use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::process::Command;
use std::time::Duration;

use common::{
    FakeYtDlp, MockServer, UNREACHABLE_LLM, WebServer, chat_completion, free_port, raw_post_form,
    raw_request, send_text_with_retry, send_with_retry,
};
use reqwest::redirect::Policy;

const VIDEO_ID: &str = "testvideo03";

/// TEST-NET-2 (RFC 5737), a documentation address the machine never owns. A wildcard bind
/// accepts any IP literal, so this proves the LAN `Host` path without a real local address.
const TEST_NET_HOST: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 7);

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(Policy::none())
        .build()
        .expect("build HTTP client")
}

/// Templates checked out on Windows may render CRLF, so normalize line endings before matching
/// multi-line JavaScript snippets written with LF.
fn normalize_newlines(body: String) -> String {
    body.replace("\r\n", "\n")
}

#[tokio::test]
async fn index_returns_the_form() {
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), UNREACHABLE_LLM);

    let client = client();
    let (status, body) = send_text_with_retry(|| client.get(server.url("/")).send())
        .await
        .expect("GET /");

    assert_eq!(status, reqwest::StatusCode::OK);
    assert!(body.contains("<form"), "{body}");
    assert!(body.contains("name=\"url\""), "{body}");
    assert!(body.contains("Read it"), "{body}");
    server.stop_and_assert_free();
}

#[tokio::test]
async fn post_valid_url_redirects_to_the_prepare_page() {
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), UNREACHABLE_LLM);
    let url = format!("https://www.youtube.com/watch?v={VIDEO_ID}");

    let response = send_with_retry(|| {
        client()
            .post(server.url("/"))
            .form(&[("url", url.as_str())])
            .send()
    })
    .await
    .expect("POST /");

    assert_eq!(response.status(), reqwest::StatusCode::SEE_OTHER);
    let location = response
        .headers()
        .get("location")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let expected = format!("/prepare/{VIDEO_ID}");
    assert_eq!(location.as_deref(), Some(expected.as_str()));
    server.stop_and_assert_free();
}

#[tokio::test]
async fn post_invalid_url_returns_400_with_an_error_and_no_location() {
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), UNREACHABLE_LLM);

    let response = send_with_retry(|| {
        client()
            .post(server.url("/"))
            .form(&[("url", "not a video")])
            .send()
    })
    .await
    .expect("POST /");

    assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);
    assert!(
        response.headers().get("location").is_none(),
        "an invalid submission must not redirect"
    );
    let body = response.text().await.expect("body");
    assert!(body.contains("class=\"error\""), "{body}");
    assert!(body.contains("could not parse"), "{body}");
    server.stop_and_assert_free();
}

#[tokio::test]
async fn invalid_video_id_on_article_returns_400() {
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), UNREACHABLE_LLM);

    let response = send_with_retry(|| client().get(server.url("/article/not-an-id")).send())
        .await
        .expect("GET article");

    assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);
    server.stop_and_assert_free();
}

#[tokio::test]
async fn invalid_video_id_on_stream_returns_400() {
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), UNREACHABLE_LLM);

    let response = send_with_retry(|| {
        client()
            .get(server.url("/api/article/not-an-id/stream"))
            .send()
    })
    .await
    .expect("GET stream");

    assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);
    server.stop_and_assert_free();
}

#[tokio::test]
async fn uncached_article_page_returns_the_streaming_shell() {
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), UNREACHABLE_LLM);

    let client = client();
    let url = server.url(&format!("/article/{VIDEO_ID}"));
    let (status, body) = send_text_with_retry(|| client.get(&url).send())
        .await
        .expect("GET article");

    assert_eq!(status, reqwest::StatusCode::OK);
    assert!(body.contains("new EventSource"), "{body}");
    assert!(body.contains("id=\"no-stream\""), "{body}");
    assert!(body.contains("cannot stream live updates"), "{body}");
    assert!(
        body.contains(&format!("data-video-id=\"{VIDEO_ID}\"")),
        "{body}"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn streaming_shell_lists_the_six_progress_steps_and_an_indeterminate_bar() {
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), UNREACHABLE_LLM);

    let client = client();
    let url = server.url(&format!("/article/{VIDEO_ID}"));
    let (_status, body) = send_text_with_retry(|| client.get(&url).send())
        .await
        .expect("GET article");

    let stages = [
        "reading_transcript",
        "proposing_structure",
        "summarising",
        "key_points",
        "writing_sections",
        "ready",
    ];
    let positions: Vec<usize> = stages
        .iter()
        .map(|stage| {
            body.find(&format!("data-stage=\"{stage}\""))
                .unwrap_or_else(|| panic!("missing step {stage}: {body}"))
        })
        .collect();
    assert!(
        positions.windows(2).all(|pair| pair[0] < pair[1]),
        "the steps must appear in pipeline order: {body}"
    );
    assert_eq!(
        body.matches("data-stage=").count(),
        6,
        "the step list must hold exactly six items: {body}"
    );

    assert!(body.contains("role=\"progressbar\""), "{body}");
    assert!(body.contains("aria-valuemin=\"0\""), "{body}");
    assert!(body.contains("aria-valuemax=\"100\""), "{body}");
    assert!(
        body.contains("class=\"bar indeterminate\""),
        "the bar must start indeterminate: {body}"
    );

    let bar_start = body
        .find("id=\"bar\"")
        .expect("the streaming shell has a bar");
    let bar_tag_end = body[bar_start..]
        .find('>')
        .map(|offset| bar_start + offset)
        .expect("the bar opening tag is closed");
    assert!(
        !body[bar_start..bar_tag_end].contains("aria-valuenow"),
        "an indeterminate bar must not claim a value: {}",
        &body[bar_start..bar_tag_end]
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn streaming_shell_updates_the_bar_from_section_events() {
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), UNREACHABLE_LLM);

    let client = client();
    let url = server.url(&format!("/article/{VIDEO_ID}"));
    let (_status, body) = send_text_with_retry(|| client.get(&url).send())
        .await
        .expect("GET article");

    // Source-level assertion: the test binary has no JS runtime, and the cached page renders no
    // streaming script, so there are no rendered attributes to observe. We prove the wiring the
    // browser would run: the section listener feeds index and total into the bar updater.
    assert!(
        body.contains("markSection(data.index, data.total)"),
        "the section listener must drive the bar: {body}"
    );
    assert!(
        body.contains("barEl.setAttribute(\"aria-valuenow\", String(index))"),
        "the bar must expose the section index as its value: {body}"
    );
    assert!(
        body.contains("barFillEl.style.width = percent + \"%\""),
        "the bar fill must track the section index: {body}"
    );
    assert!(
        body.contains("barTextEl.textContent = index + \" of \" + total"),
        "the bar text must read `n of m`: {body}"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn error_marks_the_current_step_failed_and_stops_the_bar() {
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), UNREACHABLE_LLM);

    let client = client();
    let url = server.url(&format!("/article/{VIDEO_ID}"));
    let (_status, body) = send_text_with_retry(|| client.get(&url).send())
        .await
        .expect("GET article");

    // Source-level assertion: no JS runtime in the test binary, so we prove the served script.
    assert!(
        body.contains("barEl.classList.add(\"failed\")"),
        "the bar must be marked failed: {body}"
    );
    assert!(
        body.contains("items[i].classList.add(\"failed\")"),
        "the current step must be marked failed: {body}"
    );
    assert!(
        body.contains(".bar.failed .bar-fill { animation: none;"),
        "a failed bar must stop animating: {body}"
    );

    let listener = body
        .find("addEventListener(\"error\"")
        .expect("the shell must listen for error frames");
    let call = body
        .find("failProgress();")
        .expect("the error listener must call failProgress");
    assert!(
        listener < call,
        "the error listener must stop the progress bar: {body}"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn done_fills_the_bar_and_marks_ready_done() {
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), UNREACHABLE_LLM);

    let client = client();
    let url = server.url(&format!("/article/{VIDEO_ID}"));
    let (_status, body) = send_text_with_retry(|| client.get(&url).send())
        .await
        .expect("GET article");

    // Source-level assertion: no JS runtime in the test binary, so we prove the served script.
    assert!(
        body.contains("setStage(\"ready\")"),
        "done must settle the step list on Ready: {body}"
    );
    assert!(
        body.contains("items[items.length - 1].classList.add(\"done\")"),
        "done must mark the last step finished: {body}"
    );
    assert!(
        body.contains("barFillEl.style.width = \"100%\""),
        "done must fill the bar: {body}"
    );
    assert!(
        body.contains("barEl.setAttribute(\"aria-valuenow\", String(total))"),
        "done must report the bar as complete: {body}"
    );

    let listener = body
        .find("addEventListener(\"done\"")
        .expect("the shell must listen for done frames");
    let call = body
        .find("completeProgress();")
        .expect("the done listener must call completeProgress");
    assert!(
        listener < call,
        "the done listener must fill the progress bar: {body}"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn server_binds_loopback_only() {
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), UNREACHABLE_LLM);
    let port = server.port;

    // Reachable on loopback.
    let probe_client = reqwest::Client::new();
    assert!(
        send_with_retry(|| probe_client.get(server.url("/")).send())
            .await
            .is_ok(),
        "server should answer on 127.0.0.1"
    );

    let listing = listening_sockets();
    match listing {
        Some(text) => {
            assert!(
                text.contains(&format!("127.0.0.1:{port}")),
                "expected a loopback listener in:\n{text}"
            );
            assert!(
                !text.contains(&format!("0.0.0.0:{port}")),
                "must not bind 0.0.0.0:\n{text}"
            );
            assert!(
                !text.contains(&format!("[::]:{port}")),
                "must not bind the IPv6 wildcard:\n{text}"
            );
        }
        None => {
            eprintln!("skipping wildcard-bind assertion: neither `ss` nor `netstat` is available")
        }
    }

    server.stop_and_assert_free();
}

#[tokio::test]
async fn generated_article_escapes_model_output() {
    let mock = MockServer::start(|request| {
        let body = &request.body;
        if body.contains("You split a YouTube transcript") {
            (
                200,
                chat_completion(
                    r#"{"sections":[{"title":"A","start":0},{"title":"B","start":60}]}"#,
                ),
            )
        } else if body.contains("You summarise a YouTube transcript") {
            (
                200,
                chat_completion(
                    r#"{"summary":"<script>alert(1)</script>","key_points":["<img src=x onerror=alert(1)>"]}"#,
                ),
            )
        } else {
            (
                200,
                chat_completion(
                    "Bad <script>alert(2)</script> and [link](javascript:alert(3)) plus [00:01:00](https://x?t=60)",
                ),
            )
        }
    });
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), &mock.url());

    let article_client = client();
    let stream_url = server.url(&format!("/api/article/{VIDEO_ID}/stream"));
    let (_status, _body) = send_text_with_retry(|| article_client.get(&stream_url).send())
        .await
        .expect("GET stream");

    let article_url = server.url(&format!("/article/{VIDEO_ID}"));
    let (status, body) = send_text_with_retry(|| article_client.get(&article_url).send())
        .await
        .expect("GET article");
    assert_eq!(status, reqwest::StatusCode::OK);

    assert!(
        body.contains("&#60;script&#62;") || body.contains("&lt;script&gt;"),
        "script must be escaped: {body}"
    );
    assert!(
        !body.contains("<script>alert"),
        "raw malicious script leaked: {body}"
    );
    assert!(!body.contains("<img"), "raw img leaked: {body}");
    assert!(
        body.contains("alert(1)"),
        "escaped text should remain: {body}"
    );
    assert!(
        !body.contains("href=\"javascript:"),
        "javascript URL must not become an anchor: {body}"
    );
    assert!(
        body.contains("t=60s"),
        "a real citation should be rebuilt into a safe link: {body}"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn host_header_must_name_a_loopback_host() {
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), UNREACHABLE_LLM);
    let port = server.port;

    let evil = raw_request(
        port,
        &format!("GET / HTTP/1.1\r\nHost: evil.example:{port}\r\nConnection: close\r\n\r\n"),
    );
    assert_eq!(evil.status, 400, "a foreign Host must be refused");

    for host in [format!("127.0.0.1:{port}"), format!("localhost:{port}")] {
        let response = raw_request(
            port,
            &format!("GET / HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"),
        );
        assert_eq!(response.status, 200, "Host {host} should be accepted");
    }

    // HTTP/1.0 with no Host at all cannot be trusted to name this server.
    let no_host = raw_request(port, "GET / HTTP/1.0\r\n\r\n");
    assert_eq!(
        no_host.status, 400,
        "a request without Host must be refused"
    );

    server.stop_and_assert_free();
}

#[tokio::test]
async fn cross_site_form_submission_is_refused_before_generation() {
    let mock = MockServer::start(|_| (500, "unexpected".to_owned()));
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), &mock.url());

    let response = raw_post_form(
        server.port,
        "Sec-Fetch-Site: cross-site\r\n",
        &format!("url={VIDEO_ID}"),
    );

    assert_eq!(response.status, 400);
    assert!(
        !mock
            .requests()
            .iter()
            .any(|request| request.is_chat_completion()),
        "a refused submission must not start generation"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn same_site_form_submission_is_refused() {
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), UNREACHABLE_LLM);

    let response = raw_post_form(
        server.port,
        "Sec-Fetch-Site: same-site\r\n",
        &format!("url={VIDEO_ID}"),
    );

    assert_eq!(response.status, 400);
    server.stop_and_assert_free();
}

#[tokio::test]
async fn foreign_origin_without_fetch_metadata_is_refused() {
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), UNREACHABLE_LLM);

    let response = raw_post_form(
        server.port,
        "Origin: https://evil.example\r\n",
        &format!("url={VIDEO_ID}"),
    );

    assert_eq!(response.status, 400);
    server.stop_and_assert_free();
}

#[tokio::test]
async fn sse_refuses_cross_site_fetch_metadata() {
    let mock = MockServer::start(|_| (500, "unexpected".to_owned()));
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), &mock.url());

    let response = send_with_retry(|| {
        client()
            .get(server.url(&format!("/api/article/{VIDEO_ID}/stream")))
            .header("Sec-Fetch-Site", "cross-site")
            .send()
    })
    .await
    .expect("GET stream");

    assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);
    assert!(
        !mock
            .requests()
            .iter()
            .any(|request| request.is_chat_completion()),
        "a cross-site stream must not start generation"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn sse_refuses_same_site_fetch_metadata() {
    let mock = MockServer::start(|_| (500, "unexpected".to_owned()));
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), &mock.url());

    let response = send_with_retry(|| {
        client()
            .get(server.url(&format!("/api/article/{VIDEO_ID}/stream")))
            .header("Sec-Fetch-Site", "same-site")
            .send()
    })
    .await
    .expect("GET stream");

    assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);
    assert!(
        !mock
            .requests()
            .iter()
            .any(|request| request.is_chat_completion()),
        "a same-site stream must not start generation"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn sse_refuses_a_foreign_origin_without_fetch_metadata() {
    let mock = MockServer::start(|_| (500, "unexpected".to_owned()));
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), &mock.url());

    let response = send_with_retry(|| {
        client()
            .get(server.url(&format!("/api/article/{VIDEO_ID}/stream")))
            .header("Origin", "https://evil.example")
            .send()
    })
    .await
    .expect("GET stream");

    assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);
    assert!(
        !mock
            .requests()
            .iter()
            .any(|request| request.is_chat_completion()),
        "a foreign-origin stream must not start generation"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn unknown_fetch_site_value_is_refused_fail_closed() {
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), UNREACHABLE_LLM);

    let response = raw_post_form(
        server.port,
        "Sec-Fetch-Site: bogus\r\n",
        &format!("url={VIDEO_ID}"),
    );

    assert_eq!(
        response.status, 400,
        "an unrecognized Sec-Fetch-Site must be refused"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn form_submission_without_origin_headers_redirects() {
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), UNREACHABLE_LLM);

    let response = raw_post_form(server.port, "", &format!("url={VIDEO_ID}"));

    assert_eq!(response.status, 303);
    server.stop_and_assert_free();
}

#[tokio::test]
async fn same_origin_form_submission_redirects() {
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), UNREACHABLE_LLM);
    let origin = format!("http://127.0.0.1:{}", server.port);

    let response = raw_post_form(
        server.port,
        &format!("Origin: {origin}\r\nSec-Fetch-Site: same-origin\r\n"),
        &format!("url={VIDEO_ID}"),
    );

    assert_eq!(response.status, 303);
    server.stop_and_assert_free();
}

#[tokio::test]
async fn read_routes_reject_cross_origin_sse_but_serve_the_index_and_headerless_stream() {
    let mock = common::success_provider();
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), &mock.url());

    let client = client();
    let index = send_with_retry(|| {
        client
            .get(server.url("/"))
            .header("Sec-Fetch-Site", "cross-site")
            .send()
    })
    .await
    .expect("GET /");
    assert_eq!(index.status(), reqwest::StatusCode::OK, "GET / stays open");

    let stream_url = server.url(&format!("/api/article/{VIDEO_ID}/stream"));
    let stream = send_with_retry(|| {
        client
            .get(&stream_url)
            .header("Sec-Fetch-Site", "cross-site")
            .send()
    })
    .await
    .expect("GET stream");
    assert_eq!(
        stream.status(),
        reqwest::StatusCode::BAD_REQUEST,
        "cross-site SSE must be refused"
    );
    assert!(
        !mock
            .requests()
            .iter()
            .any(|request| request.is_chat_completion()),
        "a refused stream must not start generation"
    );

    let (status, body) = send_text_with_retry(|| client.get(&stream_url).send())
        .await
        .expect("GET stream without fetch metadata");
    assert_eq!(
        status,
        reqwest::StatusCode::OK,
        "a request without origin headers still streams"
    );
    assert!(body.contains("event: done"), "{body}");

    server.stop_and_assert_free();
}

#[tokio::test]
async fn streaming_shell_appends_text_nodes_and_never_sets_inner_html() {
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), UNREACHABLE_LLM);

    let client = client();
    let url = server.url(&format!("/article/{VIDEO_ID}"));
    let (_status, body) = send_text_with_retry(|| client.get(&url).send())
        .await
        .expect("GET article");

    assert!(body.contains("createTextNode"), "{body}");
    assert!(body.contains("textContent"), "{body}");
    assert!(
        !body.contains("innerHTML"),
        "the streaming shell must not assign innerHTML: {body}"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn summary_frame_clears_existing_sections_so_a_reconnect_does_not_duplicate_them() {
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), UNREACHABLE_LLM);

    let client = client();
    let url = server.url(&format!("/article/{VIDEO_ID}"));
    let (_status, body) = send_text_with_retry(|| client.get(&url).send())
        .await
        .expect("GET article");

    // Source-level assertion, a proxy for the reconnect behavior: the server cannot observe what
    // the browser does with a replayed summary frame, so we prove the clear sits inside the
    // summary listener and runs before the key_points listener (and thus before any section
    // listener) can append replayed content.
    let summary = body
        .find("addEventListener(\"summary\"")
        .expect("the shell must listen for summary frames");
    let clear = body
        .find("sectionsEl.replaceChildren()")
        .expect("the summary listener must clear the sections container");
    let key_points = body
        .find("addEventListener(\"key_points\"")
        .expect("the shell must listen for key_points frames");
    assert!(
        summary < clear,
        "the clear must happen inside the summary listener"
    );
    assert!(
        clear < key_points,
        "the clear must run before the key_points listener can append replayed sections"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn cached_article_escapes_a_malicious_section_frame() {
    let mock = MockServer::start(|request| {
        let body = &request.body;
        if body.contains("You split a YouTube transcript") {
            (
                200,
                chat_completion(
                    r#"{"sections":[{"title":"A","start":0},{"title":"B","start":60}]}"#,
                ),
            )
        } else if body.contains("You summarise a YouTube transcript") {
            (
                200,
                chat_completion(r#"{"summary":"A summary.","key_points":["one"]}"#),
            )
        } else if body.contains("You rewrite one section") {
            (
                200,
                chat_completion(
                    "Evil <script>alert(1)</script> <img src=x onerror=alert(1)> \
                     [00:00:01](javascript:alert(1))",
                ),
            )
        } else {
            (500, "unexpected prompt".to_owned())
        }
    });
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), &mock.url());

    let client = client();
    let stream_url = server.url(&format!("/api/article/{VIDEO_ID}/stream"));
    let (_status, stream_body) = send_text_with_retry(|| client.get(&stream_url).send())
        .await
        .expect("GET stream");
    assert!(stream_body.contains("event: done"), "{stream_body}");

    let article_url = server.url(&format!("/article/{VIDEO_ID}"));
    let (_status, body) = send_text_with_retry(|| client.get(&article_url).send())
        .await
        .expect("GET article");

    assert!(
        !body.contains("new EventSource"),
        "the article is cached: {body}"
    );
    assert!(
        body.contains("&#60;script&#62;") || body.contains("&lt;script&gt;"),
        "a script tag must be escaped: {body}"
    );
    assert!(
        !body.contains("<script>alert"),
        "raw malicious script leaked: {body}"
    );
    assert!(
        body.contains("&#60;img") || body.contains("&lt;img"),
        "an img tag must be escaped: {body}"
    );
    assert!(!body.contains("<img"), "raw img leaked: {body}");
    assert!(
        body.contains("javascript:alert(1)"),
        "the rejected link must render as text: {body}"
    );
    assert!(
        !body.contains("href=\"javascript:"),
        "a javascript URL must not become an anchor: {body}"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn a_non_loopback_address_is_refused_while_loopback_answers() {
    // This one genuinely needs a real local address: it opens a socket to a non-loopback
    // interface the machine owns, so a documentation address cannot stand in. It skips
    // when no such interface exists.
    let Some(address) = non_loopback_ipv4() else {
        eprintln!("skipping non-loopback assertion: no non-loopback IPv4 address is available");
        return;
    };
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), UNREACHABLE_LLM);
    let port = server.port;

    let attempt =
        TcpStream::connect_timeout(&SocketAddr::from((address, port)), Duration::from_secs(5));
    match attempt {
        Ok(_) => panic!("server answered on non-loopback {address}:{port}"),
        Err(error) => assert_eq!(
            error.kind(),
            std::io::ErrorKind::ConnectionRefused,
            "expected a refusal on {address}:{port}, got {error}"
        ),
    }

    let response = send_with_retry(|| client().get(server.url("/")).send())
        .await
        .expect("GET / on loopback");
    assert_eq!(response.status(), reqwest::StatusCode::OK);

    server.stop_and_assert_free();
}

/// A wildcard bind answers a request whose `Host` is a LAN IP literal with the bound port.
#[tokio::test]
async fn wildcard_bind_accepts_a_lan_ip_host_with_the_bound_port() {
    let mut server = WebServer::start_with_host(
        &FakeYtDlp::new(VIDEO_ID),
        UNREACHABLE_LLM,
        Ipv4Addr::UNSPECIFIED.into(),
    );
    let host = format!("{TEST_NET_HOST}:{}", server.port);

    let response = raw_request(
        server.port,
        &format!("GET / HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"),
    );

    assert_eq!(response.status, 200, "Host {host} should be accepted");
    server.stop_and_assert_free();
}

/// A wildcard bind still refuses a domain `Host`, so DNS rebinding stays blocked.
#[tokio::test]
async fn wildcard_bind_rejects_a_domain_host() {
    let mut server = WebServer::start_with_host(
        &FakeYtDlp::new(VIDEO_ID),
        UNREACHABLE_LLM,
        Ipv4Addr::UNSPECIFIED.into(),
    );
    let port = server.port;

    let response = raw_request(
        port,
        &format!("GET / HTTP/1.1\r\nHost: evil.example:{port}\r\nConnection: close\r\n\r\n"),
    );

    assert_eq!(
        response.status, 400,
        "a domain Host must be refused even on a wildcard bind"
    );
    server.stop_and_assert_free();
}

/// A wildcard bind accepts a same-origin POST from a LAN address and redirects.
#[tokio::test]
async fn wildcard_bind_accepts_a_same_origin_lan_post() {
    let mut server = WebServer::start_with_host(
        &FakeYtDlp::new(VIDEO_ID),
        UNREACHABLE_LLM,
        Ipv4Addr::UNSPECIFIED.into(),
    );
    let origin = format!("http://{TEST_NET_HOST}:{}", server.port);

    let response = raw_post_form(
        server.port,
        &format!("Origin: {origin}\r\n"),
        &format!("url={VIDEO_ID}"),
    );

    assert_eq!(
        response.status, 303,
        "a same-origin LAN POST should redirect"
    );
    server.stop_and_assert_free();
}

/// A wildcard bind refuses a POST from a foreign origin.
#[tokio::test]
async fn wildcard_bind_rejects_a_foreign_origin_post() {
    let mut server = WebServer::start_with_host(
        &FakeYtDlp::new(VIDEO_ID),
        UNREACHABLE_LLM,
        Ipv4Addr::UNSPECIFIED.into(),
    );
    let origin = format!("http://evil.example:{}", server.port);

    let response = raw_post_form(
        server.port,
        &format!("Origin: {origin}\r\n"),
        &format!("url={VIDEO_ID}"),
    );

    assert_eq!(
        response.status, 400,
        "a foreign origin must be refused on a wildcard bind"
    );
    server.stop_and_assert_free();
}

/// The default bind keeps refusing a non-loopback `Host`, so widening is opt-in.
#[tokio::test]
async fn default_bind_rejects_a_non_loopback_host() {
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), UNREACHABLE_LLM);
    let host = format!("{TEST_NET_HOST}:{}", server.port);

    let response = raw_request(
        server.port,
        &format!("GET / HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"),
    );

    assert_eq!(
        response.status, 400,
        "the default bind must refuse a non-loopback Host"
    );
    server.stop_and_assert_free();
}

/// `--host` on an address the machine does not hold fails with an error naming it.
#[test]
fn serve_on_an_address_the_machine_lacks_exits_non_zero() {
    let port = free_port();

    let output = Command::new(env!("CARGO_BIN_EXE_readyourvid"))
        .args(["serve", "--host", "192.0.2.1", "--port", &port.to_string()])
        .output()
        .expect("run readyourvid serve");

    assert!(
        !output.status.success(),
        "binding an address the machine lacks must fail"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("192.0.2.1"),
        "the error must name the address: {stderr}"
    );
    assert!(
        stderr.contains(&port.to_string()),
        "the error must name the port: {stderr}"
    );
}

/// A wildcard bind's banner prints a LAN URL so the user knows what to open on the phone.
#[tokio::test]
async fn wildcard_bind_banner_prints_a_lan_url() {
    let mut server = WebServer::start_with_host(
        &FakeYtDlp::new(VIDEO_ID),
        UNREACHABLE_LLM,
        Ipv4Addr::UNSPECIFIED.into(),
    );

    // The warning is the last line of the banner, so waiting for it proves the LAN line was
    // already written too.
    let stderr = server.wait_for_stderr("no authentication");

    assert!(
        stderr.contains("on this network, open http://")
            || stderr.contains("could not detect a LAN address"),
        "a wildcard bind must print a LAN URL line: {stderr}"
    );
    server.stop_and_assert_free();
}

/// A wildcard bind's banner warns that the server has no authentication.
#[tokio::test]
async fn wildcard_bind_banner_warns_there_is_no_authentication() {
    let mut server = WebServer::start_with_host(
        &FakeYtDlp::new(VIDEO_ID),
        UNREACHABLE_LLM,
        Ipv4Addr::UNSPECIFIED.into(),
    );

    let stderr = server.wait_for_stderr("no authentication");

    assert!(
        stderr.contains("no authentication"),
        "a non-loopback bind must warn about missing authentication: {stderr}"
    );
    server.stop_and_assert_free();
}

/// The default bind's banner lists only the loopback URL and stays quiet.
#[tokio::test]
async fn default_bind_banner_lists_only_loopback_and_stays_quiet() {
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), UNREACHABLE_LLM);

    let stderr = server.wait_for_stderr("listening on");

    assert!(
        stderr.contains(&format!("listening on http://127.0.0.1:{}/", server.port)),
        "the banner must print the loopback URL: {stderr}"
    );
    assert!(
        !stderr.contains("on this network"),
        "the default bind must not print a LAN URL: {stderr}"
    );
    assert!(
        !stderr.contains("could not detect a LAN address"),
        "the default bind must not look for a LAN address: {stderr}"
    );
    assert!(
        !stderr.contains("no authentication"),
        "the default loopback bind must not print the exposure warning: {stderr}"
    );
    server.stop_and_assert_free();
}

/// A `Host` that names the right address with the wrong port is refused.
#[tokio::test]
async fn host_with_the_wrong_port_is_rejected() {
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), UNREACHABLE_LLM);
    let wrong_port = server.port.wrapping_add(1);

    let response = raw_request(
        server.port,
        &format!("GET / HTTP/1.1\r\nHost: 127.0.0.1:{wrong_port}\r\nConnection: close\r\n\r\n"),
    );

    assert_eq!(
        response.status, 400,
        "a Host with the wrong port must be refused"
    );
    server.stop_and_assert_free();
}

/// A `Host` without a port cannot prove it names this server, so it is refused.
#[tokio::test]
async fn host_without_a_port_is_rejected() {
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), UNREACHABLE_LLM);

    let response = raw_request(
        server.port,
        "GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
    );

    assert_eq!(
        response.status, 400,
        "a Host without a port must be refused"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn streaming_shell_renders_hidden_cancel_and_retry_buttons() {
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), UNREACHABLE_LLM);

    let client = client();
    let url = server.url(&format!("/article/{VIDEO_ID}"));
    let (_status, body) = send_text_with_retry(|| client.get(&url).send())
        .await
        .expect("GET article");

    assert!(
        body.contains(
            "<button type=\"button\" id=\"cancel-button\" class=\"secondary\" hidden>Cancel</button>"
        ),
        "{body}"
    );
    assert!(
        body.contains(
            "<button type=\"button\" id=\"retry-button\" class=\"secondary\" hidden>Retry</button>"
        ),
        "{body}"
    );
    assert!(
        body.contains("var cancelButton = document.getElementById(\"cancel-button\");"),
        "{body}"
    );
    assert!(
        body.contains("var retryButton = document.getElementById(\"retry-button\");"),
        "{body}"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn retry_control_resets_the_streaming_ui_and_restarts_the_stream() {
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), UNREACHABLE_LLM);

    let client = client();
    let url = server.url(&format!("/article/{VIDEO_ID}"));
    let (_status, body) = send_text_with_retry(|| client.get(&url).send())
        .await
        .expect("GET article");
    let body = normalize_newlines(body);

    assert!(body.contains("function startStream()"), "{body}");
    let reset_start = body
        .find("function resetStreamingState()")
        .expect("the shell must define resetStreamingState");
    let retry_listener = body
        .find("retryButton.addEventListener(\"click\"")
        .expect("the shell must bind the retry button");
    let reset_fn = &body[reset_start..retry_listener];
    for expected in [
        "summaryEl.textContent = \"\";",
        "pointsEl.replaceChildren();",
        "sectionsEl.replaceChildren();",
        "errorEl.textContent = \"\";",
        "errorEl.hidden = true;",
        "statusEl.textContent = \"Reading the video\";",
        "barEl.classList.add(\"indeterminate\");",
        "barTextEl.textContent = \"Preparing the article\";",
        "retryButton.hidden = true;",
        "cancelButton.hidden = false;",
    ] {
        assert!(
            reset_fn.contains(expected),
            "resetStreamingState must contain `{expected}`: {reset_fn}"
        );
    }

    let retry_body = &body[retry_listener..];
    let reset_call = retry_body
        .find("resetStreamingState();")
        .expect("retry must reset the streaming state");
    let start_call = retry_body
        .find("startStream();")
        .expect("retry must start a new stream");
    assert!(
        reset_call < start_call,
        "retry must reset before starting a new stream: {retry_body}"
    );

    let start_fn = body
        .find("function startStream()")
        .expect("the shell must define startStream");
    let start_body = &body[start_fn..reset_start];
    assert!(
        start_body.contains("if (source) {\n        source.close();\n      }"),
        "startStream must close any previous source: {start_body}"
    );
    assert!(
        start_body.contains("source = new EventSource(articleApiUrl(\"/stream\"));"),
        "{start_body}"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn done_hides_cancel_and_retry_buttons() {
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), UNREACHABLE_LLM);

    let client = client();
    let url = server.url(&format!("/article/{VIDEO_ID}"));
    let (_status, body) = send_text_with_retry(|| client.get(&url).send())
        .await
        .expect("GET article");

    let done_listener = body
        .find("source.addEventListener(\"done\"")
        .expect("the shell must listen for done frames");
    let done_tail = &body[done_listener..];
    let error_listener = done_tail
        .find("source.addEventListener(\"error\"")
        .expect("the error listener follows the done listener");
    let done_body = &done_tail[..error_listener];
    let complete = done_body
        .find("completeProgress();")
        .expect("done must complete the progress");
    let hide_cancel = done_body
        .find("cancelButton.hidden = true;")
        .expect("done must hide cancel");
    let hide_retry = done_body
        .find("retryButton.hidden = true;")
        .expect("done must hide retry");
    let close = done_body
        .find("source.close();")
        .expect("done must close the stream");
    assert!(
        complete < hide_cancel && complete < hide_retry,
        "buttons hide after progress completes: {done_body}"
    );
    assert!(
        hide_cancel < close && hide_retry < close,
        "buttons hide before the source closes: {done_body}"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn cancel_control_closes_the_stream_posts_with_model_and_language_and_returns_home() {
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), UNREACHABLE_LLM);

    let client = client();
    let url = server.url(&format!("/article/{VIDEO_ID}"));
    let (_status, body) = send_text_with_retry(|| client.get(&url).send())
        .await
        .expect("GET article");
    let body = normalize_newlines(body);

    let cancel_listener = body
        .find("cancelButton.addEventListener(\"click\"")
        .expect("the shell must bind the cancel button");
    let cancel_body = &body[cancel_listener..];
    let close = cancel_body
        .find("if (source) {\n        source.close();\n      }")
        .expect("cancel must close the stream first");
    let post = cancel_body
        .find("fetch(articleApiUrl(\"/cancel\"), { method: \"POST\", keepalive: true })")
        .expect("cancel must POST the cancel endpoint");
    let redirect = post
        + cancel_body[post..]
            .find("window.location.replace(\"/\")")
            .expect("cancel must return home after the cancel request");
    assert!(
        !cancel_body.contains("window.location.href = \"/\""),
        "cancel must replace the location rather than add a history entry: {cancel_body}"
    );
    assert!(close < post, "cancel closes before posting: {cancel_body}");
    assert!(
        post < redirect,
        "cancel redirects after the cancel request settles: {cancel_body}"
    );
    assert!(
        cancel_body.contains(".catch(function () {})"),
        "cancel ignores a failed cancel request: {cancel_body}"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn event_source_url_includes_language_and_model_when_present() {
    let mock = common::success_provider();
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), &mock.url());

    let client = client();
    let url = server.url(&format!(
        "/article/{VIDEO_ID}?model=other-model&lang=en-orig"
    ));
    let (status, body) = send_text_with_retry(|| client.get(&url).send())
        .await
        .expect("GET article");

    assert_eq!(status, reqwest::StatusCode::OK, "{body}");
    assert!(body.contains("data-model=\"other-model\""), "{body}");
    assert!(body.contains("data-language=\"en-orig\""), "{body}");
    assert!(
        body.contains("var model = root.getAttribute(\"data-model\");"),
        "{body}"
    );
    assert!(
        body.contains("var language = root.getAttribute(\"data-language\");"),
        "{body}"
    );
    let api_start = body
        .find("function articleApiUrl(suffix)")
        .expect("the shell must build article API URLs in one helper");
    let start_fn = body
        .find("function startStream()")
        .expect("the shell must define startStream");
    let api = &body[api_start..start_fn];
    assert!(
        api.contains("var url = \"/api/article/\" + encodeURIComponent(videoId) + suffix;"),
        "{api}"
    );
    assert!(
        api.contains("params.push(\"model=\" + encodeURIComponent(model));"),
        "{api}"
    );
    assert!(
        api.contains("params.push(\"lang=\" + encodeURIComponent(language));"),
        "{api}"
    );
    assert!(
        body.contains("source = new EventSource(articleApiUrl(\"/stream\"));"),
        "{body}"
    );
    server.stop_and_assert_free();
}

/// One non-loopback IPv4 address from `ip -4 addr`, or `None` when none exists.
fn non_loopback_ipv4() -> Option<Ipv4Addr> {
    let output = Command::new("ip")
        .args(["-4", "addr", "show"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| line.trim().strip_prefix("inet "))
        .filter_map(|value| value.split('/').next())
        .filter_map(|value| value.parse::<Ipv4Addr>().ok())
        .find(|address| !address.is_loopback())
}

/// `ss -ltn` output, or `netstat -ltn` when `ss` is unavailable, or `None` when neither exists.
fn listening_sockets() -> Option<String> {
    for (program, args) in [("ss", ["-ltn"]), ("netstat", ["-ltn"])] {
        if let Ok(output) = Command::new(program).args(args).output()
            && output.status.success()
        {
            return Some(String::from_utf8_lossy(&output.stdout).into_owned());
        }
    }
    None
}
