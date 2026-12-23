//! Loading spinner/overlay, print stylesheet, Share as PDF lifecycle, and Android wiring.
//!
//! Template behavior is proven against real `readyourvid serve` HTML with isolated cwd/HOME/cache.
//! Android wiring is a static source check because there is no Android device in this harness.

mod common;

use common::{
    FakeYtDlp, UNREACHABLE_LLM, WebServer, send_text_with_retry, success_provider, write_file,
};
use reqwest::StatusCode;
use reqwest::redirect::Policy;
use serde_json::json;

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

fn write_followed_channel(server: &WebServer) {
    let channels = server.home().join(".readyourvid").join("channels.json");
    write_file(
        &channels,
        &json!([{ "id": CHANNEL_ID, "title": "Followed Channel" }]).to_string(),
    );
}

fn browse_fake() -> FakeYtDlp {
    FakeYtDlp {
        title: "Shared Layout Title".to_owned(),
        search_json: Some(
            json!({
                "entries": [{
                    "id": VIDEO_ID,
                    "title": "Search hit",
                    "channel": "Search Channel",
                    "duration": 60.0,
                    "view_count": 10
                }]
            })
            .to_string(),
        ),
        channel_json: Some(
            json!({
                "channel": "Followed Channel",
                "entries": [{
                    "id": VIDEO_ID,
                    "title": "Channel hit",
                    "channel": "Followed Channel",
                    "duration": 60.0,
                    "view_count": 10
                }]
            })
            .to_string(),
        ),
        ..FakeYtDlp::new(VIDEO_ID)
    }
}

fn assert_shared_loading_overlay(body: &str, page: &str) {
    for needle in [
        "<div id=\"loading-overlay\" class=\"loading-overlay\" role=\"status\" aria-live=\"polite\" hidden>",
        "<div class=\"loading-card\">",
        "<span class=\"spinner\" aria-hidden=\"true\"></span>",
        "<span id=\"loading-text\">Loading</span>",
        ".loading-overlay {",
        ".spinner {",
        "animation: spinner-rotate 0.8s linear infinite;",
        "@keyframes spinner-rotate { to { transform: rotate(360deg); } }",
        "var overlay = document.getElementById(\"loading-overlay\");",
        "var text = document.getElementById(\"loading-text\");",
        "var isActive = false;",
        "function showOverlay(message) {",
        "isActive = true;",
        "text.textContent = message || \"Loading\";",
        "overlay.hidden = false;",
        "function hideOverlay() {",
        "isActive = false;",
        "overlay.hidden = true;",
        "document.addEventListener(\"submit\", function (event) {",
        "if (isActive) {",
        "event.preventDefault();",
        "var form = event.target;",
        "showOverlay(form.getAttribute(\"data-loading\") || \"Loading\");",
        "document.addEventListener(\"click\", function (event) {",
        "event.defaultPrevented || event.button !== 0",
        "event.metaKey || event.ctrlKey || event.shiftKey || event.altKey",
        "event.target.closest(\"a[href]\")",
        "var label = link.getAttribute(\"data-loading\");",
        "var target = link.getAttribute(\"target\");",
        "target.toLowerCase() !== \"_self\"",
        "link.hasAttribute(\"download\")",
        "url = new URL(link.href, window.location.href);",
        "url.origin !== window.location.origin",
        "showOverlay(label);",
        "window.addEventListener(\"pageshow\", hideOverlay);",
    ] {
        assert!(
            body.contains(needle),
            "{page} is missing shared loading overlay piece `{needle}`"
        );
    }
    assert_eq!(
        body.matches("if (isActive) {").count(),
        2,
        "{page} must guard both duplicate submit and duplicate loading click while active"
    );
    let show_start = body
        .find("function showOverlay(message) {")
        .unwrap_or_else(|| panic!("{page} must define showOverlay"));
    let hide_start = body[show_start..]
        .find("function hideOverlay() {")
        .map(|offset| show_start + offset)
        .unwrap_or_else(|| panic!("{page} must define hideOverlay after showOverlay"));
    let show_body = &body[show_start..hide_start];
    let reveal = show_body
        .find("overlay.hidden = false;")
        .unwrap_or_else(|| panic!("{page} showOverlay must reveal the overlay: {show_body}"));
    let label = show_body
        .find("text.textContent = message || \"Loading\";")
        .unwrap_or_else(|| panic!("{page} showOverlay must set the label: {show_body}"));
    assert!(
        reveal < label,
        "{page} showOverlay must unhide the overlay before updating its label: {show_body}"
    );
}

