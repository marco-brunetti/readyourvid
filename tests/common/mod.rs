//! Shared, dependency-free helpers for the integration tests.
//!
//! `TempDir` builds a unique directory under `std::env::temp_dir()` and removes it on drop.
//! `MockServer` is a single-threaded HTTP/1.1 server over `std::net::TcpListener`, used to stand
//! in for an OpenAI-compatible provider. Nothing here touches the real network or wall clock.

#![allow(dead_code)]

pub mod signing;

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use readyourvid::transcript::Cue;
use readyourvid::youtube::{CaptionEntry, ChapterInfo, FormatInfo, VideoInfo};

static TEMP_COUNTER: AtomicUsize = AtomicUsize::new(0);

/// Serializes `readyourvid serve` children within a test binary.
///
/// Ports are chosen by binding then releasing an ephemeral port, so two servers starting at once
/// can race for the same port or tear each other down. Each [`WebServer`] holds this guard for its
/// entire lifetime, which spans the test body. A poisoned lock is recovered because one failing
/// test must not turn every later server test into a poisoned-mutex panic.
static SERVER_SLOT: Mutex<()> = Mutex::new(());

fn lock_server_slot() -> MutexGuard<'static, ()> {
    SERVER_SLOT.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A unique directory removed when the value is dropped.
pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub fn new(label: &str) -> Self {
        let serial = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "readyourvid-test-{}-{}-{}",
            std::process::id(),
            label,
            serial
        ));
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

pub fn cue(start: f64, end: f64, text: &str) -> Cue {
    Cue {
        start,
        end,
        text: text.to_owned(),
    }
}

/// Cues at each start, ten seconds wide, with unique text so they never merge.
pub fn cues_at(starts: &[f64]) -> Vec<Cue> {
    starts
        .iter()
        .map(|start| cue(*start, start + 10.0, &format!("line at {start}")))
        .collect()
}

pub fn caption() -> CaptionEntry {
    CaptionEntry {
        ext: "vtt".to_owned(),
        url: Some("http://example.invalid/caption".to_owned()),
        name: None,
    }
}

pub fn chapter(start: f64, title: Option<&str>) -> ChapterInfo {
    ChapterInfo {
        start_time: start,
        end_time: None,
        title: title.map(str::to_owned),
    }
}

pub fn format_language(language: &str, preference: Option<f64>) -> FormatInfo {
    FormatInfo {
        language: Some(language.to_owned()),
        language_preference: preference,
        format_note: None,
    }
}

pub fn video_info(id: &str) -> VideoInfo {
    VideoInfo {
        id: id.to_owned(),
        title: Some("A test video".to_owned()),
        duration: Some(600.0),
        chapters: None,
        subtitles: BTreeMap::new(),
        automatic_captions: BTreeMap::new(),
        formats: Vec::new(),
    }
}

/// One request the mock provider received.
#[derive(Debug, Clone)]
pub struct RecordedRequest {
    pub index: usize,
    pub method: String,
    pub path: String,
    pub body: String,
    pub headers: Vec<(String, String)>,
}

impl RecordedRequest {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// True for a chat completion call, as opposed to a catalogue or capability probe.
    pub fn is_chat_completion(&self) -> bool {
        self.method == "POST" && self.path == "/chat/completions"
    }
}

/// A local HTTP server that answers each request with a caller-supplied status and body.
pub struct MockServer {
    address: SocketAddr,
    log: Arc<Mutex<Vec<RecordedRequest>>>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl MockServer {
    /// Bind on an ephemeral loopback port and serve `responder` until dropped or stopped.
    pub fn start<F>(responder: F) -> Self
    where
        F: Fn(&RecordedRequest) -> (u16, String) + Send + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock server");
        let address = listener.local_addr().expect("mock server address");
        let log = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));

        let thread_log = Arc::clone(&log);
        let thread_stop = Arc::clone(&stop);
        let handle = thread::spawn(move || {
            for (index, stream) in listener.incoming().enumerate() {
                if thread_stop.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(mut stream) = stream else { break };
                let Some(parsed) = read_request(&mut stream) else {
                    continue;
                };
                let recorded = RecordedRequest {
                    index,
                    method: parsed.method,
                    path: parsed.path,
                    body: parsed.body,
                    headers: parsed.headers,
                };
                thread_log
                    .lock()
                    .expect("request log")
                    .push(recorded.clone());
                let (status, body) = responder(&recorded);
                write_response(&mut stream, status, &body);
            }
        });

        Self {
            address,
            log,
            stop,
            handle: Some(handle),
        }
    }

    pub fn url(&self) -> String {
        format!("http://{}", self.address)
    }

    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.log.lock().expect("request log").clone()
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.address);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.stop();
    }
}

