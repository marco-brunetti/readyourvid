//! Caption language selection order, `-orig` handling, error paths, and fetch command
//! (decision 11).

mod common;

use std::fs;

use common::{
    TempDir, caption, configure_llm, format_language, read_invocations, readyourvid_command,
    success_provider, video_info, write_executable,
};
use readyourvid::Error;
use readyourvid::youtube::{
    CaptionEntry, CaptionKind, CaptionLanguage, CaptionOption, FormatInfo, LanguageSource,
    TARGET_LANGUAGES, TranslatedLanguageOption, VideoInfo, available_languages, caption_options,
    is_target_language, language_tag_for_code, metadata_language_tag, resolve_language_plan,
    select_base_caption_language, select_caption_language, translated_language_options,
};

fn with_manual(mut info: VideoInfo, codes: &[&str]) -> VideoInfo {
    for code in codes {
        info.subtitles.insert((*code).to_owned(), vec![caption()]);
    }
    info
}

fn with_automatic(mut info: VideoInfo, codes: &[&str]) -> VideoInfo {
    for code in codes {
        info.automatic_captions
            .insert((*code).to_owned(), vec![caption()]);
    }
    info
}

fn named_caption(name: Option<&str>) -> CaptionEntry {
    CaptionEntry {
        ext: "vtt".to_owned(),
        url: Some("http://example.invalid/caption".to_owned()),
        name: name.map(str::to_owned),
    }
}

fn audio_format(language: &str, preference: Option<f64>, note: Option<&str>) -> FormatInfo {
    FormatInfo {
        language: Some(language.to_owned()),
        language_preference: preference,
        format_note: note.map(str::to_owned),
    }
}

#[test]
fn synthetic_metadata_fixture_parses_and_selects_the_original_language() {
    let info = VideoInfo::from_json(include_str!("fixtures/synthetic_info.json"), "testvideo03")
        .expect("fixture parses");

    assert_eq!(info.duration, Some(700.0));
    assert_eq!(available_languages(&info), vec!["en", "pt-BR"]);
    let selected = select_caption_language(&info, None).expect("original language");
    assert_eq!(selected.code, "en");
}

#[test]
fn original_audio_format_is_selected_first() {
    let info = {
        let mut info = with_manual(video_info("testvideo03"), &["de", "en"]);
        info.formats = vec![format_language("de", Some(10.0))];
        info
    };

    let selected = select_caption_language(&info, None).expect("original audio wins");

    assert_eq!(selected.code, "de");
    assert_eq!(selected.kind, CaptionKind::Manual);
    assert_eq!(selected.source, LanguageSource::OriginalAudioFormat);
}

#[test]
fn regional_audio_format_prefers_the_exact_region_option_for_default_and_base() {
    let info = {
        let mut info = with_manual(video_info("testvideo03"), &["pt", "pt-BR"]);
        info.formats = vec![format_language("pt-BR", Some(10.0))];
        info
    };

    let selected = select_caption_language(&info, None).expect("exact pt-BR audio match wins");
    assert_eq!(selected.code, "pt-BR");
    assert_eq!(selected.kind, CaptionKind::Manual);
    assert_eq!(selected.source, LanguageSource::OriginalAudioFormat);

    let base = select_base_caption_language(&info).expect("exact pt-BR base match wins");
    assert_eq!(base.code, "pt-BR");
    assert_eq!(base.kind, CaptionKind::Manual);
    assert_eq!(base.source, LanguageSource::OriginalAudioFormat);
}

#[test]
fn script_audio_format_prefers_the_exact_script_option_for_default_and_base() {
    let info = {
        let mut info = with_manual(video_info("testvideo03"), &["zh-Hans", "zh-Hant"]);
        info.formats = vec![format_language("zh-Hant", Some(10.0))];
        info
    };

    let selected = select_caption_language(&info, None).expect("exact zh-Hant audio match wins");
    assert_eq!(selected.code, "zh-Hant");
    assert_eq!(selected.kind, CaptionKind::Manual);
    assert_eq!(selected.source, LanguageSource::OriginalAudioFormat);
    assert_ne!(selected.code, "zh-Hans");

    let base = select_base_caption_language(&info).expect("exact zh-Hant base match wins");
    assert_eq!(base.code, "zh-Hant");
    assert_eq!(base.kind, CaptionKind::Manual);
    assert_eq!(base.source, LanguageSource::OriginalAudioFormat);
}

#[test]
fn automatic_original_script_tag_matches_the_audio_script_before_primary_subtag() {
    let info = {
        let mut info = with_automatic(video_info("testvideo03"), &["zh-Hans-orig", "zh-Hant-orig"]);
        info.formats = vec![format_language("zh-Hant", Some(10.0))];
        info
    };

    let selected = select_caption_language(&info, None).expect("zh-Hant-orig tag match wins");
    assert_eq!(selected.code, "zh-Hant-orig");
    assert_eq!(selected.kind, CaptionKind::Automatic);
    assert_eq!(selected.source, LanguageSource::OriginalAudioFormat);
    assert_ne!(selected.code, "zh-Hans-orig");

    let base = select_base_caption_language(&info).expect("zh-Hant-orig base match wins");
    assert_eq!(base.code, "zh-Hant-orig");
    assert_eq!(base.kind, CaptionKind::Automatic);
    assert_eq!(base.source, LanguageSource::OriginalAudioFormat);
}

#[test]
fn audio_format_match_is_ascii_case_insensitive() {
    let info = {
        let mut info = with_manual(video_info("testvideo03"), &["pt", "pt-BR"]);
        info.formats = vec![format_language("pt-br", Some(10.0))];
        info
    };

    let selected = select_caption_language(&info, None).expect("case-insensitive exact match wins");
    assert_eq!(selected.code, "pt-BR");
    assert_eq!(selected.kind, CaptionKind::Manual);
    assert_eq!(selected.source, LanguageSource::OriginalAudioFormat);
}

