//! Caption language selection, destination language catalog, and language plans.
//!
//! Original selection is a pure function over parsed metadata (decision 11). Default selection
//! considers only curated caption options, so a bare automatic key is never picked when an `-orig`
//! track exists. Order: the original audio track (preference 10, then a format note marked
//! original, then a non-dubbed default preference 5 format), then the `-orig` automatic caption
//! key, then a sole manual track, then `en`. The `live_chat` key is never a
//! caption track. When nothing matches, the error points at `--lang`. Destination language choices
//! use a static catalog and resolve to a base original transcript; YouTube auto-translated captions
//! are never requested.
//!
//! Article and output language tags stay standard BCP-47 (for example `zh-Hans`, `pt-BR`, and
//! `he`) for prompts, display, and the article's language field. `yt-dlp` metadata localization
//! needs a code from its own supported list, so [`metadata_language_tag`] maps those standard tags
//! to the supported `youtube:lang` codes (`zh-CN`, `pt`, and `iw`) and omits localization when no
//! supported code exists.

use std::collections::BTreeSet;

use crate::error::{Error, Result};

use super::metadata::{CaptionEntry, FormatInfo, VideoInfo};

pub const LIVE_CHAT_KEY: &str = "live_chat";
pub const ENGLISH_CODE: &str = "en";

const ORIGINAL_SUFFIX: &str = "-orig";
const ORIGINAL_AUDIO_PREFERENCE: f64 = 10.0;
const DEFAULT_AUDIO_PREFERENCE: f64 = 5.0;

/// Exact metadata language codes `yt-dlp` accepts in `--extractor-args youtube:lang=<code>`.
///
/// The list is case-sensitive in `yt-dlp`, including the uppercase region and script subtags.
const YT_DLP_METADATA_LANGUAGES: &[&str] = &[
    "af", "az", "id", "ms", "bs", "ca", "cs", "da", "de", "et", "en-IN", "en-GB", "en", "es",
    "es-419", "es-US", "eu", "fil", "fr", "fr-CA", "gl", "hr", "zu", "is", "it", "sw", "lv", "lt",
    "hu", "nl", "no", "uz", "pl", "pt-PT", "pt", "ro", "sq", "sk", "sl", "sr-Latn", "fi", "sv",
    "vi", "tr", "be", "bg", "ky", "kk", "mk", "mn", "ru", "sr", "uk", "el", "hy", "iw", "ur", "ar",
    "fa", "ne", "mr", "hi", "as", "bn", "pa", "gu", "or", "ta", "te", "kn", "ml", "si", "th", "lo",
    "my", "ka", "am", "km", "zh-CN", "zh-TW", "zh-HK", "ja", "ko",
];

/// One destination language the model can write an article in.
///
/// `code` stays the standard BCP-47 article and output language tag (for example `zh-Hans` or
/// `pt-BR`); yt-dlp metadata localization maps it through [`metadata_language_tag`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TargetLanguage {
    pub code: &'static str,
    pub label: &'static str,
}

