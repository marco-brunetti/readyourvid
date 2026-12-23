//! Android JNI entrypoints for the embedded server and the Python yt-dlp bridge.
//!
//! Only compiled for Android. Kotlin's `NativeBridge` object calls `startServer` and
//! `stopServer`; the shared yt-dlp runner calls [`run_yt_dlp_python`] on Android instead of
//! spawning a child process.

use std::ffi::OsString;
use std::io;
use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{RecvTimeoutError, Sender};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use jni::objects::{GlobalRef, JMethodID, JObject, JString};
use jni::signature::ReturnType;
use jni::sys::{jstring, jvalue};
use jni::{JNIEnv, JavaVM};
use serde::Deserialize;

use crate::browse::{CHANNELS_FILE_NAME, set_channels_path_override};
use crate::config::CONFIG_DIR_NAME;
use crate::youtube::cache::{CACHE_DIR_NAME, set_cache_root_override};
use crate::youtube::runner::RunOutput;

const RUN_METHOD_NAME: &str = "runYtDlp";
const RUN_METHOD_SIGNATURE: &str = "(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;";
const SERVER_THREAD_NAME: &str = "readyourvid-server";
const SERVER_START_TIMEOUT: Duration = Duration::from_secs(60);
const SERVER_STOP_TIMEOUT: Duration = Duration::from_secs(5);
const JOIN_POLL_INTERVAL: Duration = Duration::from_millis(25);

struct BridgeTarget {
    object: GlobalRef,
    method_id: JMethodID,
}

struct RunningServer {
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    join: Option<std::thread::JoinHandle<()>>,
}

static JAVA_VM: OnceLock<JavaVM> = OnceLock::new();
static BRIDGE: Mutex<Option<BridgeTarget>> = Mutex::new(None);
static SERVER: Mutex<Option<RunningServer>> = Mutex::new(None);

#[derive(Deserialize)]
struct BridgeResponse {
    code: i32,
    #[serde(default)]
    stdout: String,
    #[serde(default)]
    stderr: String,
}

/// Store the JVM handle and the Kotlin `PythonBridge` object used by the yt-dlp runner.
pub(crate) fn set_bridge(env: &mut JNIEnv<'_>, bridge: &JObject<'_>) -> Result<(), String> {
    let vm = env
        .get_java_vm()
        .map_err(|error| format!("could not read the JVM handle: {error}"))?;
    let _ = JAVA_VM.set(vm);
    let class = env
        .get_object_class(bridge)
        .map_err(|error| format!("could not read the Python bridge class: {error}"))?;
    let method_id = env
        .get_method_id(class, RUN_METHOD_NAME, RUN_METHOD_SIGNATURE)
        .map_err(|error| format!("could not find the Python bridge method: {error}"))?;
    let object = env
        .new_global_ref(bridge)
        .map_err(|error| format!("could not pin the Python bridge: {error}"))?;
    let mut guard = lock_bridge();
    *guard = Some(BridgeTarget { object, method_id });
    Ok(())
}

/// Run `yt-dlp` in-process through the Kotlin `PythonBridge` object.
///
/// Arguments travel as a JSON array string and the working directory as a string; the bridge
/// returns JSON `{code, stdout, stderr}`. Any JNI or JSON failure is an `io::Error`; no panic
/// crosses the JNI boundary.
pub(crate) fn run_yt_dlp_python(
    args: &[OsString],
    directory: Option<&Path>,
) -> io::Result<RunOutput> {
    let arg_strings = args_to_strings(args)?;
    let args_json = serde_json::to_string(&arg_strings)
        .map_err(|error| bridge_error(&format!("could not encode yt-dlp arguments: {error}")))?;
    let cwd = match directory {
        Some(path) => path
            .to_str()
            .ok_or_else(|| bridge_error("the yt-dlp working directory is not valid UTF-8"))?
            .to_owned(),
        None => String::new(),
    };
    let raw = call_python_bridge(&args_json, &cwd)?;
    parse_bridge_response(&raw)
}

fn args_to_strings(args: &[OsString]) -> io::Result<Vec<String>> {
    args.iter()
        .map(|arg| {
            arg.to_str()
                .map(str::to_owned)
                .ok_or_else(|| bridge_error("a yt-dlp argument is not valid UTF-8"))
        })
        .collect()
}

