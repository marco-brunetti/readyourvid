//! Protected local credential record for Sign in with ChatGPT.

use std::fmt;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::config::write_private_atomic;

use super::{OAuthError, OAuthErrorKind};

fn default_token_type() -> String {
    "Bearer".to_owned()
}

/// The credential record stored beside `readyourvid.toml` as `<config>.auth.json`.
///
/// Tokens and personal identity fields stay out of `Debug` output and errors.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatGptCredentials {
    #[serde(default)]
    pub client_id: String,
    #[serde(default)]
    pub ext_agent_host_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default)]
    pub id_token: String,
    #[serde(default)]
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: String,
    #[serde(default = "default_token_type")]
    pub token_type: String,
    #[serde(default)]
    pub expires_at: u64,
    #[serde(default)]
    pub scopes: Vec<String>,
    #[serde(default)]
    pub saved_at: u64,
}

impl fmt::Debug for ChatGptCredentials {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("ChatGptCredentials(<redacted>)")
    }
}

impl Default for ChatGptCredentials {
    fn default() -> Self {
        Self {
            client_id: String::new(),
            ext_agent_host_id: String::new(),
            subject: None,
            email: None,
            id_token: String::new(),
            access_token: String::new(),
            refresh_token: String::new(),
            token_type: default_token_type(),
            expires_at: 0,
            scopes: Vec::new(),
            saved_at: 0,
        }
    }
}

impl ChatGptCredentials {
    /// Read and validate a saved credential record.
    pub fn load(path: &Path) -> Result<Self, OAuthError> {
        let raw = match std::fs::read_to_string(path) {
            Ok(raw) => raw,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(OAuthError::new(
                    OAuthErrorKind::NotConnected,
                    format!("ChatGPT is not connected. {}", super::CHATGPT_CONNECT_HINT),
                ));
            }
            Err(_) => {
                return Err(OAuthError::new(
                    OAuthErrorKind::InvalidCredentials,
                    format!(
                        "saved ChatGPT credentials could not be read. {}",
                        super::CHATGPT_CONNECT_HINT
                    ),
                ));
            }
        };
        serde_json::from_str(&raw).map_err(|_| {
            OAuthError::new(
                OAuthErrorKind::InvalidCredentials,
                format!(
                    "saved ChatGPT credentials are not valid. {}",
                    super::CHATGPT_CONNECT_HINT
                ),
            )
        })
    }

    /// Atomically write the record with owner-only permissions on Unix.
    pub fn save(&self, path: &Path) -> Result<(), OAuthError> {
        let rendered = serde_json::to_string_pretty(self).map_err(|_| {
            OAuthError::new(
                OAuthErrorKind::Internal,
                "could not encode the ChatGPT credentials",
            )
        })?;
        write_private_atomic(path, &rendered).map_err(|_| {
            OAuthError::new(
                OAuthErrorKind::ConfigWrite,
                "could not save the ChatGPT credentials. Check storage permissions and free \
                 space, then try again.",
            )
        })
    }

    /// Whether the access token expires within the refresh window.
    pub fn needs_refresh(&self, now_unix: u64) -> bool {
        self.expires_at <= now_unix.saturating_add(60)
    }

    /// Whether the account granted the scope required for ChatGPT plan usage.
    pub fn has_plan_scope(&self) -> bool {
        self.scopes
            .iter()
            .any(|scope| scope == "chatgpt.tokens.use.direct")
    }

    /// Whether the record carries enough state to be treated as a connected account.
    ///
    /// A partial record persisted during an abandoned registration has a host id but no client id
    /// or tokens, so inference and catalogue calls must reject it before making any request.
    pub fn has_usable_tokens(&self) -> bool {
        !self.client_id.trim().is_empty()
            && !self.ext_agent_host_id.trim().is_empty()
            && !self.access_token.trim().is_empty()
    }
}
