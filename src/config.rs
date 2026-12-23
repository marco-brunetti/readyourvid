//! LLM client configuration, resolved from a file with environment overrides.
//!
//! Decision 20: `base_url`, `model`, and `api_key` live in the config file and can be overridden
//! by `READYOURVID_LLM_BASE_URL`, `READYOURVID_LLM_MODEL`, and `READYOURVID_LLM_API_KEY`. The API key is never logged,
//! never formatted by `Debug`, and never written to disk by this crate.
//!
//! The file is chosen by first match wins, never by merging: `--config <path>`, then
//! `./readyourvid.toml`, then `~/.readyourvid/config.toml`. An explicit path that cannot be read is an error,
//! never a fall through. When no file exists, the environment alone may satisfy the config, but
//! `HOME` is still required because the fallback path is the per-user file. A missing `HOME` is a
//! hard error only when neither `--config` nor `./readyourvid.toml` supplied a file.

use std::env;
use std::fmt;
use std::fs;
use std::io;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

pub const CONFIG_DIR_NAME: &str = ".readyourvid";
pub const CONFIG_FILE_NAME: &str = "config.toml";
/// Repo-local config file, looked up in the current working directory.
pub const REPO_CONFIG_FILE_NAME: &str = "readyourvid.toml";
pub const ENV_BASE_URL: &str = "READYOURVID_LLM_BASE_URL";
pub const ENV_MODEL: &str = "READYOURVID_LLM_MODEL";
pub const ENV_API_KEY: &str = "READYOURVID_LLM_API_KEY";
pub const ENV_PROVIDER: &str = "READYOURVID_LLM_PROVIDER";

const CHATGPT_DEFAULT_BASE_URL: &str = "https://api.openai.com/v1";
const OPENROUTER_DEFAULT_BASE_URL: &str = "https://openrouter.ai/api/v1";
const OPENCODE_DEFAULT_BASE_URL: &str = "https://opencode.ai/inference/go/openai/v1";
const ANTHROPIC_DEFAULT_BASE_URL: &str = "https://api.anthropic.com";
const GEMINI_DEFAULT_BASE_URL: &str = "https://generativelanguage.googleapis.com/v1beta";

const OAUTH_NEW_TIMEOUT_SECONDS: u64 = 180;
const OAUTH_NEW_CONTEXT_BUDGET_TOKENS: u64 = 200_000;
const OAUTH_NEW_SECTION_CONCURRENCY: u32 = 4;

const DEFAULT_TIMEOUT_SECONDS: u64 = 60;
const MIN_TIMEOUT_SECONDS: u64 = 1;

/// Decision 7 default: a transcript prompt may use this many estimated tokens.
pub const DEFAULT_CONTEXT_BUDGET_TOKENS: u64 = 100_000;
const MIN_CONTEXT_BUDGET_TOKENS: u64 = 1_000;

/// How many section requests may run at once (generation-speed decision 1).
pub const DEFAULT_SECTION_CONCURRENCY: u32 = 3;
pub const MIN_SECTION_CONCURRENCY: u32 = 1;
pub const MAX_SECTION_CONCURRENCY: u32 = 8;

/// Tokens held back from a model's advertised context window for the reply.
pub const CONTEXT_WINDOW_RESERVE_TOKENS: u64 = 2_000;

/// Whether the pipeline may skip the structure call for a chaptered video.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ProposeStructure {
    /// Use official chapters when there are enough; call the model only when there are not.
    #[default]
    Auto,
    /// Always ask the model to propose the structure.
    Always,
}

/// The LLM provider that handles inference requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Deserialize, Serialize)]
pub enum LlmProvider {
    #[serde(rename = "openai_compatible")]
    #[default]
    OpenAiCompatible,
    #[serde(rename = "chatgpt")]
    ChatGpt,
    #[serde(rename = "openrouter")]
    OpenRouter,
    #[serde(rename = "opencode")]
    OpenCode,
    #[serde(rename = "anthropic")]
    Anthropic,
    #[serde(rename = "gemini")]
    Gemini,
}

