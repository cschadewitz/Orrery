//! The feedback recovery sweep (#452, #454; experimental flag `feedback-triggers`, #1852): walks the
//! lanes that have asked for admission and have no settled outcome, and moves each forward or
//! leaves it occupied with the reason. Design: docs/feedback-triggers.md, "Dispatch through
//! existing admission" (Recovery).
//!
//! - **Bounded, and every lane reached.** One sweep reads one page of at most `limit` lanes from
//!   the store (`FeedbackLaneStore::page`), in lane-id order, and recovers those among them that
//!   need it. The sweep keeps the cursor and starts the next sweep after the last lane it read,
//!   wrapping to the first lane after the last page, so a page of lanes left unchanged never
//!   holds back the lanes after it: every lane is read within `ceil(lanes / limit)` sweeps, and
//!   nothing is written to a lane only to move it along. The cursor lives in the sweep, so a
//!   daemon restart starts again from the first lane. It runs at daemon start and in every cycle of
//!   the pipeline.
//! - **Receipts, never a second run.** A `dispatched` or `uncertain` lane's admission is looked up
//!   under its stored key (`inspect`, which reconciles the original admission and never admits
//!   under another key). Accepted: the receipt is recorded and the lane runs. Nothing under the
//!   key: an uncertain lane goes back to `dispatched`, for the dispatcher to ask again with the
//!   same intent. A final refusal ends or holds the batch as the dispatcher would. Anything not
//!   known leaves the lane `uncertain`, occupied; no timeout frees it.
//! - **Disable races.** For a binding that is not enabled, the key is fenced instead
//!   (`fence`): afterwards no admission under it can start a run. An admission that won the race is
//!   answered by the fence and its run goes on (disable leaves running work); a fenced key returns
//!   the batch's events to the lane, which does not seal while the binding is not enabled.
//! - **Runs.** A `running` lane whose run ended moves to `publishing` (publication decides the
//!   rest). A run that started and was interrupted, with nothing driving it, ends the batch: the
//!   lane is held `run-interrupted` without a batch, so the next batch seals from the current head.
//!   The run itself is left to the existing recovery (`docs/recovery.md`); nothing here resumes or
//!   re-runs it.
//!
//! Every lane write is a compare-and-swap under the writer's fence; a lane another writer moved is
//! skipped for this sweep.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Clock, Result};
use orrery_model::{
    FeedbackBatch, FeedbackBinding, FeedbackBindingState, FeedbackDispatchIntent, FeedbackLane, FeedbackLaneKey,
    FeedbackLaneState, FeedbackReasonCode,
};
use orrery_store::{FeedbackLaneStore, FeedbackLaneWriter};

use crate::batcher::{feedback_round_refunded, supersede_feedback_batch, write_lane};
use crate::dispatcher::{FeedbackAdmissionAnswer, FeedbackAdmissionRefusal, is_stale, record_receipt};

/// Lanes per sweep, unless the composition says otherwise.
pub const FEEDBACK_RECOVERY_LIMIT: i64 = 32;

/// A run, as the sweep needs to know it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeedbackRunState {
    /// Not ended, and being driven (or waiting on purpose).
    Active,
    /// Completed, failed or cancelled.
    Ended,
    /// Started, not ended, and nothing drives it.
    Interrupted,
    /// Could not be read.
    Unknown,
}

/// What the sweep asks of the daemon around it.
#[async_trait(?Send)]
pub trait FeedbackRecoveryHost {
    /// The binding of a lane's repository in its workspace, as stored now.
    async fn binding(&self, key: &FeedbackLaneKey) -> Result<Option<FeedbackBinding>>;
    /// The admission under the intent's key, reconciled; `None` when nothing is claimed. Never
    /// admits.
    async fn inspect(
        &self,
        binding: &FeedbackBinding,
        intent: &FeedbackDispatchIntent,
    ) -> Result<Option<FeedbackAdmissionAnswer>>;
    /// Fence the intent's key: the admission already under it, or `None` (none ever will be).
    async fn fence(
        &self,
        binding: &FeedbackBinding,
        intent: &FeedbackDispatchIntent,
    ) -> Result<Option<FeedbackAdmissionAnswer>>;
    /// The state of the batch's run (`intent.receipt.run_id`).
    async fn run_state(&self, binding: &FeedbackBinding, intent: &FeedbackDispatchIntent) -> Result<FeedbackRunState>;
}

