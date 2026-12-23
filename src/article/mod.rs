//! Article assembly: summary, section prose, grounding check, and rendering.
//!
//! Decisions 15, 17, 18, and 21. Markdown goes to stdout with YAML front matter; `--json` emits
//! the same data structurally. A timestamp link outside its section is retried once and then
//! stripped, keeping the prose. The word band is recorded per article.

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::llm;
use crate::prompts;
use crate::segment::{Section, SegmentationMode};
use crate::transcript::format_timestamp;

pub const MIN_SECTION_WORDS: usize = 120;
pub const MAX_SECTION_WORDS: usize = 400;
pub const SOURCE_WORDS_PER_TARGET_WORD: usize = 4;

/// Summary and key points generated before any section prose (decision 16).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Summary {
    pub summary: String,
    pub key_points: Vec<String>,
}

/// The clamp applied to every section target (decision 18).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct CompressionBand {
    pub min_words: usize,
    pub max_words: usize,
}

impl CompressionBand {
    pub const fn standard() -> Self {
        Self {
            min_words: MIN_SECTION_WORDS,
            max_words: MAX_SECTION_WORDS,
        }
    }
}

/// One rendered section with its prose.
#[derive(Debug, Clone, Serialize)]
pub struct ArticleSection {
    #[serde(flatten)]
    pub section: Section,
    pub prose: String,
}

/// Tokens and money spent by one article or accumulated over a server session.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub cached_tokens: u64,
    pub reasoning_tokens: u64,
    pub cost_usd: Option<f64>,
}

impl Usage {
    /// Prompt plus completion tokens; the number shown as the article's token count.
    pub fn total_tokens(&self) -> u64 {
        self.prompt_tokens.saturating_add(self.completion_tokens)
    }
}

/// Everything the renderer needs, and everything `--json` emits (decision 21).
#[derive(Debug, Clone, Serialize)]
pub struct Article {
    pub title: String,
    pub url: String,
    pub video_id: String,
    pub language: String,
    pub segmentation: SegmentationMode,
    pub prompt_hash: String,
    pub model: String,
    pub compression_band: CompressionBand,
    pub usage: Usage,
    pub summary: Summary,
    pub sections: Vec<ArticleSection>,
}

/// One Markdown timestamp link found in section prose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimestampLink {
    pub start: usize,
    pub end: usize,
    pub text: String,
    pub seconds: u64,
}

/// Request for one section prompt.
#[derive(Debug, Clone, Copy)]
pub struct SectionPromptRequest<'a> {
    pub title: &'a str,
    pub section: &'a Section,
    pub video_url: &'a str,
    pub language: &'a str,
    pub transcript: &'a str,
    pub target_words: usize,
    pub rejection: Option<&'a str>,
}

impl Article {
    /// Render YAML front matter plus the Markdown body, without a trailing newline.
    pub fn render_markdown(&self) -> String {
        let mut output = String::new();
        output.push_str("---\n");
        output.push_str(&format!("title: {}\n", yaml_quote(&self.title)));
        output.push_str(&format!("url: {}\n", yaml_quote(&self.url)));
        output.push_str(&format!("video_id: {}\n", yaml_quote(&self.video_id)));
        output.push_str(&format!("language: {}\n", yaml_quote(&self.language)));
        output.push_str(&format!("section_count: {}\n", self.sections.len()));
        output.push_str(&format!("segmentation: {}\n", self.segmentation.as_str()));
        output.push_str(&format!("prompt_hash: {}\n", yaml_quote(&self.prompt_hash)));
        output.push_str(&format!("model: {}\n", yaml_quote(&self.model)));
        output.push_str(&format!(
            "compression_band: \"{}-{}\"\n",
            self.compression_band.min_words, self.compression_band.max_words
        ));
        output.push_str(&format!("tokens: {}\n", self.usage.total_tokens()));
        if let Some(cost) = self.usage.cost_usd {
            output.push_str(&format!("cost_usd: \"{}\"\n", format_cost_usd(cost)));
        }
        output.push_str("---\n\n");

        output.push_str(&format!("# {}\n\n", single_line(&self.title)));
        output.push_str("## Summary\n\n");
        output.push_str(self.summary.summary.trim());
        output.push_str("\n\n## Key points\n\n");
        for point in &self.summary.key_points {
            output.push_str(&format!("- {}\n", point.trim()));
        }
        for section in &self.sections {
            output.push_str(&format!(
                "\n## {}\n\n{}\n",
                single_line(&section.section.title),
                section.prose.trim()
            ));
        }
        output.trim_end().to_owned()
    }

