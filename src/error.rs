//! Typed errors for every boundary the CLI touches.

use std::io;
use std::path::PathBuf;

use thiserror::Error;

/// Result alias used across the crate.
pub type Result<T> = std::result::Result<T, Error>;

/// Every failure the CLI can report. Messages name what failed and what to do next.
#[derive(Debug, Error)]
pub enum Error {
    #[error(
        "could not parse `{input}` as a YouTube URL or video ID: expected a watch, youtu.be, \
         shorts, embed, or live URL, or an 11-character ID. Paste the URL from the browser \
         address bar."
    )]
    InvalidVideoInput { input: String },

    #[error("`{value}` is not a valid 11-character YouTube video ID")]
    InvalidVideoId { value: String },

    #[error("search query is empty: type a video title, channel, or paste a YouTube link")]
    EmptySearchQuery,

    #[error("search query is too long: keep it to {max_length} characters or fewer")]
    SearchQueryTooLong { max_length: usize },

    #[error("search query contains control characters: paste plain text or a YouTube link")]
    SearchQueryControlCharacters,

    #[error(
        "channel input is not valid: paste a youtube.com/channel/UC... URL or a 24-character \
         channel ID"
    )]
    InvalidChannelInput,

    #[error("could not parse yt-dlp browse JSON: {source}. Retry, or paste a video link instead.")]
    BrowseJson {
        #[source]
        source: serde_json::Error,
    },

    #[error(
        "yt-dlp browse JSON is missing a usable `{field}` field. Retry, or paste a video link \
         instead."
    )]
    BrowseJsonShape { field: &'static str },

    #[error(
        "could not read or write the followed channels file `{path}`: {source}. Check the \
         `~/.readyourvid` directory permissions and free space."
    )]
    ChannelStoreIo {
        path: PathBuf,
        #[source]
        source: io::Error,
    },

    #[error(
        "the followed channels file `{path}` is not valid: {reason}. Fix or remove \
         `~/.readyourvid/channels.json` and retry."
    )]
    ChannelStoreFormat { path: PathBuf, reason: String },

    #[error("could not find the home directory that holds `~/.readyourvid`; set HOME and retry")]
    HomeDirectoryUnavailable,

    #[error("could not read `{path}`: {source}. Check the path and its permissions.")]
    ConfigRead {
        path: PathBuf,
        #[source]
        source: io::Error,
    },

    #[error(
        "could not parse `{path}` as TOML {location}: the file is not valid TOML or a value has \
         the wrong type. Fix the reported line in the file."
    )]
    ConfigParse { path: PathBuf, location: String },

    #[error(
        "LLM config is missing `{field}`: set it in `{path}` or export `{env_var}` \
         (SPEC.md section 14)."
    )]
    MissingConfigField {
        field: &'static str,
        path: PathBuf,
        env_var: &'static str,
    },

    // Carries no value: a key pasted into `base_url` by mistake must not reach stderr.
    #[error(
        "LLM base URL is invalid: it must start with http:// or https://. Fix `base_url` in the \
         config file or the environment."
    )]
    InvalidBaseUrl,

    #[error(
        "LLM provider is not supported: use `chatgpt`, `openrouter`, `opencode`, `anthropic`, \
         `gemini`, or `openai_compatible`. Fix `provider` in the config file or \
         `READYOURVID_LLM_PROVIDER`."
    )]
    InvalidProvider,

    #[error("could not write `{path}`: {source}. Check the directory permissions and free space.")]
    ConfigWrite {
        path: PathBuf,
        #[source]
        source: io::Error,
    },

    #[error(
        "ChatGPT is not connected. Continue with ChatGPT in Settings on Android, or run `readyourvid \
         serve` and open `/oauth/chatgpt/start` on loopback, then retry."
    )]
    ChatGptNotConnected,

    #[error(
        "saved ChatGPT credentials could not be read. Continue with ChatGPT in Settings on \
         Android, or run `readyourvid serve` and open `/oauth/chatgpt/start` on loopback, then retry."
    )]
    ChatGptCredentialsUnreadable,

    #[error(
        "ChatGPT is connected without permission for plan usage. Continue with ChatGPT in \
         Settings on Android, or run `readyourvid serve` and open `/oauth/chatgpt/start` on loopback, \
         then retry."
    )]
    ChatGptMissingPlanScope,

    #[error(
        "could not refresh the ChatGPT sign-in: {detail}. Continue with ChatGPT in Settings on \
         Android, or run `readyourvid serve` and open `/oauth/chatgpt/start` on loopback, then retry."
    )]
    ChatGptRefreshFailed { detail: String },

    #[error("LLM timeout `{value}` is invalid: it must be at least one second")]
    InvalidTimeout { value: u64 },

    #[error("context budget `{value}` is invalid: it must be at least {minimum} estimated tokens")]
    InvalidContextBudget { value: u64, minimum: u64 },

    #[error(
        "the transcript prompt is about {measured_tokens} tokens, above the configured context \
         budget of {limit_tokens}. Use a shorter video, or raise `context_budget_tokens` in the \
         config file."
    )]
    ContextBudgetExceeded {
        measured_tokens: u64,
        limit_tokens: u64,
    },

    #[error("cache file `{path}` failed: {source}. Check free space and directory permissions.")]
    CacheIo {
        path: PathBuf,
        #[source]
        source: io::Error,
    },

    #[error(
        "language code `{code}` is not safe for a file name; use a code such as `en` or `pt-BR`"
    )]
    InvalidLanguageCode { code: String },

    #[error(
        "yt-dlp could not be started after {attempts} attempt(s): {source}. Install yt-dlp and \
         make sure it is on PATH (SPEC.md section 14)."
    )]
    YtDlpSpawn {
        attempts: u32,
        #[source]
        source: io::Error,
    },

    #[error("the embedded yt-dlp bridge failed: {detail}")]
    AndroidBridge { detail: String },

    #[error("yt-dlp failed after {attempts} attempt(s): {detail}")]
    YtDlpFailed { attempts: u32, detail: String },

    #[error(
        "YouTube is rate limiting caption fetches from this network (HTTP 429). Wait a few minutes \
         and retry; waiting usually clears it. If it persists, pass cookies with \
         `--yt-dlp-arg --cookies-from-browser <browser>`."
    )]
    YtDlpRateLimited,

    #[error(
        "the video is unavailable: it is private, removed, or blocked in this region. Check that \
         the URL points to a public video."
    )]
    VideoUnavailable,

    #[error(
        "could not read yt-dlp JSON for `{video_id}`: {source}. Pass --refresh to refetch, or run \
         `yt-dlp -J --skip-download <url>` to inspect the output."
    )]
    YtDlpJson {
        video_id: String,
        #[source]
        source: serde_json::Error,
    },

    #[error(
        "yt-dlp returned video `{actual_id}` while `{expected_id}` was requested. Retry with \
         --refresh; if it persists, pass the URL again."
    )]
    VideoIdMismatch {
        expected_id: String,
        actual_id: String,
    },

    #[error(
        "video `{video_id}` lists no caption tracks in any language. Try a video with captions, \
         or supply cookies with --yt-dlp-arg."
    )]
    NoCaptionTracks { video_id: String },

    #[error(
        "yt-dlp listed {track_count} caption track(s) for `{video_id}` but wrote no caption file. \
         It likely discarded them for a missing subs PO Token. Pass \
         `--yt-dlp-arg --extractor-args --yt-dlp-arg \"youtube:po_token=web.subs+TOKEN\"` or \
         cookies. yt-dlp said:\n{stderr}"
    )]
    CaptionsDiscarded {
        video_id: String,
        track_count: usize,
        stderr: String,
    },

    #[error(
        "no usable caption track for `{video_id}`; available languages: {available}. \
         Pass --lang <code> to choose one."
    )]
    NoUsableCaptionTrack { video_id: String, available: String },

    #[error(
        "language `{code}` is not available for `{video_id}` as a caption track or supported \
         destination language; available captions: {available}. Pass --lang with a caption code \
         or a destination language from the selector."
    )]
    RequestedLanguageUnavailable {
        video_id: String,
        code: String,
        available: String,
    },

    #[error(
        "malformed WebVTT at line {line}: {reason}. Check the caption file or refetch with --refresh."
    )]
    VttParse { line: usize, reason: String },

    #[error(
        "video `{video_id}` produced no transcript text after parsing its captions. Refetch with \
         --refresh or choose another video."
    )]
    NoTranscript { video_id: String },

    #[error(
        "could not determine the duration of `{video_id}` from metadata or cues. Refetch with \
         --refresh; if it persists, the video metadata is incomplete."
    )]
    DurationUnavailable { video_id: String },

    #[error("generation cancelled")]
    Cancelled,

    #[error("could not build the HTTP client: {source}. Check the system TLS setup.")]
    LlmClient {
        #[source]
        source: reqwest::Error,
    },

    #[error("could not encode the LLM request: {source}")]
    LlmRequestEncoding {
        #[source]
        source: serde_json::Error,
    },

    #[error("the LLM request failed after {attempts} attempt(s): {detail}")]
    LlmRequestFailed { attempts: u32, detail: String },

    #[error(
        "the summary reply was not usable: {reason}. Retry the run; if it persists, switch models."
    )]
    SummaryInvalid { reason: String },

    #[error(
        "section `{section}` failed after {attempts} generation attempt(s): {reason}. The run \
         aborts so no partial article is produced; fix the provider or prompt and retry."
    )]
    SectionGenerationFailed {
        section: String,
        attempts: u32,
        reason: String,
    },

    #[error("section `{section}` has no transcript cues in its range. Retry with --refresh.")]
    SectionTranscriptEmpty { section: String },

    #[error("could not serialize the article as JSON: {source}")]
    RenderJson {
        #[source]
        source: serde_json::Error,
    },

    #[error("could not write the article to stdout: {source}")]
    OutputWrite {
        #[source]
        source: io::Error,
    },
}

