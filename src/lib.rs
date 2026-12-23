//! Turn a YouTube video into a grounded Markdown article.
//!
//! The pipeline is explicit: fetch, parse cues, propose structure, summarise, write sections,
//! render. Segmentation follows decisions 5 to 10, generation decisions 14 to 21.

#[cfg(target_os = "android")]
mod android;
pub mod article;
pub mod browse;
pub mod config;
pub mod error;
pub mod events;
pub mod llm;
pub mod oauth;
pub mod prompts;
pub mod retry;
pub mod segment;
pub mod transcript;
pub mod web;
pub mod youtube;

use std::borrow::Cow;
use std::future::Future;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use futures_util::StreamExt;
use futures_util::stream::FuturesUnordered;
use tokio::sync::watch;

pub use error::{Error, Result};

use article::{Article, ArticleSection, CompressionBand, SectionPromptRequest};
use config::ProposeStructure;
use events::{Event, EventSender, Stage};
use llm::LlmClient;
use segment::{
    ProposalContext, Section, Segmentation, build_proposal_prompt, fallback_segmentation,
    official_chapters, official_segmentation, resolve_duration, section_transcript,
    validate_proposal,
};
use transcript::Cue;
use youtube::{FetchRequest, VideoInfo, fetch_video_async, parse_video_id};

const SECTION_ATTEMPTS: u32 = 3;

/// Limits and console behaviour for the section-writing stage.
struct SectionWriteOptions {
    concurrency: u32,
    report_timing: bool,
    usage: UsageHandle,
}

/// Shared accumulator so parallel section futures can record every completion safely.
type UsageHandle = Arc<Mutex<UsageAccumulator>>;

fn new_usage_handle() -> UsageHandle {
    Arc::new(Mutex::new(UsageAccumulator::default()))
}

fn lock_usage(handle: &UsageHandle) -> MutexGuard<'_, UsageAccumulator> {
    handle.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Sums provider usage across every completion and resolves a missing price once at the end.
#[derive(Debug, Clone, Copy, Default)]
struct UsageAccumulator {
    prompt_tokens: u64,
    completion_tokens: u64,
    cached_tokens: u64,
    reasoning_tokens: u64,
    known_cost_usd: Option<f64>,
    unpriced_prompt_tokens: u64,
    unpriced_completion_tokens: u64,
    has_unpriced_completion: bool,
}

impl UsageAccumulator {
    fn record(&mut self, usage: llm::CompletionUsage) {
        self.prompt_tokens = self.prompt_tokens.saturating_add(usage.prompt_tokens);
        self.completion_tokens = self
            .completion_tokens
            .saturating_add(usage.completion_tokens);
        self.cached_tokens = self.cached_tokens.saturating_add(usage.cached_tokens);
        self.reasoning_tokens = self.reasoning_tokens.saturating_add(usage.reasoning_tokens);
        match usage.cost_usd {
            Some(cost) => {
                self.known_cost_usd = Some(self.known_cost_usd.unwrap_or(0.0) + cost);
            }
            None if usage.prompt_tokens > 0 || usage.completion_tokens > 0 => {
                self.has_unpriced_completion = true;
                self.unpriced_prompt_tokens = self
                    .unpriced_prompt_tokens
                    .saturating_add(usage.prompt_tokens);
                self.unpriced_completion_tokens = self
                    .unpriced_completion_tokens
                    .saturating_add(usage.completion_tokens);
            }
            None => {}
        }
    }

    /// Resolve a missing provider price from the endpoint catalogue, fetched at most once.
    async fn finish_async(self, config: &config::Config) -> article::Usage {
        let mut cost_usd = self.known_cost_usd;
        if self.has_unpriced_completion {
            if config.provider == config::LlmProvider::ChatGpt {
                // ChatGPT plan usage is not billed per token, so never invent a dollar amount.
                cost_usd = None;
            } else {
                let models = llm::fetch_models_for_config_async(config).await;
                match estimate_cost(
                    &models,
                    &config.llm.model,
                    self.unpriced_prompt_tokens,
                    self.unpriced_completion_tokens,
                ) {
                    Some(estimate) => {
                        cost_usd = Some(cost_usd.unwrap_or(0.0) + estimate);
                    }
                    // A partial total would undercount, so an unknown call keeps the cost unshown.
                    None => cost_usd = None,
                }
            }
        }
        article::Usage {
            prompt_tokens: self.prompt_tokens,
            completion_tokens: self.completion_tokens,
            cached_tokens: self.cached_tokens,
            reasoning_tokens: self.reasoning_tokens,
            cost_usd,
        }
    }
}

