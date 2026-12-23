//! SSE contract, single flight, cached rendering, and failure behaviour, end to end.

mod common;

use common::{
    FakeCaptions, FakeVtt, FakeYtDlp, MockServer, UNREACHABLE_LLM, WebServer, success_provider,
};
use serde_json::Value;

const VIDEO_ID: &str = "testvideo03";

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

fn event_names(frames: &[Frame]) -> Vec<&str> {
    frames.iter().map(|frame| frame.event.as_str()).collect()
}

fn stage_values(frames: &[Frame]) -> Vec<String> {
    frames
        .iter()
        .filter(|frame| frame.event == "stage")
        .map(|frame| {
            json(frame)["stage"]
                .as_str()
                .expect("a stage frame must carry a stage name")
                .to_owned()
        })
        .collect()
}

fn json(frame: &Frame) -> Value {
    serde_json::from_str(&frame.data).unwrap_or_else(|error| {
        panic!(
            "frame `{}` is not JSON: {error}: {}",
            frame.event, frame.data
        )
    })
}

/// Proves the failure contract: exactly one `error` frame, and it is the last frame.
///
/// An error path may emit leading stage frames before it fails, so the frame count alone is not a
/// contract. What matters is that one error terminates the stream.
fn assert_single_terminal_error(frames: &[Frame]) {
    let errors = frames.iter().filter(|frame| frame.event == "error").count();
    assert_eq!(
        errors,
        1,
        "expected exactly one error frame, got {:?}",
        event_names(frames)
    );
    assert_eq!(
        frames.last().map(|frame| frame.event.as_str()),
        Some("error"),
        "the error must be the last frame, got {:?}",
        event_names(frames)
    );
}

fn error_message(frames: &[Frame]) -> String {
    let frame = frames.last().expect("a terminated stream has a last frame");
    json(frame)["message"]
        .as_str()
        .expect("the error frame must carry a message")
        .to_owned()
}

fn cli_error_message(server: &WebServer, video_id: &str) -> String {
    let output = server
        .cli_command()
        .arg(video_id)
        .output()
        .expect("run the CLI child");
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    // The CLI reports each stage as a single-line progress message on stderr before it prints the
    // failure. The browser sees only the failure text, so drop the progress lines and compare the
    // remaining error block, which may itself span several lines.
    let message = stderr
        .lines()
        .filter(|line| !is_progress_line(line.trim_end()))
        .collect::<Vec<_>>()
        .join("\n");
    let trimmed = message.trim();
    trimmed
        .strip_prefix("readyourvid: ")
        .unwrap_or(trimmed)
        .to_owned()
}

fn is_progress_line(line: &str) -> bool {
    matches!(
        line,
        "readyourvid: reading transcript"
            | "readyourvid: proposing structure"
            | "readyourvid: summarising"
            | "readyourvid: writing key points"
            | "readyourvid: writing sections"
            | "readyourvid: ready"
            | "readyourvid: summary ready"
            | "readyourvid: key points ready"
    ) || line.starts_with("readyourvid: section ")
}

async fn collect_stream(server: &WebServer) -> Vec<Frame> {
    let client = reqwest::Client::new();
    let url = server.url(&format!("/api/article/{VIDEO_ID}/stream"));
    let (status, body) = common::send_text_with_retry(|| client.get(&url).send())
        .await
        .expect("GET stream");
    assert_eq!(status, reqwest::StatusCode::OK);
    parse_frames(&body)
}

#[tokio::test]
async fn stream_emits_stage_frames_in_order_around_summary_key_points_sections_and_done() {
    let mock = success_provider();
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), &mock.url());

    let frames = collect_stream(&server).await;

    assert_eq!(
        event_names(&frames),
        vec![
            "stage",
            "stage",
            "stage",
            "summary",
            "stage",
            "key_points",
            "stage",
            "section",
            "section",
            "stage",
            "done",
        ]
    );
    assert_eq!(
        stage_values(&frames),
        vec![
            "reading_transcript",
            "proposing_structure",
            "summarising",
            "key_points",
            "writing_sections",
            "ready",
        ]
    );

    let summary = json(&frames[3]);
    assert_eq!(summary["event"].as_str(), Some("summary"));
    assert_eq!(summary["summary"].as_str(), Some("A summary."));

    let points = json(&frames[5]);
    assert_eq!(points["event"].as_str(), Some("key_points"));
    assert_eq!(points["key_points"][0].as_str(), Some("one"));

    let first = json(&frames[7]);
    assert_eq!(first["event"].as_str(), Some("section"));
    assert_eq!(first["index"].as_u64(), Some(1));
    assert_eq!(first["total"].as_u64(), Some(2));
    assert_eq!(first["title"].as_str(), Some("A"));
    assert_eq!(first["start"].as_f64(), Some(0.0));
    assert_eq!(first["end"].as_f64(), Some(60.0));
    assert!(
        first["prose"]
            .as_str()
            .is_some_and(|prose| !prose.is_empty())
    );

    let second = json(&frames[8]);
    assert_eq!(second["index"].as_u64(), Some(2));
    assert_eq!(second["title"].as_str(), Some("B"));
    assert_eq!(second["start"].as_f64(), Some(60.0));
    assert_eq!(second["end"].as_f64(), Some(120.0));

    assert_eq!(json(&frames[10])["event"].as_str(), Some("done"));
    server.stop_and_assert_free();
}

