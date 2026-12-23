//! OAuth helpers, PKCE/JWT validation, mock-endpoint flows, and loopback HTTP routes.

mod common;

use std::fs;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, TcpStream};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use common::{FakeYtDlp, MockServer, TempDir, raw_request, send_with_retry};
use readyourvid::config::oauth_credentials_path_for;
use readyourvid::oauth::{
    ChatGptCredentials, ChatGptTokenResponse, IdTokenClaims, OAuthEndpoints, OAuthErrorKind,
    OAuthStateStore, build_chatgpt_authorize_url, build_openrouter_authorize_url,
    callback_chatgpt_async, callback_openrouter_async, choose_openrouter_model_async,
    exchange_chatgpt_code_async, fetch_jwks_async, generate_agent_host_id, generate_pkce,
    generate_random_token, generate_uuid_v4, pkce_challenge, refresh_chatgpt_credentials_async,
    start_chatgpt_async, start_openrouter_async, validate_id_token,
    validate_id_token_with_jwks_async,
};
use readyourvid::web::{ServerHandle, start_server_async};
use reqwest::redirect::Policy;
use serde_json::{Value, json};

// Synthetic RS256 vectors are signed at test runtime by `common::signing`: its public modulus
// is the deliberately weak prime power `3^1292`, so the matching private exponent is derived
// from public information instead of committing private key material. These tokens are not
// valid for any real service and carry no credentials.
const TEST_KID: &str = "test-key-1";
const OPENAI_ISSUER: &str = "https://auth.openai.com";

fn now_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

fn test_jwks() -> Value {
    common::signing::jwks()
}

fn sign_id_token_with_header(header: &Value, claims: &Value) -> String {
    common::signing::sign_with_header(header, claims)
}

fn sign_id_token(claims: &Value, kid: &str, alg: &str) -> String {
    let header = json!({ "alg": alg, "typ": "JWT", "kid": kid });
    sign_id_token_with_header(&header, claims)
}

fn claims(audience: &str, nonce: &str, expires_at: u64) -> Value {
    json!({
        "iss": OPENAI_ISSUER,
        "aud": audience,
        "nonce": nonce,
        "exp": expires_at,
        "iat": now_seconds(),
        "sub": "user-123",
        "email": "user@example.test"
    })
}

fn valid_claims(audience: &str, nonce: &str) -> Value {
    claims(audience, nonce, now_seconds() + 3600)
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                out.push(b' ');
                index += 1;
            }
            b'%' if index + 2 < bytes.len() => {
                if let (Some(high), Some(low)) =
                    (hex_value(bytes[index + 1]), hex_value(bytes[index + 2]))
                {
                    out.push((high << 4) | low);
                    index += 3;
                } else {
                    out.push(b'%');
                    index += 1;
                }
            }
            byte => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn parse_query(query: &str) -> Vec<(String, String)> {
    query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            (percent_decode(key), percent_decode(value))
        })
        .collect()
}

fn query_map(query: &str) -> Vec<(String, String)> {
    parse_query(query)
}

fn url_encode(value: &str) -> String {
    let mut encoded = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

fn encode_query(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(key, value)| format!("{}={}", url_encode(key), url_encode(value)))
        .collect::<Vec<_>>()
        .join("&")
}

fn query_param(url: &str, name: &str) -> Option<String> {
    let query = url.split_once('?').map_or(url, |(_, query)| query);
    parse_query(query)
        .into_iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value)
}

fn params_map(url: &str) -> Vec<(String, String)> {
    let query = url.split_once('?').map_or(url, |(_, query)| query);
    query_map(query)
}

fn assert_no_secret_material(page: &str, secrets: &[&str], label: &str) {
    for secret in secrets {
        assert!(!secret.is_empty(), "test bug: empty secret in `{label}`");
        assert!(
            !page.contains(secret),
            "`{label}` leaked `{secret}`:\n{page}"
        );
    }
}

fn mock_endpoints(server_url: &str) -> OAuthEndpoints {
    OAuthEndpoints {
        chatgpt_auth_base: server_url.to_owned(),
        chatgpt_api_base: format!("{server_url}/v1"),
        openrouter_base: server_url.to_owned(),
    }
}

struct StartedChatGpt {
    state: String,
    nonce: String,
    challenge: String,
    redirect_uri: String,
    ext_agent_host_id: String,
}

async fn start_chatgpt(
    store: &OAuthStateStore,
    config_path: Option<&Path>,
    port: u16,
    endpoints: &OAuthEndpoints,
) -> StartedChatGpt {
    let result = start_chatgpt_async(store, config_path, port, endpoints).await;
    assert_eq!(result.status.as_u16(), 302, "expected authorize redirect");
    let location = result.location.expect("authorize redirect location");
    parse_started_chatgpt(&location)
}

fn parse_started_chatgpt(location: &str) -> StartedChatGpt {
    StartedChatGpt {
        state: query_param(location, "state").expect("state in authorize URL"),
        nonce: query_param(location, "nonce").expect("nonce in authorize URL"),
        challenge: query_param(location, "code_challenge").expect("challenge in authorize URL"),
        redirect_uri: query_param(location, "redirect_uri").expect("redirect_uri in authorize URL"),
        ext_agent_host_id: query_param(location, "ext_agent_host_id")
            .expect("ext_agent_host_id in authorize URL"),
    }
}

fn test_credentials(access: &str, refresh: &str) -> ChatGptCredentials {
    ChatGptCredentials {
        client_id: "oaiapp_existing".to_owned(),
        ext_agent_host_id: "urn:uuid:aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa".to_owned(),
        subject: Some("user-existing".to_owned()),
        email: Some("existing@example.test".to_owned()),
        id_token: "saved-id-token".to_owned(),
        access_token: access.to_owned(),
        refresh_token: refresh.to_owned(),
        token_type: "Bearer".to_owned(),
        expires_at: now_seconds() + 3600,
        scopes: vec!["openid".to_owned(), "chatgpt.tokens.use.direct".to_owned()],
        saved_at: now_seconds(),
    }
}

fn client_without_redirects() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(Policy::none())
        .build()
        .expect("build HTTP client")
}

async fn stop_server(mut handle: ServerHandle) {
    handle.shutdown();
    handle
        .wait_async()
        .await
        .expect("server shuts down cleanly");
}

fn raw_request_to(peer: IpAddr, port: u16, request: &str) -> (u16, String) {
    let mut stream =
        TcpStream::connect((peer, port)).expect("connect to the alternative loopback bind");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("set raw read timeout");
    stream
        .set_write_timeout(Some(Duration::from_secs(10)))
        .expect("set raw write timeout");
    stream
        .write_all(request.as_bytes())
        .expect("write raw request");
    stream.flush().expect("flush raw request");
    let mut response = String::new();
    let _ = stream.read_to_string(&mut response);
    let (head, body) = response.split_once("\r\n\r\n").unwrap_or((&response, ""));
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);
    (status, body.to_owned())
}

// ---- Crypto and state ----

#[test]
fn pkce_challenge_matches_the_rfc7636_s256_vector() {
    assert_eq!(
        pkce_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
        "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
    );

    let first = generate_pkce().expect("generate PKCE");
    let second = generate_pkce().expect("generate second PKCE");

    assert_eq!(first.verifier.len(), 64);
    assert_eq!(first.challenge.len(), 43);
    assert_eq!(first.challenge, pkce_challenge(&first.verifier));
    assert_ne!(first.verifier, second.verifier);
    assert_ne!(first.challenge, second.challenge);
    for pair in [&first, &second] {
        assert!(
            pair.verifier
                .chars()
                .all(|character| character.is_ascii_alphanumeric()
                    || character == '-'
                    || character == '_'),
            "verifier must be base64url: {}",
            pair.verifier
        );
        assert!(!pair.verifier.contains('='));
        assert!(!pair.challenge.contains('='));
    }
}

#[test]
fn random_tokens_and_host_ids_have_expected_shape_and_entropy() {
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..16 {
        let token = generate_random_token(32).expect("random token");
        assert_eq!(token.len(), 43);
        assert!(
            token
                .chars()
                .all(|character| character.is_ascii_alphanumeric()
                    || character == '-'
                    || character == '_'),
            "token must be base64url: {token}"
        );
        assert!(seen.insert(token), "random tokens must not repeat");
    }
    let short = generate_random_token(16).expect("short random token");
    assert_eq!(short.len(), 22);

    for _ in 0..8 {
        let uuid = generate_uuid_v4().expect("uuid");
        assert_eq!(uuid.len(), 36);
        assert_eq!(uuid.as_bytes()[8], b'-');
        assert_eq!(uuid.as_bytes()[13], b'-');
        assert_eq!(uuid.as_bytes()[18], b'-');
        assert_eq!(uuid.as_bytes()[23], b'-');
        assert_eq!(uuid.as_bytes()[14], b'4');
        assert!(
            matches!(uuid.as_bytes()[19], b'8' | b'9' | b'a' | b'b'),
            "variant nibble: {uuid}"
        );
        assert!(
            uuid.chars()
                .all(|character| character.is_ascii_hexdigit() || character == '-'),
            "uuid characters: {uuid}"
        );

        let host_id = generate_agent_host_id().expect("agent host id");
        let suffix = host_id
            .strip_prefix("urn:uuid:")
            .unwrap_or_else(|| panic!("host id prefix missing: {host_id}"));
        assert_eq!(suffix.len(), 36);
        assert_eq!(suffix.as_bytes()[14], b'4');
        assert!(matches!(suffix.as_bytes()[19], b'8' | b'9' | b'a' | b'b'));
    }
}

#[tokio::test]
async fn state_store_and_callback_consume_state_once() {
    let temp = TempDir::new("oauth-state-single-use");
    let config_path = temp.path().join("readyourvid.toml");
    let store = OAuthStateStore::new();
    let server = MockServer::start(|_| (500, "must not be called".to_owned()));
    let endpoints = mock_endpoints(&server.url());

    assert!(store.is_empty());
    let started = start_chatgpt(&store, Some(&config_path), 4321, &endpoints).await;
    assert_eq!(store.len(), 1);

    let denied = format!(
        "state={}&error=access_denied&code=denied-secret-code",
        url_encode(&started.state)
    );
    let first = callback_chatgpt_async(&store, &denied, &endpoints).await;
    assert_eq!(first.status.as_u16(), 400);
    let html = first.html.expect("denial page");
    assert!(html.contains("cancelled (access denied)"), "{html}");
    for secret in ["denied-secret-code", &started.state, "access_token"] {
        assert!(
            !html.contains(secret),
            "denial page leaked `{secret}`: {html}"
        );
    }
    assert!(store.is_empty(), "state must be consumed by the callback");

    let second = callback_chatgpt_async(&store, &denied, &endpoints).await;
    assert_eq!(second.status.as_u16(), 400);
    let repeat_html = second.html.expect("repeat page");
    assert!(
        repeat_html.contains("missing or expired"),
        "repeat state must be rejected: {repeat_html}"
    );
    assert_no_secret_material(
        &repeat_html,
        &["denied-secret-code", &started.state],
        "repeated callback",
    );
    assert!(
        server.requests().is_empty(),
        "state failures must not contact the token endpoint"
    );
}

// ---- Authorize URL helpers and start flows ----

#[test]
fn oauth_endpoints_default_to_documented_vendor_urls() {
    let endpoints = OAuthEndpoints::default();
    assert_eq!(
        endpoints.chatgpt_authorize_url(),
        "https://auth.openai.com/api/accounts/authorize"
    );
    assert_eq!(
        endpoints.chatgpt_token_url(),
        "https://auth.openai.com/api/accounts/oauth/token"
    );
    assert_eq!(
        endpoints.chatgpt_jwks_url(),
        "https://auth.openai.com/.well-known/jwks.json"
    );
    assert_eq!(
        endpoints.chatgpt_models_url(),
        "https://api.openai.com/v1/models"
    );
    assert_eq!(
        endpoints.openrouter_authorize_url(),
        "https://openrouter.ai/auth"
    );
    assert_eq!(
        endpoints.openrouter_token_url(),
        "https://openrouter.ai/api/v1/auth/keys"
    );
    assert_eq!(
        endpoints.openrouter_models_url(),
        "https://openrouter.ai/api/v1/models"
    );
    assert_eq!(
        endpoints.openrouter_api_base(),
        "https://openrouter.ai/api/v1"
    );

    let trimmed = OAuthEndpoints {
        chatgpt_auth_base: "https://auth.example/".to_owned(),
        chatgpt_api_base: "https://api.example/v1/".to_owned(),
        openrouter_base: "https://or.example/".to_owned(),
    };
    assert_eq!(
        trimmed.chatgpt_authorize_url(),
        "https://auth.example/api/accounts/authorize"
    );
    assert_eq!(
        trimmed.chatgpt_models_url(),
        "https://api.example/v1/models"
    );
    assert_eq!(
        trimmed.openrouter_authorize_url(),
        "https://or.example/auth"
    );
}

