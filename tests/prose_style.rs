//! Prose style and citation layout: header facts, heading range links, range formatting, and the
//! citation-density prompt rule.
//!
//! Each test drives a real `readyourvid serve` child with isolated cwd/HOME/cache, a fake `yt-dlp`, and a
//! loopback mock provider. Nothing here touches the real network or wall clock.

mod common;

use common::{
    FakeYtDlp, MockServer, UNREACHABLE_LLM, WebServer, chat_completion, send_text_with_retry,
};
use readyourvid::prompts;
use readyourvid::segment::{ProposalContext, build_proposal_prompt};

const VIDEO_ID: &str = "testvideo03";

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .build()
        .expect("build HTTP client")
}

/// A provider that accepts a fixed structure and returns prose without citations.
fn structure_only_provider(proposal: &'static str) -> MockServer {
    MockServer::start(move |request| {
        let body = &request.body;
        if body.contains("You split a YouTube transcript") {
            (200, chat_completion(proposal))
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
    })
}

/// A provider that returns one section and the given prose for it.
fn single_section_provider(prose: &'static str) -> MockServer {
    MockServer::start(move |request| {
        let body = &request.body;
        if body.contains("You split a YouTube transcript") {
            (
                200,
                chat_completion(
                    r#"{"sections":[{"title":"A","start":0},{"title":"B","start":3800}]}"#,
                ),
            )
        } else if body.contains("You summarise a YouTube transcript") {
            (
                200,
                chat_completion(r#"{"summary":"A summary.","key_points":["one"]}"#),
            )
        } else if body.contains("You rewrite one section") {
            (200, chat_completion(prose))
        } else {
            (500, "unexpected prompt".to_owned())
        }
    })
}

/// Generate one section of prose with a video long enough to hold any timestamp under test.
async fn render_single_section(prose: &'static str) -> String {
    let fake = FakeYtDlp {
        duration: 3900,
        ..FakeYtDlp::new(VIDEO_ID)
    };
    let mock = single_section_provider(prose);
    let mut server = WebServer::start(&fake, &mock.url());
    generate(&server).await;
    let body = fetch_article_body(&server).await;
    let section = section_body(&body, "A");
    server.stop_and_assert_free();
    section
}

/// Run the stream to completion so the generated article lands in the cache.
async fn generate(server: &WebServer) {
    let client = client();
    let url = server.url(&format!("/api/article/{VIDEO_ID}/stream"));
    let (status, body) = send_text_with_retry(|| client.get(&url).send())
        .await
        .expect("GET stream");
    assert_eq!(status, reqwest::StatusCode::OK);
    assert!(
        body.contains("event: done"),
        "generation did not finish: {body}"
    );
}

/// Fetch the server-rendered article page.
async fn fetch_article_body(server: &WebServer) -> String {
    let client = client();
    let url = server.url(&format!("/article/{VIDEO_ID}"));
    let (status, body) = send_text_with_retry(|| client.get(&url).send())
        .await
        .expect("GET article");
    assert_eq!(status, reqwest::StatusCode::OK);
    body
}

/// The `<dt>label</dt>` value that follows it in the facts list.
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

/// The whole `<h2>title ...</h2>` block for a section heading.
fn heading_block(body: &str, title: &str) -> String {
    let marker = format!("<h2>{title} ");
    let start = body
        .find(&marker)
        .unwrap_or_else(|| panic!("missing heading `{title}` in:\n{body}"));
    let rest = &body[start..];
    let end = rest.find("</h2>").expect("heading close");
    rest[..end].to_owned()
}

/// The body of a section, from after `</h2>` to before `</section>`.
fn section_body(body: &str, title: &str) -> String {
    let marker = format!("<h2>{title} ");
    let start = body
        .find(&marker)
        .unwrap_or_else(|| panic!("missing section `{title}` in:\n{body}"));
    let rest = &body[start..];
    let heading_end = rest.find("</h2>").expect("heading close") + "</h2>".len();
    let rest = &rest[heading_end..];
    let section_end = rest.find("</section>").expect("section close");
    rest[..section_end].to_owned()
}

fn href(fragment: &str) -> String {
    let key = "href=\"";
    let start = fragment
        .find(key)
        .unwrap_or_else(|| panic!("missing href in:\n{fragment}"))
        + key.len();
    let rest = &fragment[start..];
    let end = rest.find('"').expect("href close");
    rest[..end].to_owned()
}

/// The text between an anchor's `>` and `</a>`.
fn anchor_label(fragment: &str) -> String {
    let close = fragment
        .find("</a>")
        .unwrap_or_else(|| panic!("missing anchor in:\n{fragment}"));
    let before = &fragment[..close];
    let start = before.rfind('>').expect("anchor open") + 1;
    before[start..].to_owned()
}

#[tokio::test]
async fn streaming_shell_omits_unknown_header_facts() {
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), UNREACHABLE_LLM);

    let body = fetch_article_body(&server).await;

    assert!(
        !body.contains("pending"),
        "the streaming shell must not show a placeholder: {body}"
    );
    assert!(
        !body.contains("<dt>Sections</dt>"),
        "the streaming shell must omit the section count, not print `Sections 0`: {body}"
    );
    assert!(
        !body.contains("<dt>Language</dt>"),
        "the streaming shell must omit the language row: {body}"
    );
    assert!(
        !body.contains("<dt>Segmentation</dt>"),
        "the streaming shell must omit the segmentation row: {body}"
    );
    assert!(
        body.contains("<dt>Video</dt>"),
        "the known video row should remain: {body}"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn cached_page_shows_language_section_count_and_segmentation() {
    let mock = structure_only_provider(
        r#"{"sections":[{"title":"A","start":0},{"title":"B","start":60}]}"#,
    );
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), &mock.url());
    generate(&server).await;

    let body = fetch_article_body(&server).await;

    assert_eq!(fact_value(&body, "Language"), "en");
    assert_eq!(fact_value(&body, "Sections"), "2");
    assert_eq!(fact_value(&body, "Segmentation"), "proposed");
    server.stop_and_assert_free();
}

