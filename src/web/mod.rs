//! Web surface: axum router, handlers, and article cache.
//!
//! Serves the paste form, the article page, and the SSE stream. The default bind is loopback; an
//! explicit `--host` can expose it on a LAN address. The `Host` and `Origin` guards accept
//! loopback names and IP literals with the bound port, and reject domain names so DNS rebinding
//! stays blocked. All model output is escaped at the template boundary; prose Markdown links are
//! converted only when they match the pipeline's timestamp citation shape, and the link target is
//! rebuilt from the video ID and seconds rather than trusted from the model.

pub mod cache;
pub mod stream;

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::path::PathBuf;
use std::sync::{Arc, PoisonError, RwLock};

use askama::Template;
use axum::{
    Form, Router,
    extract::{Path, Request, State},
    http::{HeaderMap, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
};
use serde::Deserialize;

use crate::article::{self, Article};
use crate::browse::{self, FollowedChannel, VideoSummary};
use crate::config::{self, LlmProvider};
use crate::llm::{self, ModelInfo};
use crate::oauth::{self, OAuthEndpoints, OAuthStateStore};
use crate::transcript::format_timestamp;
use crate::web::cache::{ArticleCache, SessionTotals};
use crate::web::stream::sse_response;
use crate::youtube::{self, VideoInfo, parse_video_id};
use crate::{
    CancelToken, Error, OutputFormat, RunOptions, generate_article_async,
    generate_article_with_config_async,
};

/// Default port for `readyourvid serve` (decision 6).
pub const DEFAULT_PORT: u16 = 3000;

/// Default bind host for `readyourvid serve`: loopback, so the server is private to this machine.
pub const DEFAULT_HOST: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

/// A handle to the running embedded server.
///
/// `port` is the port the listener actually bound, which differs from the requested port when
/// port 0 lets the OS choose an ephemeral one.
pub struct ServerHandle {
    /// The port the server is listening on.
    pub port: u16,
    shutdown: Option<tokio::sync::oneshot::Sender<()>>,
    join: tokio::task::JoinHandle<std::io::Result<()>>,
}

impl ServerHandle {
    /// Ask the server to stop accepting connections and finish in-flight requests.
    pub fn shutdown(&mut self) {
        if let Some(sender) = self.shutdown.take() {
            let _ = sender.send(());
        }
    }

    /// Wait for the server task to finish and return its result.
    ///
    /// The shutdown sender is kept alive while waiting, so a caller that never calls
    /// [`ServerHandle::shutdown`] waits until the server stops on its own.
    pub async fn wait_async(self) -> std::io::Result<()> {
        let ServerHandle {
            shutdown,
            join,
            port: _,
        } = self;
        let result = join.await;
        drop(shutdown);
        match result {
            Ok(result) => result,
            Err(error) => Err(std::io::Error::other(error)),
        }
    }
}

/// Bind `host:port` and serve until the process stops.
///
/// Prints the bound URL, a detected LAN URL when bound to a wildcard address, and a warning when
/// the bind is not loopback.
pub async fn serve_async(
    host: IpAddr,
    port: u16,
    config_path: Option<std::path::PathBuf>,
    model: Option<String>,
) -> std::io::Result<()> {
    start_server_async(host, port, config_path, model)
        .await?
        .wait_async()
        .await
}

/// Bind `host:port`, build the router, and start serving on a background task.
///
/// Returns a handle with the actual bound port and a graceful shutdown path. This is the shared
/// entry for the desktop `readyourvid serve` command and the Android JNI server lifecycle.
pub async fn start_server_async(
    host: IpAddr,
    port: u16,
    config_path: Option<std::path::PathBuf>,
    model: Option<String>,
) -> std::io::Result<ServerHandle> {
    let model_override = normalize_model_override(model.as_deref());
    let snapshot =
        load_initial_model_snapshot_async(config_path.as_deref(), model_override.as_deref()).await;
    // OAuth needs a writable config path even when the serve command omitted `--config`. Keep
    // it separate from `config_path` so generation still treats an absent path as env/default
    // resolution instead of requiring the placeholder file to exist.
    let oauth_config_path = config::resolve_oauth_config_path(config_path.as_deref());
    let listener = tokio::net::TcpListener::bind(SocketAddr::new(host, port)).await?;
    // Port 0 lets the OS choose an ephemeral port, so read back the real one before seeding the
    // guards and printing the banner; otherwise every request is refused as a foreign host.
    let bound = listener.local_addr()?;
    print_banner(bound);
    let state = AppState {
        cache: ArticleCache::new(),
        session: SessionTotals::new(),
        guard: HostGuard {
            bound_host: bound.ip(),
            port: bound.port(),
        },
        config_path,
        oauth_config_path,
        model_override,
        model_state: Arc::new(ModelState::new(snapshot)),
        should_reload_model_config: true,
        oauth: OAuthStateStore::default(),
    };
    let router = build_router(state);
    let (shutdown_sender, shutdown_receiver) = tokio::sync::oneshot::channel();
    let join = tokio::spawn(async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(async move {
                let _ = shutdown_receiver.await;
            })
            .await
    });
    Ok(ServerHandle {
        port: bound.port(),
        shutdown: Some(shutdown_sender),
        join,
    })
}

fn normalize_model_override(model: Option<&str>) -> Option<String> {
    model
        .map(str::trim)
        .filter(|model| !model.is_empty())
        .map(str::to_owned)
}

fn fallback_model_snapshot(model_override: Option<&str>) -> ModelSnapshot {
    ModelSnapshot {
        provider: LlmProvider::default(),
        default_model: normalize_model_override(model_override),
        catalogue: Vec::new(),
        signature: None,
        config: None,
    }
}

async fn load_initial_model_snapshot_async(
    config_path: Option<&std::path::Path>,
    model_override: Option<&str>,
) -> ModelSnapshot {
    match config::load_with_path_and_model(config_path, model_override) {
        Ok(config) => {
            let provider = config.provider;
            let default_model = Some(config.llm.model.clone());
            let catalogue = llm::fetch_models_for_config_async(&config).await;
            // A catalogue fetch may refresh ChatGPT tokens and rewrite the credential file;
            // record the post-fetch identity so the next request does not reload again.
            let signature = ConfigSignature::from_config(&config);
            ModelSnapshot {
                provider,
                default_model,
                catalogue,
                signature: Some(signature),
                config: Some(config),
            }
        }
        Err(_) => fallback_model_snapshot(model_override),
    }
}

/// Print the URLs a human can use, plus a warning when the server is reachable off this machine.
///
/// stderr keeps stdout clean, so the banner never mixes with article output.
fn print_banner(bound: SocketAddr) {
    let port = bound.port();
    eprintln!("readyourvid: listening on {}", socket_url(bound));
    if bound.ip().is_unspecified() {
        match detect_lan_ip() {
            Some(lan) => eprintln!("readyourvid: on this network, open http://{lan}:{port}/"),
            None => eprintln!(
                "readyourvid: could not detect a LAN address; find this machine's address and open \
                 http://<address>:{port}/"
            ),
        }
    }
    if !bound.ip().is_loopback() {
        eprintln!(
            "readyourvid: warning: there is no authentication; anyone who can reach this address on this \
             network can use the server."
        );
    }
}

