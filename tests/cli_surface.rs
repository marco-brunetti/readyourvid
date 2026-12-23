//! CLI surface: `--json` output, clap argument errors, and `--yt-dlp-arg` passthrough.
//!
//! Each case runs the real `readyourvid` binary as a child with its own `PATH`, `HOME`, and
//! `XDG_CACHE_HOME`, so the fake `yt-dlp` never leaks into another test.

mod common;

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

use common::{
    FakeYtDlp, TempDir, configure_llm, read_invocations, readyourvid_command, success_provider,
    write_executable,
};
use serde_json::Value;

const VIDEO_ID: &str = "testvideo03";

struct Sandbox {
    _temp: TempDir,
    bin_dir: PathBuf,
    home: PathBuf,
    cache: PathBuf,
    log: PathBuf,
}

impl Sandbox {
    fn new(fake: &FakeYtDlp) -> Self {
        let temp = TempDir::new("cli");
        let bin_dir = temp.path().join("bin");
        let home = temp.path().join("home");
        let cache = temp.path().join("cache");
        for dir in [&bin_dir, &home, &cache] {
            fs::create_dir_all(dir).expect("create fixture dir");
        }
        let log = temp.path().join("yt-dlp.log");
        write_executable(&bin_dir.join("yt-dlp"), &fake.script());
        Self {
            _temp: temp,
            bin_dir,
            home,
            cache,
            log,
        }
    }

    fn command(&self) -> Command {
        let mut command =
            readyourvid_command(&self.bin_dir, &self.home, &self.cache, self._temp.path());
        command.env("FAKE_YT_DLP_LOG", &self.log);
        command
    }

    fn invocations(&self) -> Vec<String> {
        read_invocations(&self.log)
    }
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn assert_before(line: &str, first: &str, second: &str) {
    let first_at = line
        .find(first)
        .unwrap_or_else(|| panic!("`{first}` missing"));
    let second_at = line
        .find(second)
        .unwrap_or_else(|| panic!("`{second}` missing"));
    assert!(
        first_at < second_at,
        "`{first}` must precede `{second}`: {line}"
    );
}

#[test]
fn json_output_carries_the_article_fields_structurally() {
    let fake = FakeYtDlp::new(VIDEO_ID);
    let sandbox = Sandbox::new(&fake);
    let server = success_provider();
    let mut command = sandbox.command();
    configure_llm(&mut command, &server.url());

    let output = command
        .arg(VIDEO_ID)
        .arg("--lang")
        .arg("en")
        .arg("--json")
        .output()
        .expect("run readyourvid binary");

    assert!(output.status.success(), "run failed: {}", stderr(&output));
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        !stdout.trim_start().starts_with("---"),
        "JSON must not carry front matter"
    );

    let value: Value = serde_json::from_str(&stdout).expect("stdout is JSON");
    assert_eq!(value["title"].as_str(), Some("Fake video"));
    assert_eq!(value["video_id"].as_str(), Some(VIDEO_ID));
    assert_eq!(value["language"].as_str(), Some("en"));
    assert_eq!(value["segmentation"].as_str(), Some("proposed"));
    assert_eq!(value["section_count"].as_u64(), Some(2));
    assert_eq!(value["sections"].as_array().map(Vec::len), Some(2));
    assert_eq!(value["summary"]["summary"].as_str(), Some("A summary."));
    assert_eq!(value["summary"]["key_points"][0].as_str(), Some("one"));
    assert_eq!(value["compression_band"]["min_words"].as_u64(), Some(120));
    assert_eq!(value["compression_band"]["max_words"].as_u64(), Some(400));
    assert!(
        value["url"]
            .as_str()
            .is_some_and(|url| url.contains(VIDEO_ID)),
        "url must carry the video id: {}",
        value["url"]
    );
    assert!(
        value["prompt_hash"]
            .as_str()
            .is_some_and(|hash| !hash.is_empty()),
        "prompt hash must be present"
    );
}

#[test]
fn a_missing_url_argument_exits_with_code_two() {
    let fake = FakeYtDlp::new(VIDEO_ID);
    let sandbox = Sandbox::new(&fake);

    let output = sandbox.command().output().expect("run readyourvid binary");

    assert_eq!(output.status.code(), Some(2), "clap usage errors exit 2");
    let message = stderr(&output);
    assert!(
        message.contains("required") || message.contains("Usage"),
        "unexpected clap message: {message}"
    );
}

#[test]
fn yt_dlp_arg_is_accepted_and_forwarded_before_the_url() {
    let fake = FakeYtDlp::new(VIDEO_ID);
    let sandbox = Sandbox::new(&fake);
    let server = success_provider();
    let mut command = sandbox.command();
    configure_llm(&mut command, &server.url());

    let output = command
        .arg(VIDEO_ID)
        .arg("--lang")
        .arg("en")
        .arg("--yt-dlp-arg=--cli-extra")
        .output()
        .expect("run readyourvid binary");

    assert!(output.status.success(), "run failed: {}", stderr(&output));
    let invocations = sandbox.invocations();
    assert_eq!(
        invocations.len(),
        2,
        "a cold run probes metadata then fetches captions: {invocations:?}"
    );
    assert!(
        !invocations[0].contains("--write-subs") && invocations[1].contains("--write-subs"),
        "the probe and caption fetch must be distinct phases: {invocations:?}"
    );
    for line in &invocations {
        assert_before(line, "--cli-extra", "watch?v=");
    }
}
