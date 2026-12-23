//! Provider-aware config parsing, provider presets, legacy defaults, and safe config writes.

mod common;

use std::fs;
use std::path::PathBuf;

use common::{TempDir, write_file};
use readyourvid::config::{
    ENV_API_KEY, ENV_BASE_URL, ENV_MODEL, ENV_PROVIDER, LlmProvider, load_from, load_models_from,
    oauth_credentials_path_for, resolve_oauth_config_path, write_provider_config,
};
use readyourvid::error::Error;

const CHATGPT_URL: &str = "https://api.openai.com/v1";
const OPENROUTER_URL: &str = "https://openrouter.ai/api/v1";
const OPENCODE_URL: &str = "https://opencode.ai/inference/go/openai/v1";
const ANTHROPIC_URL: &str = "https://api.anthropic.com";
const GEMINI_URL: &str = "https://generativelanguage.googleapis.com/v1beta";

fn no_environment(_: &str) -> Option<String> {
    None
}

fn load_without_environment(
    contents: &str,
) -> readyourvid::error::Result<readyourvid::config::Config> {
    let dir = TempDir::new("provider-config");
    let path = dir.path().join("config.toml");
    write_file(&path, contents);
    load_from(&path, no_environment)
}

fn provider_config(provider: &str, extra: &str) -> String {
    format!("provider = \"{provider}\"\n{extra}")
}

#[test]
fn all_six_provider_values_parse_and_round_trip() {
    let cases = [
        ("chatgpt", LlmProvider::ChatGpt),
        ("openrouter", LlmProvider::OpenRouter),
        ("opencode", LlmProvider::OpenCode),
        ("anthropic", LlmProvider::Anthropic),
        ("gemini", LlmProvider::Gemini),
        ("openai_compatible", LlmProvider::OpenAiCompatible),
    ];

    for (value, expected) in cases {
        let contents = provider_config(
            value,
            "base_url = \"https://endpoint.example\"\nmodel = \"m\"\napi_key = \"k\"\n",
        );
        let config = load_without_environment(&contents)
            .unwrap_or_else(|error| panic!("provider `{value}` must load: {error}"));

        assert_eq!(config.provider, expected, "value: {value}");
        assert_eq!(expected.as_str(), value);
        assert_eq!(LlmProvider::from_str(value), Some(expected));
        assert_eq!(
            value
                .parse::<LlmProvider>()
                .expect("FromStr parses provider"),
            expected
        );
        assert!(LlmProvider::ALL.contains(&expected));
    }

    assert_eq!(LlmProvider::ALL.len(), 6);
}

#[test]
fn provider_default_base_urls_are_used_when_the_file_omits_base_url() {
    let expected = [
        (LlmProvider::ChatGpt, Some(CHATGPT_URL)),
        (LlmProvider::OpenRouter, Some(OPENROUTER_URL)),
        (LlmProvider::OpenCode, Some(OPENCODE_URL)),
        (LlmProvider::Anthropic, Some(ANTHROPIC_URL)),
        (LlmProvider::Gemini, Some(GEMINI_URL)),
        (LlmProvider::OpenAiCompatible, None),
    ];

    for (provider, expected_url) in expected {
        assert_eq!(provider.default_base_url(), expected_url);
        let mut contents = format!("provider = \"{}\"\nmodel = \"m\"\n", provider.as_str());
        if provider != LlmProvider::ChatGpt && provider != LlmProvider::OpenAiCompatible {
            contents.push_str("api_key = \"k\"\n");
        }
        let dir = TempDir::new("provider-default-url");
        let path = dir.path().join("config.toml");
        write_file(&path, &contents);

        match expected_url {
            Some(url) => {
                let config = load_from(&path, no_environment)
                    .unwrap_or_else(|error| panic!("{} must load: {error}", provider.as_str()));
                assert_eq!(config.llm.base_url, url, "{}", provider.as_str());

                let models = load_models_from(&path, no_environment)
                    .unwrap_or_else(|error| panic!("models config must load: {error}"));
                assert_eq!(models.provider, provider);
                assert_eq!(models.base_url, url);
                assert_eq!(models.model.as_deref(), Some("m"));
            }
            None => {
                let error = load_from(&path, no_environment)
                    .expect_err("openai_compatible needs an explicit base_url");
                match error {
                    Error::MissingConfigField { field, .. } => assert_eq!(field, "base_url"),
                    other => panic!("unexpected error: {other}"),
                }
                let models_error = load_models_from(&path, no_environment)
                    .expect_err("openai_compatible models config needs a base_url");
                assert!(matches!(
                    models_error,
                    Error::MissingConfigField {
                        field: "base_url",
                        ..
                    }
                ));
            }
        }
    }
}

