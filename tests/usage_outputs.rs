//! Cost estimation, partial-run honesty, and CLI output of tokens and cost.

mod common;

use std::fs;
use std::process::Output;

use common::{FakeYtDlp, TempDir, readyourvid_command, usage_provider, write_executable};
use serde_json::json;

const VIDEO_ID: &str = "testvideo03";
const NO_CATALOGUE: &str = r#"{"data":[]}"#;
const PRICED_CATALOGUE: &str = r#"{"data":[{"id":"test-model","name":"Test Model","cost":{"text":{"input":{"price":1.0},"output":{"price":2.0}}}}]}"#;

struct CliEnv {
    _temp: TempDir,
    bin_dir: std::path::PathBuf,
    home: std::path::PathBuf,
    cache: std::path::PathBuf,
    cwd: std::path::PathBuf,
}

impl CliEnv {
    fn new() -> Self {
        let temp = TempDir::new("usage-cli");
        let bin_dir = temp.path().join("bin");
        let home = temp.path().join("home");
        let cache = temp.path().join("cache");
        let cwd = temp.path().join("cwd");
        for dir in [&bin_dir, &home, &cache, &cwd] {
            fs::create_dir_all(dir).expect("create cli fixture dir");
        }
        write_executable(&bin_dir.join("yt-dlp"), &FakeYtDlp::new(VIDEO_ID).script());
        Self {
            _temp: temp,
            bin_dir,
            home,
            cache,
            cwd,
        }
    }

    fn run(&self, llm_url: &str, extra: &[&str]) -> Output {
        readyourvid_command(&self.bin_dir, &self.home, &self.cache, &self.cwd)
            .env("READYOURVID_LLM_BASE_URL", llm_url)
            .env("READYOURVID_LLM_MODEL", "test-model")
            .env("READYOURVID_LLM_API_KEY", "test-secret-key")
            .arg(VIDEO_ID)
            .arg("--lang")
            .arg("en")
            .args(extra)
            .output()
            .expect("run readyourvid binary")
    }
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn last_line(text: &str) -> &str {
    text.lines()
        .rfind(|line| !line.trim().is_empty())
        .unwrap_or("")
}

#[test]
fn cli_output_and_finish_line_report_tokens_and_known_cost() {
    let env = CliEnv::new();
    let mock = usage_provider(
        NO_CATALOGUE.to_owned(),
        |_| json!({ "prompt_tokens": 100, "completion_tokens": 20, "cost": 0.005 }),
    );

    let output = env.run(&mock.url(), &[]);

    assert!(output.status.success(), "run failed: {}", stderr(&output));
    let article = stdout(&output);
    assert!(article.contains("tokens: 480"), "{article}");
    assert!(article.contains("cost_usd: \"0.0200\""), "{article}");

    let errors = stderr(&output);
    let finish = last_line(&errors);
    assert!(finish.contains("480 tokens"), "{finish}");
    assert!(finish.contains("$0.0200"), "{finish}");
    assert!(
        errors.contains("readyourvid: section 1/2: A (")
            && errors.contains("readyourvid: section 2/2: B ("),
        "timing lines must stay: {errors}"
    );
}

#[test]
fn cli_finish_line_omits_cost_when_no_price_is_known() {
    let env = CliEnv::new();
    let mock = usage_provider(
        NO_CATALOGUE.to_owned(),
        |_| json!({ "prompt_tokens": 100, "completion_tokens": 20 }),
    );

    let output = env.run(&mock.url(), &[]);

    assert!(output.status.success(), "run failed: {}", stderr(&output));
    let article = stdout(&output);
    assert!(article.contains("tokens: 480"), "{article}");
    assert!(!article.contains("cost_usd"), "{article}");

    let errors = stderr(&output);
    let finish = last_line(&errors);
    assert!(finish.contains("480 tokens"), "{finish}");
    assert!(
        !finish.contains('$'),
        "unknown cost must not be shown: {finish}"
    );
    assert!(
        errors.contains("readyourvid: section 1/2:"),
        "timing lines must stay: {errors}"
    );
}

#[test]
fn catalogue_prices_estimate_cost_when_the_provider_omits_it() {
    let env = CliEnv::new();
    let mock = usage_provider(
        PRICED_CATALOGUE.to_owned(),
        |_| json!({ "prompt_tokens": 1000, "completion_tokens": 100 }),
    );

    let output = env.run(&mock.url(), &[]);

    assert!(output.status.success(), "run failed: {}", stderr(&output));
    let article = stdout(&output);
    // Four completions: 4000 prompt + 400 completion at $1/$2 per million = $0.0048.
    assert!(article.contains("tokens: 4400"), "{article}");
    assert!(article.contains("cost_usd: \"0.0048\""), "{article}");
    let errors = stderr(&output);
    let finish = last_line(&errors);
    assert!(finish.contains("4,400 tokens"), "{finish}");
    assert!(finish.contains("$0.0048"), "{finish}");
}

#[test]
fn one_unpriced_call_leaves_the_whole_article_cost_unknown() {
    let env = CliEnv::new();
    let mock = usage_provider(NO_CATALOGUE.to_owned(), |body| {
        if body.contains("You split a YouTube transcript") {
            json!({ "prompt_tokens": 10, "completion_tokens": 5, "cost": 0.01 })
        } else {
            json!({ "prompt_tokens": 10, "completion_tokens": 5 })
        }
    });

    let output = env.run(&mock.url(), &[]);

    assert!(output.status.success(), "run failed: {}", stderr(&output));
    let article = stdout(&output);
    assert!(article.contains("tokens: 60"), "{article}");
    assert!(
        !article.contains("cost_usd"),
        "a partial total must not be shown: {article}"
    );
    let errors = stderr(&output);
    let finish = last_line(&errors);
    assert!(
        !finish.contains('$'),
        "unknown cost must not be shown: {finish}"
    );
}
