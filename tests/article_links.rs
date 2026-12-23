//! Markdown timestamp link detection, range checks, and stripping (decision 17).

use readyourvid::article::{out_of_range_links, strip_timestamp_links, timestamp_links};

#[test]
fn ampersand_t_links_are_detected() {
    let prose = "See [00:01:30](https://www.youtube.com/watch?v=abc&t=90).";

    let links = timestamp_links(prose);

    assert_eq!(links.len(), 1);
    assert_eq!(links[0].text, "00:01:30");
    assert_eq!(links[0].seconds, 90);
}

#[test]
fn question_mark_t_links_are_detected() {
    let prose = "See [intro](https://youtu.be/abc?t=45).";

    let links = timestamp_links(prose);

    assert_eq!(links.len(), 1);
    assert_eq!(links[0].seconds, 45);
}

#[test]
fn t_parameter_with_seconds_suffix_is_detected() {
    let prose = "See [a](https://youtu.be/abc?t=90s).";

    let links = timestamp_links(prose);

    assert_eq!(links.len(), 1);
    assert_eq!(links[0].seconds, 90);
}

#[test]
fn t_parameter_after_other_query_values_is_detected() {
    let prose = "See [a](https://youtu.be/abc?foo=1&t=120).";

    let links = timestamp_links(prose);

    assert_eq!(links.len(), 1);
    assert_eq!(links[0].seconds, 120);
}

#[test]
fn links_without_a_t_parameter_are_ignored() {
    let prose = "See [a](https://example.com/page) and [b](https://youtu.be/abc).";

    assert!(timestamp_links(prose).is_empty());
}

#[test]
fn multiple_links_are_found_in_order() {
    let prose = "See [first](u?t=10) and [second](u?t=99).";

    let links = timestamp_links(prose);

    assert_eq!(links.len(), 2);
    assert_eq!(links[0].text, "first");
    assert_eq!(links[0].seconds, 10);
    assert_eq!(links[1].text, "second");
    assert_eq!(links[1].seconds, 99);
}

#[test]
fn seconds_equal_to_start_are_in_range_and_end_is_exclusive() {
    let prose = "[a](u?t=60) [b](u?t=90) [c](u?t=179) [d](u?t=180)";
    let links = timestamp_links(prose);

    let out = out_of_range_links(&links, 90.0, 180.0);

    let seconds: Vec<_> = out.iter().map(|link| link.seconds).collect();
    assert_eq!(seconds, vec![60, 180]);
}

#[test]
fn stripping_replaces_only_the_bad_links_with_their_labels() {
    let prose = "[bad](u?t=60) [good](u?t=90) [bad2](u?t=180)";
    let links = timestamp_links(prose);
    let out = out_of_range_links(&links, 90.0, 180.0);

    let stripped = strip_timestamp_links(prose, &out);

    assert_eq!(stripped, "bad [good](u?t=90) bad2");
}

#[test]
fn stripping_every_link_keeps_the_surrounding_prose() {
    let prose = "Start [one](u?t=1) middle [two](u?t=2) end.";
    let links = timestamp_links(prose);

    let stripped = strip_timestamp_links(prose, &links);

    assert_eq!(stripped, "Start one middle two end.");
}