#[test]
fn legacy_config_without_provider_defaults_to_openai_compatible() {
    let contents = "base_url = \"https://legacy.example\"\n\
                    model = \"legacy-model\"\n\
                    api_key = \"legacy-key\"\n";

    let config = load_without_environment(contents).expect("legacy config loads");

    assert_eq!(config.provider, LlmProvider::OpenAiCompatible);
    assert_eq!(config.llm.base_url, "https://legacy.example");
    assert_eq!(config.llm.model, "legacy-model");
    assert_eq!(config.llm.api_key.expose_secret(), "legacy-key");
    assert_eq!(config.oauth_credentials_path, None);
}

#[test]
fn invalid_provider_values_fail_safely() {
    let secret = "sk-invalid-provider-secret-1234";
    let file_error = load_without_environment(&format!(
        "provider = \"{secret}\"\nbase_url = \"https://endpoint.example\"\n\
         model = \"m\"\napi_key = \"k\"\n"
    ))
    .expect_err("unknown provider in file must fail");

    assert!(
        matches!(file_error, Error::ConfigParse { .. }),
        "got: {file_error}"
    );
    let file_text = file_error.to_string();
    assert!(
        !file_text.contains(secret) && !file_text.contains("sk-"),
        "config parse error echoed the provider value: {file_text}"
    );
    assert!(
        file_text.contains("line") && file_text.contains("column"),
        "config parse error must keep its location: {file_text}"
    );

    let dir = TempDir::new("invalid-env-provider");
    let path = dir.path().join("config.toml");
    write_file(
        &path,
        "provider = \"openrouter\"\nmodel = \"m\"\napi_key = \"k\"\n",
    );
    let env_error = load_from(&path, |name| {
        (name == ENV_PROVIDER).then(|| secret.to_owned())
    })
    .expect_err("unknown provider in environment must fail");

    assert!(
        matches!(env_error, Error::InvalidProvider),
        "got: {env_error}"
    );
    let env_text = env_error.to_string();
    assert!(
        !env_text.contains(secret),
        "invalid provider error echoed the raw value: {env_text}"
    );
    for supported in [
        "chatgpt",
        "openrouter",
        "opencode",
        "anthropic",
        "gemini",
        "openai_compatible",
    ] {
        assert!(
            env_text.contains(supported),
            "error should list `{supported}`: {env_text}"
        );
    }
    assert!(matches!(
        load_models_from(&path, |name| (name == ENV_PROVIDER)
            .then(|| secret.to_owned())),
        Err(Error::InvalidProvider)
    ));
}