    /// Render the same data as pretty JSON, without a trailing newline.
    pub fn render_json(&self) -> Result<String> {
        let document = JsonArticle {
            article: self,
            section_count: self.sections.len(),
        };
        serde_json::to_string_pretty(&document).map_err(|source| Error::RenderJson { source })
    }
}

/// Parse the summary reply, rejecting missing or empty fields.
pub fn parse_summary(raw: &str) -> std::result::Result<Summary, String> {
    let json = llm::json_text(raw);
    let document: SummaryDocument = serde_json::from_str(json)
        .map_err(|error| format!("could not parse summary JSON: {error}"))?;
    let summary = document.summary.trim().to_owned();
    if summary.is_empty() {
        return Err("the summary is empty".to_owned());
    }
    let key_points: Vec<String> = document
        .key_points
        .into_iter()
        .map(|point| point.trim().to_owned())
        .filter(|point| !point.is_empty())
        .collect();
    if key_points.is_empty() {
        return Err("the reply has no key points".to_owned());
    }
    Ok(Summary {
        summary,
        key_points,
    })
}

/// A timestamp link removed from the summary or one of its key points.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StrippedSummaryLink {
    pub location: String,
    pub text: String,
}

/// Strip malformed and out-of-range timestamp links from a summary and its key points.
///
/// The whole article is the range, `0 <= seconds < duration`, because a summary may cite
/// anywhere in the video. Returns one entry per stripped link so the caller can warn once for
/// each, naming the summary or key point.
pub fn sanitize_summary(summary: &mut Summary, duration: f64) -> Vec<StrippedSummaryLink> {
    let mut stripped = Vec::new();
    sanitize_summary_text(&mut summary.summary, "summary", duration, &mut stripped);
    for (index, point) in summary.key_points.iter_mut().enumerate() {
        let location = format!("key point {}", index + 1);
        sanitize_summary_text(point, &location, duration, &mut stripped);
    }
    stripped
}

fn sanitize_summary_text(
    text: &mut String,
    location: &str,
    duration: f64,
    stripped: &mut Vec<StrippedSummaryLink>,
) {
    let invalid = invalid_timestamp_links(text);
    if !invalid.is_empty() {
        for link in &invalid {
            stripped.push(StrippedSummaryLink {
                location: location.to_owned(),
                text: link.text.clone(),
            });
        }
        let spans: Vec<LinkSpan> = invalid.iter().map(InvalidTimestampLink::span).collect();
        *text = strip_link_spans(text.as_str(), &spans);
    }

    let links = timestamp_links(text);
    let out_of_range = out_of_range_links(&links, 0.0, duration);
    if !out_of_range.is_empty() {
        for link in &out_of_range {
            stripped.push(StrippedSummaryLink {
                location: location.to_owned(),
                text: link.text.clone(),
            });
        }
        let spans: Vec<LinkSpan> = out_of_range.iter().map(TimestampLink::span).collect();
        *text = strip_link_spans(text.as_str(), &spans);
    }
}

/// Strip code fences and surrounding whitespace from section prose.
pub fn clean_section_prose(raw: &str) -> String {
    llm::strip_code_fences(raw).trim().to_owned()
}

/// Count whitespace-separated words in section source text.
pub fn count_words(text: &str) -> usize {
    text.split_whitespace().count()
}

/// Target a quarter of the source words, clamped to the 120 to 400 band (decision 18).
pub fn target_word_count(source_words: usize) -> usize {
    (source_words / SOURCE_WORDS_PER_TARGET_WORD).clamp(MIN_SECTION_WORDS, MAX_SECTION_WORDS)
}

/// A byte span of a Markdown link, used to strip invalid or out-of-range citations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkSpan {
    pub start: usize,
    pub end: usize,
    pub text: String,
}

impl TimestampLink {
    pub fn span(&self) -> LinkSpan {
        LinkSpan {
            start: self.start,
            end: self.end,
            text: self.text.clone(),
        }
    }
}

