//! YouTube design language: fixed masthead search, Roboto scale and pill geometry,
//! search result rows with narrow fallback, and channel header/tabs.
//!
//! Every test drives real `readyourvid serve` HTML/CSS with isolated cwd/HOME/cache and a fake `yt-dlp`.

mod common;

use common::{FakeYtDlp, UNREACHABLE_LLM, WebServer, send_text_with_retry, success_provider};
use reqwest::StatusCode;
use reqwest::redirect::Policy;
use serde_json::{Value, json};

const VIDEO_ID: &str = "testvideo03";
const CHANNEL_ID: &str = "UCsyntheticChannel000001";

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(Policy::none())
        .build()
        .expect("build HTTP client")
}

async fn get_text(server: &WebServer, path: &str) -> (StatusCode, String) {
    let url = server.url(path);
    let client = client();
    send_text_with_retry(|| client.get(&url).send())
        .await
        .expect("GET request")
}

fn video_entry(id: &str, title: &str, channel: &str) -> Value {
    json!({
        "id": id,
        "title": title,
        "channel": channel,
        "duration": 60.0,
        "view_count": 10
    })
}

fn style_block(body: &str) -> &str {
    let marker = "<style>";
    let start = body
        .find(marker)
        .map(|offset| offset + marker.len())
        .expect("served page must carry the inline stylesheet");
    let end = body[start..]
        .find("</style>")
        .map(|offset| start + offset)
        .expect("inline stylesheet must close");
    &body[start..end]
}

fn screen_css(style: &str) -> &str {
    let end = style.find("@media print {").unwrap_or(style.len());
    &style[..end]
}

fn css_block<'a>(css: &'a str, marker: &str) -> &'a str {
    let start = css
        .find(marker)
        .unwrap_or_else(|| panic!("missing stylesheet block `{marker}` in:\n{css}"));
    let open = css[start..]
        .find('{')
        .map(|offset| start + offset)
        .unwrap_or_else(|| panic!("stylesheet block `{marker}` has no opening brace"));
    let mut depth = 0usize;
    for (offset, ch) in css[open..].char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return &css[start..open + offset + 1];
                }
            }
            _ => {}
        }
    }
    panic!("stylesheet block `{marker}` has no closing brace");
}

fn assert_rule_contains(css: &str, marker: &str, needles: &[&str]) {
    let rule = css_block(css, marker);
    for needle in needles {
        assert!(
            rule.contains(needle),
            "rule `{marker}` must contain `{needle}`: {rule}"
        );
    }
}

fn form_slices(body: &str) -> Vec<&str> {
    let mut forms = Vec::new();
    let mut cursor = 0;
    while let Some(offset) = body[cursor..].find("<form") {
        let start = cursor + offset;
        let end = body[start..]
            .find("</form>")
            .map(|offset| start + offset + "</form>".len())
            .unwrap_or_else(|| panic!("unclosed form in page: {body}"));
        forms.push(&body[start..end]);
        cursor = end;
    }
    forms
}

fn search_form(body: &str) -> &str {
    let forms: Vec<&str> = form_slices(body)
        .into_iter()
        .filter(|form| form.contains("action=\"/search\""))
        .collect();
    assert_eq!(
        forms.len(),
        1,
        "every page must render exactly one masthead search form: {body}"
    );
    forms[0]
}

fn header_slice(body: &str) -> &str {
    let marker = "<header class=\"site\">";
    let start = body
        .find(marker)
        .expect("page must carry the masthead header");
    let end = body[start..]
        .find("</header>")
        .map(|offset| start + offset + "</header>".len())
        .expect("masthead header must close");
    &body[start..end]
}

fn input_tag<'a>(form: &'a str, name: &str) -> &'a str {
    let needle = format!("name=\"{name}\"");
    let mut matches = Vec::new();
    let mut cursor = 0;
    while let Some(offset) = form[cursor..].find("<input") {
        let start = cursor + offset;
        let end = form[start..]
            .find('>')
            .map(|offset| start + offset + 1)
            .unwrap_or_else(|| panic!("unclosed input tag in form: {form}"));
        let tag = &form[start..end];
        if tag.contains(&needle) {
            matches.push(tag);
        }
        cursor = end;
    }
    assert_eq!(
        matches.len(),
        1,
        "form must carry exactly one input named `{name}`: {form}"
    );
    matches[0]
}

