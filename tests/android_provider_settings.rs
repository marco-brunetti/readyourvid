//! Static contract tests for the Android provider Settings and OAuth launch stream.
//!
//! There is no Android device or Gradle runner in this suite, so these tests read the checked-in
//! Kotlin, layout, and string resources directly and pin the contract with the Rust provider layer.

use readyourvid::config::LlmProvider;

const READYOURVID_CONFIG: &str =
    include_str!("../android/app/src/main/java/com/readyourvid/app/ReadYourVidConfig.kt");
const SETTINGS_ACTIVITY: &str =
    include_str!("../android/app/src/main/java/com/readyourvid/app/SettingsActivity.kt");
const MAIN_ACTIVITY: &str =
    include_str!("../android/app/src/main/java/com/readyourvid/app/MainActivity.kt");
const ACTIVITY_SETTINGS: &str =
    include_str!("../android/app/src/main/res/layout/activity_settings.xml");
const STRINGS: &str = include_str!("../android/app/src/main/res/values/strings.xml");

fn tag_for_id<'a>(xml: &'a str, id: &str, source: &str) -> &'a str {
    let needle = format!("android:id=\"@+id/{id}\"");
    let position = xml
        .find(&needle)
        .unwrap_or_else(|| panic!("{source} is missing view id `{id}`"));
    let start = xml[..position]
        .rfind('<')
        .unwrap_or_else(|| panic!("{source}: id `{id}` must sit inside a tag"));
    let end = xml[position..]
        .find('>')
        .map(|offset| position + offset + 1)
        .unwrap_or_else(|| panic!("{source}: tag for id `{id}` must close"));
    let tag = &xml[start..end];
    assert_eq!(
        xml.matches(&needle).count(),
        1,
        "{source} must declare exactly one view with id `{id}`"
    );
    tag
}

fn braced_block<'a>(text: &'a str, marker: &str, label: &str) -> &'a str {
    let start = text
        .find(marker)
        .unwrap_or_else(|| panic!("{label}: missing `{marker}`"));
    let open = text[start..]
        .find('{')
        .map(|offset| start + offset)
        .unwrap_or_else(|| panic!("{label}: `{marker}` has no opening brace"));
    let mut depth = 0usize;
    for (offset, ch) in text[open..].char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return &text[start..open + offset + 1];
                }
            }
            _ => {}
        }
    }
    panic!("{label}: `{marker}` has no closing brace");
}

fn assert_contains_all(text: &str, needles: &[&str], label: &str) {
    for needle in needles {
        assert!(
            text.contains(needle),
            "{label} is missing `{needle}`:\n{text}"
        );
    }
}