impl Error {
    /// The text a browser may see for a pipeline failure.
    ///
    /// The CLI prints the verbatim `Display` of an error, but several variants embed an absolute
    /// path or raw `yt-dlp` stderr. Those would leak the local layout to the page, so the web
    /// surface replaces them with an actionable sentence that names no path and no child output.
    /// Every other variant keeps its existing text.
    pub fn browser_message(&self) -> String {
        match self {
            Error::MissingConfigField { field, env_var, .. } => {
                format!(
                    "LLM config is missing `{field}`: set it in the config file or export `{env_var}`."
                )
            }
            Error::ConfigRead { source, .. } => format!(
                "could not read the LLM config file: {source}. Check the path and its permissions."
            ),
            Error::ConfigParse { location, .. } => {
                format!("the config file is not valid TOML {location}. Fix the reported line.")
            }
            Error::ConfigWrite { source, .. } => format!(
                "could not write the LLM config file: {source}. Check the directory permissions \
                 and free space."
            ),
            Error::CacheIo { source, .. } => format!(
                "could not read or write the caption cache: {source}. Check free space and \
                 directory permissions."
            ),
            Error::CaptionsDiscarded {
                video_id,
                track_count,
                ..
            } => format!(
                "yt-dlp listed {track_count} caption track(s) for `{video_id}` but wrote no \
                 caption file. It likely discarded them; pass cookies or a PO token."
            ),
            Error::YtDlpFailed { attempts, .. } => format!(
                "yt-dlp failed after {attempts} attempt(s). Check that the video is public and \
                 reachable, then retry."
            ),
            Error::AndroidBridge { .. } => {
                "the embedded yt-dlp bridge failed. Restart the app and retry.".to_owned()
            }
            Error::YtDlpRateLimited => "YouTube is rate limiting caption fetches from this \
                 network (HTTP 429). Wait a few minutes and retry; waiting usually clears it. If \
                 it persists, pass cookies with `--cookies-from-browser <browser>`."
                .to_owned(),
            Error::VideoUnavailable => "the video is unavailable: it is private, removed, or \
                 blocked in this region."
                .to_owned(),
            Error::EmptySearchQuery => "Enter a search term or paste a YouTube link.".to_owned(),
            Error::SearchQueryTooLong { max_length } => format!(
                "Search queries can be at most {max_length} characters. Shorten the query and \
                 retry."
            ),
            Error::SearchQueryControlCharacters => {
                "Search queries cannot contain control characters. Paste plain text or a YouTube \
                 link."
                    .to_owned()
            }
            Error::InvalidChannelInput => {
                "That is not a YouTube channel. Paste a channel URL like \
                 https://www.youtube.com/channel/UC... or the 24-character channel ID."
                    .to_owned()
            }
            Error::BrowseJson { .. } | Error::BrowseJsonShape { .. } => {
                "YouTube returned results that could not be read. Retry, or paste a video link \
                 instead."
                    .to_owned()
            }
            Error::ChannelStoreIo { source, .. } => format!(
                "could not read or write the followed channels file: {source}. Check the `~/.readyourvid` \
                 directory permissions and free space."
            ),
            Error::ChannelStoreFormat { .. } => {
                "the followed channels file is not valid. Fix or remove `~/.readyourvid/channels.json`, \
                 then reload."
                    .to_owned()
            }
            Error::Cancelled => "Generation cancelled.".to_owned(),
            _ => self.to_string(),
        }
    }
}