fn assert_search_form(body: &str, page: &str, expected_value: &str) {
    let form = search_form(body);
    for needle in [
        "class=\"card search-form\"",
        "method=\"get\"",
        "action=\"/search\"",
        "data-loading=\"Searching YouTube\"",
        "aria-label=\"Search\"",
        "<svg viewBox=\"0 0 24 24\"",
    ] {
        assert!(
            form.contains(needle),
            "{page} search form must carry `{needle}`: {form}"
        );
    }
    let header = header_slice(body);
    assert!(
        header.contains(form),
        "{page} search form must sit inside the masthead header: {header}"
    );
    let input = input_tag(form, "q");
    assert!(
        input.contains("type=\"search\""),
        "{page} masthead search input must be a search field: {input}"
    );
    let expected = format!("value=\"{expected_value}\"");
    assert!(
        input.contains(&expected),
        "{page} masthead search input must render `{expected}`: {input}"
    );
    assert_eq!(
        body.matches("action=\"/search\"").count(),
        1,
        "{page} must not render a duplicate in-page search form: {body}"
    );
}

#[tokio::test]
async fn every_page_renders_one_masthead_search_form_and_fills_only_search_queries() {
    let mock = success_provider();
    let fake = FakeYtDlp {
        search_json: Some(
            json!({ "entries": [video_entry(VIDEO_ID, "Search hit", "Search Channel")] })
                .to_string(),
        ),
        channel_json: Some(
            json!({
                "channel": "Channel Feed Title",
                "entries": [video_entry(VIDEO_ID, "Channel hit", "Channel Feed Title")]
            })
            .to_string(),
        ),
        ..FakeYtDlp::new(VIDEO_ID)
    };
    let mut server = WebServer::start(&fake, &mock.url());

    for (page, path, expected_value) in [
        ("home", "/".to_owned(), ""),
        ("search", "/search?q=rust+async".to_owned(), "rust async"),
        ("channel", format!("/channel/{CHANNEL_ID}"), ""),
        ("prepare", format!("/prepare/{VIDEO_ID}"), ""),
        ("article shell", format!("/article/{VIDEO_ID}?lang=en"), ""),
    ] {
        let (status, body) = get_text(&server, &path).await;
        assert_eq!(status, StatusCode::OK, "{page}: {body}");
        assert_search_form(&body, page, expected_value);
    }

    let (status, stream) =
        get_text(&server, &format!("/api/article/{VIDEO_ID}/stream?lang=en")).await;
    assert_eq!(status, StatusCode::OK, "{stream}");
    assert!(stream.contains("event: done"), "{stream}");

    let (status, cached) = get_text(&server, &format!("/article/{VIDEO_ID}?lang=en")).await;
    assert_eq!(status, StatusCode::OK, "{cached}");
    assert!(
        !cached.contains("new EventSource"),
        "the article must be served from cache before its masthead is checked: {cached}"
    );
    assert_search_form(&cached, "cached article", "");

    server.stop_and_assert_free();
}

