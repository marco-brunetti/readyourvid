//! Shared `yt-dlp` process runner: retry policy, stderr tail, and failure classification.
//!
//! Ingestion runs `yt-dlp` in the video cache directory; browse runs it in the inherited working
//! directory. Both share the same two-attempt policy and stderr classification so a rate limit,
//! unavailable video, or generic failure behaves the same on every surface.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
#[cfg(not(target_os = "android"))]
use std::process::Command;
use std::time::Duration;

use crate::error::{Error, Result};
use crate::retry::{RetryPolicy, with_backoff};

pub const YT_DLP_BINARY: &str = "yt-dlp";

/// Decision 26: yt-dlp gets two attempts.
pub const YT_DLP_ATTEMPTS: u32 = 2;
pub const YT_DLP_BACKOFF: Duration = Duration::from_millis(500);

const STDERR_TAIL_LINES: usize = 30;

/// Captured output from one `yt-dlp` invocation, from a child process or the Android bridge.
pub(crate) struct RunOutput {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    /// Exit code from the process or bridge; `None` when a child process ended by signal.
    pub exit_code: Option<i32>,
}

impl RunOutput {
    fn is_success(&self) -> bool {
        self.exit_code == Some(0)
    }
}

/// Lowercase fragments yt-dlp writes to stderr when YouTube throttles a request.
const RATE_LIMIT_MARKERS: &[&str] = &[
    "http error 429",
    "too many requests",
    "429 too many requests",
];

/// Lowercase fragments yt-dlp writes to stderr when the video itself cannot be fetched.
const UNAVAILABLE_MARKERS: &[&str] = &[
    "this video is unavailable",
    "private video",
    "video unavailable",
    "video removed",
    "has been removed",
    "was removed by the uploader",
    "age-restricted",
    "age restricted",
    "confirm your age",
];

/// Run `yt-dlp` with the shared retry policy and failure classification.
///
/// `directory` sets the child working directory when the caller needs one (ingestion uses the
/// per-video cache directory); `None` inherits the current working directory.
pub(crate) async fn run_yt_dlp_with_retries(
    args: Vec<OsString>,
    directory: Option<PathBuf>,
) -> Result<RunOutput> {
    let policy = RetryPolicy::new(YT_DLP_ATTEMPTS, YT_DLP_BACKOFF);
    let outcome = with_backoff(policy, AttemptError::is_retryable, move |_attempt| {
        let args = args.clone();
        let directory = directory.clone();
        async move {
            tokio::task::spawn_blocking(move || run_yt_dlp(&args, directory.as_deref()))
                .await
                .map_err(|join_error| AttemptError::Spawn(io::Error::other(join_error)))?
        }
    })
    .await;

    outcome.map_err(|failure| map_attempt_failure(failure.attempts, failure.last))
}

#[cfg(not(target_os = "android"))]
fn run_yt_dlp(
    args: &[OsString],
    directory: Option<&Path>,
) -> std::result::Result<RunOutput, AttemptError> {
    let mut command = Command::new(YT_DLP_BINARY);
    command.args(args);
    if let Some(directory) = directory {
        command.current_dir(directory);
    }
    let output = command.output().map_err(AttemptError::Spawn)?;
    let run_output = RunOutput {
        stdout: output.stdout,
        stderr: output.stderr,
        exit_code: output.status.code(),
    };
    check_exit(run_output)
}

#[cfg(target_os = "android")]
fn run_yt_dlp(
    args: &[OsString],
    directory: Option<&Path>,
) -> std::result::Result<RunOutput, AttemptError> {
    let output =
        crate::android::run_yt_dlp_python(args, directory).map_err(AttemptError::Bridge)?;
    check_exit(output)
}

fn check_exit(output: RunOutput) -> std::result::Result<RunOutput, AttemptError> {
    if output.is_success() {
        return Ok(output);
    }
    Err(AttemptError::Exit {
        code: output.exit_code,
        stderr: tail_stderr(&output.stderr),
    })
}

fn map_attempt_failure(attempts: u32, error: AttemptError) -> Error {
    match error {
        AttemptError::Spawn(source) => Error::YtDlpSpawn { attempts, source },
        #[cfg(target_os = "android")]
        AttemptError::Bridge(source) => Error::AndroidBridge {
            detail: source.to_string(),
        },
        AttemptError::Exit { code, stderr } => match classify_stderr(&stderr) {
            FailureClass::RateLimited => Error::YtDlpRateLimited,
            FailureClass::Unavailable => Error::VideoUnavailable,
            FailureClass::Generic => {
                let status = code.map_or_else(|| "a signal".to_owned(), |code| code.to_string());
                Error::YtDlpFailed {
                    attempts,
                    detail: format!("exit status {status}\n{stderr}"),
                }
            }
        },
    }
}

/// yt-dlp exits non-zero for every failure, so the stderr text is the only signal we get.
fn classify_stderr(stderr: &str) -> FailureClass {
    let lower = stderr.to_ascii_lowercase();
    if RATE_LIMIT_MARKERS
        .iter()
        .any(|marker| lower.contains(marker))
    {
        return FailureClass::RateLimited;
    }
    if UNAVAILABLE_MARKERS
        .iter()
        .any(|marker| lower.contains(marker))
    {
        return FailureClass::Unavailable;
    }
    FailureClass::Generic
}

pub(crate) fn tail_stderr(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let lines: Vec<&str> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    if lines.is_empty() {
        return "yt-dlp printed no diagnostics".to_owned();
    }
    let start = lines.len().saturating_sub(STDERR_TAIL_LINES);
    lines[start..].join("\n")
}

enum AttemptError {
    Spawn(io::Error),
    #[cfg(target_os = "android")]
    Bridge(io::Error),
    Exit {
        code: Option<i32>,
        stderr: String,
    },
}

impl AttemptError {
    /// Only transient failures retry; a rate limit or an unavailable video would just spend more
    /// requests against the same answer, and a missing JNI bridge will not appear on retry.
    fn is_retryable(&self) -> bool {
        match self {
            AttemptError::Spawn(_) => true,
            #[cfg(target_os = "android")]
            AttemptError::Bridge(_) => false,
            AttemptError::Exit { .. } => matches!(self.failure_class(), FailureClass::Generic),
        }
    }

    fn failure_class(&self) -> FailureClass {
        match self {
            AttemptError::Spawn(_) => FailureClass::Generic,
            #[cfg(target_os = "android")]
            AttemptError::Bridge(_) => FailureClass::Generic,
            AttemptError::Exit { stderr, .. } => classify_stderr(stderr),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FailureClass {
    RateLimited,
    Unavailable,
    Generic,
}
