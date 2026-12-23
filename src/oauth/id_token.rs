//! RS256 ID token validation against OpenAI's published JWKS.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::signature::{RSA_PKCS1_2048_8192_SHA256, RsaPublicKeyComponents};
use serde_json::Value;

use super::{
    MAX_OAUTH_RESPONSE_BYTES, OAuthEndpoints, OAuthError, OAuthErrorKind, now_unix_seconds,
    read_text_bounded,
};

/// The only issuer accepted for Sign in with ChatGPT ID tokens.
pub const CHATGPT_ID_TOKEN_ISSUER: &str = "https://auth.openai.com";

/// Identity claims taken from a validated ID token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdTokenClaims {
    pub subject: Option<String>,
    pub email: Option<String>,
}

fn validation_error(detail: impl Into<String>) -> OAuthError {
    OAuthError::new(OAuthErrorKind::ValidationFailed, detail)
}

fn decode_base64url(segment: &str) -> Result<Vec<u8>, OAuthError> {
    URL_SAFE_NO_PAD
        .decode(segment.trim_end_matches('='))
        .map_err(|_| validation_error("ID token encoding is invalid"))
}

fn find_jwk<'a>(header: &Value, jwks: &'a Value) -> Option<&'a Value> {
    let keys = jwks.get("keys")?.as_array()?;
    let candidates: Vec<&Value> = keys
        .iter()
        .filter(|key| {
            key.get("kty")
                .and_then(Value::as_str)
                .is_none_or(|kty| kty == "RSA")
                && key
                    .get("alg")
                    .and_then(Value::as_str)
                    .is_none_or(|alg| alg == "RS256")
        })
        .collect();
    if let Some(kid) = header.get("kid").and_then(Value::as_str) {
        return candidates
            .into_iter()
            .find(|key| key.get("kid").and_then(Value::as_str) == Some(kid));
    }
    if candidates.len() == 1 {
        return candidates.into_iter().next();
    }
    None
}

fn audience_matches(payload: &Value, expected_audience: &str) -> bool {
    match payload.get("aud") {
        Some(Value::String(audience)) => audience == expected_audience,
        Some(Value::Array(audiences)) => audiences
            .iter()
            .filter_map(Value::as_str)
            .any(|audience| audience == expected_audience),
        _ => false,
    }
}

/// Validate an ID token's RS256 signature and required claims.
///
/// `now_unix` is injectable so tests can prove expiration without waiting on the clock.
pub fn validate_id_token(
    id_token: &str,
    jwks: &Value,
    expected_audience: &str,
    expected_nonce: &str,
    now_unix: u64,
) -> Result<IdTokenClaims, OAuthError> {
    validate_id_token_inner(
        id_token,
        jwks,
        expected_audience,
        Some(expected_nonce),
        now_unix,
    )
}

