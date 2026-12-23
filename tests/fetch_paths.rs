//! `youtube::fetch` non-happy paths, driven through the real `readyourvid` binary with a fake `yt-dlp`.
//!
//! Every child process gets its own `PATH`, `HOME`, `XDG_CACHE_HOME`, and fake-script log files,
//! so no test mutates the parent process environment or sees another test's script.

mod common;

use std::path::PathBuf;
use std::process::{Command, Output};

use common::{
    FakeCaptions, FakeVtt, FakeYtDlp, MockServer, TempDir, UNREACHABLE_LLM, configure_llm,
    read_invocations, readyourvid_command, success_provider, write_executable, write_file,
};
use serde_json::Value;

const VIDEO_ID: &str = "testvideo03";

struct Fixture {
    _temp: TempDir,
    bin_dir: PathBuf,
    home: PathBuf,
    cache: PathBuf,
    log: PathBuf,
    count: PathBuf,
}

impl Fixture {
    fn new(fake: &FakeYtDlp) -> Self {
        let temp = TempDir::new("fetch");
        let bin_dir = temp.path().join("bin");
        let home = temp.path().join("home");
        let cache = temp.path().join("cache");
        for dir in [&bin_dir, &home, &cache] {
            std::fs::create_dir_all(dir).expect("create fixture dir");
        }
        let log = temp.path().join("yt-dlp.log");
        let count = temp.path().join("yt-dlp.count");
        write_executable(&bin_dir.join("yt-dlp"), &fake.script());
        Self {
            _temp: temp,
            bin_dir,
            home,
            cache,
            log,
            count,
        }
    }

    fn command(&self) -> Command {
        let mut command =
            readyourvid_command(&self.bin_dir, &self.home, &self.cache, self._temp.path());
        // The CLI loads config before fetching; failure-path tests never reach the provider, but
        // they still need a syntactically valid config.
        command
            .env("FAKE_YT_DLP_LOG", &self.log)
            .env("FAKE_YT_DLP_COUNT", &self.count)
            .env("READYOURVID_LLM_BASE_URL", UNREACHABLE_LLM)
            .env("READYOURVID_LLM_MODEL", "test-model")
            .env("READYOURVID_LLM_API_KEY", "test-secret-key");
        command
    }

    fn invocations(&self) -> Vec<String> {
        read_invocations(&self.log)
    }

    /// The counter file the fake increments on every invocation.
    fn invocation_count(&self) -> u32 {
        std::fs::read_to_string(&self.count)
            .expect("read the invocation counter")
            .trim()
            .parse()
            .expect("parse the invocation counter")
    }

    fn video_cache_dir(&self) -> PathBuf {
        self.cache.join("readyourvid").join(VIDEO_ID)
    }

