//! Proposal parsing and validation for `segment` (decisions 8 and 9).

mod common;

use common::cues_at;
use readyourvid::segment::{OfficialChapter, ProposalContext, SegmentationMode, validate_proposal};
use serde_json::json;

fn two_section_raw(first_start: &str, second_start: &str) -> String {
    format!(
        "{{\"sections\":[{{\"title\":\"A\",\"start\":{first_start}}},\
         {{\"title\":\"B\",\"start\":{second_start}}}]}}"
    )
}

fn pure_context(cues: &[readyourvid::transcript::Cue], duration: f64) -> ProposalContext<'_> {
    ProposalContext {
        cues,
        duration,
        official: None,
    }
}

#[test]
fn valid_official_skeleton_is_accepted_and_keeps_titles() {
    let cues = cues_at(&[0.0, 100.0]);
    let official = vec![
        OfficialChapter {
            title: Some("Intro".to_owned()),
            start: 0.0,
        },
        OfficialChapter {
            title: Some("Body".to_owned()),
            start: 100.0,
        },
    ];
    let context = ProposalContext {
        cues: &cues,
        duration: 300.0,
        official: Some(&official),
    };
    let raw = json!({
        "sections": [
            { "title": "Intro", "start": 0 },
            { "title": "Body", "start": 100 }
        ]
    })
    .to_string();

    let segmentation = validate_proposal(&raw, &context).expect("official skeleton is valid");

    assert_eq!(segmentation.mode, SegmentationMode::Official);
    assert_eq!(segmentation.sections.len(), 2);
    assert_eq!(segmentation.sections[0].start, 0.0);
    assert_eq!(segmentation.sections[1].start, 100.0);
    assert_eq!(segmentation.sections[1].end, 300.0);
}

#[test]
fn subchapter_inserted_inside_a_chapter_is_accepted() {
    let cues = cues_at(&[0.0, 50.0, 100.0]);
    let official = vec![
        OfficialChapter {
            title: Some("Intro".to_owned()),
            start: 0.0,
        },
        OfficialChapter {
            title: Some("Body".to_owned()),
            start: 100.0,
        },
    ];
    let context = ProposalContext {
        cues: &cues,
        duration: 300.0,
        official: Some(&official),
    };
    let raw = json!({
        "sections": [
            { "title": "Intro", "start": 0 },
            { "title": "Middle", "start": 50 },
            { "title": "Body", "start": 100 }
        ]
    })
    .to_string();

    let segmentation = validate_proposal(&raw, &context).expect("inserted subchapter is valid");

    assert_eq!(segmentation.sections.len(), 3);
    assert_eq!(segmentation.sections[1].title, "Middle");
    assert_eq!(segmentation.sections[1].start, 50.0);
    assert_eq!(segmentation.sections[1].end, 100.0);
}

#[test]
fn renamed_official_chapter_is_rejected() {
    let cues = cues_at(&[0.0, 100.0]);
    let official = vec![
        OfficialChapter {
            title: Some("Intro".to_owned()),
            start: 0.0,
        },
        OfficialChapter {
            title: Some("Body".to_owned()),
            start: 100.0,
        },
    ];
    let context = ProposalContext {
        cues: &cues,
        duration: 300.0,
        official: Some(&official),
    };
    let raw = json!({
        "sections": [
            { "title": "Intro", "start": 0 },
            { "title": "Not Body", "start": 100 }
        ]
    })
    .to_string();

    let rejection = validate_proposal(&raw, &context).expect_err("rename is rejected");

    assert!(
        rejection.reason.contains("renamed"),
        "unexpected reason: {rejection}"
    );
}

#[test]
fn dropped_official_boundary_is_rejected() {
    let cues = cues_at(&[0.0, 150.0]);
    let official = vec![
        OfficialChapter {
            title: Some("Intro".to_owned()),
            start: 0.0,
        },
        OfficialChapter {
            title: Some("Body".to_owned()),
            start: 100.0,
        },
    ];
    let context = ProposalContext {
        cues: &cues,
        duration: 300.0,
        official: Some(&official),
    };
    let raw = json!({
        "sections": [
            { "title": "Intro", "start": 0 },
            { "title": "Body", "start": 150 }
        ]
    })
    .to_string();

    let rejection = validate_proposal(&raw, &context).expect_err("dropped boundary is rejected");

    assert!(
        rejection.reason.contains("moved or dropped"),
        "unexpected reason: {rejection}"
    );
}

