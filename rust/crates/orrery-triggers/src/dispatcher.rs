//! The feedback dispatcher (#452; experimental flag `feedback-triggers`, #1852): admits one run per
//! sealed batch through the existing direct admission, as the binding's trigger principal.
//! Design: docs/feedback-triggers.md, "Dispatch through existing admission".
//!
//! For a sealed batch, in order:
//!
//! 1. **Checks.** The binding is enabled, names this lane's repository and workspace, and has a
//!    trigger principal that still holds its grant (else the binding is suspended,
//!    `principal-revoked`); its profile digest is current (else suspended, `profile-changed`). The
//!    pull request is read again: one that is no longer eligible, or whose head is no longer the
//!    batch's, supersedes the batch (its events return to the lane, to seal again).
//! 2. **Intent.** The exact command (workflow, expected revision, the head branch as a full ref,
//!    the head the batch was verified against as the expected object, and vars that carry only the
//!    batch id and provider ids) and an idempotency key derived from the batch id are stored and
//!    synced (`FeedbackLaneStore::put_intent`), then the lane moves `sealed` to `dispatched` by
//!    compare-and-swap. Of two dispatchers on one sealed lane, one wins that write; the other
//!    calls nothing.
//! 3. **Admission.** The injected `admit` calls admission in process; the receipt (operation,
//!    admission and run ids) is recorded on the intent and the lane moves to `running`.
//!
//! A `dispatched` lane is reconciled, not dispatched again: its stored intent is evidence of an
//! earlier decision, not authority for a new admission. The admission under the intent's key is
//! looked up read-only (`lookup`) first; whatever it finds is recorded, and nothing is asked. Only
//! when nothing is claimed under the key is a new admission considered, and then only after every
//! check the sealed path makes, against the binding as it reads now; an intent that no longer
//! matches what would be built now (another workflow revision, head, principal or binding
//! revision) supersedes the batch instead. An answer that is not known (an error, an admission
//! call still in progress) leaves the lane `dispatched` for the next pass. An admission that needs
//! reconciling leaves it `uncertain` (`admission-uncertain`) for the recovery sweep, and so does a
//! claim the lookup finds still in progress: no call of this dispatcher is asking under the key
//! (a pass awaits its own call), so only reconciling the claim, which the sweep does under the
//! claim's lock, can finish it (a daemon killed mid-admission leaves exactly that). No timeout
//! frees a lane. A disabled binding's dispatched lane is only looked up.
//!
//! **The effect boundary.** Every admission is asked with a [`FeedbackDispatchBoundary`], which the
//! dispatcher checks just before the call and the admission adapter checks again at each of its
//! authorization steps: this writer still holds its lease (the writer's guard) and the lane is
//! still this batch's, dispatched, under no higher fence; the binding still exists, enabled, at the
//! revision the batch was sealed under; and its profile digest is still current. A dispatcher that
//! lost its lease, or a binding paused, revoked or changed between the durable intent and the
//! call, admits nothing. The writer must have a guard.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Clock, ErrorCode, LocalBoxFuture, OrreryError, Result, json};
use orrery_model::{
    FeedbackBatch, FeedbackBinding, FeedbackBindingState, FeedbackDispatchIntent, FeedbackDispatchIntentCommand,
    FeedbackDispatchIntentCommandVars, FeedbackDispatchIntentReceipt, FeedbackLane, FeedbackLaneKey, FeedbackLaneState,
    FeedbackReasonCode,
};
use orrery_store::{FeedbackLaneStore, FeedbackLaneWriter};

use crate::batcher::{FeedbackBindings, lanes_of, supersede_feedback_batch, write_lane};

/// The idempotency key of a batch's admission: derived from the batch id, nothing else.
pub fn feedback_idempotency_key(batch_id: &str) -> String {
    format!("feedback.{batch_id}")
}

/// The pull request as the provider says it is now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FeedbackPullRequestNow {
    Ineligible(FeedbackReasonCode),
    Eligible { head_sha: String, head_branch: String },
}

/// Why no run is under a key, finally.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeedbackAdmissionRefusal {
    /// The ref moved.
    HeadMoved,
    /// The key holds another command.
    RetryConflict,
    /// The trigger principal cannot act: nothing was asked.
    PrincipalRevoked,
    /// Admission refused before claiming the key.
    AdmissionRefused,
}

