//! Official chapter normalization and synthetic filtering (decisions 6 and 8).

mod common;

use common::{chapter, cues_at, video_info};
use readyourvid::segment::{
    ProposalContext, SegmentationMode, is_synthetic_chapter_title, official_chapters,
    official_segmentation,
};

#[test]
fn synthetic_untitled_chapters_are_filtered_out() {
    let mut info = video_info("testvideo03");
    info.chapters = Some(vec![
        chapter(0.0, Some("<Untitled Chapter 1>")),
        chapter(100.0, Some("Intro")),
        chapter(200.0, Some("Body")),
    ]);

    let official = official_chapters(&info, 300.0).expect("two real chapters remain");

    let titles: Vec<_> = official.iter().map(|c| c.title.as_deref()).collect();
    assert_eq!(titles, vec![None, Some("Intro"), Some("Body")]);
    assert_eq!(official[1].start, 100.0);
    assert_eq!(official[2].start, 200.0);
}

#[test]
fn fewer_than_two_real_chapters_returns_none() {
    let mut info = video_info("testvideo03");
    info.chapters = Some(vec![chapter(0.0, Some("Only chapter"))]);

    assert_eq!(official_chapters(&info, 300.0), None);
}

#[test]
fn no_chapters_in_metadata_returns_none() {
    let info = video_info("testvideo03");

    assert_eq!(official_chapters(&info, 300.0), None);
}

#[test]
fn first_real_chapter_not_at_zero_gets_a_synthetic_start() {
    let mut info = video_info("testvideo03");
    info.chapters = Some(vec![
        chapter(120.0, Some("Intro")),
        chapter(240.0, Some("Body")),
    ]);

    let official = official_chapters(&info, 600.0).expect("two real chapters");

    assert_eq!(official.len(), 3);
    assert_eq!(official[0].start, 0.0);
    assert_eq!(official[0].title, None);
    assert_eq!(official[1].start, 120.0);
}

#[test]
fn chapters_starting_at_or_after_duration_are_dropped() {
    let mut info = video_info("testvideo03");
    info.chapters = Some(vec![
        chapter(0.0, Some("Intro")),
        chapter(700.0, Some("Late")),
    ]);

    let official = official_chapters(&info, 600.0);

    assert_eq!(official, None);
}

#[test]
fn synthetic_title_detection_matches_only_untitled_chapter_numbers() {
    let cases = [
        ("<Untitled Chapter 1>", true),
        ("<Untitled Chapter 42>", true),
        ("<Untitled Chapter >", false),
        ("<Untitled Chapter x>", false),
        ("Untitled Chapter 1", false),
        ("Intro", false),
    ];

    for (title, expected) in cases {
        assert_eq!(
            is_synthetic_chapter_title(title),
            expected,
            "title: {title}"
        );
    }
}

#[test]
fn official_segmentation_uses_two_real_chapters_without_a_model() {
    let mut info = video_info("testvideo03");
    info.chapters = Some(vec![
        chapter(0.0, Some("Intro")),
        chapter(100.0, Some("Body")),
    ]);
    let official = official_chapters(&info, 200.0).expect("two real chapters remain");
    let cues = cues_at(&[0.0, 100.0]);
    let context = ProposalContext {
        cues: &cues,
        duration: 200.0,
        official: Some(&official),
    };

    let segmentation = official_segmentation(&context).expect("official chapters are enough");

    assert_eq!(segmentation.mode, SegmentationMode::Official);
    let windows: Vec<_> = segmentation
        .sections
        .iter()
        .map(|section| (section.title.as_str(), section.start, section.end))
        .collect();
    assert_eq!(windows, vec![("Intro", 0.0, 100.0), ("Body", 100.0, 200.0)]);
}

#[test]
fn official_segmentation_returns_none_when_only_synthetic_chapters_exist() {
    let mut info = video_info("testvideo03");
    info.chapters = Some(vec![
        chapter(0.0, Some("<Untitled Chapter 1>")),
        chapter(100.0, Some("<Untitled Chapter 2>")),
    ]);
    let official = official_chapters(&info, 200.0);
    assert_eq!(official, None, "synthetic chapters are filtered out");
    let cues = cues_at(&[0.0]);
    let context = ProposalContext {
        cues: &cues,
        duration: 200.0,
        official: official.as_deref(),
    };

    assert_eq!(official_segmentation(&context), None);
}

#[test]
fn official_segmentation_returns_none_for_a_single_chapter() {
    let mut info = video_info("testvideo03");
    info.chapters = Some(vec![chapter(0.0, Some("Only chapter"))]);
    let official = official_chapters(&info, 200.0);
    assert_eq!(official, None, "a single chapter is not enough");
    let cues = cues_at(&[0.0]);
    let context = ProposalContext {
        cues: &cues,
        duration: 200.0,
        official: official.as_deref(),
    };

    assert_eq!(official_segmentation(&context), None);
}