fn estimate_cost(
    models: &[llm::ModelInfo],
    model: &str,
    prompt_tokens: u64,
    completion_tokens: u64,
) -> Option<f64> {
    let info = models.iter().find(|entry| entry.id == model)?;
    let input_price = info.input_price?;
    let output_price = info.output_price?;
    Some(
        (prompt_tokens as f64 * input_price + completion_tokens as f64 * output_price)
            / 1_000_000.0,
    )
}

fn record_usage(handle: &UsageHandle, usage: llm::CompletionUsage) {
    lock_usage(handle).record(usage);
}

async fn complete_and_record_async(
    client: &LlmClient,
    prompt: &str,
    usage: &UsageHandle,
) -> Result<String> {
    let completion = client.complete_async(prompt).await?;
    record_usage(usage, completion.usage);
    Ok(completion.content)
}

/// Requested output form for the finished article (decision 21).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputFormat {
    Markdown,
    Json,
}

/// A shared cancellation flag for one cooperative generation run.
///
/// Clones observe the same flag. [`CancelToken::cancelled`] resolves immediately when already
/// cancelled and otherwise waits for the next [`CancelToken::cancel`] call, so pipeline stages
/// can drop their in-flight requests promptly without aborting a task that may still be using
/// blocking `yt-dlp` work.
#[derive(Clone, Debug)]
pub struct CancelToken {
    sender: Arc<watch::Sender<bool>>,
}

impl CancelToken {
    /// Create a token in the not-cancelled state.
    pub fn new() -> Self {
        let (sender, _receiver) = watch::channel(false);
        Self {
            sender: Arc::new(sender),
        }
    }

    /// Signal cancellation. Later calls keep the token cancelled.
    pub fn cancel(&self) {
        self.sender.send_replace(true);
    }

    /// Whether cancellation has been signalled.
    pub fn is_cancelled(&self) -> bool {
        *self.sender.borrow()
    }

    /// Resolve as soon as the token is cancelled, immediately when it already is.
    pub async fn cancelled(&self) {
        let mut receiver = self.sender.subscribe();
        let _ = receiver.wait_for(|is_cancelled| *is_cancelled).await;
    }
}

impl Default for CancelToken {
    fn default() -> Self {
        Self::new()
    }
}

/// Everything the CLI collected for one run.
#[derive(Debug, Clone)]
pub struct RunOptions {
    pub video_input: String,
    pub language: Option<String>,
    pub refresh: bool,
    pub extra_yt_dlp_args: Vec<String>,
    pub output_format: OutputFormat,
    /// Explicit config path from `--config`; `None` uses the default resolution order.
    pub config_path: Option<PathBuf>,
    /// Explicit model override from `--model`; wins over the configured default.
    pub model: Option<String>,
    /// Cooperative cancellation flag supplied by the web cache for cancellable runs.
    pub cancel: Option<CancelToken>,
}

