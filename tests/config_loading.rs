//! Configuration loading: defaults, validation, precedence, and redaction (decision 20).

mod common;

use std::fs;
use std::path::PathBuf;

use common::TempDir;
use readyourvid::config::{
    DEFAULT_CONTEXT_BUDGET_TOKENS, DEFAULT_SECTION_CONCURRENCY, ENV_API_KEY, ENV_BASE_URL,
    ENV_MODEL, ProposeStructure, load_from,
};
use readyourvid::error::Error;

const VALID_CONFIG: &str = "base_url = \"https://api.example.com\"\n\
                            model = \"test-model\"\n\
                            api_key = \"file-secret\"\n";

fn write_config(dir: &TempDir, contents: &str) -> PathBuf {
    let path = dir.path().join("config.toml");
    fs::write(&path, contents).expect("write config");
    path
}

fn no_environment(_: &str) -> Option<String> {
    None
}

fn load_without_environment(
    contents: &str,
) -> readyourvid::error::Result<readyourvid::config::Config> {
    let dir = TempDir::new("config");
    let path = write_config(&dir, contents);
    load_from(&path, no_environment)
}

#[test]
fn context_budget_defaults_when_absent() {
    let config = load_without_environment(VALID_CONFIG).expect("valid config loads");

    assert_eq!(config.context_budget_tokens, DEFAULT_CONTEXT_BUDGET_TOKENS);
}

#[test]
fn context_budget_override_is_accepted() {
    let contents = format!("{VALID_CONFIG}context_budget_tokens = 5000\n");

    let config = load_without_environment(&contents).expect("override loads");

    assert_eq!(config.context_budget_tokens, 5000);
}

#[test]
fn context_budget_below_minimum_is_rejected() {
    let contents = format!("{VALID_CONFIG}context_budget_tokens = 999\n");

    let error = load_without_environment(&contents).expect_err("999 is below the minimum");

    match error {
        Error::InvalidContextBudget { value, minimum } => {
            assert_eq!(value, 999);
            assert_eq!(minimum, 1000);
        }
        other => panic!("unexpected error: {other}"),
    }
}

#[test]
fn unknown_config_field_is_rejected() {
    let contents = format!("{VALID_CONFIG}surprise = true\n");

    let error = load_without_environment(&contents).expect_err("unknown field is rejected");

    assert!(matches!(error, Error::ConfigParse { .. }), "got: {error}");
}

#[test]
fn section_concurrency_defaults_to_three() {
    let config = load_without_environment(VALID_CONFIG).expect("valid config loads");

    assert_eq!(config.section_concurrency, DEFAULT_SECTION_CONCURRENCY);
    assert_eq!(config.section_concurrency, 3);
}

#[test]
fn section_concurrency_below_one_clamps_to_one() {
    let contents = format!("{VALID_CONFIG}section_concurrency = 0\n");

    let config = load_without_environment(&contents).expect("zero clamps instead of failing");

    assert_eq!(config.section_concurrency, 1);
}

#[test]
fn section_concurrency_above_eight_clamps_to_eight() {
    let contents = format!("{VALID_CONFIG}section_concurrency = 99\n");

    let config = load_without_environment(&contents).expect("99 clamps instead of failing");

    assert_eq!(config.section_concurrency, 8);
}

#[test]
fn section_concurrency_non_integer_is_rejected() {
    let contents = format!("{VALID_CONFIG}section_concurrency = \"three\"\n");

    let error = load_without_environment(&contents).expect_err("a non-integer is rejected");

    assert!(matches!(error, Error::ConfigParse { .. }), "got: {error}");
}

#[test]
fn propose_structure_defaults_to_auto() {
    let config = load_without_environment(VALID_CONFIG).expect("valid config loads");

    assert_eq!(config.propose_structure, ProposeStructure::Auto);
}

#[test]
fn propose_structure_accepts_auto_and_always() {
    for value in ["auto", "always"] {
        let contents = format!("{VALID_CONFIG}propose_structure = \"{value}\"\n");

        let config = load_without_environment(&contents).expect("a known mode loads");

        let expected = match value {
            "always" => ProposeStructure::Always,
            _ => ProposeStructure::Auto,
        };
        assert_eq!(config.propose_structure, expected, "value: {value}");
    }
}

#[test]
fn propose_structure_rejects_an_unknown_value() {
    let contents = format!("{VALID_CONFIG}propose_structure = \"sometimes\"\n");

    let error = load_without_environment(&contents).expect_err("an unknown mode is rejected");

    assert!(matches!(error, Error::ConfigParse { .. }), "got: {error}");
}

#[test]
fn environment_overrides_file_values() {
    let dir = TempDir::new("config");
    let path = write_config(&dir, VALID_CONFIG);
    let lookup = |name: &str| match name {
        ENV_BASE_URL => Some("https://env.example/".to_owned()),
        ENV_MODEL => Some("env-model".to_owned()),
        ENV_API_KEY => Some("env-secret".to_owned()),
        _ => None,
    };

    let config = load_from(&path, lookup).expect("environment supplies values");

    assert_eq!(config.llm.base_url, "https://env.example");
    assert_eq!(config.llm.model, "env-model");
    assert_eq!(config.llm.api_key.expose_secret(), "env-secret");
}

#[test]
fn debug_output_never_contains_the_api_key() {
    let dir = TempDir::new("config");
    let path = write_config(&dir, VALID_CONFIG);
    let config = load_from(&path, no_environment).expect("valid config loads");

    let config_debug = format!("{config:?}");
    let key_debug = format!("{:?}", config.llm.api_key);

    assert!(!config_debug.contains("file-secret"), "{config_debug}");
    assert!(!key_debug.contains("file-secret"), "{key_debug}");
    assert_eq!(key_debug, "ApiKey(<redacted>)");
    assert_eq!(config.llm.api_key.expose_secret(), "file-secret");
}

#[test]
fn missing_required_field_is_reported() {
    let contents = "base_url = \"https://api.example.com\"\n";

    let error = load_without_environment(contents).expect_err("model and key are missing");

    assert!(
        matches!(error, Error::MissingConfigField { .. }),
        "got: {error}"
    );
}

#[test]
fn invalid_base_url_is_rejected() {
    let contents = "base_url = \"api.example.com\"\n\
                    model = \"m\"\n\
                    api_key = \"k\"\n";

    let error = load_without_environment(contents).expect_err("scheme is required");

    assert!(matches!(error, Error::InvalidBaseUrl), "got: {error}");
}

#[test]
fn timeout_below_one_second_is_rejected() {
    let contents = format!("{VALID_CONFIG}timeout_seconds = 0\n");

    let error = load_without_environment(&contents).expect_err("zero timeout is invalid");

    assert!(
        matches!(error, Error::InvalidTimeout { value: 0 }),
        "got: {error}"
    );
}