impl LlmProvider {
    pub const ALL: [Self; 6] = [
        Self::ChatGpt,
        Self::OpenRouter,
        Self::OpenCode,
        Self::Anthropic,
        Self::Gemini,
        Self::OpenAiCompatible,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::OpenAiCompatible => "openai_compatible",
            Self::ChatGpt => "chatgpt",
            Self::OpenRouter => "openrouter",
            Self::OpenCode => "opencode",
            Self::Anthropic => "anthropic",
            Self::Gemini => "gemini",
        }
    }

    /// Parse a provider name, returning `None` for an unsupported value.
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "openai_compatible" => Some(Self::OpenAiCompatible),
            "chatgpt" => Some(Self::ChatGpt),
            "openrouter" => Some(Self::OpenRouter),
            "opencode" => Some(Self::OpenCode),
            "anthropic" => Some(Self::Anthropic),
            "gemini" => Some(Self::Gemini),
            _ => None,
        }
    }

    /// Preset base URL for providers that have one; `None` means the user must supply it.
    pub fn default_base_url(self) -> Option<&'static str> {
        match self {
            Self::OpenAiCompatible => None,
            Self::ChatGpt => Some(CHATGPT_DEFAULT_BASE_URL),
            Self::OpenRouter => Some(OPENROUTER_DEFAULT_BASE_URL),
            Self::OpenCode => Some(OPENCODE_DEFAULT_BASE_URL),
            Self::Anthropic => Some(ANTHROPIC_DEFAULT_BASE_URL),
            Self::Gemini => Some(GEMINI_DEFAULT_BASE_URL),
        }
    }

    /// Whether a user-supplied API key is required by this provider.
    pub fn requires_api_key(self) -> bool {
        !matches!(self, Self::ChatGpt)
    }

    /// Whether this provider authenticates through a saved OAuth credential record.
    pub fn uses_oauth_credentials(self) -> bool {
        matches!(self, Self::ChatGpt)
    }
}

impl fmt::Display for LlmProvider {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl std::str::FromStr for LlmProvider {
    type Err = Error;

    fn from_str(value: &str) -> Result<Self> {
        Self::from_str(value).ok_or(Error::InvalidProvider)
    }
}

/// Path of the OAuth credential record that belongs to a config file.
pub fn oauth_credentials_path_for(config_path: &Path) -> PathBuf {
    PathBuf::from(format!("{}.auth.json", config_path.display()))
}

fn resolve_provider(
    file_provider: Option<LlmProvider>,
    env_value: Option<String>,
) -> Result<LlmProvider> {
    match env_value.and_then(non_empty) {
        Some(raw) => LlmProvider::from_str(&raw).ok_or(Error::InvalidProvider),
        None => Ok(file_provider.unwrap_or_default()),
    }
}

fn resolve_base_url(
    provider: LlmProvider,
    file_value: Option<String>,
    env_value: Option<String>,
    path: &Path,
) -> Result<String> {
    let value = env_value
        .and_then(non_empty)
        .or_else(|| file_value.and_then(non_empty))
        .or_else(|| provider.default_base_url().map(str::to_owned));
    let Some(value) = value else {
        return Err(Error::MissingConfigField {
            field: "base_url",
            path: path.to_path_buf(),
            env_var: ENV_BASE_URL,
        });
    };
    validate_base_url(value)
}

/// An API key that stays out of `Debug` output and logs.
#[derive(Clone, PartialEq, Eq)]
pub struct ApiKey(String);

impl ApiKey {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// Borrow the secret for a request builder. Never log or format the returned value.
    pub fn expose_secret(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for ApiKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("ApiKey(<redacted>)")
    }
}

/// OpenAI-compatible provider settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LlmConfig {
    pub base_url: String,
    pub model: String,
    pub api_key: ApiKey,
    /// Optional `reasoning_effort` sent with every chat request. Unset means the provider default.
    pub reasoning_effort: Option<String>,
}

