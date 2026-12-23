//! yt-dlp invocation, JSON decoding, and caption collection (decisions 12, 13, 23, 26).
//!
//! The caption fetch is one command, built from [`SUBTITLE_FETCH_ARGS`], with `--sub-langs` set to
//! the base caption track resolved from metadata and `youtube:lang` set to the mapped supported
//! form of the article output language. Article and output tags stay standard BCP-47 (`zh-Hans`,
//! `pt-BR`, `he`); unsupported metadata destination codes omit the extractor argument instead of
//! failing the fetch. A destination language is never requested from YouTube as a caption track;
//! the transcript stays in its original language and the model writes the article in the
//! destination.
//! When no `info.json` is cached, a metadata-only probe run supplies the language plan. Fetches
//! for the same video are serialized process-wide so one run owns the cache directory at a time.

use std::collections::HashMap;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};

use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

use crate::error::{Error, Result};

use super::cache::VideoCache;
use super::input::is_valid_video_id;
use super::language::{
    CaptionLanguage, LIVE_CHAT_KEY, is_valid_language_code, metadata_language_tag,
    resolve_language_plan,
};
use super::metadata::VideoInfo;
use super::runner::{RunOutput, run_yt_dlp_with_retries, tail_stderr};

pub use super::runner::{YT_DLP_ATTEMPTS, YT_DLP_BACKOFF, YT_DLP_BINARY};

/// Decision 12: one run that dumps JSON and writes a VTT, without media.
pub const SUBTITLE_FETCH_ARGS: &[&str] = &[
    "-J",
    "--no-simulate",
    "--skip-download",
    "--write-subs",
    "--write-auto-subs",
    "--sub-format",
    "vtt",
];

/// Metadata-only probe run when no cached metadata exists, supplying the language plan before
/// the caption fetch.
pub const METADATA_FETCH_ARGS: &[&str] = &["-J", "--skip-download"];

/// Output template that keeps downloaded files keyed by video ID.
pub const OUTPUT_TEMPLATE: &str = "%(id)s.%(ext)s";

const NO_PLAYLIST_ARG: &str = "--no-playlist";
const SUB_LANGS_FLAG: &str = "--sub-langs";
const EXTRACTOR_ARGS_FLAG: &str = "--extractor-args";
const OUTPUT_FLAG: &str = "-o";
const WATCH_URL_PREFIX: &str = "https://www.youtube.com/watch?v=";

/// Process-wide async locks keyed by video ID so one caption fetch owns a cache directory.
/// Entries are weak so a lock disappears once no caller holds it.
static VIDEO_FETCH_LOCKS: OnceLock<Mutex<HashMap<String, Weak<AsyncMutex<()>>>>> = OnceLock::new();

/// One ingestion request.
#[derive(Debug, Clone, Copy)]
pub struct FetchRequest<'a> {
    pub video_id: &'a str,
    /// Selected original caption code or destination catalog tag.
    pub language: Option<&'a str>,
    pub refresh: bool,
    pub extra_args: &'a [String],
}

/// Metadata, caption track, and raw VTT for a video.
#[derive(Debug, Clone)]
pub struct VideoArtifacts {
    pub video_id: String,
    pub info: VideoInfo,
    pub language: CaptionLanguage,
    /// Language tag the article is written in; differs from the caption language for translated
    /// articles.
    pub output_language: String,
    pub vtt: String,
    pub from_cache: bool,
}