fn validate_id_token_inner(
    id_token: &str,
    jwks: &Value,
    expected_audience: &str,
    expected_nonce: Option<&str>,
    now_unix: u64,
) -> Result<IdTokenClaims, OAuthError> {
    let mut parts = id_token.split('.');
    let (Some(header_segment), Some(payload_segment), Some(signature_segment)) =
        (parts.next(), parts.next(), parts.next())
    else {
        return Err(validation_error("ID token is malformed"));
    };
    if parts.next().is_some()
        || header_segment.is_empty()
        || payload_segment.is_empty()
        || signature_segment.is_empty()
    {
        return Err(validation_error("ID token is malformed"));
    }

    let header_bytes = decode_base64url(header_segment)?;
    let payload_bytes = decode_base64url(payload_segment)?;
    let signature = decode_base64url(signature_segment)?;
    let header: Value = serde_json::from_slice(&header_bytes)
        .map_err(|_| validation_error("ID token header is invalid"))?;
    let payload: Value = serde_json::from_slice(&payload_bytes)
        .map_err(|_| validation_error("ID token payload is invalid"))?;

    if header.get("alg").and_then(Value::as_str) != Some("RS256") {
        return Err(validation_error("ID token uses an unsupported algorithm"));
    }
    let Some(key) = find_jwk(&header, jwks) else {
        return Err(validation_error("ID token signing key was not found"));
    };
    let modulus = key
        .get("n")
        .and_then(Value::as_str)
        .ok_or_else(|| validation_error("ID token signing key is invalid"))?;
    let exponent = key
        .get("e")
        .and_then(Value::as_str)
        .ok_or_else(|| validation_error("ID token signing key is invalid"))?;
    let modulus = decode_base64url(modulus)?;
    let exponent = decode_base64url(exponent)?;
    let signing_input = format!("{header_segment}.{payload_segment}");
    RsaPublicKeyComponents {
        n: modulus.as_slice(),
        e: exponent.as_slice(),
    }
    .verify(
        &RSA_PKCS1_2048_8192_SHA256,
        signing_input.as_bytes(),
        &signature,
    )
    .map_err(|_| validation_error("ID token signature could not be verified"))?;

    if payload.get("iss").and_then(Value::as_str) != Some(CHATGPT_ID_TOKEN_ISSUER) {
        return Err(validation_error("ID token issuer is invalid"));
    }
    if expected_audience.trim().is_empty() || !audience_matches(&payload, expected_audience) {
        return Err(validation_error("ID token audience is invalid"));
    }
    if let Some(expected_nonce) = expected_nonce
        && payload.get("nonce").and_then(Value::as_str) != Some(expected_nonce)
    {
        return Err(validation_error("ID token nonce is invalid"));
    }
    let Some(expires_at) = payload.get("exp").and_then(Value::as_u64) else {
        return Err(validation_error("ID token expiry is missing"));
    };
    if expires_at <= now_unix {
        return Err(validation_error("ID token is expired"));
    }

    Ok(IdTokenClaims {
        subject: payload
            .get("sub")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|subject| !subject.is_empty())
            .map(str::to_owned),
        email: payload
            .get("email")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|email| !email.is_empty())
            .map(str::to_owned),
    })
}

/// Fetch the JWKS document from the configured auth endpoint.
pub async fn fetch_jwks_async(
    client: &reqwest::Client,
    endpoints: &OAuthEndpoints,
) -> Result<Value, OAuthError> {
    let response = client
        .get(endpoints.chatgpt_jwks_url())
        .send()
        .await
        .map_err(|_| {
            OAuthError::new(
                OAuthErrorKind::Http,
                "could not reach the ChatGPT signing-key endpoint",
            )
        })?;
    if !response.status().is_success() {
        return Err(OAuthError::new(
            OAuthErrorKind::Http,
            format!(
                "ChatGPT signing keys could not be fetched (HTTP {})",
                response.status().as_u16()
            ),
        ));
    }
    let body = read_text_bounded(response, MAX_OAUTH_RESPONSE_BYTES).await?;
    serde_json::from_str(&body).map_err(|_| {
        OAuthError::new(
            OAuthErrorKind::Http,
            "ChatGPT signing keys were not valid JSON",
        )
    })
}

/// Fetch JWKS and validate an ID token with the current clock.
pub async fn validate_id_token_with_jwks_async(
    client: &reqwest::Client,
    endpoints: &OAuthEndpoints,
    id_token: &str,
    expected_audience: &str,
    expected_nonce: &str,
) -> Result<IdTokenClaims, OAuthError> {
    let jwks = fetch_jwks_async(client, endpoints).await?;
    validate_id_token(
        id_token,
        &jwks,
        expected_audience,
        expected_nonce,
        now_unix_seconds(),
    )
}

/// Validate a refreshed ID token against JWKS; refresh tokens carry no nonce claim.
pub(crate) async fn validate_refreshed_id_token_with_jwks_async(
    client: &reqwest::Client,
    endpoints: &OAuthEndpoints,
    id_token: &str,
    expected_audience: &str,
) -> Result<IdTokenClaims, OAuthError> {
    let jwks = fetch_jwks_async(client, endpoints).await?;
    validate_id_token_inner(id_token, &jwks, expected_audience, None, now_unix_seconds())
}