/// Common destination article languages, sorted alphabetically by label.
pub const TARGET_LANGUAGES: &[TargetLanguage] = &[
    TargetLanguage {
        code: "af",
        label: "Afrikaans",
    },
    TargetLanguage {
        code: "ar",
        label: "Arabic",
    },
    TargetLanguage {
        code: "bn",
        label: "Bengali",
    },
    TargetLanguage {
        code: "bg",
        label: "Bulgarian",
    },
    TargetLanguage {
        code: "zh-Hans",
        label: "Chinese (Simplified)",
    },
    TargetLanguage {
        code: "zh-Hant",
        label: "Chinese (Traditional)",
    },
    TargetLanguage {
        code: "hr",
        label: "Croatian",
    },
    TargetLanguage {
        code: "cs",
        label: "Czech",
    },
    TargetLanguage {
        code: "da",
        label: "Danish",
    },
    TargetLanguage {
        code: "nl",
        label: "Dutch",
    },
    TargetLanguage {
        code: "en",
        label: "English",
    },
    TargetLanguage {
        code: "et",
        label: "Estonian",
    },
    TargetLanguage {
        code: "fi",
        label: "Finnish",
    },
    TargetLanguage {
        code: "fr",
        label: "French",
    },
    TargetLanguage {
        code: "de",
        label: "German",
    },
    TargetLanguage {
        code: "el",
        label: "Greek",
    },
    TargetLanguage {
        code: "he",
        label: "Hebrew",
    },
    TargetLanguage {
        code: "hi",
        label: "Hindi",
    },
    TargetLanguage {
        code: "hu",
        label: "Hungarian",
    },
    TargetLanguage {
        code: "id",
        label: "Indonesian",
    },
    TargetLanguage {
        code: "it",
        label: "Italian",
    },
    TargetLanguage {
        code: "ja",
        label: "Japanese",
    },
    TargetLanguage {
        code: "ko",
        label: "Korean",
    },
    TargetLanguage {
        code: "lv",
        label: "Latvian",
    },
    TargetLanguage {
        code: "lt",
        label: "Lithuanian",
    },
    TargetLanguage {
        code: "ms",
        label: "Malay",
    },
    TargetLanguage {
        code: "no",
        label: "Norwegian",
    },
    TargetLanguage {
        code: "fa",
        label: "Persian",
    },
    TargetLanguage {
        code: "pl",
        label: "Polish",
    },
    TargetLanguage {
        code: "pt",
        label: "Portuguese",
    },
    TargetLanguage {
        code: "pt-BR",
        label: "Portuguese (Brazil)",
    },
    TargetLanguage {
        code: "ro",
        label: "Romanian",
    },
    TargetLanguage {
        code: "ru",
        label: "Russian",
    },
    TargetLanguage {
        code: "sr",
        label: "Serbian",
    },
    TargetLanguage {
        code: "sk",
        label: "Slovak",
    },
    TargetLanguage {
        code: "sl",
        label: "Slovenian",
    },
    TargetLanguage {
        code: "es",
        label: "Spanish",
    },
    TargetLanguage {
        code: "es-419",
        label: "Spanish (Latin America)",
    },
    TargetLanguage {
        code: "sw",
        label: "Swahili",
    },
    TargetLanguage {
        code: "sv",
        label: "Swedish",
    },
    TargetLanguage {
        code: "ta",
        label: "Tamil",
    },
    TargetLanguage {
        code: "te",
        label: "Telugu",
    },
    TargetLanguage {
        code: "th",
        label: "Thai",
    },
    TargetLanguage {
        code: "tr",
        label: "Turkish",
    },
    TargetLanguage {
        code: "uk",
        label: "Ukrainian",
    },
    TargetLanguage {
        code: "ur",
        label: "Urdu",
    },
    TargetLanguage {
        code: "vi",
        label: "Vietnamese",
    },
];

/// Where a caption track came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptionKind {
    Manual,
    Automatic,
}

/// One caption language option offered before generation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptionOption {
    /// Exact caption key from metadata, for example `en`, `en-orig`, or `pt-BR`.
    pub code: String,
    /// Human-readable label from the first caption entry name, or the code when absent.
    pub label: String,
    pub kind: CaptionKind,
}

/// One translated destination language offered before generation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranslatedLanguageOption {
    pub code: String,
    pub label: String,
}

/// Which rule picked the track, for original selection or a translation base.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LanguageSource {
    Requested,
    OriginalAudioFormat,
    OriginalAsrTrack,
    SoleManualTrack,
    EnglishDefault,
    FirstAvailableTranscript,
}

/// The caption track the pipeline will write and parse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptionLanguage {
    /// Exact key in `subtitles` or `automatic_captions`, for example `en` or `en-orig`.
    pub code: String,
    pub kind: CaptionKind,
    pub source: LanguageSource,
}

impl CaptionLanguage {
    /// The language tag without the trailing `-orig` suffix, for prompts and display.
    pub fn language_tag(&self) -> &str {
        language_tag_for_code(&self.code)
    }
}

/// The caption track and article output language resolved from a requested language code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LanguagePlan {
    pub caption: CaptionLanguage,
    pub output_language: String,
    pub translated: bool,
}

/// The language tag without the trailing `-orig` suffix, for prompts and display.
///
/// This keeps the standard BCP-47 tag (for example `zh-Hans`, `pt-BR`, or `he`). Use
/// [`metadata_language_tag`] when building a `yt-dlp` `youtube:lang` extractor argument.
pub fn language_tag_for_code(code: &str) -> &str {
    code.strip_suffix(ORIGINAL_SUFFIX).unwrap_or(code)
}