#[tokio::test]
async fn base_stylesheet_uses_the_approved_roboto_scale_masthead_and_pill_geometry() {
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), UNREACHABLE_LLM);
    let (status, body) = get_text(&server, "/").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let style = style_block(&body);
    let screen = screen_css(style);
    let root = css_block(screen, ":root {");

    assert!(
        root.contains("--readyourvid-font: Roboto, Arial, sans-serif;"),
        "root must declare the local Roboto stack: {root}"
    );
    for token in [
        "--readyourvid-radius-thumb: 12px;",
        "--readyourvid-radius-panel: 12px;",
        "--readyourvid-radius-chip: 8px;",
        "--readyourvid-radius-pill: 20px;",
    ] {
        assert!(
            root.contains(token),
            "missing radius token `{token}`: {root}"
        );
    }
    for local_only in ["@import", "@font-face", "fonts.googleapis"] {
        assert!(
            !style.contains(local_only),
            "Roboto must be a local font stack, found `{local_only}` in stylesheet"
        );
    }
    assert!(
        root.contains("--readyourvid-inverted-hover: #272727;"),
        "light filled button hover token must be the measured #272727: {root}"
    );
    let dark_media = css_block(screen, "@media (prefers-color-scheme: dark) {");
    let dark_root = css_block(dark_media, ":root {");
    assert!(
        dark_root.contains("--readyourvid-inverted-hover: #d9d9d9;"),
        "dark filled button hover token must be #d9d9d9: {dark_root}"
    );
    for removed in [
        "--readyourvid-mono-filled-hover",
        "--readyourvid-state-hover",
        "--readyourvid-state-pressed",
    ] {
        assert!(
            !style.contains(removed),
            "removed token `{removed}` must not reappear in the stylesheet"
        );
    }
    assert_rule_contains(
        screen,
        "button:hover, .link-button:hover {",
        &["background: var(--readyourvid-inverted-hover);"],
    );

    assert_rule_contains(
        screen,
        "body {",
        &[
            "padding-top: 56px;",
            "font-family: var(--readyourvid-font);",
            "font-size: 14px;",
            "line-height: 20px;",
        ],
    );
    assert_rule_contains(
        screen,
        "header.site {",
        &["position: fixed;", "top: 0;", "height: 56px;"],
    );

    assert_rule_contains(
        screen,
        ".masthead-search .search-form {",
        &["height: 40px;", "display: flex;", "flex-direction: row;"],
    );
    assert_rule_contains(
        screen,
        ".masthead-search input[type=\"search\"] {",
        &[
            "height: 40px;",
            "border-radius: var(--readyourvid-radius-pill) 0 0 var(--readyourvid-radius-pill);",
        ],
    );
    assert_rule_contains(
        screen,
        ".masthead-search button[type=\"submit\"] {",
        &[
            "width: 64px;",
            "height: 40px;",
            "border-radius: 0 var(--readyourvid-radius-pill) var(--readyourvid-radius-pill) 0;",
        ],
    );
    assert_rule_contains(
        screen,
        ".masthead-search button[type=\"submit\"] svg {",
        &["width: 24px;", "height: 24px;"],
    );

    assert_rule_contains(
        screen,
        "button, .link-button, .link-secondary {",
        &[
            "min-height: 40px;",
            "height: 40px;",
            "font-size: 14px;",
            "font-weight: 500;",
            "border-radius: var(--readyourvid-radius-pill);",
        ],
    );
    assert_rule_contains(
        screen,
        "input[type=\"text\"], input[type=\"search\"], select {",
        &[
            "height: 40px;",
            "border-radius: var(--readyourvid-radius-pill);",
        ],
    );
    assert_rule_contains(
        screen,
        "code {",
        &["border-radius: var(--readyourvid-radius-badge);"],
    );
    assert_rule_contains(screen, "main {", &["max-width: 1021px;"]);
    assert_rule_contains(screen, "body.browse main {", &["max-width: 1122px;"]);

    assert_rule_contains(
        screen,
        ".video-thumb {",
        &[
            "aspect-ratio: 16 / 9;",
            "border-radius: var(--readyourvid-radius-thumb);",
        ],
    );
    assert_rule_contains(
        screen,
        ".facts dl {",
        &[
            "padding: 12px;",
            "background: var(--readyourvid-additive);",
            "border-radius: var(--readyourvid-radius-panel);",
        ],
    );
    assert_rule_contains(
        screen,
        ".progress {",
        &[
            "padding: 12px;",
            "background: var(--readyourvid-additive);",
            "border-radius: var(--readyourvid-radius-panel);",
        ],
    );
    assert_rule_contains(
        screen,
        ".channel-item {",
        &["border-radius: var(--readyourvid-radius-panel);"],
    );
    assert_rule_contains(
        screen,
        ".channel-item button.secondary {",
        &["border-radius: var(--readyourvid-radius-chip);"],
    );

    assert_rule_contains(
        screen,
        ".video-title {",
        &[
            "-webkit-line-clamp: 2;",
            "font-size: 16px;",
            "line-height: 22px;",
            "font-weight: 500;",
        ],
    );
    assert_rule_contains(
        screen,
        ".block h2 {",
        &[
            "font-size: 18px;",
            "line-height: 26px;",
            "font-weight: 500;",
        ],
    );
    assert_rule_contains(
        screen,
        ".section h2 {",
        &[
            "font-size: 18px;",
            "line-height: 26px;",
            "font-weight: 500;",
        ],
    );
    assert_rule_contains(
        screen,
        ".facts h1 {",
        &[
            "-webkit-line-clamp: 2;",
            "font-size: 20px;",
            "line-height: 28px;",
            "font-weight: 600;",
        ],
    );
    assert_rule_contains(
        screen,
        ".prose, #summary {",
        &[
            "font-family: var(--readyourvid-font);",
            "font-size: 16px;",
            "line-height: 22px;",
            "font-weight: 400;",
        ],
    );

    server.stop_and_assert_free();
}