impl FeedbackAdmissionRefusal {
    pub fn reason(self) -> FeedbackReasonCode {
        match self {
            FeedbackAdmissionRefusal::HeadMoved => FeedbackReasonCode::HeadMoved,
            FeedbackAdmissionRefusal::RetryConflict => FeedbackReasonCode::RetryConflict,
            FeedbackAdmissionRefusal::PrincipalRevoked => FeedbackReasonCode::PrincipalRevoked,
            FeedbackAdmissionRefusal::AdmissionRefused => FeedbackReasonCode::AdmissionRefused,
        }
    }
}

/// What in-process admission answered for an intent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FeedbackAdmissionAnswer {
    Accepted {
        operation_id: String,
        admission_id: String,
        run_id: String,
    },
    /// Not known yet (an admission under the key still in progress): ask again.
    Pending { operation_id: Option<String> },
    /// Claimed, and incomplete: only reconciling the original admission can finish it.
    Reconcile {
        operation_id: String,
        admission_id: String,
        run_id: Option<String>,
    },
    /// No run under this key, finally.
    Refused {
        reason: FeedbackAdmissionRefusal,
        operation_id: Option<String>,
        admission_id: Option<String>,
    },
}

/// Why the effect boundary refused ([`FeedbackDispatchBoundary::check`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeedbackBoundaryRefusal {
    Fenced,
    BindingNotCurrent,
    ProfileChanged,
}

impl FeedbackBoundaryRefusal {
    pub fn as_str(self) -> &'static str {
        match self {
            FeedbackBoundaryRefusal::Fenced => "fenced",
            FeedbackBoundaryRefusal::BindingNotCurrent => "binding-not-current",
            FeedbackBoundaryRefusal::ProfileChanged => "profile-changed",
        }
    }
}

/// Checked immediately before an admission call and by the adapter at each authorization step.
#[derive(Clone)]
pub struct FeedbackDispatchBoundary {
    /// The binding and revision the batch was sealed under: the only one it may run as.
    pub binding_id: String,
    pub revision: i64,
    /// Fails with `REVISION_STALE`, whose `details.reason` is a [`FeedbackBoundaryRefusal`].
    pub check: Rc<dyn Fn() -> LocalBoxFuture<'static, Result<()>>>,
}

/// What the dispatcher asks of the daemon around it.
#[async_trait(?Send)]
pub trait FeedbackDispatcherHost {
    /// Read the lane's pull request again, from the provider.
    async fn pull_request(&self, binding: &FeedbackBinding, key: &FeedbackLaneKey) -> Result<FeedbackPullRequestNow>;
    /// Whether the binding's trigger principal still holds exactly its grant.
    async fn principal_current(&self, binding: &FeedbackBinding) -> Result<bool>;
    /// Whether the binding's profile digest is still current.
    async fn profile_current(&self, binding: &FeedbackBinding) -> Result<bool>;
    /// The binding's workflow revision now, or `None` when it is not loaded.
    async fn workflow_revision(&self, binding: &FeedbackBinding) -> Result<Option<String>>;
    /// Suspend the binding: it fails closed until a person acts.
    async fn suspend(&self, binding: &FeedbackBinding, reason: FeedbackReasonCode) -> Result<()>;
    /// The admission already under the intent's key, read only; `None` when nothing is claimed.
    async fn lookup(
        &self,
        binding: &FeedbackBinding,
        intent: &FeedbackDispatchIntent,
    ) -> Result<Option<FeedbackAdmissionAnswer>>;
    /// Admit the intent's command in process, as its principal, under its key, within `boundary`.
    async fn admit(
        &self,
        binding: &FeedbackBinding,
        intent: &FeedbackDispatchIntent,
        boundary: FeedbackDispatchBoundary,
    ) -> Result<FeedbackAdmissionAnswer>;
}