#[test]
fn chatgpt_authorize_url_carries_exact_siwc_parameters() {
    let endpoints = OAuthEndpoints::default();
    let redirect = "http://127.0.0.1:4321/auth/callback";
    let url = build_chatgpt_authorize_url(
        &endpoints,
        redirect,
        "state-value",
        "nonce-value",
        "challenge-value",
        "oaiapp_client",
        "urn:uuid:host-value",
        Some("readyourvid"),
        Some("id-token-hint-value"),
    );

    assert!(
        url.starts_with("https://auth.openai.com/api/accounts/authorize?"),
        "{url}"
    );
    let pairs = params_map(&url);
    let expected = [
        ("client_id", "oaiapp_client"),
        ("response_type", "code"),
        ("redirect_uri", redirect),
        (
            "scope",
            "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct",
        ),
        ("resource", "https://api.openai.com/v1"),
        ("state", "state-value"),
        ("nonce", "nonce-value"),
        ("code_challenge_method", "S256"),
        ("code_challenge", "challenge-value"),
        ("ext_agent_host_id", "urn:uuid:host-value"),
        ("agent_name_hint", "readyourvid"),
        ("id_token_hint", "id-token-hint-value"),
    ];
    assert_eq!(pairs.len(), expected.len(), "{url}");
    for (name, value) in expected {
        assert_eq!(
            query_param(&url, name).as_deref(),
            Some(value),
            "param `{name}` in {url}"
        );
    }
    assert!(!url.contains("localhost"), "{url}");

    let without_optional = build_chatgpt_authorize_url(
        &endpoints,
        redirect,
        "s",
        "n",
        "c",
        "client",
        "urn:uuid:host",
        None,
        None,
    );
    assert_eq!(query_param(&without_optional, "agent_name_hint"), None);
    assert_eq!(query_param(&without_optional, "id_token_hint"), None);
}

#[test]
fn openrouter_authorize_url_carries_callback_pkce_state_and_key_label() {
    let endpoints = OAuthEndpoints::default();
    let callback = "http://127.0.0.1:4567/oauth/openrouter/callback";
    let url =
        build_openrouter_authorize_url(&endpoints, callback, "state-value", "challenge-value");

    assert!(url.starts_with("https://openrouter.ai/auth?"), "{url}");
    let pairs = params_map(&url);
    assert_eq!(pairs.len(), 5, "{url}");
    for (name, value) in [
        ("callback_url", callback),
        ("code_challenge", "challenge-value"),
        ("code_challenge_method", "S256"),
        ("state", "state-value"),
        ("key_label", "readyourvid"),
    ] {
        assert_eq!(
            query_param(&url, name).as_deref(),
            Some(value),
            "param `{name}` in {url}"
        );
    }
}

#[tokio::test]
async fn start_chatgpt_registers_dynamically_then_reuses_saved_client_host_and_hint() {
    let temp = TempDir::new("chatgpt-start");
    let config_path = temp.path().join("readyourvid.toml");
    let store = OAuthStateStore::new();
    let endpoints = OAuthEndpoints::default();

    let first = start_chatgpt_async(&store, Some(&config_path), 4321, &endpoints).await;
    assert_eq!(first.status.as_u16(), 302);
    let first_location = first.location.expect("authorize URL");
    let started = parse_started_chatgpt(&first_location);
    let first_params = params_map(&first_location);

    assert_eq!(started.redirect_uri, "http://127.0.0.1:4321/auth/callback");
    assert!(!started.redirect_uri.contains("localhost"));
    assert!(started.ext_agent_host_id.starts_with("urn:uuid:"));
    assert_eq!(started.state.len(), 43);
    assert_eq!(started.nonce.len(), 43);
    assert_eq!(started.challenge.len(), 43);
    assert_ne!(started.state, started.nonce);
    assert_eq!(
        query_param(&first_location, "client_id").as_deref(),
        Some("dynamic_agent_client")
    );
    assert_eq!(
        query_param(&first_location, "scope").as_deref(),
        Some("openid profile email offline_access resource.invoke chatgpt.tokens.use.direct")
    );
    assert_eq!(
        query_param(&first_location, "resource").as_deref(),
        Some("https://api.openai.com/v1")
    );
    assert_eq!(
        query_param(&first_location, "code_challenge_method").as_deref(),
        Some("S256")
    );
    assert_eq!(
        query_param(&first_location, "agent_name_hint").as_deref(),
        Some("readyourvid")
    );
    assert_eq!(query_param(&first_location, "id_token_hint"), None);
    assert!(
        first_params
            .iter()
            .any(|(key, value)| key == "ext_agent_host_id" && value.starts_with("urn:uuid:"))
    );

    // Registration persists a partial credential record with only the host id.
    let credentials_path = oauth_credentials_path_for(&config_path);
    let partial = ChatGptCredentials::load(&credentials_path).expect("partial credentials record");
    assert_eq!(partial.ext_agent_host_id, started.ext_agent_host_id);
    assert!(partial.client_id.trim().is_empty());
    assert!(partial.access_token.trim().is_empty());
    assert!(partial.refresh_token.trim().is_empty());
    assert!(partial.id_token.trim().is_empty());
    assert!(
        !partial.has_usable_tokens(),
        "a host-id-only partial record must not count as connected"
    );

    // Abandoned starts keep the same host id and still register dynamically.
    let abandoned_result = start_chatgpt_async(&store, Some(&config_path), 4322, &endpoints).await;
    assert_eq!(abandoned_result.status.as_u16(), 302);
    let abandoned_location = abandoned_result.location.expect("abandoned redirect");
    assert_eq!(
        query_param(&abandoned_location, "client_id").as_deref(),
        Some("dynamic_agent_client")
    );
    assert_eq!(
        query_param(&abandoned_location, "agent_name_hint").as_deref(),
        Some("readyourvid")
    );
    assert_eq!(query_param(&abandoned_location, "id_token_hint"), None);
    assert_eq!(
        query_param(&abandoned_location, "ext_agent_host_id").as_deref(),
        Some(started.ext_agent_host_id.as_str())
    );
    let still_partial =
        ChatGptCredentials::load(&credentials_path).expect("partial record after abandon");
    assert_eq!(still_partial.ext_agent_host_id, started.ext_agent_host_id);
    assert!(still_partial.client_id.trim().is_empty());
    assert!(!still_partial.has_usable_tokens());

    // Save a prior credential record; the next start must reuse client_id, host id, and hint.
    let existing = ChatGptCredentials {
        client_id: "oaiapp_existing".to_owned(),
        ext_agent_host_id: started.ext_agent_host_id.clone(),
        id_token: "saved-id-token".to_owned(),
        ..test_credentials("saved-access", "saved-refresh")
    };
    existing.save(&credentials_path).expect("save saved creds");

    let reauth = start_chatgpt_async(&store, Some(&config_path), 6666, &endpoints).await;
    assert_eq!(reauth.status.as_u16(), 302);
    let reauth_location = reauth.location.expect("reauth URL");
    assert_eq!(
        query_param(&reauth_location, "client_id").as_deref(),
        Some("oaiapp_existing")
    );
    assert_eq!(
        query_param(&reauth_location, "ext_agent_host_id").as_deref(),
        Some(started.ext_agent_host_id.as_str())
    );
    assert_eq!(
        query_param(&reauth_location, "id_token_hint").as_deref(),
        Some("saved-id-token")
    );
    assert_eq!(
        query_param(&reauth_location, "agent_name_hint"),
        None,
        "agent_name_hint is only for initial registration"
    );
    assert_eq!(
        query_param(&reauth_location, "redirect_uri").as_deref(),
        Some("http://127.0.0.1:6666/auth/callback")
    );
    let reauth_state = query_param(&reauth_location, "state").expect("reauth state");
    let reauth_nonce = query_param(&reauth_location, "nonce").expect("reauth nonce");
    assert_ne!(reauth_state, started.state);
    assert_ne!(reauth_nonce, started.nonce);
}

#[tokio::test]
async fn start_chatgpt_preserves_existing_tokens_when_adding_a_missing_host_id() {
    let temp = TempDir::new("chatgpt-add-host-id");
    let config_path = temp.path().join("readyourvid.toml");
    let credentials_path = oauth_credentials_path_for(&config_path);
    let store = OAuthStateStore::new();
    let endpoints = OAuthEndpoints::default();
    let existing = ChatGptCredentials {
        client_id: "oaiapp_existing".to_owned(),
        ext_agent_host_id: String::new(),
        ..test_credentials("saved-access", "saved-refresh")
    };
    existing
        .save(&credentials_path)
        .expect("save existing creds");

    let result = start_chatgpt_async(&store, Some(&config_path), 4321, &endpoints).await;
    assert_eq!(result.status.as_u16(), 302);
    let location = result.location.expect("authorize URL");
    assert_eq!(
        query_param(&location, "client_id").as_deref(),
        Some("oaiapp_existing")
    );
    let host_id =
        query_param(&location, "ext_agent_host_id").expect("ext_agent_host_id in authorize URL");
    assert!(host_id.starts_with("urn:uuid:"), "{host_id}");
    assert_eq!(
        query_param(&location, "id_token_hint").as_deref(),
        Some("saved-id-token")
    );
    assert_eq!(query_param(&location, "agent_name_hint"), None);

    let saved = ChatGptCredentials::load(&credentials_path).expect("saved creds after start");
    assert_eq!(saved.client_id, "oaiapp_existing");
    assert_eq!(saved.ext_agent_host_id, host_id);
    assert_eq!(saved.subject, existing.subject);
    assert_eq!(saved.email, existing.email);
    assert_eq!(saved.id_token, existing.id_token);
    assert_eq!(saved.access_token, existing.access_token);
    assert_eq!(saved.refresh_token, existing.refresh_token);
    assert_eq!(saved.scopes, existing.scopes);
    assert_eq!(saved.expires_at, existing.expires_at);
    assert!(saved.has_usable_tokens());
}

#[tokio::test]
async fn start_helpers_require_a_config_path_and_return_safe_pages() {
    let store = OAuthStateStore::new();
    let endpoints = OAuthEndpoints::default();

    let chatgpt = start_chatgpt_async(&store, None, 4321, &endpoints).await;
    assert_eq!(chatgpt.status.as_u16(), 400);
    assert!(chatgpt.location.is_none());
    let html = chatgpt.html.expect("chatgpt error page");
    assert!(html.contains("config file path"), "{html}");
    assert!(html.contains("Settings on Android"), "{html}");
    assert!(
        html.contains("`readyourvid serve --config &lt;path&gt;`"),
        "{html}"
    );
    assert!(html.contains("/oauth/chatgpt/start"), "{html}");
    assert!(!html.contains("client_secret"), "{html}");

    let openrouter = start_openrouter_async(&store, None, 4321, &endpoints).await;
    assert_eq!(openrouter.status.as_u16(), 400);
    assert!(openrouter.location.is_none());
    let html = openrouter.html.expect("openrouter error page");
    assert!(html.contains("config file path"), "{html}");
    assert!(html.contains("Settings on Android"), "{html}");
    assert!(
        html.contains("`readyourvid serve --config &lt;path&gt;`"),
        "{html}"
    );
    assert!(html.contains("/oauth/openrouter/start"), "{html}");
    assert!(store.is_empty());
}

