//! The daemon side of the feedback recovery sweep (#452, #454; experimental flag
//! `feedback-triggers`, #1852): receipt inspection, key fencing and run state, each in process and
//! as the binding's trigger principal ([`TriggerAuthorities::authority`]), never as the daemon or an
//! operator. From packages/daemon/src/triggers/trigger-recovery.ts.
//!
//! - `inspect` finds the admission under the intent's key and reconciles it (the original admission
//!   only: it can finish creating the reserved run, never another one). Nothing under the key is
//!   `None`.
//! - `fence` claims the key so no admission under it can ever start a run, or answers the one that
//!   already did.
//! - `run_state` reads the run: ended (completed, failed, cancelled); active (waiting or paused on
//!   purpose, or held by a live interpreter lease); admitted and never attached (it is handed to
//!   reconciliation, which drives it, and counts as active); otherwise interrupted. Anything it
//!   cannot read is `Unknown`, which leaves the lane as it is.

use std::rc::Rc;

use orrery_admission::admission_execution::{AdmissionExecutionStatus, read_admission_execution_status};
use orrery_base::{Clock, Json, OrreryError, Result};
use orrery_model::admission_retry::RetryLookup;
use orrery_model::{FeedbackBinding, FeedbackDispatchIntent, RunStatus};
use orrery_run::orchestrator::{Orchestrator, run_lease_resource};
use orrery_store::lapsed;

use crate::dispatcher::FeedbackAdmissionAnswer;
use crate::recovery::FeedbackRunState;
use crate::trigger_admission::{
    NewAdmission, TriggerAdmissions, TriggerAuthorities, TriggerAuthorityMode, recorded_answer, refused,
};

#[cfg(test)]
pub(crate) mod testing;
#[cfg(test)]
mod tests;

/// `inspect`, `fence` and `run_state` of the sweep's host.
#[derive(Clone)]
pub struct TriggerRecovery {
    pub authorities: TriggerAuthorities,
    pub admissions: Rc<dyn TriggerAdmissions>,
    pub orchestrator: Rc<dyn Orchestrator>,
    /// The maintenance fence for reconciling, which can create the reserved run.
    pub new_admission: NewAdmission,
    pub clock: Rc<dyn Clock>,
}

impl TriggerRecovery {
    async fn reconcile(
        &self,
        binding: &FeedbackBinding,
        intent: &FeedbackDispatchIntent,
        mode: TriggerAuthorityMode,
    ) -> Result<Option<FeedbackAdmissionAnswer>> {
        let authority = match self.authorities.authority(binding, intent, mode) {
            Ok(authority) => authority,
            Err(reason) => return Ok(Some(refused(reason))),
        };
        let found = self.admissions.find(&intent.idempotency_key, authority.clone()).await?;
        let RetryLookup::Found(found) = found else {
            return Ok(None);
        };
        let new_admission = self.new_admission.clone();
        let reconciled = self
            .admissions
            .reconcile(found.operation_id(), authority, new_admission);
        recorded_answer(reconciled.await?).map(Some)
    }

    /// Reconciling can finish creating the reserved run: only while the binding is enabled, as
    /// stored.
    pub async fn inspect(
        &self,
        binding: &FeedbackBinding,
        intent: &FeedbackDispatchIntent,
    ) -> Result<Option<FeedbackAdmissionAnswer>> {
        self.reconcile(binding, intent, TriggerAuthorityMode::Current).await
    }

    /// The admission already under the intent's key, or `None` once it is fenced.
    pub async fn fence(
        &self,
        binding: &FeedbackBinding,
        intent: &FeedbackDispatchIntent,
    ) -> Result<Option<FeedbackAdmissionAnswer>> {
        // A fence can only stop a run: the stored binding need only still name the grant.
        let authority = match self.authorities.authority(binding, intent, TriggerAuthorityMode::Read) {
            Ok(authority) => authority,
            Err(reason) => return Ok(Some(refused(reason))),
        };
        let workflow_id = &intent.command.workflow_id;
        let answer = self
            .admissions
            .fence(&intent.idempotency_key, workflow_id, authority)
            .await?;
        let RetryLookup::Found(answer) = answer else {
            return Err(OrreryError::plain("a fence always answers a receipt"));
        };
        let state = answer.result().and_then(|receipt| receipt.get("state"));
        if state.and_then(Json::as_str) == Some("fenced") {
            return Ok(None);
        }
        recorded_answer(answer).map(Some)
    }

    pub async fn run_state(&self, binding: &FeedbackBinding, intent: &FeedbackDispatchIntent) -> FeedbackRunState {
        let run_id = intent.receipt.as_ref().and_then(|receipt| receipt.run_id.as_deref());
        let Some(run_id) = run_id.filter(|run_id| !run_id.is_empty()) else {
            return FeedbackRunState::Unknown;
        };
        let read = self.read_run_state(binding, intent, run_id).await;
        read.unwrap_or(FeedbackRunState::Unknown)
    }

    async fn read_run_state(
        &self,
        binding: &FeedbackBinding,
        intent: &FeedbackDispatchIntent,
        run_id: &str,
    ) -> Result<FeedbackRunState> {
        match self.orchestrator.get_summary(run_id).await?.status {
            RunStatus::Completed | RunStatus::Failed | RunStatus::Cancelled => return Ok(FeedbackRunState::Ended),
            RunStatus::Waiting | RunStatus::Paused => return Ok(FeedbackRunState::Active),
            RunStatus::Created | RunStatus::Running => {}
        }
        let stores = self.orchestrator.stores();
        let lease = stores.leases.get(&run_lease_resource(run_id)).await?;
        if lease.is_some_and(|lease| !lapsed(&lease, self.clock.now())) {
            return Ok(FeedbackRunState::Active);
        }
        let status = read_admission_execution_status(stores, run_id).await;
        if !matches!(status, AdmissionExecutionStatus::Ready(_)) {
            return Ok(FeedbackRunState::Interrupted);
        }
        // Admitted and never driven: reconciling the admission hands it to execution. A run
        // admitted before a disable goes on (disable leaves running work).
        let answer = self.reconcile(binding, intent, TriggerAuthorityMode::Read).await?;
        Ok(match answer {
            Some(FeedbackAdmissionAnswer::Accepted { .. }) => FeedbackRunState::Active,
            _ => FeedbackRunState::Unknown,
        })
    }
}
