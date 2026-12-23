//! WebVTT parsing: cues, settings, inline tags, entities, rolling lines, and failures.

use readyourvid::Error;
use readyourvid::transcript::parse_vtt;

#[test]
fn well_formed_cues_are_parsed_with_millisecond_precision() {
    let input = "WEBVTT\n\n\
                 00:00:01.000 --> 00:00:03.500\nHello world\n\n\
                 00:01:02.250 --> 00:01:04.000\nSecond cue\n";

    let cues = parse_vtt(input).expect("well-formed VTT parses");

    assert_eq!(cues.len(), 2);
    assert_eq!(cues[0].start, 1.0);
    assert_eq!(cues[0].end, 3.5);
    assert_eq!(cues[0].text, "Hello world");
    assert_eq!(cues[1].start, 62.25);
    assert_eq!(cues[1].text, "Second cue");
}

#[test]
fn cue_settings_after_the_timestamp_are_ignored() {
    let input = "WEBVTT\n\n00:00:01.000 --> 00:00:02.000 align:start position:0%\nText\n";

    let cues = parse_vtt(input).expect("settings are ignored");

    assert_eq!(cues.len(), 1);
    assert_eq!(cues[0].end, 2.0);
    assert_eq!(cues[0].text, "Text");
}

#[test]
fn c_tags_and_inline_timestamps_are_stripped() {
    let input =
        "WEBVTT\n\n00:00:01.000 --> 00:00:02.000\n<c>hello</c> <00:00:01.500><c>world</c>\n";

    let cues = parse_vtt(input).expect("inline tags are stripped");

    assert_eq!(cues[0].text, "hello world");
}

#[test]
fn nbsp_and_entity_references_are_decoded() {
    let input = "WEBVTT\n\n00:00:01.000 --> 00:00:02.000\na&nbsp;b &amp; c\n";

    let cues = parse_vtt(input).expect("entities are decoded");

    assert_eq!(cues[0].text, "a b & c");
}

#[test]
fn repeated_rolling_caption_lines_are_merged() {
    let input = "WEBVTT\n\n\
                 00:00:01.000 --> 00:00:02.000\nsame line\n\n\
                 00:00:02.000 --> 00:00:03.000\nsame line\n";

    let cues = parse_vtt(input).expect("repeated lines merge");

    assert_eq!(cues.len(), 1);
    assert_eq!(cues[0].start, 1.0);
    assert_eq!(cues[0].end, 3.0);
    assert_eq!(cues[0].text, "same line");
}

#[test]
fn cues_without_text_are_dropped() {
    let input = "WEBVTT\n\n00:00:01.000 --> 00:00:02.000\n<c></c>\n";

    let cues = parse_vtt(input).expect("empty cue is dropped");

    assert!(cues.is_empty());
}

#[test]
fn synthetic_fixture_merges_rolling_lines_and_drops_the_empty_cue() {
    let cues = parse_vtt(include_str!("fixtures/synthetic_rolling.vtt")).expect("fixture parses");

    assert_eq!(cues.len(), 2);
    assert_eq!(cues[0].text, "welcome to the video");
    assert_eq!(cues[0].start, 1.0);
    assert_eq!(cues[0].end, 5.0);
    assert_eq!(cues[1].text, "second cue with & an entity");
}

#[test]
fn note_and_style_blocks_are_skipped() {
    let input = "WEBVTT\n\nNOTE this is a comment\n\nSTYLE\n::cue { color: red }\n\n\
                 00:00:01.000 --> 00:00:02.000\nReal cue\n";

    let cues = parse_vtt(input).expect("skipped blocks do not become cues");

    assert_eq!(cues.len(), 1);
    assert_eq!(cues[0].text, "Real cue");
}

#[test]
fn a_block_without_a_timing_line_returns_an_error() {
    let input = "WEBVTT\n\nthis is not a cue\n";

    let result = parse_vtt(input);

    assert!(
        matches!(result, Err(Error::VttParse { .. })),
        "got: {result:?}"
    );
}

#[test]
fn a_timestamp_without_milliseconds_returns_an_error() {
    let input = "WEBVTT\n\n00:00:01 --> 00:00:02.000\nText\n";

    let result = parse_vtt(input);

    assert!(
        matches!(result, Err(Error::VttParse { .. })),
        "got: {result:?}"
    );
}

#[test]
fn milliseconds_must_have_exactly_three_digits() {
    let input = "WEBVTT\n\n00:00:01.00 --> 00:00:02.000\nText\n";

    let result = parse_vtt(input);

    assert!(
        matches!(result, Err(Error::VttParse { .. })),
        "got: {result:?}"
    );
}

#[test]
fn a_cue_that_ends_before_it_starts_returns_an_error() {
    let input = "WEBVTT\n\n00:00:05.000 --> 00:00:01.000\nText\n";

    let result = parse_vtt(input);

    assert!(
        matches!(result, Err(Error::VttParse { .. })),
        "got: {result:?}"
    );
}

#[test]
fn minutes_and_seconds_of_sixty_are_rejected() {
    let input = "WEBVTT\n\n00:00:60.000 --> 00:01:00.000\nText\n";

    let result = parse_vtt(input);

    assert!(
        matches!(result, Err(Error::VttParse { .. })),
        "got: {result:?}"
    );
}

fn error_line(input: &str) -> usize {
    match parse_vtt(input) {
        Err(Error::VttParse { line, .. }) => line,
        other => panic!("expected a VttParse error, got {other:?}"),
    }
}