fn call_python_bridge(args_json: &str, cwd: &str) -> io::Result<String> {
    let vm = JAVA_VM
        .get()
        .ok_or_else(|| bridge_error("the Android Python bridge is not ready"))?;
    let mut attach = vm
        .attach_current_thread()
        .map_err(|error| bridge_error(&format!("could not attach to the JVM: {error}")))?;
    let env = &mut *attach;
    let target = {
        let guard = lock_bridge();
        match guard.as_ref() {
            Some(target) => BridgeTarget {
                object: target.object.clone(),
                method_id: target.method_id,
            },
            None => return Err(bridge_error("the Android Python bridge is not ready")),
        }
    };
    let outcome = call_python_bridge_with_env(env, &target, args_json, cwd);
    if outcome.is_err() {
        clear_java_exception(env);
    }
    outcome
}

fn call_python_bridge_with_env(
    env: &mut JNIEnv<'_>,
    target: &BridgeTarget,
    args_json: &str,
    cwd: &str,
) -> io::Result<String> {
    let args_string = env
        .new_string(args_json)
        .map_err(|error| bridge_error(&format!("could not encode yt-dlp arguments: {error}")))?;
    let cwd_string = env.new_string(cwd).map_err(|error| {
        bridge_error(&format!("could not encode the working directory: {error}"))
    })?;
    let args_value = jvalue {
        l: args_string.as_raw(),
    };
    let cwd_value = jvalue {
        l: cwd_string.as_raw(),
    };
    // SAFETY: the stored method ID belongs to this bridge object's class for the exact
    // `runYtDlp(String, String): String` signature, and both local string references stay alive
    // for the duration of the call.
    let result = unsafe {
        env.call_method_unchecked(
            target.object.as_obj(),
            target.method_id,
            ReturnType::Object,
            &[args_value, cwd_value],
        )
    }
    .map_err(|error| bridge_error(&format!("the Python bridge call failed: {error}")))?;
    let value = result
        .l()
        .map_err(|error| bridge_error(&format!("the Python bridge returned no string: {error}")))?;
    let java_string = JString::from(value);
    let response: String = env
        .get_string(&java_string)
        .map_err(|error| bridge_error(&format!("could not read the Python bridge reply: {error}")))?
        .into();
    Ok(response)
}

fn parse_bridge_response(raw: &str) -> io::Result<RunOutput> {
    let response: BridgeResponse = serde_json::from_str(raw).map_err(|error| {
        bridge_error(&format!("the Python bridge returned invalid JSON: {error}"))
    })?;
    Ok(RunOutput {
        stdout: response.stdout.into_bytes(),
        stderr: response.stderr.into_bytes(),
        exit_code: Some(response.code),
    })
}

fn clear_java_exception(env: &mut JNIEnv<'_>) {
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_clear();
    }
}

fn bridge_error(message: &str) -> io::Error {
    io::Error::other(message.to_owned())
}

fn read_java_string(env: &mut JNIEnv<'_>, value: &JString<'_>) -> Result<String, String> {
    let java_str = env
        .get_string(value)
        .map_err(|_| "could not read the app's server settings".to_owned())?;
    Ok(java_str.into())
}

fn configure_paths(home_dir: &str, cache_dir: &str) -> Result<(), String> {
    std::fs::create_dir_all(home_dir)
        .map_err(|_| "could not prepare the app home directory".to_owned())?;
    std::fs::create_dir_all(cache_dir)
        .map_err(|_| "could not prepare the app cache directory".to_owned())?;
    set_cache_root_override(PathBuf::from(cache_dir).join(CACHE_DIR_NAME));
    set_channels_path_override(
        PathBuf::from(home_dir)
            .join(CONFIG_DIR_NAME)
            .join(CHANNELS_FILE_NAME),
    );
    Ok(())
}