/// The primary outbound IPv4 address, or `None` when the machine has no default route.
///
/// Connecting a UDP socket sends no packets: it only asks the kernel which local address it would
/// use to reach `8.8.8.8`, which is the address a phone on the same network can reach.
fn detect_lan_ip() -> Option<IpAddr> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("8.8.8.8:80").ok()?;
    let address = socket.local_addr().ok()?.ip();
    if address.is_unspecified() || address.is_loopback() {
        None
    } else {
        Some(address)
    }
}

/// `http://host:port/` for a socket address, bracketing an IPv6 literal.
fn socket_url(address: SocketAddr) -> String {
    format!("http://{address}/")
}

/// Build the router over a cache. Exposed so tests can drive it on their own listener.
///
/// `host` and `port` seed the `Host` and `Origin` guards so they accept exactly the authority the
/// server was bound to, plus loopback.
pub fn router(cache: ArticleCache, host: IpAddr, port: u16) -> Router {
    router_with_options(cache, host, port, None, None)
}

/// Build the router with the `serve` config path and model override carried into each run.
///
/// The config is loaded synchronously for the initial provider and default model. The catalogue
/// is fetched lazily on the first request that needs it, and reloaded whenever the config
/// signature changes. [`router`] carries no config path, so it keeps the empty-catalogue
/// behaviour tests rely on.
pub fn router_with_options(
    cache: ArticleCache,
    host: IpAddr,
    port: u16,
    config_path: Option<std::path::PathBuf>,
    model: Option<String>,
) -> Router {
    let model_override = normalize_model_override(model.as_deref());
    let (snapshot, should_reload_model_config) = match config_path.as_deref() {
        Some(path) => {
            match config::load_with_path_and_model(Some(path), model_override.as_deref()) {
                Ok(config) => {
                    let provider = config.provider;
                    let default_model = Some(config.llm.model.clone());
                    (
                        ModelSnapshot {
                            provider,
                            default_model,
                            catalogue: Vec::new(),
                            // Force the first request to refresh the catalogue from this config.
                            signature: None,
                            config: Some(config),
                        },
                        true,
                    )
                }
                Err(_) => (fallback_model_snapshot(model_override.as_deref()), true),
            }
        }
        None => (fallback_model_snapshot(model_override.as_deref()), false),
    };
    let oauth_config_path = config_path.clone();
    build_router(AppState {
        cache,
        session: SessionTotals::new(),
        guard: HostGuard {
            bound_host: host,
            port,
        },
        config_path,
        oauth_config_path,
        model_override,
        model_state: Arc::new(ModelState::new(snapshot)),
        should_reload_model_config,
        oauth: OAuthStateStore::default(),
    })
}

fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/", get(index).post(submit))
        .route("/search", get(search))
        .route("/channels", post(add_channel))
        .route("/channels/{channel_id}/delete", post(delete_channel))
        .route("/channel/{channel_id}", get(channel_page))
        .route("/prepare/{video_id}", get(prepare_page))
        .route("/article/{video_id}", get(article_page))
        .route("/api/article/{video_id}/stream", get(article_stream))
        .route("/api/article/{video_id}/cancel", post(cancel_article))
        .route("/oauth/chatgpt/start", get(oauth_chatgpt_start))
        .route("/auth/callback", get(oauth_chatgpt_callback))
        .route("/oauth/openrouter/start", get(oauth_openrouter_start))
        .route("/oauth/openrouter/callback", get(oauth_openrouter_callback))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            require_allowed_host,
        ))
        .with_state(state)
}

#[derive(Clone, PartialEq, Eq)]
struct CredentialFileSignature {
    len: u64,
    hash: u64,
}

fn credential_file_signature(path: Option<&std::path::Path>) -> Option<CredentialFileSignature> {
    let bytes = std::fs::read(path?).ok()?;
    let mut hasher = DefaultHasher::new();
    bytes.hash(&mut hasher);
    Some(CredentialFileSignature {
        len: bytes.len() as u64,
        hash: hasher.finish(),
    })
}

#[derive(Clone, PartialEq, Eq)]
struct ConfigSignature {
    config: config::Config,
    oauth_credentials: Option<CredentialFileSignature>,
}

impl ConfigSignature {
    fn from_config(config: &config::Config) -> Self {
        Self {
            config: config.clone(),
            oauth_credentials: credential_file_signature(config.oauth_credentials_path.as_deref()),
        }
    }
}

#[derive(Clone)]
struct ModelSnapshot {
    provider: LlmProvider,
    default_model: Option<String>,
    catalogue: Vec<ModelInfo>,
    signature: Option<ConfigSignature>,
    config: Option<config::Config>,
}

struct ModelState {
    snapshot: RwLock<ModelSnapshot>,
    reload_lock: tokio::sync::Mutex<()>,
}

impl ModelState {
    fn new(snapshot: ModelSnapshot) -> Self {
        Self {
            snapshot: RwLock::new(snapshot),
            reload_lock: tokio::sync::Mutex::new(()),
        }
    }

    fn snapshot(&self) -> ModelSnapshot {
        self.snapshot
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn replace(&self, snapshot: ModelSnapshot) {
        *self
            .snapshot
            .write()
            .unwrap_or_else(PoisonError::into_inner) = snapshot;
    }
}

#[derive(Clone)]
struct AppState {
    cache: ArticleCache,
    session: SessionTotals,
    guard: HostGuard,
    config_path: Option<PathBuf>,
    oauth_config_path: Option<PathBuf>,
    model_override: Option<String>,
    model_state: Arc<ModelState>,
    should_reload_model_config: bool,
    oauth: OAuthStateStore,
}

impl AppState {
    async fn model_snapshot_async(&self) -> ModelSnapshot {
        self.reload_model_snapshot_if_needed_async(false).await
    }

    /// Reload the model snapshot and catalogue after an OAuth callback, even when the
    /// config signature is unchanged.
    async fn refresh_model_snapshot_async(&self) -> ModelSnapshot {
        self.reload_model_snapshot_if_needed_async(true).await
    }

    async fn reload_model_snapshot_if_needed_async(&self, force_reload: bool) -> ModelSnapshot {
        let current = self.model_state.snapshot();
        if !self.should_reload_model_config && !force_reload {
            return current;
        }
        match config::load_with_path_and_model(
            self.config_path.as_deref(),
            self.model_override.as_deref(),
        ) {
            Ok(config) => {
                let signature = ConfigSignature::from_config(&config);
                if !force_reload && current.signature.as_ref() == Some(&signature) {
                    return current;
                }
                self.reload_model_snapshot_async(Some((config, signature)), force_reload)
                    .await
            }
            Err(_) => {
                let fallback = fallback_model_snapshot(self.model_override.as_deref());
                if !force_reload
                    && current.signature.is_none()
                    && current.provider == fallback.provider
                    && current.default_model == fallback.default_model
                    && current.catalogue.is_empty()
                {
                    return current;
                }
                self.reload_model_snapshot_async(None, force_reload).await
            }
        }
    }

