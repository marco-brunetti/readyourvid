//! YouTube ingestion: URL normalization, `yt-dlp` metadata and captions, and the artifact cache.
//!
//! Governed by decisions 11, 12, 13, 23, and 26.

pub mod cache;
pub mod fetch;
pub mod input;
pub mod language;
pub mod metadata;
pub(crate) mod runner;

pub use cache::{CACHE_DIR_NAME, VideoCache, cache_root};
pub use fetch::{FetchRequest, VideoArtifacts, fetch_video_async, fetch_video_metadata_async};
pub use input::{is_valid_video_id, parse_video_id};
pub use language::{
    CaptionKind, CaptionLanguage, CaptionOption, LanguagePlan, LanguageSource, TARGET_LANGUAGES,
    TargetLanguage, TranslatedLanguageOption, available_languages, caption_options,
    is_target_language, is_valid_language_code, language_tag_for_code, metadata_language_tag,
    resolve_language_plan, select_base_caption_language, select_caption_language,
    translated_language_options,
};
pub use metadata::{CaptionEntry, ChapterInfo, FormatInfo, VideoInfo};
