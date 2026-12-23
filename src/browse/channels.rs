//! Channel ID parsing, channel video feeds through `yt-dlp`, and the local followed-channels store.

use std::env;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde_json::Value;

use crate::config::CONFIG_DIR_NAME;
use crate::error::{Error, Result};
use crate::youtube::runner::run_yt_dlp_with_retries;

use super::{ChannelFeed, FollowedChannel, feed_entries, video_summary_from_entry};

/// Maximum number of videos shown on a channel page.
pub const CHANNEL_VIDEO_LIMIT: usize = 12;
/// Maximum accepted channel input length after trimming.
pub const MAX_CHANNEL_INPUT_LENGTH: usize = 256;

const CHANNEL_ID_LENGTH: usize = 24;
const CHANNEL_ID_PREFIX: &str = "UC";
const CHANNEL_HOSTS: &[&str] = &["youtube.com", "www.youtube.com", "m.youtube.com"];
const CHANNEL_PATH_SEGMENT: &str = "channel";
const CHANNEL_VIDEOS_URL_PREFIX: &str = "https://www.youtube.com/channel/";
const CHANNEL_VIDEOS_URL_SUFFIX: &str = "/videos";
pub(crate) const CHANNELS_FILE_NAME: &str = "channels.json";
const VIDEOS_TITLE_SUFFIX: &str = " - Videos";

static CHANNEL_STORE_LOCK: Mutex<()> = Mutex::new(());

#[cfg(target_os = "android")]
static CHANNELS_PATH_OVERRIDE: Mutex<Option<PathBuf>> = Mutex::new(None);

fn lock_channel_store() -> MutexGuard<'static, ()> {
    CHANNEL_STORE_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// Set the process-wide channels file path on Android, where the app has no writable `HOME`.
#[cfg(target_os = "android")]
pub(crate) fn set_channels_path_override(path: PathBuf) {
    *CHANNELS_PATH_OVERRIDE
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = Some(path);
}

/// True when `value` is exactly a 24-character YouTube channel ID (`UC` plus 22 ID chars).
pub fn is_valid_channel_id(value: &str) -> bool {
    value.len() == CHANNEL_ID_LENGTH
        && value.starts_with(CHANNEL_ID_PREFIX)
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

/// Parse a bare channel ID or a YouTube `/channel/{id}` URL into the channel ID.
pub fn parse_channel_id(input: &str) -> Result<String> {
    let trimmed = input.trim();
    if trimmed.len() > MAX_CHANNEL_INPUT_LENGTH {
        return Err(Error::InvalidChannelInput);
    }
    if is_valid_channel_id(trimmed) {
        return Ok(trimmed.to_owned());
    }
    let without_scheme = strip_scheme(trimmed);
    let Some((host, rest)) = without_scheme.split_once('/') else {
        return Err(Error::InvalidChannelInput);
    };
    let host = host.to_ascii_lowercase();
    if !CHANNEL_HOSTS.contains(&host.as_str()) {
        return Err(Error::InvalidChannelInput);
    }
    let path = rest.split(['?', '#']).next().unwrap_or_default();
    channel_id_in_path(path).ok_or(Error::InvalidChannelInput)
}

fn strip_scheme(input: &str) -> &str {
    input
        .strip_prefix("https://")
        .or_else(|| input.strip_prefix("http://"))
        .unwrap_or(input)
}

fn channel_id_in_path(path: &str) -> Option<String> {
    let segments: Vec<&str> = path
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect();
    segments
        .windows(2)
        .find(|pair| pair[0] == CHANNEL_PATH_SEGMENT && is_valid_channel_id(pair[1]))
        .map(|pair| pair[1].to_owned())
}

/// Fetch a channel's display title and latest videos through `yt-dlp`.
pub async fn fetch_channel_feed_async(channel_id: &str) -> Result<ChannelFeed> {
    if !is_valid_channel_id(channel_id) {
        return Err(Error::InvalidChannelInput);
    }
    let args = vec![
        OsString::from("--flat-playlist"),
        OsString::from("--dump-single-json"),
        OsString::from("--skip-download"),
        OsString::from("--playlist-end"),
        OsString::from(CHANNEL_VIDEO_LIMIT.to_string()),
        OsString::from(format!(
            "{CHANNEL_VIDEOS_URL_PREFIX}{channel_id}{CHANNEL_VIDEOS_URL_SUFFIX}"
        )),
    ];
    let output = run_yt_dlp_with_retries(args, None).await?;
    let raw = String::from_utf8_lossy(&output.stdout);
    parse_channel_feed_json(&raw, channel_id)
}

fn parse_channel_feed_json(raw: &str, channel_id: &str) -> Result<ChannelFeed> {
    let root: Value = serde_json::from_str(raw).map_err(|source| Error::BrowseJson { source })?;
    if !root.is_object() {
        return Err(Error::BrowseJsonShape { field: "entries" });
    }
    let entries = feed_entries(&root)?;
    let title = channel_display_title(&root, channel_id);
    let mut videos = Vec::new();
    for entry in entries {
        if videos.len() >= CHANNEL_VIDEO_LIMIT {
            break;
        }
        if let Some(video) = video_summary_from_entry(entry, Some(&title)) {
            videos.push(video);
        }
    }
    Ok(ChannelFeed { title, videos })
}

fn channel_display_title(root: &Value, channel_id: &str) -> String {
    if let Some(channel) = root
        .get("channel")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        return channel.to_owned();
    }
    if let Some(title) = root
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        let stripped = title
            .strip_suffix(VIDEOS_TITLE_SUFFIX)
            .map(str::trim_end)
            .filter(|value| !value.is_empty());
        return stripped.unwrap_or(title).to_owned();
    }
    channel_id.to_owned()
}

