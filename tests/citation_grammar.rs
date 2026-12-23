//! Strict citation grammar and the floored lower bound for out-of-range checks.

use readyourvid::article::{
    LinkSpan, invalid_timestamp_links, out_of_range_links, strip_link_spans, timestamp_links,
};

#[test]
fn accepted_t_parameter_forms_are_citations() {
    let cases = [
        ("question mark", "https://youtu.be/x?t=90", 90),
        ("ampersand", "https://youtu.be/x?a=1&t=90", 90),
        ("fragment", "https://youtu.be/x#t=90", 90),
        ("seconds suffix", "https://youtu.be/x?t=90s", 90),
        ("bare parameter", "t=90", 90),
    ];

    for (name, url, expected) in cases {
        let prose = format!("See [mark]({url}).");
        let links = timestamp_links(&prose);
        assert_eq!(links.len(), 1, "case: {name}");
        assert_eq!(links[0].seconds, expected, "case: {name}");
        assert!(
            invalid_timestamp_links(&prose).is_empty(),
            "case: {name} must not be invalid"
        );
    }
}

#[test]
fn malformed_t_parameter_values_are_not_citations() {
    let cases = [
        ("unit suffix", "https://youtu.be/x?t=1m30s"),
        ("empty value", "https://youtu.be/x?t="),
        ("trailing character", "https://youtu.be/x?t=90x"),
    ];

    for (name, url) in cases {
        let prose = format!("See [mark]({url}).");
        assert!(timestamp_links(&prose).is_empty(), "case: {name}");
        assert_eq!(
            invalid_timestamp_links(&prose).len(),
            1,
            "case: {name} should be reported as an invalid citation"
        );
    }
}

#[test]
fn a_non_citation_query_parameter_is_left_alone() {
    let prose = "See [start only](https://youtu.be/x?start=90).";

    assert!(timestamp_links(prose).is_empty());
    assert!(
        invalid_timestamp_links(prose).is_empty(),
        "`start=` is not a citation attempt and must not be stripped"
    );
}

#[test]
fn stripping_an_invalid_citation_keeps_its_label() {
    let prose = "See [minute mark](https://youtu.be/x?t=1m30s) for detail.";
    let invalid = invalid_timestamp_links(prose);
    let spans: Vec<LinkSpan> = invalid.iter().map(|link| link.span()).collect();

    let stripped = strip_link_spans(prose, &spans);

    assert_eq!(stripped, "See minute mark for detail.");
}

#[test]
fn the_lower_bound_is_floored_to_the_previous_whole_second() {
    let prose = "[a](u?t=99) [b](u?t=100) [c](u?t=199) [d](u?t=200)";
    let links = timestamp_links(prose);

    let out = out_of_range_links(&links, 100.52, 200.0);

    let seconds: Vec<_> = out.iter().map(|link| link.seconds).collect();
    assert_eq!(
        seconds,
        vec![99, 200],
        "t=100 belongs to a section starting at 100.52; the end stays exclusive"
    );
}