#[test]
fn realistic_autocaption_fixture_parses_header_silence_and_inline_tags() {
    let cues = parse_vtt(include_str!("fixtures/realistic_autocaption.vtt"))
        .expect("realistic auto-caption shape parses");

    assert_eq!(cues.len(), 2);
    assert_eq!(cues[0].start, 0.0);
    assert_eq!(cues[0].end, 16.8);
    assert_eq!(cues[0].text, "[music]");
    assert_eq!(cues[1].start, 16.8);
    assert_eq!(cues[1].end, 20.0);
    assert_eq!(cues[1].text, "hello there");
}

#[test]
fn a_whitespace_only_text_line_followed_by_inline_tags_is_joined_without_a_leading_space() {
    let input = "WEBVTT\n\n\
                 00:00:16.800 --> 00:00:20.000 align:start position:0%\n\
                 \x20\n\
                 hello<00:00:17.000><c> there</c>\n";

    let cues = parse_vtt(input).expect("inline tags are stripped");

    assert_eq!(cues.len(), 1);
    assert_eq!(cues[0].text, "hello there");
    assert!(!cues[0].text.starts_with(' '));
}

#[test]
fn a_whitespace_only_cue_yields_no_cue_and_no_error() {
    let input = "WEBVTT\n\n00:00:01.000 --> 00:00:02.000\n   \n";

    let cues = parse_vtt(input).expect("whitespace-only text is not an error");

    assert!(cues.is_empty());
}

#[test]
fn multi_line_cue_text_is_joined_and_normalised() {
    let input = "WEBVTT\n\n\
                 00:00:01.000 --> 00:00:02.000\n\
                 first   line\n\
                 second\tline\n";

    let cues = parse_vtt(input).expect("multi-line text parses");

    assert_eq!(cues.len(), 1);
    assert_eq!(cues[0].text, "first line second line");
}

#[test]
fn whitespace_only_padding_between_cues_without_a_blank_parses_both() {
    let input = "WEBVTT\n\n\
                 00:00:01.000 --> 00:00:02.000\n\
                 first\n\
                 \x20\x20\x20\n\
                 00:00:03.000 --> 00:00:04.000\n\
                 second\n";

    let cues = parse_vtt(input).expect("whitespace padding must not split a cue");

    assert_eq!(cues.len(), 2);
    assert_eq!(cues[0].text, "first");
    assert_eq!(cues[1].text, "second");
}

#[test]
fn a_truly_empty_line_still_terminates_a_cue() {
    let input = "WEBVTT\n\n\
                 00:00:01.000 --> 00:00:02.000\n\
                 first\n\
                 \n\
                 00:00:03.000 --> 00:00:04.000\n\
                 second\n";

    let cues = parse_vtt(input).expect("empty lines still separate cues");

    assert_eq!(cues.len(), 2);
    assert_eq!(cues[0].text, "first");
    assert_eq!(cues[1].text, "second");
}

#[test]
fn a_header_without_a_trailing_blank_line_still_yields_the_first_cue() {
    let input = "WEBVTT\n00:00:01.000 --> 00:00:02.000\ntext\n";

    let cues = parse_vtt(input).expect("header without a blank line parses");

    assert_eq!(cues.len(), 1);
    assert_eq!(cues[0].text, "text");
}

#[test]
fn a_cue_identifier_before_the_timing_line_belongs_to_the_cue() {
    let input = "WEBVTT\n\n1\n00:00:01.000 --> 00:00:02.500\ntext\n";

    let cues = parse_vtt(input).expect("an identifier line must not split the cue");

    assert_eq!(cues.len(), 1);
    assert_eq!(cues[0].start, 1.0);
    assert_eq!(cues[0].end, 2.5);
    assert_eq!(cues[0].text, "text");
}

#[test]
fn two_lines_before_the_timing_line_report_the_more_than_one_line_error() {
    let input = "WEBVTT\n\n1\n2\n00:00:01.000 --> 00:00:02.000\ntext\n";

    match parse_vtt(input) {
        Err(Error::VttParse { line, reason }) => {
            assert_eq!(line, 3, "the block starts at the first identifier line");
            assert!(
                reason.contains("more than one line before the timing line"),
                "unexpected reason: {reason}"
            );
        }
        other => panic!("expected a VttParse error, got {other:?}"),
    }
}

#[test]
fn whitespace_only_lines_before_the_first_timing_line_do_not_error() {
    let input = "WEBVTT\n\n   \n\n00:00:01.000 --> 00:00:02.000\ntext\n";

    let cues = parse_vtt(input).expect("whitespace padding before a cue is ignored");

    assert_eq!(cues.len(), 1);
    assert_eq!(cues[0].text, "text");
}

#[test]
fn a_malformed_timing_line_reports_its_own_line() {
    let input = "WEBVTT\n\n00:00:01.000 -->\ntext\n";

    assert_eq!(error_line(input), 3);
}

#[test]
fn a_timing_less_block_reports_its_start_line_after_header_and_whitespace() {
    let input = "WEBVTT\n\n   \n\nnot a cue\n";

    assert_eq!(error_line(input), 5);
}

#[test]
fn crlf_input_still_splits_cues_on_empty_lines() {
    let input = "WEBVTT\r\n\r\n\
                 00:00:01.000 --> 00:00:02.000\r\n\
                 first\r\n\
                 \r\n\
                 00:00:03.000 --> 00:00:04.000\r\n\
                 second\r\n";

    let cues = parse_vtt(input).expect("CRLF input parses");

    assert_eq!(cues.len(), 2);
    assert_eq!(cues[0].text, "first");
    assert_eq!(cues[1].text, "second");
}
