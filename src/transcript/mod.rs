//! Transcript model and timestamp formatting (decision 8).
//!
//! A cue is `{start, end, text}` in seconds. Segmentation prefixes each transcript line with
//! `[hh:mm:ss]`, derived here so the format lives in one place.

pub mod vtt;

use crate::error::Result;

/// One caption cue with second-precision boundaries.
#[derive(Debug, Clone, PartialEq)]
pub struct Cue {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

impl Cue {
    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty()
    }
}

/// Parse a WebVTT document into cues.
pub fn parse_vtt(input: &str) -> Result<Vec<Cue>> {
    vtt::parse(input)
}

/// Format seconds as `hh:mm:ss` for transcript prefixes and timestamp links.
pub fn format_timestamp(seconds: f64) -> String {
    let total = seconds.max(0.0).floor() as u64;
    let hours = total / 3600;
    let minutes = (total % 3600) / 60;
    let remaining = total % 60;
    format!("{hours:02}:{minutes:02}:{remaining:02}")
}

/// Render one cue as a `[hh:mm:ss] text` transcript line.
pub fn transcript_line(cue: &Cue) -> String {
    format!("[{}] {}", format_timestamp(cue.start), cue.text.trim())
}

/// Render every non-empty cue as transcript lines, one per cue.
pub fn render_transcript(cues: &[Cue]) -> String {
    cues.iter()
        .filter(|cue| !cue.is_empty())
        .map(transcript_line)
        .collect::<Vec<_>>()
        .join("\n")
}