    async fn reload_model_snapshot_async(
        &self,
        loaded: Option<(config::Config, ConfigSignature)>,
        force_reload: bool,
    ) -> ModelSnapshot {
        let _guard = self.model_state.reload_lock.lock().await;
        let current = self.model_state.snapshot();
        let next = match loaded {
            Some((config, signature)) => {
                if !force_reload && current.signature.as_ref() == Some(&signature) {
                    return current;
                }
                let provider = config.provider;
                let default_model = Some(config.llm.model.clone());
                let catalogue = llm::fetch_models_for_config_async(&config).await;
                // A catalogue fetch may refresh ChatGPT tokens and rewrite the credential file;
                // record the post-fetch identity so the next request does not reload again.
                let signature = ConfigSignature::from_config(&config);
                ModelSnapshot {
                    provider,
                    default_model,
                    catalogue,
                    signature: Some(signature),
                    config: Some(config),
                }
            }
            None => {
                let fallback = fallback_model_snapshot(self.model_override.as_deref());
                if !force_reload
                    && current.signature.is_none()
                    && current.provider == fallback.provider
                    && current.default_model == fallback.default_model
                    && current.catalogue.is_empty()
                {
                    return current;
                }
                fallback
            }
        };
        self.model_state.replace(next.clone());
        next
    }
}

/// The authorities this server answers to.
///
/// `bound_host` is the address `readyourvid serve` bound (or the wildcard it bound), and `port` is the
/// bound port. Both guards compare against these.
#[derive(Clone)]
struct HostGuard {
    bound_host: IpAddr,
    port: u16,
}

impl HostGuard {
    /// Whether a `Host` header names this server: a loopback name, or an IP literal with the bound
    /// port under the rules in [`HostGuard::is_allowed_host`].
    fn is_allowed_authority(&self, authority: &str) -> bool {
        match split_authority(authority) {
            Some((host, port)) => port == self.port && self.is_allowed_host(&host),
            None => false,
        }
    }

    /// Whether a host name is one this server answers to.
    ///
    /// `localhost` and any loopback IP literal are always accepted. A wildcard bind accepts any IP
    /// literal, because the user asked to serve every interface. A specific bind accepts only its
    /// own address. A domain name is never accepted: DNS rebinding needs the browser to send an
    /// attacker-controlled name, and an IP literal cannot be forged that way.
    fn is_allowed_host(&self, host: &str) -> bool {
        if host.eq_ignore_ascii_case("localhost") {
            return true;
        }
        let Ok(address) = host.parse::<IpAddr>() else {
            return false;
        };
        address.is_loopback() || self.bound_host.is_unspecified() || address == self.bound_host
    }

    /// Whether an `Origin` header is same-origin with this server.
    ///
    /// The scheme must be `http`, and the authority follows the same rule as the `Host` guard.
    fn is_allowed_origin(&self, origin: &str) -> bool {
        match origin.split_once("://") {
            Some((scheme, authority)) => {
                scheme.eq_ignore_ascii_case("http") && self.is_allowed_authority(authority)
            }
            None => false,
        }
    }

    /// Whether an authority names the loopback listener on this server's bound port.
    ///
    /// OAuth routes use this stricter rule on top of requiring a `127.0.0.1` bind, because the
    /// hardcoded OAuth redirect URI targets `127.0.0.1` on the bound port.
    fn is_loopback_authority(&self, authority: &str) -> bool {
        match split_authority(authority) {
            Some((host, port)) => {
                port == self.port
                    && (host.eq_ignore_ascii_case("localhost")
                        || host
                            .parse::<IpAddr>()
                            .is_ok_and(|address| address.is_loopback()))
            }
            None => false,
        }
    }
}

/// Split an `authority` such as `127.0.0.1:3000` or `[::1]:3000` into a host and a port.
///
/// Returns `None` when the port is missing or not a number, which also rejects a bare host name.
fn split_authority(authority: &str) -> Option<(String, u16)> {
    if let Some(rest) = authority.strip_prefix('[') {
        let (host, after) = rest.split_once(']')?;
        let port = after.strip_prefix(':')?.parse().ok()?;
        Some((host.to_owned(), port))
    } else {
        let (host, port) = authority.rsplit_once(':')?;
        Some((host.to_owned(), port.parse().ok()?))
    }
}

/// Reject requests whose `Host` is not this server.
///
/// A browser on the same machine resolves `127.0.0.1` and `localhost`; a phone uses a LAN IP
/// literal. A foreign name that resolves to this address (DNS rebinding) would otherwise reach
/// the server with the attacker's `Host`, so a domain name is refused with 400.
async fn require_allowed_host(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    let is_allowed = request
        .headers()
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|authority| state.guard.is_allowed_authority(authority));
    if is_allowed {
        next.run(request).await
    } else {
        bad_request("Requests must use this server's host and port.")
    }
}

/// Whether a state-changing or resource-consuming request comes from another origin.
///
/// `POST /` starts a generation and `GET .../stream` starts one too, so both call this. A
/// cross-origin page can reach this server (for example an `<img>` pointing at the stream) while
/// the browser sends this server's `Host`, so [`require_allowed_host`] alone cannot stop it. The
/// rule is:
///
/// - `Sec-Fetch-Site: same-origin` or `none` is accepted.
/// - Any other `Sec-Fetch-Site` value (`cross-site`, `same-site`, or unknown) is refused.
/// - When `Sec-Fetch-Site` is absent, `Origin` decides: absent is accepted (curl and older
///   clients send neither), and present is accepted only when it is same-origin per
///   [`HostGuard::is_allowed_origin`].
///
/// `GET /` remains unguarded because it renders only local state and calls no `yt-dlp`. Routes
/// that call `yt-dlp` or start, stream, or stop a generation (`/search`, `/channel`,
/// `/prepare`, `/article`, the stream and cancel routes, and form submissions) call this.
fn is_cross_origin(headers: &HeaderMap, guard: &HostGuard) -> bool {
    match headers
        .get("sec-fetch-site")
        .and_then(|value| value.to_str().ok())
    {
        Some(value)
            if value.eq_ignore_ascii_case("same-origin") || value.eq_ignore_ascii_case("none") =>
        {
            false
        }
        Some(_) => true,
        None => headers
            .get(header::ORIGIN)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|origin| !guard.is_allowed_origin(origin)),
    }
}

fn oauth_loopback_request(state: &AppState, request: &Request) -> bool {
    state.guard.bound_host == IpAddr::V4(Ipv4Addr::LOCALHOST)
        && request
            .headers()
            .get(header::HOST)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|authority| state.guard.is_loopback_authority(authority))
}