/// Resolved configuration for one process run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub llm: LlmConfig,
    pub request_timeout: Duration,
    /// Estimated-token ceiling for a transcript prompt (decision 7).
    pub context_budget_tokens: u64,
    /// Upper bound on concurrent section requests (generation-speed decision 1).
    pub section_concurrency: u32,
    /// Whether to skip the structure call for a video with official chapters.
    pub propose_structure: ProposeStructure,
    /// Provider adapter selected for this run.
    pub provider: LlmProvider,
    /// Sibling OAuth credential record for providers that use one (currently ChatGPT).
    pub oauth_credentials_path: Option<PathBuf>,
}

/// Endpoint settings for `readyourvid models`, where the default model may be absent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelsConfig {
    pub base_url: String,
    /// The configured default model, when one is set.
    pub model: Option<String>,
    /// Provider selected for this endpoint.
    pub provider: LlmProvider,
    /// Optional API key from the config file or environment, redacted in `Debug`.
    pub api_key: Option<ApiKey>,
    /// Sibling OAuth credential record when the provider uses one.
    pub oauth_credentials_path: Option<PathBuf>,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ConfigFile {
    #[serde(skip_serializing_if = "Option::is_none")]
    provider: Option<LlmProvider>,
    #[serde(skip_serializing_if = "Option::is_none")]
    base_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    api_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    timeout_seconds: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    context_budget_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    section_concurrency: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    propose_structure: Option<ProposeStructure>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_effort: Option<String>,
}

/// Load the config using the default resolution order and the process environment.
pub fn load() -> Result<Config> {
    load_with_path(None)
}

/// Load the config, letting an explicit `--config` path take precedence over the defaults.
///
/// Resolution is first match wins and never merges files. Environment variables still override
/// individual fields of whichever file wins.
pub fn load_with_path(explicit: Option<&Path>) -> Result<Config> {
    load_with_path_and_model(explicit, None)
}

/// Load the config with an explicit model override that wins over the config file and environment.
///
/// A non-empty `model_override` satisfies the `model` requirement even when the file omits it, so
/// `--model` works without a configured default. Only when both are absent is the missing-field
/// error returned.
pub fn load_with_path_and_model(
    explicit: Option<&Path>,
    model_override: Option<&str>,
) -> Result<Config> {
    let path = resolve_for_process(explicit)?;
    load_from_with_model(&path, |name| env::var(name).ok(), model_override)
}

/// Load the endpoint needed by `readyourvid models`, without requiring an API key or default model.
pub fn load_models_with_path(explicit: Option<&Path>) -> Result<ModelsConfig> {
    let path = resolve_for_process(explicit)?;
    load_models_from(&path, |name| env::var(name).ok())
}

/// Load endpoint settings from `path`, consulting `lookup` for environment overrides.
pub fn load_models_from(
    path: &Path,
    lookup: impl Fn(&str) -> Option<String>,
) -> Result<ModelsConfig> {
    let file = read_config_file(path)?;
    let provider = resolve_provider(file.provider, lookup(ENV_PROVIDER))?;
    let base_url = resolve_base_url(provider, file.base_url, lookup(ENV_BASE_URL), path)?;
    let model = lookup(ENV_MODEL)
        .and_then(non_empty)
        .or_else(|| file.model.and_then(non_empty));
    let api_key = lookup(ENV_API_KEY)
        .and_then(non_empty)
        .or_else(|| file.api_key.and_then(non_empty))
        .map(ApiKey::new);
    let oauth_credentials_path = provider
        .uses_oauth_credentials()
        .then(|| oauth_credentials_path_for(path));
    Ok(ModelsConfig {
        base_url,
        model,
        provider,
        api_key,
        oauth_credentials_path,
    })
}

/// Resolve the config file path used by OAuth writes without requiring the file to exist.
///
/// An explicit path is returned unchanged so OAuth can create it. Without one, this follows the
/// same order as [`resolve_path`]: `<cwd>/readyourvid.toml` when it exists, then
/// `<home>/.readyourvid/config.toml`. Returns `None` when no path can be resolved.
pub fn resolve_oauth_config_path(explicit: Option<&Path>) -> Option<PathBuf> {
    if let Some(path) = explicit {
        return Some(path.to_path_buf());
    }
    let cwd = env::current_dir().ok()?;
    let repo_local = cwd.join(REPO_CONFIG_FILE_NAME);
    if is_regular_file(&repo_local).unwrap_or(false) {
        return Some(repo_local);
    }
    home_dir().map(|home| home.join(CONFIG_DIR_NAME).join(CONFIG_FILE_NAME))
}