#[tokio::test]
async fn a_live_run_and_its_cached_replay_emit_the_same_sequence() {
    let mock = success_provider();
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), &mock.url());

    let live = collect_stream(&server).await;
    assert_eq!(
        live.last().map(|frame| frame.event.as_str()),
        Some("done"),
        "the live run must finish"
    );

    // The second request is served from the cache: same frames, replayed rather than generated.
    let replay = collect_stream(&server).await;

    assert_eq!(
        event_names(&live),
        event_names(&replay),
        "a cached replay must match the live sequence name for name"
    );
    assert_eq!(
        stage_values(&live),
        stage_values(&replay),
        "a cached replay must agree on every stage value"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn two_concurrent_streams_generate_once() {
    let mock = success_provider();
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), &mock.url());
    let url = server.url(&format!("/api/article/{VIDEO_ID}/stream"));
    let client = reqwest::Client::new();

    let (first, second) = tokio::join!(
        common::send_text_with_retry(|| client.get(&url).send()),
        common::send_text_with_retry(|| client.get(&url).send())
    );

    let (first_status, first_body) = first.expect("first stream");
    let (second_status, second_body) = second.expect("second stream");

    assert_eq!(first_status, reqwest::StatusCode::OK);
    assert_eq!(second_status, reqwest::StatusCode::OK);
    assert!(first_body.contains("event: done"), "{first_body}");
    assert!(second_body.contains("event: done"), "{second_body}");
    // One proposal, one summary, two sections. Startup also fetches `GET /models`, which is not a
    // chat completion, so count only the requests that generate the article. A second generation
    // would repeat the stage calls.
    let requests = mock.requests();
    let chat_requests: Vec<_> = requests
        .iter()
        .filter(|request| request.is_chat_completion())
        .collect();
    assert_eq!(
        chat_requests.len(),
        4,
        "one proposal, one summary, and two sections: {chat_requests:?}"
    );
    assert_eq!(
        requests
            .iter()
            .filter(|request| request.body.contains("You summarise a YouTube transcript"))
            .count(),
        1,
        "expected exactly one generation"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn a_cached_article_renders_server_side_and_calls_no_llm() {
    let mock = success_provider();
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), &mock.url());

    let frames = collect_stream(&server).await;
    assert_eq!(
        frames.last().map(|frame| frame.event.as_str()),
        Some("done")
    );
    let before = mock.requests().len();

    let client = reqwest::Client::new();
    let url = server.url(&format!("/article/{VIDEO_ID}"));
    let (status, body) = common::send_text_with_retry(|| client.get(&url).send())
        .await
        .expect("GET article");

    assert_eq!(status, reqwest::StatusCode::OK);
    assert!(body.contains("A summary."), "{body}");
    assert!(body.contains("Grounded prose without citations."), "{body}");
    assert!(
        !body.contains("new EventSource"),
        "a cached article must not stream: {body}"
    );
    assert_eq!(
        mock.requests().len(),
        before,
        "cache hit must not call the LLM"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn a_provider_failure_emits_one_error_frame_with_the_cli_message() {
    let mock = MockServer::start(|_| (500, "boom".to_owned()));
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), &mock.url());

    let frames = collect_stream(&server).await;

    assert_single_terminal_error(&frames);
    let message = error_message(&frames);
    assert_eq!(message, cli_error_message(&server, VIDEO_ID));
    server.stop_and_assert_free();
}