#[test]
fn environment_provider_override_wins_and_empty_override_is_ignored() {
    let dir = TempDir::new("env-provider");
    let path = dir.path().join("config.toml");
    write_file(
        &path,
        "provider = \"gemini\"\nmodel = \"m\"\napi_key = \"k\"\n",
    );

    let overridden = load_from(&path, |name| {
        (name == ENV_PROVIDER).then(|| "  Anthropic  ".to_owned())
    })
    .expect("env provider override loads");
    assert_eq!(overridden.provider, LlmProvider::Anthropic);
    assert_eq!(
        overridden.llm.base_url, ANTHROPIC_URL,
        "the env provider's default base URL must apply when the file omits base_url"
    );

    let models = load_models_from(&path, |name| {
        (name == ENV_PROVIDER).then(|| "OpenRouter".to_owned())
    })
    .expect("env provider override loads models config");
    assert_eq!(models.provider, LlmProvider::OpenRouter);
    assert_eq!(models.base_url, OPENROUTER_URL);

    let blank_env = load_from(&path, |name| {
        (name == ENV_PROVIDER).then(|| "   ".to_owned())
    })
    .expect("blank env provider is ignored");
    assert_eq!(blank_env.provider, LlmProvider::Gemini);

    let file_url = "provider = \"openrouter\"\nbase_url = \"https://custom.example\"\n\
                    model = \"m\"\napi_key = \"k\"\n";
    write_file(&path, file_url);
    let custom = load_from(&path, |name| {
        (name == ENV_PROVIDER).then(|| "opencode".to_owned())
    })
    .expect("env provider with explicit file base_url loads");
    assert_eq!(custom.provider, LlmProvider::OpenCode);
    assert_eq!(
        custom.llm.base_url, "https://custom.example",
        "an explicit file base_url still wins over the provider preset"
    );
}

#[test]
fn chatgpt_allows_missing_or_empty_api_key_while_key_providers_require_it() {
    for provider in LlmProvider::ALL {
        let dir = TempDir::new("provider-api-key");
        let path = dir.path().join("config.toml");
        let contents = if provider == LlmProvider::ChatGpt {
            "provider = \"chatgpt\"\nmodel = \"m\"\n".to_owned()
        } else {
            let base_url = provider
                .default_base_url()
                .unwrap_or("https://endpoint.example");
            format!(
                "provider = \"{}\"\nbase_url = \"{base_url}\"\nmodel = \"m\"\n",
                provider.as_str()
            )
        };
        write_file(&path, &contents);

        let outcome = load_from(&path, no_environment);
        if provider == LlmProvider::ChatGpt {
            let config = outcome.expect("chatgpt does not require an api_key");
            assert_eq!(config.provider, LlmProvider::ChatGpt);
            assert_eq!(config.llm.api_key.expose_secret(), "");
            assert_eq!(config.llm.base_url, CHATGPT_URL);
            assert_eq!(
                config.oauth_credentials_path,
                Some(PathBuf::from(format!("{}.auth.json", path.display())))
            );
        } else {
            let error = outcome.expect_err("provider requires an api_key");
            match error {
                Error::MissingConfigField { field, .. } => {
                    assert_eq!(field, "api_key", "provider: {}", provider.as_str());
                }
                other => panic!("unexpected error for {}: {other}", provider.as_str()),
            }
        }
        assert_eq!(
            provider.requires_api_key(),
            provider != LlmProvider::ChatGpt
        );
    }

    let chatgpt_empty = load_without_environment(
        "provider = \"chatgpt\"\nbase_url = \"https://api.openai.com/v1\"\n\
         model = \"m\"\napi_key = \"\"\n",
    )
    .expect("blank api_key is allowed for chatgpt");
    assert_eq!(chatgpt_empty.llm.api_key.expose_secret(), "");

    let chatgpt_present = load_without_environment(
        "provider = \"chatgpt\"\nmodel = \"m\"\napi_key = \"extra-key\"\n",
    )
    .expect("an explicit chatgpt key is still accepted");
    assert_eq!(chatgpt_present.llm.api_key.expose_secret(), "extra-key");

    let dir = TempDir::new("provider-env-key");
    let path = dir.path().join("config.toml");
    write_file(&path, "provider = \"openrouter\"\nmodel = \"m\"\n");
    let config = load_from(&path, |name| {
        (name == ENV_API_KEY).then(|| "env-provider-key".to_owned())
    })
    .expect("env api_key satisfies the requirement");
    assert_eq!(config.llm.api_key.expose_secret(), "env-provider-key");
}