/// Fetch video metadata only, optionally preferring a localized title for `language_tag`.
///
/// Runs `yt-dlp -J --skip-download --no-playlist` with `youtube:lang=<mapped>` when a non-empty tag
/// is supplied and maps to a supported `yt-dlp` metadata language through
/// [`metadata_language_tag`]. The extractor argument is omitted when no supported code exists, so
/// the fetch still succeeds with the primary title. The raw JSON is written to the video cache so a
/// later caption run reuses it.
pub async fn fetch_video_metadata_async(
    video_id: &str,
    language_tag: Option<&str>,
) -> Result<VideoInfo> {
    if !is_valid_video_id(video_id) {
        return Err(Error::InvalidVideoId {
            value: video_id.to_owned(),
        });
    }
    let language_tag = language_tag.map(str::trim).filter(|tag| !tag.is_empty());
    if let Some(tag) = language_tag
        && !is_valid_language_code(tag)
    {
        return Err(Error::InvalidLanguageCode {
            code: tag.to_owned(),
        });
    }

    let _guard = lock_video_fetch(video_id).await;
    let cache = VideoCache::new(video_id)?;
    cache.ensure_directory()?;
    let metadata_tag = language_tag.and_then(metadata_language_tag);
    let mut args = metadata_args(&[]);
    if let Some(tag) = metadata_tag.as_deref() {
        args.push(OsString::from(EXTRACTOR_ARGS_FLAG));
        args.push(OsString::from(extractor_language_arg(tag)));
    }
    args.push(OsString::from(video_url(video_id)));
    let output = run_yt_dlp_with_retries(args, Some(cache.directory().to_path_buf())).await?;
    let raw = String::from_utf8_lossy(&output.stdout).into_owned();
    let info = VideoInfo::from_json(&raw, video_id)?;
    ensure_video_id(&info, video_id)?;
    cache.write_info_with_language(&raw, metadata_tag.as_deref().unwrap_or_default())?;
    Ok(info)
}

/// Fetch metadata and the base caption transcript for a video.
///
/// The requested language may name a curated original caption track or a destination catalog
/// language. A destination language fetches the video's base original transcript and never asks
/// YouTube for an auto-translated caption track; the pipeline writes the article in the
/// destination language.
pub async fn fetch_video_async(request: &FetchRequest<'_>) -> Result<VideoArtifacts> {
    validate_request(request)?;
    // Serialize per-video cache reads and writes; a concurrent destination request waits here,
    // then reuses the cached info and base VTT without another yt-dlp call.
    let _guard = lock_video_fetch(request.video_id).await;
    let cache = VideoCache::new(request.video_id)?;
    let cached_info = if request.refresh {
        None
    } else {
        read_cached_info(&cache, request.video_id)?
    };

    let plan = if let Some(mut info) = cached_info {
        let plan = resolve_language_plan(&info, request.language)?;
        if !cached_metadata_matches(&cache, &plan.output_language)? {
            info.title = None;
        }
        if let Some(vtt) = cache.read_vtt(&plan.caption.code)? {
            return Ok(VideoArtifacts {
                video_id: request.video_id.to_owned(),
                info,
                language: plan.caption,
                output_language: plan.output_language,
                vtt,
                from_cache: true,
            });
        }
        plan
    } else {
        let info = probe_metadata(request, &cache).await?;
        resolve_language_plan(&info, request.language)?
    };

    let output =
        run_caption_fetch(request, &cache, &plan.caption.code, &plan.output_language).await?;
    let raw_info = String::from_utf8_lossy(&output.stdout).into_owned();
    let info = VideoInfo::from_json(&raw_info, request.video_id)?;
    ensure_video_id(&info, request.video_id)?;

    let vtt = collect_vtt(&cache, &info, &plan.caption.code, &output.stderr)?;
    cache.write_info_with_language(
        &raw_info,
        &effective_metadata_language_tag(&plan.output_language),
    )?;
    cache.write_vtt(&plan.caption.code, &vtt)?;

    Ok(VideoArtifacts {
        video_id: request.video_id.to_owned(),
        info,
        language: plan.caption,
        output_language: plan.output_language,
        vtt,
        from_cache: false,
    })
}