#[tokio::test]
async fn a_captionless_video_emits_one_error_frame_with_the_cli_message() {
    let fake = FakeYtDlp {
        captions: FakeCaptions::Absent,
        vtt: FakeVtt::Omitted,
        ..FakeYtDlp::new(VIDEO_ID)
    };
    let mut server = WebServer::start(&fake, UNREACHABLE_LLM);

    let frames = collect_stream(&server).await;

    assert_single_terminal_error(&frames);
    let message = error_message(&frames);
    assert!(message.contains("no caption tracks"), "{message}");
    assert_eq!(message, cli_error_message(&server, VIDEO_ID));
    server.stop_and_assert_free();
}

#[tokio::test]
async fn browser_error_hides_the_config_path_while_the_cli_keeps_it() {
    // No `READYOURVID_LLM_*`, an empty home directory, and no `readyourvid.toml` in the child cwd, so config
    // resolution fails with a path the browser must not see.
    let mut server = WebServer::start_without_llm_config(&FakeYtDlp::new(VIDEO_ID));

    let frames = collect_stream(&server).await;
    assert_single_terminal_error(&frames);
    let message = error_message(&frames);

    assert!(message.contains("LLM config is missing"), "{message}");
    let home = server.home().to_string_lossy().into_owned();
    assert!(
        !message.contains(&home),
        "the browser message leaked the home path: {message}"
    );
    assert!(
        !message.contains("/home/"),
        "the browser message leaked an absolute home path: {message}"
    );
    assert!(
        !message.contains(".readyourvid") && !message.contains("config.toml"),
        "the browser message leaked the config path: {message}"
    );
    assert!(
        !message.to_ascii_lowercase().contains("yt-dlp"),
        "the browser message leaked child output: {message}"
    );

    // The CLI still prints the verbatim error, path and all, so the mapping stays web-only.
    let cli = cli_error_message(&server, VIDEO_ID);
    assert!(cli.contains("LLM config is missing"), "{cli}");
    assert!(
        cli.contains(&home),
        "the CLI message should keep the path: {cli}"
    );
    assert!(cli.contains(".readyourvid/config.toml"), "{cli}");
    assert_ne!(message, cli);

    server.stop_and_assert_free();
}

#[tokio::test]
async fn browser_error_hides_discarded_caption_stderr_while_the_cli_keeps_it() {
    const MARKER: &str = "SECRET-STDERR-MARKER: discarded-captions-detail";
    let fake = FakeYtDlp {
        captions: FakeCaptions::Present,
        vtt: FakeVtt::Omitted,
        stderr: Some(MARKER.to_owned()),
        ..FakeYtDlp::new(VIDEO_ID)
    };
    let mut server = WebServer::start(&fake, UNREACHABLE_LLM);

    let frames = collect_stream(&server).await;
    assert_single_terminal_error(&frames);
    let message = error_message(&frames);

    assert!(message.contains("wrote no caption file"), "{message}");
    assert!(
        !message.contains(MARKER),
        "the browser message leaked raw yt-dlp stderr: {message}"
    );
    assert!(
        !message.contains("SECRET-STDERR-MARKER"),
        "the browser message leaked the stderr marker: {message}"
    );
    assert!(
        !message.contains("yt-dlp said"),
        "the browser message leaked the raw stderr section: {message}"
    );

    let cli = cli_error_message(&server, VIDEO_ID);
    assert!(
        cli.contains(MARKER),
        "the CLI should keep the raw stderr: {cli}"
    );

    server.stop_and_assert_free();
}

#[tokio::test]
async fn browser_error_hides_yt_dlp_failure_stderr_while_the_cli_keeps_it() {
    const MARKER: &str = "SECRET-STDERR-MARKER: yt-dlp-exit-detail";
    let fake = FakeYtDlp {
        fail_first: 999,
        stderr: Some(MARKER.to_owned()),
        ..FakeYtDlp::new(VIDEO_ID)
    };
    let mut server = WebServer::start(&fake, UNREACHABLE_LLM);

    let frames = collect_stream(&server).await;
    assert_single_terminal_error(&frames);
    let message = error_message(&frames);

    assert!(message.contains("failed after 2 attempt(s)"), "{message}");
    assert!(
        !message.contains(MARKER),
        "the browser message leaked raw yt-dlp stderr: {message}"
    );
    assert!(
        !message.contains("SECRET-STDERR-MARKER"),
        "the browser message leaked the stderr marker: {message}"
    );
    assert!(
        !message.contains("exit status"),
        "the browser message leaked the raw yt-dlp exit detail: {message}"
    );

    let cli = cli_error_message(&server, VIDEO_ID);
    assert!(
        cli.contains(MARKER),
        "the CLI should keep the raw stderr: {cli}"
    );

    server.stop_and_assert_free();
}