/// Load followed channels from `$HOME/.readyourvid/channels.json`. A missing file is an empty list.
pub fn list_channels() -> Result<Vec<FollowedChannel>> {
    let path = channels_path()?;
    load_channels_from(&path)
}

/// Add a followed channel by URL or channel ID, after verifying it through `yt-dlp`.
pub async fn add_channel_async(input: &str) -> Result<()> {
    let channel_id = parse_channel_id(input)?;
    let path = channels_path()?;
    {
        let _guard = lock_channel_store();
        let channels = load_channels_from(&path)?;
        if channels.iter().any(|channel| channel.id == channel_id) {
            return Ok(());
        }
    }
    let feed = fetch_channel_feed_async(&channel_id).await?;
    let _guard = lock_channel_store();
    let mut channels = load_channels_from(&path)?;
    if channels.iter().any(|channel| channel.id == channel_id) {
        return Ok(());
    }
    channels.push(FollowedChannel {
        id: channel_id,
        title: feed.title,
    });
    save_channels_to(&path, &channels)
}

/// Remove a followed channel by its channel ID. Removing an absent ID succeeds without a write.
pub fn remove_channel(channel_id: &str) -> Result<()> {
    if !is_valid_channel_id(channel_id) {
        return Err(Error::InvalidChannelInput);
    }
    let path = channels_path()?;
    let _guard = lock_channel_store();
    let mut channels = load_channels_from(&path)?;
    let before = channels.len();
    channels.retain(|channel| channel.id != channel_id);
    if channels.len() == before {
        return Ok(());
    }
    save_channels_to(&path, &channels)
}

fn channels_path() -> Result<PathBuf> {
    #[cfg(target_os = "android")]
    if let Some(path) = CHANNELS_PATH_OVERRIDE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
    {
        return Ok(path);
    }
    let home = env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .ok_or(Error::HomeDirectoryUnavailable)?;
    Ok(PathBuf::from(home)
        .join(CONFIG_DIR_NAME)
        .join(CHANNELS_FILE_NAME))
}

fn load_channels_from(path: &Path) -> Result<Vec<FollowedChannel>> {
    let raw = match std::fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => {
            return Err(Error::ChannelStoreIo {
                path: path.to_path_buf(),
                source,
            });
        }
    };
    let channels: Vec<FollowedChannel> =
        serde_json::from_str(&raw).map_err(|_| Error::ChannelStoreFormat {
            path: path.to_path_buf(),
            reason: "it is not a JSON array of channels".to_owned(),
        })?;
    if channels
        .iter()
        .any(|channel| !is_valid_channel_id(&channel.id))
    {
        return Err(Error::ChannelStoreFormat {
            path: path.to_path_buf(),
            reason: "it contains an invalid channel ID".to_owned(),
        });
    }
    Ok(channels)
}

fn save_channels_to(path: &Path, channels: &[FollowedChannel]) -> Result<()> {
    let Some(parent) = path.parent() else {
        return Err(Error::ChannelStoreFormat {
            path: path.to_path_buf(),
            reason: "the path has no parent directory".to_owned(),
        });
    };
    std::fs::create_dir_all(parent).map_err(|source| Error::ChannelStoreIo {
        path: path.to_path_buf(),
        source,
    })?;
    let contents =
        serde_json::to_string_pretty(channels).map_err(|_| Error::ChannelStoreFormat {
            path: path.to_path_buf(),
            reason: "the channel list could not be encoded".to_owned(),
        })?;
    let temp_path = temp_path_for(path);
    if let Err(source) = std::fs::write(&temp_path, format!("{contents}\n")) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(Error::ChannelStoreIo {
            path: path.to_path_buf(),
            source,
        });
    }
    if let Err(source) = std::fs::rename(&temp_path, path) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(Error::ChannelStoreIo {
            path: path.to_path_buf(),
            source,
        });
    }
    Ok(())
}

fn temp_path_for(path: &Path) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let serial = COUNTER.fetch_add(1, Ordering::Relaxed);
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(CHANNELS_FILE_NAME);
    let temp_name = format!(".{file_name}.{}.{}.tmp", std::process::id(), serial);
    path.with_file_name(temp_name)
}