fn print_stylesheet(body: &str) -> &str {
    let start = body
        .find("@media print {")
        .unwrap_or_else(|| panic!("missing print media block"));
    let end = body[start..]
        .find("</style>")
        .map(|offset| start + offset)
        .unwrap_or_else(|| panic!("missing style close after print block"));
    &body[start..end]
}

fn css_rule<'a>(css: &'a str, selector: &str) -> &'a str {
    let start = css
        .find(selector)
        .unwrap_or_else(|| panic!("missing print CSS rule `{selector}` in:\n{css}"));
    let end = css[start..]
        .find('}')
        .map(|offset| start + offset + 1)
        .unwrap_or_else(|| panic!("missing closing brace for print CSS rule `{selector}`"));
    &css[start..end]
}

fn assert_print_stylesheet(body: &str, page: &str) {
    let css = print_stylesheet(body);
    let page_rule = css_rule(css, "@page {");
    assert!(
        page_rule.contains("margin: 16mm;"),
        "{page} print pages must keep the 16mm margin: {page_rule}"
    );
    assert!(
        page_rule.contains("background: #fff;"),
        "{page} print page margins must be white: {page_rule}"
    );
    for needle in [
        ":root { color-scheme: light; }",
        "background: #fff !important;",
        "color: #111 !important;",
        "header.site, #loading-overlay, .article-toolbar, .actions, .progress, #progress,",
        "#status, .error, #error, #no-stream, noscript, button, form {",
        "display: none !important;",
        ".facts h1 { max-width: none; margin: 0 0 12pt; display: block; overflow: visible; -webkit-line-clamp: unset; }",
        ".facts dt:first-of-type, .facts dd:first-of-type { display: inline; }",
        "orphans: 3;",
        "widows: 3;",
    ] {
        assert!(
            css.contains(needle),
            "{page} print stylesheet is missing `{needle}`:\n{css}"
        );
    }

    let first_root = css.find(":root {").unwrap_or_else(|| {
        panic!("{page} print stylesheet must keep the color-scheme root: {css}")
    });
    let tokens_start = css[first_root + ":root {".len()..]
        .find(":root {")
        .map(|offset| first_root + ":root {".len() + offset)
        .unwrap_or_else(|| {
            panic!("{page} print stylesheet must reset theme tokens in a second :root block: {css}")
        });
    let tokens_open = css[tokens_start..]
        .find('{')
        .map(|offset| tokens_start + offset)
        .unwrap_or_else(|| panic!("{page} print token root has no opening brace: {css}"));
    let tokens_end = css[tokens_open..]
        .find('}')
        .map(|offset| tokens_open + offset + 1)
        .unwrap_or_else(|| panic!("{page} print token root has no closing brace: {css}"));
    let print_root = &css[tokens_start..tokens_end];
    for token in [
        "--readyourvid-bg: #fff;",
        "--readyourvid-text: #0f0f0f;",
        "--readyourvid-text-secondary: #606060;",
    ] {
        assert!(
            print_root.contains(token),
            "{page} print token root must reset `{token}` for dark-mode printing: {print_root}"
        );
    }

    let hidden_chrome = css_rule(
        css,
        ".channel-banner, .channel-avatar, .channel-tabs, .back-link {",
    );
    for selector in [
        ".channel-banner",
        ".channel-avatar",
        ".channel-tabs",
        ".back-link",
    ] {
        assert!(
            hidden_chrome.contains(selector),
            "{page} print hidden chrome is missing `{selector}`:\n{hidden_chrome}"
        );
    }
    assert!(
        hidden_chrome.contains("display: none !important;"),
        "{page} channel chrome must be hidden in print: {hidden_chrome}"
    );

    let hidden = css_rule(css, "header.site, #loading-overlay,");
    for selector in [
        "header.site",
        "#loading-overlay",
        ".article-toolbar",
        ".actions",
        ".progress",
        "#progress",
        "#status",
        ".error",
        "#error",
        "#no-stream",
        "noscript",
        "button",
        "form",
    ] {
        assert!(
            hidden.contains(selector),
            "{page} print hidden selector is missing `{selector}`:\n{hidden}"
        );
    }
    assert!(hidden.contains("display: none !important;"), "{hidden}");

    let facts_rows = css_rule(css, ".facts dt, .facts dd");
    assert!(
        facts_rows.contains("display: none;"),
        "non-first facts rows must be hidden in print: {facts_rows}"
    );
    let first_fact = css_rule(css, ".facts dt:first-of-type, .facts dd:first-of-type");
    assert!(
        first_fact.contains("display: inline;"),
        "the first fact row must stay visible in print: {first_fact}"
    );

    let prose = css_rule(css, ".prose, #summary");
    assert!(
        prose.contains("font-family: var(--readyourvid-font);"),
        "print prose must use the shared Roboto stack: {prose}"
    );
    assert!(
        prose.contains("color: #111 !important;"),
        "print prose must be dark: {prose}"
    );
    assert!(prose.contains("orphans: 3;"), "{prose}");
    assert!(prose.contains("widows: 3;"), "{prose}");

    let anchor = css_rule(css, "a {");
    assert!(anchor.contains("color: #111 !important;"), "{anchor}");
    assert!(
        anchor.contains("text-decoration: underline;"),
        "print links must stay underlined: {anchor}"
    );
    assert!(anchor.contains("text-decoration-color: #111;"), "{anchor}");

    let prose_links = css_rule(css, ".prose a, #summary a, .facts dd a {");
    assert!(
        prose_links.contains("color: #111 !important;"),
        "{prose_links}"
    );
    assert!(
        prose_links.contains("text-decoration-color: #111;"),
        "{prose_links}"
    );

    let section_anchor = css_rule(css, ".section h2 a {");
    assert!(
        section_anchor.contains("color: #111 !important;"),
        "section timestamp links must print black: {section_anchor}"
    );
    assert!(
        section_anchor.contains("text-decoration: underline;"),
        "section timestamp links must print underlined: {section_anchor}"
    );
    assert!(
        section_anchor.contains("text-decoration-color: #111;"),
        "{section_anchor}"
    );

    let block = css_rule(css, ".block {");
    assert!(block.contains("break-inside: avoid;"), "{block}");
    let block_heading = css_rule(css, ".block h2 {");
    assert!(
        block_heading.contains("break-after: avoid;"),
        "block headings must stay with their content: {block_heading}"
    );
    let section = css_rule(css, ".section {");
    assert!(
        section.contains("break-inside: auto;"),
        "sections should be allowed to break between lines: {section}"
    );
    let section_heading = css_rule(css, ".section h2 {");
    assert!(
        section_heading.contains("break-after: avoid;"),
        "section headings must stay with their prose: {section_heading}"
    );
    let key_point = css_rule(css, "#key-points li {");
    assert!(key_point.contains("break-inside: avoid;"), "{key_point}");

    let browse_layout = css_rule(css, "body.browse header.site, body.browse main {");
    assert!(
        browse_layout.contains("max-width: none;"),
        "browse print layout must drop the narrow max width: {browse_layout}"
    );
    let browse_main = css_rule(css, "body.browse main { margin: 0;");
    assert!(
        browse_main.contains("padding: 0;"),
        "browse print main must drop screen padding: {browse_main}"
    );

    let browse_cards = css_rule(css, ".video-card, .channel-item {");
    assert!(
        browse_cards.contains("color: #111 !important;"),
        "browse cards must print dark text: {browse_cards}"
    );
    assert!(
        browse_cards.contains("background: #fff !important;"),
        "browse cards must print on white: {browse_cards}"
    );
    assert!(
        browse_cards.contains("border-color: #b8b8b8 !important;"),
        "browse cards must print a light border: {browse_cards}"
    );

    let browse_text = css_rule(css, ".video-title, .video-channel, .video-views,");
    for selector in [
        ".video-title",
        ".video-channel",
        ".video-views",
        ".channel-item a",
        ".back-link",
        ".lede",
        ".empty",
        ".browse-head h1",
        ".hint",
        ".prepare-url a",
    ] {
        assert!(
            browse_text.contains(selector),
            "browse print text rule is missing `{selector}`: {browse_text}"
        );
    }
    assert!(
        browse_text.contains("color: #111 !important;"),
        "browse text must print dark: {browse_text}"
    );

    let video_title = css_rule(css, ".video-title {");
    for declaration in [
        "display: block;",
        "overflow: visible;",
        "-webkit-line-clamp: unset;",
    ] {
        assert!(
            video_title.contains(declaration),
            "print video titles must not be clamped (`{declaration}`): {video_title}"
        );
    }

    let thumb = css_rule(css, ".video-thumb {");
    assert!(
        thumb.contains("background: #fff !important;"),
        "video thumbnails must print on white: {thumb}"
    );

    let badge = css_rule(css, ".duration-badge {");
    assert!(
        badge.contains("color: #111 !important;"),
        "duration badges must print dark text: {badge}"
    );
    assert!(
        badge.contains("background: #fff !important;"),
        "duration badges must print on white: {badge}"
    );
    assert!(
        badge.contains("border: 1px solid #b8b8b8;"),
        "duration badges must print a light border: {badge}"
    );
}