/// A loopback provider that answers each connection on its own thread.
///
/// [`MockServer`] serves one connection at a time, so every reply completes in arrival order. This
/// variant lets a responder delay one reply while another finishes, which is how a test forces
/// section completions out of index order and proves the pipeline still emits in index order.
pub struct ConcurrentMockServer {
    address: SocketAddr,
    log: Arc<Mutex<Vec<RecordedRequest>>>,
    completions: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
    accept: Option<JoinHandle<()>>,
    workers: Arc<Mutex<Vec<JoinHandle<()>>>>,
}

impl ConcurrentMockServer {
    /// Bind on an ephemeral loopback port and serve `responder` per connection until dropped.
    pub fn start<F>(responder: F) -> Self
    where
        F: Fn(&RecordedRequest) -> (u16, String) + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind concurrent mock server");
        let address = listener
            .local_addr()
            .expect("concurrent mock server address");
        let log = Arc::new(Mutex::new(Vec::new()));
        let completions = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let workers: Arc<Mutex<Vec<JoinHandle<()>>>> = Arc::new(Mutex::new(Vec::new()));
        let responder = Arc::new(responder);

        let accept = {
            let log = Arc::clone(&log);
            let completions = Arc::clone(&completions);
            let stop = Arc::clone(&stop);
            let workers = Arc::clone(&workers);
            thread::spawn(move || {
                for (index, stream) in listener.incoming().enumerate() {
                    if stop.load(Ordering::SeqCst) {
                        break;
                    }
                    let Ok(mut stream) = stream else { break };
                    let responder = Arc::clone(&responder);
                    let log = Arc::clone(&log);
                    let completions = Arc::clone(&completions);
                    let worker = thread::spawn(move || {
                        let Some(parsed) = read_request(&mut stream) else {
                            return;
                        };
                        let recorded = RecordedRequest {
                            index,
                            method: parsed.method,
                            path: parsed.path,
                            body: parsed.body,
                            headers: parsed.headers,
                        };
                        log.lock().expect("request log").push(recorded.clone());
                        let (status, body) = responder(&recorded);
                        // Record completion before writing, so the order is readable once the
                        // client has the response.
                        completions
                            .lock()
                            .expect("completion log")
                            .push(recorded.body.clone());
                        write_response(&mut stream, status, &body);
                    });
                    workers.lock().expect("worker list").push(worker);
                }
            })
        };

        Self {
            address,
            log,
            completions,
            stop,
            accept: Some(accept),
            workers,
        }
    }

    pub fn url(&self) -> String {
        format!("http://{}", self.address)
    }

    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.log.lock().expect("request log").clone()
    }

    /// Request bodies in the order their responses were produced.
    pub fn completion_bodies(&self) -> Vec<String> {
        self.completions.lock().expect("completion log").clone()
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.address);
        if let Some(handle) = self.accept.take() {
            let _ = handle.join();
        }
        for worker in self.workers.lock().expect("worker list").drain(..) {
            let _ = worker.join();
        }
    }
}

impl Drop for ConcurrentMockServer {
    fn drop(&mut self) {
        self.stop();
    }
}

struct ParsedRequest {
    method: String,
    path: String,
    body: String,
    headers: Vec<(String, String)>,
}

fn read_request(stream: &mut TcpStream) -> Option<ParsedRequest> {
    let mut reader = BufReader::new(stream.try_clone().ok()?);

    let mut request_line = String::new();
    if reader.read_line(&mut request_line).ok()? == 0 {
        return None;
    }
    let mut request_parts = request_line.split_whitespace();
    let method = request_parts.next().unwrap_or_default().to_owned();
    let path = request_parts.next().unwrap_or_default().to_owned();

    let mut headers = Vec::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).ok()? == 0 {
            break;
        }
        if line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.push((name.trim().to_owned(), value.trim().to_owned()));
        }
    }

    let length = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = vec![0u8; length];
    if length > 0 {
        reader.read_exact(&mut body).ok()?;
    }

    Some(ParsedRequest {
        method,
        path,
        body: String::from_utf8_lossy(&body).into_owned(),
        headers,
    })
}