#[test]
fn readyourvid_config_defines_rust_providers_presets_and_auth_file_contract() {
    let providers = [
        ("PROVIDER_CHATGPT", "chatgpt", LlmProvider::ChatGpt),
        ("PROVIDER_OPENROUTER", "openrouter", LlmProvider::OpenRouter),
        ("PROVIDER_OPENCODE", "opencode", LlmProvider::OpenCode),
        ("PROVIDER_ANTHROPIC", "anthropic", LlmProvider::Anthropic),
        ("PROVIDER_GEMINI", "gemini", LlmProvider::Gemini),
        (
            "PROVIDER_OPENAI_COMPATIBLE",
            "openai_compatible",
            LlmProvider::OpenAiCompatible,
        ),
    ];
    for (constant, value, provider) in providers {
        assert_eq!(provider.as_str(), value);
        assert_eq!(LlmProvider::from_str(value), Some(provider));
        let declaration = format!("const val {constant} = \"{value}\"");
        assert!(
            READYOURVID_CONFIG.contains(&declaration),
            "ReadYourVidConfig.kt must define `{declaration}`:\n{READYOURVID_CONFIG}"
        );
    }

    let providers_start = READYOURVID_CONFIG
        .find("val PROVIDERS: List<String> = listOf(")
        .expect("PROVIDERS list");
    let providers_end = READYOURVID_CONFIG[providers_start..]
        .find(')')
        .map(|offset| providers_start + offset + 1)
        .expect("PROVIDERS list closes");
    let providers_block = &READYOURVID_CONFIG[providers_start..providers_end];
    for (constant, _, _) in providers {
        assert!(
            providers_block.contains(constant),
            "PROVIDERS must include {constant}:\n{providers_block}"
        );
    }

    for (constant, provider) in [
        ("CHATGPT_BASE_URL", LlmProvider::ChatGpt),
        ("OPENROUTER_BASE_URL", LlmProvider::OpenRouter),
        ("OPENCODE_BASE_URL", LlmProvider::OpenCode),
        ("ANTHROPIC_BASE_URL", LlmProvider::Anthropic),
        ("GEMINI_BASE_URL", LlmProvider::Gemini),
    ] {
        let url = provider
            .default_base_url()
            .expect("Rust provider preset base URL");
        let declaration = format!("const val {constant} = \"{url}\"");
        assert!(
            READYOURVID_CONFIG.contains(&declaration),
            "Android base URL must match Rust preset: `{declaration}`"
        );
    }
    assert!(
        READYOURVID_CONFIG
            .contains("const val OPENAI_COMPATIBLE_BASE_URL = \"https://api.openai.com/v1\"")
    );
    for (constant, model) in [
        ("OPENROUTER_DEFAULT_MODEL", "openrouter/auto"),
        ("OPENCODE_DEFAULT_MODEL", "deepseek-v4.1-flash"),
        ("ANTHROPIC_DEFAULT_MODEL", "claude-sonnet-5-6"),
        ("GEMINI_DEFAULT_MODEL", "gemini-3.8-flash"),
    ] {
        let declaration = format!("const val {constant} = \"{model}\"");
        assert!(
            READYOURVID_CONFIG.contains(&declaration),
            "missing preset model `{declaration}`"
        );
    }
    assert!(
        !READYOURVID_CONFIG.contains("OPENAI_COMPATIBLE_MODEL_EXAMPLE"),
        "the removed model example constant must not return:\n{READYOURVID_CONFIG}"
    );

    assert_contains_all(
        READYOURVID_CONFIG,
        &[
            "fun authFile(context: Context): File = File(configFile(context).absolutePath + \".auth.json\")",
            ".auth.json",
            "fun normalizeProvider(value: String?): String",
            "return if (trimmed in PROVIDERS) trimmed else PROVIDER_OPENAI_COMPATIBLE",
            "fun isOAuthProvider(provider: String): Boolean",
            "fun presetBaseUrl(provider: String): String",
            "fun presetModel(provider: String): String",
            "append(\"provider = \").append(tomlString(settings.provider.trim())).append('\\n')",
        ],
        "ReadYourVidConfig.kt",
    );
    assert_contains_all(
        READYOURVID_CONFIG,
        &[
            "import org.json.JSONException",
            "import org.json.JSONObject",
            "private const val CHATGPT_PLAN_SCOPE = \"chatgpt.tokens.use.direct\"",
        ],
        "ReadYourVidConfig auth JSON imports and scope",
    );
    for removed in [
        "isPresetBaseUrl",
        "isPresetModel",
        "applyPresetForProvider",
        "CLIENT",
    ] {
        assert!(
            !READYOURVID_CONFIG.contains(removed),
            "ReadYourVidConfig must not keep removed helper or constant `{removed}`:\n{READYOURVID_CONFIG}"
        );
    }
    for forbidden in ["Log.", "println(", "printStackTrace", "System.out"] {
        assert!(
            !READYOURVID_CONFIG.contains(forbidden),
            "ReadYourVidConfig must not log credentials (`{forbidden}`):\n{READYOURVID_CONFIG}"
        );
    }

    let usable_credentials = braced_block(
        READYOURVID_CONFIG,
        "fun hasUsableChatGptCredentials(context: Context): Boolean",
        "hasUsableChatGptCredentials",
    );
    assert_contains_all(
        usable_credentials,
        &[
            "val file = authFile(context)",
            "if (!file.isFile)",
            "return false",
            "val json = try",
            "JSONObject(file.readText(Charsets.UTF_8))",
            "catch (error: IOException)",
            "catch (error: JSONException)",
            "!isNonBlankJsonString(json, \"client_id\")",
            "!isNonBlankJsonString(json, \"ext_agent_host_id\")",
            "!isNonBlankJsonString(json, \"access_token\")",
            "!isNonBlankJsonString(json, \"refresh_token\")",
            "val scopes = json.optJSONArray(\"scopes\") ?: return false",
            "for (index in 0 until scopes.length())",
            "if (scopes.opt(index) == CHATGPT_PLAN_SCOPE)",
            "return true",
            "return false",
        ],
        "hasUsableChatGptCredentials",
    );
    let missing_check = usable_credentials
        .find("if (!file.isFile)")
        .expect("missing auth file check");
    let parse_json = usable_credentials
        .find("val json = try")
        .expect("auth JSON parse");
    let io_catch = usable_credentials
        .find("catch (error: IOException)")
        .expect("IOException catch");
    let json_catch = usable_credentials
        .find("catch (error: JSONException)")
        .expect("JSONException catch");
    let io_return = usable_credentials[io_catch..]
        .find("return false")
        .map(|offset| io_catch + offset)
        .expect("IOException catch returns false");
    let json_return = usable_credentials[json_catch..]
        .find("return false")
        .map(|offset| json_catch + offset)
        .expect("JSONException catch returns false");
    assert!(
        missing_check < parse_json
            && parse_json < io_catch
            && io_catch < io_return
            && io_return < json_catch
            && json_catch < json_return,
        "missing and corrupt auth JSON must fail false before reading token fields:\n{usable_credentials}"
    );
    let required_fields = usable_credentials
        .find("!isNonBlankJsonString(json, \"client_id\")")
        .expect("client_id check");
    let scopes_check = usable_credentials
        .find("val scopes = json.optJSONArray(\"scopes\") ?: return false")
        .expect("scopes check");
    let scope_loop = usable_credentials
        .find("for (index in 0 until scopes.length())")
        .expect("scope loop");
    let scope_match = usable_credentials
        .find("if (scopes.opt(index) == CHATGPT_PLAN_SCOPE)")
        .expect("plan scope match");
    let success = usable_credentials
        .find("return true")
        .expect("usable token success");
    let final_false = usable_credentials
        .rfind("return false")
        .expect("unusable fallback");
    assert!(
        required_fields < scopes_check
            && scopes_check < scope_loop
            && scope_loop < scope_match
            && scope_match < success
            && success < final_false,
        "partial records and records without the plan scope must return false:\n{usable_credentials}"
    );
    for field in [
        "client_id",
        "ext_agent_host_id",
        "access_token",
        "refresh_token",
    ] {
        assert!(
            usable_credentials[..scopes_check].contains(&format!("\"{field}\"")),
            "missing required non-blank auth field `{field}`:\n{usable_credentials}"
        );
    }
    let non_blank = braced_block(
        READYOURVID_CONFIG,
        "private fun isNonBlankJsonString(json: JSONObject, key: String): Boolean",
        "isNonBlankJsonString",
    );
    assert_contains_all(
        non_blank,
        &[
            "val value = json.opt(key)",
            "return value is String && value.isNotBlank()",
        ],
        "isNonBlankJsonString",
    );

    let fresh = braced_block(READYOURVID_CONFIG, "fun freshSettings()", "freshSettings");
    assert_contains_all(
        fresh,
        &[
            "provider = PROVIDER_CHATGPT",
            "baseUrl = CHATGPT_BASE_URL",
            "apiKey = \"\"",
            "model = \"\"",
        ],
        "ReadYourVidConfig.freshSettings",
    );

    let read = braced_block(READYOURVID_CONFIG, "fun read(context: Context)", "read");
    assert_contains_all(
        read,
        &[
            "normalizeProvider(parseField(content, \"provider\"))",
            "presetBaseUrl(provider)",
            "presetModel(provider)",
            "parseField(content, \"api_key\") ?: \"\"",
        ],
        "ReadYourVidConfig.read",
    );

    let preset_base = braced_block(
        READYOURVID_CONFIG,
        "fun presetBaseUrl(provider: String)",
        "presetBaseUrl",
    );
    for constant in [
        "PROVIDER_CHATGPT",
        "PROVIDER_OPENROUTER",
        "PROVIDER_OPENCODE",
        "PROVIDER_ANTHROPIC",
        "PROVIDER_GEMINI",
    ] {
        assert!(
            preset_base.contains(constant),
            "presetBaseUrl must map {constant}:\n{preset_base}"
        );
    }
    let preset_model = braced_block(
        READYOURVID_CONFIG,
        "fun presetModel(provider: String)",
        "presetModel",
    );
    for constant in [
        "PROVIDER_OPENROUTER",
        "PROVIDER_OPENCODE",
        "PROVIDER_ANTHROPIC",
        "PROVIDER_GEMINI",
    ] {
        assert!(
            preset_model.contains(constant),
            "presetModel must map {constant}:\n{preset_model}"
        );
    }
    assert!(
        preset_model.contains("else -> \"\""),
        "presetModel must leave ChatGPT and OpenAI-compatible models blank:\n{preset_model}"
    );
    assert!(
        !preset_model.contains("PROVIDER_CHATGPT")
            && !preset_model.contains("PROVIDER_OPENAI_COMPATIBLE"),
        "ChatGPT and OpenAI-compatible must use the blank preset model:\n{preset_model}"
    );
    let is_oauth = braced_block(
        READYOURVID_CONFIG,
        "fun isOAuthProvider(provider: String)",
        "isOAuthProvider",
    );
    assert_contains_all(
        is_oauth,
        &["PROVIDER_CHATGPT", "PROVIDER_OPENROUTER"],
        "isOAuthProvider",
    );
    assert!(
        READYOURVID_CONFIG
            .contains("provider == PROVIDER_CHATGPT || provider == PROVIDER_OPENROUTER"),
        "isOAuthProvider must accept exactly ChatGPT and OpenRouter"
    );
}

