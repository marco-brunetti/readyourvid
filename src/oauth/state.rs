//! In-memory single-use pending OAuth flows with expiration.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

const PENDING_FLOW_TTL: Duration = Duration::from_secs(10 * 60);
const MAX_PENDING_FLOWS: usize = 32;

/// A pending ChatGPT sign-in attempt.
#[derive(Clone)]
pub struct PendingChatGpt {
    pub(crate) code_verifier: String,
    pub(crate) nonce: String,
    pub(crate) redirect_uri: String,
    pub(crate) requested_client_id: String,
    pub(crate) ext_agent_host_id: String,
    pub(crate) is_new_registration: bool,
    pub(crate) config_path: PathBuf,
}

/// A pending OpenRouter sign-in attempt.
#[derive(Clone)]
pub struct PendingOpenRouter {
    pub(crate) code_verifier: String,
    pub(crate) config_path: PathBuf,
}

/// The kind of pending flow stored under one state value.
#[derive(Clone)]
pub enum PendingFlow {
    ChatGpt(PendingChatGpt),
    OpenRouter(PendingOpenRouter),
}

struct StoredFlow {
    expires_at: Instant,
    flow: PendingFlow,
}

/// Process-local pending flow map. `state` values are single-use.
#[derive(Clone, Default)]
pub struct OAuthStateStore {
    inner: Arc<Mutex<HashMap<String, StoredFlow>>>,
}

impl OAuthStateStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Store a pending flow; returns `false` if the generated state collided with a live one.
    pub fn insert(&self, state: String, flow: PendingFlow) -> bool {
        let now = Instant::now();
        let mut inner = lock(&self.inner);
        prune_expired(&mut inner, now);
        if inner.contains_key(&state) {
            return false;
        }
        if inner.len() >= MAX_PENDING_FLOWS
            && let Some(oldest) = inner
                .iter()
                .min_by_key(|(_, stored)| stored.expires_at)
                .map(|(state, _)| state.clone())
        {
            inner.remove(&oldest);
        }
        inner.insert(
            state,
            StoredFlow {
                expires_at: now + PENDING_FLOW_TTL,
                flow,
            },
        );
        true
    }

    /// Remove and return a live pending flow; expired or unknown state values yield `None`.
    pub fn take(&self, state: &str) -> Option<PendingFlow> {
        let now = Instant::now();
        let mut inner = lock(&self.inner);
        prune_expired(&mut inner, now);
        inner
            .remove(state)
            .filter(|stored| stored.expires_at > now)
            .map(|stored| stored.flow)
    }

    pub fn len(&self) -> usize {
        let now = Instant::now();
        let mut inner = lock(&self.inner);
        prune_expired(&mut inner, now);
        inner.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

fn prune_expired(inner: &mut HashMap<String, StoredFlow>, now: Instant) {
    inner.retain(|_, stored| stored.expires_at > now);
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