#[test]
fn auto_dub_formats_with_an_original_english_note_select_en_orig_for_default_base_and_translation()
{
    let mut info = with_automatic(
        video_info("testvideo03"),
        &["de-orig", "en-orig", "es-orig", "fr-orig"],
    );
    info.formats = vec![
        audio_format(
            "en-US",
            Some(5.0),
            Some("American English - original (default)"),
        ),
        audio_format("de-DE", Some(-1.0), Some("German - dubbed-auto")),
        audio_format("fr-FR", Some(-1.0), Some("French - dubbed-auto")),
    ];

    let selected = select_caption_language(&info, None).expect("original audio note wins");
    assert_eq!(selected.code, "en-orig");
    assert_eq!(selected.kind, CaptionKind::Automatic);
    assert_eq!(selected.source, LanguageSource::OriginalAudioFormat);

    let base = select_base_caption_language(&info).expect("original audio note is the base");
    assert_eq!(base.code, "en-orig");
    assert_eq!(base.kind, CaptionKind::Automatic);
    assert_eq!(base.source, LanguageSource::OriginalAudioFormat);

    let plan = resolve_language_plan(&info, Some("zh-Hans")).expect("translated zh-Hans plan");
    assert_eq!(plan.caption.code, "en-orig");
    assert_eq!(plan.caption.kind, CaptionKind::Automatic);
    assert_eq!(plan.caption.source, LanguageSource::OriginalAudioFormat);
    assert_eq!(plan.output_language, "zh-Hans");
    assert!(plan.translated);
}

#[test]
fn localized_original_note_falls_back_to_the_non_dubbed_default_format() {
    let mut info = with_automatic(
        video_info("testvideo03"),
        &["de-orig", "en-orig", "fr-orig"],
    );
    info.formats = vec![
        audio_format(
            "de-DE",
            Some(5.0),
            Some("Deutsch (Deutschland) - dubbed-auto"),
        ),
        audio_format("en-US", Some(5.0), Some("英语 (US)原始 (default)")),
    ];

    let selected = select_caption_language(&info, None).expect("non-dubbed default wins");
    assert_eq!(selected.code, "en-orig");
    assert_eq!(selected.kind, CaptionKind::Automatic);
    assert_eq!(selected.source, LanguageSource::OriginalAudioFormat);

    let base = select_base_caption_language(&info).expect("non-dubbed default is the base");
    assert_eq!(base.code, "en-orig");
    assert_eq!(base.kind, CaptionKind::Automatic);
    assert_eq!(base.source, LanguageSource::OriginalAudioFormat);
}

#[test]
fn dubbed_and_non_original_formats_do_not_count_as_an_original_audio_signal() {
    let mut info = with_automatic(
        video_info("testvideo03"),
        &["de-orig", "en-orig", "fr-orig"],
    );
    info.formats = vec![
        audio_format("de-DE", Some(5.0), Some("Deutsch - dubbed-auto")),
        audio_format("fr-FR", Some(-1.0), Some("Français - non-original")),
    ];

    let selected =
        select_caption_language(&info, None).expect("falls back to the first -orig by code");
    assert_eq!(selected.code, "de-orig");
    assert_eq!(selected.kind, CaptionKind::Automatic);
    assert_eq!(
        selected.source,
        LanguageSource::OriginalAsrTrack,
        "a dubbed or non-original format must not select the track as OriginalAudioFormat"
    );

    let base = select_base_caption_language(&info).expect("falls back to the first -orig by code");
    assert_eq!(base.code, "de-orig");
    assert_eq!(base.kind, CaptionKind::Automatic);
    assert_eq!(base.source, LanguageSource::OriginalAsrTrack);
}

#[test]
fn non_original_note_does_not_outrank_an_original_noted_format() {
    let mut info = with_automatic(video_info("testvideo03"), &["de-orig", "en-orig"]);
    info.formats = vec![
        audio_format("de-DE", Some(5.0), Some("Deutsch - non-original")),
        audio_format(
            "en-US",
            Some(5.0),
            Some("American English - original (default)"),
        ),
    ];

    let selected = select_caption_language(&info, None).expect("original-noted format wins");
    assert_eq!(selected.code, "en-orig");
    assert_eq!(selected.kind, CaptionKind::Automatic);
    assert_eq!(selected.source, LanguageSource::OriginalAudioFormat);
}

#[test]
fn preference_ten_format_beats_an_original_noted_format_for_manual_options() {
    let mut info = with_manual(video_info("testvideo03"), &["de", "en"]);
    info.formats = vec![
        audio_format(
            "en-US",
            Some(5.0),
            Some("American English - original (default)"),
        ),
        audio_format("de-DE", Some(10.0), Some("German")),
    ];

    let selected = select_caption_language(&info, None).expect("preference 10 wins");
    assert_eq!(selected.code, "de");
    assert_eq!(selected.kind, CaptionKind::Manual);
    assert_eq!(selected.source, LanguageSource::OriginalAudioFormat);

    let base = select_base_caption_language(&info).expect("preference 10 is the base");
    assert_eq!(base.code, "de");
    assert_eq!(base.kind, CaptionKind::Manual);
    assert_eq!(base.source, LanguageSource::OriginalAudioFormat);
}