#[test]
fn settings_layout_and_strings_expose_provider_oauth_controls_with_tokens_only() {
    for id in [
        "providerLabel",
        "providerSpinner",
        "oauthButton",
        "oauthStatus",
        "baseUrlLabel",
        "baseUrlInput",
        "apiKeyLabel",
        "apiKeyInput",
        "modelLabel",
        "modelInput",
        "settingsError",
        "settingsBackButton",
        "saveButton",
        "cancelButton",
    ] {
        tag_for_id(ACTIVITY_SETTINGS, id, "activity_settings.xml");
    }

    let provider_label = tag_for_id(ACTIVITY_SETTINGS, "providerLabel", "activity_settings.xml");
    assert_contains_all(
        provider_label,
        &[
            "android:text=\"@string/settings_provider_label\"",
            "android:fontFamily=\"sans-serif-medium\"",
            "android:textColor=\"@color/readyourvid_text_secondary\"",
            "android:textSize=\"12sp\"",
        ],
        "providerLabel",
    );

    let spinner = tag_for_id(
        ACTIVITY_SETTINGS,
        "providerSpinner",
        "activity_settings.xml",
    );
    assert!(spinner.starts_with("<Spinner"), "{spinner}");
    assert_contains_all(
        spinner,
        &[
            "android:spinnerMode=\"dropdown\"",
            "android:layout_height=\"40dp\"",
            "android:backgroundTint=\"@color/readyourvid_text_secondary\"",
            "android:popupBackground=\"@color/readyourvid_surface\"",
        ],
        "providerSpinner",
    );

    let oauth_button = tag_for_id(ACTIVITY_SETTINGS, "oauthButton", "activity_settings.xml");
    assert_contains_all(
        oauth_button,
        &[
            "android:background=\"@drawable/bg_pill_filled\"",
            "android:backgroundTint=\"@null\"",
            "android:text=\"@string/settings_oauth_chatgpt\"",
            "android:textAllCaps=\"false\"",
            "android:textColor=\"@color/readyourvid_text_inverse\"",
            "android:visibility=\"gone\"",
        ],
        "oauthButton",
    );

    let oauth_status = tag_for_id(ACTIVITY_SETTINGS, "oauthStatus", "activity_settings.xml");
    assert_contains_all(
        oauth_status,
        &[
            "android:accessibilityLiveRegion=\"polite\"",
            "android:textColor=\"@color/readyourvid_text_secondary\"",
            "android:textSize=\"14sp\"",
            "android:visibility=\"gone\"",
        ],
        "oauthStatus",
    );

    for id in ["baseUrlLabel", "apiKeyLabel", "modelLabel"] {
        let label = tag_for_id(ACTIVITY_SETTINGS, id, "activity_settings.xml");
        assert_contains_all(
            label,
            &[
                "android:fontFamily=\"sans-serif-medium\"",
                "android:textColor=\"@color/readyourvid_text_secondary\"",
                "android:textSize=\"12sp\"",
            ],
            id,
        );
    }
    for id in ["baseUrlInput", "apiKeyInput", "modelInput"] {
        let input = tag_for_id(ACTIVITY_SETTINGS, id, "activity_settings.xml");
        assert_contains_all(
            input,
            &[
                "android:background=\"@drawable/bg_input\"",
                "android:backgroundTint=\"@null\"",
                "android:layout_height=\"40dp\"",
                "android:singleLine=\"true\"",
                "android:textColor=\"@color/readyourvid_text_primary\"",
                "android:textColorHint=\"@color/readyourvid_text_secondary\"",
            ],
            id,
        );
    }
    assert!(
        !ACTIVITY_SETTINGS.contains('#'),
        "activity_settings.xml must use @color tokens, not raw hex colors:\n{ACTIVITY_SETTINGS}"
    );
    for forbidden in [
        "#FFF5B942",
        "#FF121212",
        "#FFE0E0E0",
        "#FFB0B0B0",
        "#FFFF6B6B",
    ] {
        assert!(
            !ACTIVITY_SETTINGS.contains(forbidden),
            "old palette color `{forbidden}` survived in activity_settings.xml"
        );
    }

    for (name, text) in [
        (
            "status_setup_needed",
            "Choose an AI provider in Settings to start.",
        ),
        ("settings_provider_label", "Provider"),
        ("settings_provider_chatgpt", "ChatGPT"),
        ("settings_provider_openrouter", "OpenRouter"),
        ("settings_provider_opencode", "OpenCode"),
        ("settings_provider_anthropic", "Anthropic"),
        ("settings_provider_gemini", "Google Gemini"),
        ("settings_provider_openai_compatible", "OpenAI-compatible"),
        ("settings_oauth_chatgpt", "Continue with ChatGPT"),
        ("settings_oauth_openrouter", "Connect OpenRouter"),
        (
            "settings_oauth_pending",
            "Finish signing in in your browser, then return to Read Your Vid.",
        ),
        ("settings_oauth_connected_chatgpt", "Connected to ChatGPT."),
        (
            "settings_oauth_connected_openrouter",
            "Connected to OpenRouter.",
        ),
        ("settings_base_url_label", "Base URL"),
        ("settings_api_key_label", "API key"),
        ("settings_api_key_hint_openrouter", "OpenRouter API key"),
        ("settings_api_key_hint_opencode", "OpenCode API key"),
        ("settings_api_key_hint_anthropic", "Anthropic API key"),
        ("settings_api_key_hint_gemini", "Gemini API key"),
        ("settings_model_label", "Model"),
        (
            "settings_model_hint_chatgpt",
            "Model (from ChatGPT sign-in)",
        ),
        ("settings_model_hint_openai_compatible", "gpt-6.2-sol"),
        (
            "settings_hint",
            "The transcript is sent to the selected AI provider. Credentials are stored only on this device.",
        ),
        ("settings_error_base_url", "Enter a base URL."),
        (
            "settings_error_base_url_scheme",
            "Base URL must start with http:// or https://.",
        ),
        (
            "settings_error_base_url_https",
            "Remote endpoints must use https://. Plain http:// is allowed only for loopback addresses.",
        ),
        ("settings_error_api_key", "Enter an API key."),
        ("settings_error_model", "Enter a model id."),
        (
            "settings_error_chatgpt_first",
            "Continue with ChatGPT first.",
        ),
    ] {
        let expected = format!("<string name=\"{name}\">{text}</string>");
        assert!(
            STRINGS.contains(&expected),
            "strings.xml is missing `{expected}`:\n{STRINGS}"
        );
    }
    assert!(
        !STRINGS.contains("settings_oauth_incomplete"),
        "the deleted settings_oauth_incomplete string must stay removed:\n{STRINGS}"
    );
    for forbidden in [
        "sk-",
        "Bearer ",
        "access_token",
        "refresh_token",
        "eyJ",
        "<script",
        "javascript:",
    ] {
        assert!(
            !STRINGS.contains(forbidden),
            "strings.xml must not contain credential or markup material `{forbidden}`"
        );
    }
}

