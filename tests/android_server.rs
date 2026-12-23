//! Host lifecycle tests for the embedded server started by `start_server_async`.
//!
//! Every test uses a missing or temporary config path and loopback-only sockets, so nothing
//! reaches the real network or touches a user config.

mod common;

use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, TcpListener};
use std::path::PathBuf;

use common::{MockServer, TempDir, model_catalogue_json, send_text_with_retry, write_file};
use readyourvid::error::Error;
use readyourvid::web::{ServerHandle, start_server_async};
use reqwest::StatusCode;

const LOOPBACK: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

fn missing_config(temp: &TempDir) -> PathBuf {
    temp.path().join("missing-readyourvid.toml")
}

async fn get_text(port: u16, path: &str) -> (StatusCode, String) {
    let client = reqwest::Client::new();
    let url = format!("http://127.0.0.1:{port}{path}");
    send_text_with_retry(|| client.get(&url).send())
        .await
        .unwrap_or_else(|error| panic!("GET {url} failed: {error}"))
}

async fn stop_server_cleanly(mut handle: ServerHandle) {
    handle.shutdown();
    handle
        .wait_async()
        .await
        .expect("the server task finishes without an error");
}

fn assert_port_is_free(port: u16) {
    let listener = TcpListener::bind(("127.0.0.1", port))
        .unwrap_or_else(|error| panic!("port {port} should be free after shutdown: {error}"));
    drop(listener);
}

#[tokio::test]
async fn start_server_on_ephemeral_port_serves_the_home_forms() {
    let temp = TempDir::new("android-server-home");
    let handle = start_server_async(LOOPBACK, 0, Some(missing_config(&temp)), None)
        .await
        .expect("start the embedded server");
    let port = handle.port;

    assert_ne!(port, 0, "port 0 must resolve to an ephemeral nonzero port");

    let (status, body) = get_text(port, "/").await;
    assert_eq!(status, StatusCode::OK);
    for needle in [
        "action=\"/search\"",
        "name=\"q\"",
        "action=\"/\"",
        "name=\"url\"",
        "Read it",
        "Followed channels",
    ] {
        assert!(
            body.contains(needle),
            "home page is missing {needle:?}: {body}"
        );
    }

    stop_server_cleanly(handle).await;
    assert_port_is_free(port);
}

#[tokio::test]
async fn shutdown_stops_the_server_frees_the_port_and_is_idempotent() {
    let temp = TempDir::new("android-server-shutdown");
    let mut handle = start_server_async(LOOPBACK, 0, Some(missing_config(&temp)), None)
        .await
        .expect("start the embedded server");
    let port = handle.port;
    assert_ne!(port, 0);

    let (status, _) = get_text(port, "/").await;
    assert_eq!(status, StatusCode::OK);

    handle.shutdown();
    handle.shutdown();
    handle
        .wait_async()
        .await
        .expect("wait_async returns Ok after shutdown");

    let rebound = TcpListener::bind(("127.0.0.1", port))
        .expect("the same port can be bound again after shutdown");
    drop(rebound);
}

#[tokio::test]
async fn two_concurrent_servers_get_distinct_ports_and_stop_cleanly() {
    let first_temp = TempDir::new("android-server-first");
    let second_temp = TempDir::new("android-server-second");

    let (first, second) = tokio::try_join!(
        start_server_async(LOOPBACK, 0, Some(missing_config(&first_temp)), None),
        start_server_async(LOOPBACK, 0, Some(missing_config(&second_temp)), None),
    )
    .expect("start both embedded servers");

    let first_port = first.port;
    let second_port = second.port;
    assert_ne!(first_port, 0);
    assert_ne!(second_port, 0);
    assert_ne!(
        first_port, second_port,
        "two live servers must bind distinct ephemeral ports"
    );

    let (first_status, first_body) = get_text(first_port, "/").await;
    let (second_status, second_body) = get_text(second_port, "/").await;
    assert_eq!(first_status, StatusCode::OK);
    assert_eq!(second_status, StatusCode::OK);
    assert!(first_body.contains("name=\"url\""), "{first_body}");
    assert!(second_body.contains("name=\"url\""), "{second_body}");

    stop_server_cleanly(first).await;
    stop_server_cleanly(second).await;
    assert_port_is_free(first_port);
    assert_port_is_free(second_port);
}

