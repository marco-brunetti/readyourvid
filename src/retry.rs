//! Bounded retries with exponential backoff.
//!
//! Decision 26: yt-dlp gets two attempts, the LLM gets three, and the final failure names the
//! attempt count. Part 2 reuses [`with_backoff`] for HTTP requests.

use std::future::Future;
use std::time::Duration;

const MAX_BACKOFF_SHIFT: u32 = 16;

/// Retry budget for one operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryPolicy {
    pub attempts: u32,
    pub initial_backoff: Duration,
}

impl RetryPolicy {
    pub const fn new(attempts: u32, initial_backoff: Duration) -> Self {
        Self {
            attempts,
            initial_backoff,
        }
    }

    fn backoff_for(&self, attempt: u32) -> Duration {
        let shift = attempt.saturating_sub(1).min(MAX_BACKOFF_SHIFT);
        self.initial_backoff.saturating_mul(1u32 << shift)
    }
}

/// The last failure after the retry budget is exhausted.
#[derive(Debug)]
pub struct RetryFailure<E> {
    pub attempts: u32,
    pub last: E,
}

/// Run `attempt` until it succeeds, `is_retryable` rejects the error, or the budget runs out.
pub async fn with_backoff<T, E, F, Fut, P>(
    policy: RetryPolicy,
    is_retryable: P,
    mut attempt: F,
) -> Result<T, RetryFailure<E>>
where
    F: FnMut(u32) -> Fut,
    Fut: Future<Output = Result<T, E>>,
    P: Fn(&E) -> bool,
{
    let max_attempts = policy.attempts.max(1);
    let mut attempts_used = 0;

    loop {
        attempts_used += 1;
        match attempt(attempts_used).await {
            Ok(value) => return Ok(value),
            Err(error) => {
                let should_retry = attempts_used < max_attempts && is_retryable(&error);
                if !should_retry {
                    return Err(RetryFailure {
                        attempts: attempts_used,
                        last: error,
                    });
                }
                sleep_for(policy.backoff_for(attempts_used)).await;
            }
        }
    }
}

async fn sleep_for(duration: Duration) {
    tokio::time::sleep(duration).await;
}