/// Resolve the config path from an explicit path, the working directory, and home.
///
/// Precedence, first match wins:
/// 1. `explicit`, which must exist and be readable; otherwise this returns an error naming it.
/// 2. `<cwd>/readyourvid.toml`, when it exists.
/// 3. `<home>/.readyourvid/config.toml`, when it exists.
/// 4. `<home>/.readyourvid/config.toml` as a placeholder so the caller can fall back to the environment.
pub fn resolve_path(explicit: Option<&Path>, cwd: &Path, home: &Path) -> Result<PathBuf> {
    resolve_path_with_home(explicit, cwd, Some(home))
}

fn resolve_path_with_home(
    explicit: Option<&Path>,
    cwd: &Path,
    home: Option<&Path>,
) -> Result<PathBuf> {
    if let Some(path) = explicit {
        ensure_explicit_readable(path)?;
        return Ok(path.to_path_buf());
    }

    let repo_local = cwd.join(REPO_CONFIG_FILE_NAME);
    if is_regular_file(&repo_local)? {
        return Ok(repo_local);
    }

    let home = home.ok_or(Error::HomeDirectoryUnavailable)?;
    let user_config = home.join(CONFIG_DIR_NAME).join(CONFIG_FILE_NAME);
    if is_regular_file(&user_config)? {
        return Ok(user_config);
    }

    Ok(user_config)
}

fn resolve_for_process(explicit: Option<&Path>) -> Result<PathBuf> {
    // Handle the explicit path before touching the working directory, so `--config /abs/path`
    // still works when the process cannot determine a usable cwd.
    if let Some(path) = explicit {
        return resolve_path_with_home(Some(path), Path::new(""), None);
    }

    let cwd = env::current_dir().map_err(|source| Error::ConfigRead {
        path: PathBuf::from("."),
        source,
    })?;
    let home = home_dir();
    resolve_path_with_home(None, &cwd, home.as_deref())
}

fn home_dir() -> Option<PathBuf> {
    env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// `Ok(true)` only for an existing regular file; `NotFound` is `Ok(false)`.
///
/// A path that exists but is not a regular file, or whose metadata cannot be read, is a hard
/// error rather than a silent fall through to the next candidate. Readability is checked
/// separately only for an explicit `--config` path.
fn is_regular_file(path: &Path) -> Result<bool> {
    match std::fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => Ok(true),
        Ok(_) => Err(Error::ConfigRead {
            path: path.to_path_buf(),
            source: io::Error::new(
                io::ErrorKind::InvalidInput,
                "the path is not a regular file",
            ),
        }),
        Err(source) if source.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(source) => Err(Error::ConfigRead {
            path: path.to_path_buf(),
            source,
        }),
    }
}

fn ensure_explicit_readable(path: &Path) -> Result<()> {
    if !is_regular_file(path)? {
        return Err(Error::ConfigRead {
            path: path.to_path_buf(),
            source: io::Error::new(io::ErrorKind::NotFound, "the file does not exist"),
        });
    }
    std::fs::File::open(path)
        .map(|_| ())
        .map_err(|source| Error::ConfigRead {
            path: path.to_path_buf(),
            source,
        })
}

/// Load the config from `path`, consulting `lookup` for environment overrides.
///
/// A missing file is not an error; the environment may supply every field. `lookup` exists so
/// tests can supply a fixed environment without mutating the process.
pub fn load_from(path: &Path, lookup: impl Fn(&str) -> Option<String>) -> Result<Config> {
    load_from_with_model(path, lookup, None)
}