#[tokio::test]
async fn search_page_renders_result_rows_with_an_800px_grid_fallback() {
    let fake = FakeYtDlp {
        search_json: Some(
            json!({ "entries": [video_entry(VIDEO_ID, "Row title", "Row channel")] }).to_string(),
        ),
        ..FakeYtDlp::new(VIDEO_ID)
    };
    let mut server = WebServer::start(&fake, UNREACHABLE_LLM);

    let (status, body) = get_text(&server, "/search?q=row").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let container = body
        .find("<div class=\"video-grid search-results\">")
        .unwrap_or_else(|| panic!("search page must render the search results grid: {body}"));
    let card = body
        .find("<a class=\"video-card\"")
        .unwrap_or_else(|| panic!("search page must render video cards: {body}"));
    assert!(
        container < card,
        "results must render inside the search-results container: {body}"
    );
    assert_eq!(body.matches("class=\"video-card\"").count(), 1, "{body}");
    assert!(
        body.contains(&format!("href=\"/prepare/{VIDEO_ID}\"")),
        "{body}"
    );

    let style = style_block(&body);
    let screen = screen_css(style);
    assert_rule_contains(
        screen,
        ".search-results {",
        &["display: flex;", "flex-direction: column;", "gap: 16px;"],
    );
    assert_rule_contains(
        screen,
        ".search-results .video-card {",
        &[
            "display: grid;",
            "grid-template-columns: minmax(0, 500px) minmax(0, 1fr);",
            "gap: 16px;",
        ],
    );
    assert_rule_contains(
        screen,
        ".search-results .video-thumb {",
        &["max-width: 500px;"],
    );
    assert_rule_contains(
        screen,
        ".search-results .video-title {",
        &[
            "font-size: 18px;",
            "line-height: 26px;",
            "font-weight: 400;",
        ],
    );
    let search_channel = css_block(screen, ".search-results .video-channel {");
    assert!(
        search_channel.contains("display: inline;"),
        "search result channel must render inline: {search_channel}"
    );
    assert!(
        !search_channel.contains("flex"),
        "search result channel must not use inline-flex layout: {search_channel}"
    );
    assert!(
        screen.contains(".search-results .video-views { display: inline; }"),
        "search result views must render inline: {screen}"
    );
    assert_rule_contains(
        screen,
        ".search-results .video-channel::before {",
        &[
            "content: \"\";",
            "display: inline-block;",
            "width: 24px;",
            "height: 24px;",
            "vertical-align: middle;",
            "margin-right: 8px;",
            "border-radius: 50%;",
            "background: var(--readyourvid-additive);",
        ],
    );
    let search_avatar = css_block(screen, ".search-results .video-channel::before {");
    assert!(
        !search_avatar.contains("flex"),
        "search result channel avatar must not rely on flex layout: {search_avatar}"
    );

    let narrow = css_block(screen, "@media (max-width: 800px) {");
    assert_rule_contains(
        narrow,
        ".search-results {",
        &[
            "display: grid;",
            "grid-template-columns: repeat(auto-fill, minmax(220px, 1fr));",
            "gap: 16px;",
        ],
    );
    assert_rule_contains(
        narrow,
        ".search-results .video-card {",
        &["display: flex;", "flex-direction: column;"],
    );
    assert_rule_contains(
        narrow,
        ".search-results .video-title {",
        &[
            "font-size: 16px;",
            "line-height: 22px;",
            "font-weight: 500;",
        ],
    );
    assert_rule_contains(
        narrow,
        ".search-results .video-channel {",
        &["display: inline;"],
    );
    assert_rule_contains(
        narrow,
        ".search-results .video-channel::before {",
        &["display: none;"],
    );

    server.stop_and_assert_free();
}

