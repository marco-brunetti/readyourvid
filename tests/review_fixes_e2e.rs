//! End-to-end review fixes: invalid citation stripping and a single attempt count on section
//! failure. Each run uses a child `readyourvid`, a temp fake `yt-dlp`, and a loopback mock provider.

mod common;

use std::fs;
use std::path::PathBuf;
use std::process::Output;

use common::{
    FakeYtDlp, MockServer, TempDir, chat_completion, configure_llm, readyourvid_command,
    write_executable,
};

const VIDEO_ID: &str = "testvideo03";

struct Sandbox {
    _temp: TempDir,
    bin_dir: PathBuf,
    home: PathBuf,
    cache: PathBuf,
}

impl Sandbox {
    fn new() -> Self {
        Self::with_fake(&FakeYtDlp::new(VIDEO_ID))
    }

    fn with_fake(fake: &FakeYtDlp) -> Self {
        let temp = TempDir::new("review-e2e");
        let bin_dir = temp.path().join("bin");
        let home = temp.path().join("home");
        let cache = temp.path().join("cache");
        for dir in [&bin_dir, &home, &cache] {
            fs::create_dir_all(dir).expect("create fixture dir");
        }
        write_executable(&bin_dir.join("yt-dlp"), &fake.script());
        Self {
            _temp: temp,
            bin_dir,
            home,
            cache,
        }
    }

