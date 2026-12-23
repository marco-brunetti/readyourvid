//! Deserialization types for `yt-dlp -J` output.
//!
//! Only the fields the pipeline reads are typed. Unknown fields are ignored so a newer yt-dlp
//! does not break ingestion. See `docs/research/yt-dlp-captions-and-chapters.md`.

use std::collections::BTreeMap;

use serde::Deserialize;

use crate::error::{Error, Result};

/// One `yt-dlp -J` video object.
#[derive(Debug, Clone, Deserialize)]
pub struct VideoInfo {
    pub id: String,
    pub title: Option<String>,
    pub duration: Option<f64>,
    /// `null` when the video has no chapters. Decision 6 treats every non-synthetic entry as
    /// "has chapters", whatever its source.
    pub chapters: Option<Vec<ChapterInfo>>,
    /// Manual caption tracks keyed by language code. May contain `live_chat`.
    #[serde(default)]
    pub subtitles: BTreeMap<String, Vec<CaptionEntry>>,
    /// Automatic caption tracks keyed by language code.
    #[serde(default)]
    pub automatic_captions: BTreeMap<String, Vec<CaptionEntry>>,
    #[serde(default)]
    pub formats: Vec<FormatInfo>,
}

/// One chapter entry. `end_time` is filled by yt-dlp for every chapter.
#[derive(Debug, Clone, Deserialize)]
pub struct ChapterInfo {
    pub start_time: f64,
    pub end_time: Option<f64>,
    pub title: Option<String>,
}

/// The audio format fields used to find the original-language track (decision 11).
#[derive(Debug, Clone, Deserialize)]
pub struct FormatInfo {
    pub language: Option<String>,
    pub language_preference: Option<f64>,
    pub format_note: Option<String>,
}

/// One caption format entry. Only the extension is used, to confirm a track is usable.
#[derive(Debug, Clone, Deserialize)]
pub struct CaptionEntry {
    #[serde(default)]
    pub ext: String,
    pub url: Option<String>,
    pub name: Option<String>,
}

impl VideoInfo {
    /// Parse the raw JSON printed by `yt-dlp -J`.
    pub fn from_json(raw: &str, video_id: &str) -> Result<Self> {
        serde_json::from_str(raw).map_err(|source| Error::YtDlpJson {
            video_id: video_id.to_owned(),
            source,
        })
    }
}