#[tokio::test]
async fn every_page_renders_the_shared_loading_overlay_and_print_stylesheet() {
    let fake = browse_fake();
    let mock = success_provider();
    let mut server = WebServer::start(&fake, &mock.url());
    write_followed_channel(&server);

    for (page, path) in [
        ("home", "/".to_owned()),
        ("search", "/search?q=rust+async".to_owned()),
        ("channel", format!("/channel/{CHANNEL_ID}")),
        ("prepare", format!("/prepare/{VIDEO_ID}")),
        ("article shell", format!("/article/{VIDEO_ID}?lang=en")),
    ] {
        let (status, body) = get_text(&server, &path).await;
        assert_eq!(status, StatusCode::OK, "{page}: {body}");
        assert_shared_loading_overlay(&body, page);
        assert_print_stylesheet(&body, page);
        if matches!(page, "home" | "search" | "channel") {
            assert!(
                body.contains("<body class=\"browse\">"),
                "{page} must carry the browse body class for its print overrides: {body}"
            );
        }
    }

    let (status, stream_body) =
        get_text(&server, &format!("/api/article/{VIDEO_ID}/stream?lang=en")).await;
    assert_eq!(status, StatusCode::OK, "{stream_body}");
    assert!(stream_body.contains("event: done"), "{stream_body}");

    let (status, cached) = get_text(&server, &format!("/article/{VIDEO_ID}?lang=en")).await;
    assert_eq!(status, StatusCode::OK, "{cached}");
    assert!(
        !cached.contains("new EventSource"),
        "the generated article must be cached: {cached}"
    );
    assert_shared_loading_overlay(&cached, "cached article");
    assert_print_stylesheet(&cached, "cached article");
    server.stop_and_assert_free();
}