#[derive(Clone)]
pub struct FeedbackDispatcherDeps {
    pub lanes: Rc<FeedbackLaneStore>,
    pub clock: Rc<dyn Clock>,
    /// Must have a `guard` (the lease store's `with_ownership`).
    pub writer: FeedbackLaneWriter,
    /// Every decision reads its binding here, not from the caller.
    pub bindings: Rc<dyn FeedbackBindings>,
    pub host: Rc<dyn FeedbackDispatcherHost>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FeedbackDispatchOutcome {
    Running {
        batch_id: String,
        operation_id: String,
        run_id: String,
    },
    Superseded {
        batch_id: String,
        reason: FeedbackReasonCode,
    },
    Held {
        batch_id: String,
        reason: FeedbackReasonCode,
    },
    Uncertain {
        batch_id: String,
        reason: FeedbackReasonCode,
    },
    Suspended {
        reason: FeedbackReasonCode,
    },
    /// Asked, and not answered yet: the lane stays `dispatched` and the next pass asks again.
    Pending {
        batch_id: String,
    },
    /// Nothing to do now (no sealed or dispatched batch, a disabled binding, or another writer won).
    Waiting,
}

pub(crate) fn is_stale(error: &OrreryError) -> bool {
    error.is(ErrorCode::RevisionStale)
}

fn refusal(reason: FeedbackBoundaryRefusal, message: impl AsRef<str>) -> OrreryError {
    OrreryError::new(ErrorCode::RevisionStale, message).with_details(json!({ "reason": reason.as_str() }))
}

/// The boundary's refusal reason, when `error` is one.
pub fn feedback_boundary_refusal(error: &OrreryError) -> Option<FeedbackBoundaryRefusal> {
    if !is_stale(error) {
        return None;
    }
    let reason = error.detail("reason")?.as_str()?;
    [
        FeedbackBoundaryRefusal::Fenced,
        FeedbackBoundaryRefusal::BindingNotCurrent,
        FeedbackBoundaryRefusal::ProfileChanged,
    ]
    .into_iter()
    .find(|refusal| refusal.as_str() == reason)
}

/// What a new admission is built from: every check passed.
struct Gate {
    principal_id: String,
    command: FeedbackDispatchIntentCommand,
}

/// Go on, or stop with an outcome.
type Checked<T> = std::result::Result<T, FeedbackDispatchOutcome>;

#[derive(Clone)]
pub struct FeedbackDispatcher {
    deps: Rc<FeedbackDispatcherDeps>,
}

impl FeedbackDispatcher {
    pub fn new(deps: FeedbackDispatcherDeps) -> Self {
        FeedbackDispatcher { deps: Rc::new(deps) }
    }

    async fn write(&self, lane: &FeedbackLane, next: FeedbackLane) -> Result<FeedbackLane> {
        write_lane(&self.deps.lanes, &self.deps.writer, Some(lane), next).await
    }

    /// Move `lane` to `state`, with `reason` when there is one.
    async fn move_to(
        &self,
        lane: &FeedbackLane,
        state: FeedbackLaneState,
        reason: Option<FeedbackReasonCode>,
        at: String,
    ) -> Result<FeedbackLane> {
        let next = FeedbackLane {
            state,
            reason: reason.or(lane.reason),
            updated_at: at,
            ..lane.clone()
        };
        self.write(lane, next).await
    }

    /// The binding as stored now, when it is still `binding_id`.
    async fn current(&self, binding_id: &str) -> Result<Option<FeedbackBinding>> {
        let now = self.deps.bindings.get(binding_id).await?;
        Ok(now.filter(|now| now.binding_id == binding_id))
    }