fn oauth_loopback_error() -> Response {
    oauth::error_page(
        StatusCode::BAD_REQUEST,
        "OAuth routes are only available from loopback on 127.0.0.1. Bind the server to \
         127.0.0.1 (the default for `readyourvid serve`) and try again.",
    )
    .into_response()
}

async fn oauth_chatgpt_start(State(state): State<AppState>, request: Request) -> Response {
    if !oauth_loopback_request(&state, &request) {
        return oauth_loopback_error();
    }
    oauth::start_chatgpt_async(
        &state.oauth,
        state.oauth_config_path.as_deref(),
        state.guard.port,
        &OAuthEndpoints::default(),
    )
    .await
    .into_response()
}

async fn oauth_chatgpt_callback(State(state): State<AppState>, request: Request) -> Response {
    if !oauth_loopback_request(&state, &request) {
        return oauth_loopback_error();
    }
    let result = oauth::callback_chatgpt_async(
        &state.oauth,
        request.uri().query().unwrap_or(""),
        &OAuthEndpoints::default(),
    )
    .await;
    if result.status == StatusCode::OK {
        let _ = state.refresh_model_snapshot_async().await;
    }
    result.into_response()
}

async fn oauth_openrouter_start(State(state): State<AppState>, request: Request) -> Response {
    if !oauth_loopback_request(&state, &request) {
        return oauth_loopback_error();
    }
    oauth::start_openrouter_async(
        &state.oauth,
        state.oauth_config_path.as_deref(),
        state.guard.port,
        &OAuthEndpoints::default(),
    )
    .await
    .into_response()
}

async fn oauth_openrouter_callback(State(state): State<AppState>, request: Request) -> Response {
    if !oauth_loopback_request(&state, &request) {
        return oauth_loopback_error();
    }
    let result = oauth::callback_openrouter_async(
        &state.oauth,
        request.uri().query().unwrap_or(""),
        &OAuthEndpoints::default(),
    )
    .await;
    if result.status == StatusCode::OK {
        let _ = state.refresh_model_snapshot_async().await;
    }
    result.into_response()
}

fn cache_model_key(provider: LlmProvider, model: &str) -> String {
    format!("{}:{model}", provider.as_str())
}

fn qualified_cache_model(snapshot: &ModelSnapshot, model: Option<&str>) -> String {
    model
        .map(|model| cache_model_key(snapshot.provider, model))
        .unwrap_or_default()
}

#[derive(Debug, Deserialize)]
struct IndexForm {
    url: String,
    #[serde(default)]
    model: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ChannelForm {
    #[serde(default)]
    channel: String,
}

#[derive(Template)]
#[template(path = "index.html")]
struct IndexTemplate {
    error: Option<String>,
    channels: Vec<ChannelView>,
    channels_error: Option<String>,
    has_channels: bool,
    has_catalogue: bool,
    models: Vec<ModelOptionView>,
    default_model: Option<String>,
    session_tokens: String,
    session_cost: Option<String>,
}

#[derive(Template)]
#[template(path = "search.html")]
struct SearchTemplate {
    query: String,
    error: Option<String>,
    has_videos: bool,
    show_empty: bool,
    videos: Vec<VideoCardView>,
    session_tokens: String,
    session_cost: Option<String>,
}

#[derive(Template)]
#[template(path = "channel.html")]
struct ChannelTemplate {
    title: String,
    error: Option<String>,
    has_videos: bool,
    show_empty: bool,
    videos: Vec<VideoCardView>,
    session_tokens: String,
    session_cost: Option<String>,
}

struct ChannelView {
    id: String,
    title: String,
}

struct VideoCardView {
    video_id: String,
    title: String,
    channel: String,
    duration_label: Option<String>,
    views_label: Option<String>,
}

struct ModelOptionView {
    id: String,
    label: String,
    is_default: bool,
}

#[derive(Template)]
#[template(path = "article.html")]
struct ArticleTemplate {
    title: String,
    url: String,
    video_id: String,
    model: Option<String>,
    language: Option<String>,
    language_code: Option<String>,
    section_count: Option<usize>,
    segmentation: Option<String>,
    tokens: Option<String>,
    cost: Option<String>,
    summary: String,
    key_points: Vec<String>,
    sections: Vec<SectionView>,
    streaming: bool,
    session_tokens: String,
    session_cost: Option<String>,
}

#[derive(Template)]
#[template(path = "prepare.html")]
struct PrepareTemplate {
    video_id: String,
    title: String,
    url: String,
    error: Option<String>,
    model: Option<String>,
    original_options: Vec<LanguageOptionView>,
    translated_options: Vec<LanguageOptionView>,
    has_original_options: bool,
    has_translated_options: bool,
    has_options: bool,
    retry_url: String,
    session_tokens: String,
    session_cost: Option<String>,
}

struct LanguageOptionView {
    code: String,
    label: String,
    selected: bool,
}

struct SectionView {
    title: String,
    range_label: String,
    range_url: String,
    parts: Vec<ProsePart>,
}

struct ProsePart {
    is_link: bool,
    text: String,
    url: String,
}

impl ProsePart {
    fn text(text: &str) -> Self {
        Self {
            is_link: false,
            text: text.to_owned(),
            url: String::new(),
        }
    }

