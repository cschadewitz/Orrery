//! Which run owns which work item.

use orrery_base::{ErrorCode, Result};
use orrery_js::string::locale_compare;
use orrery_run::orchestrator::HeldClaim;

use super::Orchestrator;

impl Orchestrator {
    /// `listClaims`: who owns which work item, each with the status of the run holding it, `None` when
    /// that run's log is gone, e.g. the store was rolled back under a claim. Optionally only the claims
    /// one run holds.
    pub(super) async fn held_claims(&self, run_id: Option<&str>) -> Result<Vec<HeldClaim>> {
        let mut claims = self.stores.claims.list().await?;
        if let Some(run_id) = run_id.filter(|run_id| !run_id.is_empty()) {
            claims.retain(|claim| claim.run_id == run_id);
        }
        claims.sort_by(|a, b| {
            locale_compare(&a.at, &b.at).then_with(|| locale_compare(&a.work_item_id, &b.work_item_id))
        });
        let mut out = Vec::new();
        for claim in claims {
            let owner = self.owner_status(&claim.run_id).await?;
            out.push(HeldClaim { claim, owner });
        }
        Ok(out)
    }

    async fn owner_status(&self, run_id: &str) -> Result<Option<String>> {
        match self.summary_of(run_id).await {
            Ok(summary) => Ok(Some(summary.status.as_str().to_owned())),
            Err(error) if error.is(ErrorCode::RunNotFound) => Ok(None),
            Err(error) => Err(error),
        }
    }
}
