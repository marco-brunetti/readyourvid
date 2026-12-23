//! PKCE, random OAuth parameters, and UUIDv4-style host identifiers using ring.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::digest::{SHA256, digest};
use ring::rand::{SecureRandom, SystemRandom};

use super::{OAuthError, OAuthErrorKind};

/// PKCE verifier and its derived S256 challenge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PkcePair {
    pub verifier: String,
    pub challenge: String,
}

fn random_bytes(len: usize) -> Result<Vec<u8>, OAuthError> {
    let mut bytes = vec![0_u8; len];
    SystemRandom::new().fill(&mut bytes).map_err(|_| {
        OAuthError::new(
            OAuthErrorKind::Random,
            "could not generate secure sign-in parameters",
        )
    })?;
    Ok(bytes)
}

pub fn generate_random_token(byte_count: usize) -> Result<String, OAuthError> {
    let bytes = random_bytes(byte_count)?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

pub fn pkce_challenge(verifier: &str) -> String {
    let digest = digest(&SHA256, verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(digest.as_ref())
}

/// Generate a fresh 64-character PKCE verifier and its S256 challenge.
pub fn generate_pkce() -> Result<PkcePair, OAuthError> {
    let verifier = generate_random_token(48)?;
    let challenge = pkce_challenge(&verifier);
    Ok(PkcePair {
        verifier,
        challenge,
    })
}

/// Generate a random RFC 4122 version-4 UUID string.
pub fn generate_uuid_v4() -> Result<String, OAuthError> {
    let mut bytes = random_bytes(16)?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let mut hex = String::with_capacity(36);
    for (index, byte) in bytes.iter().enumerate() {
        if matches!(index, 4 | 6 | 8 | 10) {
            hex.push('-');
        }
        hex.push_str(&format!("{byte:02x}"));
    }
    Ok(hex)
}

/// Generate a stable-format OpenAI host identifier: `urn:uuid:<uuidv4>`.
pub fn generate_agent_host_id() -> Result<String, OAuthError> {
    Ok(format!("urn:uuid:{}", generate_uuid_v4()?))
}