#[tokio::test]
async fn start_openrouter_builds_a_loopback_callback_url_with_pkce() {
    let temp = TempDir::new("openrouter-start");
    let config_path = temp.path().join("readyourvid.toml");
    let store = OAuthStateStore::new();
    let endpoints = OAuthEndpoints::default();

    let result = start_openrouter_async(&store, Some(&config_path), 4567, &endpoints).await;

    assert_eq!(result.status.as_u16(), 302);
    let location = result.location.expect("openrouter authorize URL");
    assert!(
        location.starts_with("https://openrouter.ai/auth?"),
        "{location}"
    );
    let expected_callback = "http://127.0.0.1:4567/oauth/openrouter/callback";
    assert_eq!(
        query_param(&location, "callback_url").as_deref(),
        Some(expected_callback)
    );
    assert!(!location.contains("localhost"), "{location}");
    assert_eq!(
        query_param(&location, "code_challenge_method").as_deref(),
        Some("S256")
    );
    let challenge = query_param(&location, "code_challenge").expect("challenge");
    assert_eq!(challenge.len(), 43);
    let state = query_param(&location, "state").expect("state");
    assert_eq!(state.len(), 43);
    assert_eq!(
        query_param(&location, "key_label").as_deref(),
        Some("readyourvid")
    );
    assert_eq!(store.len(), 1);
}

// ---- ID token validation ----

#[test]
fn validate_id_token_accepts_valid_rs256_tokens_and_string_or_array_audience() {
    let jwks = test_jwks();
    let now = now_seconds();

    let token = sign_id_token(&valid_claims("audience-1", "nonce-1"), TEST_KID, "RS256");
    let claims =
        validate_id_token(&token, &jwks, "audience-1", "nonce-1", now).expect("valid token");
    assert_eq!(
        claims,
        IdTokenClaims {
            subject: Some("user-123".to_owned()),
            email: Some("user@example.test".to_owned()),
        }
    );

    let mut array_aud = valid_claims("audience-1", "nonce-1");
    array_aud["aud"] = json!(["other-audience", "audience-1"]);
    let token = sign_id_token(&array_aud, TEST_KID, "RS256");
    let claims = validate_id_token(&token, &jwks, "audience-1", "nonce-1", now)
        .expect("audience array containing the expected client id");
    assert_eq!(claims.subject.as_deref(), Some("user-123"));

    let mut no_identity = valid_claims("audience-1", "nonce-1");
    no_identity.as_object_mut().expect("object").remove("sub");
    no_identity.as_object_mut().expect("object").remove("email");
    let token = sign_id_token(&no_identity, TEST_KID, "RS256");
    let claims = validate_id_token(&token, &jwks, "audience-1", "nonce-1", now)
        .expect("identity claims are optional");
    assert_eq!(claims.subject, None);
    assert_eq!(claims.email, None);
}

#[test]
fn validate_id_token_rejects_wrong_alg_aud_iss_nonce_expiry_missing_expiry_and_signature() {
    let jwks = test_jwks();
    let now = now_seconds();

    let wrong_alg_token = sign_id_token(&valid_claims("aud-1", "nonce-1"), TEST_KID, "HS256");
    let wrong_issuer = sign_id_token(
        &{
            let mut claims = valid_claims("aud-1", "nonce-1");
            claims["iss"] = json!("https://evil.example");
            claims
        },
        TEST_KID,
        "RS256",
    );
    let wrong_audience = sign_id_token(&valid_claims("other-aud", "nonce-1"), TEST_KID, "RS256");
    let wrong_nonce = sign_id_token(&valid_claims("aud-1", "other-nonce"), TEST_KID, "RS256");
    let expired = sign_id_token(&claims("aud-1", "nonce-1", now), TEST_KID, "RS256");
    let missing_exp = sign_id_token(
        &{
            let mut claims = valid_claims("aud-1", "nonce-1");
            claims.as_object_mut().expect("object").remove("exp");
            claims
        },
        TEST_KID,
        "RS256",
    );
    let unknown_kid = sign_id_token(&valid_claims("aud-1", "nonce-1"), "other-kid", "RS256");
    let valid = sign_id_token(&valid_claims("aud-1", "nonce-1"), TEST_KID, "RS256");
    let (signature_prefix, signature) = valid.rsplit_once('.').expect("jwt pieces");
    let mut signature_chars: Vec<char> = signature.chars().collect();
    signature_chars[0] = if signature_chars[0] == 'A' { 'B' } else { 'A' };
    let bad_signature = format!(
        "{signature_prefix}.{}",
        signature_chars.into_iter().collect::<String>()
    );

    let cases: Vec<(&str, String, &str, &str)> = vec![
        (
            "wrong algorithm",
            wrong_alg_token,
            "aud-1",
            "unsupported algorithm",
        ),
        ("wrong issuer", wrong_issuer, "aud-1", "issuer"),
        ("wrong audience", wrong_audience, "aud-1", "audience"),
        ("empty expected audience", valid.clone(), "", "audience"),
        ("wrong nonce", wrong_nonce, "aud-1", "nonce"),
        ("expired", expired, "aud-1", "expired"),
        ("missing expiry", missing_exp, "aud-1", "expiry is missing"),
        (
            "unknown kid",
            unknown_kid,
            "aud-1",
            "signing key was not found",
        ),
        ("bad signature", bad_signature, "aud-1", "signature"),
    ];
    for (name, token, expected_audience, expected_fragment) in cases {
        let error = match validate_id_token(&token, &jwks, expected_audience, "nonce-1", now) {
            Ok(_) => panic!("case `{name}` unexpectedly validated"),
            Err(error) => error,
        };
        assert_eq!(
            error.kind,
            OAuthErrorKind::ValidationFailed,
            "case `{name}`: {error}"
        );
        assert!(
            error.detail.contains(expected_fragment),
            "case `{name}` expected `{expected_fragment}` in: {}",
            error.detail
        );
        assert!(
            !error.detail.contains(&token) && !error.detail.contains("eyJ"),
            "case `{name}` leaked the token: {}",
            error.detail
        );
    }

    for (name, token, expected_fragment) in [
        ("single segment", "not-a-jwt", "malformed"),
        ("two segments", "a.b", "malformed"),
        ("four segments", "a.b.c.d", "malformed"),
        ("empty segments", "..", "malformed"),
        ("invalid header encoding", "!!!.eyJ.abc", "encoding"),
    ] {
        let error = match validate_id_token(token, &jwks, "aud-1", "nonce-1", now) {
            Ok(_) => panic!("case `{name}` unexpectedly validated"),
            Err(error) => error,
        };
        assert_eq!(error.kind, OAuthErrorKind::ValidationFailed, "{name}");
        assert!(
            error.detail.contains(expected_fragment),
            "case `{name}` expected `{expected_fragment}` in: {}",
            error.detail
        );
        assert!(
            !error.detail.contains("eyJ"),
            "case `{name}` leaked: {}",
            error.detail
        );
    }
}

#[tokio::test]
async fn jwks_fetch_and_async_validation_use_the_loopback_jwks_endpoint() {
    let jwks_body = test_jwks().to_string();
    let server = MockServer::start(move |_| (200, jwks_body.clone()));
    let endpoints = mock_endpoints(&server.url());
    let client = reqwest::Client::new();

    let fetched = fetch_jwks_async(&client, &endpoints)
        .await
        .expect("fetch test JWKS");
    assert_eq!(fetched["keys"].as_array().map(Vec::len), Some(1));

    let token = sign_id_token(&valid_claims("aud-async", "nonce-async"), TEST_KID, "RS256");
    let claims =
        validate_id_token_with_jwks_async(&client, &endpoints, &token, "aud-async", "nonce-async")
            .await
            .expect("async validation succeeds");
    assert_eq!(claims.subject.as_deref(), Some("user-123"));
    assert_eq!(claims.email.as_deref(), Some("user@example.test"));

    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    for request in &requests {
        assert_eq!(request.method, "GET");
        assert_eq!(request.path, "/.well-known/jwks.json");
    }

    let error_server = MockServer::start(|_| (500, "jwks-body-secret-marker".to_owned()));
    let error = fetch_jwks_async(&client, &mock_endpoints(&error_server.url()))
        .await
        .expect_err("500 fails");
    assert_eq!(error.kind, OAuthErrorKind::Http);
    assert!(error.detail.contains("HTTP 500"), "{}", error.detail);
    assert!(
        !error.detail.contains("jwks-body-secret-marker")
            && !error.to_string().contains("jwks-body-secret-marker")
    );

    let bad_json_server = MockServer::start(|_| (200, "not json jwks-body-secret".to_owned()));
    let error = fetch_jwks_async(&client, &mock_endpoints(&bad_json_server.url()))
        .await
        .expect_err("invalid JSON fails");
    assert_eq!(error.kind, OAuthErrorKind::Http);
    assert!(error.detail.contains("not valid JSON"), "{}", error.detail);
    assert!(!error.detail.contains("jwks-body-secret"));
}

#[tokio::test]
async fn chatgpt_credentials_storage_is_private_redacted_and_categorised() {
    let temp = TempDir::new("oauth-credentials");
    let path = temp
        .path()
        .join("nested")
        .join("readyourvid.toml.auth.json");
    let credentials = test_credentials("access-token-secret", "refresh-token-secret");

    assert!(credentials.has_plan_scope());
    assert!(!credentials.needs_refresh(now_seconds()));
    let mut refreshed = credentials.clone();
    refreshed.expires_at = now_seconds() + 61;
    assert!(!refreshed.needs_refresh(now_seconds()));
    refreshed.expires_at = now_seconds() + 60;
    assert!(refreshed.needs_refresh(now_seconds()));
    let mut no_scope = credentials.clone();
    no_scope.scopes = vec!["openid".to_owned()];
    assert!(!no_scope.has_plan_scope());

    credentials.save(&path).expect("save credentials");
    let loaded = ChatGptCredentials::load(&path).expect("load credentials");
    assert_eq!(loaded, credentials);
    assert_eq!(format!("{credentials:?}"), "ChatGptCredentials(<redacted>)");
    let entries: Vec<String> = fs::read_dir(path.parent().expect("parent"))
        .expect("read credential dir")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(
        entries,
        vec!["readyourvid.toml.auth.json".to_owned()],
        "credential writes must be atomic and leave no temp file"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&path)
            .expect("credential metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "ChatGPT credentials must be owner-only");
    }

    let missing = temp.path().join("missing.auth.json");
    let error = ChatGptCredentials::load(&missing).expect_err("missing record");
    assert_eq!(error.kind, OAuthErrorKind::NotConnected);
    assert!(error.detail.contains("Continue with ChatGPT"));
    assert!(
        error.detail.contains("Settings on Android"),
        "{}",
        error.detail
    );
    assert!(
        error.detail.contains("`readyourvid serve`"),
        "{}",
        error.detail
    );
    assert!(
        error.detail.contains("/oauth/chatgpt/start"),
        "{}",
        error.detail
    );

    let invalid = temp.path().join("invalid.auth.json");
    fs::write(&invalid, "{ not json access-token-secret").expect("write invalid credentials");
    let error = ChatGptCredentials::load(&invalid).expect_err("invalid record");
    assert_eq!(error.kind, OAuthErrorKind::InvalidCredentials);
    assert!(error.detail.contains("not valid"));
    assert!(!error.detail.contains("access-token-secret"));
    assert!(!error.to_string().contains("access-token-secret"));

    let client = reqwest::Client::new();
    let endpoints = OAuthEndpoints::default();
    let error = refresh_chatgpt_credentials_async(&client, &missing, &endpoints)
        .await
        .expect_err("missing credentials cannot refresh");
    assert_eq!(error.kind, OAuthErrorKind::NotConnected);
    let error = refresh_chatgpt_credentials_async(&client, &invalid, &endpoints)
        .await
        .expect_err("invalid credentials cannot refresh");
    assert_eq!(error.kind, OAuthErrorKind::InvalidCredentials);

    let token = ChatGptTokenResponse {
        access_token: "access-secret".to_owned(),
        refresh_token: Some("refresh-secret".to_owned()),
        id_token: Some("id-secret".to_owned()),
        expires_in: Some(3600),
        scope: Some("openid".to_owned()),
        token_type: Some("Bearer".to_owned()),
        client_id: Some("client".to_owned()),
    };
    let debug = format!("{token:?}");
    assert_eq!(debug, "ChatGptTokenResponse(<redacted>)");
    assert!(!debug.contains("access-secret"));
    assert!(!debug.contains("refresh-secret"));
}