#[tokio::test]
async fn home_search_channel_and_card_wait_triggers_carry_expected_labels() {
    let fake = browse_fake();
    let mut server = WebServer::start(&fake, UNREACHABLE_LLM);
    write_followed_channel(&server);

    let (status, home) = get_text(&server, "/").await;
    assert_eq!(status, StatusCode::OK, "{home}");
    for needle in [
        "<form class=\"card search-form\" method=\"get\" action=\"/search\" data-loading=\"Searching YouTube\">",
        "<a href=\"/channel/UCsyntheticChannel000001\" data-loading=\"Loading channel\">Followed Channel</a>",
        "<form method=\"post\" action=\"/channels/UCsyntheticChannel000001/delete\" data-loading=\"Removing channel\">",
        "<form class=\"card\" method=\"post\" action=\"/channels\" data-loading=\"Adding channel\">",
        "<form class=\"card\" method=\"post\" action=\"/\" data-loading=\"Loading video\">",
    ] {
        assert!(home.contains(needle), "home missing `{needle}`:\n{home}");
    }

    let (status, search) = get_text(&server, "/search?q=rust+async").await;
    assert_eq!(status, StatusCode::OK, "{search}");
    assert!(
        search.contains(
            "<form class=\"card search-form\" method=\"get\" action=\"/search\" data-loading=\"Searching YouTube\">"
        ),
        "{search}"
    );
    let card = format!(
        "<a class=\"video-card\" href=\"/prepare/{VIDEO_ID}\" data-loading=\"Loading video\">"
    );
    assert!(search.contains(&card), "{search}");

    let (status, channel) = get_text(&server, &format!("/channel/{CHANNEL_ID}")).await;
    assert_eq!(status, StatusCode::OK, "{channel}");
    assert!(channel.contains(&card), "{channel}");
    server.stop_and_assert_free();
}