/// Run the pipeline for the CLI: report progress on stderr, then render the finished article.
///
/// The events drive the progress lines; the returned article is the same data assembled once at
/// the end, so stdout stays exactly what it was before the event refactor.
pub async fn run_async(options: RunOptions) -> Result<()> {
    let started = Instant::now();
    let (events, mut receiver) = tokio::sync::mpsc::unbounded_channel();
    let progress = tokio::spawn(async move {
        while let Some(event) = receiver.recv().await {
            if let Some(line) = progress_line(&event) {
                eprintln!("{line}");
            }
        }
    });

    // The CLI asks for per-section timing so the progress output can carry it; the web surface
    // keeps the silent path.
    let result = generate_article_with_timing_async(&options, &events, true).await;
    drop(events);
    let _ = progress.await;

    let article = result?;
    emit(&article, options.output_format)?;
    let mut summary = format!(
        "readyourvid: article ready in {:.1}s, {} tokens",
        started.elapsed().as_secs_f64(),
        article::format_tokens(article.usage.total_tokens())
    );
    if let Some(cost) = article.usage.cost_usd {
        summary.push_str(&format!(", ${}", article::format_cost_usd(cost)));
    }
    eprintln!("{summary}");
    Ok(())
}

/// Print the endpoint's model catalogue for `readyourvid models`.
///
/// The fetch is best effort: an unreachable endpoint prints a plain notice and still exits 0.
/// The configured default model is marked so the user can compare it with the catalogue.
pub async fn run_models_async(config_path: Option<PathBuf>) -> Result<()> {
    let config = config::load_models_with_path(config_path.as_deref())?;
    // Provider credentials are optional: a public endpoint still works without a key, while
    // Anthropic, Gemini, OpenRouter, OpenCode, and generic endpoints receive a configured key.
    let api_key = config.api_key.as_ref().map(|key| key.expose_secret());
    let models = llm::fetch_models_for_provider_async(
        config.provider,
        &config.base_url,
        api_key,
        config.oauth_credentials_path.as_deref(),
    )
    .await;
    let endpoint = provider_models_endpoint(config.provider, &config.base_url);
    let rendered = render_model_list(&models, config.model.as_deref(), &endpoint);
    let mut stdout = std::io::stdout().lock();
    stdout
        .write_all(rendered.as_bytes())
        .and_then(|()| stdout.write_all(b"\n"))
        .map_err(|source| Error::OutputWrite { source })
}

fn provider_models_endpoint(provider: config::LlmProvider, base_url: &str) -> String {
    let normalized = base_url.trim_end_matches('/');
    match provider {
        config::LlmProvider::Anthropic => format!("{normalized}/v1/models?limit=1000"),
        config::LlmProvider::Gemini => format!("{normalized}/models?pageSize=1000"),
        config::LlmProvider::OpenAiCompatible
        | config::LlmProvider::OpenRouter
        | config::LlmProvider::OpenCode
        | config::LlmProvider::ChatGpt => format!("{normalized}/models"),
    }
}

fn render_model_list(
    models: &[llm::ModelInfo],
    default_model: Option<&str>,
    endpoint: &str,
) -> String {
    if models.is_empty() {
        return format!("No models were returned by {endpoint}.");
    }
    let mut lines: Vec<String> = models
        .iter()
        .map(|model| {
            let is_default = default_model == Some(model.id.as_str());
            render_model_line(model, is_default)
        })
        .collect();
    if let Some(default) = default_model
        && !models.iter().any(|model| model.id == default)
    {
        lines.push(format!(
            "Configured default model `{default}` is not in the list returned by {endpoint}."
        ));
    }
    lines.join("\n")
}

fn render_model_line(model: &llm::ModelInfo, is_default: bool) -> String {
    let mut line = model.id.clone();
    if let Some(name) = &model.name {
        line.push_str(&format!("  name: {name}"));
    }
    if let Some(context) = model.context_length {
        line.push_str(&format!("  context: {context}"));
    }
    if let Some(input) = model.input_price {
        line.push_str(&format!("  input: {}/M", format_price(input)));
    }
    if let Some(output) = model.output_price {
        line.push_str(&format!("  output: {}/M", format_price(output)));
    }
    if is_default {
        line.push_str("  [default]");
    }
    line
}

fn format_price(value: f64) -> String {
    let rounded = format!("{value:.4}");
    let trimmed = rounded.trim_end_matches('0');
    let fraction = trimmed.split_once('.').map_or("", |(_, fraction)| fraction);
    let text = if fraction.len() < 2 {
        format!("{trimmed}{}", "0".repeat(2 - fraction.len()))
    } else {
        trimmed.to_owned()
    };
    format!("${text}")
}