fn write_response(stream: &mut TcpStream, status: u16, body: &str) {
    let reason = match status {
        200 => "OK",
        401 => "Unauthorized",
        404 => "Not Found",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        _ => "OK",
    };
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

/// The provider reply wrapper an OpenAI-compatible endpoint returns.
pub fn chat_completion(content: &str) -> String {
    serde_json::json!({
        "choices": [{ "message": { "content": content } }]
    })
    .to_string()
}

/// A chat completion reply that also carries a provider `usage` object.
pub fn chat_completion_with_usage(content: &str, usage: serde_json::Value) -> String {
    serde_json::json!({
        "choices": [{ "message": { "content": content } }],
        "usage": usage
    })
    .to_string()
}

/// A mock provider that returns valid article content for every chat call, reports the usage
/// produced by `usage` for each completion, and serves `catalogue` at `GET /models`.
pub fn usage_provider<F>(catalogue: String, usage: F) -> MockServer
where
    F: Fn(&str) -> serde_json::Value + Send + Sync + 'static,
{
    let usage = Arc::new(usage);
    MockServer::start(move |request| {
        if request.method == "GET" && request.path == "/models" {
            return (200, catalogue.clone());
        }
        if request.method == "GET" {
            return (404, String::new());
        }
        let body = &request.body;
        let content = if body.contains("You split a YouTube transcript") {
            r#"{"sections":[{"title":"A","start":0},{"title":"B","start":60}]}"#
        } else if body.contains("You summarise a YouTube transcript") {
            r#"{"summary":"A summary.","key_points":["one"]}"#
        } else {
            "Grounded prose without citations."
        };
        (200, chat_completion_with_usage(content, usage(body)))
    })
}

/// Create a file and its parent directories.
pub fn write_file(path: &Path, contents: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent directory");
    }
    fs::write(path, contents).expect("write file");
}

/// Create an executable file on Unix; a plain file elsewhere.
pub fn write_executable(path: &Path, contents: &str) {
    write_file(path, contents);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = fs::metadata(path).expect("script metadata").permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(path, permissions).expect("make executable");
    }
}

/// Extend this process `PATH` with `bin_dir` first, without mutating the process environment.
pub fn path_with(bin_dir: &Path) -> String {
    format!(
        "{}:{}",
        bin_dir.display(),
        std::env::var("PATH").unwrap_or_default()
    )
}

/// A `readyourvid` child process whose environment and working directory point at isolated temp dirs.
///
/// `working_dir` must be a per-test temp directory so config resolution cannot see this
/// repository's own `readyourvid.toml`.
pub fn readyourvid_command(
    bin_dir: &Path,
    home: &Path,
    cache: &Path,
    working_dir: &Path,
) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_readyourvid"));
    command
        .current_dir(working_dir)
        .env("HOME", home)
        .env("XDG_CACHE_HOME", cache)
        .env("PATH", path_with(bin_dir));
    command
}

/// An intentionally unreachable loopback endpoint for tests that need a valid provider URL but
/// never contact a provider. IPv6 loopback port 9 refuses immediately here, while IPv4
/// `127.0.0.1:9` can blackhole behind WSL and stall waits.
pub const UNREACHABLE_LLM: &str = "http://[::1]:9";

/// Point the child at a mock provider.
pub fn configure_llm(command: &mut Command, base_url: &str) {
    command
        .env("READYOURVID_LLM_BASE_URL", base_url)
        .env("READYOURVID_LLM_MODEL", "test-model")
        .env("READYOURVID_LLM_API_KEY", "test-secret-key");
}

/// Lines the fake `yt-dlp` appended to its invocation log.
pub fn read_invocations(log: &Path) -> Vec<String> {
    match fs::read_to_string(log) {
        Ok(text) => text
            .lines()
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect(),
        Err(_) => Vec::new(),
    }
}

/// Whether the fake metadata advertises a caption track.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FakeCaptions {
    Present,
    Absent,
}

/// What the fake caption run writes to disk.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FakeVtt {
    Written,
    Omitted,
    Huge,
}

/// A configurable fake `yt-dlp`. It logs every invocation, counts attempts in a file, and can
/// fail its first N attempts.
pub struct FakeYtDlp {
    pub requested_id: String,
    pub reply_id: String,
    /// Video title printed in the metadata JSON. Defaults to `Fake video`.
    pub title: String,
    pub duration: u32,
    pub captions: FakeCaptions,
    /// Exact `subtitles` object to print, overriding [`FakeCaptions`] when present.
    pub subtitles: Option<serde_json::Value>,
    /// Exact `automatic_captions` object to print. Defaults to an empty object.
    pub automatic_captions: Option<serde_json::Value>,
    pub vtt: FakeVtt,
    /// Language stem used for the downloaded caption file (`<id>.<language>.vtt`).
    pub vtt_language: String,
    /// Milliseconds to sleep before writing the caption VTT when a `--write-subs` run happens.
    pub caption_delay_ms: u64,
    /// Official chapters as `(start_seconds, title)`. Empty means no chapters.
    pub chapters: Vec<(f64, String)>,
    pub fail_first: u32,
    /// Raw text the fake writes to stderr on every invocation, optionally carrying a marker a test
    /// uses to prove child output never reaches the browser.
    pub stderr: Option<String>,
    /// Raw JSON printed when an invocation carries a `ytsearch...` argument.
    pub search_json: Option<String>,
    /// Raw JSON printed when an invocation carries a `/channel/<id>/videos` URL.
    pub channel_json: Option<String>,
}