#[test]
fn preference_ten_format_beats_an_original_noted_format_for_automatic_orig_options() {
    let mut info = with_automatic(video_info("testvideo03"), &["de-orig", "en-orig"]);
    info.formats = vec![
        audio_format(
            "en-US",
            Some(5.0),
            Some("American English - original (default)"),
        ),
        audio_format("de-DE", Some(10.0), Some("German")),
    ];

    let selected = select_caption_language(&info, None).expect("preference 10 wins");
    assert_eq!(selected.code, "de-orig");
    assert_eq!(selected.kind, CaptionKind::Automatic);
    assert_eq!(selected.source, LanguageSource::OriginalAudioFormat);

    let base = select_base_caption_language(&info).expect("preference 10 is the base");
    assert_eq!(base.code, "de-orig");
    assert_eq!(base.kind, CaptionKind::Automatic);
    assert_eq!(base.source, LanguageSource::OriginalAudioFormat);
}

#[test]
fn original_asr_track_is_selected_when_no_format_preference_exists() {
    let info = with_automatic(video_info("testvideo03"), &["fr-orig", "en"]);

    let selected = select_caption_language(&info, None).expect("orig ASR track wins");

    assert_eq!(selected.code, "fr-orig");
    assert_eq!(selected.kind, CaptionKind::Automatic);
    assert_eq!(selected.source, LanguageSource::OriginalAsrTrack);
}

#[test]
fn automatic_original_asr_track_is_preferred_over_bare_english() {
    let info = with_automatic(video_info("testvideo03"), &["en", "en-orig"]);

    let selected = select_caption_language(&info, None).expect("original ASR track wins");

    assert_eq!(selected.code, "en-orig");
    assert_eq!(selected.kind, CaptionKind::Automatic);
    assert_eq!(selected.source, LanguageSource::OriginalAsrTrack);
}

#[test]
fn requested_language_prefers_original_automatic_key() {
    let info = with_automatic(video_info("testvideo03"), &["pt", "pt-orig"]);

    let selected = select_caption_language(&info, Some("pt")).expect("original key wins");

    assert_eq!(selected.code, "pt-orig");
    assert_eq!(selected.kind, CaptionKind::Automatic);
    assert_eq!(selected.source, LanguageSource::Requested);
}

#[test]
fn manual_track_still_wins_over_original_automatic_key() {
    let info = {
        let info = with_manual(video_info("testvideo03"), &["en"]);
        with_automatic(info, &["en-orig"])
    };

    let selected = select_caption_language(&info, Some("en")).expect("manual track wins");

    assert_eq!(selected.code, "en");
    assert_eq!(selected.kind, CaptionKind::Manual);
    assert_eq!(selected.source, LanguageSource::Requested);
}

#[test]
fn bare_automatic_english_is_selected_without_an_original_key() {
    let info = with_automatic(video_info("testvideo03"), &["en"]);

    let selected = select_caption_language(&info, None).expect("bare automatic English wins");

    assert_eq!(selected.code, "en");
    assert_eq!(selected.kind, CaptionKind::Automatic);
    assert_eq!(selected.source, LanguageSource::EnglishDefault);
}

#[test]
fn a_sole_manual_track_is_selected() {
    let info = with_manual(video_info("testvideo03"), &["es"]);

    let selected = select_caption_language(&info, None).expect("sole manual track wins");

    assert_eq!(selected.code, "es");
    assert_eq!(selected.source, LanguageSource::SoleManualTrack);
}

#[test]
fn english_default_is_selected_last() {
    let info = {
        let info = with_manual(video_info("testvideo03"), &["de", "ja"]);
        with_automatic(info, &["en"])
    };

    let selected = select_caption_language(&info, None).expect("English default wins");

    assert_eq!(selected.code, "en");
    assert_eq!(selected.kind, CaptionKind::Automatic);
    assert_eq!(selected.source, LanguageSource::EnglishDefault);
}

#[test]
fn requested_language_wins_over_every_rule() {
    let info = with_manual(video_info("testvideo03"), &["ja", "de", "en"]);

    let selected = select_caption_language(&info, Some("de")).expect("requested track wins");

    assert_eq!(selected.code, "de");
    assert_eq!(selected.source, LanguageSource::Requested);
}

#[test]
fn live_chat_is_not_a_caption_track() {
    let info = with_manual(video_info("testvideo03"), &["live_chat"]);

    assert!(available_languages(&info).is_empty());
    assert!(matches!(
        select_caption_language(&info, None),
        Err(Error::NoCaptionTracks { .. })
    ));
}

#[test]
fn available_languages_are_sorted_and_deduplicated() {
    let info = {
        let info = with_manual(video_info("testvideo03"), &["de", "live_chat"]);
        with_automatic(info, &["en", "de"])
    };

    assert_eq!(available_languages(&info), vec!["de", "en"]);
}

#[test]
fn pt_br_request_falls_back_to_base_pt_track() {
    let info = with_manual(video_info("testvideo03"), &["pt"]);

    let selected = select_caption_language(&info, Some("pt-BR")).expect("base language is used");

    assert_eq!(selected.code, "pt");
    assert_eq!(selected.kind, CaptionKind::Manual);
    assert_eq!(selected.source, LanguageSource::Requested);
}

#[test]
fn base_language_fallback_prefers_original_automatic_key() {
    let info = with_automatic(video_info("testvideo03"), &["pt", "pt-orig"]);

    let selected = select_caption_language(&info, Some("pt-BR")).expect("base original key wins");

    assert_eq!(selected.code, "pt-orig");
    assert_eq!(selected.kind, CaptionKind::Automatic);
    assert_eq!(selected.source, LanguageSource::Requested);
}

#[test]
fn exact_pt_br_track_is_preferred_over_base() {
    let info = with_automatic(video_info("testvideo03"), &["pt", "pt-BR"]);

    let selected = select_caption_language(&info, Some("pt-BR")).expect("exact track wins");

    assert_eq!(selected.code, "pt-BR");
    assert_eq!(selected.kind, CaptionKind::Automatic);
}