    /// Dispatch `key`'s sealed batch, or reconcile its dispatched one.
    pub async fn dispatch(&self, given: &FeedbackBinding, key: &FeedbackLaneKey) -> Result<FeedbackDispatchOutcome> {
        let FeedbackDispatcherDeps { lanes, clock, host, .. } = &*self.deps;
        if self.deps.writer.guard.is_none() {
            let message = "the dispatcher admits only under its lease guard";
            return Err(OrreryError::new(ErrorCode::ConfigInvalid, message));
        }
        let lane = lanes.get(key).await?;
        let Some(lane) = lane.filter(is_dispatching) else {
            return Ok(FeedbackDispatchOutcome::Waiting);
        };
        let Some(binding) = self.current(&given.binding_id).await? else {
            return Ok(FeedbackDispatchOutcome::Waiting);
        };
        let batch_id = lane.active_batch_id.as_deref().unwrap_or_default();
        let Some(batch) = lanes.get_batch(batch_id).await? else {
            let message = format!("lane batch {batch_id} is not stored");
            return Err(OrreryError::new(ErrorCode::ConfigInvalid, message));
        };
        let enabled = binding.state == FeedbackBindingState::Enabled;
        if lane.state == FeedbackLaneState::Sealed {
            if !enabled {
                return Ok(FeedbackDispatchOutcome::Waiting);
            }
            return self.dispatch_sealed(&binding, &lane, &batch).await;
        }
        let Some(intent) = lanes.get_intent(batch_id).await? else {
            let message = format!("dispatched batch {batch_id} has no intent");
            return Err(OrreryError::new(ErrorCode::ConfigInvalid, message));
        };
        // Read only: what was claimed under the key settles the lane, and nothing is asked.
        match host.lookup(&binding, &intent).await {
            Err(_) => {
                return Ok(FeedbackDispatchOutcome::Pending {
                    batch_id: batch.batch_id,
                });
            }
            Ok(Some(FeedbackAdmissionAnswer::Pending { operation_id })) => {
                return self.unfinished(&lane, &batch, operation_id).await;
            }
            Ok(Some(found)) => return self.settle(&binding, &lane, &batch, found).await,
            Ok(None) => {}
        }
        if !enabled {
            return Ok(FeedbackDispatchOutcome::Waiting);
        }
        // Nothing claimed: a new admission, under every check the sealed path makes.
        let gate = match self.gate(&binding, key, &lane, &batch).await? {
            Ok(gate) => gate,
            Err(outcome) => return Ok(outcome),
        };
        if intent.principal_id != gate.principal_id || intent.command != gate.command {
            let reason = FeedbackReasonCode::BindingNotCurrent;
            return self.supersede(&lane, &batch, reason, &clock.iso_now(), false).await;
        }
        self.admit(&binding, &lane, &batch, &intent).await
    }

    /// The checks before any new admission, on the binding as it reads now: it names this lane's
    /// repository and workspace and a principal that still holds its grant, its profile is current,
    /// the batch was sealed under its revision and profile, and the pull request is eligible with
    /// the batch's head.
    async fn gate(
        &self,
        binding: &FeedbackBinding,
        key: &FeedbackLaneKey,
        lane: &FeedbackLane,
        batch: &FeedbackBatch,
    ) -> Result<Checked<Gate>> {
        let host = &self.deps.host;
        let suspend = async |reason: FeedbackReasonCode| {
            host.suspend(binding, reason).await?;
            Ok(Err(FeedbackDispatchOutcome::Suspended { reason }))
        };
        let at = self.deps.clock.iso_now();
        if key.workspace_id != binding.workspace_id || key.repository_id != binding.repository_id {
            return suspend(FeedbackReasonCode::RepositoryMismatch).await;
        }
        let Some(principal) = &binding.principal else {
            return suspend(FeedbackReasonCode::PrincipalRevoked).await;
        };
        if !host.principal_current(binding).await? {
            return suspend(FeedbackReasonCode::PrincipalRevoked).await;
        }
        if !host.profile_current(binding).await? {
            return suspend(FeedbackReasonCode::ProfileChanged).await;
        }
        let Some(revision) = host.workflow_revision(binding).await? else {
            return suspend(FeedbackReasonCode::ProfileChanged).await;
        };
        let supersede = async |reason: FeedbackReasonCode, hold: bool| {
            self.supersede(lane, batch, reason, &at, hold).await.map(Err)
        };
        // A batch sealed under another binding revision or profile seals again under this one.
        if batch.binding_id != binding.binding_id
            || batch.binding_revision != binding.revision
            || batch.profile_digest != binding.profile_digest
        {
            return supersede(FeedbackReasonCode::BindingNotCurrent, false).await;
        }
        let head_branch = match host.pull_request(binding, &lane.key).await? {
            FeedbackPullRequestNow::Ineligible(reason) => return supersede(reason, true).await,
            FeedbackPullRequestNow::Eligible { head_sha, .. } if head_sha != batch.head_sha => {
                return supersede(FeedbackReasonCode::HeadMoved, false).await;
            }
            FeedbackPullRequestNow::Eligible { head_branch, .. } => head_branch,
        };
        Ok(Ok(Gate {
            principal_id: principal.id.clone(),
            command: intent_command(binding, batch, revision, &head_branch),
        }))
    }

