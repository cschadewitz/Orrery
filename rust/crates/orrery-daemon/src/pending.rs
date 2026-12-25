//! What `serve` still goes without. Each of these is another piece's to write: the call is replaced by
//! the real one when that piece's branch is merged, and this module goes when it is empty.

use async_trait::async_trait;
use orrery_auth::resources::{ResourceResolver, RunFacts};
use orrery_base::Result;
use orrery_store::{StoreBackend, recorded_store_backend};

/// One line for each thing left out, which `serve` says at start and the test below fails on.
pub const LEFT_OUT: &[&str] = &[
    "STORAGE: the store format check, its carryover and the switch between backends",
    "ENGINE: the orchestrator and all that is made from it",
    "HOSTS: the tailnet ingress",
    "GUARDS: the agent namespace preflight",
    "DASHBOARD: --dashboard",
];

/// `enterDaemonStoreFormat` of desktop-carryover.ts: LEAD, once STORAGE has `enter_store_format`.
#[expect(clippy::unused_async)]
pub async fn enter_daemon_store_format(store_dir: &str) -> Result<StoreBackend> {
    Ok(recorded_store_backend(store_dir).unwrap_or(StoreBackend::File))
}

/// `orchestratorResolver`: SERVER, once ENGINE has the orchestrator. There are no runs without it.
pub struct NoRuns;

#[async_trait(?Send)]
impl ResourceResolver for NoRuns {
    async fn run(&self, _run_id: &str) -> Result<Option<RunFacts>> {
        Ok(None)
    }
    async fn input_run(&self, _request_id: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn artifact_run(&self, _artifact_id: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn claim_run(&self, _work_item_id: &str) -> Result<Option<String>> {
        Ok(None)
    }
    fn workflow_exists(&self, _workflow_id: &str) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn nothing_is_left_out() {
        assert_eq!(super::LEFT_OUT, [""; 0]);
    }
}