#[tokio::test]
async fn channel_page_renders_header_banner_avatar_tabs_and_selection_bar() {
    let fake = FakeYtDlp {
        channel_json: Some(
            json!({
                "channel": "Channel Feed Title",
                "entries": [video_entry(VIDEO_ID, "Channel row", "Channel Feed Title")]
            })
            .to_string(),
        ),
        ..FakeYtDlp::new(VIDEO_ID)
    };
    let mut server = WebServer::start(&fake, UNREACHABLE_LLM);

    let (status, body) = get_text(&server, &format!("/channel/{CHANNEL_ID}")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    for needle in [
        "<header class=\"channel-header\">",
        "<div class=\"channel-banner\" aria-hidden=\"true\"></div>",
        "<div class=\"channel-avatar\" aria-hidden=\"true\"></div>",
        "<h1>Channel Feed Title</h1>",
        "<div class=\"channel-tabs\" role=\"group\" aria-label=\"Channel sections\">",
        "<span class=\"channel-tab active\">Videos</span>",
        "<div class=\"video-grid\">",
    ] {
        assert!(
            body.contains(needle),
            "channel page is missing `{needle}`: {body}"
        );
    }
    for incomplete_aria in ["role=\"tablist\"", "role=\"tab\"", "aria-selected="] {
        assert!(
            !body.contains(incomplete_aria),
            "channel page must not declare incomplete ARIA tabs (`{incomplete_aria}`): {body}"
        );
    }
    assert!(body.contains("class=\"video-card\""), "{body}");

    let style = style_block(&body);
    let screen = screen_css(style);
    assert_rule_contains(
        screen,
        ".channel-banner {",
        &[
            "height: clamp(96px, 16vw, 172px);",
            "background: var(--readyourvid-additive);",
            "border-radius: var(--readyourvid-radius-thumb);",
        ],
    );
    assert_rule_contains(
        screen,
        ".channel-avatar {",
        &[
            "width: clamp(72px, 11vw, 160px);",
            "height: clamp(72px, 11vw, 160px);",
            "border-radius: 50%;",
        ],
    );
    assert_rule_contains(
        screen,
        ".channel-header h1 {",
        &[
            "font-size: clamp(24px, 3.3vw, 36px);",
            "line-height: clamp(32px, 4.6vw, 50px);",
            "font-weight: 600;",
        ],
    );
    assert_rule_contains(
        screen,
        ".channel-tabs {",
        &[
            "height: 48px;",
            "box-shadow: inset 0 -1px 0 var(--readyourvid-outline);",
            "overflow-y: hidden;",
        ],
    );
    assert_rule_contains(
        screen,
        ".channel-tab {",
        &[
            "min-width: 48px;",
            "height: 48px;",
            "font-size: 16px;",
            "line-height: 22px;",
            "font-weight: 500;",
        ],
    );
    assert_rule_contains(
        screen,
        ".channel-tab.active {",
        &["color: var(--readyourvid-text);"],
    );
    assert_rule_contains(
        screen,
        ".channel-tab.active::after {",
        &["height: 3px;", "background: var(--readyourvid-text);"],
    );

    server.stop_and_assert_free();
}

fn video_meta_slice<'a>(body: &'a str, page: &str) -> &'a str {
    let marker = "<div class=\"video-meta\">";
    let start = body
        .find(marker)
        .unwrap_or_else(|| panic!("{page} must render `.video-meta`: {body}"));
    let end = body[start..]
        .find("</div>")
        .map(|offset| start + offset + "</div>".len())
        .unwrap_or_else(|| panic!("{page} `.video-meta` must close: {body}"));
    &body[start..end]
}