#[tokio::test]
async fn chatgpt_callback_exchanges_code_validates_id_token_and_writes_files() {
    let id_token_holder = Arc::new(Mutex::new(String::new()));
    let id_token_for_server = Arc::clone(&id_token_holder);
    let models_body = json!({
        "models": [
            { "slug": "gpt-no-visibility" },
            { "slug": "gpt-hidden-first", "visibility": "hidden" },
            {
                "slug": "gpt-test-slug",
                "display_name": "GPT Test Slug",
                "visibility": "list",
                "context_length": 128000
            },
            { "slug": "gpt-second", "display_name": "GPT Second", "visibility": "list" }
        ]
    })
    .to_string();
    let models_for_server = models_body.clone();
    let server =
        MockServer::start(
            move |request| match (request.method.as_str(), request.path.as_str()) {
                ("POST", "/api/accounts/oauth/token") => {
                    let id_token = id_token_for_server.lock().expect("id token lock").clone();
                    (
                    200,
                    json!({
                        "access_token": "cg-access-secret",
                        "refresh_token": "cg-refresh-secret",
                        "id_token": id_token,
                        "expires_in": 3600,
                        "token_type": "Bearer",
                        "scope": "openid profile email offline_access chatgpt.tokens.use.direct",
                        "client_id": "oaiapp_issued"
                    })
                    .to_string(),
                )
                }
                ("GET", "/.well-known/jwks.json") => (200, test_jwks().to_string()),
                ("GET", "/v1/models") => (200, models_for_server.clone()),
                _ => (404, "unexpected endpoint".to_owned()),
            },
        );
    let endpoints = mock_endpoints(&server.url());
    let temp = TempDir::new("chatgpt-callback");
    let config_path = temp.path().join("readyourvid.toml");
    let store = OAuthStateStore::new();

    let started = start_chatgpt(&store, Some(&config_path), 4321, &endpoints).await;
    let id_token = sign_id_token(
        &valid_claims("oaiapp_issued", &started.nonce),
        TEST_KID,
        "RS256",
    );
    *id_token_holder.lock().expect("id token lock") = id_token.clone();

    let query = encode_query(&[
        ("state", &started.state),
        ("code", "auth-code-secret"),
        ("client_id", "oaiapp_issued"),
    ]);
    let result = callback_chatgpt_async(&store, &query, &endpoints).await;

    assert_eq!(result.status.as_u16(), 200);
    assert!(result.location.is_none());
    let response = result.clone().into_response();
    assert_eq!(
        response
            .headers()
            .get("cache-control")
            .and_then(|value| value.to_str().ok()),
        Some("no-store")
    );
    assert_eq!(
        response
            .headers()
            .get("referrer-policy")
            .and_then(|value| value.to_str().ok()),
        Some("no-referrer")
    );
    let html = result.html.expect("success page");
    assert!(html.contains("ChatGPT connected"), "{html}");
    assert!(html.contains("gpt-test-slug"), "{html}");
    assert_no_secret_material(
        &html,
        &[
            "cg-access-secret",
            "cg-refresh-secret",
            &id_token,
            "auth-code-secret",
            &started.state,
            "eyJ",
        ],
        "chatgpt success page",
    );
    assert!(store.is_empty());

    let requests = server.requests();
    let token_request = requests
        .iter()
        .find(|request| request.path == "/api/accounts/oauth/token")
        .expect("token exchange request");
    assert_eq!(token_request.method, "POST");
    assert_eq!(
        token_request.header("content-type"),
        Some("application/x-www-form-urlencoded")
    );
    let token_form = query_map(&token_request.body);
    let form_value = |name: &str| {
        token_form
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    };
    assert_eq!(form_value("grant_type"), Some("authorization_code"));
    assert_eq!(form_value("code"), Some("auth-code-secret"));
    assert_eq!(
        form_value("redirect_uri"),
        Some(started.redirect_uri.as_str())
    );
    assert_eq!(
        form_value("client_id"),
        Some("oaiapp_issued"),
        "a new registration exchanges the issued callback client id, not dynamic_agent_client"
    );
    assert_eq!(form_value("resource"), Some("https://api.openai.com/v1"));
    let verifier = form_value("code_verifier").expect("PKCE verifier in token exchange");
    assert_eq!(pkce_challenge(verifier), started.challenge);
    assert!(
        !token_request.body.contains("client_secret"),
        "public client must not send a client secret"
    );

    let jwks_request = requests
        .iter()
        .find(|request| request.path == "/.well-known/jwks.json")
        .expect("JWKS request");
    assert_eq!(jwks_request.method, "GET");
    let models_request = requests
        .iter()
        .find(|request| request.path == "/v1/models")
        .expect("models request");
    assert_eq!(
        models_request.header("authorization"),
        Some("Bearer cg-access-secret")
    );
    assert_eq!(requests.len(), 3, "token, jwks, and models requests");

    let raw_config = fs::read_to_string(&config_path).expect("read written config");
    assert_no_secret_material(
        &raw_config,
        &[
            "cg-access-secret",
            "cg-refresh-secret",
            &id_token,
            "auth-code-secret",
            "eyJ",
        ],
        "written chatgpt config",
    );
    assert!(!raw_config.contains("api_key"));
    let config: toml::Value = toml::from_str(&raw_config).expect("config is TOML");
    assert_eq!(config["provider"].as_str(), Some("chatgpt"));
    assert_eq!(
        config["base_url"].as_str(),
        Some("https://api.openai.com/v1")
    );
    assert_eq!(config["model"].as_str(), Some("gpt-test-slug"));
    assert_eq!(config["timeout_seconds"].as_integer(), Some(180));
    assert_eq!(config["context_budget_tokens"].as_integer(), Some(200_000));
    assert_eq!(config["section_concurrency"].as_integer(), Some(4));

    let credentials_path = oauth_credentials_path_for(&config_path);
    let saved = ChatGptCredentials::load(&credentials_path).expect("saved credentials");
    assert_eq!(saved.client_id, "oaiapp_issued");
    assert_eq!(saved.ext_agent_host_id, started.ext_agent_host_id);
    assert_eq!(saved.subject.as_deref(), Some("user-123"));
    assert_eq!(saved.email.as_deref(), Some("user@example.test"));
    assert_eq!(saved.id_token, id_token);
    assert_eq!(saved.access_token, "cg-access-secret");
    assert_eq!(saved.refresh_token, "cg-refresh-secret");
    assert_eq!(saved.token_type, "Bearer");
    assert!(saved.expires_at > now_seconds() + 3000);
    assert!(saved.has_plan_scope());
    assert!(saved.saved_at > 0);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&credentials_path)
            .expect("credential metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }
}

#[tokio::test]
async fn chatgpt_callback_rejects_invalid_or_denied_requests_without_files() {
    let temp = TempDir::new("chatgpt-callback-invalid");
    let config_path = temp.path().join("readyourvid.toml");
    let store = OAuthStateStore::new();
    let server = MockServer::start(|_| (500, "must not be requested".to_owned()));
    let endpoints = mock_endpoints(&server.url());

    for (name, query) in [
        ("empty query", ""),
        ("unknown state", "state=unknown&code=secret-code-1234"),
        ("invalid encoding", "state=%ZZ&code=secret-code-1234"),
        ("missing code", "state=unknown&error=server_error"),
    ] {
        let result = callback_chatgpt_async(&store, query, &endpoints).await;
        assert_eq!(result.status.as_u16(), 400, "case `{name}`");
        assert!(result.location.is_none());
        let html = result.html.expect("error page");
        assert!(
            !html.contains("secret-code-1234"),
            "case `{name}` leaked code: {html}"
        );
        assert!(!html.contains("must not be requested"));
    }

    assert!(!oauth_credentials_path_for(&config_path).exists());
    let started = start_chatgpt(&store, Some(&config_path), 4321, &endpoints).await;
    let partial = ChatGptCredentials::load(&oauth_credentials_path_for(&config_path))
        .expect("start persists a partial record");
    assert_eq!(partial.ext_agent_host_id, started.ext_agent_host_id);
    assert!(partial.client_id.trim().is_empty());
    assert!(!partial.has_usable_tokens());
    let denied = encode_query(&[
        ("state", &started.state),
        ("error", "access_denied"),
        ("code", "denied-code-secret"),
    ]);
    let result = callback_chatgpt_async(&store, &denied, &endpoints).await;
    assert_eq!(result.status.as_u16(), 400);
    let html = result.html.expect("denial page");
    assert!(html.contains("cancelled (access denied)"), "{html}");
    assert_no_secret_material(
        &html,
        &["denied-code-secret", &started.state],
        "chatgpt denial page",
    );
    assert!(store.is_empty());
    assert!(server.requests().is_empty());
    assert!(!config_path.exists());
    let after_denial = ChatGptCredentials::load(&oauth_credentials_path_for(&config_path))
        .expect("partial record remains after denial");
    assert_eq!(after_denial, partial);
    assert!(!after_denial.has_usable_tokens());
}

#[tokio::test]
async fn chatgpt_callback_exchange_failure_is_safe_and_saves_nothing() {
    let server = MockServer::start(|_| {
        (
            400,
            json!({
                "error": {
                    "code": "invalid_grant",
                    "message": "secret-message-marker auth-code-secret"
                }
            })
            .to_string(),
        )
    });
    let endpoints = mock_endpoints(&server.url());
    let temp = TempDir::new("chatgpt-callback-exchange-fail");
    let config_path = temp.path().join("readyourvid.toml");
    let store = OAuthStateStore::new();
    let started = start_chatgpt(&store, Some(&config_path), 4321, &endpoints).await;

    let query = encode_query(&[
        ("state", &started.state),
        ("code", "auth-code-secret"),
        ("client_id", "oaiapp_issued"),
    ]);
    let result = callback_chatgpt_async(&store, &query, &endpoints).await;

    assert_eq!(result.status.as_u16(), 502);
    let html = result.html.expect("exchange failure page");
    assert!(html.contains("ChatGPT sign-in failed"), "{html}");
    assert!(html.contains("invalid_grant"), "{html}");
    assert!(
        html.contains("Continue with ChatGPT in Settings on Android"),
        "exchange failure must carry durable reconnect guidance: {html}"
    );
    assert!(html.contains("`readyourvid serve`"), "{html}");
    assert!(html.contains("/oauth/chatgpt/start"), "{html}");
    assert_no_secret_material(
        &html,
        &[
            "auth-code-secret",
            "secret-message-marker",
            &started.state,
            "eyJ",
        ],
        "chatgpt exchange failure page",
    );
    assert!(store.is_empty());
    assert_eq!(server.requests().len(), 1);
    assert_eq!(server.requests()[0].path, "/api/accounts/oauth/token");
    assert!(!config_path.exists());
    let partial = ChatGptCredentials::load(&oauth_credentials_path_for(&config_path))
        .expect("start persists a partial record");
    assert_eq!(partial.ext_agent_host_id, started.ext_agent_host_id);
    assert!(partial.client_id.trim().is_empty());
    assert!(partial.access_token.trim().is_empty());
    assert!(partial.refresh_token.trim().is_empty());
    assert!(partial.id_token.trim().is_empty());
    assert!(!partial.has_usable_tokens());
}

type TokenResponseCase<'a> = (&'a str, Value, Option<&'a str>, u16, &'a str, usize);

fn assert_partial_unconnected(config_path: &std::path::Path, expected_host_id: &str) {
    let partial = ChatGptCredentials::load(&oauth_credentials_path_for(config_path))
        .expect("partial credentials record");
    assert_eq!(partial.ext_agent_host_id, expected_host_id);
    assert!(partial.client_id.trim().is_empty());
    assert!(partial.access_token.trim().is_empty());
    assert!(partial.refresh_token.trim().is_empty());
    assert!(partial.id_token.trim().is_empty());
    assert!(
        !partial.has_usable_tokens(),
        "a host-id-only partial record must not be treated as connected"
    );
}