fn load_from_with_model(
    path: &Path,
    lookup: impl Fn(&str) -> Option<String>,
    model_override: Option<&str>,
) -> Result<Config> {
    let file = read_config_file(path)?;
    let provider = resolve_provider(file.provider, lookup(ENV_PROVIDER))?;
    let base_url = resolve_base_url(provider, file.base_url, lookup(ENV_BASE_URL), path)?;
    let model = match model_override
        .map(str::trim)
        .filter(|model| !model.is_empty())
    {
        Some(model) => model.to_owned(),
        None => resolve_required("model", file.model, lookup(ENV_MODEL), path, ENV_MODEL)?,
    };
    let api_key = match (
        lookup(ENV_API_KEY)
            .and_then(non_empty)
            .or_else(|| file.api_key.and_then(non_empty)),
        provider.requires_api_key(),
    ) {
        (Some(key), _) => key,
        (None, true) => {
            return Err(Error::MissingConfigField {
                field: "api_key",
                path: path.to_path_buf(),
                env_var: ENV_API_KEY,
            });
        }
        (None, false) => String::new(),
    };
    let timeout_seconds = file.timeout_seconds.unwrap_or(DEFAULT_TIMEOUT_SECONDS);
    let context_budget_tokens = file
        .context_budget_tokens
        .unwrap_or(DEFAULT_CONTEXT_BUDGET_TOKENS);
    // Keep the request fan-out inside the supported window rather than failing a run over a
    // tuning value. A non-integer or negative value is rejected by TOML parsing instead.
    let section_concurrency = file
        .section_concurrency
        .unwrap_or(DEFAULT_SECTION_CONCURRENCY)
        .clamp(MIN_SECTION_CONCURRENCY, MAX_SECTION_CONCURRENCY);
    let propose_structure = file.propose_structure.unwrap_or_default();
    let reasoning_effort = if provider == LlmProvider::ChatGpt {
        None
    } else {
        file.reasoning_effort
            .map(|value| value.trim().to_ascii_lowercase())
            .filter(|value| !value.is_empty())
    };

    if timeout_seconds < MIN_TIMEOUT_SECONDS {
        return Err(Error::InvalidTimeout {
            value: timeout_seconds,
        });
    }
    if context_budget_tokens < MIN_CONTEXT_BUDGET_TOKENS {
        return Err(Error::InvalidContextBudget {
            value: context_budget_tokens,
            minimum: MIN_CONTEXT_BUDGET_TOKENS,
        });
    }

    let oauth_credentials_path = provider
        .uses_oauth_credentials()
        .then(|| oauth_credentials_path_for(path));

    Ok(Config {
        llm: LlmConfig {
            base_url,
            model,
            api_key: ApiKey::new(api_key),
            reasoning_effort,
        },
        request_timeout: Duration::from_secs(timeout_seconds),
        context_budget_tokens,
        section_concurrency,
        propose_structure,
        provider,
        oauth_credentials_path,
    })
}

/// Clamp the configured budget to a model context the endpoint advertised.
///
/// `detected` is the model's context window in tokens, when the endpoint reported one. The
/// effective budget is the configured value, capped at the window minus the reply reserve. A
/// window too small to leave a usable budget is ignored so a bad probe cannot zero the run.
pub fn effective_context_budget(configured: u64, detected: Option<u64>) -> u64 {
    match detected {
        Some(context) => {
            let ceiling = context.saturating_sub(CONTEXT_WINDOW_RESERVE_TOKENS);
            if ceiling == 0 {
                configured
            } else {
                configured.min(ceiling)
            }
        }
        None => configured,
    }
}

fn read_config_file(path: &Path) -> Result<ConfigFile> {
    match std::fs::read_to_string(path) {
        Ok(raw) => toml::from_str(&raw).map_err(|source| Error::ConfigParse {
            path: path.to_path_buf(),
            location: parse_location(&raw, &source),
        }),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(ConfigFile::default()),
        Err(source) => Err(Error::ConfigRead {
            path: path.to_path_buf(),
            source,
        }),
    }
}

/// A line and column, never the offending source line, so a key cannot reach stderr.
fn parse_location(raw: &str, source: &toml::de::Error) -> String {
    match source.span() {
        Some(span) => {
            let (line, column) = line_column(raw, span.start);
            format!("at line {line}, column {column}")
        }
        None => "at an unknown position".to_owned(),
    }
}

