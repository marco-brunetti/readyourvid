//! Generation-speed behaviour: bounded parallel sections with ordered emission, cancellation on
//! failure, the sequential opt-out, and per-section timing that stays on stderr.

mod common;

use std::fs;
use std::path::PathBuf;
use std::process::Output;
use std::thread;
use std::time::Duration;

use common::{
    ConcurrentMockServer, FakeYtDlp, MockServer, TempDir, chat_completion, configure_llm,
    readyourvid_command, write_executable,
};

const VIDEO_ID: &str = "testvideo03";

/// A chapterless seven-minute fixture, so the fallback/proposal resolves to three sections.
fn three_section_fake() -> FakeYtDlp {
    FakeYtDlp {
        duration: 700,
        ..FakeYtDlp::new(VIDEO_ID)
    }
}

fn three_section_reply(body: &str) -> Option<(u16, String)> {
    if body.contains("You split a YouTube transcript") {
        Some((
            200,
            chat_completion(
                r#"{"sections":[{"title":"A","start":0},{"title":"B","start":250},{"title":"C","start":500}]}"#,
            ),
        ))
    } else if body.contains("You summarise a YouTube transcript") {
        Some((
            200,
            chat_completion(r#"{"summary":"A summary.","key_points":["one"]}"#),
        ))
    } else if body.contains("You rewrite one section") {
        Some((200, chat_completion("Grounded prose without citations.")))
    } else {
        None
    }
}

fn three_section_provider() -> MockServer {
    MockServer::start(|request| {
        three_section_reply(&request.body).unwrap_or((500, "unexpected prompt".to_owned()))
    })
}

struct Sandbox {
    _temp: TempDir,
    bin_dir: PathBuf,
    home: PathBuf,
    cache: PathBuf,
}

impl Sandbox {
    fn new(fake: &FakeYtDlp) -> Self {
        let temp = TempDir::new("generation-speed");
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

    fn run(&self, base_url: &str, args: &[&str], config: Option<&str>) -> Output {
        if let Some(contents) = config {
            fs::write(self._temp.path().join("readyourvid.toml"), contents).expect("write config");
        }
        let mut command =
            readyourvid_command(&self.bin_dir, &self.home, &self.cache, self._temp.path());
        configure_llm(&mut command, base_url);
        command.args(args).output().expect("run readyourvid binary")
    }
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// Section titles in the order their progress lines appeared on stderr.
fn section_titles(stderr: &str) -> Vec<String> {
    stderr
        .lines()
        .filter_map(|line| {
            let rest = line.trim_end().strip_prefix("readyourvid: section ")?;
            let after_counter = rest.split_once(": ")?.1;
            Some(after_counter.rsplit_once(" (")?.0.to_owned())
        })
        .collect()
}

#[test]
fn sections_emit_in_index_order_even_when_later_ones_finish_first() {
    let sandbox = Sandbox::new(&three_section_fake());
    let mock = ConcurrentMockServer::start(|request| {
        let body = &request.body;
        if body.contains("SECTION TITLE: A") {
            thread::sleep(Duration::from_millis(400));
        } else if body.contains("SECTION TITLE: B") {
            thread::sleep(Duration::from_millis(150));
        }
        three_section_reply(body).unwrap_or((404, "no capabilities".to_owned()))
    });

    let output = sandbox.run(&mock.url(), &[VIDEO_ID, "--lang", "en"], None);

    assert!(output.status.success(), "run failed: {}", stderr(&output));
    // Precondition: the provider answered the earliest section last.
    let completions = mock.completion_bodies();
    let completion_of = |title: &str| {
        completions
            .iter()
            .position(|body| body.contains(&format!("SECTION TITLE: {title}")))
            .unwrap_or_else(|| panic!("section {title} never completed: {completions:?}"))
    };
    assert!(
        completion_of("C") < completion_of("A"),
        "the provider must complete sections out of order: {completions:?}"
    );

    let rendered = stdout(&output);
    let position = |heading: &str| {
        rendered
            .find(heading)
            .unwrap_or_else(|| panic!("missing {heading}: {rendered}"))
    };
    assert!(position("## A") < position("## B") && position("## B") < position("## C"));
    assert_eq!(section_titles(&stderr(&output)), vec!["A", "B", "C"]);
}

#[test]
fn a_section_failure_aborts_before_later_sections_emit() {
    let sandbox = Sandbox::new(&three_section_fake());
    let mock = MockServer::start(|request| {
        let body = &request.body;
        if body.contains("SECTION TITLE: B") {
            (500, "boom".to_owned())
        } else {
            three_section_reply(body).unwrap_or((500, "unexpected prompt".to_owned()))
        }
    });

    let output = sandbox.run(&mock.url(), &[VIDEO_ID, "--lang", "en"], None);

    assert!(
        !output.status.success(),
        "a failing section must abort the run: {}",
        stderr(&output)
    );
    let rendered = stdout(&output);
    assert!(
        !rendered.contains("## B") && !rendered.contains("## C"),
        "no failing or later section may render: {rendered}"
    );
    let errors = stderr(&output);
    assert!(
        errors.contains("section `B`"),
        "the failure must name the section: {errors}"
    );
    assert!(
        !section_titles(&errors).iter().any(|title| title == "C"),
        "no later section may emit after the failure: {errors}"
    );
}

#[test]
fn concurrency_one_reproduces_the_same_article_and_event_order() {
    let sequential_mock = three_section_provider();
    let sequential_sandbox = Sandbox::new(&three_section_fake());
    let sequential = sequential_sandbox.run(
        &sequential_mock.url(),
        &[VIDEO_ID, "--lang", "en"],
        Some("section_concurrency = 1\n"),
    );
    assert!(
        sequential.status.success(),
        "sequential run failed: {}",
        stderr(&sequential)
    );

    let parallel_mock = three_section_provider();
    let parallel_sandbox = Sandbox::new(&three_section_fake());
    let parallel = parallel_sandbox.run(&parallel_mock.url(), &[VIDEO_ID, "--lang", "en"], None);
    assert!(
        parallel.status.success(),
        "parallel run failed: {}",
        stderr(&parallel)
    );

    assert_eq!(
        stdout(&sequential),
        stdout(&parallel),
        "section_concurrency = 1 must reproduce the same article"
    );
    assert_eq!(
        section_titles(&stderr(&sequential)),
        section_titles(&stderr(&parallel)),
        "section_concurrency = 1 must keep the same event order"
    );
    assert_eq!(
        section_titles(&stderr(&sequential)),
        vec!["A", "B", "C"],
        "sections must still fill top to bottom"
    );
}

#[test]
fn stderr_reports_per_section_durations_and_a_total() {
    let sandbox = Sandbox::new(&three_section_fake());
    let mock = three_section_provider();

    let output = sandbox.run(&mock.url(), &[VIDEO_ID, "--lang", "en"], None);

    assert!(output.status.success(), "run failed: {}", stderr(&output));
    let progress = stderr(&output);
    assert!(
        progress.contains("readyourvid: section 1/3: A (")
            && progress.contains("readyourvid: section 2/3: B (")
            && progress.contains("readyourvid: section 3/3: C ("),
        "each section line must carry a duration: {progress}"
    );
    assert!(
        progress.contains("readyourvid: article ready in "),
        "a total must be reported: {progress}"
    );
}

#[test]
fn markdown_output_never_carries_timing() {
    let sandbox = Sandbox::new(&three_section_fake());
    let mock = three_section_provider();

    let output = sandbox.run(&mock.url(), &[VIDEO_ID, "--lang", "en"], None);

    assert!(output.status.success(), "run failed: {}", stderr(&output));
    let rendered = stdout(&output);
    assert!(
        !rendered.contains("article ready in") && !rendered.contains("readyourvid: section "),
        "timing leaked into the Markdown: {rendered}"
    );
    assert!(
        rendered.starts_with("---\n"),
        "the article should still open with front matter: {rendered}"
    );
}

#[test]
fn json_output_never_carries_timing() {
    let sandbox = Sandbox::new(&three_section_fake());
    let mock = three_section_provider();

    let output = sandbox.run(&mock.url(), &[VIDEO_ID, "--lang", "en", "--json"], None);

    assert!(output.status.success(), "run failed: {}", stderr(&output));
    let rendered = stdout(&output);
    let lower = rendered.to_ascii_lowercase();
    assert!(
        !rendered.contains("article ready in")
            && !rendered.contains("readyourvid: section ")
            && !lower.contains("duration")
            && !lower.contains("seconds"),
        "timing leaked into the JSON: {rendered}"
    );
    let value: serde_json::Value = serde_json::from_str(&rendered).expect("stdout is JSON");
    assert!(
        value["sections"].is_array(),
        "the article shape must not change: {rendered}"
    );
}