impl FakeYtDlp {
    pub fn new(requested_id: &str) -> Self {
        Self {
            requested_id: requested_id.to_owned(),
            reply_id: requested_id.to_owned(),
            title: "Fake video".to_owned(),
            duration: 120,
            captions: FakeCaptions::Present,
            subtitles: None,
            automatic_captions: None,
            vtt: FakeVtt::Written,
            vtt_language: "en".to_owned(),
            caption_delay_ms: 0,
            chapters: Vec::new(),
            fail_first: 0,
            stderr: None,
            search_json: None,
            channel_json: None,
        }
    }

    /// The `yt-dlp -J` payload this fake prints on every invocation.
    pub fn info_json(&self) -> String {
        let subtitles = match &self.subtitles {
            Some(subtitles) => subtitles.clone(),
            None => match self.captions {
                FakeCaptions::Present => serde_json::json!({
                    "en": [{ "ext": "vtt", "url": "http://example.invalid/c" }]
                }),
                FakeCaptions::Absent => serde_json::json!({}),
            },
        };
        let automatic_captions = self
            .automatic_captions
            .clone()
            .unwrap_or_else(|| serde_json::json!({}));
        let chapters = if self.chapters.is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::Value::Array(
                self.chapters
                    .iter()
                    .map(|(start, title)| {
                        serde_json::json!({
                            "start_time": start,
                            "end_time": serde_json::Value::Null,
                            "title": title
                        })
                    })
                    .collect(),
            )
        };
        serde_json::json!({
            "id": self.reply_id,
            "title": self.title,
            "duration": f64::from(self.duration),
            "chapters": chapters,
            "subtitles": subtitles,
            "automatic_captions": automatic_captions,
            "formats": []
        })
        .to_string()
    }

    /// The WebVTT body the fake writes when the caption run is reached.
    pub fn vtt(&self) -> String {
        match self.vtt {
            FakeVtt::Omitted => String::new(),
            FakeVtt::Huge => format!(
                "WEBVTT\n\n00:00:00.000 --> 00:00:10.000\n{}\n",
                "filler ".repeat(1200)
            ),
            FakeVtt::Written => {
                let mut vtt = String::from("WEBVTT\n\n");
                let mut start = 0;
                while start < self.duration {
                    let end = start + 10;
                    vtt.push_str(&format!(
                        "{:02}:{:02}:{:02}.000 --> {:02}:{:02}:{:02}.000\nline at {} seconds\n\n",
                        start / 3600,
                        (start % 3600) / 60,
                        start % 60,
                        end / 3600,
                        (end % 3600) / 60,
                        end % 60,
                        start
                    ));
                    start += 10;
                }
                vtt
            }
        }
    }

    /// The full shell script. It reads `FAKE_YT_DLP_LOG` and `FAKE_YT_DLP_COUNT` from the
    /// environment so the caller controls logging and attempt counting per test.
    pub fn script(&self) -> String {
        let mut script = String::new();
        script.push_str("#!/bin/sh\n");
        script.push_str("log=\"${FAKE_YT_DLP_LOG:-/dev/null}\"\n");
        script.push_str("count=\"${FAKE_YT_DLP_COUNT:-/dev/null}\"\n");
        script.push_str("printf '%s\\n' \"$*\" >> \"$log\"\n");
        script.push_str("n=0\n");
        script.push_str("if [ -f \"$count\" ]; then n=$(cat \"$count\"); fi\n");
        script.push_str("n=$((n + 1))\n");
        script.push_str("printf '%s\\n' \"$n\" > \"$count\"\n");
        if let Some(stderr) = &self.stderr {
            script.push_str("cat >&2 <<'FAKE_STDERR'\n");
            script.push_str(stderr);
            script.push_str("\nFAKE_STDERR\n");
        }
        if self.fail_first > 0 {
            script.push_str(&format!(
                "if [ \"$n\" -le {} ]; then\n  echo 'simulated yt-dlp failure' >&2\n  exit 1\nfi\n",
                self.fail_first
            ));
        }
        script.push_str("is_search=0\n");
        script.push_str("is_channel=0\n");
        script.push_str("for arg in \"$@\"; do\n");
        script.push_str("  case \"$arg\" in\n");
        script.push_str("    ytsearch*) is_search=1 ;;\n");
        script.push_str("    */channel/*/videos*) is_channel=1 ;;\n");
        script.push_str("  esac\n");
        script.push_str("done\n");
        if let Some(search_json) = &self.search_json {
            script.push_str("if [ \"$is_search\" -eq 1 ]; then\n");
            script.push_str("cat <<'BROWSE_SEARCH'\n");
            script.push_str(search_json);
            script.push_str("\nBROWSE_SEARCH\n");
            script.push_str("exit 0\nfi\n");
        }
        if let Some(channel_json) = &self.channel_json {
            script.push_str("if [ \"$is_channel\" -eq 1 ]; then\n");
            script.push_str("cat <<'BROWSE_CHANNEL'\n");
            script.push_str(channel_json);
            script.push_str("\nBROWSE_CHANNEL\n");
            script.push_str("exit 0\nfi\n");
        }
        script.push_str("cat <<'INFO'\n");
        script.push_str(&self.info_json());
        script.push_str("\nINFO\n");
        if self.vtt != FakeVtt::Omitted {
            script.push_str("case \"$*\" in\n  *--write-subs*)\n");
            if self.caption_delay_ms > 0 {
                script.push_str(&format!(
                    "    sleep {}.{:03}\n",
                    self.caption_delay_ms / 1000,
                    self.caption_delay_ms % 1000
                ));
            }
            script.push_str(&format!(
                "    cat > {}.{}.vtt <<'VTT'\n",
                self.requested_id, self.vtt_language
            ));
            script.push_str(&self.vtt());
            script.push_str("VTT\n    ;;\nesac\n");
        }
        script
    }
}