/// Map a caption or article language tag to a `youtube:lang` code `yt-dlp` accepts.
///
/// The trailing `-orig` caption suffix is stripped first. Known aliases map to the supported list
/// (`zh-Hans` to `zh-CN`, `zh-Hant` to `zh-TW`, `pt-BR` to `pt`, and `he` to `iw`); any other tag
/// falls back to its lowercase primary subtag when that subtag is supported. Returns `None` when no
/// supported code exists so callers omit `--extractor-args youtube:lang=...` instead of failing the
/// fetch.
pub fn metadata_language_tag(code: &str) -> Option<String> {
    let tag = language_tag_for_code(code);
    let mapped = match tag {
        "zh-Hans" => "zh-CN",
        "zh-Hant" => "zh-TW",
        "pt-BR" => "pt",
        "he" => "iw",
        other => other,
    };
    if YT_DLP_METADATA_LANGUAGES.contains(&mapped) {
        return Some(mapped.to_owned());
    }
    let primary = tag.split(['-', '_']).next().unwrap_or(tag).to_lowercase();
    YT_DLP_METADATA_LANGUAGES
        .contains(&primary.as_str())
        .then_some(primary)
}

/// Every language key that holds a usable track, sorted, with `live_chat` removed.
pub fn available_languages(info: &VideoInfo) -> Vec<String> {
    let keys = info
        .subtitles
        .keys()
        .chain(info.automatic_captions.keys())
        .filter(|key| key.as_str() != LIVE_CHAT_KEY)
        .cloned();
    keys.collect::<BTreeSet<_>>().into_iter().collect()
}

/// Curated original caption choices for the prepare page.
///
/// Manual tracks are listed with their metadata labels. Automatic choices keep the original
/// `-orig` tracks; when an original exists, bare automatic keys are skipped because they are
/// translation or auto-dub tracks that trigger HTTP 429. Without a `-orig` key, bare automatic
/// keys and region/script variants are accepted as a fallback. Automatic keys that duplicate a
/// manual code are skipped. Options are sorted alphabetically by label (case-insensitive), then
/// by code.
pub fn caption_options(info: &VideoInfo) -> Vec<CaptionOption> {
    let manual_codes: BTreeSet<&str> = info
        .subtitles
        .keys()
        .map(String::as_str)
        .filter(|code| *code != LIVE_CHAT_KEY)
        .collect();
    let mut options: Vec<CaptionOption> = manual_codes
        .iter()
        .map(|code| {
            let entries = info.subtitles.get(*code).map(Vec::as_slice);
            caption_option(code, CaptionKind::Manual, entries)
        })
        .collect();

    let has_original = info
        .automatic_captions
        .keys()
        .any(|code| code.ends_with(ORIGINAL_SUFFIX));
    let automatic_codes: BTreeSet<&str> = info
        .automatic_captions
        .keys()
        .map(String::as_str)
        .filter(|code| is_curated_automatic_code(code, has_original, &manual_codes))
        .collect();
    let automatic_options: Vec<CaptionOption> = automatic_codes
        .iter()
        .map(|code| {
            let entries = info.automatic_captions.get(*code).map(Vec::as_slice);
            caption_option(code, CaptionKind::Automatic, entries)
        })
        .collect();
    options.extend(automatic_options);
    options.sort_by(|left, right| {
        left.label
            .to_lowercase()
            .cmp(&right.label.to_lowercase())
            .then_with(|| left.code.cmp(&right.code))
    });
    options
}

/// Destination language choices for the prepare page.
///
/// Empty when the video has no original caption option. Otherwise every catalog language whose
/// primary subtag is not already offered as an original track, sorted alphabetically by label
/// (case-insensitive), then by code.
pub fn translated_language_options(info: &VideoInfo) -> Vec<TranslatedLanguageOption> {
    let original_options = caption_options(info);
    if original_options.is_empty() {
        return Vec::new();
    }
    let original_primaries: BTreeSet<String> = original_options
        .iter()
        .map(|option| primary_language_subtag(&option.code))
        .collect();
    let mut translated: Vec<TranslatedLanguageOption> = TARGET_LANGUAGES
        .iter()
        .filter(|target| !original_primaries.contains(&primary_language_subtag(target.code)))
        .map(|target| TranslatedLanguageOption {
            code: target.code.to_owned(),
            label: target.label.to_owned(),
        })
        .collect();
    translated.sort_by(|left, right| {
        left.label
            .to_lowercase()
            .cmp(&right.label.to_lowercase())
            .then_with(|| left.code.cmp(&right.code))
    });
    translated
}

