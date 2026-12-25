//! Test doubles shared by this crate's tests.

pub mod fake_github;

/// Run `work` as the daemon runs: one thread, with local tasks.
pub async fn local<T>(work: impl Future<Output = T>) -> T {
    tokio::task::LocalSet::new().run_until(work).await
}