#[test]
fn settings_activity_wires_oauth_validation_and_server_lifecycle() {
    assert_contains_all(
        SETTINGS_ACTIVITY,
        &[
            "OAUTH_CHATGPT_PATH = \"/oauth/chatgpt/start\"",
            "OAUTH_OPENROUTER_PATH = \"/oauth/openrouter/start\"",
            "Intent.ACTION_VIEW",
            "Uri.parse(url)",
            "catch (error: ActivityNotFoundException)",
            "ServerManager.start(applicationContext)",
            "runOnUiThread",
            "awaitingOAuth",
            "oauthProvider",
            "startedServerForOAuth",
            "private fun stopServerIfStartedForOAuth()",
            "ServerManager.stop()",
            "http://127.0.0.1:$port$path",
        ],
        "SettingsActivity.kt",
    );
    for id in [
        "providerSpinner",
        "baseUrlLabel",
        "baseUrlInput",
        "apiKeyLabel",
        "apiKeyInput",
        "modelLabel",
        "modelInput",
        "oauthButton",
        "oauthStatus",
        "settingsError",
    ] {
        let needle = format!("R.id.{id}");
        assert!(
            SETTINGS_ACTIVITY.contains(&needle),
            "SettingsActivity.kt must bind `{needle}`:\n{SETTINGS_ACTIVITY}"
        );
    }
    for resource in [
        "settings_provider_chatgpt",
        "settings_provider_openrouter",
        "settings_provider_opencode",
        "settings_provider_anthropic",
        "settings_provider_gemini",
        "settings_provider_openai_compatible",
        "settings_oauth_chatgpt",
        "settings_oauth_openrouter",
        "settings_api_key_hint_openrouter",
        "settings_api_key_hint_opencode",
        "settings_api_key_hint_anthropic",
        "settings_api_key_hint_gemini",
        "settings_model_hint_chatgpt",
        "settings_model_hint_openai_compatible",
    ] {
        assert!(
            SETTINGS_ACTIVITY.contains(resource),
            "SettingsActivity.kt must reference `{resource}`"
        );
    }

    let browser = braced_block(
        SETTINGS_ACTIVITY,
        "private fun openOAuthBrowser(provider: String, port: Int): Boolean",
        "openOAuthBrowser",
    );
    assert_contains_all(
        browser,
        &[
            "val url = \"http://127.0.0.1:$port$path\"",
            "startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(url)))",
            "awaitingOAuth = true",
            "oauthProvider = provider",
            "settings_oauth_pending",
            "catch (error: ActivityNotFoundException)",
            "awaitingOAuth = false",
            "oauthProvider = null",
            "showError(getString(R.string.error_no_browser))",
        ],
        "openOAuthBrowser",
    );
    assert!(
        browser.contains("OAUTH_CHATGPT_PATH") && browser.contains("OAUTH_OPENROUTER_PATH"),
        "openOAuthBrowser must select both OAuth routes:\n{browser}"
    );

    let begin = braced_block(
        SETTINGS_ACTIVITY,
        "private fun beginOAuth(provider: String)",
        "beginOAuth",
    );
    assert_contains_all(
        begin,
        &[
            "if (isOAuthLaunching || !ReadYourVidConfig.isOAuthProvider(provider))",
            "val runningPort = ServerManager.port",
            "if (ServerManager.isRunning && runningPort > 0)",
            "finishOAuthLaunch(provider, runningPort)",
            "R.string.status_starting",
            "ServerManager.start(applicationContext)",
            "runOnUiThread",
            "R.string.error_server_start",
            "ServerManager.stop()",
            "startedServerForOAuth = true",
            "finishOAuthLaunch(provider, port)",
        ],
        "beginOAuth",
    );
    let start_call = begin
        .find("ServerManager.start(applicationContext)")
        .unwrap();
    let ui_thread = begin.find("runOnUiThread").unwrap();
    let stop_call = begin.find("ServerManager.stop()").unwrap();
    assert!(
        start_call < ui_thread && ui_thread < stop_call,
        "beginOAuth must start the server and handle callback/stop on the UI thread:\n{begin}"
    );

    let finish_launch = braced_block(
        SETTINGS_ACTIVITY,
        "private fun finishOAuthLaunch(provider: String, port: Int)",
        "finishOAuthLaunch",
    );
    assert_contains_all(
        finish_launch,
        &[
            "val isOpened = openOAuthBrowser(provider, port)",
            "isOAuthLaunching = false",
            "oauthButton.isEnabled = true",
            "if (!isOpened && startedServerForOAuth)",
            "startedServerForOAuth = false",
            "ServerManager.stop()",
        ],
        "finishOAuthLaunch",
    );

    let stop_if_started = braced_block(
        SETTINGS_ACTIVITY,
        "private fun stopServerIfStartedForOAuth()",
        "stopServerIfStartedForOAuth",
    );
    assert_contains_all(
        stop_if_started,
        &[
            "if (!startedServerForOAuth)",
            "startedServerForOAuth = false",
            "ServerManager.stop()",
        ],
        "stopServerIfStartedForOAuth",
    );

    let finish_override = braced_block(SETTINGS_ACTIVITY, "override fun finish()", "finish");
    let stop_pos = finish_override
        .find("stopServerIfStartedForOAuth()")
        .expect("finish must stop the OAuth server");
    let super_pos = finish_override
        .find("super.finish()")
        .expect("finish must call super.finish");
    assert!(stop_pos < super_pos, "{finish_override}");

    let destroy = braced_block(SETTINGS_ACTIVITY, "override fun onDestroy()", "onDestroy");
    assert_contains_all(
        destroy,
        &[
            "if (isFinishing)",
            "stopServerIfStartedForOAuth()",
            "super.onDestroy()",
        ],
        "onDestroy",
    );

    let resume = braced_block(SETTINGS_ACTIVITY, "override fun onResume()", "onResume");
    assert_contains_all(
        resume,
        &[
            "if (!awaitingOAuth)",
            "isOAuthLaunching = false",
            "oauthButton.isEnabled = true",
            "val flowProvider = oauthProvider ?: currentProvider",
            "val refreshed = try",
            "ReadYourVidConfig.read(this)",
            "catch (error: IOException)",
            "showOAuthStatus(getString(R.string.settings_oauth_pending))",
            "showError(getString(R.string.settings_read_failed))",
            "val isConnected = when (flowProvider)",
            "ReadYourVidConfig.PROVIDER_CHATGPT ->",
            "refreshed.provider == ReadYourVidConfig.PROVIDER_CHATGPT",
            "refreshed.model.isNotBlank()",
            "ReadYourVidConfig.hasUsableChatGptCredentials(this)",
            "ReadYourVidConfig.PROVIDER_OPENROUTER ->",
            "refreshed.provider == ReadYourVidConfig.PROVIDER_OPENROUTER",
            "refreshed.apiKey.isNotBlank()",
            "else -> false",
            "if (!isConnected)",
            "awaitingOAuth = false",
            "oauthProvider = null",
            "applySettings(refreshed)",
            "R.string.settings_oauth_connected_chatgpt",
            "R.string.settings_oauth_connected_openrouter",
        ],
        "onResume",
    );
    assert!(
        !resume.contains("settings_oauth_incomplete"),
        "onResume must keep the pending status instead of an immediate incomplete error:\n{resume}"
    );
    assert!(
        !resume.contains("ReadYourVidConfig.authFile"),
        "onResume must validate usable ChatGPT credentials, not only the auth file:\n{resume}"
    );
    let read_try = resume.find("val refreshed = try").unwrap();
    let read_catch = resume.find("catch (error: IOException)").unwrap();
    let pending_status_first = resume.find("settings_oauth_pending").unwrap();
    let read_failed = resume.find("settings_read_failed").unwrap();
    let connected_check = resume
        .find("val isConnected = when (flowProvider)")
        .unwrap();
    let not_connected = resume.find("if (!isConnected)").unwrap();
    let cleared_awaiting = resume.find("awaitingOAuth = false").unwrap();
    let cleared_provider = resume.find("oauthProvider = null").unwrap();
    let apply_refreshed = resume.find("applySettings(refreshed)").unwrap();
    let connected_message = resume.find("settings_oauth_connected_chatgpt").unwrap();
    assert!(
        read_try < read_catch
            && read_catch < pending_status_first
            && pending_status_first < read_failed
            && read_failed < connected_check
            && connected_check < not_connected
            && not_connected < cleared_awaiting
            && cleared_awaiting < cleared_provider
            && cleared_provider < apply_refreshed
            && apply_refreshed < connected_message,
        "onResume must re-check the pending connection before clearing state or showing connected:\n{resume}"
    );
    let read_failure_slice = &resume[read_catch..connected_check];
    assert!(
        read_failure_slice.contains("return")
            && !read_failure_slice.contains("awaitingOAuth = false")
            && !read_failure_slice.contains("oauthProvider = null"),
        "a safe read failure must keep awaitingOAuth and oauthProvider pending:\n{resume}"
    );
    let not_connected_slice = &resume[not_connected..cleared_awaiting];
    assert!(
        not_connected_slice.contains("settings_oauth_pending")
            && not_connected_slice.contains("return"),
        "a not-yet-connected resume must keep pending status and awaitingOAuth:\n{resume}"
    );
    let chatgpt_check = resume
        .find("refreshed.provider == ReadYourVidConfig.PROVIDER_CHATGPT")
        .unwrap();
    let usable_credentials_check = resume
        .find("ReadYourVidConfig.hasUsableChatGptCredentials(this)")
        .unwrap();
    let openrouter_check = resume
        .find("refreshed.provider == ReadYourVidConfig.PROVIDER_OPENROUTER")
        .unwrap();
    let api_key_check = resume.find("refreshed.apiKey.isNotBlank()").unwrap();
    assert!(
        chatgpt_check < usable_credentials_check
            && usable_credentials_check < openrouter_check
            && openrouter_check < api_key_check,
        "onResume must check usable ChatGPT credentials/model and OpenRouter API key:\n{resume}"
    );

    let save = braced_block(SETTINGS_ACTIVITY, "private fun save()", "save");
    assert_contains_all(
        save,
        &[
            "val provider = currentProvider",
            "if (provider == ReadYourVidConfig.PROVIDER_OPENAI_COMPATIBLE)",
            "ReadYourVidConfig.presetBaseUrl(provider)",
            "if (provider == ReadYourVidConfig.PROVIDER_CHATGPT)",
            "apiKey = apiKey",
            "val validationError = validate(provider, baseUrl, apiKey, model)",
            "ReadYourVidConfig.write(",
            "startedServerForOAuth = false",
            "ServerManager.stop()",
            "setResult(RESULT_OK, Intent())",
            "finish()",
        ],
        "save",
    );
    let stop_before_finish = save.find("ServerManager.stop()").unwrap();
    let finish_pos = save.find("finish()").unwrap();
    assert!(
        stop_before_finish < finish_pos,
        "save must stop the OAuth server before closing Settings:\n{save}"
    );

    let validate = braced_block(
        SETTINGS_ACTIVITY,
        "private fun validate(provider: String, baseUrl: String, apiKey: String, model: String): String?",
        "validate",
    );
    assert_contains_all(
        validate,
        &[
            "if (provider == ReadYourVidConfig.PROVIDER_CHATGPT)",
            "model.isEmpty() || !ReadYourVidConfig.hasUsableChatGptCredentials(this)",
            "R.string.settings_error_chatgpt_first",
            "if (provider == ReadYourVidConfig.PROVIDER_OPENAI_COMPATIBLE)",
            "validateCustomEndpoint(baseUrl, apiKey, model)",
            "if (apiKey.isEmpty())",
            "R.string.settings_error_api_key",
            "if (model.isEmpty())",
            "R.string.settings_error_model",
        ],
        "validate",
    );
    assert!(
        !validate.contains("authFile"),
        "ChatGPT validation must use usable credential fields, not auth file existence:\n{validate}"
    );

    let custom = braced_block(
        SETTINGS_ACTIVITY,
        "private fun validateCustomEndpoint(baseUrl: String, apiKey: String, model: String): String?",
        "validateCustomEndpoint",
    );
    assert_contains_all(
        custom,
        &[
            "R.string.settings_error_base_url",
            "scheme != \"http\" && scheme != \"https\"",
            "host.isNullOrEmpty()",
            "R.string.settings_error_base_url_scheme",
            "scheme == \"http\" && !isLoopbackHost(host)",
            "R.string.settings_error_base_url_https",
            "R.string.settings_error_api_key",
            "R.string.settings_error_model",
        ],
        "validateCustomEndpoint",
    );

    let loopback = braced_block(
        SETTINGS_ACTIVITY,
        "private fun isLoopbackHost(host: String?): Boolean",
        "isLoopbackHost",
    );
    for host in ["127.0.0.1", "localhost", "::1", "[::1]"] {
        assert!(
            loopback.contains(&format!("\"{host}\"")),
            "isLoopbackHost must accept {host}:\n{loopback}"
        );
    }

    let provider_ui = braced_block(
        SETTINGS_ACTIVITY,
        "private fun applyProviderUi(provider: String)",
        "applyProviderUi",
    );
    assert_contains_all(
        provider_ui,
        &[
            "val isChatGpt = provider == ReadYourVidConfig.PROVIDER_CHATGPT",
            "val isOpenRouter = provider == ReadYourVidConfig.PROVIDER_OPENROUTER",
            "val isCustom = provider == ReadYourVidConfig.PROVIDER_OPENAI_COMPATIBLE",
            "setFieldVisible(baseUrlLabel, baseUrlInput, isCustom)",
            "setFieldVisible(apiKeyLabel, apiKeyInput, !isChatGpt)",
            "setFieldVisible(modelLabel, modelInput, true)",
            "oauthButton.visibility = if (isOAuth) View.VISIBLE else View.GONE",
            "R.string.settings_oauth_chatgpt",
            "R.string.settings_oauth_openrouter",
            "apiKeyHintRes(provider)",
            "modelHintRes(provider)",
        ],
        "applyProviderUi",
    );

    for forbidden in ["Log.", "printStackTrace", "putExtra", "apiKey.toString()"] {
        assert!(
            !SETTINGS_ACTIVITY.contains(forbidden),
            "SettingsActivity must not log or expose credentials (`{forbidden}`)"
        );
    }
}