    fn link(text: &str, url: &str) -> Self {
        Self {
            is_link: true,
            text: text.to_owned(),
            url: url.to_owned(),
        }
    }
}

const UNKNOWN_MODEL_MESSAGE: &str =
    "That model is not in the endpoint's model list. Choose one of the listed models.";

async fn index(State(state): State<AppState>) -> Response {
    let snapshot = state.model_snapshot_async().await;
    render(&index_template(&state, &snapshot, None))
}

async fn search(State(state): State<AppState>, request: Request) -> Response {
    if is_cross_origin(request.headers(), &state.guard) {
        return bad_request("Cross-origin search requests are not allowed.");
    }
    let raw_query = match query_parameter(&request, "q") {
        Ok(Some(query)) => query,
        Ok(None) => {
            return render_status(
                &search_error_template(&state, Error::EmptySearchQuery.browser_message()),
                StatusCode::BAD_REQUEST,
            );
        }
        Err(()) => {
            return render_status(
                &search_error_template(
                    &state,
                    "The search query is not valid. Paste plain text or a YouTube link.".to_owned(),
                ),
                StatusCode::BAD_REQUEST,
            );
        }
    };
    let query = match browse::validate_search_query(&raw_query) {
        Ok(query) => query,
        Err(error) => {
            return render_status(
                &search_error_template(&state, error.browser_message()),
                StatusCode::BAD_REQUEST,
            );
        }
    };
    if let Ok(video_id) = parse_video_id(&query) {
        return Redirect::to(&format!("/prepare/{video_id}")).into_response();
    }
    match browse::search_async(&query).await {
        Ok(videos) => {
            let cards = video_card_views(&videos);
            let template = SearchTemplate {
                query,
                error: None,
                has_videos: !cards.is_empty(),
                show_empty: cards.is_empty(),
                videos: cards,
                session_tokens: session_tokens(&state.session),
                session_cost: session_cost(&state.session),
            };
            render(&template)
        }
        Err(error) => {
            let template = SearchTemplate {
                query,
                error: Some(error.browser_message()),
                has_videos: false,
                show_empty: false,
                videos: Vec::new(),
                session_tokens: session_tokens(&state.session),
                session_cost: session_cost(&state.session),
            };
            render(&template)
        }
    }
}

async fn add_channel(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<ChannelForm>,
) -> Response {
    if is_cross_origin(&headers, &state.guard) {
        return bad_request("Cross-origin form submissions are not allowed.");
    }
    let snapshot = state.model_snapshot_async().await;
    match browse::add_channel_async(&form.channel).await {
        Ok(()) => Redirect::to("/").into_response(),
        Err(Error::InvalidChannelInput) => render_status(
            &index_template(
                &state,
                &snapshot,
                Some(Error::InvalidChannelInput.browser_message()),
            ),
            StatusCode::BAD_REQUEST,
        ),
        Err(error) => render(&index_template(
            &state,
            &snapshot,
            Some(error.browser_message()),
        )),
    }
}

async fn delete_channel(
    State(state): State<AppState>,
    Path(channel_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    if is_cross_origin(&headers, &state.guard) {
        return bad_request("Cross-origin form submissions are not allowed.");
    }
    let snapshot = state.model_snapshot_async().await;
    match browse::remove_channel(&channel_id) {
        Ok(()) => Redirect::to("/").into_response(),
        Err(Error::InvalidChannelInput) => render_status(
            &index_template(
                &state,
                &snapshot,
                Some(Error::InvalidChannelInput.browser_message()),
            ),
            StatusCode::BAD_REQUEST,
        ),
        Err(error) => render(&index_template(
            &state,
            &snapshot,
            Some(error.browser_message()),
        )),
    }
}

async fn channel_page(
    State(state): State<AppState>,
    Path(channel_id): Path<String>,
    request: Request,
) -> Response {
    if is_cross_origin(request.headers(), &state.guard) {
        return bad_request("Cross-origin channel requests are not allowed.");
    }
    if !browse::is_valid_channel_id(&channel_id) {
        return bad_request("That is not a YouTube channel ID.");
    }
    match browse::fetch_channel_feed_async(&channel_id).await {
        Ok(feed) => {
            let cards = video_card_views(&feed.videos);
            let template = ChannelTemplate {
                title: feed.title,
                error: None,
                has_videos: !cards.is_empty(),
                show_empty: cards.is_empty(),
                videos: cards,
                session_tokens: session_tokens(&state.session),
                session_cost: session_cost(&state.session),
            };
            render(&template)
        }
        Err(error) => {
            let template = ChannelTemplate {
                title: channel_id,
                error: Some(error.browser_message()),
                has_videos: false,
                show_empty: false,
                videos: Vec::new(),
                session_tokens: session_tokens(&state.session),
                session_cost: session_cost(&state.session),
            };
            render(&template)
        }
    }
}

fn search_error_template(state: &AppState, message: String) -> SearchTemplate {
    SearchTemplate {
        query: String::new(),
        error: Some(message),
        has_videos: false,
        show_empty: false,
        videos: Vec::new(),
        session_tokens: session_tokens(&state.session),
        session_cost: session_cost(&state.session),
    }
}

async fn submit(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<IndexForm>,
) -> Response {
    if is_cross_origin(&headers, &state.guard) {
        return bad_request("Cross-origin form submissions are not allowed.");
    }
    let snapshot = state.model_snapshot_async().await;
    let model = match resolve_model(&snapshot, form.model.as_deref()) {
        Ok(model) => model,
        Err(message) => {
            let body = render(&index_template(&state, &snapshot, Some(message)));
            return (StatusCode::BAD_REQUEST, body).into_response();
        }
    };
    match parse_video_id(&form.url) {
        Ok(video_id) => {
            let location = prepare_location(&video_id, &model, snapshot.default_model.as_deref());
            Redirect::to(&location).into_response()
        }
        Err(error) => {
            let body = render(&index_template(&state, &snapshot, Some(error.to_string())));
            (StatusCode::BAD_REQUEST, body).into_response()
        }
    }
}

async fn prepare_page(
    State(state): State<AppState>,
    Path(video_id): Path<String>,
    request: Request,
) -> Response {
    if is_cross_origin(request.headers(), &state.guard) {
        return bad_request("Cross-origin prepare requests are not allowed.");
    }
    let video_id = match parse_video_id(&video_id) {
        Ok(video_id) => video_id,
        Err(_) => return bad_request("That is not a YouTube video ID."),
    };
    let requested_model = match query_model(&request) {
        Ok(model) => model,
        Err(message) => return bad_request(message),
    };
    let snapshot = state.model_snapshot_async().await;
    let model = match resolve_model(&snapshot, requested_model.as_deref()) {
        Ok(model) => model,
        Err(message) => return bad_request(message),
    };
    let has_model_query = requested_model
        .as_deref()
        .map(str::trim)
        .is_some_and(|model| !model.is_empty());
    let hidden_model = model.filter(|_| has_model_query);
    let retry_url = prepare_path(&video_id, hidden_model.as_deref());
    let video_url = format!("https://www.youtube.com/watch?v={video_id}");
    match youtube::fetch_video_metadata_async(&video_id, None).await {
        Ok(info) => {
            let title = video_title(&info, &video_id);
            let options = youtube::caption_options(&info);
            let translated = youtube::translated_language_options(&info);
            let selected_code = youtube::select_caption_language(&info, None)
                .ok()
                .map(|language| language.code);
            let original_options = original_language_views(options, selected_code.as_deref());
            let translated_options = translated_language_views(translated);
            let has_original_options = !original_options.is_empty();
            let has_translated_options = !translated_options.is_empty();
            let has_options = has_original_options || has_translated_options;
            render(&PrepareTemplate {
                video_id,
                title,
                url: video_url,
                error: None,
                model: hidden_model,
                original_options,
                translated_options,
                has_original_options,
                has_translated_options,
                has_options,
                retry_url,
                session_tokens: session_tokens(&state.session),
                session_cost: session_cost(&state.session),
            })
        }
        Err(error) => {
            let title = format!("YouTube video {video_id}");
            render(&PrepareTemplate {
                video_id,
                title,
                url: video_url,
                error: Some(error.browser_message()),
                model: hidden_model,
                original_options: Vec::new(),
                translated_options: Vec::new(),
                has_original_options: false,
                has_translated_options: false,
                has_options: false,
                retry_url,
                session_tokens: session_tokens(&state.session),
                session_cost: session_cost(&state.session),
            })
        }
    }
}

async fn article_page(
    State(state): State<AppState>,
    Path(video_id): Path<String>,
    request: Request,
) -> Response {
    if is_cross_origin(request.headers(), &state.guard) {
        return bad_request("Cross-origin article requests are not allowed.");
    }
    let video_id = match parse_video_id(&video_id) {
        Ok(video_id) => video_id,
        Err(_) => return bad_request("That is not a YouTube video ID."),
    };
    let requested_model = match query_model(&request) {
        Ok(model) => model,
        Err(message) => return bad_request(message),
    };
    let language = match query_language(&request) {
        Ok(language) => language,
        Err(message) => return bad_request(message),
    };
    let snapshot = state.model_snapshot_async().await;
    let model = match resolve_model(&snapshot, requested_model.as_deref()) {
        Ok(model) => model,
        Err(message) => return bad_request(message),
    };
    let cache_model = qualified_cache_model(&snapshot, model.as_deref());
    let cache_language = language.clone().unwrap_or_default();
    match state
        .cache
        .cached_for(&video_id, &cache_model, &cache_language)
    {
        Some(article) => render(&article_template(
            &article,
            language.as_deref(),
            &state.session,
        )),
        None => {
            let metadata_tag = language.as_deref().map(youtube::language_tag_for_code);
            let title = match youtube::fetch_video_metadata_async(&video_id, metadata_tag).await {
                Ok(info) => video_title(&info, &video_id),
                Err(_) => format!("YouTube video {video_id}"),
            };
            render(&shell_template(
                &video_id,
                title,
                model,
                language,
                &state.session,
            ))
        }
    }
}

async fn article_stream(
    State(state): State<AppState>,
    Path(video_id): Path<String>,
    request: Request,
) -> Response {
    if is_cross_origin(request.headers(), &state.guard) {
        return bad_request("Cross-origin streaming requests are not allowed.");
    }
    let video_id = match parse_video_id(&video_id) {
        Ok(video_id) => video_id,
        Err(_) => return bad_request("That is not a YouTube video ID."),
    };
    let requested_model = match query_model(&request) {
        Ok(model) => model,
        Err(message) => return bad_request(message),
    };
    let language = match query_language(&request) {
        Ok(language) => language,
        Err(message) => return bad_request(message),
    };
    let snapshot = state.model_snapshot_async().await;
    let model = match resolve_model(&snapshot, requested_model.as_deref()) {
        Ok(model) => model,
        Err(message) => return bad_request(message),
    };
    let cache_model = qualified_cache_model(&snapshot, model.as_deref());
    let cache_language = language.clone().unwrap_or_default();
    let options_video_id = video_id.clone();
    let options_model = model;
    let options_language = language;
    let config_path = state.config_path.clone();
    let preloaded_config = snapshot.config.clone().map(|mut config| {
        if let Some(model) = options_model.as_deref() {
            config.llm.model = model.to_owned();
        }
        config
    });
    let events = state.cache.stream_with_session_language_and_cancel(
        &video_id,
        &cache_model,
        &cache_language,
        move |sender, cancel| {
            let options = server_run_options(
                &options_video_id,
                config_path,
                options_model,
                options_language,
                Some(cancel),
            );
            let preloaded_config = preloaded_config;
            async move {
                match preloaded_config {
                    Some(config) => {
                        generate_article_with_config_async(&options, &config, &sender).await
                    }
                    None => generate_article_async(&options, &sender).await,
                }
            }
        },
        state.session.clone(),
    );
    sse_response(events).into_response()
}

async fn cancel_article(
    State(state): State<AppState>,
    Path(video_id): Path<String>,
    request: Request,
) -> Response {
    if is_cross_origin(request.headers(), &state.guard) {
        return bad_request("Cross-origin cancellation requests are not allowed.");
    }
    let video_id = match parse_video_id(&video_id) {
        Ok(video_id) => video_id,
        Err(_) => return bad_request("That is not a YouTube video ID."),
    };
    let requested_model = match query_model(&request) {
        Ok(model) => model,
        Err(message) => return bad_request(message),
    };
    let language = match query_language(&request) {
        Ok(language) => language,
        Err(message) => return bad_request(message),
    };
    let snapshot = state.model_snapshot_async().await;
    let model = match resolve_model(&snapshot, requested_model.as_deref()) {
        Ok(model) => model,
        Err(message) => return bad_request(message),
    };
    let cache_model = qualified_cache_model(&snapshot, model.as_deref());
    let cache_language = language.unwrap_or_default();
    let _ = state.cache.cancel(&video_id, &cache_model, &cache_language);
    StatusCode::NO_CONTENT.into_response()
}

/// Read the optional `model` query parameter from a request URI.
///
/// The project keeps axum's default feature set trimmed, so the query string is parsed here
/// rather than through the `Query` extractor. A malformed percent sequence or non-UTF-8 value
/// is a client error rather than an absent parameter.
fn query_model(request: &Request) -> std::result::Result<Option<String>, &'static str> {
    const INVALID_QUERY_MESSAGE: &str = "The model query parameter is not valid.";
    query_parameter(request, "model").map_err(|()| INVALID_QUERY_MESSAGE)
}

/// Read the optional `lang` language code from a request URI. A blank value means no override.
fn query_language(request: &Request) -> std::result::Result<Option<String>, &'static str> {
    const INVALID_QUERY_MESSAGE: &str = "The language query parameter is not valid. Use a language code such as `en`, `pt-BR`, or `fr`.";
    let Some(raw) = query_parameter(request, "lang").map_err(|()| INVALID_QUERY_MESSAGE)? else {
        return Ok(None);
    };
    let language = raw.trim();
    if language.is_empty() {
        return Ok(None);
    }
    if !youtube::is_valid_language_code(language) {
        return Err(INVALID_QUERY_MESSAGE);
    }
    Ok(Some(language.to_owned()))
}