#[tokio::test]
async fn chatgpt_callback_validates_token_response_fields_and_scope() {
    let cases: Vec<TokenResponseCase> = vec![
        (
            "missing access token",
            json!({}),
            Some("oaiapp_issued"),
            502,
            "did not include an access token",
            1,
        ),
        (
            "missing issued client id",
            json!({ "access_token": "tok-access-secret" }),
            None,
            400,
            "did not return the issued client id",
            0,
        ),
        (
            "missing scope",
            json!({
                "access_token": "tok-access-secret",
                "refresh_token": "tok-refresh-secret",
                "id_token": "tok-id-secret",
                "client_id": "oaiapp_issued"
            }),
            Some("oaiapp_issued"),
            403,
            "plan usage was not granted",
            1,
        ),
        (
            "missing refresh token",
            json!({
                "access_token": "tok-access-secret",
                "id_token": "tok-id-secret",
                "client_id": "oaiapp_issued",
                "scope": "openid chatgpt.tokens.use.direct"
            }),
            Some("oaiapp_issued"),
            502,
            "refresh token",
            1,
        ),
        (
            "missing id token",
            json!({
                "access_token": "tok-access-secret",
                "refresh_token": "tok-refresh-secret",
                "client_id": "oaiapp_issued",
                "scope": "openid chatgpt.tokens.use.direct"
            }),
            Some("oaiapp_issued"),
            502,
            "ID token",
            1,
        ),
    ];

    for (
        name,
        token_body,
        callback_client_id,
        expected_status,
        expected_message,
        expected_requests,
    ) in cases
    {
        let body = token_body.to_string();
        let server = MockServer::start(move |_| (200, body.clone()));
        let endpoints = mock_endpoints(&server.url());
        let temp = TempDir::new("chatgpt-callback-field");
        let config_path = temp.path().join("readyourvid.toml");
        let store = OAuthStateStore::new();
        let started = start_chatgpt(&store, Some(&config_path), 4321, &endpoints).await;
        let mut fields = vec![
            ("state", started.state.as_str()),
            ("code", "auth-code-secret"),
        ];
        if let Some(client_id) = callback_client_id {
            fields.push(("client_id", client_id));
        }
        let query = encode_query(&fields);

        let result = callback_chatgpt_async(&store, &query, &endpoints).await;

        assert_eq!(result.status.as_u16(), expected_status, "case `{name}`");
        let html = result.html.expect("error page");
        assert!(
            html.contains(expected_message),
            "case `{name}` missing `{expected_message}`: {html}"
        );
        assert_no_secret_material(
            &html,
            &[
                "auth-code-secret",
                "tok-access-secret",
                "tok-refresh-secret",
                "tok-id-secret",
                &started.state,
            ],
            name,
        );
        assert_eq!(server.requests().len(), expected_requests, "case `{name}`");
        assert!(!config_path.exists(), "case `{name}`");
        assert_partial_unconnected(&config_path, &started.ext_agent_host_id);
    }
}

#[tokio::test]
async fn chatgpt_callback_rejects_client_id_mismatches_before_saving() {
    let temp = TempDir::new("chatgpt-client-id-mismatch");
    let config_path = temp.path().join("readyourvid.toml");
    let store = OAuthStateStore::new();

    // Token response client_id must match the issued callback client id.
    let server = MockServer::start(|_| {
        (
            200,
            json!({
                "access_token": "tok-access-secret",
                "refresh_token": "tok-refresh-secret",
                "id_token": "tok-id-secret",
                "expires_in": 3600,
                "scope": "openid chatgpt.tokens.use.direct",
                "client_id": "oaiapp_other"
            })
            .to_string(),
        )
    });
    let endpoints = mock_endpoints(&server.url());
    let started = start_chatgpt(&store, Some(&config_path), 4321, &endpoints).await;
    let query = encode_query(&[
        ("state", &started.state),
        ("code", "auth-code-secret"),
        ("client_id", "oaiapp_issued"),
    ]);

    let result = callback_chatgpt_async(&store, &query, &endpoints).await;

    assert_eq!(result.status.as_u16(), 400);
    let html = result.html.expect("client id mismatch page");
    assert!(html.contains("conflicting client ids"), "{html}");
    assert_no_secret_material(
        &html,
        &[
            "tok-access-secret",
            "tok-refresh-secret",
            "tok-id-secret",
            "auth-code-secret",
            &started.state,
        ],
        "token client id mismatch",
    );
    assert_eq!(
        server.requests().len(),
        1,
        "token exchange happens before the response client id is rejected"
    );
    assert_eq!(server.requests()[0].path, "/api/accounts/oauth/token");
    assert!(!config_path.exists());
    assert_partial_unconnected(&config_path, &started.ext_agent_host_id);

    // A re-authentication uses the saved requested client id and rejects a different callback id
    // before contacting the token endpoint.
    let reauth_temp = TempDir::new("chatgpt-reauth-client-id");
    let reauth_config = reauth_temp.path().join("readyourvid.toml");
    let credentials_path = oauth_credentials_path_for(&reauth_config);
    let existing = test_credentials("saved-access", "saved-refresh");
    existing
        .save(&credentials_path)
        .expect("save existing creds");
    let server = MockServer::start(|_| (500, "must not be called".to_owned()));
    let endpoints = mock_endpoints(&server.url());
    let store = OAuthStateStore::new();
    let reauth = start_chatgpt(&store, Some(&reauth_config), 4321, &endpoints).await;

    // Omitting callback client_id on reauth is accepted and the exchange sends the saved client id;
    // the token endpoint failure stops before credentials are saved.
    let query = encode_query(&[("state", &reauth.state), ("code", "auth-code-secret")]);
    let result = callback_chatgpt_async(&store, &query, &endpoints).await;
    assert_eq!(result.status.as_u16(), 502);
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].path, "/api/accounts/oauth/token");
    let form = query_map(&requests[0].body);
    let form_value = |name: &str| {
        form.iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    };
    assert_eq!(
        form_value("client_id"),
        Some("oaiapp_existing"),
        "reauth must exchange with the requested saved client id"
    );
    assert_eq!(
        ChatGptCredentials::load(&credentials_path).expect("creds"),
        existing
    );
    assert!(!reauth_config.exists());

    let server = MockServer::start(|_| (500, "must not be called".to_owned()));
    let endpoints = mock_endpoints(&server.url());
    let store = OAuthStateStore::new();
    let reauth = start_chatgpt(&store, Some(&reauth_config), 4321, &endpoints).await;
    let query = encode_query(&[
        ("state", &reauth.state),
        ("code", "auth-code-secret"),
        ("client_id", "oaiapp_other"),
    ]);
    let result = callback_chatgpt_async(&store, &query, &endpoints).await;
    assert_eq!(result.status.as_u16(), 400);
    let html = result.html.expect("reauth client id mismatch page");
    assert!(html.contains("different client id"), "{html}");
    assert_no_secret_material(
        &html,
        &["auth-code-secret", &reauth.state],
        "reauth callback client id mismatch",
    );
    assert!(
        server.requests().is_empty(),
        "mismatched reauth callback client id must be rejected before exchange"
    );
    assert_eq!(
        ChatGptCredentials::load(&credentials_path).expect("creds"),
        existing
    );
    assert!(!reauth_config.exists());
}

#[tokio::test]
async fn chatgpt_callback_rejects_wrong_nonce_and_has_no_eligible_model() {
    // Wrong nonce: a syntactically valid, signed ID token fails claim validation.
    let wrong_nonce_body = json!({
        "access_token": "cg-access-secret",
        "refresh_token": "cg-refresh-secret",
        "id_token": sign_id_token(
            &valid_claims("oaiapp_issued", "wrong-nonce"),
            TEST_KID,
            "RS256"
        ),
        "expires_in": 3600,
        "scope": "openid chatgpt.tokens.use.direct",
        "client_id": "oaiapp_issued"
    })
    .to_string();
    let models_body = json!({
        "models": [
            { "slug": "gpt-visible", "visibility": "list" }
        ]
    })
    .to_string();
    let models_for_server = models_body.clone();
    let server = MockServer::start(move |request| match request.path.as_str() {
        "/api/accounts/oauth/token" => (200, wrong_nonce_body.clone()),
        "/.well-known/jwks.json" => (200, test_jwks().to_string()),
        "/v1/models" => (200, models_for_server.clone()),
        _ => (404, "unexpected".to_owned()),
    });
    let endpoints = mock_endpoints(&server.url());
    let temp = TempDir::new("chatgpt-callback-nonce");
    let config_path = temp.path().join("readyourvid.toml");
    let store = OAuthStateStore::new();
    let started = start_chatgpt(&store, Some(&config_path), 4321, &endpoints).await;
    let query = encode_query(&[
        ("state", &started.state),
        ("code", "auth-code-secret"),
        ("client_id", "oaiapp_issued"),
    ]);

    let result = callback_chatgpt_async(&store, &query, &endpoints).await;

    assert_eq!(result.status.as_u16(), 400);
    let html = result.html.expect("nonce failure page");
    assert!(html.contains("could not be verified"), "{html}");
    assert!(html.contains("nonce"), "{html}");
    assert_no_secret_material(
        &html,
        &[
            "cg-access-secret",
            "cg-refresh-secret",
            "auth-code-secret",
            &started.state,
            "eyJ",
        ],
        "nonce failure page",
    );
    let requests = server.requests();
    let paths: Vec<&str> = requests
        .iter()
        .map(|request| request.path.as_str())
        .collect();
    assert!(paths.contains(&"/api/accounts/oauth/token"));
    assert!(paths.contains(&"/.well-known/jwks.json"));
    assert!(
        !paths.contains(&"/v1/models"),
        "invalid ID token must stop before loading models: {paths:?}"
    );
    assert!(!config_path.exists());
    assert_partial_unconnected(&config_path, &started.ext_agent_host_id);

    // No eligible model: ID token validates, but the models list has only hidden entries.
    let id_token_holder = Arc::new(Mutex::new(String::new()));
    let id_token_for_server = Arc::clone(&id_token_holder);
    let server = MockServer::start(move |request| match request.path.as_str() {
        "/api/accounts/oauth/token" => {
            let id_token = id_token_for_server.lock().expect("token lock").clone();
            (
                200,
                json!({
                    "access_token": "cg-access-secret",
                    "refresh_token": "cg-refresh-secret",
                    "id_token": id_token,
                    "expires_in": 3600,
                    "scope": "openid chatgpt.tokens.use.direct",
                    "client_id": "oaiapp_issued"
                })
                .to_string(),
            )
        }
        "/.well-known/jwks.json" => (200, test_jwks().to_string()),
        "/v1/models" => (
            200,
            json!({ "models": [{ "slug": "hidden-only", "visibility": "hidden" }] }).to_string(),
        ),
        _ => (404, "unexpected".to_owned()),
    });
    let endpoints = mock_endpoints(&server.url());
    let temp = TempDir::new("chatgpt-callback-no-model");
    let config_path = temp.path().join("readyourvid.toml");
    let store = OAuthStateStore::new();
    let started = start_chatgpt(&store, Some(&config_path), 4321, &endpoints).await;
    let id_token = sign_id_token(
        &valid_claims("oaiapp_issued", &started.nonce),
        TEST_KID,
        "RS256",
    );
    *id_token_holder.lock().expect("token lock") = id_token.clone();
    let query = encode_query(&[
        ("state", &started.state),
        ("code", "auth-code-secret"),
        ("client_id", "oaiapp_issued"),
    ]);

    let result = callback_chatgpt_async(&store, &query, &endpoints).await;

    assert_eq!(result.status.as_u16(), 502);
    let html = result.html.expect("models failure page");
    assert!(html.contains("models could not be loaded"), "{html}");
    assert!(html.contains("no eligible ChatGPT model"), "{html}");
    assert_no_secret_material(
        &html,
        &[
            "cg-access-secret",
            "cg-refresh-secret",
            "auth-code-secret",
            &id_token,
            &started.state,
        ],
        "models failure page",
    );
    assert!(!config_path.exists());
    assert_partial_unconnected(&config_path, &started.ext_agent_host_id);
}

// ---- Refresh and safe provider error codes ----