#[test]
fn merged_official_chapters_are_rejected() {
    let cues = cues_at(&[0.0, 100.0, 200.0]);
    let official = vec![
        OfficialChapter {
            title: Some("A".to_owned()),
            start: 0.0,
        },
        OfficialChapter {
            title: Some("B".to_owned()),
            start: 100.0,
        },
        OfficialChapter {
            title: Some("C".to_owned()),
            start: 200.0,
        },
    ];
    let context = ProposalContext {
        cues: &cues,
        duration: 300.0,
        official: Some(&official),
    };
    let raw = json!({
        "sections": [
            { "title": "A", "start": 0 },
            { "title": "C", "start": 200 }
        ]
    })
    .to_string();

    let rejection = validate_proposal(&raw, &context).expect_err("merged chapters are rejected");

    assert!(
        rejection.reason.contains("moved or dropped"),
        "unexpected reason: {rejection}"
    );
}

#[test]
fn start_outside_any_chapter_is_rejected() {
    let cues = cues_at(&[0.0, 100.0, 300.0]);
    let official = vec![
        OfficialChapter {
            title: Some("A".to_owned()),
            start: 0.0,
        },
        OfficialChapter {
            title: Some("B".to_owned()),
            start: 100.0,
        },
    ];
    let context = ProposalContext {
        cues: &cues,
        duration: 300.0,
        official: Some(&official),
    };
    let raw = json!({
        "sections": [
            { "title": "A", "start": 0 },
            { "title": "B", "start": 100 },
            { "title": "End", "start": 300 }
        ]
    })
    .to_string();

    let rejection = validate_proposal(&raw, &context).expect_err("outside start is rejected");

    assert!(
        rejection.reason.contains("outside an official chapter"),
        "unexpected reason: {rejection}"
    );
}

#[test]
fn non_ascending_starts_are_rejected() {
    let cues = cues_at(&[0.0, 100.0, 200.0]);
    let context = pure_context(&cues, 300.0);
    let raw = json!({
        "sections": [
            { "title": "A", "start": 0 },
            { "title": "B", "start": 200 },
            { "title": "C", "start": 100 }
        ]
    })
    .to_string();

    let rejection = validate_proposal(&raw, &context).expect_err("non-ascending is rejected");

    assert!(
        rejection.reason.contains("not strictly ascending"),
        "unexpected reason: {rejection}"
    );
}

#[test]
fn equal_snapped_starts_are_rejected() {
    let cues = cues_at(&[0.0, 10.0, 100.0]);
    let context = pure_context(&cues, 300.0);
    let raw = json!({
        "sections": [
            { "title": "A", "start": 0 },
            { "title": "B", "start": 4 },
            { "title": "C", "start": 100 }
        ]
    })
    .to_string();

    let rejection = validate_proposal(&raw, &context).expect_err("equal snapped starts rejected");

    assert!(
        rejection.reason.contains("not strictly ascending"),
        "unexpected reason: {rejection}"
    );
}

#[test]
fn section_shorter_than_thirty_seconds_is_rejected() {
    let cues = cues_at(&[0.0, 10.0, 100.0]);
    let context = pure_context(&cues, 300.0);
    let raw = json!({
        "sections": [
            { "title": "A", "start": 0 },
            { "title": "B", "start": 10 },
            { "title": "C", "start": 100 }
        ]
    })
    .to_string();

    let rejection = validate_proposal(&raw, &context).expect_err("short section is rejected");

    assert!(
        rejection.reason.contains("minimum is 30"),
        "unexpected reason: {rejection}"
    );
}

