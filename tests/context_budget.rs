//! Decision 7: an over-budget transcript fails loudly, naming measured size and limit.
//!
//! The run happens in a child process with its own `HOME`, `XDG_CACHE_HOME`, and `PATH`, so the
//! parent environment is never touched.

mod common;

use std::fs;

use common::{
    FakeVtt, FakeYtDlp, TempDir, UNREACHABLE_LLM, read_invocations, readyourvid_command,
    write_executable, write_file,
};
use readyourvid::config::effective_context_budget;

const VIDEO_ID: &str = "testvideo03";
const BUDGET_TOKENS: u64 = 1_000;

#[test]
fn over_budget_transcript_reports_measured_tokens_and_limit() {
    let temp = TempDir::new("budget");
    let bin_dir = temp.path().join("bin");
    let home = temp.path().join("home");
    let cache = temp.path().join("cache");
    for dir in [&bin_dir, &home, &cache] {
        fs::create_dir_all(dir).expect("create fixture dir");
    }

    let fake = FakeYtDlp {
        vtt: FakeVtt::Huge,
        ..FakeYtDlp::new(VIDEO_ID)
    };
    write_executable(&bin_dir.join("yt-dlp"), &fake.script());

    let log = temp.path().join("yt-dlp.log");
    let count = temp.path().join("yt-dlp.count");
    write_file(
        &home.join(".readyourvid").join("config.toml"),
        &format!("context_budget_tokens = {BUDGET_TOKENS}\n"),
    );

    let output = readyourvid_command(&bin_dir, &home, &cache, temp.path())
        .env("FAKE_YT_DLP_LOG", &log)
        .env("FAKE_YT_DLP_COUNT", &count)
        .env("READYOURVID_LLM_BASE_URL", UNREACHABLE_LLM)
        .env("READYOURVID_LLM_MODEL", "test-model")
        .env("READYOURVID_LLM_API_KEY", "test-secret-key")
        .arg(VIDEO_ID)
        .arg("--lang")
        .arg("en")
        .output()
        .expect("run readyourvid binary");

    let message = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(!output.status.success(), "over-budget run must fail");
    assert!(
        message.contains("above the configured context budget of 1000"),
        "unexpected message: {message}"
    );
    assert!(
        message.contains("Use a shorter video"),
        "message must name the remedy: {message}"
    );

    let measured = measured_tokens(&message).expect("message must name the measured size");
    assert!(
        measured > BUDGET_TOKENS,
        "measured {measured} should exceed {BUDGET_TOKENS}"
    );

    let invocations = read_invocations(&log);
    assert_eq!(
        invocations.len(),
        2,
        "a cold language run probes metadata then fetches captions once: {invocations:?}"
    );
    assert!(
        !invocations[0].contains("--write-subs") && invocations[1].contains("--write-subs"),
        "the metadata probe and caption fetch must be distinct phases: {invocations:?}"
    );
}

fn measured_tokens(message: &str) -> Option<u64> {
    let rest = message.split("about ").nth(1)?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

#[test]
fn effective_budget_clamps_to_the_reported_context_minus_reserve() {
    assert_eq!(effective_context_budget(100_000, Some(64_000)), 62_000);
}

#[test]
fn effective_budget_keeps_a_lower_configured_value() {
    assert_eq!(effective_context_budget(10_000, Some(64_000)), 10_000);
}

#[test]
fn effective_budget_keeps_the_configured_value_when_no_context_is_reported() {
    assert_eq!(effective_context_budget(100_000, None), 100_000);
}

#[test]
fn effective_budget_ignores_a_window_smaller_than_the_reserve() {
    assert_eq!(effective_context_budget(100_000, Some(1_000)), 100_000);
}