#[tokio::test]
async fn refresh_chatgpt_validates_a_new_id_token_and_rotates_credentials() {
    let temp = TempDir::new("chatgpt-refresh-id-token");
    let credentials_path = temp.path().join("readyourvid.toml.auth.json");
    let original = ChatGptCredentials {
        expires_at: 0,
        ..test_credentials("old-access", "old-refresh")
    };
    original
        .save(&credentials_path)
        .expect("save expired creds");
    let refreshed_claims = valid_claims("oaiapp_existing", "unused-refresh-nonce");
    let refreshed_id_token = sign_id_token(&refreshed_claims, TEST_KID, "RS256");
    let expected_id_token = refreshed_id_token.clone();
    let server = MockServer::start(move |request| match request.path.as_str() {
        "/api/accounts/oauth/token" => (
            200,
            json!({
                "access_token": "new-access",
                "refresh_token": "new-refresh",
                "id_token": refreshed_id_token,
                "expires_in": 3600,
                "token_type": "Bearer",
                "scope": "openid chatgpt.tokens.use.direct"
            })
            .to_string(),
        ),
        "/.well-known/jwks.json" => (200, test_jwks().to_string()),
        _ => (404, "unexpected".to_owned()),
    });
    let endpoints = mock_endpoints(&server.url());
    let client = reqwest::Client::new();

    let refreshed = refresh_chatgpt_credentials_async(&client, &credentials_path, &endpoints)
        .await
        .expect("valid refreshed id token and scope refresh the record");

    assert_eq!(refreshed.access_token, "new-access");
    assert_eq!(refreshed.refresh_token, "new-refresh");
    assert_eq!(refreshed.id_token, expected_id_token);
    assert_eq!(refreshed.client_id, "oaiapp_existing");
    assert_eq!(refreshed.subject.as_deref(), Some("user-123"));
    assert_eq!(refreshed.email.as_deref(), Some("user@example.test"));
    assert!(refreshed.has_plan_scope());
    let saved = ChatGptCredentials::load(&credentials_path).expect("saved refreshed creds");
    assert_eq!(saved, refreshed);

    let requests = server.requests();
    assert_eq!(requests.len(), 2, "token refresh plus JWKS validation");
    let token_request = requests
        .iter()
        .find(|request| request.path == "/api/accounts/oauth/token")
        .expect("token refresh request");
    assert_eq!(token_request.method, "POST");
    let form = query_map(&token_request.body);
    let form_value = |name: &str| {
        form.iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    };
    assert_eq!(form_value("grant_type"), Some("refresh_token"));
    assert_eq!(form_value("client_id"), Some("oaiapp_existing"));
    assert_eq!(form_value("refresh_token"), Some("old-refresh"));
    assert!(
        !token_request.body.contains("code_verifier"),
        "refresh must not send a PKCE verifier: {}",
        token_request.body
    );
    let jwks_request = requests
        .iter()
        .find(|request| request.path == "/.well-known/jwks.json")
        .expect("JWKS request");
    assert_eq!(jwks_request.method, "GET");
}

#[tokio::test]
async fn refresh_chatgpt_rejects_invalid_id_tokens_and_missing_plan_scope_without_saving() {
    let temp = TempDir::new("chatgpt-refresh-invalid");
    let credentials_path = temp.path().join("readyourvid.toml.auth.json");
    let original = ChatGptCredentials {
        expires_at: 0,
        ..test_credentials("old-access-secret", "old-refresh-secret")
    };
    original
        .save(&credentials_path)
        .expect("save expired creds");
    let valid_id_token = sign_id_token(
        &valid_claims("oaiapp_existing", "refresh-nonce"),
        TEST_KID,
        "RS256",
    );
    let wrong_audience_token = sign_id_token(
        &valid_claims("other-audience", "refresh-nonce"),
        TEST_KID,
        "RS256",
    );
    let mut wrong_issuer_claims = valid_claims("oaiapp_existing", "refresh-nonce");
    wrong_issuer_claims["iss"] = json!("https://evil.example");
    let wrong_issuer_token = sign_id_token(&wrong_issuer_claims, TEST_KID, "RS256");
    let expired_token = sign_id_token(
        &claims(
            "oaiapp_existing",
            "refresh-nonce",
            now_seconds().saturating_sub(60),
        ),
        TEST_KID,
        "RS256",
    );
    let cases = [
        (
            "wrong audience",
            json!({
                "access_token": "new-access-secret",
                "refresh_token": "new-refresh-secret",
                "id_token": wrong_audience_token,
                "expires_in": 3600,
                "scope": "openid chatgpt.tokens.use.direct"
            })
            .to_string(),
            "audience",
            2,
        ),
        (
            "wrong issuer",
            json!({
                "access_token": "new-access-secret",
                "refresh_token": "new-refresh-secret",
                "id_token": wrong_issuer_token,
                "expires_in": 3600,
                "scope": "openid chatgpt.tokens.use.direct"
            })
            .to_string(),
            "issuer",
            2,
        ),
        (
            "expired id token",
            json!({
                "access_token": "new-access-secret",
                "refresh_token": "new-refresh-secret",
                "id_token": expired_token,
                "expires_in": 3600,
                "scope": "openid chatgpt.tokens.use.direct"
            })
            .to_string(),
            "expired",
            2,
        ),
        (
            "malformed id token",
            json!({
                "access_token": "new-access-secret",
                "refresh_token": "new-refresh-secret",
                "id_token": "not-a-jwt",
                "expires_in": 3600,
                "scope": "openid chatgpt.tokens.use.direct"
            })
            .to_string(),
            "malformed",
            2,
        ),
        (
            "missing plan scope",
            json!({
                "access_token": "new-access-secret",
                "refresh_token": "new-refresh-secret",
                "id_token": valid_id_token,
                "expires_in": 3600,
                "scope": "openid"
            })
            .to_string(),
            "did not grant plan usage",
            1,
        ),
    ];

    for (name, token_body, expected_detail, expected_requests) in cases {
        let body = token_body.clone();
        let server = MockServer::start(move |request| match request.path.as_str() {
            "/api/accounts/oauth/token" => (200, body.clone()),
            "/.well-known/jwks.json" => (200, test_jwks().to_string()),
            _ => (404, "unexpected".to_owned()),
        });
        let endpoints = mock_endpoints(&server.url());
        let client = reqwest::Client::new();

        let error = refresh_chatgpt_credentials_async(&client, &credentials_path, &endpoints)
            .await
            .expect_err("invalid refreshed credentials must fail");

        assert_eq!(error.kind, OAuthErrorKind::RefreshFailed, "case `{name}`");
        assert!(
            error.detail.contains(expected_detail),
            "case `{name}` expected `{expected_detail}` in: {}",
            error.detail
        );
        for secret in [
            "new-access-secret",
            "new-refresh-secret",
            "old-access-secret",
            "old-refresh-secret",
            &valid_id_token,
            &wrong_audience_token,
            &wrong_issuer_token,
            &expired_token,
            "eyJ",
        ] {
            assert!(
                !error.detail.contains(secret) && !error.to_string().contains(secret),
                "case `{name}` leaked `{secret}`: {error}"
            );
        }
        assert_eq!(
            server.requests().len(),
            expected_requests,
            "case `{name}` request count"
        );
        let saved = ChatGptCredentials::load(&credentials_path).expect("original creds still load");
        assert_eq!(
            saved, original,
            "case `{name}` must not save partial refresh results"
        );
    }
}

#[tokio::test]
async fn provider_error_codes_drop_freeform_or_credential_like_values() {
    let cases: Vec<(&str, String, Option<&str>, &[&str])> = vec![
        (
            "short identifier",
            json!({
                "error": {
                    "code": "invalid_code",
                    "message": "secret-message-marker"
                }
            })
            .to_string(),
            Some("invalid_code"),
            &["secret-message-marker"],
        ),
        (
            "overlong identifier",
            json!({
                "error": {
                    "code": "longcredentialcodevalueabcdefghijklmnopqrstuvwxyz"
                }
            })
            .to_string(),
            None,
            &["longcredentialcodevalueabcdefghijklmnopqrstuvwxyz"],
        ),
        (
            "free-form credential shape",
            json!({ "error": "sk-footer-secret-value" }).to_string(),
            None,
            &["sk-footer-secret-value", "sk-"],
        ),
        (
            "rejected prefix",
            json!({ "error": "sk_live_secret_value" }).to_string(),
            None,
            &["sk_live_secret_value", "sk_"],
        ),
        (
            "bearer phrase",
            json!({ "error": { "code": "BearerSecretToken" } }).to_string(),
            None,
            &["BearerSecretToken"],
        ),
        (
            "jwt-shaped code",
            json!({ "error": { "type": "eyJhbGciOiJIUzI1NiJ9" } }).to_string(),
            None,
            &["eyJhbGciOiJIUzI1NiJ9", "eyJ"],
        ),
        (
            "github prefix",
            json!({ "error": { "code": "ghp_secretToken123456" } }).to_string(),
            None,
            &["ghp_secretToken123456", "ghp_"],
        ),
        (
            "non-json body",
            "plain provider failure sk-freeform-secret".to_owned(),
            None,
            &["sk-freeform-secret", "plain provider failure"],
        ),
    ];

    for (name, response_body, expected_code, rejected) in cases {
        let server = MockServer::start(move |_| (400, response_body.clone()));
        let endpoints = mock_endpoints(&server.url());
        let error = exchange_chatgpt_code_async(
            &endpoints,
            "http://127.0.0.1:4321/auth/callback",
            "code-secret-marker",
            "verifier-secret-marker",
            "oaiapp_issued",
        )
        .await
        .expect_err("HTTP 400 fails the exchange");
        assert_eq!(error.kind, OAuthErrorKind::ExchangeFailed, "case `{name}`");
        assert!(
            error.detail.contains("HTTP 400"),
            "case `{name}`: {}",
            error.detail
        );
        if let Some(code) = expected_code {
            assert!(
                error.detail.contains(&format!("`{code}`")),
                "case `{name}` missing code: {}",
                error.detail
            );
        } else {
            assert!(
                !error.detail.contains('`'),
                "case `{name}` must not include an error code: {}",
                error.detail
            );
        }
        for secret in rejected
            .iter()
            .chain(["code-secret-marker", "verifier-secret-marker"].iter())
        {
            assert!(
                !error.detail.contains(secret) && !error.to_string().contains(secret),
                "case `{name}` leaked `{secret}`: {}",
                error.detail
            );
        }
    }
}

// ---- OpenRouter flows ----

#[tokio::test]
async fn openrouter_callback_exchanges_code_and_writes_provider_config() {
    let server =
        MockServer::start(
            |request| match (request.method.as_str(), request.path.as_str()) {
                ("POST", "/api/v1/auth/keys") => {
                    (200, json!({ "key": "or-key-secret-1234" }).to_string())
                }
                ("GET", "/api/v1/models") => (
                    200,
                    json!({
                        "data": [
                            { "id": "vendor/other" },
                            { "id": "openrouter/auto" }
                        ]
                    })
                    .to_string(),
                ),
                _ => (404, "unexpected".to_owned()),
            },
        );
    let endpoints = mock_endpoints(&server.url());
    let temp = TempDir::new("openrouter-callback");
    let config_path = temp.path().join("readyourvid.toml");
    let store = OAuthStateStore::new();

    let start = start_openrouter_async(&store, Some(&config_path), 4567, &endpoints).await;
    assert_eq!(start.status.as_u16(), 302);
    let location = start.location.expect("authorize URL");
    let state = query_param(&location, "state").expect("state");
    let challenge = query_param(&location, "code_challenge").expect("challenge");
    assert_eq!(
        query_param(&location, "callback_url").as_deref(),
        Some("http://127.0.0.1:4567/oauth/openrouter/callback")
    );

    let query = encode_query(&[("state", &state), ("code", "or-code-secret")]);
    let result = callback_openrouter_async(&store, &query, &endpoints).await;

    assert_eq!(result.status.as_u16(), 200);
    let response = result.clone().into_response();
    assert_eq!(
        response
            .headers()
            .get("cache-control")
            .and_then(|value| value.to_str().ok()),
        Some("no-store")
    );
    let html = result.html.expect("success page");
    assert!(html.contains("OpenRouter connected"), "{html}");
    assert!(html.contains("openrouter/auto"), "{html}");
    assert_no_secret_material(
        &html,
        &[
            "or-key-secret-1234",
            "or-code-secret",
            &state,
            "code_verifier",
        ],
        "openrouter success page",
    );
    assert!(store.is_empty());

    let requests = server.requests();
    let token_request = requests
        .iter()
        .find(|request| request.path == "/api/v1/auth/keys")
        .expect("token exchange");
    assert_eq!(token_request.method, "POST");
    assert_eq!(
        token_request.header("content-type"),
        Some("application/json")
    );
    let token_body: Value = serde_json::from_str(&token_request.body).expect("token JSON body");
    assert_eq!(token_body["code"], "or-code-secret");
    assert_eq!(token_body["code_challenge_method"], "S256");
    let verifier = token_body["code_verifier"]
        .as_str()
        .expect("code_verifier in exchange body");
    assert_eq!(pkce_challenge(verifier), challenge);

    let models_request = requests
        .iter()
        .find(|request| request.path == "/api/v1/models")
        .expect("models request");
    assert_eq!(models_request.method, "GET");
    assert_eq!(
        models_request.header("authorization"),
        Some("Bearer or-key-secret-1234")
    );

    let raw = fs::read_to_string(&config_path).expect("read config");
    assert_no_secret_material(&raw, &["or-code-secret", &state], "openrouter config");
    let config: toml::Value = toml::from_str(&raw).expect("config TOML");
    assert_eq!(config["provider"].as_str(), Some("openrouter"));
    assert_eq!(
        config["base_url"].as_str(),
        Some("https://openrouter.ai/api/v1")
    );
    assert_eq!(config["model"].as_str(), Some("openrouter/auto"));
    assert_eq!(config["api_key"].as_str(), Some("or-key-secret-1234"));
    assert_eq!(config["timeout_seconds"].as_integer(), Some(180));
    assert_eq!(config["context_budget_tokens"].as_integer(), Some(200_000));
    assert_eq!(config["section_concurrency"].as_integer(), Some(4));
    assert!(
        !oauth_credentials_path_for(&config_path).exists(),
        "OpenRouter stores its key in the config, not the ChatGPT auth file"
    );
}