fn query_parameter(request: &Request, wanted: &str) -> std::result::Result<Option<String>, ()> {
    let Some(query) = request.uri().query() else {
        return Ok(None);
    };
    for pair in query.split('&') {
        let Some((key, value)) = pair.split_once('=') else {
            continue;
        };
        if key != wanted {
            continue;
        }
        let decoded = percent_decode_query(value).ok_or(())?;
        return Ok(Some(decoded));
    }
    Ok(None)
}

fn percent_decode_query(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                decoded.push(b' ');
                index += 1;
            }
            b'%' => {
                let high = hex_value(*bytes.get(index + 1)?)?;
                let low = hex_value(*bytes.get(index + 2)?)?;
                decoded.push((high << 4) | low);
                index += 3;
            }
            byte => {
                decoded.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8(decoded).ok()
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Resolve the requested model against the catalogue and the configured default.
///
/// An absent or blank value means the configured default. When the catalogue is non-empty, a
/// named model must appear in it or equal the configured default, which providers may omit from
/// the catalogue; when the catalogue is empty, a named model is accepted only if it equals the
/// configured default. A failure is the message for a 400 response.
fn resolve_model(
    snapshot: &ModelSnapshot,
    requested: Option<&str>,
) -> std::result::Result<Option<String>, String> {
    let requested = requested.map(str::trim).filter(|model| !model.is_empty());
    if snapshot.catalogue.is_empty() {
        return match requested {
            None => Ok(snapshot.default_model.clone()),
            Some(model) if snapshot.default_model.as_deref() == Some(model) => {
                Ok(Some(model.to_owned()))
            }
            Some(_) => Err(empty_catalogue_message(snapshot.default_model.as_deref())),
        };
    }
    match requested {
        None => Ok(snapshot.default_model.clone()),
        Some(model)
            if snapshot.catalogue.iter().any(|entry| entry.id == model)
                || snapshot.default_model.as_deref() == Some(model) =>
        {
            Ok(Some(model.to_owned()))
        }
        Some(_) => Err(UNKNOWN_MODEL_MESSAGE.to_owned()),
    }
}

fn empty_catalogue_message(default_model: Option<&str>) -> String {
    match default_model {
        Some(model) => format!(
            "The endpoint did not return a model list, so only the configured model `{model}` \
             can be used."
        ),
        None => "The endpoint did not return a model list and no default model is configured."
            .to_owned(),
    }
}

fn prepare_location(video_id: &str, model: &Option<String>, default_model: Option<&str>) -> String {
    let is_default = match (model.as_deref(), default_model) {
        (Some(model), Some(default)) => model == default,
        (None, None) => true,
        _ => false,
    };
    if is_default {
        prepare_path(video_id, None)
    } else {
        prepare_path(video_id, model.as_deref())
    }
}

fn prepare_path(video_id: &str, model: Option<&str>) -> String {
    match model.map(str::trim).filter(|model| !model.is_empty()) {
        Some(model) => format!("/prepare/{video_id}?model={}", percent_encode_query(model)),
        None => format!("/prepare/{video_id}"),
    }
}

fn percent_encode_query(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

fn index_template(
    state: &AppState,
    snapshot: &ModelSnapshot,
    error: Option<String>,
) -> IndexTemplate {
    let (channels, channels_error) = match browse::list_channels() {
        Ok(channels) => (channel_views(&channels), None),
        Err(error) => (Vec::new(), Some(error.browser_message())),
    };
    let models = snapshot
        .catalogue
        .iter()
        .map(|model| ModelOptionView {
            id: model.id.clone(),
            label: model_option_label(model),
            is_default: snapshot.default_model.as_deref() == Some(model.id.as_str()),
        })
        .collect();
    IndexTemplate {
        error,
        has_channels: !channels.is_empty(),
        channels,
        channels_error,
        has_catalogue: !snapshot.catalogue.is_empty(),
        models,
        default_model: snapshot.default_model.clone(),
        session_tokens: session_tokens(&state.session),
        session_cost: session_cost(&state.session),
    }
}

fn channel_views(channels: &[FollowedChannel]) -> Vec<ChannelView> {
    channels
        .iter()
        .map(|channel| ChannelView {
            id: channel.id.clone(),
            title: channel.title.clone(),
        })
        .collect()
}

fn video_card_views(videos: &[VideoSummary]) -> Vec<VideoCardView> {
    videos
        .iter()
        .map(|video| VideoCardView {
            video_id: video.video_id.clone(),
            title: video.title.clone(),
            channel: video.channel.clone(),
            duration_label: video.duration.map(format_duration_badge),
            views_label: video.view_count.map(format_views),
        })
        .collect()
}

fn format_duration_badge(seconds: f64) -> String {
    let total = seconds.max(0.0).floor() as u64;
    let hours = total / 3600;
    let minutes = (total % 3600) / 60;
    let remaining = total % 60;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{remaining:02}")
    } else {
        format!("{minutes}:{remaining:02}")
    }
}

fn format_views(count: u64) -> String {
    if count < 1_000 {
        return if count == 1 {
            "1 view".to_owned()
        } else {
            format!("{count} views")
        };
    }
    let (label, suffix) = compact_view_count(count);
    format!("{label}{suffix} views")
}

/// Format a view count of at least one thousand as a rounded compact value and suffix.
///
/// A value that rounds up to `1000` at one suffix is promoted to the next suffix, so
/// `999_999` renders as `1M` rather than `1000K`.
fn compact_view_count(count: u64) -> (String, &'static str) {
    const SCALES: [(&str, f64); 3] = [("K", 1_000.0), ("M", 1_000_000.0), ("B", 1_000_000_000.0)];
    let mut index = if (count as f64) < SCALES[1].1 {
        0
    } else if (count as f64) < SCALES[2].1 {
        1
    } else {
        2
    };
    let mut rounded = round_to_tenths(count, SCALES[index].1);
    if rounded >= 1_000.0 && index + 1 < SCALES.len() {
        index += 1;
        rounded = round_to_tenths(count, SCALES[index].1);
    }
    let (suffix, _) = SCALES[index];
    let label = if (rounded - rounded.round()).abs() < 1e-9 {
        format!("{}", rounded.round() as u64)
    } else {
        format!("{rounded:.1}")
    };
    (label, suffix)
}

fn round_to_tenths(count: u64, divisor: f64) -> f64 {
    (count as f64 / divisor * 10.0).round() / 10.0
}

fn model_option_label(model: &ModelInfo) -> String {
    let mut details = Vec::new();
    if let Some(context) = model.context_length {
        details.push(format!("context {}", format_count(context)));
    }
    if let Some(input) = model.input_price {
        details.push(format!("input {}/M", format_price(input)));
    }
    if let Some(output) = model.output_price {
        details.push(format!("output {}/M", format_price(output)));
    }
    if details.is_empty() {
        model.id.clone()
    } else {
        format!("{} ({})", model.id, details.join(", "))
    }
}

fn format_count(value: u64) -> String {
    let digits = value.to_string();
    let mut grouped = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    grouped
}

fn format_price(value: f64) -> String {
    let rounded = format!("{value:.4}");
    let trimmed = rounded.trim_end_matches('0');
    let fraction = trimmed.split_once('.').map_or("", |(_, fraction)| fraction);
    let text = if fraction.len() < 2 {
        format!("{trimmed}{}", "0".repeat(2 - fraction.len()))
    } else {
        trimmed.to_owned()
    };
    format!("${text}")
}

/// The same options the CLI would use for this video; the output format is irrelevant here.
fn server_run_options(
    video_id: &str,
    config_path: Option<std::path::PathBuf>,
    model: Option<String>,
    language: Option<String>,
    cancel: Option<CancelToken>,
) -> RunOptions {
    RunOptions {
        video_input: video_id.to_owned(),
        language,
        refresh: false,
        extra_yt_dlp_args: Vec::new(),
        output_format: OutputFormat::Markdown,
        config_path,
        model,
        cancel,
    }
}

fn article_template(
    article: &Article,
    language_code: Option<&str>,
    session: &SessionTotals,
) -> ArticleTemplate {
    ArticleTemplate {
        title: article.title.clone(),
        url: article.url.clone(),
        video_id: article.video_id.clone(),
        model: Some(article.model.clone()),
        language: Some(article.language.clone()),
        language_code: language_code.map(str::to_owned),
        section_count: Some(article.sections.len()),
        segmentation: Some(article.segmentation.as_str().to_owned()),
        tokens: Some(article::format_tokens(article.usage.total_tokens())),
        cost: article
            .usage
            .cost_usd
            .map(|cost| format!("${}", article::format_cost_usd(cost))),
        summary: article.summary.summary.clone(),
        key_points: article.summary.key_points.clone(),
        sections: article
            .sections
            .iter()
            .map(|section| SectionView {
                title: section.section.title.clone(),
                range_label: format_range_label(section.section.start, section.section.end),
                range_url: timestamp_url(&article.video_id, whole_seconds(section.section.start)),
                parts: prose_parts(&section.prose, &article.video_id),
            })
            .collect(),
        streaming: false,
        session_tokens: session_tokens(session),
        session_cost: session_cost(session),
    }
}

fn shell_template(
    video_id: &str,
    title: String,
    model: Option<String>,
    language: Option<String>,
    session: &SessionTotals,
) -> ArticleTemplate {
    let language_display = language
        .as_deref()
        .map(youtube::language_tag_for_code)
        .map(str::to_owned);
    ArticleTemplate {
        title,
        url: format!("https://www.youtube.com/watch?v={video_id}"),
        video_id: video_id.to_owned(),
        model,
        language: language_display,
        language_code: language,
        section_count: None,
        segmentation: None,
        tokens: None,
        cost: None,
        summary: String::new(),
        key_points: Vec::new(),
        sections: Vec::new(),
        streaming: true,
        session_tokens: session_tokens(session),
        session_cost: session_cost(session),
    }
}

fn original_language_views(
    options: Vec<youtube::CaptionOption>,
    selected_code: Option<&str>,
) -> Vec<LanguageOptionView> {
    options
        .into_iter()
        .map(|option| {
            let selected = selected_code.is_some_and(|code| code == option.code.as_str());
            LanguageOptionView {
                code: option.code,
                label: option.label,
                selected,
            }
        })
        .collect()
}

fn translated_language_views(
    options: Vec<youtube::TranslatedLanguageOption>,
) -> Vec<LanguageOptionView> {
    options
        .into_iter()
        .map(|option| LanguageOptionView {
            code: option.code,
            label: option.label,
            selected: false,
        })
        .collect()
}

fn video_title(info: &VideoInfo, video_id: &str) -> String {
    info.title
        .as_deref()
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("YouTube video {video_id}"))
}