fn validate_request(request: &FetchRequest<'_>) -> Result<()> {
    if !is_valid_video_id(request.video_id) {
        return Err(Error::InvalidVideoId {
            value: request.video_id.to_owned(),
        });
    }
    if let Some(language) = request.language
        && !is_valid_language_code(language)
    {
        return Err(Error::InvalidLanguageCode {
            code: language.to_owned(),
        });
    }
    Ok(())
}

async fn lock_video_fetch(video_id: &str) -> OwnedMutexGuard<()> {
    let lock = {
        let locks = VIDEO_FETCH_LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
        let mut guard = locks.lock().unwrap_or_else(PoisonError::into_inner);
        guard.retain(|_, weak| weak.strong_count() > 0);
        match guard.get(video_id).and_then(Weak::upgrade) {
            Some(lock) => lock,
            None => {
                let lock = Arc::new(AsyncMutex::new(()));
                guard.insert(video_id.to_owned(), Arc::downgrade(&lock));
                lock
            }
        }
    };
    lock.lock_owned().await
}

/// Metadata localization tag sent to `yt-dlp` for an output language; empty means unlocalized.
fn effective_metadata_language_tag(output_language: &str) -> String {
    metadata_language_tag(output_language).unwrap_or_default()
}

/// Whether the cached metadata title is safe to reuse for `output_language`.
///
/// An explicitly unlocalized sidecar (`Some("")`) keeps the default title, a tagged sidecar must
/// match the expected mapped language, and a missing sidecar is unknown and does not match.
fn cached_metadata_matches(cache: &VideoCache, output_language: &str) -> Result<bool> {
    let expected = effective_metadata_language_tag(output_language);
    Ok(match cache.read_info_language()?.as_deref() {
        Some("") => true,
        Some(tag) => tag == expected,
        None => false,
    })
}

async fn probe_metadata(request: &FetchRequest<'_>, cache: &VideoCache) -> Result<VideoInfo> {
    cache.ensure_directory()?;
    let mut args = metadata_args(request.extra_args);
    args.push(OsString::from(video_url(request.video_id)));
    let output = run_yt_dlp_with_retries(args, Some(cache.directory().to_path_buf())).await?;
    let raw = String::from_utf8_lossy(&output.stdout);
    let info = VideoInfo::from_json(&raw, request.video_id)?;
    ensure_video_id(&info, request.video_id)?;
    Ok(info)
}

async fn run_caption_fetch(
    request: &FetchRequest<'_>,
    cache: &VideoCache,
    caption_code: &str,
    output_language: &str,
) -> Result<RunOutput> {
    cache.ensure_directory()?;
    let mut args = subtitle_args(caption_code, output_language, request.extra_args);
    args.push(OsString::from(video_url(request.video_id)));
    run_yt_dlp_with_retries(args, Some(cache.directory().to_path_buf())).await
}

fn read_cached_info(cache: &VideoCache, video_id: &str) -> Result<Option<VideoInfo>> {
    let Some(raw) = cache.read_info()? else {
        return Ok(None);
    };
    let info = VideoInfo::from_json(&raw, video_id)?;
    ensure_video_id(&info, video_id)?;
    Ok(Some(info))
}

fn ensure_video_id(info: &VideoInfo, expected: &str) -> Result<()> {
    if info.id == expected {
        return Ok(());
    }
    Err(Error::VideoIdMismatch {
        expected_id: expected.to_owned(),
        actual_id: info.id.clone(),
    })
}

fn collect_vtt(
    cache: &VideoCache,
    info: &VideoInfo,
    caption_code: &str,
    stderr: &[u8],
) -> Result<String> {
    let Some(path) = find_downloaded_vtt(cache.directory(), cache.video_id(), caption_code)? else {
        return Err(missing_caption_error(cache, info, stderr));
    };

    let raw = std::fs::read_to_string(&path).map_err(|source| Error::CacheIo {
        path: path.clone(),
        source,
    })?;
    remove_downloaded(&path)?;
    Ok(raw)
}