/// Whether `code` is an exact destination language code in [`TARGET_LANGUAGES`].
pub fn is_target_language(code: &str) -> bool {
    TARGET_LANGUAGES
        .iter()
        .any(|language| language.code == code)
}

fn caption_option(
    code: &str,
    kind: CaptionKind,
    entries: Option<&[CaptionEntry]>,
) -> CaptionOption {
    let label = entries
        .and_then(|entries| entries.first())
        .and_then(|entry| entry.name.as_deref())
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or(code);
    CaptionOption {
        code: code.to_owned(),
        label: label.to_owned(),
        kind,
    }
}

fn is_curated_automatic_code(
    code: &str,
    has_original: bool,
    manual_codes: &BTreeSet<&str>,
) -> bool {
    if code == LIVE_CHAT_KEY || manual_codes.contains(code) {
        return false;
    }
    if code.ends_with(ORIGINAL_SUFFIX) {
        return true;
    }
    if has_original {
        return false;
    }
    match code.split_once('-') {
        None => true,
        Some((_, suffix)) => is_region_or_script_suffix(suffix),
    }
}

fn is_region_or_script_suffix(suffix: &str) -> bool {
    !suffix.is_empty() && suffix.split('-').all(is_region_or_script_subtag)
}

fn is_region_or_script_subtag(subtag: &str) -> bool {
    if is_numeric_region_subtag(subtag) {
        return true;
    }
    let mut chars = subtag.chars();
    matches!(chars.next(), Some(first) if first.is_ascii_uppercase())
        && chars.all(|character| character.is_ascii_alphabetic())
}

fn is_numeric_region_subtag(subtag: &str) -> bool {
    subtag.len() == 3 && subtag.bytes().all(|byte| byte.is_ascii_digit())
}

/// Pick the caption track whose language the article will follow.
///
/// A requested code resolves through raw metadata and prefers `-orig` over bare automatic keys.
/// Without a request, only curated [`caption_options`] are considered, so a bare automatic key is
/// never chosen when an `-orig` track exists. Default order: the original audio language
/// (preference 10, then note marked original, then non-dubbed default preference 5) matched to
/// a curated option (exact code, then stripped tag, then primary language), then the first `-orig`
/// automatic track, then a sole curated manual track, then a curated English option.
pub fn select_caption_language(
    info: &VideoInfo,
    requested: Option<&str>,
) -> Result<CaptionLanguage> {
    if available_languages(info).is_empty() {
        return Err(Error::NoCaptionTracks {
            video_id: info.id.clone(),
        });
    }

    if let Some(code) = requested {
        return resolve(info, code, LanguageSource::Requested).ok_or_else(|| {
            Error::RequestedLanguageUnavailable {
                video_id: info.id.clone(),
                code: code.to_owned(),
                available: describe_available(info),
            }
        });
    }

    let options = caption_options(info);
    if options.is_empty() {
        return Err(no_usable_caption_error(info));
    }

    if let Some(selected) = original_audio_caption_option(info, &options) {
        return Ok(selected);
    }

    if let Some(selected) = first_original_asr_option(&options) {
        return Ok(selected);
    }

    if let Some(selected) = sole_manual_option(&options) {
        return Ok(selected);
    }

    if let Some(selected) = english_default_option(&options) {
        return Ok(selected);
    }

    Err(no_usable_caption_error(info))
}

