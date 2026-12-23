//! Deterministic five-minute fallback windows (decision 10).

mod common;

use common::cues_at;
use readyourvid::segment::{
    OfficialChapter, ProposalContext, Segmentation, SegmentationMode, fallback_segmentation,
};

fn fallback(duration: f64) -> readyourvid::segment::Segmentation {
    let cues = cues_at(&[0.0]);
    let context = ProposalContext {
        cues: &cues,
        duration,
        official: None,
    };
    fallback_segmentation(&context)
}

#[test]
fn below_three_hundred_seconds_yields_one_window() {
    let segmentation = fallback(120.0);

    assert_eq!(segmentation.mode, SegmentationMode::Fallback);
    assert_eq!(segmentation.sections.len(), 1);
    assert_eq!(segmentation.sections[0].title, "Part 1");
    assert_eq!(segmentation.sections[0].start, 0.0);
    assert_eq!(segmentation.sections[0].end, 120.0);
}

#[test]
fn exactly_three_hundred_seconds_yields_one_window() {
    let segmentation = fallback(300.0);

    assert_eq!(segmentation.sections.len(), 1);
    assert_eq!(segmentation.sections[0].start, 0.0);
    assert_eq!(segmentation.sections[0].end, 300.0);
}

#[test]
fn above_three_hundred_seconds_yields_five_minute_windows() {
    let segmentation = fallback(700.0);

    assert_eq!(segmentation.sections.len(), 3);
    let windows: Vec<_> = segmentation
        .sections
        .iter()
        .map(|section| (section.title.as_str(), section.start, section.end))
        .collect();
    assert_eq!(
        windows,
        vec![
            ("Part 1", 0.0, 300.0),
            ("Part 2", 300.0, 600.0),
            ("Part 3", 600.0, 700.0),
        ]
    );
}

#[test]
fn zero_duration_yields_no_windows() {
    let segmentation = fallback(0.0);

    assert_eq!(segmentation.mode, SegmentationMode::Fallback);
    assert!(segmentation.sections.is_empty());
}

fn fallback_with_official(official: &[OfficialChapter], duration: f64) -> Segmentation {
    let cues = cues_at(&[0.0]);
    let context = ProposalContext {
        cues: &cues,
        duration,
        official: Some(official),
    };
    fallback_segmentation(&context)
}

#[test]
fn chaptered_fallback_uses_one_official_chapter_per_section() {
    let official = vec![
        OfficialChapter {
            title: None,
            start: 0.0,
        },
        OfficialChapter {
            title: Some("Intro".to_owned()),
            start: 100.0,
        },
        OfficialChapter {
            title: Some("Body".to_owned()),
            start: 300.0,
        },
    ];

    let segmentation = fallback_with_official(&official, 500.0);

    assert_eq!(segmentation.mode, SegmentationMode::Fallback);
    let windows: Vec<_> = segmentation
        .sections
        .iter()
        .map(|section| (section.title.as_str(), section.start, section.end))
        .collect();
    assert_eq!(
        windows,
        vec![
            ("Part 1", 0.0, 100.0),
            ("Intro", 100.0, 300.0),
            ("Body", 300.0, 500.0)
        ],
        "fallback must keep the official chapters, not invent subchapters"
    );
    for chapter in &official {
        assert!(
            segmentation
                .sections
                .iter()
                .any(|section| (section.start - chapter.start).abs() < f64::EPSILON),
            "official boundary {} must survive",
            chapter.start
        );
    }
}

#[test]
fn chapters_under_thirty_seconds_merge_into_a_valid_structure() {
    let official: Vec<OfficialChapter> = [0.0, 10.0, 20.0, 30.0]
        .into_iter()
        .enumerate()
        .map(|(index, start)| OfficialChapter {
            title: Some(format!("Chapter {}", index + 1)),
            start,
        })
        .collect();

    let segmentation = fallback_with_official(&official, 100.0);

    assert_eq!(segmentation.mode, SegmentationMode::Fallback);
    assert_eq!(segmentation.sections.first().map(|s| s.start), Some(0.0));
    assert_eq!(segmentation.sections.last().map(|s| s.end), Some(100.0));
    assert!(
        segmentation.sections.len() < official.len(),
        "short chapters must be merged"
    );
    for section in &segmentation.sections {
        assert!(
            section.end - section.start >= 30.0,
            "section {section:?} is shorter than 30 seconds"
        );
    }
    for pair in segmentation.sections.windows(2) {
        assert_eq!(pair[0].end, pair[1].start, "sections must stay contiguous");
    }
}

#[test]
fn a_long_chapterless_video_stays_within_thirty_sections() {
    let duration = 200.0 * 60.0;

    let segmentation = fallback(duration);

    assert_eq!(segmentation.mode, SegmentationMode::Fallback);
    assert!(
        segmentation.sections.len() <= 30,
        "got {} sections",
        segmentation.sections.len()
    );
    assert_eq!(segmentation.sections.first().map(|s| s.start), Some(0.0));
    assert_eq!(segmentation.sections.last().map(|s| s.end), Some(duration));
    for pair in segmentation.sections.windows(2) {
        assert_eq!(pair[0].end, pair[1].start, "sections must stay contiguous");
    }
}

#[test]
fn a_video_shorter_than_thirty_seconds_still_yields_one_section() {
    let segmentation = fallback(20.0);

    assert_eq!(segmentation.mode, SegmentationMode::Fallback);
    assert_eq!(segmentation.sections.len(), 1);
    assert_eq!(segmentation.sections[0].start, 0.0);
    assert_eq!(segmentation.sections[0].end, 20.0);
}
