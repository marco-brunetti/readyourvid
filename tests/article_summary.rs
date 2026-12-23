//! Summary reply parsing (decision 16).

use readyourvid::article::parse_summary;

#[test]
fn fenced_summary_json_is_parsed() {
    let raw = "```json\n{\"summary\":\"A short summary.\",\"key_points\":[\"one\",\"two\"]}\n```";

    let summary = parse_summary(raw).expect("fenced JSON parses");

    assert_eq!(summary.summary, "A short summary.");
    assert_eq!(summary.key_points, vec!["one", "two"]);
}

#[test]
fn summary_json_surrounded_by_prose_is_parsed() {
    let raw = "Here you go:\n{\"summary\":\"S\",\"key_points\":[\"a\"]}\nDone.";

    let summary = parse_summary(raw).expect("prose-wrapped JSON parses");

    assert_eq!(summary.summary, "S");
    assert_eq!(summary.key_points, vec!["a"]);
}

#[test]
fn summary_and_key_points_are_trimmed_and_empty_points_dropped() {
    let raw = "{\"summary\":\"  S  \",\"key_points\":[\" a \",\"\",\"  \",\" b \"]}";

    let summary = parse_summary(raw).expect("empty points are filtered");

    assert_eq!(summary.summary, "S");
    assert_eq!(summary.key_points, vec!["a", "b"]);
}

#[test]
fn a_bare_array_is_not_a_summary() {
    let raw = "[{\"summary\":\"S\",\"key_points\":[\"a\"]}]";

    let error = parse_summary(raw).expect_err("an array is not a summary object");

    assert!(
        error.contains("could not parse summary JSON"),
        "unexpected error: {error}"
    );
}

#[test]
fn missing_summary_field_is_rejected() {
    let raw = "{\"key_points\":[\"a\"]}";

    let error = parse_summary(raw).expect_err("missing summary is rejected");

    assert!(
        error.contains("could not parse summary JSON"),
        "unexpected error: {error}"
    );
}

#[test]
fn missing_key_points_field_is_rejected() {
    let raw = "{\"summary\":\"S\"}";

    let error = parse_summary(raw).expect_err("missing key points is rejected");

    assert!(
        error.contains("could not parse summary JSON"),
        "unexpected error: {error}"
    );
}

#[test]
fn wrong_key_points_type_is_rejected() {
    let raw = "{\"summary\":\"S\",\"key_points\":\"a\"}";

    let error = parse_summary(raw).expect_err("a string is not a list of points");

    assert!(
        error.contains("could not parse summary JSON"),
        "unexpected error: {error}"
    );
}

#[test]
fn empty_summary_is_rejected() {
    let raw = "{\"summary\":\"   \",\"key_points\":[\"a\"]}";

    let error = parse_summary(raw).expect_err("blank summary is rejected");

    assert_eq!(error, "the summary is empty");
}

#[test]
fn a_summary_with_no_key_points_is_rejected() {
    let raw = "{\"summary\":\"S\",\"key_points\":[\"\",\"  \"]}";

    let error = parse_summary(raw).expect_err("empty points are rejected");

    assert_eq!(error, "the reply has no key points");
}