/// Core entry point: run the pipeline and report each event in order.
///
/// Events are `stage` per pipeline phase, `summary`, `key_points`, one `section` per section, and
/// `done`. A failed run sends
/// one `error` event with the user-facing message and returns the same error, so a caller can
/// choose to print it or forward it.
pub async fn generate_article_async(options: &RunOptions, events: &EventSender) -> Result<Article> {
    generate_article_with_timing_async(options, events, false).await
}

/// Generate with a preloaded config so validation, cache identity, and the provider client all
/// use the same provider snapshot.
pub(crate) async fn generate_article_with_config_async(
    options: &RunOptions,
    config: &config::Config,
    events: &EventSender,
) -> Result<Article> {
    let result = generate_pipeline_with_config_async(options, config, events, false).await;
    report_article_result(events, result)
}

/// Shared entry that also decides whether section timings reach stderr.
async fn generate_article_with_timing_async(
    options: &RunOptions,
    events: &EventSender,
    report_timing: bool,
) -> Result<Article> {
    let result = generate_pipeline_async(options, events, report_timing).await;
    report_article_result(events, result)
}

fn report_article_result(events: &EventSender, result: Result<Article>) -> Result<Article> {
    match result {
        Ok(article) => {
            report(
                events,
                Event::Stage {
                    stage: Stage::Ready,
                },
            );
            let usage = article.usage;
            report(
                events,
                Event::Done {
                    usage,
                    session: usage,
                },
            );
            Ok(article)
        }
        Err(error) => {
            // The event is the web surface's copy, so it uses the path-free mapping. The CLI
            // still prints the verbatim `Display` of the returned error.
            report(
                events,
                Event::Error {
                    message: error.browser_message(),
                },
            );
            Err(error)
        }
    }
}

/// Await one pipeline stage, dropping its future when cancellation is requested.
async fn with_cancel<T>(
    cancel: Option<&CancelToken>,
    future: impl Future<Output = Result<T>>,
) -> Result<T> {
    let Some(token) = cancel else {
        return future.await;
    };
    if token.is_cancelled() {
        return Err(Error::Cancelled);
    }
    tokio::select! {
        biased;
        () = token.cancelled() => Err(Error::Cancelled),
        result = future => result,
    }
}

fn is_cancelled(cancel: Option<&CancelToken>) -> bool {
    cancel.is_some_and(CancelToken::is_cancelled)
}

async fn generate_pipeline_async(
    options: &RunOptions,
    events: &EventSender,
    report_timing: bool,
) -> Result<Article> {
    generate_pipeline_with_optional_config_async(options, None, events, report_timing).await
}

async fn generate_pipeline_with_config_async(
    options: &RunOptions,
    config: &config::Config,
    events: &EventSender,
    report_timing: bool,
) -> Result<Article> {
    generate_pipeline_with_optional_config_async(options, Some(config), events, report_timing).await
}