fn session_tokens(session: &SessionTotals) -> String {
    article::format_tokens(session.snapshot().total_tokens())
}

fn session_cost(session: &SessionTotals) -> Option<String> {
    session
        .snapshot()
        .cost_usd
        .map(|cost| format!("${}", article::format_cost_usd(cost)))
}

/// Seconds in one hour, separating the `mm:ss` and `hh:mm:ss` range formats.
const ONE_HOUR: f64 = 3600.0;

/// Format a section range such as `02:24–05:13`.
///
/// Both ends share one clock format: once either end reaches an hour, both carry the hour field,
/// so a range never mixes `mm:ss` with `hh:mm:ss`.
fn format_range_label(start: f64, end: f64) -> String {
    if start >= ONE_HOUR || end >= ONE_HOUR {
        format!("{}–{}", format_timestamp(start), format_timestamp(end))
    } else {
        format!("{}–{}", format_clock(start), format_clock(end))
    }
}

fn format_clock(seconds: f64) -> String {
    let stamp = format_timestamp(seconds);
    match stamp.strip_prefix("00:") {
        Some(short) => short.to_owned(),
        None => stamp,
    }
}

fn whole_seconds(seconds: f64) -> u64 {
    seconds.max(0.0).floor() as u64
}

/// Split prose into escaped text and real timestamp links.
///
/// A Markdown link whose URL carries the pipeline's `t=` citation becomes an anchor when its
/// label is either a clock (`mm:ss` or `hh:mm:ss`) or a bare whole-second count (`142`). Its
/// target is rebuilt from the video ID and the parsed seconds, so a model-supplied scheme or host
/// never reaches the HTML.
fn prose_parts(prose: &str, video_id: &str) -> Vec<ProsePart> {
    let mut parts = Vec::new();
    let mut cursor = 0;

    for link in article::timestamp_links(prose) {
        if link.start < cursor || link.end > prose.len() {
            continue;
        }
        if link.start > cursor {
            parts.push(ProsePart::text(&prose[cursor..link.start]));
        }
        match citation_text(&link.text, link.seconds) {
            Some(text) => parts.push(ProsePart::link(
                &text,
                &timestamp_url(video_id, link.seconds),
            )),
            None => parts.push(ProsePart::text(&prose[link.start..link.end])),
        }
        cursor = link.end;
    }

    if cursor < prose.len() {
        parts.push(ProsePart::text(&prose[cursor..]));
    }
    parts
}