/// Pick the base original caption track used when the article is written in a destination
/// language.
///
/// Only curated original options from [`caption_options`] are considered, so a bare automatic
/// key that YouTube offers as an auto-translation is never chosen when an `-orig` track exists.
/// Order: the original audio language (preference 10, then note marked original, then non-dubbed
/// default preference 5) matched to a curated option, then the first `-orig` automatic track, then
/// the first manual track (deprioritizing `<target>-<source>` pairs), then the first automatic
/// fallback track.
pub fn select_base_caption_language(info: &VideoInfo) -> Result<CaptionLanguage> {
    if available_languages(info).is_empty() {
        return Err(Error::NoCaptionTracks {
            video_id: info.id.clone(),
        });
    }
    let options = caption_options(info);
    if options.is_empty() {
        return Err(no_usable_caption_error(info));
    }

    if let Some(selected) = original_audio_caption_option(info, &options) {
        return Ok(selected);
    }
    if let Some(selected) = first_original_asr_option(&options) {
        return Ok(selected);
    }
    if let Some(selected) = first_manual_option(&options) {
        return Ok(selected);
    }
    if let Some(selected) = first_automatic_fallback_option(&options) {
        return Ok(selected);
    }
    Err(no_usable_caption_error(info))
}

/// Resolve a requested language code into a caption track and an article output language.
///
/// A code that names a curated original caption track keeps current behavior and writes in that
/// track's language. Otherwise, a code in [`TARGET_LANGUAGES`] selects a base original transcript
/// and writes the article in the requested destination language. Any other code is reported as
/// unavailable.
pub fn resolve_language_plan(info: &VideoInfo, requested: Option<&str>) -> Result<LanguagePlan> {
    if available_languages(info).is_empty() {
        return Err(Error::NoCaptionTracks {
            video_id: info.id.clone(),
        });
    }

    let Some(code) = requested else {
        let caption = select_caption_language(info, None)?;
        let output_language = caption.language_tag().to_owned();
        return Ok(LanguagePlan {
            caption,
            output_language,
            translated: false,
        });
    };

    let curated_codes: BTreeSet<String> = caption_options(info)
        .into_iter()
        .map(|option| option.code)
        .collect();
    if let Ok(caption) = select_caption_language(info, Some(code))
        && curated_codes.contains(&caption.code)
    {
        let output_language = caption.language_tag().to_owned();
        return Ok(LanguagePlan {
            caption,
            output_language,
            translated: false,
        });
    }

    if is_target_language(code) {
        return Ok(LanguagePlan {
            caption: select_base_caption_language(info)?,
            output_language: code.to_owned(),
            translated: true,
        });
    }

    Err(Error::RequestedLanguageUnavailable {
        video_id: info.id.clone(),
        code: code.to_owned(),
        available: describe_available(info),
    })
}

/// True when `code` is safe to pass as a `--sub-langs` value and use as a file name.
pub fn is_valid_language_code(code: &str) -> bool {
    !code.is_empty()
        && code.chars().all(|character| {
            character.is_ascii_alphanumeric() || character == '-' || character == '_'
        })
}

fn resolve(info: &VideoInfo, code: &str, source: LanguageSource) -> Option<CaptionLanguage> {
    if is_manual_track(info, code) {
        return Some(CaptionLanguage {
            code: code.to_owned(),
            kind: CaptionKind::Manual,
            source,
        });
    }
    if let Some(selected) = resolve_automatic_original_first(info, code, source) {
        return Some(selected);
    }

    let base = base_language(code);
    if base != code {
        return resolve_base(info, base, source);
    }
    None
}

fn resolve_base(info: &VideoInfo, base: &str, source: LanguageSource) -> Option<CaptionLanguage> {
    if is_manual_track(info, base) {
        return Some(CaptionLanguage {
            code: base.to_owned(),
            kind: CaptionKind::Manual,
            source,
        });
    }
    resolve_automatic_original_first(info, base, source)
}

/// Prefer the automatic `-orig` key (original ASR/dub source) over the bare automatic key.
fn resolve_automatic_original_first(
    info: &VideoInfo,
    code: &str,
    source: LanguageSource,
) -> Option<CaptionLanguage> {
    if !code.ends_with(ORIGINAL_SUFFIX) {
        let original = format!("{code}{ORIGINAL_SUFFIX}");
        if has_automatic_track(info, &original) {
            return Some(CaptionLanguage {
                code: original,
                kind: CaptionKind::Automatic,
                source,
            });
        }
    }
    if has_automatic_track(info, code) {
        return Some(CaptionLanguage {
            code: code.to_owned(),
            kind: CaptionKind::Automatic,
            source,
        });
    }
    None
}