async fn generate_pipeline_with_optional_config_async(
    options: &RunOptions,
    preloaded_config: Option<&config::Config>,
    events: &EventSender,
    report_timing: bool,
) -> Result<Article> {
    if is_cancelled(options.cancel.as_ref()) {
        return Err(Error::Cancelled);
    }
    let video_id = parse_video_id(&options.video_input)?;
    let config: Cow<'_, config::Config> = match preloaded_config {
        Some(config) => {
            let model_override = options
                .model
                .as_deref()
                .map(str::trim)
                .filter(|model| !model.is_empty());
            match model_override {
                Some(model) if config.llm.model != model => {
                    let mut config = config.clone();
                    config.llm.model = model.to_owned();
                    Cow::Owned(config)
                }
                _ => Cow::Borrowed(config),
            }
        }
        None => Cow::Owned(config::load_with_path_and_model(
            options.config_path.as_deref(),
            options.model.as_deref(),
        )?),
    };
    let config = config.as_ref();
    let client = LlmClient::new_for_config(config)?;
    let usage = new_usage_handle();

    report(
        events,
        Event::Stage {
            stage: Stage::ReadingTranscript,
        },
    );
    // The capability probe runs alongside the fetch so its short timeout never delays a run.
    let request = FetchRequest {
        video_id: &video_id,
        language: options.language.as_deref(),
        refresh: options.refresh,
        extra_args: &options.extra_yt_dlp_args,
    };
    let (artifacts, detected_context) = tokio::join!(
        fetch_video_async(&request),
        client.probe_context_length_async()
    );
    // Never drop the fetch future mid-blocking; let yt-dlp finish, then report cancellation.
    if is_cancelled(options.cancel.as_ref()) {
        return Err(Error::Cancelled);
    }
    let artifacts = artifacts?;
    let context_budget_tokens =
        config::effective_context_budget(config.context_budget_tokens, detected_context);
    // Warn only when the effective budget is below the configured one. A failed probe and a
    // window too small to be usable both leave the configured value untouched, so they stay
    // silent, while any real clamp warns exactly once.
    if context_budget_tokens < config.context_budget_tokens {
        eprintln!(
            "readyourvid: warning: context_budget_tokens {} exceeds the model's usable context; using \
             {context_budget_tokens} instead",
            config.context_budget_tokens
        );
    }

    let cues = transcript::parse_vtt(&artifacts.vtt)?;
    if cues.iter().all(Cue::is_empty) {
        return Err(Error::NoTranscript {
            video_id: video_id.clone(),
        });
    }
    if is_cancelled(options.cancel.as_ref()) {
        return Err(Error::Cancelled);
    }
    let duration =
        resolve_duration(&artifacts.info, &cues).ok_or_else(|| Error::DurationUnavailable {
            video_id: video_id.clone(),
        })?;
    let official = official_chapters(&artifacts.info, duration);
    let context = ProposalContext {
        cues: &cues,
        duration,
        official: official.as_deref(),
    };

    let title = video_title(&artifacts.info, &video_id);
    report(
        events,
        Event::Stage {
            stage: Stage::ProposingStructure,
        },
    );
    let segmentation = match config.propose_structure {
        ProposeStructure::Auto => match official_segmentation(&context) {
            Some(segmentation) => segmentation,
            None => {
                with_cancel(
                    options.cancel.as_ref(),
                    propose_segmentation_async(
                        &client,
                        context_budget_tokens,
                        &title,
                        &artifacts.output_language,
                        &context,
                        &usage,
                    ),
                )
                .await?
            }
        },
        ProposeStructure::Always => {
            with_cancel(
                options.cancel.as_ref(),
                propose_segmentation_async(
                    &client,
                    context_budget_tokens,
                    &title,
                    &artifacts.output_language,
                    &context,
                    &usage,
                ),
            )
            .await?
        }
    };
    if is_cancelled(options.cancel.as_ref()) {
        return Err(Error::Cancelled);
    }
    report(
        events,
        Event::Stage {
            stage: Stage::Summarising,
        },
    );
    let summary = with_cancel(
        options.cancel.as_ref(),
        summarise_async(
            &client,
            &title,
            &context,
            &segmentation,
            &artifacts.output_language,
            &usage,
        ),
    )
    .await?;
    report(
        events,
        Event::Summary {
            summary: summary.summary.clone(),
        },
    );
    report(
        events,
        Event::Stage {
            stage: Stage::KeyPoints,
        },
    );
    report(
        events,
        Event::KeyPoints {
            key_points: summary.key_points.clone(),
        },
    );

    let video_url = format!("https://www.youtube.com/watch?v={video_id}");
    report(
        events,
        Event::Stage {
            stage: Stage::WritingSections,
        },
    );
    let sections = with_cancel(
        options.cancel.as_ref(),
        write_sections_async(
            &client,
            &context,
            &segmentation,
            &video_url,
            &artifacts.output_language,
            events,
            SectionWriteOptions {
                concurrency: config.section_concurrency,
                report_timing,
                usage: usage.clone(),
            },
        ),
    )
    .await?;

    if is_cancelled(options.cancel.as_ref()) {
        return Err(Error::Cancelled);
    }
    let usage_snapshot = {
        let guard = lock_usage(&usage);
        *guard
    };
    let usage_summary = usage_snapshot.finish_async(config).await;
    if is_cancelled(options.cancel.as_ref()) {
        return Err(Error::Cancelled);
    }

    Ok(Article {
        title,
        url: video_url,
        video_id,
        language: artifacts.output_language.clone(),
        segmentation: segmentation.mode,
        prompt_hash: prompts::prompt_hash(),
        model: config.llm.model.clone(),
        compression_band: CompressionBand::standard(),
        usage: usage_summary,
        summary,
        sections,
    })
}

