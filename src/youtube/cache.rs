//! Artifact cache keyed by video ID (decision 23).
//!
//! Layout under the cache root:
//!
//! ```text
//! $XDG_CACHE_HOME/readyourvid/<video-id>/info.json   raw `yt-dlp -J` output
//! $XDG_CACHE_HOME/readyourvid/<video-id>/info.lang   metadata localization of `info.json`
//! $XDG_CACHE_HOME/readyourvid/<video-id>/<lang>.vtt  chosen caption track
//! ```
//!
//! `info.lang` holds the mapped `yt-dlp` metadata language code that localized `info.json`, or
//! an empty file when the metadata is unlocalized. A missing or mismatched sidecar means a
//! cached title may be in another language and must not be reused.
//!
//! When `XDG_CACHE_HOME` is unset or empty the root is `$HOME/.cache/readyourvid`. There is no TTL;
//! `--refresh` bypasses the read path. Writes go to a temporary file in the same directory and
//! are renamed into place so readers never see a partial `info.json` or `.vtt`.

use std::env;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(target_os = "android")]
use std::sync::{Mutex, PoisonError};

use crate::error::{Error, Result};

use super::input::is_valid_video_id;
use super::language::is_valid_language_code;

pub const CACHE_DIR_NAME: &str = "readyourvid";
const INFO_FILE_NAME: &str = "info.json";
const INFO_LANGUAGE_FILE_NAME: &str = "info.lang";
static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

#[cfg(target_os = "android")]
static CACHE_ROOT_OVERRIDE: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Set the process-wide cache root on Android, where the app has no writable `HOME`.
#[cfg(target_os = "android")]
pub(crate) fn set_cache_root_override(path: PathBuf) {
    *CACHE_ROOT_OVERRIDE
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = Some(path);
}

/// Root directory for cached video artifacts.
pub fn cache_root() -> Result<PathBuf> {
    #[cfg(target_os = "android")]
    if let Some(path) = CACHE_ROOT_OVERRIDE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
    {
        return Ok(path);
    }
    if let Some(xdg) = env::var_os("XDG_CACHE_HOME").filter(|value| !value.is_empty()) {
        return Ok(PathBuf::from(xdg).join(CACHE_DIR_NAME));
    }
    let home = env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .ok_or(Error::HomeDirectoryUnavailable)?;
    Ok(PathBuf::from(home).join(".cache").join(CACHE_DIR_NAME))
}

/// Cache directory for one video.
#[derive(Debug, Clone)]
pub struct VideoCache {
    video_id: String,
    directory: PathBuf,
}

impl VideoCache {
    /// Resolve the cache directory for `video_id` without touching the filesystem.
    pub fn new(video_id: &str) -> Result<Self> {
        if !is_valid_video_id(video_id) {
            return Err(Error::InvalidVideoId {
                value: video_id.to_owned(),
            });
        }
        let directory = cache_root()?.join(video_id);
        Ok(Self {
            video_id: video_id.to_owned(),
            directory,
        })
    }

    pub fn video_id(&self) -> &str {
        &self.video_id
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }

    pub fn info_path(&self) -> PathBuf {
        self.directory.join(INFO_FILE_NAME)
    }

    pub fn info_language_path(&self) -> PathBuf {
        self.directory.join(INFO_LANGUAGE_FILE_NAME)
    }

    pub fn vtt_path(&self, language: &str) -> Result<PathBuf> {
        if !is_valid_language_code(language) {
            return Err(Error::InvalidLanguageCode {
                code: language.to_owned(),
            });
        }
        Ok(self.directory.join(format!("{language}.vtt")))
    }

    /// Create the cache directory when it is missing.
    pub fn ensure_directory(&self) -> Result<()> {
        std::fs::create_dir_all(&self.directory).map_err(|source| Error::CacheIo {
            path: self.directory.clone(),
            source,
        })
    }

    pub fn read_info(&self) -> Result<Option<String>> {
        read_optional(&self.info_path())
    }

    fn write_info(&self, raw: &str) -> Result<()> {
        self.write_file(&self.info_path(), raw)
    }

    /// Replace `info.json` and its language sidecar fail-closed.
    ///
    /// Removes any existing `info.lang` before writing `info.json` so an interrupted write leaves
    /// a missing sidecar rather than a stale tag that could match wrong-language metadata.
    pub fn write_info_with_language(&self, raw: &str, language_tag: &str) -> Result<()> {
        remove_if_present(&self.info_language_path())?;
        self.write_info(raw)?;
        self.write_info_language(language_tag)
    }

    /// Read the metadata localization tag stored beside `info.json`, or `None` when absent.
    pub fn read_info_language(&self) -> Result<Option<String>> {
        let raw = read_optional(&self.info_language_path())?;
        Ok(raw.map(|tag| tag.trim().to_owned()))
    }

    /// Store the metadata localization tag beside `info.json`; empty means unlocalized.
    fn write_info_language(&self, language_tag: &str) -> Result<()> {
        self.write_file(&self.info_language_path(), language_tag)
    }

    pub fn read_vtt(&self, language: &str) -> Result<Option<String>> {
        let path = self.vtt_path(language)?;
        read_optional(&path)
    }

    pub fn write_vtt(&self, language: &str, raw: &str) -> Result<()> {
        let path = self.vtt_path(language)?;
        self.write_file(&path, raw)
    }

    fn write_file(&self, path: &Path, raw: &str) -> Result<()> {
        self.ensure_directory()?;
        let temp_path = temporary_path(path);
        let result =
            std::fs::write(&temp_path, raw).and_then(|()| std::fs::rename(&temp_path, path));
        if let Err(source) = result {
            let _ = std::fs::remove_file(&temp_path);
            return Err(Error::CacheIo {
                path: path.to_path_buf(),
                source,
            });
        }
        Ok(())
    }
}

fn remove_if_present(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(Error::CacheIo {
            path: path.to_path_buf(),
            source,
        }),
    }
}

fn temporary_path(path: &Path) -> PathBuf {
    let counter = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "cache".to_owned());
    path.with_file_name(format!(".{file_name}.{}.{counter}.tmp", std::process::id()))
}

fn read_optional(path: &Path) -> Result<Option<String>> {
    match std::fs::read_to_string(path) {
        Ok(raw) => Ok(Some(raw)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(Error::CacheIo {
            path: path.to_path_buf(),
            source,
        }),
    }
}
