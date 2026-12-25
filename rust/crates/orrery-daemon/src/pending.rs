//! What `serve` still goes without. Each of these is another piece's to write: the call is replaced by
//! the real one when that piece's branch is merged, and this module goes when it is empty.

use async_trait::async_trait;
use orrery_auth::resources::{ResourceResolver, RunFacts};
use orrery_base::Result;

/// One line for each thing left out, which `serve` says at start and the test below fails on.
pub const LEFT_OUT: &[&str] = &[
    "ENGINE: the orchestrator and all that is made from it",
    "GUARDS: the agent namespace preflight",
    "DASHBOARD: --dashboard",
];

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