#[tokio::test]
async fn openrouter_model_choice_prefers_auto_then_first_listed_then_default() {
    let auto_body = json!({
        "data": [
            { "id": "vendor/other" },
            { "id": "openrouter/auto" }
        ]
    })
    .to_string();
    let server = MockServer::start(move |_| (200, auto_body.clone()));
    let endpoints = mock_endpoints(&server.url());
    assert_eq!(
        choose_openrouter_model_async(&endpoints, "or-key").await,
        "openrouter/auto"
    );
    assert_eq!(
        server.requests()[0].header("authorization"),
        Some("Bearer or-key")
    );

    let first_body = json!({
        "data": [
            { "id": "vendor/model-a" },
            { "id": "vendor/model-b" }
        ]
    })
    .to_string();
    let server = MockServer::start(move |_| (200, first_body.clone()));
    let endpoints = mock_endpoints(&server.url());
    assert_eq!(
        choose_openrouter_model_async(&endpoints, "or-key").await,
        "vendor/model-a"
    );

    let server = MockServer::start(|_| (500, "models unavailable".to_owned()));
    let endpoints = mock_endpoints(&server.url());
    assert_eq!(
        choose_openrouter_model_async(&endpoints, "or-key").await,
        "openrouter/auto"
    );
}

#[tokio::test]
async fn openrouter_callback_rejects_bad_state_denial_and_exchange_errors_safely() {
    let server = MockServer::start(|_| (500, "must not be called".to_owned()));
    let endpoints = mock_endpoints(&server.url());
    let temp = TempDir::new("openrouter-bad-state");
    let config_path = temp.path().join("readyourvid.toml");
    let store = OAuthStateStore::new();

    for query in [
        "",
        "state=unknown&code=secret-code-1234",
        "state=%ZZ&code=secret-code-1234",
    ] {
        let result = callback_openrouter_async(&store, query, &endpoints).await;
        assert_eq!(result.status.as_u16(), 400);
        let html = result.html.expect("error page");
        assert!(!html.contains("secret-code-1234"), "{html}");
    }

    let start = start_openrouter_async(&store, Some(&config_path), 4567, &endpoints).await;
    let location = start.location.expect("authorize URL");
    let state = query_param(&location, "state").expect("state");
    let denied = encode_query(&[
        ("state", &state),
        ("error", "access_denied"),
        ("code", "denied-secret-code"),
    ]);
    let result = callback_openrouter_async(&store, &denied, &endpoints).await;
    assert_eq!(result.status.as_u16(), 400);
    let html = result.html.expect("denial page");
    assert!(html.contains("cancelled (access denied)"), "{html}");
    assert_no_secret_material(
        &html,
        &["denied-secret-code", &state],
        "openrouter denial page",
    );
    assert!(store.is_empty());
    let repeat = callback_openrouter_async(&store, &denied, &endpoints).await;
    assert_eq!(repeat.status.as_u16(), 400);
    assert!(
        repeat
            .html
            .expect("repeat page")
            .contains("missing or expired")
    );
    assert!(server.requests().is_empty());
    assert!(!config_path.exists());

    // Exchange failure only exposes the sanitized provider error code.
    let exchange_fail = MockServer::start(|_| {
        (
            400,
            json!({
                "error": "invalid_code",
                "message": "provider-body-secret-marker or-code-secret"
            })
            .to_string(),
        )
    });
    let fail_endpoints = mock_endpoints(&exchange_fail.url());
    let temp = TempDir::new("openrouter-exchange-fail");
    let config_path = temp.path().join("readyourvid.toml");
    let store = OAuthStateStore::new();
    let start = start_openrouter_async(&store, Some(&config_path), 4567, &fail_endpoints).await;
    let state = query_param(&start.location.expect("authorize"), "state").expect("state");
    let query = encode_query(&[("state", &state), ("code", "or-code-secret")]);
    let result = callback_openrouter_async(&store, &query, &fail_endpoints).await;
    assert_eq!(result.status.as_u16(), 502);
    let html = result.html.expect("exchange failure page");
    assert!(html.contains("OpenRouter sign-in failed"), "{html}");
    assert!(html.contains("invalid_code"), "{html}");
    assert!(
        html.contains("Connect OpenRouter in Settings on Android"),
        "exchange failure must carry durable reconnect guidance: {html}"
    );
    assert!(html.contains("`readyourvid serve`"), "{html}");
    assert!(html.contains("/oauth/openrouter/start"), "{html}");
    assert_no_secret_material(
        &html,
        &["provider-body-secret-marker", "or-code-secret", &state],
        "openrouter exchange failure page",
    );
    assert!(!config_path.exists());

    // A 200 response missing the API key fails safely without writing the config.
    let missing_key = MockServer::start(|_| (200, json!({ "no_key": true }).to_string()));
    let missing_endpoints = mock_endpoints(&missing_key.url());
    let temp = TempDir::new("openrouter-missing-key");
    let config_path = temp.path().join("readyourvid.toml");
    let store = OAuthStateStore::new();
    let start = start_openrouter_async(&store, Some(&config_path), 4567, &missing_endpoints).await;
    let state = query_param(&start.location.expect("authorize"), "state").expect("state");
    let query = encode_query(&[("state", &state), ("code", "or-code-secret")]);
    let result = callback_openrouter_async(&store, &query, &missing_endpoints).await;
    assert_eq!(result.status.as_u16(), 502);
    let html = result.html.expect("missing key page");
    assert!(html.contains("did not include an API key"), "{html}");
    assert!(!html.contains("or-code-secret"), "{html}");
    assert!(!config_path.exists());
}

#[tokio::test]
async fn openrouter_callback_escapes_a_provider_supplied_model_id() {
    let server = MockServer::start(|request| match request.path.as_str() {
        "/api/v1/auth/keys" => (200, json!({ "key": "or-key-secret" }).to_string()),
        "/api/v1/models" => (
            200,
            json!({
                "data": [
                    { "id": "<script>alert(1)</script>" }
                ]
            })
            .to_string(),
        ),
        _ => (404, "unexpected".to_owned()),
    });
    let endpoints = mock_endpoints(&server.url());
    let temp = TempDir::new("openrouter-escape");
    let config_path = temp.path().join("readyourvid.toml");
    let store = OAuthStateStore::new();
    let start = start_openrouter_async(&store, Some(&config_path), 4567, &endpoints).await;
    let state = query_param(&start.location.expect("authorize"), "state").expect("state");
    let query = encode_query(&[("state", &state), ("code", "or-code-secret")]);

    let result = callback_openrouter_async(&store, &query, &endpoints).await;

    assert_eq!(result.status.as_u16(), 200);
    let html = result.html.expect("success page");
    assert!(
        html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"),
        "{html}"
    );
    assert!(!html.contains("<script>alert"), "raw HTML leaked: {html}");
    assert!(!html.contains("or-key-secret"), "{html}");
    assert!(!html.contains("or-code-secret"), "{html}");
}

// ---- HTTP routes ----