/// A Markdown link whose URL has a `t=` parameter that is not a valid citation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidTimestampLink {
    pub start: usize,
    pub end: usize,
    pub text: String,
}

impl InvalidTimestampLink {
    pub fn span(&self) -> LinkSpan {
        LinkSpan {
            start: self.start,
            end: self.end,
            text: self.text.clone(),
        }
    }
}

/// Every Markdown citation in `prose`: a `t=` parameter on a real boundary with a whole-second
/// value, optionally suffixed with `s`.
pub fn timestamp_links(prose: &str) -> Vec<TimestampLink> {
    raw_links(prose)
        .into_iter()
        .filter_map(|link| {
            timestamp_seconds(link.url).map(|seconds| TimestampLink {
                start: link.start,
                end: link.end,
                text: link.text.to_owned(),
                seconds,
            })
        })
        .collect()
}

/// Markdown links that try to cite a timestamp but fail the strict `t=` grammar.
///
/// These are not citations, so the pipeline strips them rather than letting an unvalidated
/// timestamp link through the range check.
pub fn invalid_timestamp_links(prose: &str) -> Vec<InvalidTimestampLink> {
    raw_links(prose)
        .into_iter()
        .filter(|link| {
            timestamp_parameter_value(link.url).is_some() && timestamp_seconds(link.url).is_none()
        })
        .map(|link| InvalidTimestampLink {
            start: link.start,
            end: link.end,
            text: link.text.to_owned(),
        })
        .collect()
}

struct RawLink<'a> {
    start: usize,
    end: usize,
    text: &'a str,
    url: &'a str,
}

fn raw_links(prose: &str) -> Vec<RawLink<'_>> {
    let mut links = Vec::new();
    let mut cursor = 0;

    while let Some(relative) = prose[cursor..].find("](") {
        let label_end = cursor + relative;
        let Some(relative_close) = prose[label_end + 2..].find(')') else {
            break;
        };
        let link_end = label_end + 2 + relative_close;
        let Some(label_start) = prose[..label_end].rfind('[') else {
            cursor = link_end + 1;
            continue;
        };
        if label_start < cursor {
            cursor = link_end + 1;
            continue;
        }

        links.push(RawLink {
            start: label_start,
            end: link_end + 1,
            text: &prose[label_start + 1..label_end],
            url: &prose[label_end + 2..link_end],
        });
        cursor = link_end + 1;
    }
    links
}

/// Links whose timestamp falls outside `[start, end)`.
///
/// The lower bound is floored because transcript markers are whole seconds while section starts
/// are cue boundaries and may be fractional: `[00:01:40]` with `t=100` belongs to a section that
/// starts at `100.52`. The end stays exclusive.
pub fn out_of_range_links(links: &[TimestampLink], start: f64, end: f64) -> Vec<TimestampLink> {
    let first_whole_second = start.floor();
    links
        .iter()
        .filter(|link| {
            let seconds = link.seconds as f64;
            seconds < first_whole_second || seconds >= end
        })
        .cloned()
        .collect()
}

/// Replace the given links with their label text, keeping the rest of the prose.
pub fn strip_timestamp_links(prose: &str, links: &[TimestampLink]) -> String {
    let spans: Vec<LinkSpan> = links.iter().map(TimestampLink::span).collect();
    strip_link_spans(prose, &spans)
}

/// Replace the given link spans with their label text, keeping the rest of the prose.
pub fn strip_link_spans(prose: &str, spans: &[LinkSpan]) -> String {
    let mut ordered: Vec<&LinkSpan> = spans.iter().collect();
    ordered.sort_by_key(|span| span.start);

    let mut output = String::with_capacity(prose.len());
    let mut cursor = 0;
    for span in ordered {
        if span.start < cursor || span.end > prose.len() {
            continue;
        }
        output.push_str(&prose[cursor..span.start]);
        output.push_str(&span.text);
        cursor = span.end;
    }
    output.push_str(&prose[cursor..]);
    output
}