fn is_manual_track(info: &VideoInfo, code: &str) -> bool {
    code != LIVE_CHAT_KEY && info.subtitles.contains_key(code)
}

fn has_automatic_track(info: &VideoInfo, code: &str) -> bool {
    code != LIVE_CHAT_KEY && info.automatic_captions.contains_key(code)
}

fn base_language(code: &str) -> &str {
    code.split('-').next().unwrap_or(code)
}

fn no_usable_caption_error(info: &VideoInfo) -> Error {
    Error::NoUsableCaptionTrack {
        video_id: info.id.clone(),
        available: describe_available(info),
    }
}

fn caption_language(option: &CaptionOption, source: LanguageSource) -> CaptionLanguage {
    CaptionLanguage {
        code: option.code.clone(),
        kind: option.kind,
        source,
    }
}

/// Pick the first curated caption option matching the original audio language.
///
/// Candidate audio languages are tried in priority tiers: first `language_preference == 10`,
/// then a `format_note` marked original (for example `American English - original (default)`),
/// then a non-dubbed `language_preference == 5` default format (covers localized notes where
/// "original" was translated). Formats noted as dubbed are skipped.
fn original_audio_caption_option(
    info: &VideoInfo,
    options: &[CaptionOption],
) -> Option<CaptionLanguage> {
    for audio_language in original_audio_languages(info) {
        let mut matches: Vec<(u8, &CaptionOption)> = options
            .iter()
            .filter_map(|option| {
                audio_match_rank(option, audio_language).map(|rank| (rank, option))
            })
            .collect();
        matches.sort_by(|(left_rank, left), (right_rank, right)| {
            left_rank
                .cmp(right_rank)
                .then_with(|| kind_priority(left.kind).cmp(&kind_priority(right.kind)))
                .then_with(|| left.code.cmp(&right.code))
        });
        if let Some((_, option)) = matches.first() {
            return Some(caption_language(
                option,
                LanguageSource::OriginalAudioFormat,
            ));
        }
    }
    None
}

/// Candidate original audio languages in priority tier order, deduplicated.
///
/// Tier order within each tier preserves the first-seen metadata order: `language_preference ==
/// 10`, then formats whose `format_note` marks the original track, then non-dubbed
/// `language_preference == 5` defaults. Formatted notes that are dubbed are never candidates.
fn original_audio_languages(info: &VideoInfo) -> Vec<&str> {
    let mut languages = Vec::new();
    for format in info
        .formats
        .iter()
        .filter(|format| format.language_preference == Some(ORIGINAL_AUDIO_PREFERENCE))
    {
        push_format_language(&mut languages, format);
    }
    for format in info
        .formats
        .iter()
        .filter(|format| is_original_noted_format(format))
    {
        push_format_language(&mut languages, format);
    }
    for format in info
        .formats
        .iter()
        .filter(|format| is_default_not_dubbed_format(format))
    {
        push_format_language(&mut languages, format);
    }
    languages
}

fn push_format_language<'a>(languages: &mut Vec<&'a str>, format: &'a FormatInfo) {
    let Some(language) = format.language.as_deref().map(str::trim) else {
        return;
    };
    if language.is_empty() || languages.contains(&language) {
        return;
    }
    languages.push(language);
}

fn is_original_noted_format(format: &FormatInfo) -> bool {
    format
        .format_note
        .as_deref()
        .is_some_and(|note| note_marks_original(note) && !note_marks_dub(note))
}

fn is_default_not_dubbed_format(format: &FormatInfo) -> bool {
    format.language_preference == Some(DEFAULT_AUDIO_PREFERENCE)
        && format
            .format_note
            .as_deref()
            .is_none_or(|note| !note_marks_dub(note))
}

fn note_marks_original(note: &str) -> bool {
    const ORIGINAL_WORD: &str = "original";
    let lowered = note.to_lowercase();
    let mut search_from = 0;
    while let Some(offset) = lowered[search_from..].find(ORIGINAL_WORD) {
        let start = search_from + offset;
        let end = start + ORIGINAL_WORD.len();
        let before = lowered[..start].chars().next_back();
        let after = lowered[end..].chars().next();
        let starts_at_boundary =
            !matches!(before, Some(character) if character.is_alphanumeric() || character == '-');
        let ends_at_boundary = !matches!(after, Some(character) if character.is_alphanumeric());
        if starts_at_boundary && ends_at_boundary {
            return true;
        }
        search_from = end;
    }
    false
}

