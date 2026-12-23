//! Static checks for the Android shell restyle, Settings screen, drawables, and PageBridge.
//!
//! There is no Android device in this harness, so these tests read the checked-in layout,
//! resource, and Kotlin sources directly.

const ACTIVITY_MAIN: &str = include_str!("../android/app/src/main/res/layout/activity_main.xml");
const ACTIVITY_SETTINGS: &str =
    include_str!("../android/app/src/main/res/layout/activity_settings.xml");
const THEMES: &str = include_str!("../android/app/src/main/res/values/themes.xml");
const COLORS: &str = include_str!("../android/app/src/main/res/values/colors.xml");
const STRINGS: &str = include_str!("../android/app/src/main/res/values/strings.xml");
const MAIN_ACTIVITY: &str =
    include_str!("../android/app/src/main/java/com/readyourvid/app/MainActivity.kt");
const SETTINGS_ACTIVITY: &str =
    include_str!("../android/app/src/main/java/com/readyourvid/app/SettingsActivity.kt");
const IC_LAUNCHER: &str = include_str!("../android/app/src/main/res/drawable/ic_launcher.xml");
const BG_PILL_FILLED: &str =
    include_str!("../android/app/src/main/res/drawable/bg_pill_filled.xml");
const BG_PILL_TONAL: &str = include_str!("../android/app/src/main/res/drawable/bg_pill_tonal.xml");
const BG_ICON_BUTTON: &str =
    include_str!("../android/app/src/main/res/drawable/bg_icon_button.xml");
const BG_INPUT_DEFAULT: &str =
    include_str!("../android/app/src/main/res/drawable/bg_input_default.xml");
const BG_INPUT_FOCUSED: &str =
    include_str!("../android/app/src/main/res/drawable/bg_input_focused.xml");
const BG_INPUT: &str = include_str!("../android/app/src/main/res/drawable/bg_input.xml");
const BG_ERROR_PANEL: &str =
    include_str!("../android/app/src/main/res/drawable/bg_error_panel.xml");
const IC_SETTINGS: &str = include_str!("../android/app/src/main/res/drawable/ic_settings.xml");
const IC_ARROW_BACK: &str = include_str!("../android/app/src/main/res/drawable/ic_arrow_back.xml");

fn tag_for_id<'a>(xml: &'a str, id: &str, source: &str) -> &'a str {
    let needle = format!("android:id=\"@+id/{id}\"");
    let mut matches = Vec::new();
    let mut cursor = 0;
    while let Some(offset) = xml[cursor..].find(&needle) {
        let position = cursor + offset;
        let start = xml[..position]
            .rfind('<')
            .unwrap_or_else(|| panic!("{source}: id `{id}` must sit inside an XML tag"));
        let end = xml[position..]
            .find('>')
            .map(|offset| position + offset + 1)
            .unwrap_or_else(|| panic!("{source}: tag for id `{id}` must close"));
        matches.push(&xml[start..end]);
        cursor = end;
    }
    assert_eq!(
        matches.len(),
        1,
        "{source} must declare exactly one view with id `{id}`"
    );
    matches[0]
}

fn tag_containing<'a>(xml: &'a str, marker: &str, source: &str) -> &'a str {
    let position = xml
        .find(marker)
        .unwrap_or_else(|| panic!("{source} is missing `{marker}`"));
    let start = xml[..position]
        .rfind('<')
        .unwrap_or_else(|| panic!("{source}: `{marker}` must sit inside an XML tag"));
    let end = xml[position..]
        .find('>')
        .map(|offset| position + offset + 1)
        .unwrap_or_else(|| panic!("{source}: tag containing `{marker}` must close"));
    &xml[start..end]
}

fn opening_tags<'a>(xml: &'a str, element: &str) -> Vec<&'a str> {
    let marker = format!("<{element}");
    let mut tags = Vec::new();
    let mut cursor = 0;
    while let Some(offset) = xml[cursor..].find(&marker) {
        let start = cursor + offset;
        let after = xml[start + marker.len()..].chars().next();
        if !matches!(
            after,
            Some(' ') | Some('\t') | Some('\r') | Some('\n') | Some('>') | Some('/')
        ) {
            cursor = start + marker.len();
            continue;
        }
        let end = xml[start..]
            .find('>')
            .map(|offset| start + offset + 1)
            .unwrap_or_else(|| panic!("unclosed `<{element}` tag"));
        tags.push(&xml[start..end]);
        cursor = end;
    }
    tags
}

