//! YouTube search through `yt-dlp` flat playlist metadata.

use std::ffi::OsString;

use serde_json::Value;

use crate::error::{Error, Result};
use crate::youtube::runner::run_yt_dlp_with_retries;

use super::{VideoSummary, feed_entries, video_summary_from_entry};

/// Maximum number of search results returned per query.
pub const SEARCH_RESULT_LIMIT: usize = 12;
/// Maximum accepted search query length after trimming.
pub const MAX_QUERY_LENGTH: usize = 200;

const SEARCH_PREFIX: &str = "ytsearch";

/// Validate and trim a search query.
pub fn validate_search_query(query: &str) -> Result<String> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Err(Error::EmptySearchQuery);
    }
    if trimmed.chars().count() > MAX_QUERY_LENGTH {
        return Err(Error::SearchQueryTooLong {
            max_length: MAX_QUERY_LENGTH,
        });
    }
    if trimmed.chars().any(char::is_control) {
        return Err(Error::SearchQueryControlCharacters);
    }
    Ok(trimmed.to_owned())
}

/// Search YouTube for `query` and return up to [`SEARCH_RESULT_LIMIT`] valid video entries.
pub async fn search_async(query: &str) -> Result<Vec<VideoSummary>> {
    let query = validate_search_query(query)?;
    let target = format!("{SEARCH_PREFIX}{SEARCH_RESULT_LIMIT}:{query}");
    let args = vec![
        OsString::from("--flat-playlist"),
        OsString::from("--dump-single-json"),
        OsString::from("--skip-download"),
        OsString::from(target),
    ];
    let output = run_yt_dlp_with_retries(args, None).await?;
    let raw = String::from_utf8_lossy(&output.stdout);
    parse_search_json(&raw)
}

fn parse_search_json(raw: &str) -> Result<Vec<VideoSummary>> {
    let root: Value = serde_json::from_str(raw).map_err(|source| Error::BrowseJson { source })?;
    if !root.is_object() {
        return Err(Error::BrowseJsonShape { field: "entries" });
    }
    let entries = feed_entries(&root)?;
    let mut videos = Vec::new();
    for entry in entries {
        if videos.len() >= SEARCH_RESULT_LIMIT {
            break;
        }
        if let Some(video) = video_summary_from_entry(entry, None) {
            videos.push(video);
        }
    }
    Ok(videos)
}