#[tokio::test]
async fn sequential_start_and_stop_on_ephemeral_ports_repeats_cleanly() {
    let temp = TempDir::new("android-server-restart");

    for _ in 0..2 {
        let handle = start_server_async(LOOPBACK, 0, Some(missing_config(&temp)), None)
            .await
            .expect("start the embedded server");
        let port = handle.port;
        assert_ne!(port, 0);

        let (status, body) = get_text(port, "/").await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("name=\"url\""), "{body}");

        stop_server_cleanly(handle).await;
        assert_port_is_free(port);
    }
}

#[tokio::test]
async fn start_server_loads_the_configured_model_catalogue_dropdown() {
    const API_KEY: &str = "test-secret-key";
    let mut mock = MockServer::start(|request| {
        if request.method == "GET" && request.path == "/models" {
            (200, model_catalogue_json())
        } else {
            (404, String::new())
        }
    });
    let temp = TempDir::new("android-server-catalogue");
    let config_path = temp.path().join("readyourvid.toml");
    write_file(
        &config_path,
        &format!(
            "base_url = \"{}\"\nmodel = \"test-model\"\napi_key = \"{API_KEY}\"\n",
            mock.url()
        ),
    );

    let handle = start_server_async(LOOPBACK, 0, Some(config_path), None)
        .await
        .expect("start the embedded server with a config");
    let port = handle.port;

    let (status, body) = get_text(port, "/").await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        body.contains("id=\"model\""),
        "missing model dropdown: {body}"
    );
    assert!(
        body.contains("name=\"model\""),
        "missing model field: {body}"
    );
    assert!(
        body.contains("<option value=\"test-model\" selected>"),
        "default model is not selected: {body}"
    );
    assert!(
        body.contains("<option value=\"other-model\">"),
        "catalogue model is missing: {body}"
    );
    assert!(
        !body.contains(API_KEY),
        "the api key must never reach the page: {body}"
    );

    let requests = mock.requests();
    assert!(
        requests
            .iter()
            .any(|request| request.method == "GET" && request.path == "/models"),
        "the server should fetch the catalogue from the configured endpoint: {requests:?}"
    );

    stop_server_cleanly(handle).await;
    assert_port_is_free(port);
    mock.stop();
}

#[test]
fn android_bridge_browser_message_hides_internal_detail() {
    let error = Error::AndroidBridge {
        detail: "secret-ish internal detail".to_owned(),
    };

    let message = error.browser_message();

    assert_eq!(
        message,
        "the embedded yt-dlp bridge failed. Restart the app and retry."
    );
    assert!(
        !message.contains("secret-ish") && !message.contains("internal detail"),
        "browser message leaked the bridge detail: {message}"
    );
    assert_ne!(
        message,
        error.to_string(),
        "browser_message must not fall through to the detailed Display"
    );
}

#[tokio::test]
async fn start_server_on_an_already_bound_port_returns_a_bind_error() {
    let temp = TempDir::new("android-server-busy-port");
    let occupied = TcpListener::bind(("127.0.0.1", 0)).expect("bind an occupied loopback port");
    let port = occupied
        .local_addr()
        .expect("occupied listener address")
        .port();

    let error = match start_server_async(LOOPBACK, port, Some(missing_config(&temp)), None).await {
        Ok(mut handle) => {
            handle.shutdown();
            let _ = handle.wait_async().await;
            panic!("start_server_async succeeded on occupied port {port}");
        }
        Err(error) => error,
    };

    assert_eq!(
        error.kind(),
        ErrorKind::AddrInUse,
        "expected a bind conflict, got: {error}"
    );
    drop(occupied);
}