#[tokio::test]
async fn prepare_page_wait_triggers_carry_expected_labels() {
    {
        let fake = browse_fake();
        let mock = success_provider();
        let mut server = WebServer::start(&fake, &mock.url());

        let (status, body) = get_text(&server, &format!("/prepare/{VIDEO_ID}")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(
            body.contains(&format!(
                "<form class=\"card prepare-form\" method=\"get\" action=\"/article/{VIDEO_ID}\" data-loading=\"Preparing the article\">"
            )),
            "{body}"
        );
        server.stop_and_assert_free();
    }

    {
        let fake = FakeYtDlp {
            fail_first: 100,
            ..FakeYtDlp::new(VIDEO_ID)
        };
        let mock = success_provider();
        let mut server = WebServer::start(&fake, &mock.url());

        let (status, body) =
            get_text(&server, &format!("/prepare/{VIDEO_ID}?model=other-model")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(
            body.contains(&format!(
                "<a class=\"link-button\" href=\"/prepare/{VIDEO_ID}?model=other-model\" data-loading=\"Loading video\">Retry</a>"
            )),
            "{body}"
        );
        assert!(
            !body.contains("prepare-form")
                && !body.contains("name=\"lang\"")
                && !body.contains("<select"),
            "the prepare error state must not render the language form: {body}"
        );
        server.stop_and_assert_free();
    }
}

#[tokio::test]
async fn article_streaming_shell_renders_hidden_share_pdf_button_and_lifecycle() {
    let fake = FakeYtDlp::new(VIDEO_ID);
    let mut server = WebServer::start(&fake, UNREACHABLE_LLM);

    let (status, body) = get_text(&server, &format!("/article/{VIDEO_ID}?lang=en")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("<div class=\"article-toolbar\">"), "{body}");
    assert!(
        body.contains(
            "<button type=\"button\" id=\"share-pdf-button\" class=\"secondary\" hidden>Share as PDF</button>"
        ),
        "{body}"
    );
    assert!(
        body.contains("var shareButton = document.getElementById(\"share-pdf-button\");"),
        "{body}"
    );

    let done_start = body
        .find("source.addEventListener(\"done\"")
        .expect("shell must listen for done");
    let error_start = body[done_start..]
        .find("source.addEventListener(\"error\"")
        .map(|offset| done_start + offset)
        .expect("error listener follows done");
    let reset_start = body
        .find("function resetStreamingState()")
        .expect("shell must define resetStreamingState");
    assert!(
        done_start < error_start && error_start < reset_start,
        "done, error, and reset must appear in order"
    );

    let done_body = &body[done_start..error_start];
    let complete = done_body
        .find("completeProgress();")
        .expect("done must complete progress");
    let reveal = done_body
        .find("shareButton.hidden = false;")
        .expect("done must reveal Share as PDF");
    let done_close = done_body
        .find("source.close();")
        .expect("done must close the stream");
    assert!(
        complete < reveal && reveal < done_close,
        "Share as PDF must reveal after completion and before the stream closes: {done_body}"
    );

    let error_body = &body[error_start..reset_start];
    let hide_on_error = error_body
        .find("shareButton.hidden = true;")
        .expect("error must hide Share as PDF");
    let error_close = error_body
        .find("source.close();")
        .expect("error must close the stream");
    assert!(
        hide_on_error < error_close,
        "error must hide Share as PDF before closing: {error_body}"
    );

    let reset_end = body[reset_start..]
        .find("retryButton.addEventListener(")
        .map(|offset| reset_start + offset)
        .unwrap_or(body.len());
    let reset_body = &body[reset_start..reset_end];
    assert!(
        reset_body.contains("shareButton.hidden = true;"),
        "retry reset must hide Share as PDF: {reset_body}"
    );

    let standalone = &body[body
        .find("</article>")
        .expect("article page must close the article element")..];
    for needle in [
        "var button = document.getElementById(\"share-pdf-button\");",
        "button.addEventListener(\"click\", function () {",
        "var heading = document.querySelector(\"#article h1\");",
        "var title = heading ? heading.textContent.trim() : \"\";",
        "if (window.ReadYourVidAndroid && typeof window.ReadYourVidAndroid.sharePdf === \"function\") {",
        "window.ReadYourVidAndroid.sharePdf(title);",
        "return;",
        "window.print();",
    ] {
        assert!(
            standalone.contains(needle),
            "standalone Share as PDF handler is missing `{needle}`:\n{standalone}"
        );
    }
    let bridge_call = standalone
        .find("window.ReadYourVidAndroid.sharePdf(title);")
        .expect("bridge call present");
    let print_fallback = standalone
        .find("window.print();")
        .expect("print fallback present");
    assert!(
        bridge_call < print_fallback,
        "the Android bridge check must run before the window.print fallback:\n{standalone}"
    );
    server.stop_and_assert_free();
}

#[tokio::test]
async fn cached_article_renders_visible_share_pdf_button_and_keeps_handler() {
    let fake = FakeYtDlp::new(VIDEO_ID);
    let mock = success_provider();
    let mut server = WebServer::start(&fake, &mock.url());

    let (status, stream_body) = get_text(&server, &format!("/api/article/{VIDEO_ID}/stream")).await;
    assert_eq!(status, StatusCode::OK, "{stream_body}");
    assert!(stream_body.contains("event: done"), "{stream_body}");

    let (status, cached) = get_text(&server, &format!("/article/{VIDEO_ID}")).await;
    assert_eq!(status, StatusCode::OK, "{cached}");
    assert!(
        !cached.contains("new EventSource"),
        "the article must be served from cache: {cached}"
    );
    assert!(
        cached.contains(
            "<button type=\"button\" id=\"share-pdf-button\" class=\"secondary\">Share as PDF</button>"
        ),
        "cached article must show Share as PDF immediately: {cached}"
    );
    assert!(
        !cached.contains(
            "<button type=\"button\" id=\"share-pdf-button\" class=\"secondary\" hidden>Share as PDF</button>"
        ),
        "cached article Share as PDF must not be hidden: {cached}"
    );
    assert!(
        cached.contains("var button = document.getElementById(\"share-pdf-button\");"),
        "{cached}"
    );
    assert!(cached.contains("window.ReadYourVidAndroid"), "{cached}");
    assert!(cached.contains("sharePdf(title)"), "{cached}");
    assert!(cached.contains("window.print();"), "{cached}");
    server.stop_and_assert_free();
}

#[test]
fn android_native_loading_and_print_bridge_are_wired() {
    let activity = include_str!("../android/app/src/main/java/com/readyourvid/app/MainActivity.kt");
    let layout = include_str!("../android/app/src/main/res/layout/activity_main.xml");
    let strings = include_str!("../android/app/src/main/res/values/strings.xml");

    for needle in [
        "addJavascriptInterface(PageBridge(), \"ReadYourVidAndroid\")",
        "@JavascriptInterface",
        "private inner class PageBridge",
        "fun sharePdf(title: String?)",
        "runOnUiThread { printCurrentPage(title) }",
        "PrintManager",
        "isEmbeddedServerUrl(Uri.parse(url))",
        "isLoopbackUrl(url)",
        "webView.visibility != View.VISIBLE",
        "onPageFinished",
        "onReceivedError",
        "isForMainFrame",
        "showWebLoading",
        "hideWebLoading",
        "loadingHandler.postDelayed(",
        "LOADING_DELAY_MS",
        "statusSpinner",
        "statusSpinner.visibility = if (showProgress) View.VISIBLE else View.GONE",
        "statusSpinner.visibility = View.GONE",
    ] {
        assert!(
            activity.contains(needle),
            "MainActivity.kt is missing Android loading/print wiring `{needle}`"
        );
    }

    let print_start = activity
        .find("private fun printCurrentPage")
        .expect("MainActivity.kt must define printCurrentPage");
    let open_external_start = activity[print_start..]
        .find("private fun openExternal")
        .map(|offset| print_start + offset)
        .expect("openExternal must follow printCurrentPage");
    let print_body = &activity[print_start..open_external_start];
    assert!(
        activity.contains("private var isPrinting: Boolean = false"),
        "MainActivity.kt must track whether a print job is in progress"
    );
    let printing_guard = print_body
        .find("if (isPrinting)")
        .expect("printing must refuse a second print job while one is active");
    let visibility_check = print_body
        .find("if (isFinishing || isDestroyed || webView.visibility != View.VISIBLE)")
        .expect("printing must check lifecycle and visibility");
    assert!(
        printing_guard < visibility_check
            && print_body[printing_guard..visibility_check].contains("return"),
        "the isPrinting guard must return before any other print work: {print_body}"
    );
    assert!(
        print_body.contains("if (!isEmbeddedServerUrl(Uri.parse(url)))"),
        "printing must only accept the embedded server URL: {print_body}"
    );
    assert!(
        !print_body.contains("isLoopbackUrl"),
        "printing must not accept any loopback host or port: {print_body}"
    );

    let save_background = print_body
        .find("val previousBackground = webView.background")
        .expect("printing must save the WebView background");
    let white_background = print_body
        .find("webView.setBackgroundColor(Color.WHITE)")
        .expect("printing must temporarily make the WebView background white");
    let print_manager = print_body
        .find("getSystemService(Context.PRINT_SERVICE) as? PrintManager")
        .expect("printing must resolve the PrintManager");
    let mark_printing = print_body
        .find("isPrinting = true")
        .expect("printing must mark the print job active once PrintManager is available");
    let try_start = print_body
        .find("try {")
        .expect("printing must guard background changes and adapter creation in a try block");
    let adapter_start = print_body
        .find("BackgroundRestoringPrintAdapter(")
        .expect("printing must wrap the print adapter so it restores the background");
    assert!(
        print_manager < save_background,
        "printing must resolve PrintManager before saving the background: {print_body}"
    );
    assert!(
        save_background < try_start,
        "printing must save the previous background before entering the try block so a save failure leaves isPrinting false: {print_body}"
    );
    assert!(
        try_start < mark_printing && mark_printing < white_background,
        "printing must mark itself active inside the try block before changing the background: {print_body}"
    );
    assert!(
        save_background < white_background,
        "printing must save the previous background before changing it: {print_body}"
    );
    assert!(
        mark_printing < adapter_start && white_background < adapter_start,
        "printing must set isPrinting and the white background before the adapter is created: {print_body}"
    );
    assert!(
        print_body[adapter_start..].contains("webView.createPrintDocumentAdapter(jobName)"),
        "the wrapper must delegate to the WebView print adapter: {print_body}"
    );
    assert!(
        print_body[adapter_start..].contains("previousBackground"),
        "the wrapper must receive the saved background: {print_body}"
    );
    let print_call = print_body
        .find("printManager.print(")
        .expect("printing must call printManager.print");
    let print_line = print_body[print_call..].lines().next().unwrap_or_default();
    assert!(
        print_call > adapter_start && print_line.contains("adapter"),
        "printManager.print must receive the wrapper adapter: {print_body}"
    );
    assert!(
        !print_line.contains("createPrintDocumentAdapter"),
        "printManager.print must not receive the raw WebView adapter: {print_line}"
    );
    let print_catch = print_body
        .find("catch (error: RuntimeException)")
        .expect("printing must handle adapter creation/print failures");
    let print_catch_body = &print_body[print_catch..];
    let clear_printing = print_catch_body
        .find("isPrinting = false")
        .expect("a RuntimeException from adapter creation or print must clear isPrinting");
    let restore_background = print_catch_body
        .find("webView.background = previousBackground")
        .expect("a RuntimeException from adapter creation or print must restore the background");
    let rethrow = print_catch_body
        .find("throw error")
        .expect("the RuntimeException must still be reported after restoring");
    assert!(
        clear_printing < rethrow && restore_background < rethrow,
        "printing must restore state before rethrowing a RuntimeException: {print_catch_body}"
    );

    let adapter_start = activity
        .find("private inner class BackgroundRestoringPrintAdapter")
        .expect("MainActivity.kt must define BackgroundRestoringPrintAdapter");
    let bridge_start = activity[adapter_start..]
        .find("private inner class PageBridge")
        .map(|offset| adapter_start + offset)
        .expect("PageBridge must follow BackgroundRestoringPrintAdapter");
    let adapter_body = &activity[adapter_start..bridge_start];
    assert!(
        adapter_body.contains("delegate: PrintDocumentAdapter"),
        "the wrapper must hold the delegate adapter: {adapter_body}"
    );
    assert!(
        adapter_body.contains("previousBackground: Drawable?"),
        "the wrapper must hold the saved background: {adapter_body}"
    );
    for needle in [
        "override fun onStart()",
        "override fun onLayout(",
        "override fun onWrite(",
        "override fun onFinish()",
    ] {
        assert!(
            adapter_body.contains(needle),
            "BackgroundRestoringPrintAdapter must override `{needle}`: {adapter_body}"
        );
    }
    for needle in [
        "delegate.onStart()",
        "delegate.onLayout(",
        "delegate.onWrite(",
        "delegate.onFinish()",
    ] {
        assert!(
            adapter_body.contains(needle),
            "BackgroundRestoringPrintAdapter must forward `{needle}`: {adapter_body}"
        );
    }
    let restore_helper = adapter_body
        .find("private fun restorePrintBackground()")
        .expect("the adapter must share one restorePrintBackground helper");
    let restore_helper_body = &adapter_body[restore_helper..];
    assert!(
        restore_helper_body.contains("webView.background = previousBackground")
            && restore_helper_body.contains("isPrinting = false"),
        "restorePrintBackground must restore the background and clear isPrinting: {restore_helper_body}"
    );

    let on_start = adapter_body
        .find("override fun onStart()")
        .expect("adapter onStart override present");
    let on_layout = adapter_body
        .find("override fun onLayout(")
        .expect("adapter onLayout override present");
    let on_write = adapter_body
        .find("override fun onWrite(")
        .expect("adapter onWrite override present");
    let on_finish = adapter_body
        .find("override fun onFinish()")
        .expect("adapter onFinish override present");

    let on_start_body = &adapter_body[on_start..on_layout];
    assert!(
        on_start_body.contains("catch (error: RuntimeException)"),
        "adapter onStart must catch RuntimeException: {on_start_body}"
    );
    assert!(
        on_start_body.contains("restorePrintBackground()") && on_start_body.contains("throw error"),
        "adapter onStart must restore the print background and rethrow: {on_start_body}"
    );

    let on_layout_body = &adapter_body[on_layout..on_write];
    assert!(
        on_layout_body.contains("catch (error: RuntimeException)"),
        "adapter onLayout must catch RuntimeException: {on_layout_body}"
    );
    assert!(
        on_layout_body.contains("restorePrintBackground()")
            && on_layout_body.contains("throw error"),
        "adapter onLayout must restore the print background and rethrow: {on_layout_body}"
    );

    let on_write_body = &adapter_body[on_write..on_finish];
    assert!(
        on_write_body.contains("catch (error: RuntimeException)"),
        "adapter onWrite must catch RuntimeException: {on_write_body}"
    );
    assert!(
        on_write_body.contains("restorePrintBackground()") && on_write_body.contains("throw error"),
        "adapter onWrite must restore the print background and rethrow: {on_write_body}"
    );

    let on_finish_body = &adapter_body[on_finish..restore_helper];
    let restore = on_finish_body
        .find("restorePrintBackground()")
        .expect("adapter onFinish must restore the print background");
    let finish_delegate = on_finish_body
        .find("delegate.onFinish()")
        .expect("adapter onFinish must forward to the delegate");
    assert!(
        restore < finish_delegate,
        "the previous background must be restored before the delegate finishes: {on_finish_body}"
    );

    let embedded_start = activity
        .find("private fun isEmbeddedServerUrl")
        .expect("MainActivity.kt must define isEmbeddedServerUrl");
    let loopback_start = activity[embedded_start..]
        .find("private fun isLoopbackUrl")
        .map(|offset| embedded_start + offset)
        .expect("isLoopbackUrl must follow isEmbeddedServerUrl");
    let embedded_body = &activity[embedded_start..loopback_start];
    for needle in [
        "if (serverPort <= 0)",
        "scheme == \"http\"",
        "host == \"127.0.0.1\"",
        "uri.port == serverPort",
    ] {
        assert!(
            embedded_body.contains(needle),
            "isEmbeddedServerUrl must require `{needle}`: {embedded_body}"
        );
    }

    let navigation_start = activity
        .find("override fun shouldOverrideUrlLoading")
        .expect("MainActivity.kt must override shouldOverrideUrlLoading");
    let page_finished_start = activity[navigation_start..]
        .find("override fun onPageFinished")
        .map(|offset| navigation_start + offset)
        .expect("onPageFinished must follow shouldOverrideUrlLoading");
    let navigation_body = &activity[navigation_start..page_finished_start];
    assert!(
        navigation_body.contains("if (isLoopbackUrl(url))"),
        "navigation must keep accepting loopback URLs: {navigation_body}"
    );

    for needle in [
        "android:id=\"@+id/statusSpinner\"",
        "android:id=\"@+id/webLoading\"",
        "android:id=\"@+id/webLoadingText\"",
        "android:text=\"@string/loading\"",
    ] {
        assert!(
            layout.contains(needle),
            "activity_main.xml is missing `{needle}`"
        );
    }
    assert!(
        layout.matches("android:indeterminate=\"true\"").count() >= 2,
        "activity_main.xml must declare indeterminate progress for both spinners:\n{layout}"
    );

    for needle in [
        "<string name=\"loading\">Loading</string>",
        "<string name=\"loading_video\">Loading video</string>",
        "<string name=\"print_job_name\">Read Your Vid article</string>",
    ] {
        assert!(
            strings.contains(needle),
            "strings.xml is missing `{needle}`"
        );
    }
}