/// A small catalogue that lists the default `test-model` plus a second choice.
pub fn model_catalogue_json() -> String {
    serde_json::json!({
        "data": [
            {
                "id": "test-model",
                "name": "Test Model",
                "limit": { "context": 128000, "output": 8192 },
                "cost": { "text": { "input": { "price": 0.15 }, "output": { "price": 0.30 } } }
            },
            {
                "id": "other-model",
                "name": "Other Model",
                "limit": { "context": 64000, "output": 4096 },
                "cost": { "text": { "input": { "price": 0.05 }, "output": { "price": 0.10 } } }
            }
        ]
    })
    .to_string()
}

/// A mock provider that accepts a two-section structure for the 120-second fake fixture and
/// answers `GET /models` with [`model_catalogue_json`].
pub fn success_provider() -> MockServer {
    MockServer::start(|request| {
        if request.method == "GET" && request.path == "/models" {
            return (200, model_catalogue_json());
        }
        let body = &request.body;
        if body.contains("You split a YouTube transcript") {
            (
                200,
                chat_completion(
                    r#"{"sections":[{"title":"A","start":0},{"title":"B","start":60}]}"#,
                ),
            )
        } else if body.contains("You summarise a YouTube transcript") {
            (
                200,
                chat_completion(r#"{"summary":"A summary.","key_points":["one"]}"#),
            )
        } else if body.contains("You rewrite one section") {
            (200, chat_completion("Grounded prose without citations."))
        } else {
            (500, "unexpected prompt".to_owned())
        }
    })
}

/// Bind port 0 on loopback, read the assigned port, then release it for the caller.
pub fn free_port() -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind an ephemeral port");
    let port = listener.local_addr().expect("ephemeral address").port();
    drop(listener);
    port
}

/// How many fresh ports and child spawns to try when the port chosen by [`free_port`] is taken
/// between release and the child's bind.
const SPAWN_ATTEMPTS: usize = 5;
/// How long to wait for a spawned child to accept connections, polled every 10 ms.
const LISTEN_POLLS: usize = 300;
/// How many times a request may be retried after a transient transport failure.
const REQUEST_ATTEMPTS: u32 = 6;
/// Base backoff between request retries, multiplied by the attempt number (bounded, no busy loop).
const RETRY_BACKOFF_MS: u64 = 20;

fn retry_backoff(attempt: u32) -> Duration {
    Duration::from_millis(RETRY_BACKOFF_MS * u64::from(attempt))
}

/// Whether a socket error is a transient transport failure that a retry can repair.
fn is_transient_io(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::ConnectionReset | ErrorKind::ConnectionRefused | ErrorKind::BrokenPipe
    )
}

/// Whether a reqwest error was caused by a connection-level failure rather than an HTTP response.
///
/// The original panic carried `ConnectionReset` in its source chain and `kind: Request`, so
/// `is_connect` alone is not enough. Walk the source chain for an io error, and recognize hyper's
/// `IncompleteMessage` (the other named transient) by its debug rendering; neither is re-exported
/// through reqwest without another dependency.
fn is_transient_request(error: &reqwest::Error) -> bool {
    if error.is_connect() {
        return true;
    }
    let mut source: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(current) = source {
        if let Some(io) = current.downcast_ref::<std::io::Error>()
            && is_transient_io(io)
        {
            return true;
        }
        let debug = format!("{current:?}");
        if ["IncompleteMessage", "ConnectionReset", "ConnectionRefused"]
            .iter()
            .any(|needle| debug.contains(needle))
        {
            return true;
        }
        source = current.source();
    }
    false
}