fn assert_android_settings_markup_and_bridge(body: &str, page: &str) {
    let button_markup = "<button type=\"button\" id=\"android-settings-button\" class=\"android-settings\" aria-label=\"Settings\" hidden>";
    assert_eq!(
        body.matches(button_markup).count(),
        1,
        "{page} must render exactly one hidden Android settings button: {body}"
    );
    let header = header_slice(body);
    assert!(
        header.contains(button_markup),
        "{page} Android settings button must sit inside the masthead header: {header}"
    );
    let session_position = header
        .find("id=\"session-total\"")
        .expect("masthead must keep session totals before the Android settings button");
    let button_position = header
        .find(button_markup)
        .expect("masthead must include the Android settings button");
    assert!(
        session_position < button_position,
        "{page} Android settings button must follow the session totals: {header}"
    );

    let button_start = body
        .find(button_markup)
        .expect("Android settings button markup present");
    let button_end = body[button_start..]
        .find("</button>")
        .map(|offset| button_start + offset + "</button>".len())
        .expect("Android settings button must close");
    let button = &body[button_start..button_end];
    for needle in [
        "<svg viewBox=\"0 0 24 24\" width=\"24\" height=\"24\" aria-hidden=\"true\" focusable=\"false\" fill=\"currentColor\">",
        "<path d=\"M19.14,12.94",
        "</svg>",
    ] {
        assert!(
            button.contains(needle),
            "{page} Android settings button is missing `{needle}`: {button}"
        );
    }

    let body_tag_start = body.find("<body").expect("page must render a body tag");
    let body_tag_end = body[body_tag_start..]
        .find('>')
        .map(|offset| body_tag_start + offset + 1)
        .expect("body tag must close");
    let body_tag = &body[body_tag_start..body_tag_end];
    assert!(
        !body_tag.contains("android-shell"),
        "{page} must not render the android-shell class by default: {body_tag}"
    );
    assert!(
        !body.contains("android-shell"),
        "{page} Android settings bridge must not add the android-shell class: {body}"
    );

    for needle in [
        "if (!window.ReadYourVidAndroid || typeof window.ReadYourVidAndroid.openSettings !== \"function\") {",
        "var button = document.getElementById(\"android-settings-button\");",
        "if (!button) {",
        "button.hidden = false;",
        "button.addEventListener(\"click\", function () {",
        "window.ReadYourVidAndroid.openSettings();",
    ] {
        assert!(
            body.contains(needle),
            "{page} Android settings bridge script is missing `{needle}`"
        );
    }

    let main_close = body.find("</main>").expect("page must close main");
    let loading_script = body
        .find("var overlay = document.getElementById(\"loading-overlay\");")
        .expect("page must keep the loading overlay script");
    let guard = body
        .find("if (!window.ReadYourVidAndroid || typeof window.ReadYourVidAndroid.openSettings !== \"function\") {")
        .expect("Android settings bridge guard present");
    let bridge = &body[guard..];
    let guard_return = bridge
        .find("return;")
        .expect("non-Android browsers must return before revealing Settings");
    let get_button = bridge
        .find("var button = document.getElementById(\"android-settings-button\");")
        .expect("Android settings button lookup present");
    let button_guard = bridge
        .find("if (!button) {")
        .expect("Android settings button presence guard present");
    let reveal = bridge
        .find("button.hidden = false;")
        .expect("Android settings button reveal present");
    let listener = bridge
        .find("button.addEventListener(\"click\", function () {")
        .expect("Android settings click listener present");
    let open_call = bridge
        .find("window.ReadYourVidAndroid.openSettings();")
        .expect("Android settings open call present");
    let body_close = body.rfind("</body>").expect("page must close body");
    assert!(
        main_close < loading_script
            && loading_script < guard
            && guard < body_close
            && guard_return < get_button
            && get_button < button_guard
            && button_guard < reveal
            && bridge[button_guard..reveal].contains("return;")
            && reveal < listener
            && listener < open_call,
        "{page} Android settings bridge must run at the end of the body, guard the missing bridge, then unhide the button and wire openSettings: {body}"
    );
}

#[tokio::test]
async fn mobile_styles_hide_session_and_tighten_spacing_without_changing_desktop() {
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), UNREACHABLE_LLM);
    let (status, body) = get_text(&server, "/").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let style = style_block(&body);
    let screen = screen_css(style);

    assert_rule_contains(screen, "header.site {", &["padding: 0 16px;", "gap: 16px;"]);
    assert_rule_contains(
        screen,
        "main {",
        &[
            "max-width: 1021px;",
            "margin: 0 auto;",
            "padding: 24px 16px 64px;",
        ],
    );
    assert_rule_contains(
        screen,
        ".index {",
        &[
            "max-width: 640px;",
            "margin: 0 auto;",
            "padding: 40px 0 32px;",
        ],
    );
    assert_rule_contains(
        screen,
        ".browse-head h1 {",
        &[
            "font-size: 24px;",
            "line-height: 32px;",
            "font-weight: 600;",
        ],
    );

    let mobile = css_block(screen, "@media (max-width: 560px) {");
    assert_rule_contains(mobile, "header.site {", &["padding: 0 12px;", "gap: 12px;"]);
    assert_rule_contains(mobile, ".session-total {", &["display: none;"]);
    assert_rule_contains(mobile, "main {", &["padding: 12px 16px 48px;"]);
    assert_rule_contains(mobile, ".index {", &["padding: 8px 0 24px;"]);
    assert_rule_contains(
        mobile,
        ".browse-head h1 {",
        &["font-size: 20px;", "line-height: 28px;"],
    );
    assert_rule_contains(
        mobile,
        ".video-grid {",
        &[
            "grid-template-columns: repeat(2, minmax(0, 1fr));",
            "gap: 12px;",
        ],
    );

    server.stop_and_assert_free();
}