#[test]
fn requested_language_that_is_absent_is_reported() {
    let info = with_manual(video_info("testvideo03"), &["en"]);

    assert!(matches!(
        select_caption_language(&info, Some("zz")),
        Err(Error::RequestedLanguageUnavailable { .. })
    ));
}

#[test]
fn requested_language_unavailable_message_names_caption_tracks_and_destination_languages() {
    let info = with_manual(video_info("testvideo03"), &["en"]);
    let message = select_caption_language(&info, Some("zz"))
        .expect_err("unknown language is unavailable")
        .to_string();

    assert!(message.contains("zz"), "{message}");
    assert!(message.contains("caption track"), "{message}");
    assert!(message.contains("destination language"), "{message}");
    assert!(message.contains("available captions: en"), "{message}");
}

#[test]
fn no_usable_track_is_reported_when_no_rule_matches() {
    let info = with_manual(video_info("testvideo03"), &["de", "ja", "fr"]);

    assert!(matches!(
        select_caption_language(&info, None),
        Err(Error::NoUsableCaptionTrack { .. })
    ));
}

#[test]
fn a_video_with_no_tracks_reports_no_caption_tracks() {
    let info = video_info("testvideo03");

    assert!(matches!(
        select_caption_language(&info, None),
        Err(Error::NoCaptionTracks { .. })
    ));
}

#[test]
fn caption_options_include_manual_and_original_automatic_tracks_with_labels() {
    let mut info = video_info("testvideo03");
    info.subtitles
        .insert("en".to_owned(), vec![named_caption(Some(" English "))]);
    info.subtitles.insert(
        "de".to_owned(),
        vec![
            named_caption(Some("  ")),
            named_caption(Some("Ignored second entry")),
        ],
    );
    info.subtitles
        .insert("fr".to_owned(), vec![named_caption(None)]);
    info.subtitles
        .insert("fa".to_owned(), vec![named_caption(Some("Persian"))]);
    info.subtitles.insert(
        "live_chat".to_owned(),
        vec![named_caption(Some("Live chat"))],
    );
    info.automatic_captions.insert(
        "en-orig".to_owned(),
        vec![named_caption(Some("English (Original)"))],
    );
    info.automatic_captions
        .insert("pt-orig".to_owned(), vec![named_caption(None)]);
    info.automatic_captions.insert(
        "en".to_owned(),
        vec![named_caption(Some("Duplicate manual code"))],
    );
    info.automatic_captions
        .insert("de".to_owned(), vec![named_caption(Some("Auto German"))]);

    let options = caption_options(&info);

    assert_eq!(
        options,
        vec![
            CaptionOption {
                code: "de".to_owned(),
                label: "de".to_owned(),
                kind: CaptionKind::Manual,
            },
            CaptionOption {
                code: "en".to_owned(),
                label: "English".to_owned(),
                kind: CaptionKind::Manual,
            },
            CaptionOption {
                code: "en-orig".to_owned(),
                label: "English (Original)".to_owned(),
                kind: CaptionKind::Automatic,
            },
            CaptionOption {
                code: "fr".to_owned(),
                label: "fr".to_owned(),
                kind: CaptionKind::Manual,
            },
            CaptionOption {
                code: "fa".to_owned(),
                label: "Persian".to_owned(),
                kind: CaptionKind::Manual,
            },
            CaptionOption {
                code: "pt-orig".to_owned(),
                label: "pt-orig".to_owned(),
                kind: CaptionKind::Automatic,
            },
        ],
        "caption options must be sorted alphabetically by label, then code"
    );
}

#[test]
fn caption_options_skip_automatic_keys_that_duplicate_a_manual_code() {
    let mut info = video_info("testvideo03");
    info.subtitles
        .insert("en".to_owned(), vec![named_caption(Some("English manual"))]);
    info.automatic_captions.insert(
        "en".to_owned(),
        vec![named_caption(Some("English automatic"))],
    );
    info.automatic_captions
        .insert("es".to_owned(), vec![named_caption(None)]);

    let options = caption_options(&info);

    assert_eq!(
        options,
        vec![
            CaptionOption {
                code: "en".to_owned(),
                label: "English manual".to_owned(),
                kind: CaptionKind::Manual,
            },
            CaptionOption {
                code: "es".to_owned(),
                label: "es".to_owned(),
                kind: CaptionKind::Automatic,
            },
        ],
        "an automatic key that duplicates a manual code must be skipped"
    );
}

#[test]
fn caption_options_skip_bare_automatic_keys_when_an_original_track_exists() {
    let mut info = video_info("testvideo03");
    for code in ["en-orig", "en", "de", "pt-BR", "zh-Hans", "fr-en"] {
        info.automatic_captions
            .insert(code.to_owned(), vec![named_caption(None)]);
    }
    info.automatic_captions.insert(
        "en-orig".to_owned(),
        vec![named_caption(Some("English (Original)"))],
    );
    info.automatic_captions.insert(
        "de-orig".to_owned(),
        vec![named_caption(Some("German (Original)"))],
    );

    let options = caption_options(&info);

    assert_eq!(
        options,
        vec![
            CaptionOption {
                code: "en-orig".to_owned(),
                label: "English (Original)".to_owned(),
                kind: CaptionKind::Automatic,
            },
            CaptionOption {
                code: "de-orig".to_owned(),
                label: "German (Original)".to_owned(),
                kind: CaptionKind::Automatic,
            },
        ],
        "only original automatic tracks stay when any -orig key exists"
    );
}