#[tokio::test]
async fn oauth_start_routes_redirect_to_vendor_with_loopback_callback() {
    let temp = TempDir::new("oauth-route-start");
    let config_path = temp.path().join("readyourvid.toml");
    let handle = start_server_async(Ipv4Addr::LOCALHOST.into(), 0, Some(config_path), None)
        .await
        .expect("start test server");
    let port = handle.port;
    let client = client_without_redirects();

    let chatgpt_url = format!("http://127.0.0.1:{port}/oauth/chatgpt/start");
    let response = send_with_retry(|| client.get(&chatgpt_url).send())
        .await
        .expect("GET chatgpt start");
    assert_eq!(response.status(), reqwest::StatusCode::FOUND);
    assert_eq!(
        response
            .headers()
            .get("cache-control")
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    assert_eq!(
        response
            .headers()
            .get("referrer-policy")
            .and_then(|v| v.to_str().ok()),
        Some("no-referrer")
    );
    let location = response
        .headers()
        .get("location")
        .and_then(|value| value.to_str().ok())
        .expect("location header")
        .to_owned();
    assert!(
        location.starts_with("https://auth.openai.com/api/accounts/authorize?"),
        "{location}"
    );
    assert_eq!(
        query_param(&location, "redirect_uri").as_deref(),
        Some(format!("http://127.0.0.1:{port}/auth/callback").as_str())
    );
    assert_eq!(
        query_param(&location, "client_id").as_deref(),
        Some("dynamic_agent_client")
    );
    assert_eq!(
        query_param(&location, "scope").as_deref(),
        Some("openid profile email offline_access resource.invoke chatgpt.tokens.use.direct")
    );
    assert_eq!(
        query_param(&location, "resource").as_deref(),
        Some("https://api.openai.com/v1")
    );
    assert_eq!(
        query_param(&location, "code_challenge_method").as_deref(),
        Some("S256")
    );
    assert_eq!(
        query_param(&location, "agent_name_hint").as_deref(),
        Some("readyourvid")
    );
    assert!(
        query_param(&location, "ext_agent_host_id")
            .is_some_and(|value| value.starts_with("urn:uuid:"))
    );
    assert!(query_param(&location, "state").is_some());
    assert!(query_param(&location, "nonce").is_some());

    let openrouter_url = format!("http://127.0.0.1:{port}/oauth/openrouter/start");
    let response = send_with_retry(|| client.get(&openrouter_url).send())
        .await
        .expect("GET openrouter start");
    assert_eq!(response.status(), reqwest::StatusCode::FOUND);
    assert_eq!(
        response
            .headers()
            .get("cache-control")
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    let location = response
        .headers()
        .get("location")
        .and_then(|value| value.to_str().ok())
        .expect("location header")
        .to_owned();
    assert!(
        location.starts_with("https://openrouter.ai/auth?"),
        "{location}"
    );
    assert_eq!(
        query_param(&location, "callback_url").as_deref(),
        Some(format!("http://127.0.0.1:{port}/oauth/openrouter/callback").as_str())
    );
    assert_eq!(
        query_param(&location, "code_challenge_method").as_deref(),
        Some("S256")
    );
    assert_eq!(
        query_param(&location, "key_label").as_deref(),
        Some("readyourvid")
    );
    assert!(query_param(&location, "state").is_some());

    stop_server(handle).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn oauth_callback_routes_validate_state_and_return_safe_pages() {
    let temp = TempDir::new("oauth-route-callback");
    let config_path = temp.path().join("readyourvid.toml");
    let handle = start_server_async(Ipv4Addr::LOCALHOST.into(), 0, Some(config_path), None)
        .await
        .expect("start test server");
    let port = handle.port;
    let client = client_without_redirects();

    let invalid_paths = [
        "/auth/callback",
        "/auth/callback?state=unknown&code=route-secret-code",
        "/oauth/openrouter/callback",
        "/oauth/openrouter/callback?state=unknown&code=route-secret-code",
    ];
    for path in invalid_paths {
        let url = format!("http://127.0.0.1:{port}{path}");
        let response = send_with_retry(|| client.get(&url).send())
            .await
            .unwrap_or_else(|error| panic!("GET {path}: {error}"));
        assert_eq!(
            response.status(),
            reqwest::StatusCode::BAD_REQUEST,
            "path {path}"
        );
        assert_eq!(
            response
                .headers()
                .get("cache-control")
                .and_then(|v| v.to_str().ok()),
            Some("no-store"),
            "path {path}"
        );
        assert_eq!(
            response
                .headers()
                .get("referrer-policy")
                .and_then(|v| v.to_str().ok()),
            Some("no-referrer"),
            "path {path}"
        );
        let body = response.text().await.expect("body");
        assert!(!body.contains("route-secret-code"), "path {path}: {body}");
        assert!(!body.contains("eyJ"), "path {path}: {body}");
    }

    for path in [
        "/auth/callback?state=%ZZ&code=route-secret-code",
        "/oauth/openrouter/callback?state=%ZZ&code=route-secret-code",
    ] {
        let response = raw_request(
            port,
            &format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"),
        );
        assert_eq!(response.status, 400, "path {path}");
        assert!(
            !response.body.contains("route-secret-code"),
            "path {path}: {}",
            response.body
        );
    }

    // Start ChatGPT through the route, then use a valid state on an access_denied callback.
    let chatgpt_start = format!("http://127.0.0.1:{port}/oauth/chatgpt/start");
    let response = send_with_retry(|| client.get(&chatgpt_start).send())
        .await
        .expect("GET chatgpt start");
    let location = response
        .headers()
        .get("location")
        .and_then(|value| value.to_str().ok())
        .expect("location")
        .to_owned();
    let state = query_param(&location, "state").expect("state");
    let denied_url = format!(
        "http://127.0.0.1:{port}/auth/callback?state={}&error=access_denied&code=route-denied-code",
        url_encode(&state)
    );
    let response = send_with_retry(|| client.get(&denied_url).send())
        .await
        .expect("GET denied chatgpt callback");
    assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);
    let body = response.text().await.expect("body");
    assert!(body.contains("cancelled (access denied)"), "{body}");
    assert_no_secret_material(
        &body,
        &["route-denied-code", &state],
        "route chatgpt denial",
    );
    let repeat = send_with_retry(|| client.get(&denied_url).send())
        .await
        .expect("GET repeat chatgpt callback");
    assert_eq!(repeat.status(), reqwest::StatusCode::BAD_REQUEST);
    let repeat_body = repeat.text().await.expect("body");
    assert!(repeat_body.contains("missing or expired"), "{repeat_body}");
    assert_no_secret_material(
        &repeat_body,
        &["route-denied-code", &state],
        "route chatgpt repeat",
    );

    let openrouter_start = format!("http://127.0.0.1:{port}/oauth/openrouter/start");
    let response = send_with_retry(|| client.get(&openrouter_start).send())
        .await
        .expect("GET openrouter start");
    let location = response
        .headers()
        .get("location")
        .and_then(|value| value.to_str().ok())
        .expect("location")
        .to_owned();
    let state = query_param(&location, "state").expect("state");
    let denied_url = format!(
        "http://127.0.0.1:{port}/oauth/openrouter/callback?state={}&error=access_denied&code=route-denied-code",
        url_encode(&state)
    );
    let response = send_with_retry(|| client.get(&denied_url).send())
        .await
        .expect("GET denied openrouter callback");
    assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);
    let body = response.text().await.expect("body");
    assert!(body.contains("cancelled (access denied)"), "{body}");
    assert_no_secret_material(
        &body,
        &["route-denied-code", &state],
        "route openrouter denial",
    );

    stop_server(handle).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn oauth_routes_require_loopback_host_authority() {
    let temp = TempDir::new("oauth-route-loopback");
    let config_path = temp.path().join("readyourvid.toml");
    let handle = start_server_async(Ipv4Addr::UNSPECIFIED.into(), 0, Some(config_path), None)
        .await
        .expect("start wildcard test server");
    let port = handle.port;

    for path in [
        "/oauth/chatgpt/start",
        "/auth/callback",
        "/oauth/openrouter/start",
        "/oauth/openrouter/callback",
    ] {
        let non_loopback = raw_request(
            port,
            &format!("GET {path} HTTP/1.1\r\nHost: 192.0.2.7:{port}\r\nConnection: close\r\n\r\n"),
        );
        assert_eq!(
            non_loopback.status, 400,
            "non-loopback Host on {path} must be refused"
        );
        assert!(
            non_loopback
                .body
                .contains("OAuth routes are only available from loopback"),
            "{path}: {}",
            non_loopback.body
        );

        let domain = raw_request(
            port,
            &format!(
                "GET {path} HTTP/1.1\r\nHost: evil.example:{port}\r\nConnection: close\r\n\r\n"
            ),
        );
        assert_eq!(domain.status, 400, "domain Host on {path}");
        assert!(
            domain
                .body
                .contains("Requests must use this server's host and port."),
            "{path}: {}",
            domain.body
        );

        let wrong_port = raw_request(
            port,
            &format!(
                "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
                port.wrapping_add(1)
            ),
        );
        assert_eq!(wrong_port.status, 400, "wrong port Host on {path}");

        let loopback_name = raw_request(
            port,
            &format!("GET {path} HTTP/1.1\r\nHost: localhost:{port}\r\nConnection: close\r\n\r\n"),
        );
        assert_eq!(
            loopback_name.status, 400,
            "wildcard bind must refuse OAuth even with localhost Host on {path}: {}",
            loopback_name.body
        );
        assert!(
            loopback_name
                .body
                .contains("OAuth routes are only available from loopback"),
            "{path}: {}",
            loopback_name.body
        );

        let loopback_ip = raw_request(
            port,
            &format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"),
        );
        assert_eq!(
            loopback_ip.status, 400,
            "wildcard bind must refuse OAuth even with loopback IP Host on {path}"
        );
        assert!(
            loopback_ip
                .body
                .contains("OAuth routes are only available from loopback"),
            "{path}: {}",
            loopback_ip.body
        );
    }

    stop_server(handle).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn oauth_routes_require_a_127_0_0_1_bind_not_just_any_loopback() {
    let temp = TempDir::new("oauth-route-other-loopback");
    let config_path = temp.path().join("readyourvid.toml");
    let other_loopback = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2));
    let handle = start_server_async(other_loopback, 0, Some(config_path), None)
        .await
        .expect("start server on 127.0.0.2");
    let port = handle.port;

    for path in [
        "/oauth/chatgpt/start",
        "/auth/callback",
        "/oauth/openrouter/start",
        "/oauth/openrouter/callback",
    ] {
        for host in [
            format!("127.0.0.1:{port}"),
            format!("127.0.0.2:{port}"),
            format!("localhost:{port}"),
        ] {
            let request =
                format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
            let (status, body) = raw_request_to(other_loopback, port, &request);
            assert_eq!(
                status, 400,
                "a 127.0.0.2 bind must refuse {path} even with loopback Host {host}: {body}"
            );
            assert!(
                body.contains("OAuth routes are only available from loopback on 127.0.0.1"),
                "{path} with Host {host}: {body}"
            );
            assert!(
                body.contains("Bind the server to 127.0.0.1"),
                "{path} with Host {host}: {body}"
            );
        }
    }
    stop_server(handle).await;

    // Binding exactly to 127.0.0.1 keeps the start routes redirecting.
    let temp = TempDir::new("oauth-route-exact-loopback");
    let config_path = temp.path().join("readyourvid.toml");
    let loopback = IpAddr::V4(Ipv4Addr::LOCALHOST);
    let handle = start_server_async(loopback, 0, Some(config_path), None)
        .await
        .expect("start server on 127.0.0.1");
    let port = handle.port;
    for path in ["/oauth/chatgpt/start", "/oauth/openrouter/start"] {
        let request =
            format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
        let (status, _) = raw_request_to(loopback, port, &request);
        assert_eq!(status, 302, "a 127.0.0.1 bind must keep {path} redirecting");
    }
    stop_server(handle).await;
}

#[tokio::test]
async fn oauth_start_routes_resolve_the_default_config_path_when_serve_omits_config() {
    let mut server = common::WebServer::start_without_llm_config(&FakeYtDlp::new("testvideo03"));
    let client = client_without_redirects();

    let chatgpt = send_with_retry(|| client.get(server.url("/oauth/chatgpt/start")).send())
        .await
        .expect("GET chatgpt start");
    assert_eq!(chatgpt.status(), reqwest::StatusCode::FOUND);
    assert_eq!(
        chatgpt
            .headers()
            .get("cache-control")
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    assert_eq!(
        chatgpt
            .headers()
            .get("referrer-policy")
            .and_then(|v| v.to_str().ok()),
        Some("no-referrer")
    );
    let location = chatgpt
        .headers()
        .get("location")
        .and_then(|value| value.to_str().ok())
        .expect("authorize redirect location")
        .to_owned();
    assert!(
        location.starts_with("https://auth.openai.com/api/accounts/authorize?"),
        "{location}"
    );
    assert_eq!(
        query_param(&location, "client_id").as_deref(),
        Some("dynamic_agent_client")
    );

    let default_config = server.home().join(".readyourvid").join("config.toml");
    let partial = ChatGptCredentials::load(&oauth_credentials_path_for(&default_config))
        .expect("default config path receives a partial credentials record");
    assert!(partial.ext_agent_host_id.starts_with("urn:uuid:"));
    assert_eq!(
        query_param(&location, "ext_agent_host_id").as_deref(),
        Some(partial.ext_agent_host_id.as_str())
    );
    assert!(!partial.has_usable_tokens());
    assert!(
        !default_config.exists(),
        "start must not create readyourvid.toml"
    );

    let openrouter = send_with_retry(|| client.get(server.url("/oauth/openrouter/start")).send())
        .await
        .expect("GET openrouter start");
    assert_eq!(openrouter.status(), reqwest::StatusCode::FOUND);
    assert_eq!(
        openrouter
            .headers()
            .get("cache-control")
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    let location = openrouter
        .headers()
        .get("location")
        .and_then(|value| value.to_str().ok())
        .expect("authorize redirect location")
        .to_owned();
    assert!(
        location.starts_with("https://openrouter.ai/auth?"),
        "{location}"
    );
    assert_eq!(
        query_param(&location, "callback_url").as_deref(),
        Some(format!("http://127.0.0.1:{}/oauth/openrouter/callback", server.port).as_str())
    );
    assert!(
        !default_config.exists(),
        "openrouter start must not create readyourvid.toml"
    );

    server.stop_and_assert_free();
}

#[tokio::test]
async fn exchange_chatgpt_code_sends_expected_form_and_rejects_missing_token() {
    let server = MockServer::start(|request| {
        assert_eq!(request.method, "POST");
        assert_eq!(request.path, "/api/accounts/oauth/token");
        (200, json!({ "token_type": "Bearer" }).to_string())
    });
    let endpoints = mock_endpoints(&server.url());
    let error = exchange_chatgpt_code_async(
        &endpoints,
        "http://127.0.0.1:4321/auth/callback",
        "code-secret",
        "verifier-secret",
        "oaiapp_issued",
    )
    .await
    .expect_err("missing access token fails");
    assert_eq!(error.kind, OAuthErrorKind::ExchangeFailed);
    assert!(
        error.detail.contains("did not include an access token"),
        "{}",
        error.detail
    );
    assert!(!error.detail.contains("code-secret"));
    assert!(!error.detail.contains("verifier-secret"));
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].header("content-type"),
        Some("application/x-www-form-urlencoded")
    );
    let form = query_map(&requests[0].body);
    let value = |name: &str| {
        form.iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    };
    assert_eq!(value("grant_type"), Some("authorization_code"));
    assert_eq!(value("code"), Some("code-secret"));
    assert_eq!(value("code_verifier"), Some("verifier-secret"));
    assert_eq!(
        value("redirect_uri"),
        Some("http://127.0.0.1:4321/auth/callback")
    );
    assert_eq!(value("client_id"), Some("oaiapp_issued"));
    assert_eq!(value("resource"), Some("https://api.openai.com/v1"));
}