#[tokio::test]
async fn android_settings_button_css_overrides_the_global_filled_button_and_stays_hidden() {
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), UNREACHABLE_LLM);
    let (status, body) = get_text(&server, "/").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let style = style_block(&body);
    let screen = screen_css(style);

    assert_rule_contains(
        screen,
        "button, .link-button, .link-secondary {",
        &["background: var(--readyourvid-inverted);", "height: 40px;"],
    );
    assert_rule_contains(
        screen,
        "button.android-settings {",
        &[
            "flex: 0 0 auto;",
            "display: inline-flex;",
            "width: 40px;",
            "height: 40px;",
            "min-height: 40px;",
            "padding: 0;",
            "color: var(--readyourvid-text);",
            "background: var(--readyourvid-additive);",
            "border: 0;",
            "border-radius: 50%;",
        ],
    );
    assert_rule_contains(
        screen,
        "button.android-settings:hover {",
        &[
            "color: var(--readyourvid-text);",
            "background: var(--readyourvid-mono-tonal-hover);",
        ],
    );
    assert_rule_contains(
        screen,
        "button.android-settings:active {",
        &["background: var(--readyourvid-tonal);"],
    );
    assert_rule_contains(
        screen,
        "button.android-settings svg {",
        &["display: block;", "width: 24px;", "height: 24px;"],
    );
    assert_rule_contains(screen, "[hidden] {", &["display: none !important;"]);
    assert!(
        body.contains(
            "<button type=\"button\" id=\"android-settings-button\" class=\"android-settings\" aria-label=\"Settings\" hidden>"
        ),
        "served HTML must keep the Android settings button hidden until the bridge script reveals it: {body}"
    );

    server.stop_and_assert_free();
}

#[tokio::test]
async fn card_metadata_is_inline_with_a_middle_dot_and_search_rows_keep_their_avatar() {
    let mut server = WebServer::start(&FakeYtDlp::new(VIDEO_ID), UNREACHABLE_LLM);
    let (status, body) = get_text(&server, "/").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let style = style_block(&body);
    let screen = screen_css(style);

    assert_rule_contains(
        screen,
        ".video-meta {",
        &["display: block;", "padding: 12px 0 0;", "min-width: 0;"],
    );
    assert_rule_contains(
        screen,
        ".video-title {",
        &["margin: 0 0 4px;", "font-size: 16px;", "line-height: 22px;"],
    );
    assert_rule_contains(
        screen,
        ".video-channel, .video-views {",
        &[
            "display: inline;",
            "margin: 0;",
            "font-size: 12px;",
            "line-height: 18px;",
            "font-weight: 400;",
        ],
    );
    assert_rule_contains(screen, ".video-views::before {", &["content: \" · \";"]);
    assert_rule_contains(screen, ".search-results .video-meta {", &["padding: 0;"]);
    let search_channel = css_block(screen, ".search-results .video-channel {");
    assert!(
        search_channel.contains("display: inline;"),
        "search result channel must render inline: {search_channel}"
    );
    assert!(
        !search_channel.contains("flex"),
        "search result channel must not use inline-flex layout: {search_channel}"
    );
    assert!(
        screen.contains(".search-results .video-views { display: inline; }"),
        "search result views must render inline: {screen}"
    );
    assert_rule_contains(
        screen,
        ".search-results .video-channel::before {",
        &[
            "content: \"\";",
            "display: inline-block;",
            "width: 24px;",
            "height: 24px;",
            "vertical-align: middle;",
            "margin-right: 8px;",
            "border-radius: 50%;",
            "background: var(--readyourvid-additive);",
        ],
    );
    let search_avatar = css_block(screen, ".search-results .video-channel::before {");
    assert!(
        !search_avatar.contains("flex"),
        "search result channel avatar must not rely on flex layout: {search_avatar}"
    );

    let narrow = css_block(screen, "@media (max-width: 800px) {");
    assert_rule_contains(
        narrow,
        ".search-results .video-meta {",
        &["padding: 12px 0 0;"],
    );
    assert_rule_contains(
        narrow,
        ".search-results .video-channel {",
        &["display: inline;"],
    );
    assert_rule_contains(
        narrow,
        ".search-results .video-channel::before {",
        &["display: none;"],
    );

    server.stop_and_assert_free();
}

