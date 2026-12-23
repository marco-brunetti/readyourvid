//! Model reply extraction: code fences, surrounding prose, bare arrays (decision 25).

use readyourvid::llm::{estimate_tokens, json_text, strip_code_fences};

#[test]
fn code_fences_are_removed() {
    let raw = "```json\n{\"a\":1}\n```";

    assert_eq!(strip_code_fences(raw), "{\"a\":1}");
}

#[test]
fn an_unfenced_reply_is_trimmed_but_otherwise_unchanged() {
    let raw = "  {\"a\":1}  ";

    assert_eq!(strip_code_fences(raw), "{\"a\":1}");
}

#[test]
fn the_outermost_object_is_extracted_from_fences() {
    let raw = "```json\n{\"sections\":[{\"title\":\"A\",\"start\":0}]}\n```";

    assert_eq!(
        json_text(raw),
        "{\"sections\":[{\"title\":\"A\",\"start\":0}]}"
    );
}

#[test]
fn the_outermost_object_is_extracted_from_surrounding_prose() {
    let raw = "Sure, here it is:\n{\"a\":1}\nHope that helps.";

    assert_eq!(json_text(raw), "{\"a\":1}");
}

#[test]
fn a_bare_array_is_extracted() {
    let raw = "[{\"title\":\"A\",\"start\":0},{\"title\":\"B\",\"start\":100}]";

    assert_eq!(json_text(raw), raw);
}

#[test]
fn text_without_json_is_returned_for_the_caller_to_reject() {
    let raw = "this is not JSON at all";

    assert_eq!(json_text(raw), raw);
}

#[test]
fn token_estimate_rounds_characters_up_to_quarters() {
    let cases = [("", 0), ("abc", 1), ("abcd", 1), ("abcde", 2)];

    for (text, expected) in cases {
        assert_eq!(estimate_tokens(text), expected, "text: {text:?}");
    }
}