/// Build the summary prompt over the transcript and the final section titles.
pub fn build_summary_prompt(
    title: &str,
    duration: f64,
    language: &str,
    section_titles: &[String],
    transcript: &str,
) -> String {
    let mut prompt = String::from(prompts::SUMMARY);
    prompt.push_str("\n\nVIDEO TITLE: ");
    prompt.push_str(title);
    prompt.push_str(&format!(
        "\nVIDEO DURATION: {}\nARTICLE LANGUAGE: {language}\nSECTION TITLES:",
        format_timestamp(duration)
    ));
    for section_title in section_titles {
        prompt.push_str("\n- ");
        prompt.push_str(section_title);
    }
    prompt.push_str("\n\nTRANSCRIPT:\n");
    prompt.push_str(transcript);
    prompt
}

/// Build one section prompt, optionally with the grounding rejection from the first attempt.
pub fn build_section_prompt(request: &SectionPromptRequest<'_>) -> String {
    let mut prompt = String::from(prompts::SECTION);
    prompt.push_str(&format!(
        "\n\nSECTION TITLE: {}\nSECTION RANGE: {} to {} ({:.1} to {:.1} seconds)\nARTICLE LANGUAGE: {}\nTARGET WORDS: {}\nVIDEO URL: {}",
        request.title,
        format_timestamp(request.section.start),
        format_timestamp(request.section.end),
        request.section.start,
        request.section.end,
        request.language,
        request.target_words,
        request.video_url
    ));

    if let Some(reason) = request.rejection {
        prompt.push_str("\n\nYour previous reply was rejected: ");
        prompt.push_str(reason);
        prompt.push_str("\nRewrite the prose with citations only inside this section.");
    }

    prompt.push_str("\n\nTRANSCRIPT FOR THIS SECTION:\n");
    prompt.push_str(request.transcript);
    prompt
}

/// Value after a `t=` that sits on a real parameter boundary (`?`, `&`, or `#`).
fn timestamp_parameter_value(url: &str) -> Option<&str> {
    let bytes = url.as_bytes();
    let mut search_from = 0;

    while let Some(relative) = url[search_from..].find("t=") {
        let index = search_from + relative;
        search_from = index + 2;

        if index == 0 || matches!(bytes[index - 1], b'?' | b'&' | b'#') {
            return Some(&url[index + 2..]);
        }
    }
    None
}

/// Read the seconds value of a valid `t` parameter, or `None`.
///
/// A citation requires `t=` on a real parameter boundary (`?`, `&`, or `#`), a value of whole
/// digits optionally followed by `s`, and a value that ends or is followed by `&` or `#`.
/// `start=` is not a citation, `t=1m30s` is not a citation, and `t=` with no value is not a
/// citation. [`invalid_timestamp_links`] reports links that try to cite but fail this grammar.
fn timestamp_seconds(url: &str) -> Option<u64> {
    let value = timestamp_parameter_value(url)?;
    let digit_count = value
        .bytes()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    if digit_count == 0 {
        return None;
    }

    let mut value_end = digit_count;
    if value.as_bytes().get(value_end) == Some(&b's') {
        value_end += 1;
    }
    let is_whole_value =
        value_end == value.len() || matches!(value.as_bytes()[value_end], b'&' | b'#');
    if !is_whole_value {
        return None;
    }

    value[..digit_count].parse::<u64>().ok()
}

/// Format a token count with thousands separators, for example `24,318`.
pub fn format_tokens(value: u64) -> String {
    let digits = value.to_string();
    let mut grouped = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    grouped
}

/// Format a USD amount with four decimals, using more precision only below 0.0001.
pub fn format_cost_usd(cost: f64) -> String {
    if cost > 0.0 && cost < 0.0001 {
        let exponent = cost.log10().floor() as i32;
        let decimals = ((-exponent + 1).clamp(5, 12)) as usize;
        format!("{cost:.decimals$}")
    } else {
        format!("{cost:.4}")
    }
}

fn yaml_quote(value: &str) -> String {
    let escaped = value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace(['\n', '\r'], " ");
    format!("\"{escaped}\"")
}

fn single_line(value: &str) -> String {
    value.replace(['\n', '\r'], " ").trim().to_owned()
}

#[derive(Debug, Deserialize)]
struct SummaryDocument {
    summary: String,
    key_points: Vec<String>,
}

#[derive(Serialize)]
struct JsonArticle<'a> {
    #[serde(flatten)]
    article: &'a Article,
    section_count: usize,
}