fn missing_caption_error(cache: &VideoCache, info: &VideoInfo, stderr: &[u8]) -> Error {
    let track_count = caption_track_count(info);
    if track_count == 0 {
        return Error::NoCaptionTracks {
            video_id: cache.video_id().to_owned(),
        };
    }
    Error::CaptionsDiscarded {
        video_id: cache.video_id().to_owned(),
        track_count,
        stderr: tail_stderr(stderr),
    }
}

fn caption_track_count(info: &VideoInfo) -> usize {
    info.subtitles
        .keys()
        .chain(info.automatic_captions.keys())
        .filter(|key| key.as_str() != LIVE_CHAT_KEY)
        .count()
}

fn find_downloaded_vtt(
    directory: &Path,
    video_id: &str,
    selected: &str,
) -> Result<Option<PathBuf>> {
    let path = directory.join(format!("{video_id}.{selected}.vtt"));
    if path.is_file() {
        return Ok(Some(path));
    }

    let mut candidates: Vec<PathBuf> = vtt_candidates(directory, video_id)?
        .into_iter()
        .filter(|path| {
            matches!(
                candidate_language(path, video_id),
                Some(language) if language == selected
            )
        })
        .collect();
    candidates.sort();
    if candidates.len() == 1 {
        return Ok(candidates.pop());
    }
    Ok(None)
}

/// Language stem of a downloaded caption file named `<video-id>.<language>.vtt`.
fn candidate_language<'a>(path: &'a Path, video_id: &str) -> Option<&'a str> {
    let name = path.file_name()?.to_str()?;
    let stem = name.strip_prefix(video_id)?.strip_prefix('.')?;
    stem.strip_suffix(".vtt")
}

fn vtt_candidates(directory: &Path, video_id: &str) -> Result<Vec<PathBuf>> {
    let prefix = format!("{video_id}.");
    let entries = std::fs::read_dir(directory).map_err(|source| Error::CacheIo {
        path: directory.to_path_buf(),
        source,
    })?;

    let mut candidates = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|source| Error::CacheIo {
            path: directory.to_path_buf(),
            source,
        })?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if name.starts_with(&prefix) && name.ends_with(".vtt") {
            candidates.push(entry.path());
        }
    }
    Ok(candidates)
}

fn remove_downloaded(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(Error::CacheIo {
            path: path.to_path_buf(),
            source,
        }),
    }
}

fn subtitle_args(
    caption_code: &str,
    output_language: &str,
    extra_args: &[String],
) -> Vec<OsString> {
    let mut args = args_from(SUBTITLE_FETCH_ARGS);
    args.push(OsString::from(NO_PLAYLIST_ARG));
    args.push(OsString::from(SUB_LANGS_FLAG));
    args.push(OsString::from(caption_code));
    if let Some(tag) = metadata_language_tag(output_language) {
        args.push(OsString::from(EXTRACTOR_ARGS_FLAG));
        args.push(OsString::from(extractor_language_arg(&tag)));
    }
    args.push(OsString::from(OUTPUT_FLAG));
    args.push(OsString::from(OUTPUT_TEMPLATE));
    append_extra(&mut args, extra_args);
    args
}

fn extractor_language_arg(tag: &str) -> String {
    format!("youtube:lang={tag}")
}

fn metadata_args(extra_args: &[String]) -> Vec<OsString> {
    let mut args = args_from(METADATA_FETCH_ARGS);
    args.push(OsString::from(NO_PLAYLIST_ARG));
    append_extra(&mut args, extra_args);
    args
}

fn args_from(flags: &[&str]) -> Vec<OsString> {
    flags.iter().map(|flag| OsString::from(*flag)).collect()
}

fn append_extra(args: &mut Vec<OsString>, extra_args: &[String]) {
    args.extend(extra_args.iter().map(OsString::from));
}

fn video_url(video_id: &str) -> String {
    format!("{WATCH_URL_PREFIX}{video_id}")
}