#[test]
fn oauth_credentials_path_is_a_sibling_only_for_chatgpt() {
    let dir = TempDir::new("oauth-path");
    let path = dir.path().join("readyourvid.toml");
    let expected = oauth_credentials_path_for(&path);
    assert_eq!(
        expected,
        PathBuf::from(format!("{}.auth.json", path.display()))
    );
    assert!(
        expected
            .to_string_lossy()
            .ends_with("readyourvid.toml.auth.json")
    );

    for provider in LlmProvider::ALL {
        write_file(
            &path,
            &format!(
                "provider = \"{}\"\nbase_url = \"https://endpoint.example\"\n\
                 model = \"m\"\napi_key = \"k\"\n",
                provider.as_str()
            ),
        );
        let config = load_from(&path, no_environment).expect("config loads");
        let models = load_models_from(&path, no_environment).expect("models config loads");
        let expected_path = (provider == LlmProvider::ChatGpt).then(|| expected.clone());
        assert_eq!(
            config.oauth_credentials_path,
            expected_path,
            "config provider {}",
            provider.as_str()
        );
        assert_eq!(
            models.oauth_credentials_path,
            expected_path,
            "models provider {}",
            provider.as_str()
        );
        assert_eq!(
            provider.uses_oauth_credentials(),
            provider == LlmProvider::ChatGpt
        );
    }
}

#[test]
fn models_config_does_not_require_an_api_key_or_default_model() {
    let dir = TempDir::new("models-config");
    let path = dir.path().join("readyourvid.toml");
    write_file(&path, "provider = \"gemini\"\n");

    let models = load_models_from(&path, no_environment).expect("models config loads");

    assert_eq!(models.provider, LlmProvider::Gemini);
    assert_eq!(models.base_url, GEMINI_URL);
    assert_eq!(models.model, None);
    assert_eq!(models.oauth_credentials_path, None);

    write_file(&path, "provider = \"chatgpt\"\n");
    let chatgpt = load_models_from(&path, no_environment).expect("chatgpt models config loads");
    assert_eq!(chatgpt.provider, LlmProvider::ChatGpt);
    assert_eq!(chatgpt.base_url, CHATGPT_URL);
    assert_eq!(chatgpt.model, None);
    assert_eq!(chatgpt.oauth_credentials_path, Some(expected_path(&path)));
}

fn expected_path(path: &std::path::Path) -> PathBuf {
    PathBuf::from(format!("{}.auth.json", path.display()))
}

#[test]
fn models_config_reads_an_optional_api_key_from_file_or_environment() {
    let dir = TempDir::new("models-api-key");
    let path = dir.path().join("readyourvid.toml");
    write_file(
        &path,
        "provider = \"openai_compatible\"\nbase_url = \"https://endpoint.example\"\n",
    );
    let absent = load_models_from(&path, no_environment).expect("models config without key");
    assert_eq!(
        absent.api_key, None,
        "models config must not require an api_key"
    );

    write_file(
        &path,
        "provider = \"openai_compatible\"\nbase_url = \"https://endpoint.example\"\n\
         model = \"configured\"\napi_key = \"file-models-secret\"\n",
    );
    let from_file = load_models_from(&path, no_environment).expect("models config with file key");
    assert_eq!(from_file.model.as_deref(), Some("configured"));
    assert_eq!(
        from_file.api_key.as_ref().map(|key| key.expose_secret()),
        Some("file-models-secret")
    );
    let debug = format!("{from_file:?}");
    assert!(!debug.contains("file-models-secret"), "{debug}");
    assert!(debug.contains("ApiKey(<redacted>)"), "{debug}");

    let from_env = load_models_from(&path, |name| {
        (name == ENV_API_KEY).then(|| "env-models-secret".to_owned())
    })
    .expect("env key overrides the file for models");
    assert_eq!(
        from_env.api_key.as_ref().map(|key| key.expose_secret()),
        Some("env-models-secret")
    );

    let blank_env_falls_back = load_models_from(&path, |name| {
        (name == ENV_API_KEY).then(|| "   ".to_owned())
    })
    .expect("blank env key is ignored");
    assert_eq!(
        blank_env_falls_back
            .api_key
            .as_ref()
            .map(|key| key.expose_secret()),
        Some("file-models-secret")
    );

    write_file(&path, "provider = \"chatgpt\"\nmodel = \"m\"\n");
    let chatgpt = load_models_from(&path, no_environment).expect("chatgpt models config");
    assert_eq!(chatgpt.api_key, None);
}

