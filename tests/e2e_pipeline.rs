//! One offline end-to-end run: fake `yt-dlp` on PATH plus a mock LLM provider.
//!
//! Proves the pipeline order from decision 16 (proposal, then summary, then one call per
//! section), that a twice-rejected proposal degrades to `segmentation: fallback`, and that the
//! child process exits clean on a synthetic caption track.

mod common;

use std::fs;
use std::process::Command;

use common::{MockServer, TempDir, chat_completion};

const VIDEO_ID: &str = "testvideo03";

const FAKE_YT_DLP: &str = r#"#!/bin/sh
cat <<'JSON'
{"id":"__ID__","title":"A test video","duration":700,"chapters":null,"subtitles":{"en":[{"ext":"vtt","url":"http://example.invalid/c"}]},"automatic_captions":{},"formats":[]}
JSON
{
  printf 'WEBVTT\n\n'
  i=0
  while [ "$i" -lt 700 ]; do
    mm=$((i / 60))
    ss=$((i % 60))
    end=$((i + 10))
    emm=$((end / 60))
    ess=$((end % 60))
    printf '00:%02d:%02d.000 --> 00:%02d:%02d.000\nline at %d seconds\n\n' "$mm" "$ss" "$emm" "$ess" "$i"
    i=$((i + 10))
  done
} > __ID__.en.vtt
"#;

fn classify(body: &str) -> &'static str {
    if body.contains("You split a YouTube transcript") {
        "chapters"
    } else if body.contains("You summarise a YouTube transcript") {
        "summary"
    } else if body.contains("You rewrite one section") {
        "section"
    } else {
        "unknown"
    }
}

#[cfg(unix)]
#[test]
fn offline_pipeline_orders_calls_and_falls_back_when_the_proposal_is_rejected() {
    use std::os::unix::fs::PermissionsExt;

    let temp = TempDir::new("e2e");
    let bin_dir = temp.path().join("bin");
    let home = temp.path().join("home");
    let cache = temp.path().join("cache");
    fs::create_dir_all(&bin_dir).expect("bin dir");
    fs::create_dir_all(&home).expect("home dir");
    fs::create_dir_all(&cache).expect("cache dir");

    let script_path = bin_dir.join("yt-dlp");
    fs::write(&script_path, FAKE_YT_DLP.replace("__ID__", VIDEO_ID)).expect("write fake yt-dlp");
    let mut permissions = fs::metadata(&script_path)
        .expect("script metadata")
        .permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&script_path, permissions).expect("make fake yt-dlp executable");

    let server = MockServer::start(|request| match classify(&request.body) {
        "chapters" => (200, chat_completion("this is not a valid proposal")),
        "summary" => (
            200,
            chat_completion("{\"summary\":\"A summary.\",\"key_points\":[\"one\"]}"),
        ),
        "section" => (200, chat_completion("Grounded prose without citations.")),
        _ => (500, "unexpected prompt".to_owned()),
    });

    let path_env = format!(
        "{}:{}",
        bin_dir.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let output = Command::new(env!("CARGO_BIN_EXE_readyourvid"))
        .current_dir(temp.path())
        .arg(VIDEO_ID)
        .arg("--lang")
        .arg("en")
        .env("HOME", &home)
        .env("XDG_CACHE_HOME", &cache)
        .env("PATH", path_env)
        .env("READYOURVID_LLM_BASE_URL", server.url())
        .env("READYOURVID_LLM_MODEL", "test-model")
        .env("READYOURVID_LLM_API_KEY", "test-secret-key")
        .output()
        .expect("run readyourvid binary");

    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        output.status.success(),
        "readyourvid failed: {stderr}\nstdout:\n{stdout}"
    );

    // The rejected proposal degrades to five-minute windows.
    assert!(
        stdout.contains("segmentation: fallback"),
        "missing fallback marker:\n{stdout}"
    );

    // Summary comes before the sections, and the sections stay in order.
    let summary_position = stdout.find("## Summary").expect("summary heading");
    let part_one = stdout.find("## Part 1").expect("part 1 heading");
    let part_two = stdout.find("## Part 2").expect("part 2 heading");
    let part_three = stdout.find("## Part 3").expect("part 3 heading");
    assert!(summary_position < part_one);
    assert!(part_one < part_two && part_two < part_three);

    // The request set still holds one capability probe, the proposal (retried once after the
    // rejection), one summary, and one call per fallback section. Sections now run concurrently,
    // so their request order is not asserted; only the emitted frame order above is a contract.
    let requests = server.requests();
    let kinds: Vec<_> = requests
        .iter()
        .map(|request| classify(&request.body))
        .collect();
    assert_eq!(
        kinds.iter().filter(|kind| **kind == "unknown").count(),
        1,
        "one capability probe request: {kinds:?}"
    );
    assert_eq!(
        kinds.iter().filter(|kind| **kind == "chapters").count(),
        2,
        "one proposal, retried once after the rejection: {kinds:?}"
    );
    assert_eq!(
        kinds.iter().filter(|kind| **kind == "summary").count(),
        1,
        "one summary request: {kinds:?}"
    );
    assert_eq!(
        kinds.iter().filter(|kind| **kind == "section").count(),
        3,
        "one request per fallback section: {kinds:?}"
    );

    let mut section_titles: Vec<_> = requests
        .iter()
        .filter(|request| classify(&request.body) == "section")
        .map(|request| {
            ["Part 1", "Part 2", "Part 3"]
                .into_iter()
                .find(|title| request.body.contains(&format!("SECTION TITLE: {title}")))
                .expect("every section request names its section")
        })
        .collect();
    section_titles.sort_unstable();
    assert_eq!(section_titles, vec!["Part 1", "Part 2", "Part 3"]);
}