#[tokio::test]
async fn browser_rate_limit_message_names_waiting_and_cookies_without_stderr() {
    const MARKER: &str = "SECRET-STDERR-MARKER: rate-limit-detail";
    let fake = FakeYtDlp {
        fail_first: 999,
        stderr: Some(format!(
            "ERROR: Unable to download video subtitles for 'en': HTTP Error 429: \
             Too Many Requests {MARKER}"
        )),
        ..FakeYtDlp::new(VIDEO_ID)
    };
    let mut server = WebServer::start(&fake, UNREACHABLE_LLM);

    let frames = collect_stream(&server).await;
    assert_single_terminal_error(&frames);
    let message = error_message(&frames);

    assert!(message.contains("rate limiting"), "{message}");
    assert!(
        message.contains("Wait") && message.contains("cookies"),
        "the browser message must name waiting and cookies: {message}"
    );
    assert!(
        !message.contains("SECRET-STDERR-MARKER") && !message.contains("Unable to download"),
        "the browser message leaked raw yt-dlp stderr: {message}"
    );
    let home = server.home().to_string_lossy().into_owned();
    assert!(
        !message.contains(&home) && !message.contains("/home/"),
        "the browser message leaked an absolute path: {message}"
    );

    // The CLI keeps the fuller text: it names the exact passthrough flag.
    let cli = cli_error_message(&server, VIDEO_ID);
    assert!(cli.contains("rate limiting"), "{cli}");
    assert!(
        cli.contains("--yt-dlp-arg") && cli.contains("--cookies-from-browser"),
        "the CLI must keep its fuller remedy: {cli}"
    );
    assert!(
        !message.contains("--yt-dlp-arg"),
        "the browser text must stay shorter than the CLI: {message}"
    );
    assert_ne!(message, cli);

    server.stop_and_assert_free();
}

#[tokio::test]
async fn browser_unavailable_message_hides_stderr_and_paths() {
    const MARKER: &str = "SECRET-STDERR-MARKER: unavailable-detail";
    let fake = FakeYtDlp {
        fail_first: 999,
        stderr: Some(format!(
            "ERROR: [youtube] {VIDEO_ID}: Private video. Sign in if you've been granted access \
             {MARKER}"
        )),
        ..FakeYtDlp::new(VIDEO_ID)
    };
    let mut server = WebServer::start(&fake, UNREACHABLE_LLM);

    let frames = collect_stream(&server).await;
    assert_single_terminal_error(&frames);
    let message = error_message(&frames);

    assert!(message.contains("unavailable"), "{message}");
    assert!(
        message.contains("private") && message.contains("removed"),
        "the browser message must name why the video is unavailable: {message}"
    );
    assert!(
        !message.contains("SECRET-STDERR-MARKER") && !message.contains("Sign in"),
        "the browser message leaked raw yt-dlp stderr: {message}"
    );
    let home = server.home().to_string_lossy().into_owned();
    assert!(
        !message.contains(&home) && !message.contains("/home/"),
        "the browser message leaked an absolute path: {message}"
    );

    server.stop_and_assert_free();
}

#[tokio::test]
async fn a_failed_generation_is_not_cached() {
    let mock = MockServer::start(|_| (500, "boom".to_owned()));
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), &mock.url());

    let first = collect_stream(&server).await;
    let second = collect_stream(&server).await;

    assert_single_terminal_error(&first);
    assert_single_terminal_error(&second);
    // Two generations, each making three provider attempts on the chat route; a cached failure
    // would leave this at three, not six. Startup and capability probes are GETs and are ignored.
    let chat_requests = mock
        .requests()
        .into_iter()
        .filter(|request| request.is_chat_completion())
        .count();
    assert_eq!(
        chat_requests, 6,
        "a failed run must not be cached: two runs times three attempts"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn section_frames_carry_no_timing_fields() {
    let mock = success_provider();
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), &mock.url());

    let frames = collect_stream(&server).await;
    assert_eq!(
        frames.last().map(|frame| frame.event.as_str()),
        Some("done")
    );

    for frame in frames.iter().filter(|frame| frame.event == "section") {
        let value = json(frame);
        let keys: Vec<_> = value
            .as_object()
            .expect("a section frame is a JSON object")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            vec!["end", "event", "index", "prose", "start", "title", "total"],
            "a section frame must carry no timing field: {}",
            frame.data
        );
        assert!(
            !frame.data.contains("article ready in")
                && !frame.data.contains("readyourvid: section"),
            "timing must never reach an SSE payload: {}",
            frame.data
        );
    }
    server.stop_and_assert_free();
}