#[test]
fn resolve_oauth_config_path_keeps_an_explicit_path_even_when_missing() {
    let dir = TempDir::new("oauth-config-path");
    let explicit = dir.path().join("nested").join("missing.toml");
    assert_eq!(
        resolve_oauth_config_path(Some(&explicit)),
        Some(explicit),
        "an explicit path is returned unchanged so OAuth can create it"
    );
}

#[test]
fn chatgpt_drops_reasoning_effort_while_other_providers_normalise_it() {
    let chatgpt = load_without_environment(
        "provider = \"chatgpt\"\nmodel = \"m\"\nreasoning_effort = \"HIGH\"\n",
    )
    .expect("chatgpt config loads");
    assert_eq!(chatgpt.llm.reasoning_effort, None);

    let generic = load_without_environment(
        "provider = \"openai_compatible\"\nbase_url = \"https://endpoint.example\"\n\
         model = \"m\"\napi_key = \"k\"\nreasoning_effort = \" HIGH \"\n",
    )
    .expect("generic config loads");
    assert_eq!(generic.llm.reasoning_effort.as_deref(), Some("high"));
}

#[test]
fn write_provider_config_creates_a_new_file_with_android_defaults() {
    let dir = TempDir::new("write-provider-new");
    let path = dir.path().join("readyourvid.toml");

    write_provider_config(
        &path,
        LlmProvider::OpenRouter,
        "https://openrouter.ai/api/v1/",
        "openrouter/auto",
        Some("or-write-secret"),
    )
    .expect("write provider config");

    let raw = fs::read_to_string(&path).expect("read written config");
    let value: toml::Value = toml::from_str(&raw).expect("written config is valid TOML");
    assert_eq!(value["provider"].as_str(), Some("openrouter"));
    assert_eq!(value["base_url"].as_str(), Some(OPENROUTER_URL));
    assert_eq!(value["model"].as_str(), Some("openrouter/auto"));
    assert_eq!(value["api_key"].as_str(), Some("or-write-secret"));
    assert_eq!(value["timeout_seconds"].as_integer(), Some(180));
    assert_eq!(value["context_budget_tokens"].as_integer(), Some(200_000));
    assert_eq!(value["section_concurrency"].as_integer(), Some(4));

    let config = load_from(&path, no_environment).expect("written config loads");
    assert_eq!(config.provider, LlmProvider::OpenRouter);
    assert_eq!(config.request_timeout.as_secs(), 180);
    assert_eq!(config.context_budget_tokens, 200_000);
    assert_eq!(config.section_concurrency, 4);

    let entries: Vec<String> = fs::read_dir(dir.path())
        .expect("read temp dir")
        .map(|entry| {
            entry
                .expect("dir entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(
        entries,
        vec!["readyourvid.toml".to_owned()],
        "no temp file left behind"
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&path)
            .expect("config metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "new provider config must be owner-only");
    }
}

#[test]
fn write_provider_config_gives_an_empty_existing_file_the_android_defaults() {
    let dir = TempDir::new("write-provider-empty");
    let path = dir.path().join("readyourvid.toml");
    write_file(&path, "");

    write_provider_config(
        &path,
        LlmProvider::Gemini,
        GEMINI_URL,
        "gemini-test",
        Some("gem-key"),
    )
    .expect("write provider config over empty file");

    let value: toml::Value =
        toml::from_str(&fs::read_to_string(&path).expect("read config")).expect("valid TOML");
    assert_eq!(value["timeout_seconds"].as_integer(), Some(180));
    assert_eq!(value["context_budget_tokens"].as_integer(), Some(200_000));
    assert_eq!(value["section_concurrency"].as_integer(), Some(4));
}

#[test]
fn write_provider_config_preserves_existing_tuning_fields() {
    let dir = TempDir::new("write-provider-preserve");
    let path = dir.path().join("readyourvid.toml");
    write_file(
        &path,
        "provider = \"openai_compatible\"\n\
         base_url = \"https://old.example\"\n\
         model = \"old-model\"\n\
         api_key = \"old-secret\"\n\
         timeout_seconds = 45\n\
         context_budget_tokens = 5000\n\
         section_concurrency = 2\n\
         propose_structure = \"always\"\n\
         reasoning_effort = \"high\"\n",
    );

    write_provider_config(
        &path,
        LlmProvider::Anthropic,
        "https://api.anthropic.com/",
        "claude-test",
        Some("new-key"),
    )
    .expect("write provider config");

    let raw = fs::read_to_string(&path).expect("read written config");
    let value: toml::Value = toml::from_str(&raw).expect("valid TOML");
    assert_eq!(value["provider"].as_str(), Some("anthropic"));
    assert_eq!(value["base_url"].as_str(), Some(ANTHROPIC_URL));
    assert_eq!(value["model"].as_str(), Some("claude-test"));
    assert_eq!(value["api_key"].as_str(), Some("new-key"));
    assert_eq!(value["timeout_seconds"].as_integer(), Some(45));
    assert_eq!(value["context_budget_tokens"].as_integer(), Some(5_000));
    assert_eq!(value["section_concurrency"].as_integer(), Some(2));
    assert_eq!(value["propose_structure"].as_str(), Some("always"));
    assert_eq!(value["reasoning_effort"].as_str(), Some("high"));

    let config = load_from(&path, no_environment).expect("written config loads");
    assert_eq!(config.request_timeout.as_secs(), 45);
    assert_eq!(config.context_budget_tokens, 5_000);
    assert_eq!(config.section_concurrency, 2);
    assert_eq!(
        config.propose_structure,
        readyourvid::config::ProposeStructure::Always
    );
    let entries: Vec<String> = fs::read_dir(dir.path())
        .expect("read temp dir")
        .map(|entry| {
            entry
                .expect("dir entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(
        entries,
        vec!["readyourvid.toml".to_owned()],
        "atomic overwrite must leave no temp file behind"
    );
}

#[cfg(unix)]
#[test]
fn write_provider_config_tightens_existing_permissive_permissions() {
    use std::os::unix::fs::PermissionsExt;

    let dir = TempDir::new("write-provider-tighten");
    let path = dir.path().join("readyourvid.toml");
    write_file(
        &path,
        "provider = \"openai_compatible\"\n\
         base_url = \"https://old.example\"\n\
         model = \"old-model\"\n\
         api_key = \"old-key\"\n",
    );
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("set permissive mode");
    let before = fs::metadata(&path).expect("metadata").permissions().mode() & 0o777;
    assert_eq!(before, 0o644);

    write_provider_config(
        &path,
        LlmProvider::OpenRouter,
        OPENROUTER_URL,
        "openrouter/auto",
        Some("new-key"),
    )
    .expect("write provider config over permissive existing file");

    let mode = fs::metadata(&path)
        .expect("metadata after write")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(
        mode, 0o600,
        "an existing provider config must be tightened to owner-only"
    );
}

#[test]
fn write_provider_config_omits_and_removes_api_key_for_chatgpt() {
    let dir = TempDir::new("write-provider-chatgpt");
    let path = dir.path().join("readyourvid.toml");
    write_file(
        &path,
        "provider = \"openrouter\"\n\
         base_url = \"https://openrouter.ai/api/v1\"\n\
         model = \"old-model\"\n\
         api_key = \"stale-secret-value\"\n\
         timeout_seconds = 30\n",
    );

    write_provider_config(&path, LlmProvider::ChatGpt, CHATGPT_URL, "gpt-test", None)
        .expect("write chatgpt config");

    let raw = fs::read_to_string(&path).expect("read written config");
    assert!(!raw.contains("stale-secret-value"), "{raw}");
    assert!(
        !raw.contains("api_key"),
        "chatgpt config must omit api_key: {raw}"
    );
    let value: toml::Value = toml::from_str(&raw).expect("valid TOML");
    assert!(value.get("api_key").is_none());
    assert_eq!(value["provider"].as_str(), Some("chatgpt"));
    assert_eq!(value["base_url"].as_str(), Some(CHATGPT_URL));
    assert_eq!(value["model"].as_str(), Some("gpt-test"));
    assert_eq!(value["timeout_seconds"].as_integer(), Some(30));

    let config = load_from(&path, no_environment).expect("chatgpt config loads without key");
    assert_eq!(config.provider, LlmProvider::ChatGpt);
    assert_eq!(config.llm.api_key.expose_secret(), "");
    assert_eq!(config.oauth_credentials_path, Some(expected_path(&path)));

    write_provider_config(
        &path,
        LlmProvider::ChatGpt,
        CHATGPT_URL,
        "gpt-test",
        Some("   "),
    )
    .expect("blank key is omitted");
    let again = fs::read_to_string(&path).expect("read config");
    assert!(!again.contains("api_key"), "{again}");

    let fresh_dir = TempDir::new("write-provider-chatgpt-new");
    let fresh_path = fresh_dir.path().join("readyourvid.toml");
    write_provider_config(&fresh_path, LlmProvider::ChatGpt, CHATGPT_URL, "", None)
        .expect("new chatgpt config writes");
    let fresh: toml::Value =
        toml::from_str(&fs::read_to_string(&fresh_path).expect("read config")).expect("valid TOML");
    assert_eq!(fresh["timeout_seconds"].as_integer(), Some(180));
    assert_eq!(fresh["context_budget_tokens"].as_integer(), Some(200_000));
    assert_eq!(fresh["section_concurrency"].as_integer(), Some(4));
    assert!(fresh.get("api_key").is_none());
}

#[test]
fn write_provider_config_errors_never_include_the_api_key() {
    let secret = "sk-write-error-secret-1234";
    let dir = TempDir::new("write-provider-error");
    let path = dir.path().join("readyourvid.toml");

    let error = write_provider_config(
        &path,
        LlmProvider::OpenRouter,
        "not-a-url",
        "model",
        Some(secret),
    )
    .expect_err("invalid base URL must fail");
    assert!(matches!(error, Error::InvalidBaseUrl), "got: {error}");
    let display = error.to_string();
    let debug = format!("{error:?}");
    assert!(!display.contains(secret), "{display}");
    assert!(!debug.contains(secret), "{debug}");
    assert!(!path.exists(), "invalid config must not be created");

    let blocker = dir.path().join("blocker");
    write_file(&blocker, "not a directory");
    let unwritable_target = blocker.join("readyourvid.toml");
    let failure = write_provider_config(
        &unwritable_target,
        LlmProvider::OpenRouter,
        OPENROUTER_URL,
        "model",
        Some(secret),
    )
    .expect_err("a path under a file cannot be written");
    let failure_display = failure.to_string();
    let failure_debug = format!("{failure:?}");
    assert!(!failure_display.contains(secret), "{failure_display}");
    assert!(!failure_debug.contains(secret), "{failure_debug}");
}

#[test]
fn base_url_environment_override_and_trailing_slash_trimming_still_work() {
    let dir = TempDir::new("provider-base-url");
    let path = dir.path().join("config.toml");
    write_file(
        &path,
        "provider = \"gemini\"\nbase_url = \"https://file.example/\"\n\
         model = \"m\"\napi_key = \"k\"\n",
    );

    let config = load_from(&path, |name| {
        (name == ENV_BASE_URL).then(|| "https://env.example/v1beta/".to_owned())
    })
    .expect("env base_url override loads");
    assert_eq!(config.llm.base_url, "https://env.example/v1beta");

    let config = load_from(&path, |name| {
        (name == ENV_MODEL).then(|| "env-model".to_owned())
    })
    .expect("file base_url trims trailing slash");
    assert_eq!(config.llm.base_url, "https://file.example");
    assert_eq!(config.llm.model, "env-model");
}
