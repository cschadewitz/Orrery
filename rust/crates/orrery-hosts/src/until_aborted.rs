//! Stop waiting for host work when a signal aborts (#2535). The work itself is told by its own means,
//! where it has one; this makes sure the caller is not held by work that cannot be told.

use orrery_base::{AbortSignal, Result};

/// `work` is dropped when the abort wins: work that must finish goes in `finish`.
pub(crate) async fn until_aborted<T>(signal: Option<&AbortSignal>, work: impl AsyncFnOnce() -> Result<T>) -> Result<T> {
    let Some(signal) = signal else {
        return work().await;
    };
    signal.check()?;
    signal
        .race(work())
        .await
        .unwrap_or_else(|reason| Err(reason.to_error()))
}