#[derive(Clone)]
pub struct FeedbackRecoveryDeps {
    pub lanes: Rc<FeedbackLaneStore>,
    pub clock: Rc<dyn Clock>,
    pub writer: FeedbackLaneWriter,
    /// Lanes read per sweep, recovering or not. [`FEEDBACK_RECOVERY_LIMIT`] usually.
    pub limit: i64,
    pub host: Rc<dyn FeedbackRecoveryHost>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeedbackRecovered {
    Running,
    Redispatch,
    Publishing,
    Superseded,
    Unchanged,
    Held(FeedbackReasonCode),
    Uncertain(FeedbackReasonCode),
    Ended(FeedbackReasonCode),
    /// Another writer moved the lane during the sweep: skipped until the next one.
    Skipped,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeedbackRecoveryOutcome {
    pub key: FeedbackLaneKey,
    pub kind: FeedbackRecovered,
}

fn is_recovering(lane: &FeedbackLane) -> bool {
    matches!(
        lane.state,
        FeedbackLaneState::Dispatched | FeedbackLaneState::Running | FeedbackLaneState::Uncertain
    ) && lane.active_batch_id.is_some()
}

pub struct FeedbackRecoverySweep {
    deps: FeedbackRecoveryDeps,
    /// Where the next sweep starts: after this lane id, or from the first lane.
    cursor: RefCell<Option<String>>,
}

impl FeedbackRecoverySweep {
    pub fn new(deps: FeedbackRecoveryDeps) -> Self {
        FeedbackRecoverySweep {
            deps,
            cursor: RefCell::default(),
        }
    }

    /// One bounded sweep: the next page of lanes.
    pub async fn sweep(&self) -> Result<Vec<FeedbackRecoveryOutcome>> {
        let after = self.cursor.borrow().clone();
        let page = self.deps.lanes.page(self.deps.limit, after).await?;
        // The next sweep reads the page after this one, or starts over after the last.
        *self.cursor.borrow_mut() = page.next;
        let mut outcomes = vec![];
        for lane in page.lanes.iter().filter(|lane| is_recovering(lane)) {
            let kind = match self.recover(lane).await {
                Ok(kind) => kind,
                Err(error) if is_stale(&error) => FeedbackRecovered::Skipped,
                Err(error) => return Err(error),
            };
            let key = lane.key.clone();
            outcomes.push(FeedbackRecoveryOutcome { key, kind });
        }
        Ok(outcomes)
    }

    async fn write(&self, lane: &FeedbackLane, next: FeedbackLane) -> Result<()> {
        write_lane(&self.deps.lanes, &self.deps.writer, Some(lane), next).await?;
        Ok(())
    }

    /// Move `lane` to `state`, for `reason` or for none. `at` is when its recovery began, here and below.
    async fn move_to(
        &self,
        lane: &FeedbackLane,
        state: FeedbackLaneState,
        reason: Option<FeedbackReasonCode>,
        at: &str,
    ) -> Result<()> {
        let next = FeedbackLane {
            state,
            reason,
            updated_at: at.to_owned(),
            ..lane.clone()
        };
        self.write(lane, next).await
    }

    async fn uncertain(&self, lane: &FeedbackLane, reason: FeedbackReasonCode, at: &str) -> Result<FeedbackRecovered> {
        if lane.state != FeedbackLaneState::Uncertain || lane.reason != Some(reason) {
            self.move_to(lane, FeedbackLaneState::Uncertain, Some(reason), at)
                .await?;
        }
        Ok(FeedbackRecovered::Uncertain(reason))
    }

    async fn supersede(&self, lane: &FeedbackLane, batch: &FeedbackBatch, at: &str) -> Result<FeedbackRecovered> {
        self.write(lane, supersede_feedback_batch(lane, batch, at)?).await?;
        Ok(FeedbackRecovered::Superseded)
    }

    async fn recover(&self, lane: &FeedbackLane) -> Result<FeedbackRecovered> {
        let FeedbackRecoveryDeps {
            lanes, writer, host, ..
        } = &self.deps;
        let batch_id = lane.active_batch_id.as_deref().unwrap_or_default();
        let (binding, intent, batch) = tokio::try_join!(
            host.binding(&lane.key),
            lanes.get_intent(batch_id),
            lanes.get_batch(batch_id),
        )?;
        // Nothing to look up under, or no one to look as: the lane stays as it is, occupied.
        let (Some(binding), Some(intent), Some(batch)) = (binding, intent, batch) else {
            return Ok(FeedbackRecovered::Unchanged);
        };
        let at = &self.deps.clock.iso_now();

        if lane.state == FeedbackLaneState::Running {
            return self.recover_run(lane, &binding, &intent, at).await;
        }

        // dispatched or uncertain: the admission under the stored key decides.
        let enabled = binding.state == FeedbackBindingState::Enabled;
        // An enabled binding's dispatched lane is the dispatcher's to ask again.
        if enabled && lane.state == FeedbackLaneState::Dispatched {
            return Ok(FeedbackRecovered::Unchanged);
        }
        let answer = if enabled {
            host.inspect(&binding, &intent).await
        } else {
            host.fence(&binding, &intent).await
        };
        let answer = match answer {
            Ok(Some(answer)) => answer,
            // Nothing was claimed under the key: asking again with the same intent is safe.
            Ok(None) if enabled => {
                self.move_to(lane, FeedbackLaneState::Dispatched, None, at).await?;
                return Ok(FeedbackRecovered::Redispatch);
            }
            Ok(None) => return self.supersede(lane, &batch, at).await,
            Err(_) => return self.uncertain(lane, FeedbackReasonCode::AdmissionUncertain, at).await,
        };
        let receipt = async |operation_id: Option<String>, admission_id: Option<String>, run_id: Option<String>| {
            record_receipt(lanes, writer, batch_id, operation_id, admission_id, run_id).await
        };
        match answer {
            FeedbackAdmissionAnswer::Accepted {
                operation_id,
                admission_id,
                run_id,
            } => {
                receipt(Some(operation_id), Some(admission_id), Some(run_id)).await?;
                self.move_to(lane, FeedbackLaneState::Running, None, at).await?;
                Ok(FeedbackRecovered::Running)
            }
            FeedbackAdmissionAnswer::Pending { operation_id } => {
                receipt(operation_id, None, None).await?;
                self.uncertain(lane, FeedbackReasonCode::AdmissionUncertain, at).await
            }
            FeedbackAdmissionAnswer::Reconcile {
                operation_id,
                admission_id,
                ..
            } => {
                receipt(Some(operation_id), Some(admission_id), None).await?;
                self.uncertain(lane, FeedbackReasonCode::AdmissionUncertain, at).await
            }
            FeedbackAdmissionAnswer::Refused {
                reason: refused,
                operation_id,
                admission_id,
            } => {
                receipt(operation_id, admission_id, None).await?;
                let reason = refused.reason();
                match refused {
                    FeedbackAdmissionRefusal::HeadMoved => self.supersede(lane, &batch, at).await,
                    FeedbackAdmissionRefusal::PrincipalRevoked => self.uncertain(lane, reason, at).await,
                    FeedbackAdmissionRefusal::RetryConflict | FeedbackAdmissionRefusal::AdmissionRefused => {
                        self.move_to(lane, FeedbackLaneState::Held, Some(reason), at).await?;
                        Ok(FeedbackRecovered::Held(reason))
                    }
                }
            }
        }
    }

    async fn recover_run(
        &self,
        lane: &FeedbackLane,
        binding: &FeedbackBinding,
        intent: &FeedbackDispatchIntent,
        at: &str,
    ) -> Result<FeedbackRecovered> {
        let run_id = intent.receipt.as_ref().and_then(|receipt| receipt.run_id.as_ref());
        if run_id.is_none_or(|run_id| run_id.is_empty()) {
            return self.uncertain(lane, FeedbackReasonCode::AdmissionUncertain, at).await;
        }
        match self.deps.host.run_state(binding, intent).await? {
            FeedbackRunState::Active | FeedbackRunState::Unknown => Ok(FeedbackRecovered::Unchanged),
            FeedbackRunState::Ended => {
                self.move_to(lane, FeedbackLaneState::Publishing, lane.reason, at)
                    .await?;
                Ok(FeedbackRecovered::Publishing)
            }
            FeedbackRunState::Interrupted => {
                let reason = FeedbackReasonCode::RunInterrupted;
                let ended = FeedbackLane {
                    state: FeedbackLaneState::Held,
                    reason: Some(reason),
                    active_batch_id: None,
                    // Nothing was published, so it is not a round (#2327); it still counts against
                    // the day.
                    rounds: feedback_round_refunded(lane.rounds),
                    updated_at: at.to_owned(),
                    ..lane.clone()
                };
                self.write(lane, ended).await?;
                Ok(FeedbackRecovered::Ended(reason))
            }
        }
    }
}

#[cfg(test)]
mod tests;