/// Send a request, retrying only a connection-level failure. A 4xx/5xx response is returned as-is
/// and never retried.
pub async fn send_with_retry<F, Fut>(mut attempt: F) -> Result<reqwest::Response, reqwest::Error>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<reqwest::Response, reqwest::Error>>,
{
    let mut tries = 0;
    loop {
        tries += 1;
        match attempt().await {
            Ok(response) => return Ok(response),
            Err(error) if tries < REQUEST_ATTEMPTS && is_transient_request(&error) => {
                tokio::time::sleep(retry_backoff(tries)).await;
            }
            Err(error) => return Err(error),
        }
    }
}

/// Send a request and read its body, retrying a transient transport failure by replaying the whole
/// request (a consumed body cannot be read twice). Returns the status and body.
pub async fn send_text_with_retry<F, Fut>(
    mut attempt: F,
) -> Result<(reqwest::StatusCode, String), reqwest::Error>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<reqwest::Response, reqwest::Error>>,
{
    let mut tries = 0;
    loop {
        tries += 1;
        let response = match attempt().await {
            Ok(response) => response,
            Err(error) if tries < REQUEST_ATTEMPTS && is_transient_request(&error) => {
                tokio::time::sleep(retry_backoff(tries)).await;
                continue;
            }
            Err(error) => return Err(error),
        };
        let status = response.status();
        match response.text().await {
            Ok(body) => return Ok((status, body)),
            Err(error) if tries < REQUEST_ATTEMPTS && is_transient_request(&error) => {
                tokio::time::sleep(retry_backoff(tries)).await;
            }
            Err(error) => return Err(error),
        }
    }
}

/// A raw HTTP response captured from a loopback socket, for requests reqwest cannot build
/// (a custom `Host`, or a request with no `Host` at all).
pub struct RawResponse {
    pub status: u16,
    pub body: String,
}

/// Send raw request bytes to `127.0.0.1:<port>` and read until the server closes.
///
/// The request must include `Connection: close`; the caller owns the whole request so it can omit
/// `Host` or spell it however the test needs. A transient connection-level failure is retried a
/// bounded number of times; a response status is never retried.
pub fn raw_request(port: u16, request: &str) -> RawResponse {
    let mut last_error = None;
    for attempt in 1..=REQUEST_ATTEMPTS {
        match raw_request_once(port, request) {
            Ok(response) => return response,
            Err(error) if attempt < REQUEST_ATTEMPTS && is_transient_io(&error) => {
                last_error = Some(error);
                thread::sleep(retry_backoff(attempt));
            }
            Err(error) => {
                panic!("raw request to 127.0.0.1:{port} failed: {error}");
            }
        }
    }
    panic!(
        "raw request to 127.0.0.1:{port} failed after {REQUEST_ATTEMPTS} attempts: {}",
        last_error.expect("a retried request stores its last error")
    );
}

fn raw_request_once(port: u16, request: &str) -> std::io::Result<RawResponse> {
    let mut stream = TcpStream::connect(("127.0.0.1", port))?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;
    stream.write_all(request.as_bytes())?;
    stream.flush()?;

    let mut response = String::new();
    // A read timeout leaves the bytes already received in `response`; parse what we got. A reset
    // is returned so the caller can retry the whole request.
    if let Err(error) = stream.read_to_string(&mut response)
        && is_transient_io(&error)
    {
        return Err(error);
    }

    let (head, body) = response.split_once("\r\n\r\n").unwrap_or((&response, ""));
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);
    Ok(RawResponse {
        status,
        body: body.to_owned(),
    })
}

/// A form `POST /` with the loopback `Host` plus `headers`, which must end in a newline.
pub fn raw_post_form(port: u16, headers: &str, body: &str) -> RawResponse {
    raw_request(
        port,
        &format!(
            "POST / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\
             Content-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n\
             {headers}Connection: close\r\n\r\n{body}",
            body.len()
        ),
    )
}

/// A real `readyourvid serve` child with isolated cwd, HOME, cache, and fake `yt-dlp`.
pub struct WebServer {
    child: Option<Child>,
    pub port: u16,
    /// Held for the whole lifetime of the server so no two children race for a port or teardown.
    _slot: MutexGuard<'static, ()>,
    _temp: TempDir,
    bin_dir: PathBuf,
    home: PathBuf,
    cache: PathBuf,
    cwd: PathBuf,
    llm_base_url: Option<String>,
    stderr_path: PathBuf,
    yt_dlp_log: PathBuf,
    yt_dlp_count: PathBuf,
}

impl WebServer {
    pub fn start(fake: &FakeYtDlp, llm_base_url: &str) -> Self {
        Self::spawn(fake, Some(llm_base_url), None, None, None, None)
    }

    /// Start `readyourvid serve` with a repo-local `readyourvid.toml` in its isolated working directory.
    pub fn start_with_config(fake: &FakeYtDlp, config_toml: &str) -> Self {
        Self::spawn(fake, None, None, None, Some(config_toml), None)
    }