    fn run(&self, server: &MockServer, args: &[&str]) -> Output {
        let mut command =
            readyourvid_command(&self.bin_dir, &self.home, &self.cache, self._temp.path());
        configure_llm(&mut command, &server.url());
        command
            .args(args)
            .env("FAKE_YT_DLP_LOG", self._temp.path().join("yt-dlp.log"))
            .output()
            .expect("run readyourvid binary")
    }
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn structure_reply() -> (u16, String) {
    (
        200,
        chat_completion(r#"{"sections":[{"title":"A","start":0},{"title":"B","start":60}]}"#),
    )
}

fn summary_reply() -> (u16, String) {
    (
        200,
        chat_completion(r#"{"summary":"A summary.","key_points":["one"]}"#),
    )
}

fn invalid_proposal_reply() -> (u16, String) {
    (200, chat_completion("this is not a proposal"))
}

fn section_prose_reply() -> (u16, String) {
    (200, chat_completion("Grounded prose without citations."))
}

fn malformed_summary_reply() -> (u16, String) {
    (
        200,
        chat_completion(
            r#"{"summary":"Intro [bad](https://youtu.be/x?t=1m30s) end.","key_points":["Point [late](https://youtu.be/x?t=9999)."]}"#,
        ),
    )
}

#[test]
fn an_invalid_citation_link_is_stripped_with_a_warning() {
    let sandbox = Sandbox::new();
    let server = MockServer::start(|request| {
        let body = &request.body;
        if body.contains("You split a YouTube transcript") {
            structure_reply()
        } else if body.contains("You summarise a YouTube transcript") {
            summary_reply()
        } else {
            (
                200,
                chat_completion("See [minute mark](https://youtu.be/x?t=1m30s) for detail."),
            )
        }
    });

    let output = sandbox.run(&server, &[VIDEO_ID, "--lang", "en"]);

    assert!(output.status.success(), "run failed: {}", stderr(&output));
    assert!(
        stderr(&output).contains("stripped 1 invalid timestamp link(s)"),
        "missing invalid-link warning: {}",
        stderr(&output)
    );
    let rendered = stdout(&output);
    assert!(
        !rendered.contains("t=1m30s"),
        "invalid citation must not survive: {rendered}"
    );
    assert!(
        rendered.contains("minute mark"),
        "the label text must be kept: {rendered}"
    );
}

#[test]
fn summary_citations_are_sanitized_with_one_warning_each() {
    let sandbox = Sandbox::new();
    let server = MockServer::start(|request| {
        let body = &request.body;
        if body.contains("You split a YouTube transcript") {
            structure_reply()
        } else if body.contains("You summarise a YouTube transcript") {
            (
                200,
                chat_completion(
                    r#"{"summary":"Intro [bad](https://youtu.be/x?t=1m30s) end.","key_points":["Point [late](https://youtu.be/x?t=9999)."]}"#,
                ),
            )
        } else {
            (200, chat_completion("Grounded prose without citations."))
        }
    });

    let output = sandbox.run(&server, &[VIDEO_ID, "--lang", "en"]);

    assert!(output.status.success(), "run failed: {}", stderr(&output));
    let warnings = stderr(&output);
    assert_eq!(
        warnings.matches("stripped timestamp link").count(),
        2,
        "one warning per stripped summary link: {warnings}"
    );
    assert!(
        warnings.contains("from summary"),
        "malformed summary link must name `summary`: {warnings}"
    );
    assert!(
        warnings.contains("from key point 1"),
        "out-of-range key point link must name `key point 1`: {warnings}"
    );

    let rendered = stdout(&output);
    assert!(rendered.contains("Intro bad end."), "{rendered}");
    assert!(rendered.contains("- Point late."), "{rendered}");
    assert!(!rendered.contains("t=1m30s"), "{rendered}");
    assert!(!rendered.contains("t=9999"), "{rendered}");
}

#[test]
fn a_chaptered_fallback_warns_that_official_chapters_are_used() {
    let fake = FakeYtDlp {
        duration: 200,
        chapters: vec![(0.0, "Intro".to_owned()), (100.0, "Body".to_owned())],
        ..FakeYtDlp::new(VIDEO_ID)
    };
    let sandbox = Sandbox::with_fake(&fake);
    // Under `auto` a chaptered video skips the proposal, so force the call to exercise the
    // rejected-proposal fallback this test is about.
    fs::write(
        sandbox._temp.path().join("readyourvid.toml"),
        "propose_structure = \"always\"\n",
    )
    .expect("write config");
    let server = MockServer::start(|request| {
        let body = &request.body;
        if body.contains("You split a YouTube transcript") {
            invalid_proposal_reply()
        } else if body.contains("You summarise a YouTube transcript") {
            summary_reply()
        } else {
            section_prose_reply()
        }
    });

    let output = sandbox.run(&server, &[VIDEO_ID, "--lang", "en"]);

    assert!(output.status.success(), "run failed: {}", stderr(&output));
    assert!(
        stderr(&output).contains("Using the official chapters, one section per chapter."),
        "missing chaptered-fallback warning: {}",
        stderr(&output)
    );
    let rendered = stdout(&output);
    assert!(rendered.contains("segmentation: fallback"), "{rendered}");
    assert!(rendered.contains("## Intro"), "{rendered}");
    assert!(rendered.contains("## Body"), "{rendered}");
    assert!(
        server
            .requests()
            .iter()
            .any(|request| request.body.contains("You split a YouTube transcript")),
        "propose_structure = always must still ask the model"
    );
}

#[test]
fn auto_on_a_chaptered_video_uses_official_chapters_without_a_proposal() {
    let fake = FakeYtDlp {
        duration: 200,
        chapters: vec![(0.0, "Intro".to_owned()), (100.0, "Body".to_owned())],
        ..FakeYtDlp::new(VIDEO_ID)
    };
    let sandbox = Sandbox::with_fake(&fake);
    let server = MockServer::start(|request| {
        let body = &request.body;
        if body.contains("You summarise a YouTube transcript") {
            summary_reply()
        } else if body.contains("You rewrite one section") {
            section_prose_reply()
        } else {
            // A proposal here would be a regression, and the probe's empty GET lands here too.
            (500, "unexpected prompt".to_owned())
        }
    });

    let output = sandbox.run(&server, &[VIDEO_ID, "--lang", "en"]);

    assert!(output.status.success(), "run failed: {}", stderr(&output));
    let rendered = stdout(&output);
    assert!(rendered.contains("segmentation: official"), "{rendered}");
    assert!(rendered.contains("## Intro"), "{rendered}");
    assert!(rendered.contains("## Body"), "{rendered}");
    assert!(
        server
            .requests()
            .iter()
            .all(|request| !request.body.contains("You split a YouTube transcript")),
        "auto on a chaptered video must make no proposal request"
    );
}

#[test]
fn a_chapterless_fallback_warns_that_five_minute_windows_are_used() {
    let sandbox = Sandbox::new();
    let server = MockServer::start(|request| {
        let body = &request.body;
        if body.contains("You split a YouTube transcript") {
            invalid_proposal_reply()
        } else if body.contains("You summarise a YouTube transcript") {
            summary_reply()
        } else {
            section_prose_reply()
        }
    });

    let output = sandbox.run(&server, &[VIDEO_ID, "--lang", "en"]);

    assert!(output.status.success(), "run failed: {}", stderr(&output));
    assert!(
        stderr(&output).contains("Using five-minute windows."),
        "missing window-fallback warning: {}",
        stderr(&output)
    );
    let rendered = stdout(&output);
    assert!(rendered.contains("segmentation: fallback"), "{rendered}");
    assert!(rendered.contains("## Part 1"), "{rendered}");
}

#[test]
fn json_output_omits_sanitized_summary_citations() {
    let sandbox = Sandbox::new();
    let server = MockServer::start(|request| {
        let body = &request.body;
        if body.contains("You split a YouTube transcript") {
            structure_reply()
        } else if body.contains("You summarise a YouTube transcript") {
            malformed_summary_reply()
        } else {
            section_prose_reply()
        }
    });

    let output = sandbox.run(&server, &[VIDEO_ID, "--lang", "en", "--json"]);

    assert!(output.status.success(), "run failed: {}", stderr(&output));
    let rendered = stdout(&output);
    assert!(
        !rendered.contains("t=1m30s"),
        "malformed link leaked: {rendered}"
    );
    assert!(
        !rendered.contains("t=9999"),
        "out-of-range link leaked: {rendered}"
    );

    let value: serde_json::Value = serde_json::from_str(&rendered).expect("stdout is JSON");
    assert_eq!(value["summary"]["summary"].as_str(), Some("Intro bad end."));
    assert_eq!(
        value["summary"]["key_points"][0].as_str(),
        Some("Point late.")
    );
}

#[test]
fn a_section_failure_reports_one_attempt_count() {
    let sandbox = Sandbox::new();
    let server = MockServer::start(|request| {
        let body = &request.body;
        if body.contains("You split a YouTube transcript") {
            structure_reply()
        } else if body.contains("You summarise a YouTube transcript") {
            summary_reply()
        } else {
            (500, "boom".to_owned())
        }
    });

    let output = sandbox.run(&server, &[VIDEO_ID, "--lang", "en"]);

    assert!(
        !output.status.success(),
        "section failure must abort the run"
    );
    let message = stderr(&output);
    let lower = message.to_ascii_lowercase();
    // Sections now run concurrently, so either section may be the one that fails first.
    assert!(
        message.contains("section `A`") || message.contains("section `B`"),
        "message must name the failing section: {message}"
    );
    assert_eq!(
        message.matches("attempt").count(),
        2,
        "exactly two separately qualified attempt counts: {message}"
    );
    assert!(
        lower.contains("generation"),
        "the outer count must be labelled as a generation count: {message}"
    );
    assert!(
        lower.contains("provider"),
        "the inner count must be labelled as the provider's own retries: {message}"
    );
}