#[tokio::test]
async fn each_section_heading_has_one_range_link_to_its_start() {
    let mock = structure_only_provider(
        r#"{"sections":[{"title":"A","start":0},{"title":"B","start":60}]}"#,
    );
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), &mock.url());
    generate(&server).await;

    let body = fetch_article_body(&server).await;

    let first = heading_block(&body, "A");
    assert_eq!(first.matches("<a ").count(), 1, "{first}");
    assert_eq!(anchor_label(&first), "00:00–01:00");
    // The link target is the section start, not its end (60 seconds).
    assert!(href(&first).ends_with("t=0s"), "{first}");

    let second = heading_block(&body, "B");
    assert_eq!(second.matches("<a ").count(), 1, "{second}");
    assert_eq!(anchor_label(&second), "01:00–02:00");
    // The link target is the section start, not its end (120 seconds).
    assert!(href(&second).ends_with("t=60s"), "{second}");

    server.stop_and_assert_free();
}

#[tokio::test]
async fn a_section_under_an_hour_uses_mm_ss_ranges() {
    let fake = FakeYtDlp {
        duration: 7200,
        chapters: vec![
            (0.0, "A".to_owned()),
            (600.0, "B".to_owned()),
            (3700.5, "C".to_owned()),
        ],
        ..FakeYtDlp::new(VIDEO_ID)
    };
    let mock = structure_only_provider(
        r#"{"sections":[{"title":"A","start":0},{"title":"B","start":600},{"title":"C","start":3700.5}]}"#,
    );
    let mut server = WebServer::start(&fake, &mock.url());
    generate(&server).await;

    let body = fetch_article_body(&server).await;
    let first = heading_block(&body, "A");

    assert_eq!(
        anchor_label(&first),
        "00:00–10:00",
        "a section starting at 0 under an hour should be mm:ss–mm:ss: {first}"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn a_section_over_an_hour_uses_hh_mm_ss_ranges() {
    let fake = FakeYtDlp {
        duration: 7200,
        chapters: vec![
            (0.0, "A".to_owned()),
            (600.0, "B".to_owned()),
            (3700.5, "C".to_owned()),
        ],
        ..FakeYtDlp::new(VIDEO_ID)
    };
    let mock = structure_only_provider(
        r#"{"sections":[{"title":"A","start":0},{"title":"B","start":600},{"title":"C","start":3700.5}]}"#,
    );
    let mut server = WebServer::start(&fake, &mock.url());
    generate(&server).await;

    let body = fetch_article_body(&server).await;
    let third = heading_block(&body, "C");

    assert_eq!(
        anchor_label(&third),
        "01:01:40–02:00:00",
        "a section over an hour should keep the hour field on both ends: {third}"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn a_section_ending_exactly_on_the_hour_uses_hh_mm_ss_at_both_ends() {
    let fake = FakeYtDlp {
        duration: 7200,
        chapters: vec![(0.0, "A".to_owned()), (3600.0, "B".to_owned())],
        ..FakeYtDlp::new(VIDEO_ID)
    };
    let mock = structure_only_provider(
        r#"{"sections":[{"title":"A","start":0},{"title":"B","start":3600}]}"#,
    );
    let mut server = WebServer::start(&fake, &mock.url());
    generate(&server).await;

    let body = fetch_article_body(&server).await;
    let first = heading_block(&body, "A");

    assert_eq!(
        anchor_label(&first),
        "00:00:00–01:00:00",
        "a section ending exactly at 3600 s must keep the hour field on both ends: {first}"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn a_section_ending_just_under_the_hour_uses_mm_ss_at_both_ends() {
    let fake = FakeYtDlp {
        duration: 7200,
        chapters: vec![(0.0, "A".to_owned()), (3599.999, "B".to_owned())],
        ..FakeYtDlp::new(VIDEO_ID)
    };
    let mock = structure_only_provider(
        r#"{"sections":[{"title":"A","start":0},{"title":"B","start":3599.999}]}"#,
    );
    let mut server = WebServer::start(&fake, &mock.url());
    generate(&server).await;

    let body = fetch_article_body(&server).await;
    let first = heading_block(&body, "A");

    assert_eq!(
        anchor_label(&first),
        "00:00–59:59",
        "a section ending at 3599.999 s stays mm:ss at both ends: {first}"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn a_fractional_start_floors_rather_than_rounds_up() {
    let fake = FakeYtDlp {
        duration: 180,
        chapters: vec![(0.0, "A".to_owned()), (90.9, "B".to_owned())],
        ..FakeYtDlp::new(VIDEO_ID)
    };
    let mock = structure_only_provider(
        r#"{"sections":[{"title":"A","start":0},{"title":"B","start":90.9}]}"#,
    );
    let mut server = WebServer::start(&fake, &mock.url());
    generate(&server).await;

    let body = fetch_article_body(&server).await;
    let second = heading_block(&body, "B");

    assert_eq!(
        anchor_label(&second),
        "01:30–03:00",
        "90.9 seconds floors to 01:30, not 01:31: {second}"
    );
    assert!(
        href(&second).ends_with("t=90s"),
        "90.9 seconds floors to t=90s, not t=91s: {second}"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn a_cited_paragraph_renders_one_anchor_and_an_uncited_paragraph_renders_none() {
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
            if body.contains("SECTION RANGE: 00:01:00 to 00:02:00") {
                (
                    200,
                    chat_completion("Second half prose without a citation."),
                )
            } else {
                (
                    200,
                    chat_completion(
                        "First paragraph has no citation.\n\nSecond paragraph ends with one \
                         [00:00](https://www.youtube.com/watch?v=testvideo03&t=0).",
                    ),
                )
            }
        } else {
            (500, "unexpected prompt".to_owned())
        }
    });
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), &mock.url());
    generate(&server).await;

    let body = fetch_article_body(&server).await;
    let first = section_body(&body, "A");

    assert_eq!(
        first.matches("<a ").count(),
        1,
        "two paragraphs with one citation should render exactly one anchor:\n{first}"
    );
    assert!(
        first.contains(">00:00</a>"),
        "the citation should render as a labelled anchor:\n{first}"
    );
    assert!(
        first.contains("First paragraph has no citation."),
        "the uncited paragraph should still render:\n{first}"
    );
    assert!(
        first.contains("Second paragraph ends with one"),
        "the cited paragraph should still render:\n{first}"
    );

    let second = section_body(&body, "B");
    assert_eq!(
        second.matches("<a ").count(),
        0,
        "a section whose prose has no citation must render no anchors:\n{second}"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn a_bare_seconds_citation_label_renders_as_mm_ss() {
    let section = render_single_section(
        "One claim [142](https://www.youtube.com/watch?v=testvideo03&t=142).",
    )
    .await;

    assert_eq!(
        section.matches("<a ").count(),
        1,
        "a bare second label is still a citation and renders one anchor:\n{section}"
    );
    assert!(
        section.contains(">02:22</a>"),
        "the label `142` should render as the clock `02:22`:\n{section}"
    );
    assert!(
        section.contains("t=142s"),
        "the anchor target should keep the citation seconds:\n{section}"
    );
}

#[tokio::test]
async fn a_bare_seconds_citation_label_past_an_hour_renders_as_hh_mm_ss() {
    let section = render_single_section(
        "One claim [3700](https://www.youtube.com/watch?v=testvideo03&t=3700).",
    )
    .await;

    assert!(
        section.contains(">01:01:40</a>"),
        "the label `3700` should render as the clock `01:01:40`:\n{section}"
    );
}

#[tokio::test]
async fn a_bare_zero_citation_label_renders_as_mm_ss_zero() {
    let section =
        render_single_section("One claim [0](https://www.youtube.com/watch?v=testvideo03&t=0).")
            .await;

    assert!(
        section.contains(">00:00</a>"),
        "the label `0` should render as the clock `00:00`:\n{section}"
    );
}

#[tokio::test]
async fn a_clock_citation_label_keeps_its_own_text() {
    let section = render_single_section(
        "One claim [00:00:19](https://www.youtube.com/watch?v=testvideo03&t=19).",
    )
    .await;

    assert!(
        section.contains(">00:00:19</a>"),
        "a clock label should keep its own text, not be reformatted:\n{section}"
    );
    assert!(
        section.contains("t=19s"),
        "a clock label still targets its own seconds:\n{section}"
    );
}

#[tokio::test]
async fn a_malformed_citation_label_stays_literal_with_no_anchor() {
    let section = render_single_section(
        "One claim [part 2](https://www.youtube.com/watch?v=testvideo03&t=142) and \
         [12x](https://www.youtube.com/watch?v=testvideo03&t=12).",
    )
    .await;

    assert_eq!(
        section.matches("<a ").count(),
        0,
        "a malformed label must not become an anchor:\n{section}"
    );
    assert!(
        section.contains("part 2"),
        "the malformed `part 2` label should stay literal text:\n{section}"
    );
    assert!(
        section.contains("12x"),
        "the malformed `12x` label should stay literal text:\n{section}"
    );
}

/// The streaming script runs in the browser, so prove its hour rule at the source level: one
/// `forceHours` derived from the whole range, passed to both clock formats.
#[test]
fn streaming_range_script_forces_hours_for_the_whole_range_past_an_hour() {
    let script = include_str!("../templates/article.html");

    assert_eq!(
        script.matches("var forceHours").count(),
        1,
        "the streaming script must compute exactly one forceHours for the range"
    );
    assert!(
        script.contains("var forceHours = start >= 3600 || end >= 3600;"),
        "forceHours must cover either endpoint reaching 3600 seconds"
    );
    assert!(
        script.contains("formatClock(start, forceHours)"),
        "the range start must be formatted with the shared forceHours"
    );
    assert!(
        script.contains("formatClock(end, forceHours)"),
        "the range end must be formatted with the shared forceHours"
    );
}

/// The streaming script runs in the browser, so prove its citation-label rule at the source level:
/// it accepts a clock or a bare ASCII-digit label, and a bare label's text comes from the link's
/// `t=` seconds. Assert the same acceptance rule as the Rust renderer, so the two paths agree.
#[test]
fn streaming_prose_script_accepts_clock_and_bare_seconds_labels_like_rust() {
    let script = include_str!("../templates/article.html");
    let rust = include_str!("../src/web/mod.rs");

    assert!(
        script.contains(r"var isClock = /^\d{1,2}:\d{2}(?::\d{2})?$/.test(label);"),
        "the streaming script must accept a clock label"
    );
    assert!(
        script.contains(r"var isBareSeconds = /^\d+$/.test(label);"),
        "the streaming script must accept a bare ASCII-digit label"
    );
    assert!(
        script.contains("if (seconds !== null && (isClock || isBareSeconds)) {"),
        "a streaming citation needs a parsed t= seconds and either label form"
    );
    assert!(
        script.contains(
            "link.textContent = isClock ? label : formatClock(seconds, seconds >= 3600);"
        ),
        "a bare label's text must come from the link's t= seconds, not the label"
    );
    // The Rust renderer accepts the same two forms: a clock or a bare digit count.
    assert!(
        rust.contains("if is_timestamp_label(label) {")
            && rust.contains("} else if is_digits(label) {"),
        "the Rust renderer must accept a clock or a bare digit label, matching the streaming script"
    );
}

#[test]
fn section_prompt_keeps_the_citation_density_rule() {
    // Documentation-shaped on purpose: prompt rules are the only style enforcement (plan decision 4).
    assert!(
        prompts::SECTION.contains("at most one citation per paragraph"),
        "the section prompt must keep the one-citation-per-paragraph rule"
    );
}

#[test]
fn section_prompt_forbids_a_bare_second_count_as_a_citation_label() {
    // Documentation-shaped on purpose: the prompt is the only place the model learns the label form.
    assert!(
        prompts::SECTION.contains("Never use a bare second count as the label"),
        "the section prompt must forbid a bare second count as a citation label"
    );
}

#[test]
fn summary_prompt_keeps_the_citation_density_rule() {
    // Documentation-shaped on purpose: prompt rules are the only style enforcement (plan decision 4).
    assert!(
        prompts::SUMMARY.contains("at most one citation"),
        "the summary prompt must keep the one-citation-per-summary rule"
    );
}

#[test]
fn section_prompt_requires_two_to_five_paragraphs_with_blank_line_separation() {
    // Documentation-shaped on purpose: prompt rules are the only style enforcement (plan decision 4).
    assert!(
        prompts::SECTION.contains(
            "Write 2 to 5 short paragraphs separated by one blank line. Never one long block."
        ),
        "the section prompt must require 2 to 5 blank-line-separated paragraphs, never one block"
    );
}

#[test]
fn section_prompt_requires_two_to_five_sentences_per_paragraph() {
    // Documentation-shaped on purpose: prompt rules are the only style enforcement (plan decision 4).
    assert!(
        prompts::SECTION.contains("Each paragraph has 2 to 5 sentences."),
        "the section prompt must require 2 to 5 sentences per paragraph"
    );
}

#[test]
fn section_prompt_places_citations_at_paragraph_end_and_forbids_mid_paragraph() {
    // Documentation-shaped on purpose: prompt rules are the only style enforcement (plan decision 4).
    assert!(
        prompts::SECTION
            .contains("Place the citation at the end of the paragraph, after the final sentence."),
        "the section prompt must place the citation after the final sentence"
    );
    assert!(
        prompts::SECTION.contains("Never mid-paragraph"),
        "the section prompt must forbid mid-paragraph citations"
    );
}

#[test]
fn section_prompt_requires_full_markdown_citation_links() {
    // Documentation-shaped on purpose: prompt rules are the only style enforcement (plan decision 4).
    assert!(
        prompts::SECTION.contains(
            "Write every citation as the full Markdown link. Never copy a bare bracketed timestamp such as [00:02:22] from the transcript."
        ),
        "the section prompt must require full Markdown citation links and forbid bare bracketed timestamps"
    );
}

#[test]
fn section_prompt_treats_the_word_band_as_a_ceiling() {
    // Documentation-shaped on purpose: prompt rules are the only style enforcement (plan decision 4).
    assert!(
        prompts::SECTION
            .contains("Treat the requested count as a ceiling; never go over 400 words."),
        "the section prompt must treat the requested word count as a ceiling"
    );
}

#[test]
fn section_prompt_uses_an_informed_narrator_voice() {
    // Documentation-shaped on purpose: prompt rules are the only style enforcement (plan decision 4).
    assert!(
        prompts::SECTION.contains("informed narrator"),
        "the section prompt must ask for an informed narrator guiding the reader"
    );
}

#[test]
fn section_prompt_frames_the_subject_without_meta_framing() {
    // Documentation-shaped on purpose: prompt rules are the only style enforcement (plan decision 4).
    assert!(
        prompts::SECTION.contains(
            "Write about the subject directly. Never refer to the video, the speaker, the transcript, or the source material."
        ),
        "the section prompt must forbid video, speaker, transcript, and source material meta framing"
    );
}

#[test]
fn section_prompt_requires_varied_sentence_length() {
    // Documentation-shaped on purpose: prompt rules are the only style enforcement (plan decision 4).
    assert!(
        prompts::SECTION.contains("Vary sentence length on purpose."),
        "the section prompt must ask for varied sentence length"
    );
    assert!(
        prompts::SECTION.contains("A short sentence lands a turn"),
        "the section prompt must explain how a short sentence works"
    );
}

#[test]
fn section_prompt_keeps_connected_ideas_guidance() {
    // Documentation-shaped on purpose: prompt rules are the only style enforcement (plan decision 4).
    assert!(
        prompts::SECTION.contains(
            "Do not chop connected ideas into a run of short declarations, and do not write sentences of the same shape back to back."
        ),
        "the section prompt must keep connected ideas together and avoid repeated sentence shapes"
    );
}

#[test]
fn section_prompt_replaces_one_idea_per_sentence_with_connected_ideas_guidance() {
    // Documentation-shaped on purpose: prompt rules are the only style enforcement (plan decision 4).
    assert!(
        !prompts::SECTION.contains("One idea per sentence"),
        "the section prompt must not restore the old one-idea-per-sentence rule; connected-ideas guidance replaced it"
    );
}

#[test]
fn section_prompt_allows_natural_english_contractions() {
    // Documentation-shaped on purpose: prompt rules are the only style enforcement (plan decision 4).
    assert!(
        prompts::SECTION.contains("In English, use contractions such as \"doesn't\" and \"it's\""),
        "the section prompt must ask for natural English contractions"
    );
}

#[test]
fn section_prompt_allows_occasional_direct_address() {
    // Documentation-shaped on purpose: prompt rules are the only style enforcement (plan decision 4).
    assert!(
        prompts::SECTION
            .contains("An occasional \"you\" or \"we\" is allowed where it sounds natural."),
        "the section prompt must allow occasional direct address"
    );
}

#[test]
fn section_prompt_forbids_questions() {
    // Documentation-shaped on purpose: prompt rules are the only style enforcement (plan decision 4).
    assert!(
        prompts::SECTION.contains("Never ask questions, including rhetorical questions"),
        "the section prompt must forbid all questions, including rhetorical questions"
    );
}

#[test]
fn section_prompt_forbids_chatbot_phrasing() {
    // Documentation-shaped on purpose: prompt rules are the only style enforcement (plan decision 4).
    assert!(
        prompts::SECTION
            .contains("never use chatbot phrasing such as \"you might ask\" or \"let's\"."),
        "the section prompt must forbid chatbot phrasing"
    );
}

#[test]
fn section_prompt_includes_a_voice_example_to_match_rhythm_and_stance_only() {
    // Documentation-shaped on purpose: prompt rules are the only style enforcement (plan decision 4).
    assert!(
        prompts::SECTION.contains("Voice example:"),
        "the section prompt must include a voice example"
    );
    assert!(
        prompts::SECTION.contains(
            "Match its rhythm and stance only. Never borrow its topic, facts, or wording."
        ),
        "the voice example must limit emulation to rhythm and stance"
    );
}

#[test]
fn section_prompt_opens_on_concrete_detail_or_tension() {
    // Documentation-shaped on purpose: prompt rules are the only style enforcement (plan decision 4).
    assert!(
        prompts::SECTION.contains(
            "Open on the transcript's concrete detail, scene, or tension, not a definition or meta line."
        ),
        "the section prompt must open on concrete detail, scene, or tension"
    );
}

#[test]
fn section_prompt_drops_channel_housekeeping() {
    // Documentation-shaped on purpose: prompt rules are the only style enforcement (plan decision 4).
    assert!(
        prompts::SECTION.contains(
            "Drop channel housekeeping such as sign-offs, outros, credits, sponsor reads, and calls to subscribe."
        ),
        "the section prompt must drop sign-offs, outros, credits, sponsor reads, and subscribe calls"
    );
}

#[test]
fn section_prompt_ends_on_the_final_substantive_point() {
    // Documentation-shaped on purpose: prompt rules are the only style enforcement (plan decision 4).
    assert!(
        prompts::SECTION.contains("End on the transcript's final substantive point."),
        "the section prompt must end on the transcript's final substantive point"
    );
}

#[test]
fn summary_prompt_frames_the_subject_without_meta_framing() {
    // Documentation-shaped on purpose: prompt rules are the only style enforcement (plan decision 4).
    assert!(
        prompts::SUMMARY.contains(
            "Write the summary about the subject, not the source material. Never refer to the video, the speaker, the transcript, or the source material."
        ),
        "the summary prompt must forbid video, speaker, transcript, and source material meta framing"
    );
}

#[test]
fn summary_prompt_puts_the_central_idea_or_tension_in_the_first_sentence() {
    // Documentation-shaped on purpose: prompt rules are the only style enforcement (plan decision 4).
    assert!(
        prompts::SUMMARY.contains("Put the central idea or tension in the first sentence"),
        "the summary prompt must open the summary with the central idea or tension"
    );
}

#[test]
fn summary_prompt_requires_distinct_non_repeating_key_points() {
    // Documentation-shaped on purpose: prompt rules are the only style enforcement (plan decision 4).
    assert!(
        prompts::SUMMARY.contains(
            "Write key points that each carry a distinct fact or consequence as a short stand-alone sentence in sentence case."
        ),
        "each summary key point must carry a distinct fact or consequence"
    );
    assert!(
        prompts::SUMMARY.contains(
            "No key point repeats a fact or sentence from the summary or another key point."
        ),
        "summary key points must not repeat the summary or each other"
    );
}

#[test]
fn summary_prompt_preserves_numbers_and_qualifiers() {
    // Documentation-shaped on purpose: prompt rules are the only style enforcement (plan decision 4).
    assert!(
        prompts::SUMMARY
            .contains("Preserve numbers and qualifiers exactly as the transcript gives them."),
        "the summary prompt must preserve numbers and qualifiers exactly"
    );
}

#[test]
fn summary_prompt_includes_a_voice_example_to_match_rhythm_and_stance_only() {
    // Documentation-shaped on purpose: prompt rules are the only style enforcement (plan decision 4).
    assert!(
        prompts::SUMMARY.contains("Voice example:"),
        "the summary prompt must include a voice example"
    );
    assert!(
        prompts::SUMMARY.contains(
            "Match its rhythm and stance only. Never borrow its topic, facts, or wording."
        ),
        "the voice example must limit emulation to rhythm and stance"
    );
}

#[test]
fn summary_prompt_requires_varied_sentence_length() {
    // Documentation-shaped on purpose: prompt rules are the only style enforcement (plan decision 4).
    assert!(
        prompts::SUMMARY.contains("Vary sentence length on purpose."),
        "the summary prompt must ask for varied sentence length"
    );
}

#[test]
fn summary_prompt_keeps_connected_ideas_guidance() {
    // Documentation-shaped on purpose: prompt rules are the only style enforcement (plan decision 4).
    assert!(
        prompts::SUMMARY.contains(
            "Do not chop connected ideas into a run of short declarations, and do not write sentences of the same shape back to back."
        ),
        "the summary prompt must keep connected ideas together and avoid repeated sentence shapes"
    );
}

#[test]
fn summary_prompt_replaces_one_idea_per_sentence_with_connected_ideas_guidance() {
    // Documentation-shaped on purpose: prompt rules are the only style enforcement (plan decision 4).
    assert!(
        !prompts::SUMMARY.contains("One idea per sentence"),
        "the summary prompt must not restore the old one-idea-per-sentence rule; connected-ideas guidance replaced it"
    );
}

#[test]
fn summary_prompt_allows_natural_english_contractions() {
    // Documentation-shaped on purpose: prompt rules are the only style enforcement (plan decision 4).
    assert!(
        prompts::SUMMARY.contains("In English, use contractions such as \"doesn't\" and \"it's\""),
        "the summary prompt must ask for natural English contractions"
    );
}

#[test]
fn summary_prompt_allows_occasional_direct_address() {
    // Documentation-shaped on purpose: prompt rules are the only style enforcement (plan decision 4).
    assert!(
        prompts::SUMMARY
            .contains("An occasional \"you\" or \"we\" is allowed where it sounds natural."),
        "the summary prompt must allow occasional direct address"
    );
}

#[test]
fn summary_prompt_forbids_questions() {
    // Documentation-shaped on purpose: prompt rules are the only style enforcement (plan decision 4).
    assert!(
        prompts::SUMMARY.contains("Never ask questions, including rhetorical questions"),
        "the summary prompt must forbid all questions, including rhetorical questions"
    );
}

#[test]
fn summary_prompt_forbids_chatbot_phrasing() {
    // Documentation-shaped on purpose: prompt rules are the only style enforcement (plan decision 4).
    assert!(
        prompts::SUMMARY
            .contains("never use chatbot phrasing such as \"you might ask\" or \"let's\"."),
        "the summary prompt must forbid chatbot phrasing"
    );
}

#[test]
fn chapters_prompt_gives_housekeeping_no_own_section() {
    // Documentation-shaped on purpose: prompt rules are the only style enforcement (plan decision 4).
    assert!(
        prompts::CHAPTERS.contains(
            "do not give pure sign-off, outro, credits, sponsor reads, or channel housekeeping its own section"
        ),
        "the chapters prompt must deny sign-offs and channel housekeeping their own section"
    );
    assert!(
        prompts::CHAPTERS.contains("Let the last content section run to the end of the video."),
        "the last content section must run to the end of the video"
    );
}

#[test]
fn chapters_prompt_keeps_official_chapters_immutable() {
    // Documentation-shaped on purpose: prompt rules are the only style enforcement (plan decision 4).
    assert!(
        prompts::CHAPTERS
            .contains("they are immutable: keep every official chapter start with its exact title"),
        "official chapters must stay immutable with exact starts and titles"
    );
}

fn voice_example(prompt: &str) -> String {
    // Prompt files are embedded at compile time and may carry CRLF on a Windows checkout.
    let normalized = prompt.replace("\r\n", "\n");
    let (_, after_heading) = normalized
        .split_once("Voice example:\n")
        .expect("the prompt must contain a voice example");
    let (_, sample) = after_heading
        .split_once('\n')
        .expect("the voice example must have a guidance line and a sample");
    sample.trim().to_owned()
}

fn banned_words(prompt: &str) -> Vec<&str> {
    let line = prompt
        .lines()
        .find_map(|line| line.strip_prefix("- Do not use these words: "))
        .expect("the prompt must list banned words");
    line.trim_end_matches('.').split(", ").collect()
}

#[test]
fn synthetic_voice_examples_contain_no_em_or_en_dash() {
    for (name, prompt) in [("section", prompts::SECTION), ("summary", prompts::SUMMARY)] {
        let sample = voice_example(prompt);
        assert!(
            !sample.contains('\u{2014}') && !sample.contains('\u{2013}'),
            "the {name} voice example must not contain an em dash or an en dash"
        );
    }
}

#[test]
fn synthetic_voice_examples_contain_no_banned_word_or_rhetorical_question() {
    for (name, prompt) in [("section", prompts::SECTION), ("summary", prompts::SUMMARY)] {
        let sample = voice_example(prompt);
        assert!(
            !sample.contains('?'),
            "the {name} voice example must not contain a rhetorical question"
        );
        let lowercase = sample.to_lowercase();
        let words: Vec<&str> = lowercase
            .split(|ch: char| !ch.is_alphabetic())
            .filter(|word| !word.is_empty())
            .collect();
        for banned in banned_words(prompt) {
            assert!(
                !words.contains(&banned),
                "the {name} voice example must not use the banned word {banned:?}"
            );
        }
    }
}

#[test]
fn prompts_require_the_article_language_and_treat_other_language_transcripts_as_source() {
    for (name, prompt) in [
        ("chapters", prompts::CHAPTERS),
        ("summary", prompts::SUMMARY),
        ("section", prompts::SECTION),
    ] {
        assert!(
            !prompt.contains("Write in the transcript's language"),
            "{name} prompt must not follow the transcript language blindly"
        );
        assert!(
            !prompt.contains("Write every title in the transcript's language"),
            "{name} prompt must not tie titles to the transcript language"
        );
        assert!(
            prompt.contains("article language"),
            "{name} prompt must name the article language"
        );
    }
    assert!(
        prompts::CHAPTERS
            .contains("Write every title in the article language given in the user message"),
        "chapter proposal titles must use the article language"
    );
    assert!(
        prompts::CHAPTERS.contains(
            "When the transcript is in another language, proposed titles use the article language"
        ),
        "chapter proposal titles must translate from another-language transcripts"
    );
    for (name, prompt) in [("summary", prompts::SUMMARY), ("section", prompts::SECTION)] {
        assert!(
            prompt.contains(
                "Write in the article language given in the user message. When the transcript is in another language, use it as the source and write in the article language."
            ),
            "{name} prompt must use another-language transcript as source and write in the article language"
        );
    }
}

#[test]
fn proposal_prompt_names_the_article_language() {
    let cues: &[readyourvid::transcript::Cue] = &[];
    let context = ProposalContext {
        cues,
        duration: 120.0,
        official: None,
    };

    let prompt = build_proposal_prompt("A video", "fr", &context, None);
    assert!(
        prompt.lines().any(|line| line == "ARTICLE LANGUAGE: fr"),
        "proposal prompt must name the article language:\n{prompt}"
    );

    let retry = build_proposal_prompt("A video", "de", &context, Some("starts overlap"));
    assert!(
        retry.lines().any(|line| line == "ARTICLE LANGUAGE: de"),
        "retry proposal prompt must keep the article language:\n{retry}"
    );
    assert!(
        retry.contains("Your previous reply was rejected: starts overlap"),
        "retry prompt must keep the rejection reason:\n{retry}"
    );
}