fn assert_tag_contains(tag: &str, needles: &[&str], label: &str) {
    for needle in needles {
        assert!(
            tag.contains(needle),
            "{label} is missing `{needle}`:\n{tag}"
        );
    }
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

fn assert_icon_vector(drawable: &str, path_marker: &str, label: &str) {
    assert!(
        drawable.contains("<vector"),
        "{label} must be a vector drawable:\n{drawable}"
    );
    assert_tag_contains(
        drawable,
        &[
            "android:width=\"24dp\"",
            "android:height=\"24dp\"",
            "android:viewportWidth=\"24\"",
            "android:viewportHeight=\"24\"",
        ],
        label,
    );
    let path_start = drawable
        .find("<path")
        .unwrap_or_else(|| panic!("{label} must define a vector path:\n{drawable}"));
    let path_end = drawable[path_start..]
        .find('>')
        .map(|offset| path_start + offset + 1)
        .unwrap_or_else(|| panic!("{label} vector path must close:\n{drawable}"));
    let path = &drawable[path_start..path_end];
    assert!(
        path.contains("android:pathData=\"M") && path.contains(path_marker),
        "{label} path must carry the expected icon shape `{path_marker}`: {path}"
    );
    if path.contains("android:fillColor=\"#f1f1f1\"")
        || path.contains("android:fillColor=\"#FFF1F1F1\"")
    {
        return;
    }
    assert!(
        path.contains("android:fillColor=\"@color/readyourvid_text_primary\""),
        "{label} path must use #f1f1f1 or readyourvid_text_primary: {path}"
    );
    assert!(
        COLORS.contains("<color name=\"readyourvid_text_primary\">#f1f1f1</color>"),
        "{label} resolves readyourvid_text_primary, but colors.xml does not define it as #f1f1f1"
    );
}

#[test]
fn android_shell_layout_uses_dark_tokens_and_pill_controls_without_the_old_top_bar() {
    assert!(
        !ACTIVITY_MAIN.contains("titleText") && !ACTIVITY_MAIN.contains("@string/app_name"),
        "activity_main.xml must not keep the old native title top bar:\n{ACTIVITY_MAIN}"
    );
    for forbidden in [
        "#FFF5B942",
        "#FF121212",
        "#FFE0E0E0",
        "#FF80CBC4",
        "#FFB0B0B0",
    ] {
        assert!(
            !ACTIVITY_MAIN.contains(forbidden),
            "activity_main.xml must not use the old palette color `{forbidden}`:\n{ACTIVITY_MAIN}"
        );
    }
    for forbidden in ["#0f0f0f", "#f1f1f1", "#aaaaaa", "#3ea6ff", "#ffbfbd"] {
        assert!(
            !ACTIVITY_MAIN.contains(forbidden),
            "activity_main.xml must reference @color tokens instead of hardcoded `{forbidden}`:\n{ACTIVITY_MAIN}"
        );
    }

    let root = tag_for_id(ACTIVITY_MAIN, "root", "activity_main.xml");
    assert_tag_contains(
        root,
        &["android:background=\"@color/readyourvid_bg\""],
        "activity_main root",
    );

    let web_loading = tag_for_id(ACTIVITY_MAIN, "webLoading", "activity_main.xml");
    assert_tag_contains(
        web_loading,
        &[
            "android:id=\"@+id/webLoading\"",
            "android:background=\"@color/readyourvid_bg\"",
        ],
        "webLoading container",
    );
    let web_loading_text = tag_for_id(ACTIVITY_MAIN, "webLoadingText", "activity_main.xml");
    assert_tag_contains(
        web_loading_text,
        &[
            "android:text=\"@string/loading\"",
            "android:textColor=\"@color/readyourvid_text_primary\"",
        ],
        "webLoadingText",
    );

    let status_spinner = tag_for_id(ACTIVITY_MAIN, "statusSpinner", "activity_main.xml");
    assert_tag_contains(
        status_spinner,
        &[
            "android:indeterminate=\"true\"",
            "android:indeterminateTint=\"@color/readyourvid_text_primary\"",
        ],
        "statusSpinner",
    );
    let status_text = tag_for_id(ACTIVITY_MAIN, "statusText", "activity_main.xml");
    assert_tag_contains(
        status_text,
        &[
            "android:text=\"@string/status_starting\"",
            "android:textColor=\"@color/readyourvid_text_primary\"",
        ],
        "statusText",
    );

    let progress_bars = opening_tags(ACTIVITY_MAIN, "ProgressBar");
    assert_eq!(
        progress_bars.len(),
        2,
        "activity_main.xml must keep the status and web loading spinners:\n{ACTIVITY_MAIN}"
    );
    for spinner in progress_bars {
        assert_tag_contains(
            spinner,
            &[
                "android:indeterminate=\"true\"",
                "android:indeterminateTint=\"@color/readyourvid_text_primary\"",
            ],
            "ProgressBar spinner",
        );
    }
    assert_eq!(
        ACTIVITY_MAIN
            .matches("android:indeterminate=\"true\"")
            .count(),
        2,
        "activity_main.xml must declare indeterminate progress on both spinners"
    );

    let status_container_start = ACTIVITY_MAIN
        .find("android:id=\"@+id/statusContainer\"")
        .expect("activity_main.xml must keep the status container");
    let status_container_tag_start = ACTIVITY_MAIN[..status_container_start]
        .rfind("<LinearLayout")
        .expect("statusContainer must be a LinearLayout");
    let frame_start = ACTIVITY_MAIN
        .find("<FrameLayout")
        .expect("activity_main.xml must keep the web frame");
    assert!(status_container_tag_start < frame_start);
    let status_section = &ACTIVITY_MAIN[status_container_tag_start..frame_start];
    for id in [
        "retryButton",
        "settingsButton",
        "statusSpinner",
        "statusText",
    ] {
        assert!(
            status_section.contains(&format!("android:id=\"@+id/{id}\"")),
            "status/error container must keep `{id}`:\n{status_section}"
        );
    }

    let retry = tag_for_id(ACTIVITY_MAIN, "retryButton", "activity_main.xml");
    assert_tag_contains(
        retry,
        &[
            "android:background=\"@drawable/bg_pill_filled\"",
            "android:backgroundTint=\"@null\"",
            "android:layout_height=\"40dp\"",
            "android:minHeight=\"40dp\"",
            "android:stateListAnimator=\"@null\"",
            "android:text=\"@string/retry\"",
            "android:textColor=\"@color/readyourvid_text_inverse\"",
            "android:visibility=\"gone\"",
        ],
        "retryButton",
    );
    let settings = tag_for_id(ACTIVITY_MAIN, "settingsButton", "activity_main.xml");
    assert_tag_contains(
        settings,
        &[
            "android:background=\"@drawable/bg_pill_tonal\"",
            "android:backgroundTint=\"@null\"",
            "android:drawableStart=\"@drawable/ic_settings\"",
            "android:drawablePadding=\"8dp\"",
            "android:layout_height=\"40dp\"",
            "android:minHeight=\"40dp\"",
            "android:stateListAnimator=\"@null\"",
            "android:text=\"@string/settings_button\"",
            "android:textColor=\"@color/readyourvid_text_primary\"",
        ],
        "settingsButton",
    );

    assert!(
        MAIN_ACTIVITY.contains("webView.setBackgroundColor(getColor(R.color.readyourvid_bg))"),
        "MainActivity.kt must resolve the readyourvid_bg color resource for the WebView background"
    );
    assert!(
        !MAIN_ACTIVITY.contains("#FF0F0F0F"),
        "MainActivity.kt must not hardcode the #FF0F0F0F WebView background"
    );
    assert!(
        !MAIN_ACTIVITY.contains("#FF121212"),
        "MainActivity.kt must not keep the old #121212 WebView background"
    );

    for item in [
        "<item name=\"android:windowBackground\">@color/readyourvid_bg</item>",
        "<item name=\"android:colorBackground\">@color/readyourvid_bg</item>",
        "<item name=\"android:colorAccent\">@color/readyourvid_accent</item>",
        "<item name=\"android:textColorPrimary\">@color/readyourvid_text_primary</item>",
        "<item name=\"android:textColorSecondary\">@color/readyourvid_text_secondary</item>",
        "<item name=\"android:statusBarColor\">@color/readyourvid_bg</item>",
        "<item name=\"android:navigationBarColor\">@color/readyourvid_bg</item>",
    ] {
        assert!(
            THEMES.contains(item),
            "themes.xml is missing `{item}`:\n{THEMES}"
        );
    }
    for forbidden in [
        "#FF121212",
        "#FF80CBC4",
        "#FFE0E0E0",
        "#FFB0B0B0",
        "#FFF5B942",
    ] {
        assert!(
            !THEMES.contains(forbidden),
            "themes.xml must not keep the old palette color `{forbidden}`:\n{THEMES}"
        );
    }
    for forbidden in ["#0f0f0f", "#f1f1f1", "#aaaaaa", "#3ea6ff"] {
        assert!(
            !THEMES.contains(forbidden),
            "themes.xml must reference @color tokens instead of hardcoded `{forbidden}`:\n{THEMES}"
        );
    }
}

#[test]
fn settings_screen_restyle_keeps_top_bar_pill_inputs_error_panel_and_equal_actions() {
    assert!(
        SETTINGS_ACTIVITY.contains(
            "findViewById<View>(R.id.settingsBackButton).setOnClickListener { finish() }"
        ),
        "SettingsActivity.kt must wire settingsBackButton to finish():\n{SETTINGS_ACTIVITY}"
    );
    for needle in [
        "findViewById(R.id.baseUrlInput)",
        "findViewById(R.id.apiKeyInput)",
        "findViewById(R.id.modelInput)",
        "findViewById(R.id.settingsError)",
        "findViewById<Button>(R.id.saveButton)",
        "findViewById<Button>(R.id.cancelButton)",
    ] {
        assert!(
            SETTINGS_ACTIVITY.contains(needle),
            "SettingsActivity.kt must keep `{needle}`:\n{SETTINGS_ACTIVITY}"
        );
    }
    for string in [
        "<string name=\"settings_back\">Back</string>",
        "<string name=\"settings_title\">Settings</string>",
        "<string name=\"settings_button\">Settings</string>",
    ] {
        assert!(
            STRINGS.contains(string),
            "strings.xml is missing `{string}`:\n{STRINGS}"
        );
    }
    for forbidden in [
        "#FF121212",
        "#FFE0E0E0",
        "#FFB0B0B0",
        "#FFFF6B6B",
        "#FFFFFFFF",
        "#FF808080",
    ] {
        assert!(
            !ACTIVITY_SETTINGS.contains(forbidden),
            "activity_settings.xml must not keep the old palette color `{forbidden}`:\n{ACTIVITY_SETTINGS}"
        );
    }
    for forbidden in ["#0f0f0f", "#f1f1f1", "#aaaaaa", "#ffbfbd", "#3ea6ff"] {
        assert!(
            !ACTIVITY_SETTINGS.contains(forbidden),
            "activity_settings.xml must reference @color tokens instead of hardcoded `{forbidden}`:\n{ACTIVITY_SETTINGS}"
        );
    }

    let settings_root = tag_for_id(ACTIVITY_SETTINGS, "root", "activity_settings.xml");
    assert_tag_contains(
        settings_root,
        &["android:background=\"@color/readyourvid_bg\""],
        "activity_settings root",
    );

    let bar_height = ACTIVITY_SETTINGS
        .find("android:layout_height=\"56dp\"")
        .expect("activity_settings.xml must define a 56dp top bar");
    let bar_start = ACTIVITY_SETTINGS[..bar_height]
        .rfind("<LinearLayout")
        .expect("top bar must be a LinearLayout");
    let scroll_start = ACTIVITY_SETTINGS
        .find("<ScrollView")
        .expect("activity_settings.xml must keep its scroll content");
    assert!(
        bar_start < scroll_start && bar_height < scroll_start,
        "the 56dp bar must be the top bar before the scroll content"
    );
    let top_bar_end = ACTIVITY_SETTINGS[bar_height..]
        .find('>')
        .map(|offset| bar_height + offset + 1)
        .expect("top bar opening tag must close");
    let top_bar_tag = &ACTIVITY_SETTINGS[bar_start..top_bar_end];
    assert_tag_contains(
        top_bar_tag,
        &[
            "android:layout_height=\"56dp\"",
            "android:orientation=\"horizontal\"",
        ],
        "Settings top bar",
    );
    let top_bar = &ACTIVITY_SETTINGS[bar_start..scroll_start];
    for needle in [
        "android:id=\"@+id/settingsBackButton\"",
        "android:text=\"@string/settings_title\"",
    ] {
        assert!(
            top_bar.contains(needle),
            "Settings top bar is missing `{needle}`:\n{top_bar}"
        );
    }

    let back = tag_for_id(
        ACTIVITY_SETTINGS,
        "settingsBackButton",
        "activity_settings.xml",
    );
    assert_tag_contains(
        back,
        &[
            "android:layout_width=\"40dp\"",
            "android:layout_height=\"40dp\"",
            "android:background=\"@drawable/bg_icon_button\"",
            "android:backgroundTint=\"@null\"",
            "android:contentDescription=\"@string/settings_back\"",
            "android:scaleType=\"centerInside\"",
            "android:src=\"@drawable/ic_arrow_back\"",
        ],
        "settingsBackButton",
    );
    let title = tag_containing(
        ACTIVITY_SETTINGS,
        "android:text=\"@string/settings_title\"",
        "activity_settings.xml",
    );
    assert_tag_contains(
        title,
        &[
            "android:fontFamily=\"sans-serif-medium\"",
            "android:textColor=\"@color/readyourvid_text_primary\"",
            "android:textSize=\"20sp\"",
        ],
        "Settings title",
    );

    let hint = tag_containing(
        ACTIVITY_SETTINGS,
        "android:text=\"@string/settings_hint\"",
        "activity_settings.xml",
    );
    assert_tag_contains(
        hint,
        &[
            "android:textColor=\"@color/readyourvid_text_secondary\"",
            "android:textSize=\"14sp\"",
        ],
        "Settings hint",
    );
    for label in [
        "settings_base_url_label",
        "settings_api_key_label",
        "settings_model_label",
    ] {
        let marker = format!("android:text=\"@string/{label}\"");
        let tag = tag_containing(ACTIVITY_SETTINGS, &marker, "activity_settings.xml");
        assert_tag_contains(
            tag,
            &[
                "android:fontFamily=\"sans-serif-medium\"",
                "android:textColor=\"@color/readyourvid_text_secondary\"",
                "android:textSize=\"12sp\"",
            ],
            label,
        );
    }

    for id in ["baseUrlInput", "apiKeyInput", "modelInput"] {
        let input = tag_for_id(ACTIVITY_SETTINGS, id, "activity_settings.xml");
        assert_tag_contains(
            input,
            &[
                "android:background=\"@drawable/bg_input\"",
                "android:backgroundTint=\"@null\"",
                "android:layout_height=\"40dp\"",
                "android:minHeight=\"40dp\"",
                "android:paddingStart=\"16dp\"",
                "android:paddingEnd=\"16dp\"",
                "android:singleLine=\"true\"",
                "android:textColor=\"@color/readyourvid_text_primary\"",
                "android:textColorHint=\"@color/readyourvid_text_secondary\"",
            ],
            id,
        );
    }

    let error = tag_for_id(ACTIVITY_SETTINGS, "settingsError", "activity_settings.xml");
    assert_tag_contains(
        error,
        &[
            "android:background=\"@drawable/bg_error_panel\"",
            "android:padding=\"12dp\"",
            "android:textColor=\"@color/readyourvid_error_text\"",
            "android:textSize=\"14sp\"",
            "android:visibility=\"gone\"",
        ],
        "settingsError",
    );

    let cancel = tag_for_id(ACTIVITY_SETTINGS, "cancelButton", "activity_settings.xml");
    assert_tag_contains(
        cancel,
        &[
            "android:layout_width=\"0dp\"",
            "android:layout_weight=\"1\"",
            "android:layout_height=\"40dp\"",
            "android:minHeight=\"40dp\"",
            "android:background=\"@drawable/bg_pill_tonal\"",
            "android:backgroundTint=\"@null\"",
            "android:elevation=\"0dp\"",
            "android:stateListAnimator=\"@null\"",
            "android:text=\"@string/settings_cancel\"",
            "android:textAllCaps=\"false\"",
            "android:textColor=\"@color/readyourvid_text_primary\"",
        ],
        "cancelButton",
    );
    let save = tag_for_id(ACTIVITY_SETTINGS, "saveButton", "activity_settings.xml");
    assert_tag_contains(
        save,
        &[
            "android:layout_width=\"0dp\"",
            "android:layout_weight=\"1\"",
            "android:layout_height=\"40dp\"",
            "android:minHeight=\"40dp\"",
            "android:background=\"@drawable/bg_pill_filled\"",
            "android:backgroundTint=\"@null\"",
            "android:elevation=\"0dp\"",
            "android:stateListAnimator=\"@null\"",
            "android:text=\"@string/settings_save\"",
            "android:textAllCaps=\"false\"",
            "android:textColor=\"@color/readyourvid_text_inverse\"",
        ],
        "saveButton",
    );
    assert!(
        ACTIVITY_SETTINGS.contains("android:layout_width=\"8dp\"")
            && ACTIVITY_SETTINGS
                .find("settings_cancel")
                .expect("cancel label")
                < ACTIVITY_SETTINGS.find("settings_save").expect("save label"),
        "Settings actions must keep one row with an 8dp gap between Cancel and Save:\n{ACTIVITY_SETTINGS}"
    );
}

#[test]
fn android_dark_tokens_drawables_and_icons_match_the_design_language() {
    for (name, value) in [
        ("readyourvid_bg", "#0f0f0f"),
        ("readyourvid_surface", "#121212"),
        ("readyourvid_text_primary", "#f1f1f1"),
        ("readyourvid_text_secondary", "#aaaaaa"),
        ("readyourvid_text_inverse", "#0f0f0f"),
        ("readyourvid_outline", "#303030"),
        ("readyourvid_focus", "#1c62b9"),
        ("readyourvid_accent", "#3ea6ff"),
        ("readyourvid_error_text", "#ffbfbd"),
        ("readyourvid_error_bg", "#33ff5577"),
        ("readyourvid_inverted", "#f1f1f1"),
        ("readyourvid_tonal", "#1affffff"),
        ("readyourvid_ripple", "#33ffffff"),
    ] {
        let expected = format!("<color name=\"{name}\">{value}</color>");
        assert!(
            COLORS.contains(&expected),
            "colors.xml is missing `{expected}`:\n{COLORS}"
        );
    }

    assert_tag_contains(
        BG_PILL_FILLED,
        &[
            "<ripple",
            "android:color=\"@color/readyourvid_ripple\"",
            "android:id=\"@android:id/mask\"",
            "android:shape=\"rectangle\"",
            "android:color=\"@color/readyourvid_inverted\"",
            "android:radius=\"20dp\"",
        ],
        "bg_pill_filled",
    );
    assert_eq!(
        BG_PILL_FILLED
            .matches("android:shape=\"rectangle\"")
            .count(),
        2,
        "bg_pill_filled must wrap a content shape and a mask shape in the ripple:\n{BG_PILL_FILLED}"
    );
    assert_eq!(
        BG_PILL_FILLED.matches("android:radius=\"20dp\"").count(),
        2,
        "bg_pill_filled content and mask shapes must both round to 20dp:\n{BG_PILL_FILLED}"
    );
    let filled_ripple = BG_PILL_FILLED
        .find("<ripple")
        .expect("bg_pill_filled ripple root present");
    let filled_content = BG_PILL_FILLED
        .find("@color/readyourvid_inverted")
        .expect("bg_pill_filled content color present");
    let filled_mask = BG_PILL_FILLED
        .find("android:id=\"@android:id/mask\"")
        .expect("bg_pill_filled mask item present");
    assert!(
        filled_ripple < filled_content
            && filled_content < filled_mask
            && BG_PILL_FILLED.contains("android:color=\"@color/readyourvid_ripple\""),
        "bg_pill_filled must declare the ripple wrapper, content shape, then mask:\n{BG_PILL_FILLED}"
    );
    assert_tag_contains(
        BG_PILL_TONAL,
        &[
            "<ripple",
            "android:color=\"@color/readyourvid_ripple\"",
            "android:id=\"@android:id/mask\"",
            "android:shape=\"rectangle\"",
            "android:color=\"@color/readyourvid_tonal\"",
            "android:radius=\"20dp\"",
        ],
        "bg_pill_tonal",
    );
    assert_eq!(
        BG_PILL_TONAL.matches("android:shape=\"rectangle\"").count(),
        2,
        "bg_pill_tonal must wrap a content shape and a mask shape in the ripple:\n{BG_PILL_TONAL}"
    );
    assert_eq!(
        BG_PILL_TONAL.matches("android:radius=\"20dp\"").count(),
        2,
        "bg_pill_tonal content and mask shapes must both round to 20dp:\n{BG_PILL_TONAL}"
    );
    let tonal_ripple = BG_PILL_TONAL
        .find("<ripple")
        .expect("bg_pill_tonal ripple root present");
    let tonal_content = BG_PILL_TONAL
        .find("@color/readyourvid_tonal")
        .expect("bg_pill_tonal content color present");
    let tonal_mask = BG_PILL_TONAL
        .find("android:id=\"@android:id/mask\"")
        .expect("bg_pill_tonal mask item present");
    assert!(
        tonal_ripple < tonal_content
            && tonal_content < tonal_mask
            && BG_PILL_TONAL.contains("android:color=\"@color/readyourvid_ripple\""),
        "bg_pill_tonal must declare the ripple wrapper, content shape, then mask:\n{BG_PILL_TONAL}"
    );
    assert_tag_contains(
        BG_ICON_BUTTON,
        &[
            "<ripple",
            "android:color=\"@color/readyourvid_ripple\"",
            "android:shape=\"oval\"",
            "android:color=\"@color/readyourvid_tonal\"",
            "android:id=\"@android:id/mask\"",
        ],
        "bg_icon_button",
    );
    assert_tag_contains(
        BG_INPUT_DEFAULT,
        &[
            "android:shape=\"rectangle\"",
            "android:color=\"@color/readyourvid_surface\"",
            "android:width=\"1dp\"",
            "android:color=\"@color/readyourvid_outline\"",
            "android:radius=\"20dp\"",
        ],
        "bg_input_default",
    );
    assert_tag_contains(
        BG_INPUT_FOCUSED,
        &[
            "android:shape=\"rectangle\"",
            "android:color=\"@color/readyourvid_surface\"",
            "android:width=\"1dp\"",
            "android:color=\"@color/readyourvid_focus\"",
            "android:radius=\"20dp\"",
        ],
        "bg_input_focused",
    );
    assert_tag_contains(
        BG_INPUT,
        &[
            "<selector",
            "android:drawable=\"@drawable/bg_input_focused\"",
            "android:state_focused=\"true\"",
            "android:drawable=\"@drawable/bg_input_default\"",
        ],
        "bg_input",
    );
    assert!(
        BG_INPUT.find("bg_input_focused").expect("focused item")
            < BG_INPUT.find("bg_input_default").expect("default item"),
        "bg_input selector must check the focused state before the default state:\n{BG_INPUT}"
    );
    assert_tag_contains(
        BG_ERROR_PANEL,
        &[
            "android:shape=\"rectangle\"",
            "android:color=\"@color/readyourvid_error_bg\"",
            "android:radius=\"12dp\"",
        ],
        "bg_error_panel",
    );

    assert_icon_vector(IC_SETTINGS, "M19.14,12.94", "ic_settings");
    assert_icon_vector(IC_ARROW_BACK, "M20,11H7.83", "ic_arrow_back");
    assert_tag_contains(
        IC_LAUNCHER,
        &[
            "<vector",
            "android:fillColor=\"#FF0F0F0F\"",
            "android:fillColor=\"#FFF1F1F1\"",
        ],
        "ic_launcher",
    );
    for forbidden in ["#FF121212", "#FF80CBC4"] {
        assert!(
            !IC_LAUNCHER.contains(forbidden),
            "ic_launcher.xml must not keep the old palette color `{forbidden}`:\n{IC_LAUNCHER}"
        );
    }
}

#[test]
fn android_page_bridge_exposes_open_settings_and_keeps_share_pdf() {
    assert!(
        MAIN_ACTIVITY
            .contains("webView.addJavascriptInterface(PageBridge(), \"ReadYourVidAndroid\")"),
        "MainActivity.kt must keep registering PageBridge as ReadYourVidAndroid"
    );
    let bridge_start = MAIN_ACTIVITY
        .find("private inner class PageBridge")
        .expect("MainActivity.kt must define PageBridge");
    let companion_start = MAIN_ACTIVITY[bridge_start..]
        .find("companion object")
        .map(|offset| bridge_start + offset)
        .expect("PageBridge must precede companion object");
    let bridge = &MAIN_ACTIVITY[bridge_start..companion_start];

    for method in ["fun sharePdf(title: String?)", "fun openSettings()"] {
        let method_start = bridge
            .find(method)
            .unwrap_or_else(|| panic!("PageBridge must expose `{method}`:\n{bridge}"));
        let annotation = bridge[..method_start]
            .rfind("@JavascriptInterface")
            .unwrap_or_else(|| panic!("`{method}` must carry @JavascriptInterface:\n{bridge}"));
        let between = &bridge[annotation + "@JavascriptInterface".len()..method_start];
        assert!(
            between.trim().is_empty(),
            "`{method}` must be directly annotated with @JavascriptInterface:\n{bridge}"
        );
    }

    let share_start = bridge
        .find("fun sharePdf(title: String?)")
        .expect("sharePdf method present");
    let share_end = bridge[share_start..]
        .find('}')
        .map(|offset| share_start + offset + 1)
        .expect("sharePdf must close");
    let share_body = &bridge[share_start..share_end];
    assert!(
        share_body.contains("runOnUiThread { printCurrentPage(title) }"),
        "PageBridge.sharePdf must keep runOnUiThread print wiring: {share_body}"
    );

    let open_body = braced_block(bridge, "fun openSettings()", "PageBridge.openSettings");
    let ui_thread = open_body
        .find("runOnUiThread {")
        .expect("PageBridge.openSettings must run on the UI thread");
    let finishing = open_body
        .find("if (isFinishing || isDestroyed) {")
        .expect("PageBridge.openSettings must guard finishing or destroyed activity");
    let visibility = open_body
        .find("if (webView.visibility != View.VISIBLE) {")
        .expect("PageBridge.openSettings must require a visible WebView");
    let url_guard = open_body
        .find("val url = webView.url ?: return@runOnUiThread")
        .expect("PageBridge.openSettings must require a non-null WebView URL");
    let embedded = open_body
        .find("if (!isEmbeddedServerUrl(Uri.parse(url))) {")
        .expect("PageBridge.openSettings must require the embedded server URL");
    let open_call = open_body
        .find("this@MainActivity.openSettings()")
        .expect("PageBridge.openSettings must open Settings on the main activity");
    assert!(
        ui_thread < finishing
            && finishing < visibility
            && visibility < url_guard
            && url_guard < embedded
            && embedded < open_call,
        "PageBridge.openSettings must run every guard on the UI thread before opening Settings: {open_body}"
    );
    assert!(
        open_body[finishing..visibility].contains("return@runOnUiThread"),
        "PageBridge.openSettings must return when finishing or destroyed: {open_body}"
    );
    assert!(
        open_body[visibility..url_guard].contains("return@runOnUiThread"),
        "PageBridge.openSettings must return when the WebView is hidden: {open_body}"
    );
    assert!(
        open_body[url_guard..embedded].contains("return@runOnUiThread"),
        "PageBridge.openSettings must return when the WebView URL is null: {open_body}"
    );
    assert!(
        open_body[embedded..open_call].contains("return@runOnUiThread"),
        "PageBridge.openSettings must return for a non-embedded server URL: {open_body}"
    );

    let handler_start = MAIN_ACTIVITY
        .find("private fun openSettings()")
        .expect("MainActivity.kt must define openSettings()");
    let show_status = MAIN_ACTIVITY[handler_start..]
        .find("private fun showStatus")
        .map(|offset| handler_start + offset)
        .expect("showStatus must follow openSettings");
    let handler = &MAIN_ACTIVITY[handler_start..show_status];
    assert!(
        handler.contains(
            "startActivityForResult(Intent(this, SettingsActivity::class.java), REQUEST_SETTINGS)"
        ),
        "MainActivity.openSettings must launch SettingsActivity: {handler}"
    );
}