fn note_marks_dub(note: &str) -> bool {
    note.to_lowercase().contains("dub")
}

/// Rank how closely a curated option matches an original audio language.
///
/// Exact code matches win, then the code without its `-orig` suffix, then the primary language
/// subtag as a regional or script fallback.
fn audio_match_rank(option: &CaptionOption, audio_language: &str) -> Option<u8> {
    if option.code.eq_ignore_ascii_case(audio_language) {
        return Some(0);
    }
    if language_tag_for_code(&option.code).eq_ignore_ascii_case(audio_language) {
        return Some(1);
    }
    if primary_language_subtag(&option.code) == primary_language_subtag(audio_language) {
        return Some(2);
    }
    None
}

fn kind_priority(kind: CaptionKind) -> u8 {
    match kind {
        CaptionKind::Manual => 0,
        CaptionKind::Automatic => 1,
    }
}

fn first_original_asr_option(options: &[CaptionOption]) -> Option<CaptionLanguage> {
    options
        .iter()
        .filter(|option| option.kind == CaptionKind::Automatic)
        .filter(|option| option.code.ends_with(ORIGINAL_SUFFIX))
        .min_by(|left, right| left.code.cmp(&right.code))
        .map(|option| caption_language(option, LanguageSource::OriginalAsrTrack))
}

fn sole_manual_option(options: &[CaptionOption]) -> Option<CaptionLanguage> {
    let mut manual = options
        .iter()
        .filter(|option| option.kind == CaptionKind::Manual);
    let first = manual.next()?;
    if manual.next().is_some() {
        return None;
    }
    Some(caption_language(first, LanguageSource::SoleManualTrack))
}

fn english_default_option(options: &[CaptionOption]) -> Option<CaptionLanguage> {
    let mut matches: Vec<&CaptionOption> = options
        .iter()
        .filter(|option| language_tag_for_code(&option.code) == ENGLISH_CODE)
        .collect();
    matches.sort_by(|left, right| {
        kind_priority(left.kind)
            .cmp(&kind_priority(right.kind))
            .then_with(|| left.code.cmp(&right.code))
    });
    matches
        .first()
        .map(|option| caption_language(option, LanguageSource::EnglishDefault))
}

fn first_manual_option(options: &[CaptionOption]) -> Option<CaptionLanguage> {
    options
        .iter()
        .filter(|option| option.kind == CaptionKind::Manual)
        .min_by(|left, right| {
            looks_like_translation_pair(&left.code)
                .cmp(&looks_like_translation_pair(&right.code))
                .then_with(|| left.code.cmp(&right.code))
        })
        .map(|option| caption_language(option, LanguageSource::FirstAvailableTranscript))
}

fn first_automatic_fallback_option(options: &[CaptionOption]) -> Option<CaptionLanguage> {
    options
        .iter()
        .filter(|option| option.kind == CaptionKind::Automatic)
        .filter(|option| !option.code.ends_with(ORIGINAL_SUFFIX))
        .min_by(|left, right| left.code.cmp(&right.code))
        .map(|option| caption_language(option, LanguageSource::FirstAvailableTranscript))
}

fn primary_language_subtag(code: &str) -> String {
    language_tag_for_code(code)
        .split(['-', '_'])
        .next()
        .unwrap_or(code)
        .to_lowercase()
}

fn looks_like_translation_pair(code: &str) -> bool {
    let Some((target, source)) = code.split_once('-') else {
        return false;
    };
    is_lowercase_language_subtag(target) && is_lowercase_language_subtag(source)
}

fn is_lowercase_language_subtag(subtag: &str) -> bool {
    (2..=3).contains(&subtag.len()) && subtag.bytes().all(|byte| byte.is_ascii_lowercase())
}

fn describe_available(info: &VideoInfo) -> String {
    let available = available_languages(info);
    if available.is_empty() {
        "none".to_owned()
    } else {
        available.join(", ")
    }
}
