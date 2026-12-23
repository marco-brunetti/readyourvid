//! YouTube URL and bare ID normalization (SPEC 6.2 step 1).

use readyourvid::Error;
use readyourvid::youtube::{is_valid_video_id, parse_video_id};

const ID: &str = "testvideo03";

#[test]
fn accepted_url_forms_normalize_to_the_video_id() {
    let cases = [
        ("watch", "https://www.youtube.com/watch?v=testvideo03"),
        (
            "watch with extra query",
            "https://www.youtube.com/watch?v=testvideo03&t=30s",
        ),
        ("short host", "https://youtu.be/testvideo03"),
        ("shorts", "https://www.youtube.com/shorts/testvideo03"),
        ("embed", "https://www.youtube.com/embed/testvideo03"),
        ("live", "https://www.youtube.com/live/testvideo03"),
        ("mobile", "https://m.youtube.com/watch?v=testvideo03"),
        ("music", "https://music.youtube.com/watch?v=testvideo03"),
        ("no scheme", "youtube.com/watch?v=testvideo03"),
        ("bare id", ID),
        ("padded id", "  testvideo03  "),
    ];

    for (name, input) in cases {
        let parsed = parse_video_id(input).unwrap_or_else(|error| panic!("case `{name}`: {error}"));
        assert_eq!(parsed, ID, "case: {name}");
    }
}

#[test]
fn rejected_inputs_return_invalid_video_input() {
    let cases = [
        ("empty", ""),
        ("too short", "abc123"),
        ("foreign host", "https://evil.example/watch?v=testvideo03"),
        (
            "bad watch value",
            "https://www.youtube.com/watch?v=tooshort",
        ),
        (
            "path escape",
            "https://www.youtube.com/shorts/../../etc/passwd",
        ),
        ("invalid id character", "testvideo03!"),
        ("plain garbage", "not a url at all"),
    ];

    for (name, input) in cases {
        let result = parse_video_id(input);
        assert!(
            matches!(result, Err(Error::InvalidVideoInput { .. })),
            "case `{name}` returned {result:?}"
        );
    }
}

#[test]
fn a_timestamp_fragment_after_the_video_id_is_ignored() {
    let parsed = parse_video_id("https://www.youtube.com/watch?v=testvideo03#t=30")
        .expect("fragment does not hide the id");

    assert_eq!(parsed, ID);
}

#[test]
fn valid_video_id_requires_exactly_eleven_allowed_characters() {
    assert!(is_valid_video_id(ID));
    assert!(!is_valid_video_id("testvideo0"));
    assert!(!is_valid_video_id("testvideo03Q"));
    assert!(!is_valid_video_id("testvideo03!"));
}