    fn seed_cache(&self, fake: &FakeYtDlp, with_vtt: bool) {
        let directory = self.video_cache_dir();
        write_file(&directory.join("info.json"), &fake.info_json());
        if with_vtt {
            write_file(&directory.join("en.vtt"), &fake.vtt());
        }
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command()
            .args(args)
            .output()
            .expect("run readyourvid binary")
    }
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn assert_invocation_phase(line: &str, expect_write_subs: bool) {
    let has_write_subs = line.contains("--write-subs");
    assert_eq!(
        has_write_subs, expect_write_subs,
        "unexpected invocation phase: {line}"
    );
}

#[test]
fn cold_run_probes_metadata_then_fetches_captions() {
    let fake = FakeYtDlp::new(VIDEO_ID);
    let fixture = Fixture::new(&fake);
    let server = success_provider();
    let mut command = fixture.command();
    configure_llm(&mut command, &server.url());

    let output = command.arg(VIDEO_ID).output().expect("run readyourvid");

    assert!(output.status.success(), "run failed: {}", stderr(&output));
    let invocations = fixture.invocations();
    assert_eq!(invocations.len(), 2, "invocations: {invocations:?}");
    assert_invocation_phase(&invocations[0], false);
    assert_invocation_phase(&invocations[1], true);
}

#[test]
fn cached_info_skips_the_metadata_probe() {
    let fake = FakeYtDlp::new(VIDEO_ID);
    let fixture = Fixture::new(&fake);
    fixture.seed_cache(&fake, false);
    let server = success_provider();
    let mut command = fixture.command();
    configure_llm(&mut command, &server.url());

    let output = command.arg(VIDEO_ID).output().expect("run readyourvid");

    assert!(output.status.success(), "run failed: {}", stderr(&output));
    let invocations = fixture.invocations();
    assert_eq!(invocations.len(), 1, "invocations: {invocations:?}");
    assert_invocation_phase(&invocations[0], true);
}

#[test]
fn cached_info_and_vtt_skip_yt_dlp_entirely() {
    let fake = FakeYtDlp::new(VIDEO_ID);
    let fixture = Fixture::new(&fake);
    fixture.seed_cache(&fake, true);
    let server = success_provider();
    let mut command = fixture.command();
    configure_llm(&mut command, &server.url());

    let output = command.arg(VIDEO_ID).output().expect("run readyourvid");

    assert!(output.status.success(), "run failed: {}", stderr(&output));
    assert!(
        fixture.invocations().is_empty(),
        "cache hit must not call yt-dlp"
    );
}

#[test]
fn refresh_bypasses_the_cache() {
    let fake = FakeYtDlp::new(VIDEO_ID);
    let fixture = Fixture::new(&fake);
    fixture.seed_cache(&fake, true);
    let server = success_provider();
    let mut command = fixture.command();
    configure_llm(&mut command, &server.url());

    let output = command
        .arg(VIDEO_ID)
        .arg("--refresh")
        .output()
        .expect("run readyourvid");

    assert!(output.status.success(), "run failed: {}", stderr(&output));
    let invocations = fixture.invocations();
    assert_eq!(
        invocations.len(),
        2,
        "refresh must refetch: {invocations:?}"
    );
    assert_invocation_phase(&invocations[0], false);
    assert_invocation_phase(&invocations[1], true);
}

#[test]
fn video_id_mismatch_names_both_ids() {
    let mut fake = FakeYtDlp::new(VIDEO_ID);
    fake.reply_id = "aaaaaaaaaaa".to_owned();
    let fixture = Fixture::new(&fake);

    let output = fixture.run(&[VIDEO_ID, "--lang", "en"]);

    assert!(!output.status.success(), "mismatch must fail");
    let message = stderr(&output);
    assert!(
        message.contains("returned video `aaaaaaaaaaa`")
            && message.contains("`testvideo03` was requested"),
        "unexpected message: {message}"
    );
}

#[test]
fn no_caption_tracks_and_discarded_captions_have_distinct_causes() {
    let absent = FakeYtDlp {
        captions: FakeCaptions::Absent,
        vtt: FakeVtt::Omitted,
        ..FakeYtDlp::new(VIDEO_ID)
    };
    let absent_fixture = Fixture::new(&absent);
    let absent_output = absent_fixture.run(&[VIDEO_ID, "--lang", "en"]);
    let absent_message = stderr(&absent_output);
    assert!(!absent_output.status.success(), "absent captions must fail");
    assert!(
        absent_message.contains("lists no caption tracks"),
        "unexpected no-tracks message: {absent_message}"
    );

    let discarded = FakeYtDlp {
        captions: FakeCaptions::Present,
        vtt: FakeVtt::Omitted,
        ..FakeYtDlp::new(VIDEO_ID)
    };
    let discarded_fixture = Fixture::new(&discarded);
    let discarded_output = discarded_fixture.run(&[VIDEO_ID, "--lang", "en"]);
    let discarded_message = stderr(&discarded_output);
    assert!(
        !discarded_output.status.success(),
        "discarded captions must fail"
    );
    assert!(
        discarded_message.contains("discarded")
            && discarded_message.contains("PO Token")
            && discarded_message.contains("1 caption track"),
        "unexpected discarded message: {discarded_message}"
    );

    assert_ne!(
        absent_message, discarded_message,
        "the two causes must not share a message"
    );
}

#[test]
fn a_failed_caption_run_is_retried_once() {
    let fake = FakeYtDlp {
        fail_first: 1,
        ..FakeYtDlp::new(VIDEO_ID)
    };
    let fixture = Fixture::new(&fake);
    fixture.seed_cache(&fake, false);
    let server = success_provider();
    let mut command = fixture.command();
    configure_llm(&mut command, &server.url());

    let output = command
        .arg(VIDEO_ID)
        .arg("--lang")
        .arg("en")
        .output()
        .expect("run readyourvid");

    assert!(
        output.status.success(),
        "retry should recover: {}",
        stderr(&output)
    );
    let invocations = fixture.invocations();
    assert_eq!(
        invocations.len(),
        2,
        "one failure plus one success must be logged"
    );
    for line in &invocations {
        assert_invocation_phase(line, true);
    }
}

#[test]
fn exhausted_retries_name_the_attempt_count() {
    let fake = FakeYtDlp {
        fail_first: 999,
        ..FakeYtDlp::new(VIDEO_ID)
    };
    let fixture = Fixture::new(&fake);

    let output = fixture.run(&[VIDEO_ID, "--lang", "en"]);

    assert!(!output.status.success(), "exhaustion must fail");
    let message = stderr(&output);
    assert!(
        message.contains("failed after 2 attempt(s)"),
        "unexpected exhaustion message: {message}"
    );
    assert_eq!(fixture.invocations().len(), 2);
}

#[test]
fn a_caption_file_in_another_language_is_not_used() {
    let fake = FakeYtDlp {
        vtt_language: "de".to_owned(),
        ..FakeYtDlp::new(VIDEO_ID)
    };
    let fixture = Fixture::new(&fake);

    let output = fixture.run(&[VIDEO_ID, "--lang", "en"]);

    assert!(
        !output.status.success(),
        "a mismatched caption file must not be parsed as `en`"
    );
    let message = stderr(&output);
    assert!(
        message.contains("discarded") && message.contains("1 caption track"),
        "unexpected message: {message}"
    );
}

/// A fake that always fails with `stderr_text`, with cached metadata so the caption fetch is the
/// only invocation. Returns the finished child and its invocation count.
fn failing_caption_run(stderr_text: &str) -> (Output, u32) {
    let fake = FakeYtDlp {
        fail_first: 999,
        stderr: Some(stderr_text.to_owned()),
        ..FakeYtDlp::new(VIDEO_ID)
    };
    let fixture = Fixture::new(&fake);
    fixture.seed_cache(&fake, false);
    let output = fixture.run(&[VIDEO_ID, "--lang", "en"]);
    let count = fixture.invocation_count();
    (output, count)
}

fn assert_rate_limited(stderr_text: &str) {
    let (output, count) = failing_caption_run(stderr_text);
    let message = stderr(&output);
    assert!(!output.status.success(), "a rate limit must fail the run");
    assert!(
        message.contains("rate limiting") && message.contains("HTTP 429"),
        "unexpected rate-limit message: {message}"
    );
    assert_eq!(count, 1, "a rate limit must not be retried: {message}");
}

fn assert_unavailable(stderr_text: &str) {
    let (output, count) = failing_caption_run(stderr_text);
    let message = stderr(&output);
    assert!(
        !output.status.success(),
        "an unavailable video must fail the run"
    );
    assert!(
        message.contains("the video is unavailable"),
        "unexpected unavailable message: {message}"
    );
    assert_eq!(
        count, 1,
        "an unavailable video must not be retried: {message}"
    );
}

#[test]
fn rate_limited_caption_fetch_is_reported_and_not_retried() {
    assert_rate_limited(
        "ERROR: Unable to download video subtitles for 'en': HTTP Error 429: Too Many Requests",
    );
}

#[test]
fn bare_429_too_many_requests_is_a_rate_limit() {
    assert_rate_limited("ERROR: fetching captions failed: 429 Too Many Requests");
}

#[test]
fn rate_limit_markers_match_case_insensitively() {
    assert_rate_limited("ERROR: HTTP ERROR 429: TOO MANY REQUESTS");
}

#[test]
fn this_video_is_unavailable_is_reported_without_retry() {
    assert_unavailable("ERROR: [youtube] testvideo03: This video is unavailable");
}

#[test]
fn private_video_is_reported_without_retry() {
    assert_unavailable(
        "ERROR: [youtube] testvideo03: Private video. Sign in if you've been granted access",
    );
}

#[test]
fn video_unavailable_is_reported_without_retry() {
    assert_unavailable("ERROR: [youtube] testvideo03: Video unavailable");
}

#[test]
fn removed_video_is_reported_without_retry() {
    assert_unavailable("ERROR: [youtube] testvideo03: This video has been removed by the uploader");
}

#[test]
fn age_restricted_video_is_reported_without_retry() {
    assert_unavailable("ERROR: [youtube] testvideo03: This video is age-restricted");
}

#[test]
fn unavailable_markers_match_case_insensitively() {
    assert_unavailable("ERROR: [youtube] testvideo03: PRIVATE VIDEO");
}

#[test]
fn generic_failure_retries_twice_and_keeps_stderr_in_the_cli() {
    const MARKER: &str = "TRANSIENT-NETWORK-ERROR: connection reset by peer";
    let (output, count) = failing_caption_run(&format!("ERROR: {MARKER}"));
    let message = stderr(&output);
    assert!(
        !output.status.success(),
        "a generic failure must fail the run"
    );
    assert!(
        message.contains("failed after 2 attempt(s)"),
        "unexpected generic message: {message}"
    );
    assert!(
        message.contains(MARKER),
        "the CLI must keep the stderr tail: {message}"
    );
    assert_eq!(count, 2, "a generic failure must retry once: {message}");
}

#[test]
fn false_positive_words_are_not_classified_as_unavailable() {
    for word in ["message", "storage"] {
        let (output, count) = failing_caption_run(&format!("ERROR: {word} could not be parsed"));
        let message = stderr(&output);
        assert!(
            !message.contains("the video is unavailable"),
            "`{word}` must stay generic: {message}"
        );
        assert!(
            message.contains("failed after 2 attempt(s)"),
            "`{word}` must keep retrying: {message}"
        );
        assert_eq!(count, 2, "`{word}` must keep retrying: {message}");
    }
}

#[test]
fn removed_from_cache_stays_generic_and_retries() {
    let (output, count) = failing_caption_run("ERROR: entry removed from cache");
    let message = stderr(&output);
    assert!(
        !output.status.success(),
        "a generic failure must fail the run"
    );
    assert!(
        !message.contains("the video is unavailable"),
        "a bare `removed` marker must not mean an unavailable video: {message}"
    );
    assert!(
        message.contains("failed after 2 attempt(s)"),
        "a bare `removed` marker must keep retrying: {message}"
    );
    assert_eq!(count, 2, "a generic failure must retry once: {message}");
}

#[test]
fn extra_yt_dlp_args_reach_the_argv_before_the_url() {
    let fake = FakeYtDlp::new(VIDEO_ID);
    let fixture = Fixture::new(&fake);
    let server = success_provider();
    let mut command = fixture.command();
    configure_llm(&mut command, &server.url());

    let output = command
        .arg(VIDEO_ID)
        .arg("--lang")
        .arg("en")
        .arg("--yt-dlp-arg=--fake-extra")
        .output()
        .expect("run readyourvid");

    assert!(output.status.success(), "run failed: {}", stderr(&output));
    let invocations = fixture.invocations();
    assert_eq!(
        invocations.len(),
        2,
        "a cold run probes metadata then fetches captions: {invocations:?}"
    );
    assert_invocation_phase(&invocations[0], false);
    assert_invocation_phase(&invocations[1], true);
    for line in &invocations {
        let extra = line.find("--fake-extra").expect("extra arg present");
        let url = line.find("watch?v=").expect("url present");
        assert!(extra < url, "extra arg must precede the URL: {line}");
    }
}

fn translation_fake() -> FakeYtDlp {
    FakeYtDlp {
        automatic_captions: Some(serde_json::json!({
            "en-orig": [{ "ext": "vtt", "url": "http://example.invalid/en-orig", "name": "English (Original)" }],
            "fr": [{ "ext": "vtt", "url": "http://example.invalid/fr" }]
        })),
        vtt_language: "en-orig".to_owned(),
        ..FakeYtDlp::new(VIDEO_ID)
    }
}

fn prompt_contents(mock: &MockServer) -> Vec<String> {
    mock.requests()
        .into_iter()
        .filter(|request| request.is_chat_completion())
        .map(|request| {
            let body: Value =
                serde_json::from_str(&request.body).expect("chat request body is JSON");
            body["messages"][0]["content"]
                .as_str()
                .expect("chat request carries a user prompt")
                .to_owned()
        })
        .collect()
}

fn assert_translation_prompts(mock: &MockServer, language: &str) {
    let prompts = prompt_contents(mock);
    assert_eq!(
        prompts.len(),
        4,
        "one generation must make a proposal, a summary, and two section requests"
    );
    let expected = format!("ARTICLE LANGUAGE: {language}");
    for prompt in &prompts {
        assert!(
            prompt.lines().any(|line| line == expected.as_str()),
            "prompt must name `{expected}`:\n{prompt}"
        );
        assert!(
            !prompt.lines().any(|line| {
                line.starts_with("ARTICLE LANGUAGE: ") && line != expected.as_str()
            }),
            "prompt must carry only the output language:\n{prompt}"
        );
    }
    assert!(
        prompts
            .iter()
            .any(|prompt| prompt.contains("You split a YouTube transcript")),
        "one prompt must propose the structure"
    );
    assert!(
        prompts
            .iter()
            .any(|prompt| prompt.contains("You summarise a YouTube transcript")),
        "one prompt must write the summary"
    );
    assert_eq!(
        prompts
            .iter()
            .filter(|prompt| prompt.contains("You rewrite one section"))
            .count(),
        2,
        "two prompts must write sections"
    );
}

#[test]
fn cached_translation_skips_the_metadata_probe_and_fetches_the_base_caption() {
    let fake = translation_fake();
    let fixture = Fixture::new(&fake);
    fixture.seed_cache(&fake, false);
    let mock = success_provider();
    let mut command = fixture.command();
    configure_llm(&mut command, &mock.url());

    let output = command
        .arg(VIDEO_ID)
        .arg("--lang")
        .arg("fr")
        .arg("--json")
        .output()
        .expect("run readyourvid");

    assert!(output.status.success(), "run failed: {}", stderr(&output));
    let invocations = fixture.invocations();
    assert_eq!(
        invocations.len(),
        1,
        "cached metadata must skip the probe: {invocations:?}"
    );
    assert_invocation_phase(&invocations[0], true);
    assert!(
        invocations[0].contains("--sub-langs en-orig"),
        "translation must fetch the base original caption: {invocations:?}"
    );
    assert!(
        !invocations[0].contains("--sub-langs fr"),
        "YouTube auto-translated captions must not be requested: {invocations:?}"
    );
    assert!(
        invocations[0].contains("--extractor-args youtube:lang=fr"),
        "metadata uses the destination language tag: {invocations:?}"
    );

    let directory = fixture.video_cache_dir();
    assert!(
        directory.join("en-orig.vtt").is_file(),
        "the base caption VTT must be cached under its caption code"
    );
    assert!(
        !directory.join("fr.vtt").exists(),
        "the destination language must not be downloaded as a VTT"
    );
    let info_lang = std::fs::read_to_string(directory.join("info.lang"))
        .expect("cold destination translation must write info.lang");
    assert_eq!(
        info_lang, "fr",
        "info.lang must hold the mapped metadata language tag"
    );

    let value: Value = serde_json::from_slice(&output.stdout).expect("json output");
    assert_eq!(value["language"], "fr");
    assert_translation_prompts(&mock, "fr");
}

#[test]
fn cached_base_transcript_serves_a_translation_without_any_yt_dlp_call() {
    let fake = translation_fake();
    let fixture = Fixture::new(&fake);
    let directory = fixture.video_cache_dir();
    write_file(&directory.join("info.json"), &fake.info_json());
    write_file(&directory.join("en-orig.vtt"), &fake.vtt());
    let mock = success_provider();
    let mut command = fixture.command();
    configure_llm(&mut command, &mock.url());

    let output = command
        .arg(VIDEO_ID)
        .arg("--lang")
        .arg("fr")
        .arg("--json")
        .output()
        .expect("run readyourvid");

    assert!(output.status.success(), "run failed: {}", stderr(&output));
    assert!(
        fixture.invocations().is_empty(),
        "cached info and base VTT must skip all yt-dlp calls: {:?}",
        fixture.invocations()
    );
    let value: Value = serde_json::from_slice(&output.stdout).expect("json output");
    assert_eq!(value["language"], "fr");
    assert!(!directory.join("fr.vtt").exists());
    assert!(!directory.join("fr-orig.vtt").exists());
    assert_translation_prompts(&mock, "fr");
}

fn assert_title_lines(prompts: &[String], expected: &str) {
    let title_lines: Vec<String> = prompts
        .iter()
        .flat_map(|prompt| prompt.lines())
        .filter(|line| line.starts_with("VIDEO TITLE: "))
        .map(str::to_owned)
        .collect();
    let expected_line = format!("VIDEO TITLE: {expected}");
    assert_eq!(
        title_lines.len(),
        2,
        "proposal and summary prompts must each carry the video title: {title_lines:?}"
    );
    for line in &title_lines {
        assert_eq!(line, &expected_line, "unexpected title line");
    }
}

#[test]
fn cached_metadata_with_empty_info_language_keeps_the_default_title() {
    const DEFAULT_TITLE: &str = "Fake video";
    let fake = FakeYtDlp::new(VIDEO_ID);
    let fixture = Fixture::new(&fake);
    let directory = fixture.video_cache_dir();
    write_file(&directory.join("info.json"), &fake.info_json());
    write_file(&directory.join("info.lang"), "");
    write_file(&directory.join("en.vtt"), &fake.vtt());
    let mock = success_provider();
    let mut command = fixture.command();
    configure_llm(&mut command, &mock.url());

    let output = command
        .arg(VIDEO_ID)
        .arg("--json")
        .output()
        .expect("run readyourvid");

    assert!(output.status.success(), "run failed: {}", stderr(&output));
    assert!(
        fixture.invocations().is_empty(),
        "cached info, empty sidecar, and base VTT must skip all yt-dlp calls: {:?}",
        fixture.invocations()
    );
    let fallback = format!("YouTube video {VIDEO_ID}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !stdout.contains(&fallback),
        "an explicit empty sidecar must keep the default title instead of falling back: {stdout}"
    );
    let value: Value = serde_json::from_slice(&output.stdout).expect("json output");
    assert_eq!(value["title"], DEFAULT_TITLE);
    let prompts = prompt_contents(&mock);
    assert_eq!(
        prompts.len(),
        4,
        "one generation makes a proposal, a summary, and two section requests"
    );
    assert_title_lines(&prompts, DEFAULT_TITLE);
    for prompt in &prompts {
        assert!(
            !prompt.contains(&fallback),
            "an explicit empty sidecar must not fall back to the generic title:\n{prompt}"
        );
    }
}

#[test]
fn cached_metadata_with_matching_info_language_keeps_the_cached_title() {
    const LOCALIZED_TITLE: &str = "Cached Localized Title";
    let fake = FakeYtDlp {
        title: LOCALIZED_TITLE.to_owned(),
        ..translation_fake()
    };
    let fixture = Fixture::new(&fake);
    let directory = fixture.video_cache_dir();
    write_file(&directory.join("info.json"), &fake.info_json());
    write_file(&directory.join("info.lang"), "fr");
    write_file(&directory.join("en-orig.vtt"), &fake.vtt());
    let mock = success_provider();
    let mut command = fixture.command();
    configure_llm(&mut command, &mock.url());

    let output = command
        .arg(VIDEO_ID)
        .arg("--lang")
        .arg("fr")
        .arg("--json")
        .output()
        .expect("run readyourvid");

    assert!(output.status.success(), "run failed: {}", stderr(&output));
    assert!(
        fixture.invocations().is_empty(),
        "cached info, matching sidecar, and base VTT must skip all yt-dlp calls: {:?}",
        fixture.invocations()
    );
    let value: Value = serde_json::from_slice(&output.stdout).expect("json output");
    assert_eq!(value["title"], LOCALIZED_TITLE);
    assert_eq!(value["language"], "fr");
    let prompts = prompt_contents(&mock);
    assert_translation_prompts(&mock, "fr");
    assert_title_lines(&prompts, LOCALIZED_TITLE);
    let fallback = format!("YouTube video {VIDEO_ID}");
    for prompt in &prompts {
        assert!(
            !prompt.contains(&fallback),
            "a matching sidecar must not fall back to the generic title:\n{prompt}"
        );
    }
}

#[test]
fn cached_metadata_without_info_language_discards_the_cached_title() {
    const LOCALIZED_TITLE: &str = "Stale Localized Title";
    let fake = FakeYtDlp {
        title: LOCALIZED_TITLE.to_owned(),
        ..translation_fake()
    };
    let fixture = Fixture::new(&fake);
    let directory = fixture.video_cache_dir();
    write_file(&directory.join("info.json"), &fake.info_json());
    write_file(&directory.join("en-orig.vtt"), &fake.vtt());
    let mock = success_provider();
    let mut command = fixture.command();
    configure_llm(&mut command, &mock.url());

    let output = command
        .arg(VIDEO_ID)
        .arg("--lang")
        .arg("fr")
        .arg("--json")
        .output()
        .expect("run readyourvid");

    assert!(output.status.success(), "run failed: {}", stderr(&output));
    assert!(
        fixture.invocations().is_empty(),
        "cached info and base VTT must skip all yt-dlp calls: {:?}",
        fixture.invocations()
    );
    let fallback = format!("YouTube video {VIDEO_ID}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !stdout.contains(LOCALIZED_TITLE),
        "a missing sidecar must not emit the cached localized title: {stdout}"
    );
    let value: Value = serde_json::from_slice(&output.stdout).expect("json output");
    assert_eq!(
        value["title"], fallback,
        "a missing sidecar must fall back to the generic title"
    );
    let prompts = prompt_contents(&mock);
    assert_translation_prompts(&mock, "fr");
    assert_title_lines(&prompts, &fallback);
    for prompt in &prompts {
        assert!(
            !prompt.contains(LOCALIZED_TITLE),
            "a missing sidecar must not reuse the cached localized title:\n{prompt}"
        );
    }
}

#[test]
fn cached_metadata_with_mismatched_info_language_discards_the_cached_title() {
    const LOCALIZED_TITLE: &str = "Stale Localized Title";
    let fake = FakeYtDlp {
        title: LOCALIZED_TITLE.to_owned(),
        ..translation_fake()
    };
    let fixture = Fixture::new(&fake);
    let directory = fixture.video_cache_dir();
    write_file(&directory.join("info.json"), &fake.info_json());
    write_file(&directory.join("info.lang"), "de");
    write_file(&directory.join("en-orig.vtt"), &fake.vtt());
    let mock = success_provider();
    let mut command = fixture.command();
    configure_llm(&mut command, &mock.url());

    let output = command
        .arg(VIDEO_ID)
        .arg("--lang")
        .arg("fr")
        .arg("--json")
        .output()
        .expect("run readyourvid");

    assert!(output.status.success(), "run failed: {}", stderr(&output));
    assert!(
        fixture.invocations().is_empty(),
        "cached info and base VTT must skip all yt-dlp calls: {:?}",
        fixture.invocations()
    );
    let fallback = format!("YouTube video {VIDEO_ID}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !stdout.contains(LOCALIZED_TITLE),
        "a mismatched sidecar must not emit the cached localized title: {stdout}"
    );
    let value: Value = serde_json::from_slice(&output.stdout).expect("json output");
    assert_eq!(
        value["title"], fallback,
        "a mismatched sidecar must fall back to the generic title"
    );
    let prompts = prompt_contents(&mock);
    assert_translation_prompts(&mock, "fr");
    assert_title_lines(&prompts, &fallback);
    for prompt in &prompts {
        assert!(
            !prompt.contains(LOCALIZED_TITLE),
            "a mismatched sidecar must not reuse the cached localized title:\n{prompt}"
        );
    }
}