#[test]
fn a_single_section_is_rejected() {
    let cues = cues_at(&[0.0]);
    let context = pure_context(&cues, 300.0);
    let raw = json!({ "sections": [{ "title": "Only", "start": 0 }] }).to_string();

    let rejection = validate_proposal(&raw, &context).expect_err("one section is rejected");

    assert!(
        rejection.reason.contains("expected between 2 and 30"),
        "unexpected reason: {rejection}"
    );
}

#[test]
fn thirty_one_sections_are_rejected() {
    let cues = cues_at(&[0.0]);
    let context = pure_context(&cues, 10_000.0);
    let sections: Vec<_> = (0..31)
        .map(|index| json!({ "title": format!("Part {index}"), "start": index * 10 }))
        .collect();
    let raw = json!({ "sections": sections }).to_string();

    let rejection = validate_proposal(&raw, &context).expect_err("31 sections is rejected");

    assert!(
        rejection.reason.contains("expected between 2 and 30"),
        "unexpected reason: {rejection}"
    );
}

#[test]
fn fenced_json_is_accepted() {
    let cues = cues_at(&[0.0, 100.0]);
    let context = pure_context(&cues, 300.0);
    let raw = "```json\n{\"sections\":[{\"title\":\"A\",\"start\":0},\
               {\"title\":\"B\",\"start\":100}]}\n```"
        .to_owned();

    let segmentation = validate_proposal(&raw, &context).expect("fenced JSON is accepted");
    assert_eq!(segmentation.sections.len(), 2);
}

#[test]
fn json_surrounded_by_prose_is_accepted() {
    let cues = cues_at(&[0.0, 100.0]);
    let context = pure_context(&cues, 300.0);
    let raw = format!(
        "Here is the structure:\n{}\nThat is all.",
        two_section_raw("0", "100")
    );

    let segmentation = validate_proposal(&raw, &context).expect("prose-wrapped JSON is accepted");
    assert_eq!(segmentation.sections.len(), 2);
}

#[test]
fn bare_array_is_accepted() {
    let cues = cues_at(&[0.0, 100.0]);
    let context = pure_context(&cues, 300.0);
    let raw = json!([{ "title": "A", "start": 0 }, { "title": "B", "start": 100 }]).to_string();

    let segmentation = validate_proposal(&raw, &context).expect("bare array is accepted");
    assert_eq!(segmentation.sections.len(), 2);
}

#[test]
fn numeric_string_starts_are_accepted() {
    let cues = cues_at(&[0.0, 100.0]);
    let context = pure_context(&cues, 300.0);
    let raw = two_section_raw("\"0\"", "\"100\"");

    let segmentation = validate_proposal(&raw, &context).expect("numeric strings are accepted");
    assert_eq!(segmentation.sections[1].start, 100.0);
}

#[test]
fn clock_string_starts_are_accepted() {
    let cues = cues_at(&[0.0, 100.0]);
    let context = pure_context(&cues, 300.0);
    let raw = two_section_raw("\"00:00:00\"", "\"00:01:40\"");

    let segmentation = validate_proposal(&raw, &context).expect("HH:MM:SS starts are accepted");
    assert_eq!(segmentation.sections[1].start, 100.0);
}

#[test]
fn extra_fields_are_ignored() {
    let cues = cues_at(&[0.0, 100.0]);
    let context = pure_context(&cues, 300.0);
    let raw = json!({
        "sections": [
            { "title": "A", "start": 0, "note": "ignore me" },
            { "title": "B", "start": 100, "confidence": 0.9 }
        ]
    })
    .to_string();

    let segmentation = validate_proposal(&raw, &context).expect("extra fields are ignored");
    assert_eq!(segmentation.sections.len(), 2);
}

#[test]
fn non_numeric_start_is_rejected() {
    let cues = cues_at(&[0.0, 100.0]);
    let context = pure_context(&cues, 300.0);
    let raw = two_section_raw("0", "\"soon\"");

    let rejection = validate_proposal(&raw, &context).expect_err("bad start is rejected");

    assert!(
        rejection.reason.contains("could not read `sections`"),
        "unexpected reason: {rejection}"
    );
}