    async fn dispatch_sealed(
        &self,
        binding: &FeedbackBinding,
        lane: &FeedbackLane,
        batch: &FeedbackBatch,
    ) -> Result<FeedbackDispatchOutcome> {
        let at = self.deps.clock.iso_now();
        let Gate { principal_id, command } = match self.gate(binding, &lane.key, lane, batch).await? {
            Ok(gate) => gate,
            Err(outcome) => return Ok(outcome),
        };

        // Stored and synced before the lane says it was dispatched, and before any call. A stored
        // intent (a crash before the lane moved) is the one used: a rebuilt one would conflict.
        let intent = FeedbackDispatchIntent {
            batch_id: batch.batch_id.clone(),
            lane: lane.key.clone(),
            idempotency_key: feedback_idempotency_key(&batch.batch_id),
            principal_id,
            command,
            created_at: at.clone(),
            receipt: None,
        };
        let intent = self.deps.lanes.put_intent(intent, &self.deps.writer).await?;
        let dispatched = match self.move_to(lane, FeedbackLaneState::Dispatched, None, at).await {
            Ok(dispatched) => dispatched,
            // Another dispatcher moved the lane first: it makes the call, this one makes none.
            Err(error) if is_stale(&error) => return Ok(FeedbackDispatchOutcome::Waiting),
            Err(error) => return Err(error),
        };
        self.admit(binding, &dispatched, batch, &intent).await
    }

    /// The effect boundary for `batch` on `lane` (see the module comment).
    fn boundary(&self, lane: &FeedbackLane, batch: &FeedbackBatch) -> FeedbackDispatchBoundary {
        let (dispatcher, key) = (self.clone(), lane.key.clone());
        let batch = Rc::new(batch.clone());
        let (binding_id, revision) = (batch.binding_id.clone(), batch.binding_revision);
        let check = move || -> LocalBoxFuture<'static, Result<()>> {
            let (dispatcher, key, batch) = (dispatcher.clone(), key.clone(), batch.clone());
            Box::pin(async move { dispatcher.within_boundary(&key, &batch).await })
        };
        FeedbackDispatchBoundary {
            binding_id,
            revision,
            check: Rc::new(check),
        }
    }

    async fn within_boundary(&self, key: &FeedbackLaneKey, batch: &FeedbackBatch) -> Result<()> {
        let FeedbackDispatcherDeps {
            lanes, writer, host, ..
        } = &*self.deps;
        let held = writer.run(async || {
            let now = lanes.get(key).await?;
            let ours = now.is_some_and(|now| {
                now.state == FeedbackLaneState::Dispatched
                    && now.active_batch_id.as_ref() == Some(&batch.batch_id)
                    && now.fence <= writer.fence
            });
            if ours {
                return Ok(());
            }
            let message = format!("lane {} is no longer this dispatcher's dispatched batch", key.pr_number);
            Err(refusal(FeedbackBoundaryRefusal::Fenced, message))
        });
        if let Err(error) = held.await {
            // The guard refuses a writer that no longer holds its lease (RUN_LEASED): fenced too.
            if feedback_boundary_refusal(&error).is_some() {
                return Err(error);
            }
            let message = format!("this dispatcher no longer holds its lease: {}", error.message());
            return Err(refusal(FeedbackBoundaryRefusal::Fenced, message));
        }
        let FeedbackBatch {
            binding_id,
            binding_revision,
            profile_digest,
            ..
        } = batch;
        let binding = self.current(binding_id).await?;
        let binding = binding
            .filter(|now| now.revision == *binding_revision && now.state == FeedbackBindingState::Enabled)
            .ok_or_else(|| {
                let message = format!("binding {binding_id} is not at revision {binding_revision}");
                refusal(FeedbackBoundaryRefusal::BindingNotCurrent, message)
            })?;
        if binding.profile_digest != *profile_digest || !host.profile_current(&binding).await? {
            let message = format!("binding {binding_id}'s profile changed");
            return Err(refusal(FeedbackBoundaryRefusal::ProfileChanged, message));
        }
        Ok(())
    }