#[test]
fn settings_activity_resets_presets_on_provider_switch_and_reapplies_loaded_settings() {
    let spinner = braced_block(
        SETTINGS_ACTIVITY,
        "private fun setupProviderSpinner()",
        "setupProviderSpinner",
    );
    let on_selected = braced_block(
        spinner,
        "override fun onItemSelected(",
        "providerSpinner.onItemSelected",
    );
    assert_contains_all(
        on_selected,
        &[
            "if (isApplyingSettings)",
            "return",
            "val provider = providerAt(position)",
            "if (provider == currentProvider)",
            "currentProvider = provider",
            "apiKeyInput.setText(\"\")",
            "oauthStatus.text = \"\"",
            "oauthStatus.visibility = View.GONE",
            "hideError()",
            "baseUrlInput.setText(ReadYourVidConfig.presetBaseUrl(provider))",
            "modelInput.setText(ReadYourVidConfig.presetModel(provider))",
            "applyProviderUi(provider)",
        ],
        "providerSpinner.onItemSelected",
    );
    let provider_change = on_selected
        .find("currentProvider = provider")
        .expect("user provider change assignment");
    let clear_key = on_selected
        .find("apiKeyInput.setText(\"\")")
        .expect("key clear on provider change");
    let reset_base = on_selected
        .find("baseUrlInput.setText(ReadYourVidConfig.presetBaseUrl(provider))")
        .expect("base URL preset reset");
    let reset_model = on_selected
        .find("modelInput.setText(ReadYourVidConfig.presetModel(provider))")
        .expect("model preset reset");
    let apply_ui = on_selected
        .find("applyProviderUi(provider)")
        .expect("provider UI refresh");
    assert!(
        provider_change < clear_key
            && clear_key < reset_base
            && reset_base < reset_model
            && reset_model < apply_ui,
        "changing provider must clear the API key and unconditionally reset base URL and model presets:\n{on_selected}"
    );
    assert!(
        on_selected.find("if (isApplyingSettings)").unwrap() < provider_change,
        "programmatic spinner updates must not clear the API key or reset presets:\n{on_selected}"
    );
    assert!(
        !on_selected.contains("isPresetBaseUrl") && !on_selected.contains("isPresetModel"),
        "provider changes must not preserve old values through removed preset checks:\n{on_selected}"
    );
    assert_eq!(
        SETTINGS_ACTIVITY
            .matches("apiKeyInput.setText(\"\")")
            .count(),
        1,
        "only the user-initiated provider change may clear apiKeyInput"
    );
    for removed in [
        "applyPresetForProvider",
        "restoredProvider",
        "KEY_CURRENT_PROVIDER",
    ] {
        assert!(
            !SETTINGS_ACTIVITY.contains(removed),
            "SettingsActivity must not keep removed state/helper `{removed}`:\n{SETTINGS_ACTIVITY}"
        );
    }

    let apply = braced_block(
        SETTINGS_ACTIVITY,
        "private fun applySettings(settings: ReadYourVidSettings)",
        "applySettings",
    );
    assert_contains_all(
        apply,
        &[
            "isApplyingSettings = true",
            "baseUrlInput.setText(settings.baseUrl)",
            "apiKeyInput.setText(settings.apiKey)",
            "modelInput.setText(settings.model)",
            "currentProvider = ReadYourVidConfig.normalizeProvider(settings.provider)",
            "providerSpinner.setSelection(providerIndex(currentProvider))",
            "applyProviderUi(currentProvider)",
            "isApplyingSettings = false",
        ],
        "applySettings",
    );
    assert!(
        !apply.contains("restoredProvider") && !apply.contains("apiKeyInput.setText(\"\")"),
        "applying saved or refreshed settings must load saved values without clearing the key:\n{apply}"
    );

    assert!(
        SETTINGS_ACTIVITY.contains("private lateinit var loadedSettings: ReadYourVidSettings"),
        "SettingsActivity must retain the disk-loaded settings for rotation:\n{SETTINGS_ACTIVITY}"
    );
    let on_create = braced_block(
        SETTINGS_ACTIVITY,
        "override fun onCreate(savedInstanceState: Bundle?)",
        "onCreate",
    );
    assert_contains_all(
        on_create,
        &[
            "val existing = try",
            "ReadYourVidConfig.read(this)",
            "ReadYourVidConfig.freshSettings()",
            "loadedSettings = existing",
            "setupProviderSpinner()",
            "applySettings(existing)",
        ],
        "onCreate",
    );
    let load_index = on_create
        .find("loadedSettings = existing")
        .expect("loaded settings assignment");
    let spinner_index = on_create
        .find("setupProviderSpinner()")
        .expect("spinner setup");
    let apply_index = on_create.find("applySettings(existing)").expect("apply");
    assert!(
        load_index < spinner_index && spinner_index < apply_index,
        "onCreate must load disk settings, set up the spinner, then apply the loaded settings:\n{on_create}"
    );

    let save_state = braced_block(
        SETTINGS_ACTIVITY,
        "override fun onSaveInstanceState(outState: Bundle)",
        "onSaveInstanceState",
    );
    assert!(
        !save_state.contains("loadedSettings") && !save_state.contains("KEY_CURRENT_PROVIDER"),
        "saved state must not retain stale provider settings across rotation:\n{save_state}"
    );
    let restore = braced_block(
        SETTINGS_ACTIVITY,
        "override fun onRestoreInstanceState(savedInstanceState: Bundle)",
        "onRestoreInstanceState",
    );
    assert_contains_all(
        restore,
        &[
            "super.onRestoreInstanceState(savedInstanceState)",
            "applySettings(loadedSettings)",
        ],
        "onRestoreInstanceState",
    );
    assert!(
        !restore.contains("applyProviderUi(currentProvider)"),
        "rotation must re-apply the disk-loaded settings instead of only provider visibility:\n{restore}"
    );
    let resume = braced_block(SETTINGS_ACTIVITY, "override fun onResume()", "onResume");
    assert!(
        resume.contains("applySettings(refreshed)"),
        "OAuth resume must load the refreshed saved values:\n{resume}"
    );
}