#[test]
fn caption_options_without_original_keys_keep_bare_region_and_script_keys() {
    let mut info = video_info("testvideo03");
    for code in ["en", "pt-BR", "zh-Hans", "zh-Hans-CN", "de-en", "es-419"] {
        info.automatic_captions
            .insert(code.to_owned(), vec![named_caption(None)]);
    }

    let options = caption_options(&info);

    let codes: Vec<&str> = options.iter().map(|option| option.code.as_str()).collect();
    assert_eq!(
        codes,
        vec!["en", "es-419", "pt-BR", "zh-Hans", "zh-Hans-CN"]
    );
    assert!(
        options
            .iter()
            .all(|option| option.kind == CaptionKind::Automatic),
        "{options:?}"
    );
    assert!(
        !codes.contains(&"de-en"),
        "a translated source-pair key must be skipped: {options:?}"
    );
}

#[test]
fn caption_options_include_default_en_orig_and_skip_uncurated_bare_german() {
    let mut info = video_info("testvideo03");
    info.automatic_captions.insert(
        "en-orig".to_owned(),
        vec![named_caption(Some("English (Original)"))],
    );
    info.automatic_captions
        .insert("de".to_owned(), vec![named_caption(Some("German"))]);
    info.formats = vec![format_language("de", Some(10.0))];

    let selected =
        select_caption_language(&info, None).expect("curated original ASR track is the default");
    assert_eq!(selected.code, "en-orig");
    assert_eq!(selected.kind, CaptionKind::Automatic);
    assert_eq!(selected.source, LanguageSource::OriginalAsrTrack);

    let options = caption_options(&info);
    assert_eq!(
        options,
        vec![CaptionOption {
            code: "en-orig".to_owned(),
            label: "English (Original)".to_owned(),
            kind: CaptionKind::Automatic,
        }],
        "only the curated original automatic track must be offered"
    );
    let default_option = options
        .iter()
        .find(|option| option.code == selected.code)
        .expect("default selected code must be present");
    assert_eq!(default_option.kind, CaptionKind::Automatic);
    assert_eq!(default_option.label, "English (Original)");
}

#[test]
fn bare_automatic_original_audio_language_uses_curated_orig_for_default_and_translation() {
    let mut info = video_info("testvideo03");
    info.automatic_captions.insert(
        "en-orig".to_owned(),
        vec![named_caption(Some("English (Original)"))],
    );
    info.automatic_captions
        .insert("de".to_owned(), vec![named_caption(Some("German"))]);
    info.automatic_captions
        .insert("fr".to_owned(), vec![named_caption(Some("French"))]);
    info.formats = vec![format_language("de", Some(10.0))];

    let selected = select_caption_language(&info, None).expect("curated original ASR track wins");
    assert_eq!(selected.code, "en-orig");
    assert_eq!(selected.kind, CaptionKind::Automatic);
    assert_eq!(selected.source, LanguageSource::OriginalAsrTrack);
    assert_ne!(
        selected.code, "de",
        "an uncurated bare automatic key for the audio language must not be selected"
    );

    let default_plan = resolve_language_plan(&info, None).expect("default plan");
    assert_eq!(default_plan.caption.code, "en-orig");
    assert_eq!(default_plan.caption.kind, CaptionKind::Automatic);
    assert_eq!(
        default_plan.caption.source,
        LanguageSource::OriginalAsrTrack
    );
    assert_eq!(default_plan.output_language, "en");
    assert!(!default_plan.translated);

    let german_plan = resolve_language_plan(&info, Some("de")).expect("german translation plan");
    assert_eq!(german_plan.caption.code, "en-orig");
    assert_eq!(german_plan.caption.kind, CaptionKind::Automatic);
    assert_eq!(german_plan.caption.source, LanguageSource::OriginalAsrTrack);
    assert_ne!(
        german_plan.caption.code, "de",
        "German must translate from the original base, never the bare YouTube track"
    );
    assert_eq!(german_plan.output_language, "de");
    assert!(german_plan.translated);

    let options = caption_options(&info);
    assert_eq!(
        options
            .iter()
            .map(|option| option.code.as_str())
            .collect::<Vec<_>>(),
        vec!["en-orig"],
        "bare automatic de and fr tracks are not curated originals"
    );
    let translated = translated_language_options(&info);
    assert!(
        translated
            .iter()
            .any(|option| option.code == "de" && option.label == "German"),
        "German must be offered as a destination language: {translated:?}"
    );
    assert!(
        translated.iter().all(|option| option.code != "en"),
        "English must be excluded because en-orig is the curated original: {translated:?}"
    );
}

#[test]
fn curated_manual_audio_match_still_beats_original_asr_for_default_and_base() {
    let mut info = with_manual(video_info("testvideo03"), &["de"]);
    info = with_automatic(info, &["en-orig"]);
    info.formats = vec![format_language("de", Some(10.0))];

    let selected = select_caption_language(&info, None).expect("manual audio match wins");
    assert_eq!(selected.code, "de");
    assert_eq!(selected.kind, CaptionKind::Manual);
    assert_eq!(selected.source, LanguageSource::OriginalAudioFormat);

    let base = select_base_caption_language(&info).expect("manual audio match is the base");
    assert_eq!(base.code, "de");
    assert_eq!(base.kind, CaptionKind::Manual);
    assert_eq!(base.source, LanguageSource::OriginalAudioFormat);

    let plan = resolve_language_plan(&info, Some("fr")).expect("translated plan");
    assert_eq!(plan.caption.code, "de");
    assert_eq!(plan.caption.kind, CaptionKind::Manual);
    assert_eq!(plan.caption.source, LanguageSource::OriginalAudioFormat);
    assert_eq!(plan.output_language, "fr");
    assert!(plan.translated);
}

#[test]
fn language_tag_for_code_strips_only_the_original_suffix() {
    assert_eq!(language_tag_for_code("en-orig"), "en");
    assert_eq!(language_tag_for_code("pt-BR"), "pt-BR");
    assert_eq!(language_tag_for_code("pt-BR-orig"), "pt-BR");
    assert_eq!(language_tag_for_code("en"), "en");
}