fn start_server_impl(
    env: &mut JNIEnv<'_>,
    config_path: &JString<'_>,
    home_dir: &JString<'_>,
    cache_dir: &JString<'_>,
    bridge: &JObject<'_>,
) -> Result<u16, String> {
    let config_path = read_java_string(env, config_path)?;
    let home_dir = read_java_string(env, home_dir)?;
    let cache_dir = read_java_string(env, cache_dir)?;

    stop_server_impl()?;
    set_bridge(env, bridge)?;
    configure_paths(&home_dir, &cache_dir)?;

    let (port_tx, port_rx) = std::sync::mpsc::channel::<Result<u16, String>>();
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();

    let config_path = PathBuf::from(config_path);
    let join = std::thread::Builder::new()
        .name(SERVER_THREAD_NAME.to_owned())
        .spawn(move || run_server_thread(config_path, port_tx, shutdown_rx))
        .map_err(|error| format!("could not start the server thread: {error}"))?;

    match port_rx.recv_timeout(SERVER_START_TIMEOUT) {
        Ok(Ok(port)) => {
            let mut guard = lock_server();
            *guard = Some(RunningServer {
                stop: Some(shutdown_tx),
                join: Some(join),
            });
            Ok(port)
        }
        Ok(Err(message)) => {
            let _ = join.join();
            Err(message)
        }
        Err(RecvTimeoutError::Timeout) => {
            let _ = shutdown_tx.send(());
            Err("the embedded server did not start in time".to_owned())
        }
        Err(RecvTimeoutError::Disconnected) => {
            let _ = join.join();
            Err("the embedded server thread stopped before reporting a port".to_owned())
        }
    }
}

fn stop_server_impl() -> Result<(), String> {
    let running = lock_server().take();
    let Some(running) = running else {
        return Ok(());
    };
    if let Some(stop) = running.stop {
        let _ = stop.send(());
    }
    if let Some(join) = running.join {
        let _ = join_with_timeout(join, SERVER_STOP_TIMEOUT);
    }
    Ok(())
}

/// Wait for the server thread up to `timeout`; a timed-out thread is detached after its shutdown
/// signal so stopping never blocks indefinitely on an in-flight generation.
fn join_with_timeout(join: std::thread::JoinHandle<()>, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while !join.is_finished() {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(JOIN_POLL_INTERVAL);
    }
    join.join().is_ok()
}

fn run_server_thread(
    config_path: PathBuf,
    port_tx: Sender<Result<u16, String>>,
    shutdown_rx: tokio::sync::oneshot::Receiver<()>,
) {
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("readyourvid-worker")
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            let _ = port_tx.send(Err(format!("could not start the async runtime: {error}")));
            return;
        }
    };
    runtime.block_on(async move {
        let mut handle = match crate::web::start_server_async(
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            0,
            Some(config_path),
            None,
        )
        .await
        {
            Ok(handle) => handle,
            Err(error) => {
                let _ = port_tx.send(Err(format!("could not start the local server: {error}")));
                return;
            }
        };
        if port_tx.send(Ok(handle.port)).is_err() {
            handle.shutdown();
            let _ = handle.wait_async().await;
            return;
        }
        let _ = shutdown_rx.await;
        handle.shutdown();
        let _ = handle.wait_async().await;
    });
}

fn lock_bridge() -> MutexGuard<'static, Option<BridgeTarget>> {
    BRIDGE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn lock_server() -> MutexGuard<'static, Option<RunningServer>> {
    SERVER.lock().unwrap_or_else(PoisonError::into_inner)
}

fn respond(env: &mut JNIEnv<'_>, payload: String) -> jstring {
    match env.new_string(payload) {
        Ok(value) => value.into_raw(),
        Err(_) => std::ptr::null_mut(),
    }
}

fn json_error(message: &str) -> String {
    serde_json::json!({ "error": message }).to_string()
}

/// Start the embedded Axum server on `127.0.0.1:0` and return `{"port":N}` or `{"error":"..."}`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_readyourvid_app_NativeBridge_startServer(
    mut env: JNIEnv<'_>,
    _this: JObject<'_>,
    config_path: JString<'_>,
    home_dir: JString<'_>,
    cache_dir: JString<'_>,
    bridge: JObject<'_>,
) -> jstring {
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        start_server_impl(&mut env, &config_path, &home_dir, &cache_dir, &bridge)
    }));
    let payload = match outcome {
        Ok(Ok(port)) => format!("{{\"port\":{port}}}"),
        Ok(Err(message)) => json_error(&message),
        Err(_) => json_error("the embedded server failed to start"),
    };
    respond(&mut env, payload)
}

/// Stop the embedded server and return `{"ok":true}` or `{"error":"..."}`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_readyourvid_app_NativeBridge_stopServer(
    mut env: JNIEnv<'_>,
    _this: JObject<'_>,
) -> jstring {
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(stop_server_impl));
    let payload = match outcome {
        Ok(Ok(())) => "{\"ok\":true}".to_owned(),
        Ok(Err(message)) => json_error(&message),
        Err(_) => json_error("the embedded server failed to stop"),
    };
    respond(&mut env, payload)
}