#[tokio::test]
async fn served_card_pages_still_render_channel_and_views_metadata() {
    let mock = success_provider();
    let fake = FakeYtDlp {
        search_json: Some(
            json!({ "entries": [video_entry(VIDEO_ID, "Search row", "Search Channel")] })
                .to_string(),
        ),
        channel_json: Some(
            json!({
                "channel": "Feed Channel",
                "entries": [video_entry(VIDEO_ID, "Channel row", "Feed Channel")]
            })
            .to_string(),
        ),
        ..FakeYtDlp::new(VIDEO_ID)
    };
    let mut server = WebServer::start(&fake, &mock.url());

    for (page, path, title, channel) in [
        (
            "search",
            "/search?q=metadata".to_owned(),
            "Search row",
            "Search Channel",
        ),
        (
            "channel",
            format!("/channel/{CHANNEL_ID}"),
            "Channel row",
            "Feed Channel",
        ),
    ] {
        let (status, body) = get_text(&server, &path).await;
        assert_eq!(status, StatusCode::OK, "{page}: {body}");
        let meta = video_meta_slice(&body, page);
        let title_tag = format!("<h3 class=\"video-title\">{title}</h3>");
        let channel_tag = format!("<p class=\"video-channel\">{channel}</p>");
        let views_tag = "<p class=\"video-views\">10 views</p>";
        for needle in [
            "<div class=\"video-meta\">",
            title_tag.as_str(),
            channel_tag.as_str(),
            views_tag,
        ] {
            assert!(
                meta.contains(needle),
                "{page} video metadata is missing `{needle}`: {meta}"
            );
        }
        let title_position = meta
            .find(&title_tag)
            .expect("title tag must sit inside metadata");
        let channel_position = meta
            .find(&channel_tag)
            .expect("channel tag must sit inside metadata");
        let views_position = meta
            .find(views_tag)
            .expect("views tag must sit inside metadata");
        assert!(
            title_position < channel_position && channel_position < views_position,
            "{page} metadata must render title, channel, then views: {meta}"
        );
        assert!(
            !meta.contains('·'),
            "{page} metadata separator must come from CSS, not the card markup: {meta}"
        );
    }

    let (status, home) = get_text(&server, "/").await;
    assert_eq!(status, StatusCode::OK, "home: {home}");
    assert!(
        home.contains("Turn a video into an article") && home.contains("Followed channels"),
        "home must keep its browse shell while card metadata is restyled: {home}"
    );

    server.stop_and_assert_free();
}

#[tokio::test]
async fn every_served_page_exposes_the_hidden_android_settings_button_and_bridge_script() {
    let mock = success_provider();
    let fake = FakeYtDlp {
        search_json: Some(
            json!({ "entries": [video_entry(VIDEO_ID, "Search hit", "Search Channel")] })
                .to_string(),
        ),
        channel_json: Some(
            json!({
                "channel": "Channel Feed Title",
                "entries": [video_entry(VIDEO_ID, "Channel hit", "Channel Feed Title")]
            })
            .to_string(),
        ),
        ..FakeYtDlp::new(VIDEO_ID)
    };
    let mut server = WebServer::start(&fake, &mock.url());

    for (page, path) in [
        ("home", "/".to_owned()),
        ("search", "/search?q=rust+async".to_owned()),
        ("channel", format!("/channel/{CHANNEL_ID}")),
        ("prepare", format!("/prepare/{VIDEO_ID}")),
        ("article shell", format!("/article/{VIDEO_ID}?lang=en")),
    ] {
        let (status, body) = get_text(&server, &path).await;
        assert_eq!(status, StatusCode::OK, "{page}: {body}");
        assert_android_settings_markup_and_bridge(&body, page);
    }

    let (status, stream) =
        get_text(&server, &format!("/api/article/{VIDEO_ID}/stream?lang=en")).await;
    assert_eq!(status, StatusCode::OK, "{stream}");
    assert!(stream.contains("event: done"), "{stream}");

    let (status, cached) = get_text(&server, &format!("/article/{VIDEO_ID}?lang=en")).await;
    assert_eq!(status, StatusCode::OK, "{cached}");
    assert_android_settings_markup_and_bridge(&cached, "cached article");

    server.stop_and_assert_free();
}
