//! Chapter structure for the article: official skeleton, model proposal, validation, fallback.
//!
//! Decisions 5 to 10. Official chapters are an immutable skeleton: the model may add section
//! starts only strictly inside a chapter and must keep every official start and title. A
//! proposal that is not ascending, overlaps, has a section under 30 seconds, or falls outside 2
//! to 30 sections is rejected. The pipeline retries once and otherwise falls back to five-minute
//! windows.

use std::fmt;

use serde::de::{self, Visitor};
use serde::{Deserialize, Serialize};

use crate::prompts;
use crate::transcript::{Cue, format_timestamp, render_transcript, transcript_line};
use crate::youtube::VideoInfo;

pub const MIN_SECTIONS: usize = 2;
pub const MAX_SECTIONS: usize = 30;
pub const MIN_SECTION_SECONDS: f64 = 30.0;
pub const FALLBACK_WINDOW_SECONDS: f64 = 300.0;

const START_TOLERANCE: f64 = 0.001;

/// One final article section in seconds.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Section {
    pub title: String,
    pub start: f64,
    pub end: f64,
}

/// How the final structure was produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SegmentationMode {
    Official,
    Proposed,
    Fallback,
}

impl SegmentationMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Official => "official",
            Self::Proposed => "proposed",
            Self::Fallback => "fallback",
        }
    }
}

/// Validated sections plus their provenance.
#[derive(Debug, Clone, PartialEq)]
pub struct Segmentation {
    pub sections: Vec<Section>,
    pub mode: SegmentationMode,
}

/// One official chapter. `title` is `None` for a synthetic start we prepend at 0.
#[derive(Debug, Clone, PartialEq)]
pub struct OfficialChapter {
    pub title: Option<String>,
    pub start: f64,
}

/// Why a model proposal was rejected. The reason is safe to send back to the model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposalRejection {
    pub reason: String,
}

impl ProposalRejection {
    pub fn new(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
        }
    }
}

impl fmt::Display for ProposalRejection {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.reason)
    }
}

impl std::error::Error for ProposalRejection {}

/// Everything validation needs about the transcript and official chapters.
#[derive(Debug, Clone, Copy)]
pub struct ProposalContext<'a> {
    pub cues: &'a [Cue],
    pub duration: f64,
    pub official: Option<&'a [OfficialChapter]>,
}