fn line_column(input: &str, offset: usize) -> (usize, usize) {
    let mut offset = offset.min(input.len());
    while !input.is_char_boundary(offset) {
        offset -= 1;
    }
    let prefix = &input[..offset];
    let line = prefix.matches('\n').count() + 1;
    let column = prefix
        .rsplit('\n')
        .next()
        .map_or(1, |before| before.chars().count() + 1);
    (line, column)
}

fn resolve_required(
    field: &'static str,
    file_value: Option<String>,
    env_value: Option<String>,
    path: &Path,
    env_name: &'static str,
) -> Result<String> {
    env_value
        .and_then(non_empty)
        .or_else(|| file_value.and_then(non_empty))
        .ok_or_else(|| Error::MissingConfigField {
            field,
            path: path.to_path_buf(),
            env_var: env_name,
        })
}

fn non_empty(value: String) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn validate_base_url(base_url: String) -> Result<String> {
    let trimmed = base_url.trim_end_matches('/');
    if !trimmed.starts_with("http://") && !trimmed.starts_with("https://") {
        return Err(Error::InvalidBaseUrl);
    }
    Ok(trimmed.to_owned())
}

/// Write provider settings atomically with private permissions on Unix, preserving unrelated
/// tuning fields in an existing file.
///
/// A file created here gets OAuth-friendly defaults for timeout, context budget, and concurrency.
/// Existing files are tightened to owner-only permissions because the config may hold an API key.
/// No credential value is ever logged or included in an error message.
pub fn write_provider_config(
    path: &Path,
    provider: LlmProvider,
    base_url: &str,
    model: &str,
    api_key: Option<&str>,
) -> Result<()> {
    let base_url = validate_base_url(base_url.to_owned())?;
    let is_blank_existing_file =
        fs::metadata(path).is_ok_and(|metadata| metadata.is_file() && metadata.len() == 0);
    let mut stored = if !path.exists() || is_blank_existing_file {
        ConfigFile {
            timeout_seconds: Some(OAUTH_NEW_TIMEOUT_SECONDS),
            context_budget_tokens: Some(OAUTH_NEW_CONTEXT_BUDGET_TOKENS),
            section_concurrency: Some(OAUTH_NEW_SECTION_CONCURRENCY),
            ..ConfigFile::default()
        }
    } else {
        read_config_file(path)?
    };
    stored.provider = Some(provider);
    stored.base_url = Some(base_url);
    stored.model = Some(model.trim().to_owned());
    stored.api_key = api_key
        .map(str::trim)
        .filter(|key| !key.is_empty())
        .map(str::to_owned);
    let rendered = toml::to_string(&stored).map_err(|source| Error::ConfigWrite {
        path: path.to_path_buf(),
        source: io::Error::other(source),
    })?;
    write_private_atomic(path, &rendered).map_err(|source| Error::ConfigWrite {
        path: path.to_path_buf(),
        source,
    })
}

/// Atomically write a private file owned by the current user on Unix where supported.
pub(crate) fn write_private_atomic(path: &Path, contents: &str) -> io::Result<()> {
    let mode = if cfg!(unix) { Some(0o600) } else { None };
    atomic_write(path, contents, mode)
}

static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

fn atomic_write(path: &Path, contents: &str, unix_mode: Option<u32>) -> io::Result<()> {
    use std::fs::OpenOptions;

    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no file name"))?;
    let serial = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp = parent.join(format!(
        ".{file_name}.{}.{}.tmp",
        std::process::id(),
        serial
    ));

    let outcome = (|| -> io::Result<()> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        if let Some(mode) = unix_mode {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(mode);
        }
        let mut file = options.open(&temp)?;
        #[cfg(unix)]
        if let Some(mode) = unix_mode {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(mode))?;
        }
        #[cfg(not(unix))]
        let _ = unix_mode;
        file.write_all(contents.as_bytes())?;
        file.flush()?;
        fs::rename(&temp, path)?;
        Ok(())
    })();

    if outcome.is_err() {
        let _ = fs::remove_file(&temp);
    }
    outcome
}