    /// Start `readyourvid serve` with `readyourvid.toml` and its sibling ChatGPT `<config>.auth.json`.
    pub fn start_with_config_and_auth(
        fake: &FakeYtDlp,
        config_toml: &str,
        auth_json: &str,
    ) -> Self {
        Self::spawn(fake, None, None, None, Some(config_toml), Some(auth_json))
    }

    /// Start `readyourvid serve --host <host>` so a test can prove the widened bind and guard rules.
    pub fn start_with_host(fake: &FakeYtDlp, llm_base_url: &str, host: IpAddr) -> Self {
        Self::spawn(fake, Some(llm_base_url), Some(host), None, None, None)
    }

    /// Start `readyourvid serve --model <model>` so a test can prove the server-level default override.
    pub fn start_with_model(fake: &FakeYtDlp, llm_base_url: &str, model: &str) -> Self {
        Self::spawn(fake, Some(llm_base_url), None, Some(model), None, None)
    }

    /// Start `readyourvid serve` with no usable LLM configuration: `READYOURVID_LLM_*` unset, `HOME` pointing at
    /// an empty home directory, and no `readyourvid.toml` in the child's working directory. Config
    /// resolution must fail, which lets a test inspect the browser-facing error text.
    pub fn start_without_llm_config(fake: &FakeYtDlp) -> Self {
        Self::spawn(fake, None, None, None, None, None)
    }

    fn spawn(
        fake: &FakeYtDlp,
        llm_base_url: Option<&str>,
        host: Option<IpAddr>,
        model: Option<&str>,
        config_toml: Option<&str>,
        auth_json: Option<&str>,
    ) -> Self {
        // Take the slot before choosing a port so two tests can never pick the same one or overlap
        // their startup and teardown. Held until this value is dropped at the end of the test.
        let slot = lock_server_slot();
        let temp = TempDir::new("web-server");
        let bin_dir = temp.path().join("bin");
        let home = temp.path().join("home");
        let cache = temp.path().join("cache");
        let cwd = temp.path().join("cwd");
        for dir in [&bin_dir, &home, &cache, &cwd] {
            fs::create_dir_all(dir).expect("create web fixture dir");
        }
        if let Some(config) = config_toml {
            fs::write(cwd.join("readyourvid.toml"), config).expect("write web server config");
        }
        if let Some(auth) = auth_json {
            fs::write(cwd.join("readyourvid.toml.auth.json"), auth)
                .expect("write web server auth record");
        }
        write_executable(&bin_dir.join("yt-dlp"), &fake.script());
        let yt_dlp_log = temp.path().join("yt-dlp.log");
        let yt_dlp_count = temp.path().join("yt-dlp.count");

        // `free_port` releases the port before the child binds it, so another process can take it
        // in between. A fresh port and a fresh spawn on bind failure removes that transient.
        let mut last_error = String::new();
        for attempt in 0..SPAWN_ATTEMPTS {
            let port = free_port();
            let stderr_path = temp.path().join(format!("serve-stderr-{attempt}.log"));
            let stderr_file = fs::File::create(&stderr_path).expect("create serve stderr log");
            let mut command = Command::new(env!("CARGO_BIN_EXE_readyourvid"));
            command
                .current_dir(&cwd)
                .env("HOME", &home)
                .env("XDG_CACHE_HOME", &cache)
                .env("PATH", path_with(&bin_dir))
                .env("FAKE_YT_DLP_LOG", &yt_dlp_log)
                .env("FAKE_YT_DLP_COUNT", &yt_dlp_count)
                .env_remove("READYOURVID_LLM_PROVIDER");
            match llm_base_url {
                Some(url) => {
                    command
                        .env("READYOURVID_LLM_BASE_URL", url)
                        .env("READYOURVID_LLM_MODEL", "test-model")
                        .env("READYOURVID_LLM_API_KEY", "test-secret-key");
                }
                None => {
                    command
                        .env_remove("READYOURVID_LLM_BASE_URL")
                        .env_remove("READYOURVID_LLM_MODEL")
                        .env_remove("READYOURVID_LLM_API_KEY");
                }
            }
            command
                .args(["serve", "--port", &port.to_string()])
                .stdout(Stdio::null())
                .stderr(Stdio::from(stderr_file));
            if let Some(host) = host {
                command.args(["--host", &host.to_string()]);
            }
            if let Some(model) = model {
                command.args(["--model", model]);
            }

            let mut child = match command.spawn() {
                Ok(child) => child,
                Err(error) => {
                    last_error = format!("could not spawn readyourvid serve: {error}");
                    continue;
                }
            };

            // A wildcard or loopback bind answers on loopback; a specific non-loopback bind only
            // answers on its own address, so probe the address that was actually requested.
            let probe_ip = match host {
                Some(address) if !address.is_unspecified() && !address.is_loopback() => address,
                _ => IpAddr::V4(Ipv4Addr::LOCALHOST),
            };
            if wait_until_listening(&mut child, probe_ip, port) {
                return Self {
                    child: Some(child),
                    port,
                    _slot: slot,
                    _temp: temp,
                    bin_dir,
                    home,
                    cache,
                    cwd,
                    llm_base_url: llm_base_url.map(str::to_owned),
                    stderr_path,
                    yt_dlp_log,
                    yt_dlp_count,
                };
            }

            let _ = child.kill();
            let _ = child.wait();
            // Surface the child's own diagnostics instead of a bare connect error, so a real
            // startup regression is diagnosable rather than looking like a port race.
            let stderr = fs::read_to_string(&stderr_path).unwrap_or_default();
            let stderr = stderr.trim();
            last_error = if stderr.is_empty() {
                format!("child exited before listening on 127.0.0.1:{port} (no stderr)")
            } else {
                format!("child exited before listening on 127.0.0.1:{port}; stderr:\n{stderr}")
            };
        }
        panic!("readyourvid serve did not listen after {SPAWN_ATTEMPTS} attempts: {last_error}");
    }

