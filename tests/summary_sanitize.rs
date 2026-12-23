//! Summary citation validation: strip malformed and out-of-range links, keep the rest.

use readyourvid::article::{StrippedSummaryLink, Summary, sanitize_summary};

const DURATION: f64 = 300.0;

fn summary(text: &str, points: &[&str]) -> Summary {
    Summary {
        summary: text.to_owned(),
        key_points: points.iter().map(|point| (*point).to_owned()).collect(),
    }
}

#[test]
fn a_malformed_summary_link_is_stripped_and_reported() {
    let mut summary = summary(
        "See [bad](https://youtu.be/x?t=1m30s) here.",
        &["safe point"],
    );

    let stripped = sanitize_summary(&mut summary, DURATION);

    assert_eq!(summary.summary, "See bad here.");
    assert_eq!(
        stripped,
        vec![StrippedSummaryLink {
            location: "summary".to_owned(),
            text: "bad".to_owned(),
        }]
    );
}

#[test]
fn an_out_of_range_key_point_link_is_stripped_and_reported() {
    let mut summary = summary(
        "Intro.",
        &[
            "Point [late](https://youtu.be/x?t=500).",
            "Point [ok](https://youtu.be/x?t=90).",
        ],
    );

    let stripped = sanitize_summary(&mut summary, DURATION);

    assert_eq!(summary.key_points[0], "Point late.");
    assert_eq!(
        summary.key_points[1],
        "Point [ok](https://youtu.be/x?t=90)."
    );
    assert_eq!(
        stripped,
        vec![StrippedSummaryLink {
            location: "key point 1".to_owned(),
            text: "late".to_owned(),
        }]
    );
}

#[test]
fn an_in_range_summary_link_survives() {
    let mut summary = summary("See [ok](https://youtu.be/x?t=90) now.", &["point"]);

    let stripped = sanitize_summary(&mut summary, DURATION);

    assert!(stripped.is_empty());
    assert_eq!(summary.summary, "See [ok](https://youtu.be/x?t=90) now.");
}
