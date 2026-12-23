//! Word targeting and Markdown/JSON rendering (decisions 18 and 21).

use readyourvid::article::{
    Article, ArticleSection, CompressionBand, Summary, Usage, count_words, target_word_count,
};
use readyourvid::segment::{Section, SegmentationMode};
use serde_json::Value;

fn sample_article() -> Article {
    Article {
        title: "A \"quoted\" title \\ path\nsecond line".to_owned(),
        url: "https://www.youtube.com/watch?v=testvideo03".to_owned(),
        video_id: "testvideo03".to_owned(),
        language: "en".to_owned(),
        segmentation: SegmentationMode::Fallback,
        prompt_hash: "0123456789abcdef".to_owned(),
        model: "test-model".to_owned(),
        compression_band: CompressionBand::standard(),
        usage: Usage {
            prompt_tokens: 1_200,
            completion_tokens: 300,
            cached_tokens: 0,
            reasoning_tokens: 0,
            cost_usd: Some(0.0123),
        },
        summary: Summary {
            summary: "Short summary.".to_owned(),
            key_points: vec!["one".to_owned(), "two".to_owned()],
        },
        sections: vec![ArticleSection {
            section: Section {
                title: "Part 1".to_owned(),
                start: 0.0,
                end: 300.0,
            },
            prose: "Body text.".to_owned(),
        }],
    }
}

#[test]
fn target_word_count_is_a_quarter_clamped_to_the_band() {
    let cases = [
        (0, 120),
        (479, 120),
        (480, 120),
        (1000, 250),
        (1600, 400),
        (9999, 400),
    ];

    for (source_words, expected) in cases {
        assert_eq!(
            target_word_count(source_words),
            expected,
            "source words: {source_words}"
        );
    }
}

#[test]
fn words_are_counted_on_whitespace() {
    assert_eq!(count_words("one  two\nthree\tfour"), 4);
    assert_eq!(count_words("   "), 0);
}

#[test]
fn markdown_has_front_matter_yaml_escaping_and_sections() {
    let markdown = sample_article().render_markdown();

    assert!(markdown.starts_with("---\n"));
    assert!(markdown.contains("title: \"A \\\"quoted\\\" title \\\\ path second line\""));
    assert!(markdown.contains("segmentation: fallback"));
    assert!(markdown.contains("model: \"test-model\""));
    assert!(markdown.contains("section_count: 1"));
    assert!(markdown.contains("compression_band: \"120-400\""));
    assert!(markdown.contains("## Summary"));
    assert!(markdown.contains("- one"));
    assert!(markdown.contains("# A \"quoted\" title \\ path second line"));
    assert!(markdown.contains("## Part 1"));
    assert!(markdown.contains("Body text."));
    assert!(!markdown.ends_with('\n'));
}

#[test]
fn markdown_front_matter_places_tokens_and_cost_after_compression_band() {
    let markdown = sample_article().render_markdown();

    let band = markdown.find("compression_band:").expect("band line");
    let tokens = markdown.find("tokens: 1500").expect("tokens line");
    let cost = markdown
        .find("cost_usd: \"0.0123\"")
        .expect("cost_usd line");
    assert!(band < tokens, "tokens must follow compression_band");
    assert!(tokens < cost, "cost_usd must follow tokens");
}

#[test]
fn markdown_front_matter_omits_cost_when_unknown() {
    let mut article = sample_article();
    article.usage.cost_usd = None;

    let markdown = article.render_markdown();

    assert!(markdown.contains("tokens: 1500"), "{markdown}");
    assert!(!markdown.contains("cost_usd"), "{markdown}");
}

#[test]
fn json_rendering_nests_usage_under_a_usage_object() {
    let rendered = sample_article().render_json().expect("article serializes");
    let value: Value = serde_json::from_str(&rendered).expect("valid JSON");

    assert_eq!(value["usage"]["prompt_tokens"].as_u64(), Some(1200));
    assert_eq!(value["usage"]["completion_tokens"].as_u64(), Some(300));
    assert_eq!(value["usage"]["cached_tokens"].as_u64(), Some(0));
    assert_eq!(value["usage"]["reasoning_tokens"].as_u64(), Some(0));
    assert_eq!(value["usage"]["cost_usd"].as_f64(), Some(0.0123));
    assert!(value.get("tokens").is_none(), "usage is nested, not flat");
}

#[test]
fn json_rendering_carries_the_same_data() {
    let rendered = sample_article().render_json().expect("article serializes");
    let value: Value = serde_json::from_str(&rendered).expect("valid JSON");

    assert_eq!(value["section_count"].as_u64(), Some(1));
    assert_eq!(value["segmentation"].as_str(), Some("fallback"));
    assert_eq!(value["compression_band"]["min_words"].as_u64(), Some(120));
    assert_eq!(value["compression_band"]["max_words"].as_u64(), Some(400));
    assert_eq!(value["sections"][0]["title"].as_str(), Some("Part 1"));
    assert_eq!(value["sections"][0]["start"].as_f64(), Some(0.0));
    assert_eq!(value["sections"][0]["end"].as_f64(), Some(300.0));
    assert_eq!(value["sections"][0]["prose"].as_str(), Some("Body text."));
    assert_eq!(value["summary"]["summary"].as_str(), Some("Short summary."));
    assert_eq!(value["summary"]["key_points"][0].as_str(), Some("one"));
    assert_eq!(value["prompt_hash"].as_str(), Some("0123456789abcdef"));
    assert_eq!(value["model"].as_str(), Some("test-model"));
}