    pub fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{}", self.port, path)
    }

    /// The isolated home directory the child resolves its config under.
    pub fn home(&self) -> &Path {
        &self.home
    }

    /// The `readyourvid.toml` path in the child's isolated working directory, when one was written.
    pub fn config_path(&self) -> PathBuf {
        self.cwd.join("readyourvid.toml")
    }

    /// The isolated `XDG_CACHE_HOME` the child writes video artifacts under.
    pub fn cache_home(&self) -> &Path {
        &self.cache
    }

    /// Everything the child has written to stderr so far, including the startup banner.
    pub fn stderr(&self) -> String {
        fs::read_to_string(&self.stderr_path).unwrap_or_default()
    }

    /// Every `yt-dlp` invocation line the server's fake has logged, in order.
    pub fn yt_dlp_invocations(&self) -> Vec<String> {
        read_invocations(&self.yt_dlp_log)
    }

    /// How many times the server's fake `yt-dlp` has run.
    pub fn yt_dlp_count(&self) -> u32 {
        fs::read_to_string(&self.yt_dlp_count)
            .ok()
            .and_then(|text| text.trim().parse().ok())
            .unwrap_or(0)
    }

    /// Poll the child's stderr until it contains `needle`, then return the full text.
    ///
    /// The banner is printed just after the listener binds, so a test that reads stderr the moment
    /// the socket answers can race the write. A bounded poll removes that race without a fixed
    /// sleep.
    pub fn wait_for_stderr(&self, needle: &str) -> String {
        for _ in 0..100 {
            let text = self.stderr();
            if text.contains(needle) {
                return text;
            }
            thread::sleep(Duration::from_millis(10));
        }
        self.stderr()
    }

    /// A CLI child with exactly the same environment as the server, for error-message parity.
    pub fn cli_command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_readyourvid"));
        command
            .current_dir(&self.cwd)
            .env("HOME", &self.home)
            .env("XDG_CACHE_HOME", &self.cache)
            .env("PATH", path_with(&self.bin_dir))
            .env_remove("READYOURVID_LLM_PROVIDER");
        match &self.llm_base_url {
            Some(url) => {
                command
                    .env("READYOURVID_LLM_BASE_URL", url)
                    .env("READYOURVID_LLM_MODEL", "test-model")
                    .env("READYOURVID_LLM_API_KEY", "test-secret-key");
            }
            None => {
                command
                    .env_remove("READYOURVID_LLM_BASE_URL")
                    .env_remove("READYOURVID_LLM_MODEL")
                    .env_remove("READYOURVID_LLM_API_KEY");
            }
        }
        command
    }

    pub fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    /// Stop the child and prove the port is free again.
    pub fn stop_and_assert_free(&mut self) {
        self.stop();
        for _ in 0..100 {
            if TcpListener::bind(("127.0.0.1", self.port)).is_ok() {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!(
            "port {} is still in use after stopping the server",
            self.port
        );
    }
}

/// Poll until the child accepts a loopback connection, or exits. A bounded loop, not a fixed
/// sleep, so a slow start is tolerated and a failed child is retried with a new port.
fn wait_until_listening(child: &mut Child, probe_ip: IpAddr, port: u16) -> bool {
    for _ in 0..LISTEN_POLLS {
        if child.try_wait().ok().flatten().is_some() {
            return false;
        }
        if TcpStream::connect((probe_ip, port)).is_ok() {
            return true;
        }
        thread::sleep(Duration::from_millis(10));
    }
    false
}

impl Drop for WebServer {
    fn drop(&mut self) {
        self.stop();
    }
}