/// A dropped consumer must never fail or block generation, so send errors are ignored on purpose.
fn report(events: &EventSender, event: Event) {
    let _ = events.send(event);
}

fn progress_line(event: &Event) -> Option<String> {
    match event {
        Event::Stage { stage } => Some(stage_progress_line(*stage).to_owned()),
        Event::Summary { .. } => Some("readyourvid: summary ready".to_owned()),
        Event::KeyPoints { .. } => Some("readyourvid: key points ready".to_owned()),
        // Section lines are printed by the section writer because only it knows each duration.
        Event::Section { .. } => None,
        Event::Done { .. } | Event::Error { .. } => None,
    }
}

fn stage_progress_line(stage: Stage) -> &'static str {
    match stage {
        Stage::ReadingTranscript => "readyourvid: reading transcript",
        Stage::ProposingStructure => "readyourvid: proposing structure",
        Stage::Summarising => "readyourvid: summarising",
        Stage::KeyPoints => "readyourvid: writing key points",
        Stage::WritingSections => "readyourvid: writing sections",
        Stage::Ready => "readyourvid: ready",
    }
}

async fn propose_segmentation_async(
    client: &LlmClient,
    context_budget_tokens: u64,
    title: &str,
    language: &str,
    context: &ProposalContext<'_>,
    usage: &UsageHandle,
) -> Result<Segmentation> {
    let prompt = build_proposal_prompt(title, language, context, None);
    ensure_budget(&prompt, context_budget_tokens)?;

    let first = complete_and_record_async(client, &prompt, usage).await?;
    match validate_proposal(&first, context) {
        Ok(segmentation) => Ok(segmentation),
        Err(rejection) => {
            let retry_prompt =
                build_proposal_prompt(title, language, context, Some(&rejection.reason));
            let second = complete_and_record_async(client, &retry_prompt, usage).await?;
            match validate_proposal(&second, context) {
                Ok(segmentation) => Ok(segmentation),
                Err(second) => {
                    let fallback = if context.official.is_some() {
                        "Using the official chapters, one section per chapter."
                    } else {
                        "Using five-minute windows."
                    };
                    eprintln!(
                        "readyourvid: warning: structure proposal rejected after one retry: {second}. \
                         {fallback}"
                    );
                    Ok(fallback_segmentation(context))
                }
            }
        }
    }
}

async fn summarise_async(
    client: &LlmClient,
    title: &str,
    context: &ProposalContext<'_>,
    segmentation: &Segmentation,
    language: &str,
    usage: &UsageHandle,
) -> Result<article::Summary> {
    let section_titles: Vec<String> = segmentation
        .sections
        .iter()
        .map(|section| section.title.clone())
        .collect();
    let transcript = transcript::render_transcript(context.cues);
    let prompt = article::build_summary_prompt(
        title,
        context.duration,
        language,
        &section_titles,
        &transcript,
    );
    let raw = complete_and_record_async(client, &prompt, usage).await?;
    let mut summary =
        article::parse_summary(&raw).map_err(|reason| Error::SummaryInvalid { reason })?;
    for link in article::sanitize_summary(&mut summary, context.duration) {
        eprintln!(
            "readyourvid: warning: stripped timestamp link `{}` from {}",
            link.text, link.location
        );
    }
    Ok(summary)
}