    /// The batch's events back to the lane (and the lane held, for a pull request not eligible).
    async fn supersede(
        &self,
        lane: &FeedbackLane,
        batch: &FeedbackBatch,
        reason: FeedbackReasonCode,
        at: &str,
        hold: bool,
    ) -> Result<FeedbackDispatchOutcome> {
        let mut next = supersede_feedback_batch(lane, batch, at)?;
        if hold {
            next.state = FeedbackLaneState::Held;
            next.reason = Some(reason);
        }
        self.write(lane, next).await?;
        let batch_id = batch.batch_id.clone();
        Ok(FeedbackDispatchOutcome::Superseded { batch_id, reason })
    }

    async fn admit(
        &self,
        binding: &FeedbackBinding,
        lane: &FeedbackLane,
        batch: &FeedbackBatch,
        intent: &FeedbackDispatchIntent,
    ) -> Result<FeedbackDispatchOutcome> {
        let host = &self.deps.host;
        let boundary = self.boundary(lane, batch);
        if let Err(error) = (boundary.check)().await {
            // Nothing was asked. The lane stays dispatched: the next pass looks the key up first.
            return match feedback_boundary_refusal(&error) {
                None => Err(error),
                Some(FeedbackBoundaryRefusal::ProfileChanged) => {
                    let reason = FeedbackReasonCode::ProfileChanged;
                    host.suspend(binding, reason).await?;
                    Ok(FeedbackDispatchOutcome::Suspended { reason })
                }
                Some(FeedbackBoundaryRefusal::Fenced | FeedbackBoundaryRefusal::BindingNotCurrent) => {
                    Ok(FeedbackDispatchOutcome::Waiting)
                }
            };
        }
        match host.admit(binding, intent, boundary).await {
            Ok(answer) => self.settle(binding, lane, batch, answer).await,
            // Not known whether it was admitted: the lane stays dispatched and the key is looked up.
            Err(_) => Ok(FeedbackDispatchOutcome::Pending {
                batch_id: batch.batch_id.clone(),
            }),
        }
    }

    /// A claim under the key that the lookup found still in progress, with no call of this
    /// dispatcher asking: recorded, and the lane left `uncertain` for the recovery sweep to reconcile.
    async fn unfinished(
        &self,
        lane: &FeedbackLane,
        batch: &FeedbackBatch,
        operation_id: Option<String>,
    ) -> Result<FeedbackDispatchOutcome> {
        self.receipt(batch, operation_id, None, None).await?;
        self.uncertain(
            lane,
            batch,
            FeedbackReasonCode::AdmissionUncertain,
            self.deps.clock.iso_now(),
        )
        .await
    }

    async fn uncertain(
        &self,
        lane: &FeedbackLane,
        batch: &FeedbackBatch,
        reason: FeedbackReasonCode,
        at: String,
    ) -> Result<FeedbackDispatchOutcome> {
        self.move_to(lane, FeedbackLaneState::Uncertain, Some(reason), at)
            .await?;
        let batch_id = batch.batch_id.clone();
        Ok(FeedbackDispatchOutcome::Uncertain { batch_id, reason })
    }

    async fn receipt(
        &self,
        batch: &FeedbackBatch,
        operation_id: Option<String>,
        admission_id: Option<String>,
        run_id: Option<String>,
    ) -> Result<()> {
        let FeedbackDispatcherDeps { lanes, writer, .. } = &*self.deps;
        record_receipt(lanes, writer, &batch.batch_id, operation_id, admission_id, run_id).await
    }