#[test]
fn metadata_language_tag_maps_standard_tags_to_yt_dlp_supported_codes() {
    for (code, expected) in [
        ("zh-Hans", Some("zh-CN")),
        ("zh-Hans-orig", Some("zh-CN")),
        ("zh-Hant", Some("zh-TW")),
        ("pt-BR", Some("pt")),
        ("pt-BR-orig", Some("pt")),
        ("he", Some("iw")),
        ("he-orig", Some("iw")),
        ("en-orig", Some("en")),
        ("fr", Some("fr")),
        ("de-en", Some("de")),
        ("es-419-orig", Some("es-419")),
    ] {
        assert_eq!(
            metadata_language_tag(code).as_deref(),
            expected,
            "unexpected metadata language tag for `{code}`"
        );
    }
}

#[test]
fn metadata_language_tag_preserves_supported_exact_tags_before_primary_fallback() {
    assert_eq!(metadata_language_tag("es-419").as_deref(), Some("es-419"));
    assert_eq!(
        metadata_language_tag("es-419-orig").as_deref(),
        Some("es-419"),
        "a supported exact tag must not be reduced to its primary subtag `es`"
    );
    assert_eq!(metadata_language_tag("pt-PT").as_deref(), Some("pt-PT"));
}

#[test]
fn metadata_language_tag_returns_none_for_unsupported_and_empty_codes() {
    for code in ["xx", "zz-YY", "xx-orig", ""] {
        assert_eq!(
            metadata_language_tag(code),
            None,
            "`{code}` must not map to any yt-dlp metadata language code"
        );
    }
}

#[test]
fn language_tag_strips_the_original_suffix_and_keeps_other_codes() {
    let original = CaptionLanguage {
        code: "en-orig".to_owned(),
        kind: CaptionKind::Automatic,
        source: LanguageSource::OriginalAsrTrack,
    };
    let regional = CaptionLanguage {
        code: "pt-BR".to_owned(),
        kind: CaptionKind::Manual,
        source: LanguageSource::Requested,
    };
    let bare = CaptionLanguage {
        code: "en".to_owned(),
        kind: CaptionKind::Automatic,
        source: LanguageSource::EnglishDefault,
    };

    assert_eq!(original.language_tag(), "en");
    assert_eq!(regional.language_tag(), "pt-BR");
    assert_eq!(bare.language_tag(), "en");
}

fn original_automatic_metadata_script(video_id: &str) -> String {
    let metadata = serde_json::json!({
        "id": video_id,
        "title": "A test video",
        "duration": 120,
        "chapters": serde_json::Value::Null,
        "subtitles": {},
        "automatic_captions": {
            "en": [{ "ext": "vtt", "url": "http://example.invalid/en" }],
            "en-orig": [{ "ext": "vtt", "url": "http://example.invalid/en-orig" }]
        },
        "formats": [{ "language": "en", "language_preference": 10 }]
    });
    let mut script = format!(
        "#!/bin/sh\n\
         log=\"${{FAKE_YT_DLP_LOG:-/dev/null}}\"\n\
         printf '%s\\n' \"$*\" >> \"$log\"\n\
         cat <<'JSON'\n\
         {metadata}\n\
         JSON\n"
    );
    script.push_str(&format!(
        "case \"$*\" in\n  *--write-subs*)\n    cat > {video_id}.en-orig.vtt <<'VTT'\nWEBVTT\n\n"
    ));
    let mut start = 0;
    while start < 120 {
        script.push_str(&format!(
            "00:{:02}:{:02}.000 --> 00:{:02}:{:02}.000\nline at {} seconds\n\n",
            start / 60,
            start % 60,
            (start + 10) / 60,
            (start + 10) % 60,
            start
        ));
        start += 10;
    }
    script.push_str("VTT\n    ;;\nesac\n");
    script
}

