//! Local browse discovery: YouTube search and channel listings through `yt-dlp` flat metadata,
//! plus the followed-channels store at `$HOME/.readyourvid/channels.json`.

mod channels;
mod search;

use serde_json::Value;

use crate::youtube::is_valid_video_id;

pub use channels::{
    CHANNEL_VIDEO_LIMIT, MAX_CHANNEL_INPUT_LENGTH, add_channel_async, fetch_channel_feed_async,
    is_valid_channel_id, list_channels, parse_channel_id, remove_channel,
};
#[cfg(target_os = "android")]
pub(crate) use channels::{CHANNELS_FILE_NAME, set_channels_path_override};
pub use search::{MAX_QUERY_LENGTH, SEARCH_RESULT_LIMIT, search_async, validate_search_query};

/// One video card source: the fields search and channel feeds share.
#[derive(Debug, Clone, PartialEq)]
pub struct VideoSummary {
    pub video_id: String,
    pub title: String,
    pub channel: String,
    pub duration: Option<f64>,
    pub view_count: Option<u64>,
}

/// A channel's display title and latest videos.
#[derive(Debug, Clone, PartialEq)]
pub struct ChannelFeed {
    pub title: String,
    pub videos: Vec<VideoSummary>,
}

/// One followed channel stored on disk.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FollowedChannel {
    pub id: String,
    pub title: String,
}

/// Convert one flat playlist entry into a [`VideoSummary`].
///
/// `channel_override` supplies the feed's channel title for channel listings; when absent, the
/// entry's `channel` field is used, then `uploader`. Entries with an invalid video ID or a blank
/// title are dropped.
pub(crate) fn video_summary_from_entry(
    entry: &Value,
    channel_override: Option<&str>,
) -> Option<VideoSummary> {
    let object = entry.as_object()?;
    let video_id = object.get("id").and_then(Value::as_str)?;
    if !is_valid_video_id(video_id) {
        return None;
    }
    let title = object.get("title").and_then(Value::as_str)?.trim();
    if title.is_empty() {
        return None;
    }
    let channel = match channel_override {
        Some(channel) => channel.to_owned(),
        None => object
            .get("channel")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .or_else(|| {
                object
                    .get("uploader")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
            })
            .unwrap_or_default()
            .to_owned(),
    };
    let duration = object
        .get("duration")
        .and_then(Value::as_f64)
        .filter(|value| value.is_finite() && *value >= 0.0);
    let view_count = object.get("view_count").and_then(Value::as_u64);
    Some(VideoSummary {
        video_id: video_id.to_owned(),
        title: title.to_owned(),
        channel,
        duration,
        view_count,
    })
}

/// Extract the `entries` array from a flat-playlist JSON root.
pub(crate) fn feed_entries(root: &Value) -> crate::Result<&Vec<Value>> {
    root.get("entries")
        .and_then(Value::as_array)
        .ok_or(crate::Error::BrowseJsonShape { field: "entries" })
}