/// The anchor text for a citation label, or `None` when the label is not a citation.
///
/// A clock label renders as its own text. A bare whole-second label renders as the clock for the
/// link's `t=` seconds, because a model sometimes drops the clock format but keeps the seconds.
/// A bare label's text is derived from `t=`, so a disagreement between label and `t=` is intended,
/// not a parse error.
fn citation_text(label: &str, seconds: u64) -> Option<String> {
    if is_timestamp_label(label) {
        Some(label.to_owned())
    } else if is_digits(label) {
        Some(format_clock(seconds as f64))
    } else {
        None
    }
}

fn timestamp_url(video_id: &str, seconds: u64) -> String {
    format!("https://www.youtube.com/watch?v={video_id}&t={seconds}s")
}

fn is_timestamp_label(label: &str) -> bool {
    let parts: Vec<&str> = label.split(':').collect();
    match parts.as_slice() {
        [minutes, seconds] => is_digits(minutes) && is_seconds(seconds),
        [hours, minutes, seconds] => is_digits(hours) && is_minutes(minutes) && is_seconds(seconds),
        _ => false,
    }
}

fn is_digits(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit())
}

fn is_minutes(value: &str) -> bool {
    is_digits(value) && value.parse::<u32>().is_ok_and(|value| value < 60)
}

fn is_seconds(value: &str) -> bool {
    value.len() == 2 && is_digits(value) && value.parse::<u32>().is_ok_and(|value| value < 60)
}

fn render<T: Template>(template: &T) -> Response {
    render_status(template, StatusCode::OK)
}

fn render_status<T: Template>(template: &T, status: StatusCode) -> Response {
    match template.render() {
        Ok(html) => (status, Html(html)).into_response(),
        Err(error) => {
            eprintln!("readyourvid: could not render the page: {error}");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "The page could not be rendered.",
            )
                .into_response()
        }
    }
}

fn bad_request(message: impl Into<String>) -> Response {
    (StatusCode::BAD_REQUEST, message.into()).into_response()
}