/// Write every section with bounded concurrency, emitting events in index order.
///
/// Up to `concurrency` section futures run at once. Each future returns its index and either its
/// prose with the measured duration or an error; finished results are buffered by index and only
/// emitted once every lower index has been emitted, so the article always fills top to bottom.
/// The first error drops the remaining futures and is returned, so no later section renders.
/// `concurrency == 1` keeps exactly one future in flight, matching the previous sequential run.
async fn write_sections_async(
    client: &LlmClient,
    context: &ProposalContext<'_>,
    segmentation: &Segmentation,
    video_url: &str,
    language: &str,
    events: &EventSender,
    options: SectionWriteOptions,
) -> Result<Vec<ArticleSection>> {
    let SectionWriteOptions {
        concurrency,
        report_timing,
        usage,
    } = options;
    let total = segmentation.sections.len();
    let transcripts: Vec<String> = segmentation
        .sections
        .iter()
        .map(|section| section_transcript(context.cues, section))
        .collect();
    let window = concurrency.max(1) as usize;

    let mut tasks = FuturesUnordered::new();
    let mut results: Vec<Option<(String, f64)>> = (0..total).map(|_| None).collect();
    let mut sections = Vec::with_capacity(total);
    let mut next_to_schedule = 0;
    let mut next_to_emit = 0;

    // Seed the window; the loop below adds exactly one future per completion, so at most `window`
    // futures are ever in flight.
    while next_to_schedule < total && next_to_schedule < window {
        tasks.push(run_section_task(
            next_to_schedule,
            client,
            &segmentation.sections[next_to_schedule],
            &transcripts[next_to_schedule],
            video_url,
            language,
            usage.clone(),
        ));
        next_to_schedule += 1;
    }

    while next_to_emit < total {
        while next_to_emit < total {
            let Some((prose, seconds)) = results[next_to_emit].take() else {
                break;
            };
            let section = &segmentation.sections[next_to_emit];
            report(
                events,
                Event::Section {
                    index: next_to_emit + 1,
                    total,
                    title: section.title.clone(),
                    start: section.start,
                    end: section.end,
                    prose: prose.clone(),
                },
            );
            if report_timing {
                eprintln!(
                    "readyourvid: section {}/{total}: {} ({seconds:.1}s)",
                    next_to_emit + 1,
                    section.title
                );
            }
            sections.push(ArticleSection {
                section: section.clone(),
                prose,
            });
            next_to_emit += 1;
        }
        if next_to_emit == total {
            break;
        }

        let Some((index, outcome)) = tasks.next().await else {
            break;
        };
        match outcome {
            Ok(done) => results[index] = Some(done),
            // Dropping `tasks` here cancels every future still in flight.
            Err(error) => return Err(error),
        }
        if next_to_schedule < total {
            tasks.push(run_section_task(
                next_to_schedule,
                client,
                &segmentation.sections[next_to_schedule],
                &transcripts[next_to_schedule],
                video_url,
                language,
                usage.clone(),
            ));
            next_to_schedule += 1;
        }
    }

    if next_to_emit < total {
        return Err(Error::SectionGenerationFailed {
            section: segmentation.sections[next_to_emit].title.clone(),
            attempts: 0,
            reason: "a section task ended without producing a result".to_owned(),
        });
    }
    Ok(sections)
}

/// Run one section's retries and grounding checks, returning its index and elapsed seconds.
async fn run_section_task(
    index: usize,
    client: &LlmClient,
    section: &Section,
    transcript: &str,
    video_url: &str,
    language: &str,
    usage: UsageHandle,
) -> (usize, Result<(String, f64)>) {
    if transcript.is_empty() {
        return (
            index,
            Err(Error::SectionTranscriptEmpty {
                section: section.title.clone(),
            }),
        );
    }
    let target_words = article::target_word_count(article::count_words(transcript));
    let started = Instant::now();
    let outcome = generate_section_prose(
        client,
        section,
        transcript,
        target_words,
        video_url,
        language,
        &usage,
    )
    .await;
    let seconds = started.elapsed().as_secs_f64();
    (index, outcome.map(|prose| (prose, seconds)))
}