#[test]
fn main_activity_activity_result_recovers_or_keeps_setup_needed() {
    let on_result = braced_block(
        MAIN_ACTIVITY,
        "override fun onActivityResult(",
        "MainActivity.onActivityResult",
    );
    assert_contains_all(
        on_result,
        &[
            "if (requestCode != REQUEST_SETTINGS)",
            "return",
            "if (resultCode == RESULT_OK)",
            "serverPort = 0",
            "ensureServerAndLoad(forceStart = true)",
            "else if (!ReadYourVidConfig.exists(this))",
            "showStatus(getString(R.string.status_setup_needed), false)",
            "val runningPort = ServerManager.port",
            "if (ServerManager.isRunning && runningPort > 0)",
            "serverPort = runningPort",
            "loadTarget(runningPort)",
            "serverPort = 0",
            "ensureServerAndLoad()",
        ],
        "MainActivity.onActivityResult",
    );
    let result_ok = on_result
        .find("if (resultCode == RESULT_OK)")
        .expect("RESULT_OK branch");
    let missing_config = on_result
        .find("else if (!ReadYourVidConfig.exists(this))")
        .expect("missing config branch");
    let restart_branch = on_result[missing_config..]
        .find("} else {")
        .map(|offset| missing_config + offset)
        .expect("cancelled result with config branch");
    assert!(
        result_ok < missing_config,
        "RESULT_OK must reset and force-restart before cancelled-result handling:\n{on_result}"
    );
    assert!(
        result_ok < missing_config && missing_config < restart_branch,
        "onActivityResult branches must stay ordered:\n{on_result}"
    );
    let setup_branch = &on_result[missing_config..restart_branch];
    assert!(
        setup_branch.contains("showStatus(getString(R.string.status_setup_needed), false)"),
        "cancelled Settings without config must keep setup-needed:\n{setup_branch}"
    );
    assert!(
        !setup_branch.contains("ensureServerAndLoad") && !setup_branch.contains("loadTarget"),
        "setup-needed must not start or load the server:\n{setup_branch}"
    );
    let cancelled_with_config = &on_result[restart_branch..];
    assert!(
        cancelled_with_config.contains("if (ServerManager.isRunning && runningPort > 0)")
            && cancelled_with_config.contains("serverPort = runningPort")
            && cancelled_with_config.contains("loadTarget(runningPort)")
            && cancelled_with_config.contains("serverPort = 0")
            && cancelled_with_config.contains("ensureServerAndLoad()"),
        "cancelled Settings with config must reuse a running server or reset and start one:\n{cancelled_with_config}"
    );
    let reuse = cancelled_with_config
        .find("if (ServerManager.isRunning && runningPort > 0)")
        .unwrap();
    let reuse_port = cancelled_with_config
        .find("serverPort = runningPort")
        .unwrap();
    let load_existing = cancelled_with_config
        .find("loadTarget(runningPort)")
        .unwrap();
    let reset_port = cancelled_with_config
        .find("serverPort = 0")
        .expect("reset serverPort");
    let start_fresh = cancelled_with_config
        .find("ensureServerAndLoad()")
        .expect("start fresh");
    assert!(
        reuse < reuse_port
            && reuse_port < load_existing
            && load_existing < reset_port
            && reset_port < start_fresh,
        "cancelled-result recovery must reuse a running server else reset and start one:\n{cancelled_with_config}"
    );
    let ok_branch = &on_result[result_ok..missing_config];
    assert!(
        ok_branch.contains("ensureServerAndLoad(forceStart = true)"),
        "RESULT_OK must force a fresh server start after saving:\n{ok_branch}"
    );
}