    /// Record what admission answered for `batch` and move the lane on.
    async fn settle(
        &self,
        binding: &FeedbackBinding,
        lane: &FeedbackLane,
        batch: &FeedbackBatch,
        answer: FeedbackAdmissionAnswer,
    ) -> Result<FeedbackDispatchOutcome> {
        let at = self.deps.clock.iso_now();
        let batch_id = batch.batch_id.clone();
        match answer {
            FeedbackAdmissionAnswer::Accepted {
                operation_id,
                admission_id,
                run_id,
            } => {
                self.receipt(
                    batch,
                    Some(operation_id.clone()),
                    Some(admission_id),
                    Some(run_id.clone()),
                )
                .await?;
                self.move_to(lane, FeedbackLaneState::Running, None, at).await?;
                Ok(FeedbackDispatchOutcome::Running {
                    batch_id,
                    operation_id,
                    run_id,
                })
            }
            FeedbackAdmissionAnswer::Pending { operation_id } => {
                self.receipt(batch, operation_id, None, None).await?;
                Ok(FeedbackDispatchOutcome::Pending { batch_id })
            }
            FeedbackAdmissionAnswer::Reconcile {
                operation_id,
                admission_id,
                run_id,
            } => {
                self.receipt(batch, Some(operation_id), Some(admission_id), run_id)
                    .await?;
                self.uncertain(lane, batch, FeedbackReasonCode::AdmissionUncertain, at)
                    .await
            }
            FeedbackAdmissionAnswer::Refused {
                reason: refused,
                operation_id,
                admission_id,
            } => {
                self.receipt(batch, operation_id, admission_id, None).await?;
                let reason = refused.reason();
                match refused {
                    FeedbackAdmissionRefusal::HeadMoved => self.supersede(lane, batch, reason, &at, false).await,
                    FeedbackAdmissionRefusal::PrincipalRevoked => {
                        // Nothing was asked now; an earlier ask under this key may have been
                        // answered. The recovery sweep decides, under a principal that can look.
                        self.deps.host.suspend(binding, reason).await?;
                        self.uncertain(lane, batch, reason, at).await
                    }
                    FeedbackAdmissionRefusal::RetryConflict | FeedbackAdmissionRefusal::AdmissionRefused => {
                        self.move_to(lane, FeedbackLaneState::Held, Some(reason), at).await?;
                        Ok(FeedbackDispatchOutcome::Held { batch_id, reason })
                    }
                }
            }
        }
    }

    /// One pass for a binding: every sealed or dispatched lane of its repository, in turn.
    pub async fn pass(&self, binding: &FeedbackBinding) -> Result<Vec<FeedbackDispatchOutcome>> {
        let mut outcomes = vec![];
        let mut lanes = lanes_of(&self.deps.lanes, &binding.workspace_id, binding.repository_id).await?;
        lanes.retain(is_dispatching);
        for lane in lanes {
            let outcome = self.dispatch(binding, &lane.key).await?;
            let suspended = matches!(outcome, FeedbackDispatchOutcome::Suspended { .. });
            outcomes.push(outcome);
            if suspended {
                break;
            }
        }
        Ok(outcomes)
    }
}

/// Whether the dispatcher has something to do on `lane`.
fn is_dispatching(lane: &FeedbackLane) -> bool {
    matches!(lane.state, FeedbackLaneState::Sealed | FeedbackLaneState::Dispatched)
}

/// The command an intent for `batch` would carry now.
fn intent_command(
    binding: &FeedbackBinding,
    batch: &FeedbackBatch,
    revision: String,
    head_branch: &str,
) -> FeedbackDispatchIntentCommand {
    FeedbackDispatchIntentCommand {
        workflow_id: binding.workflow_id.clone(),
        expected_workflow_revision: revision,
        git_ref: format!("refs/heads/{head_branch}"),
        expected_git_ref_object: batch.head_sha.clone(),
        vars: FeedbackDispatchIntentCommandVars {
            batch_id: batch.batch_id.clone(),
            repository_id: batch.lane.repository_id,
            pr_number: batch.lane.pr_number,
        },
    }
}

/// Record an admission's ids on the batch's intent, once its operation is known.
pub(crate) async fn record_receipt(
    lanes: &FeedbackLaneStore,
    writer: &FeedbackLaneWriter,
    batch_id: &str,
    operation_id: Option<String>,
    admission_id: Option<String>,
    run_id: Option<String>,
) -> Result<()> {
    let Some(operation_id) = operation_id else {
        return Ok(());
    };
    let receipt = FeedbackDispatchIntentReceipt {
        operation_id,
        admission_id,
        run_id,
    };
    lanes.record_receipt(batch_id, receipt, writer).await?;
    Ok(())
}

#[cfg(test)]
mod tests;