async fn generate_section_prose(
    client: &LlmClient,
    section: &Section,
    transcript: &str,
    target_words: usize,
    video_url: &str,
    language: &str,
    usage: &UsageHandle,
) -> Result<String> {
    let mut rejection: Option<String> = None;

    for attempt in 1..=SECTION_ATTEMPTS {
        let prompt = article::build_section_prompt(&SectionPromptRequest {
            title: &section.title,
            section,
            video_url,
            language,
            transcript,
            target_words,
            rejection: rejection.as_deref(),
        });
        let raw = match complete_and_record_async(client, &prompt, usage).await {
            Ok(raw) => raw,
            Err(error) => {
                // Keep the provider's own attempt count, but label the outer count as
                // generation attempts so the two numbers cannot be read as one total.
                let reason = match error {
                    Error::LlmRequestFailed { attempts, detail } => {
                        format!("the provider request failed after {attempts} attempt(s): {detail}")
                    }
                    other => other.to_string(),
                };
                return Err(Error::SectionGenerationFailed {
                    section: section.title.clone(),
                    attempts: attempt,
                    reason,
                });
            }
        };

        let mut prose = article::clean_section_prose(&raw);
        if prose.is_empty() {
            rejection = Some("the reply was empty".to_owned());
            continue;
        }

        // A timestamp-looking link that fails the strict `t=` grammar is not a citation, so it is
        // stripped immediately rather than allowed through the range check.
        let invalid = article::invalid_timestamp_links(&prose);
        if !invalid.is_empty() {
            eprintln!(
                "readyourvid: warning: stripped {} invalid timestamp link(s) from section `{}`",
                invalid.len(),
                section.title
            );
            let spans: Vec<article::LinkSpan> = invalid
                .iter()
                .map(article::InvalidTimestampLink::span)
                .collect();
            prose = article::strip_link_spans(&prose, &spans);
            if prose.trim().is_empty() {
                rejection = Some("the reply contained only invalid citation links".to_owned());
                continue;
            }
        }

        let links = article::timestamp_links(&prose);
        let out_of_range = article::out_of_range_links(&links, section.start, section.end);
        if out_of_range.is_empty() {
            return Ok(prose);
        }
        if attempt == 1 {
            let link = &out_of_range[0];
            rejection = Some(format!(
                "the link `{}` points to {} seconds, outside this section ({} to {}). \
                 Use only timestamps inside the range.",
                link.text,
                link.seconds,
                transcript::format_timestamp(section.start),
                transcript::format_timestamp(section.end)
            ));
            continue;
        }

        eprintln!(
            "readyourvid: warning: stripped {} out-of-range timestamp link(s) from section `{}`",
            out_of_range.len(),
            section.title
        );
        return Ok(article::strip_timestamp_links(&prose, &out_of_range));
    }

    Err(Error::SectionGenerationFailed {
        section: section.title.clone(),
        attempts: SECTION_ATTEMPTS,
        reason: rejection.unwrap_or_else(|| "no usable prose".to_owned()),
    })
}

fn ensure_budget(prompt: &str, limit_tokens: u64) -> Result<()> {
    let measured_tokens = llm::estimate_tokens(prompt);
    if measured_tokens > limit_tokens {
        return Err(Error::ContextBudgetExceeded {
            measured_tokens,
            limit_tokens,
        });
    }
    Ok(())
}

fn video_title(info: &VideoInfo, video_id: &str) -> String {
    info.title
        .as_deref()
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("YouTube video {video_id}"))
}

fn emit(article: &Article, format: OutputFormat) -> Result<()> {
    let rendered = match format {
        OutputFormat::Markdown => article.render_markdown(),
        OutputFormat::Json => article.render_json()?,
    };
    let mut stdout = std::io::stdout().lock();
    stdout
        .write_all(rendered.as_bytes())
        .and_then(|()| stdout.write_all(b"\n"))
        .map_err(|source| Error::OutputWrite { source })
}