/// Read real chapters from metadata, filter synthetic ones, and normalize the skeleton to 0.
pub fn official_chapters(info: &VideoInfo, duration: f64) -> Option<Vec<OfficialChapter>> {
    let chapters = info.chapters.as_ref()?;
    let mut official: Vec<OfficialChapter> = chapters
        .iter()
        .filter(|chapter| {
            chapter.start_time.is_finite()
                && chapter.start_time >= 0.0
                && chapter.start_time < duration
        })
        .filter(|chapter| {
            chapter
                .title
                .as_deref()
                .is_none_or(|title| !is_synthetic_chapter_title(title))
        })
        .map(|chapter| OfficialChapter {
            title: chapter
                .title
                .as_deref()
                .map(str::trim)
                .filter(|title| !title.is_empty())
                .map(str::to_owned),
            start: chapter.start_time,
        })
        .collect();

    official.sort_by(|left, right| {
        left.start
            .partial_cmp(&right.start)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    official.dedup_by(|left, right| (left.start - right.start).abs() < START_TOLERANCE);

    // Decision 5 by design: a single real chapter cannot form a useful skeleton, so it is
    // treated as chapterless and the model may propose the whole structure.
    if official.len() < MIN_SECTIONS {
        return None;
    }
    if official[0].start > START_TOLERANCE {
        official.insert(
            0,
            OfficialChapter {
                title: None,
                start: 0.0,
            },
        );
    }
    Some(official)
}

/// True for yt-dlp's `<Untitled Chapter N>` placeholder entries (decision 6).
pub fn is_synthetic_chapter_title(title: &str) -> bool {
    let trimmed = title.trim();
    let Some(rest) = trimmed.strip_prefix("<Untitled Chapter ") else {
        return false;
    };
    let Some(number) = rest.strip_suffix('>') else {
        return false;
    };
    !number.is_empty() && number.chars().all(|character| character.is_ascii_digit())
}

/// Build the proposal prompt, naming the article language and optionally appending the rejection
/// from the first attempt.
pub fn build_proposal_prompt(
    title: &str,
    language: &str,
    context: &ProposalContext<'_>,
    rejection: Option<&str>,
) -> String {
    let mut prompt = String::from(prompts::CHAPTERS);
    prompt.push_str("\n\nVIDEO TITLE: ");
    prompt.push_str(title);
    prompt.push_str(&format!(
        "\nVIDEO DURATION: {} ({} seconds)",
        format_timestamp(context.duration),
        context.duration.round() as u64
    ));
    prompt.push_str("\nARTICLE LANGUAGE: ");
    prompt.push_str(language);

    match context.official {
        Some(chapters) => {
            prompt.push_str("\n\nOFFICIAL CHAPTERS (immutable):");
            for chapter in chapters {
                prompt.push_str(&format!(
                    "\n- {} {}",
                    format_timestamp(chapter.start),
                    chapter.title.as_deref().unwrap_or("(untitled)")
                ));
            }
        }
        None => prompt.push_str(
            "\n\nOFFICIAL CHAPTERS: none. Propose the whole structure from the transcript.",
        ),
    }

    prompt.push_str("\n\nTRANSCRIPT:\n");
    prompt.push_str(&render_transcript(context.cues));

    if let Some(reason) = rejection {
        prompt.push_str("\n\nYour previous reply was rejected: ");
        prompt.push_str(reason);
        prompt.push_str("\nReply again with a corrected JSON object only.");
    }
    prompt
}

/// Parse and validate a model proposal, snapping starts to cue boundaries.
pub fn validate_proposal(
    raw: &str,
    context: &ProposalContext<'_>,
) -> Result<Segmentation, ProposalRejection> {
    let json = crate::llm::json_text(raw);
    let document: serde_json::Value = serde_json::from_str(json).map_err(|error| {
        ProposalRejection::new(format!("could not parse proposal JSON: {error}"))
    })?;
    let sections_value = match document {
        serde_json::Value::Array(sections) => serde_json::Value::Array(sections),
        serde_json::Value::Object(mut object) => object
            .remove("sections")
            .ok_or_else(|| ProposalRejection::new("proposal JSON has no `sections` array"))?,
        _ => {
            return Err(ProposalRejection::new(
                "proposal JSON must be an object with `sections` or a bare array",
            ));
        }
    };
    let proposed: Vec<RawSection> = serde_json::from_value(sections_value)
        .map_err(|error| ProposalRejection::new(format!("could not read `sections`: {error}")))?;

    if !(MIN_SECTIONS..=MAX_SECTIONS).contains(&proposed.len()) {
        return Err(ProposalRejection::new(format!(
            "found {} section(s); expected between {MIN_SECTIONS} and {MAX_SECTIONS}",
            proposed.len()
        )));
    }

    let mut titles = Vec::with_capacity(proposed.len());
    let mut starts = Vec::with_capacity(proposed.len());
    for (index, section) in proposed.into_iter().enumerate() {
        let title = section.title.trim().to_owned();
        if title.is_empty() {
            return Err(ProposalRejection::new(format!(
                "section {} has an empty title",
                index + 1
            )));
        }
        titles.push(title);
        starts.push(snap_start(section.start.0, context));
    }
    if let Some(first) = starts.first_mut() {
        *first = 0.0;
    }

    if let Some(official) = context.official {
        validate_official_boundaries(&starts, &titles, official, context.duration)?;
    }
    validate_order(&starts, context.duration)?;

    let sections = build_sections(titles, &starts, context.duration);
    let mode = if context.official.is_some() {
        SegmentationMode::Official
    } else {
        SegmentationMode::Proposed
    };
    Ok(Segmentation { sections, mode })
}

/// Use the official chapters directly as sections, with no model call.
///
/// Returns `None` for a chapterless video or fewer than [`MIN_SECTIONS`] real chapters, so the
/// caller falls back to a proposal. When it returns `Some`, the official starts and titles are the
/// final structure; short and excess chapters are merged exactly as the fallback path does.
pub fn official_segmentation(context: &ProposalContext<'_>) -> Option<Segmentation> {
    let official = context.official?;
    // The contract holds for any caller: too few chapters cannot form a skeleton, so the caller
    // falls back to a proposal even when it did not pre-filter the chapters itself.
    if official.len() < MIN_SECTIONS {
        return None;
    }
    Some(Segmentation {
        sections: official_fallback_sections(official, context.duration),
        mode: SegmentationMode::Official,
    })
}

/// Fallback structure when the proposal is rejected twice.
///
/// Decision 5 and the user decision on 2026-12-07: on a chaptered video, fall back to the
/// official chapters themselves, one section per chapter with no subchapters. Five-minute
/// windows remain the fallback only for chapterless videos. Both paths merge adjacent sections
/// until the 30-second minimum and 30-section maximum hold.
pub fn fallback_segmentation(context: &ProposalContext<'_>) -> Segmentation {
    let sections = match context.official {
        Some(official) => official_fallback_sections(official, context.duration),
        None => window_fallback_sections(context.duration),
    };

    Segmentation {
        sections,
        mode: SegmentationMode::Fallback,
    }
}

fn official_fallback_sections(official: &[OfficialChapter], duration: f64) -> Vec<Section> {
    let mut sections: Vec<Section> = official
        .iter()
        .enumerate()
        .map(|(index, chapter)| Section {
            title: chapter
                .title
                .clone()
                .unwrap_or_else(|| format!("Part {}", index + 1)),
            start: chapter.start,
            end: official.get(index + 1).map_or(duration, |next| next.start),
        })
        .collect();

    merge_short_sections(&mut sections);
    merge_excess_sections(&mut sections);
    sections
}

fn window_fallback_sections(duration: f64) -> Vec<Section> {
    // Widen the window so a long video still fits the 30-section cap without truncation.
    let window = (duration / MAX_SECTIONS as f64)
        .ceil()
        .max(FALLBACK_WINDOW_SECONDS);
    let mut sections = Vec::new();
    let mut start = 0.0;
    let mut index = 1;

    while start < duration {
        let end = (start + window).min(duration);
        if end > start {
            sections.push(Section {
                title: format!("Part {index}"),
                start,
                end,
            });
        }
        start = end;
        index += 1;
    }

    merge_short_sections(&mut sections);
    merge_excess_sections(&mut sections);
    sections
}

fn merge_short_sections(sections: &mut Vec<Section>) {
    let mut index = 0;
    while index < sections.len() {
        let duration = sections[index].end - sections[index].start;
        if duration >= MIN_SECTION_SECONDS {
            index += 1;
            continue;
        }

        if index + 1 < sections.len() {
            let next = sections.remove(index + 1);
            merge_sections(&mut sections[index], &next);
            continue;
        }
        if index > 0 {
            let last = sections.remove(index);
            merge_sections(&mut sections[index - 1], &last);
            index -= 1;
            continue;
        }
        break;
    }
}

fn merge_excess_sections(sections: &mut Vec<Section>) {
    while sections.len() > MAX_SECTIONS {
        let mut best_index = 0;
        let mut best_combined = f64::INFINITY;

        for index in 0..sections.len() - 1 {
            let combined = sections[index + 1].end - sections[index].start;
            if combined < best_combined {
                best_combined = combined;
                best_index = index;
            }
        }

        let right = sections.remove(best_index + 1);
        merge_sections(&mut sections[best_index], &right);
    }
}

fn merge_sections(left: &mut Section, right: &Section) {
    left.end = right.end;
    left.title = combine_titles(&left.title, &right.title);
}

fn combine_titles(left: &str, right: &str) -> String {
    if left.is_empty() {
        return right.to_owned();
    }
    if right.is_empty() || left == right {
        return left.to_owned();
    }
    format!("{left} / {right}")
}

/// Transcript lines that begin inside `section`, as `[hh:mm:ss] text`.
pub fn section_transcript(cues: &[Cue], section: &Section) -> String {
    cues.iter()
        .filter(|cue| !cue.is_empty())
        .filter(|cue| cue.start >= section.start && cue.start < section.end)
        .map(transcript_line)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Video duration from metadata, falling back to the last cue end.
pub fn resolve_duration(info: &VideoInfo, cues: &[Cue]) -> Option<f64> {
    if let Some(duration) = info
        .duration
        .filter(|value| value.is_finite() && *value > 0.0)
    {
        return Some(duration);
    }
    cues.iter()
        .map(|cue| cue.end)
        .filter(|end| end.is_finite() && *end > 0.0)
        .reduce(f64::max)
}

fn snap_start(value: f64, context: &ProposalContext<'_>) -> f64 {
    if let Some(official) = context.official
        && let Some(chapter) = official
            .iter()
            .find(|chapter| (chapter.start - value).abs() < START_TOLERANCE)
    {
        return chapter.start;
    }

    context
        .cues
        .iter()
        .map(|cue| cue.start)
        .filter(|start| start.is_finite() && *start >= 0.0)
        .min_by(|left, right| {
            (*left - value)
                .abs()
                .partial_cmp(&(*right - value).abs())
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .unwrap_or(0.0)
}

fn validate_official_boundaries(
    starts: &[f64],
    titles: &[String],
    official: &[OfficialChapter],
    duration: f64,
) -> Result<(), ProposalRejection> {
    for chapter in official {
        let Some(index) = starts
            .iter()
            .position(|start| (*start - chapter.start).abs() < START_TOLERANCE)
        else {
            return Err(ProposalRejection::new(format!(
                "official chapter at {} was moved or dropped",
                format_timestamp(chapter.start)
            )));
        };
        if let Some(expected) = &chapter.title
            && titles[index].as_str() != expected.as_str()
        {
            return Err(ProposalRejection::new(format!(
                "official chapter at {} was renamed from `{expected}` to `{}`",
                format_timestamp(chapter.start),
                titles[index]
            )));
        }
    }

    for start in starts {
        if official
            .iter()
            .any(|chapter| (chapter.start - start).abs() < START_TOLERANCE)
        {
            continue;
        }
        let is_inside = official.windows(2).any(|pair| {
            *start > pair[0].start + START_TOLERANCE && *start < pair[1].start - START_TOLERANCE
        }) || official
            .last()
            .is_some_and(|last| *start > last.start + START_TOLERANCE && *start < duration);
        if !is_inside {
            return Err(ProposalRejection::new(format!(
                "section start {} falls outside an official chapter; insert starts only inside a chapter",
                format_timestamp(*start)
            )));
        }
    }
    Ok(())
}

fn validate_order(starts: &[f64], duration: f64) -> Result<(), ProposalRejection> {
    for window in starts.windows(2) {
        if window[0] >= window[1] {
            return Err(ProposalRejection::new(format!(
                "section starts are not strictly ascending: {} then {}",
                format_timestamp(window[0]),
                format_timestamp(window[1])
            )));
        }
    }

    for start in starts {
        if *start >= duration {
            return Err(ProposalRejection::new(format!(
                "section start {} is outside the video duration {}",
                format_timestamp(*start),
                format_timestamp(duration)
            )));
        }
    }

    for (index, start) in starts.iter().enumerate() {
        let end = starts.get(index + 1).copied().unwrap_or(duration);
        if end - start < MIN_SECTION_SECONDS - f64::EPSILON {
            return Err(ProposalRejection::new(format!(
                "section at {} lasts {:.1} seconds; the minimum is {MIN_SECTION_SECONDS:.0}",
                format_timestamp(*start),
                end - start
            )));
        }
    }
    Ok(())
}

fn build_sections(titles: Vec<String>, starts: &[f64], duration: f64) -> Vec<Section> {
    titles
        .into_iter()
        .enumerate()
        .map(|(index, title)| Section {
            title,
            start: starts[index],
            end: starts.get(index + 1).copied().unwrap_or(duration),
        })
        .collect()
}

#[derive(Debug, Deserialize)]
struct RawSection {
    title: String,
    start: StartSeconds,
}

#[derive(Debug, Clone, Copy)]
struct StartSeconds(f64);

impl<'de> Deserialize<'de> for StartSeconds {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        deserializer.deserialize_any(StartVisitor)
    }
}

struct StartVisitor;

impl<'de> Visitor<'de> for StartVisitor {
    type Value = StartSeconds;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("seconds as a number, a numeric string, or HH:MM:SS")
    }

    fn visit_f64<E: de::Error>(self, value: f64) -> Result<Self::Value, E> {
        checked_seconds(value).map(StartSeconds).map_err(E::custom)
    }

    fn visit_u64<E: de::Error>(self, value: u64) -> Result<Self::Value, E> {
        checked_seconds(value as f64)
            .map(StartSeconds)
            .map_err(E::custom)
    }

    fn visit_i64<E: de::Error>(self, value: i64) -> Result<Self::Value, E> {
        checked_seconds(value as f64)
            .map(StartSeconds)
            .map_err(E::custom)
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
        let parsed = value
            .trim()
            .parse::<f64>()
            .ok()
            .or_else(|| parse_clock(value));
        let seconds = parsed.ok_or_else(|| {
            E::custom(format!(
                "`{value}` is not a number of seconds or an HH:MM:SS timestamp"
            ))
        })?;
        checked_seconds(seconds)
            .map(StartSeconds)
            .map_err(E::custom)
    }
}

fn checked_seconds(value: f64) -> Result<f64, String> {
    if !value.is_finite() || value < 0.0 {
        return Err("timestamp must be a finite non-negative number".to_owned());
    }
    Ok(value)
}

fn parse_clock(value: &str) -> Option<f64> {
    let parts: Vec<&str> = value.trim().split(':').collect();
    let (hours, minutes, seconds) = match parts.as_slice() {
        [minutes, seconds] => (
            0.0,
            minutes.parse::<f64>().ok()?,
            seconds.parse::<f64>().ok()?,
        ),
        [hours, minutes, seconds] => (
            hours.parse::<f64>().ok()?,
            minutes.parse::<f64>().ok()?,
            seconds.parse::<f64>().ok()?,
        ),
        _ => return None,
    };

    if !(0.0..60.0).contains(&minutes) || !(0.0..60.0).contains(&seconds) {
        return None;
    }
    let total = hours * 3600.0 + minutes * 60.0 + seconds;
    total.is_finite().then_some(total)
}