#[test]
fn cold_run_fetches_en_orig_when_metadata_has_both_automatic_english_keys() {
    let temp = TempDir::new("youtube-orig-language");
    let bin_dir = temp.path().join("bin");
    let home = temp.path().join("home");
    let cache = temp.path().join("cache");
    for dir in [&bin_dir, &home, &cache] {
        fs::create_dir_all(dir).expect("create fixture dir");
    }
    let video_id = "testvideo03";
    write_executable(
        &bin_dir.join("yt-dlp"),
        &original_automatic_metadata_script(video_id),
    );
    let log = temp.path().join("yt-dlp.log");
    let server = success_provider();
    let mut command = readyourvid_command(&bin_dir, &home, &cache, temp.path());
    configure_llm(&mut command, &server.url());

    let output = command
        .env("FAKE_YT_DLP_LOG", &log)
        .arg(video_id)
        .output()
        .expect("run readyourvid binary");

    assert!(
        output.status.success(),
        "run failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let invocations = read_invocations(&log);
    assert_eq!(
        invocations.len(),
        2,
        "a cold run probes metadata then fetches captions: {invocations:?}"
    );
    assert!(
        invocations[1].contains("--sub-langs en-orig"),
        "the caption fetch must request en-orig: {invocations:?}"
    );
    assert!(
        invocations[1].contains("--extractor-args youtube:lang=en"),
        "the caption fetch must request the stripped language tag: {invocations:?}"
    );
    let rendered = String::from_utf8_lossy(&output.stdout);
    assert!(
        rendered.contains("language: \"en\""),
        "the article language omits the -orig suffix: {rendered}"
    );
}

fn primary_subtag(code: &str) -> &str {
    code.split('-').next().unwrap_or(code)
}

#[test]
fn target_language_catalog_is_sorted_and_unique() {
    let labels: Vec<String> = TARGET_LANGUAGES
        .iter()
        .map(|language| language.label.to_lowercase())
        .collect();
    let mut sorted = labels.clone();
    sorted.sort();
    assert_eq!(
        labels, sorted,
        "the destination catalog must stay alphabetical by label"
    );

    let mut codes: Vec<&str> = TARGET_LANGUAGES
        .iter()
        .map(|language| language.code)
        .collect();
    let total = codes.len();
    codes.sort_unstable();
    codes.dedup();
    assert_eq!(
        codes.len(),
        total,
        "destination language codes must be unique"
    );

    for code in [
        "fr", "de", "es", "pt", "pt-BR", "es-419", "zh-Hans", "zh-Hant",
    ] {
        assert!(
            is_target_language(code),
            "`{code}` must be a destination language"
        );
    }
    assert!(!is_target_language("en-orig"));
    assert!(!is_target_language("zz"));
}

#[test]
fn translated_language_options_sort_and_exclude_original_primary_subtags() {
    let mut info = video_info("testvideo03");
    info.subtitles
        .insert("en".to_owned(), vec![named_caption(Some("English"))]);
    info.subtitles.insert(
        "pt-BR".to_owned(),
        vec![named_caption(Some("Portuguese (Brazil)"))],
    );
    info.subtitles.insert(
        "es-419".to_owned(),
        vec![named_caption(Some("Spanish (Latin America)"))],
    );
    info.automatic_captions.insert(
        "en-orig".to_owned(),
        vec![named_caption(Some("English (Original)"))],
    );

    let options = translated_language_options(&info);

    let excluded_primaries = ["en", "pt", "es"];
    let expected: Vec<TranslatedLanguageOption> = TARGET_LANGUAGES
        .iter()
        .filter(|target| !excluded_primaries.contains(&primary_subtag(target.code)))
        .map(|target| TranslatedLanguageOption {
            code: target.code.to_owned(),
            label: target.label.to_owned(),
        })
        .collect();
    assert_eq!(
        options, expected,
        "translated choices must exclude every original primary subtag"
    );
    for excluded in ["en", "pt", "pt-BR", "es", "es-419", "en-orig"] {
        assert!(
            !options.iter().any(|option| option.code == excluded),
            "`{excluded}` must not be offered for translation: {options:?}"
        );
    }
    for (code, label) in [("fr", "French"), ("de", "German"), ("ja", "Japanese")] {
        assert!(
            options
                .iter()
                .any(|option| option.code == code && option.label == label),
            "`{label}` must be offered: {options:?}"
        );
    }
    let labels: Vec<String> = options
        .iter()
        .map(|option| option.label.to_lowercase())
        .collect();
    let mut sorted = labels.clone();
    sorted.sort();
    assert_eq!(labels, sorted, "translated options must be alphabetical");
}

#[test]
fn translated_language_options_include_french_when_only_english_and_german_are_original() {
    let info = with_manual(video_info("testvideo03"), &["en", "de"]);

    let options = translated_language_options(&info);

    assert!(
        options
            .iter()
            .any(|option| option.code == "fr" && option.label == "French"),
        "French must be offered when only English and German have captions: {options:?}"
    );
    assert!(
        options
            .iter()
            .all(|option| !["en", "de"].contains(&primary_subtag(&option.code))),
        "original primary languages must stay excluded: {options:?}"
    );
}

#[test]
fn translated_language_options_are_empty_without_original_captions() {
    assert!(translated_language_options(&video_info("testvideo03")).is_empty());

    let mut live_chat_only = video_info("testvideo03");
    live_chat_only.automatic_captions.insert(
        "live_chat".to_owned(),
        vec![named_caption(Some("Live chat"))],
    );
    assert!(
        translated_language_options(&live_chat_only).is_empty(),
        "a live chat entry is not a caption track and must not enable translated choices"
    );
}

#[test]
fn select_base_prefers_original_audio_matched_manual_option_over_automatic() {
    let mut info = with_manual(video_info("testvideo03"), &["de"]);
    info = with_automatic(info, &["de-orig", "en-orig"]);
    info.formats = vec![format_language("de", Some(10.0))];

    let selected = select_base_caption_language(&info).expect("audio format picks the base");

    assert_eq!(selected.code, "de");
    assert_eq!(selected.kind, CaptionKind::Manual);
    assert_eq!(selected.source, LanguageSource::OriginalAudioFormat);
}

#[test]
fn select_base_falls_back_to_the_first_orig_key_before_manual_or_bare_automatic() {
    let info = with_automatic(
        video_info("testvideo03"),
        &["fr-orig", "en-orig", "de", "en"],
    );

    let selected = select_base_caption_language(&info).expect("first -orig key is the base");

    assert_eq!(selected.code, "en-orig");
    assert_eq!(selected.kind, CaptionKind::Automatic);
    assert_eq!(selected.source, LanguageSource::OriginalAsrTrack);
}

#[test]
fn select_base_matches_original_audio_to_a_curated_automatic_option() {
    let mut info = with_automatic(video_info("testvideo03"), &["en-orig", "fr-orig", "de"]);
    info.formats = vec![format_language("fr", Some(10.0))];

    let selected = select_base_caption_language(&info).expect("audio format picks the base");

    assert_eq!(selected.code, "fr-orig");
    assert_eq!(selected.kind, CaptionKind::Automatic);
    assert_eq!(selected.source, LanguageSource::OriginalAudioFormat);
    assert_ne!(
        selected.code, "de",
        "a bare automatic translation key must not be chosen when a curated -orig track exists"
    );
}

#[test]
fn select_base_prefers_a_non_pair_manual_track_and_only_then_picks_a_pair_by_code() {
    let info = with_manual(video_info("testvideo03"), &["de-en", "fr"]);

    let selected = select_base_caption_language(&info).expect("non-pair manual wins");

    assert_eq!(selected.code, "fr");
    assert_eq!(selected.kind, CaptionKind::Manual);
    assert_eq!(selected.source, LanguageSource::FirstAvailableTranscript);

    let pairs_only = with_manual(video_info("testvideo03"), &["fr-de", "es-fr"]);
    let selected = select_base_caption_language(&pairs_only).expect("pair fallback picks by code");
    assert_eq!(selected.code, "es-fr");
    assert_eq!(selected.kind, CaptionKind::Manual);
    assert_eq!(selected.source, LanguageSource::FirstAvailableTranscript);
}

#[test]
fn select_base_falls_back_to_a_bare_automatic_track_only_without_an_orig_key() {
    let mut info = video_info("testvideo03");
    for code in ["pt-BR", "de", "fr-en"] {
        info.automatic_captions
            .insert(code.to_owned(), vec![named_caption(None)]);
    }

    let selected = select_base_caption_language(&info).expect("bare automatic fallback is usable");

    assert_eq!(selected.code, "de");
    assert_eq!(selected.kind, CaptionKind::Automatic);
    assert_eq!(selected.source, LanguageSource::FirstAvailableTranscript);
}

#[test]
fn select_base_reports_missing_and_unusable_tracks() {
    let empty = video_info("testvideo03");
    assert!(matches!(
        select_base_caption_language(&empty),
        Err(Error::NoCaptionTracks { .. })
    ));

    let mut unusable = video_info("testvideo03");
    unusable
        .automatic_captions
        .insert("de-en".to_owned(), vec![named_caption(None)]);
    assert!(matches!(
        select_base_caption_language(&unusable),
        Err(Error::NoUsableCaptionTrack { .. })
    ));
}

#[test]
fn resolve_language_plan_none_uses_the_default_original_and_strips_orig() {
    let info = with_automatic(video_info("testvideo03"), &["en-orig", "fr"]);

    let plan = resolve_language_plan(&info, None).expect("default plan");

    assert_eq!(plan.caption.code, "en-orig");
    assert_eq!(plan.caption.kind, CaptionKind::Automatic);
    assert_eq!(plan.caption.source, LanguageSource::OriginalAsrTrack);
    assert_eq!(plan.output_language, "en");
    assert!(!plan.translated);
}

#[test]
fn resolve_language_plan_accepts_curated_original_codes_including_pt_br_base_fallback() {
    let info = {
        let info = with_manual(video_info("testvideo03"), &["en", "pt"]);
        with_automatic(info, &["en-orig"])
    };

    let manual = resolve_language_plan(&info, Some("en")).expect("manual en plan");
    assert_eq!(manual.caption.code, "en");
    assert_eq!(manual.caption.kind, CaptionKind::Manual);
    assert_eq!(manual.output_language, "en");
    assert!(!manual.translated);

    let original = resolve_language_plan(&info, Some("en-orig")).expect("en-orig plan");
    assert_eq!(original.caption.code, "en-orig");
    assert_eq!(original.caption.kind, CaptionKind::Automatic);
    assert_eq!(original.output_language, "en");
    assert!(!original.translated);

    let regional = resolve_language_plan(&info, Some("pt-BR")).expect("pt-BR base fallback plan");
    assert_eq!(regional.caption.code, "pt");
    assert_eq!(regional.caption.kind, CaptionKind::Manual);
    assert_eq!(regional.caption.source, LanguageSource::Requested);
    assert_eq!(regional.output_language, "pt");
    assert!(!regional.translated);
}

#[test]
fn resolve_language_plan_translates_a_destination_from_the_base_transcript() {
    let info = {
        let info = with_manual(video_info("testvideo03"), &["de"]);
        with_automatic(info, &["en-orig"])
    };

    let plan = resolve_language_plan(&info, Some("fr")).expect("translated plan");
    assert_eq!(plan.caption.code, "en-orig");
    assert_eq!(plan.caption.kind, CaptionKind::Automatic);
    assert_eq!(plan.caption.source, LanguageSource::OriginalAsrTrack);
    assert_eq!(plan.output_language, "fr");
    assert!(plan.translated);

    let simple = with_manual(video_info("testvideo03"), &["en"]);
    let plan = resolve_language_plan(&simple, Some("pt-BR")).expect("regional destination plan");
    assert_eq!(plan.caption.code, "en");
    assert_eq!(plan.output_language, "pt-BR");
    assert!(plan.translated);
}

#[test]
fn resolve_language_plan_treats_a_bare_automatic_destination_as_a_translation() {
    let info = with_automatic(video_info("testvideo03"), &["en-orig", "fr"]);

    let plan = resolve_language_plan(&info, Some("fr")).expect("translated fr plan");

    assert!(
        plan.translated,
        "bare automatic fr must not be treated as an original track when en-orig exists"
    );
    assert_eq!(plan.caption.code, "en-orig");
    assert_eq!(plan.caption.kind, CaptionKind::Automatic);
    assert_eq!(plan.caption.source, LanguageSource::OriginalAsrTrack);
    assert_eq!(plan.output_language, "fr");
}

#[test]
fn resolve_language_plan_rejects_unknown_codes_and_reports_missing_captions_first() {
    let info = with_manual(video_info("testvideo03"), &["en"]);
    assert!(matches!(
        resolve_language_plan(&info, Some("zz")),
        Err(Error::RequestedLanguageUnavailable { code, .. }) if code == "zz"
    ));

    let empty = video_info("testvideo03");
    assert!(matches!(
        resolve_language_plan(&empty, None),
        Err(Error::NoCaptionTracks { .. })
    ));
    assert!(matches!(
        resolve_language_plan(&empty, Some("fr")),
        Err(Error::NoCaptionTracks { .. })
    ));
}
