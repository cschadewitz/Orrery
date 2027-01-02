//! `triggers.setEnabled` (#1852, protocol 2.81; experimental flag `feedback-triggers`): a person pauses
//! or resumes an enrolled repository from the app, as `orrery triggers disable` and `enable` do.
//!
//! - **At the revision the caller read.** The change is one compare-and-swap in the binding store at
//!   `params.revision`, under the CLI's rules (`setFeedbackBindingEnabled`): disabling stops intake
//!   and new admissions and leaves running work alone, an enrolling binding is refused, and so is
//!   any change to a suspended one (below). A binding that moved since the caller read it is
//!   refused with `REVISION_STALE` and nothing is written or cancelled, so a retry of an old request
//!   can never act on what a later revision admitted. Asking for the state the binding is already
//!   in, at its current revision, writes nothing.
//! - **A suspension is not a preference (#1994).** A suspended binding is waiting on its remediation
//!   (`orrery triggers enroll --update` re-verifies a changed profile). Pausing it would replace the
//!   suspension and its reason with `disabled`, and a later resume would skip the re-verification,
//!   so both directions are refused and the binding is left exactly as it was. It admits nothing
//!   while suspended in any case.
//! - **Cancel binds to the pause and the runs it held.** `cancel` (with `enabled: false` only) is
//!   refused before anything is written unless the daemon can both list and cancel a binding's runs.
//!   After the pause is durable at revision R, the runs the binding's lanes hold are read once: only
//!   runs a dispatch intent of this binding recorded, for a batch sealed at or before the revision the
//!   caller read. Then the binding is read again (the fence): unless it is still paused at R, nothing
//!   is cancelled and `REVISION_STALE` says so, because a resume may have admitted work the snapshot
//!   cannot tell apart. Otherwise exactly that snapshot is cancelled, as the binding's trigger
//!   principal, and never anything read later: a resume that lands while the cancel is in flight
//!   cannot have its new runs cancelled. A cancel that fails leaves the pause in place.
//!
//! `triggers.settleEffect` (#454, protocol 2.180) stops one push or comment left open for a person, for
//! the reason they were shown. The source runs it as the lanes' only writer: it reads that effect from
//! the provider once more first, never sending it, and an effect that read decides keeps that outcome.
//! It may wait for a cycle in progress, so the caller's `triggers.manage` is asked again, on the
//! credential as it stands then, when its turn comes, after the read and as the stop is
//! written (`FeedbackAuthorize`). What the read proved stays recorded even if the caller is then refused.
//! Works on a paused or suspended binding too.
//!
//! Experimental, not a certified guard: an admission in flight when the pause lands (a lane still
//! `dispatched`) holds no run yet, so it is not in the snapshot; its run is admitted only if the
//! dispatcher re-checks the binding, which is the dispatch workstream's rule, not this method's.

use std::rc::Rc;

use async_trait::async_trait;
use indexmap::{IndexMap, IndexSet};
use orrery_base::{ErrorCode, LocalBoxFuture, OrreryError, Result, json};
use orrery_model::{FeedbackBinding, FeedbackBindingState, FeedbackEffectOutcome, FeedbackEffectOutcomeKind};
use orrery_protocol::generated::triggers::{
    TriggersSetEnabledParams, TriggersSetEnabledResult, TriggersSetEnabledResultNotCancelled,
    TriggersSettleEffectParams, TriggersSettleEffectResult, TriggersSettleEffectResultKind,
    TriggersSettleEffectResultOutcome, TriggersSettleEffectResultSettledBy,
};
use orrery_store::FileFeedbackBindingStore;

use crate::publish::publication::{FeedbackAuthorize, FeedbackOpenEffect, FeedbackSettled, FeedbackSettledBy};
use crate::triggers_model::trigger_not_found;

#[cfg(test)]
mod tests;

/// A run a cancel could not stop, with why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TriggerNotCancelled {
    pub run_id: String,
    pub reason: String,
}

/// The outcome of cancelling a binding's running work.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TriggerCancelOutcome {
    pub cancelled: Vec<String>,
    pub not_cancelled: Vec<TriggerNotCancelled>,
}

/// A run a lane of the binding holds, as the batch's dispatch intent recorded it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TriggerHeldRun {
    pub run_id: String,
    pub binding_id: String,
    pub batch_id: String,
    /// The binding revision the batch was sealed under (`FeedbackBatch::binding_revision`).
    pub binding_revision: i64,
}

/// The runs the binding's lanes hold now: each lane's active batch whose dispatch intent recorded
/// an admitted run. Reads only.
pub type HeldRuns = Rc<dyn Fn(FeedbackBinding) -> LocalBoxFuture<'static, Result<Vec<TriggerHeldRun>>>>;

/// Cancel exactly these runs, as the binding's trigger principal, and no other run.
pub type CancelRuns = Rc<dyn Fn(FeedbackBinding, Vec<String>) -> LocalBoxFuture<'static, Result<TriggerCancelOutcome>>>;

/// Stop the open effect of the binding, or say what a last read decided. Refuses with `REVISION_STALE`
/// when it is not open for the reason any more, and with what `FeedbackAuthorize` fails with when the caller
/// may not do this any more, by the time the stop is written.
pub type SettleEffect = Rc<
    dyn Fn(FeedbackBinding, FeedbackOpenEffect, FeedbackAuthorize) -> LocalBoxFuture<'static, Result<FeedbackSettled>>,
>;

/// What a binding becomes, or why it may not.
pub type BindingChange = Box<dyn FnOnce(FeedbackBinding) -> Result<FeedbackBinding>>;

/// The two calls of the binding store that a control makes.
#[async_trait(?Send)]
pub trait TriggerBindings {
    async fn get(&self, binding_id: &str) -> Result<Option<FeedbackBinding>>;
    /// Replace the binding at `expected_revision` with what `change` makes of it, at the next revision.
    async fn update(&self, binding_id: &str, expected_revision: i64, change: BindingChange) -> Result<FeedbackBinding>;
}

#[async_trait(?Send)]
impl TriggerBindings for FileFeedbackBindingStore {
    async fn get(&self, binding_id: &str) -> Result<Option<FeedbackBinding>> {
        self.get(binding_id).await
    }

    async fn update(&self, binding_id: &str, expected_revision: i64, change: BindingChange) -> Result<FeedbackBinding> {
        self.try_update(binding_id, expected_revision, change).await
    }
}

#[derive(Clone)]
pub struct TriggersControlSource {
    pub bindings: Rc<dyn TriggerBindings>,
    /// Absent: `cancel` is refused.
    pub held_runs: Option<HeldRuns>,
    /// Absent: `cancel` is refused.
    pub cancel_runs: Option<CancelRuns>,
    /// Absent: `triggers.settleEffect` is not offered.
    pub settle_effect: Option<SettleEffect>,
}

pub struct TriggersControl {
    source: TriggersControlSource,
}

fn stale(message: String, binding: Option<&FeedbackBinding>, binding_id: &str) -> OrreryError {
    let mut details = json!({ "bindingId": binding_id });
    if let Some(binding) = binding {
        details["revision"] = binding.revision.into();
        details["state"] = binding.state.as_str().into();
    }
    OrreryError::new(ErrorCode::RevisionStale, message).with_details(details)
}

/// The CLI's enable and disable rules (`setFeedbackBindingEnabled`): why `current` may not be paused
/// or resumed.
fn check_transition(current: &FeedbackBinding, enabled: bool) -> Result<()> {
    let binding_id = &current.binding_id;
    let message = match current.state {
        FeedbackBindingState::Enrolling => {
            let instead = if enabled {
                "it is enabled once the baseline is taken"
            } else {
                "unenroll it instead"
            };
            format!("{binding_id} is still enrolling (its baseline is not complete); {instead}")
        }
        FeedbackBindingState::Suspended => {
            let reason = current.reason.map_or("unknown reason", |reason| reason.as_str());
            format!(
                "{binding_id} is suspended ({reason}) and stays so until it is remediated; re-verify it with orrery \
                 triggers enroll --update {binding_id}"
            )
        }
        FeedbackBindingState::Enabled | FeedbackBindingState::Disabled => return Ok(()),
    };
    Err(OrreryError::new(ErrorCode::ConfigInvalid, message).with_details(json!({
        "bindingId": binding_id,
        "revision": current.revision,
        "state": current.state.as_str(),
    })))
}

impl TriggersControl {
    pub fn new(source: TriggersControlSource) -> Self {
        TriggersControl { source }
    }

    pub fn can_settle(&self) -> bool {
        self.source.settle_effect.is_some()
    }

    pub async fn settle_effect(
        &self,
        params: &TriggersSettleEffectParams,
        authorize: FeedbackAuthorize,
    ) -> Result<TriggersSettleEffectResult> {
        let (binding_id, effect_id) = (&params.binding_id, &params.effect_id);
        let Some(settle) = &self.source.settle_effect else {
            let message = "this daemon cannot settle a trigger's effect";
            return Err(
                OrreryError::new(ErrorCode::NotSupported, message).with_details(json!({ "bindingId": binding_id }))
            );
        };
        let Some(binding) = self.source.bindings.get(binding_id).await? else {
            return Err(trigger_not_found(binding_id));
        };
        let effect = FeedbackOpenEffect {
            effect_id: effect_id.clone(),
            reason: params.reason.clone(),
        };
        let FeedbackSettled { by, outcome } = settle(binding, effect, authorize).await?;
        let ended = match outcome.outcome() {
            FeedbackEffectOutcomeKind::Success => TriggersSettleEffectResultOutcome::Success,
            FeedbackEffectOutcomeKind::Failed => TriggersSettleEffectResultOutcome::Failed,
            FeedbackEffectOutcomeKind::Held => TriggersSettleEffectResultOutcome::Held,
            FeedbackEffectOutcomeKind::Uncertain => {
                let message = format!("effect {effect_id} is still open; read the trigger again");
                return Err(stale(message, None, binding_id));
            }
        };
        Ok(TriggersSettleEffectResult {
            binding_id: binding_id.clone(),
            effect_id: effect_id.clone(),
            settled_by: match by {
                FeedbackSettledBy::Person => TriggersSettleEffectResultSettledBy::Person,
                FeedbackSettledBy::Read => TriggersSettleEffectResultSettledBy::Read,
            },
            kind: match outcome {
                FeedbackEffectOutcome::Push(_) => TriggersSettleEffectResultKind::Push,
                FeedbackEffectOutcome::Comment(_) => TriggersSettleEffectResultKind::Comment,
            },
            outcome: ended,
            reason: outcome.reason().map(|reason| reason.as_str().to_owned()),
        })
    }

    pub async fn set_enabled(&self, params: &TriggersSetEnabledParams) -> Result<TriggersSetEnabledResult> {
        let binding_id = &params.binding_id;
        let bindings = &self.source.bindings;
        let cancelling = if params.cancel.unwrap_or(false) {
            let (Some(held_runs), Some(cancel_runs)) = (&self.source.held_runs, &self.source.cancel_runs) else {
                let message = "this daemon cannot cancel a trigger's runs; pause without cancel";
                return Err(
                    OrreryError::new(ErrorCode::NotSupported, message).with_details(json!({ "bindingId": binding_id }))
                );
            };
            Some((held_runs, cancel_runs))
        } else {
            None
        };
        let Some(current) = bindings.get(binding_id).await? else {
            return Err(trigger_not_found(binding_id));
        };
        if current.revision != params.revision {
            let (at, read) = (current.revision, params.revision);
            let message = format!("{binding_id} is at revision {at}, not {read}; read it again");
            return Err(stale(message, Some(&current), binding_id));
        }
        let target = if params.enabled {
            FeedbackBindingState::Enabled
        } else {
            FeedbackBindingState::Disabled
        };
        // The rules first: a suspended binding answers as suspended, never as paused.
        check_transition(&current, params.enabled)?;
        let binding = if current.state == target {
            current
        } else {
            // The rules again on what the store holds under its lock: the file may have been edited by
            // hand since.
            let enabled = params.enabled;
            let change = move |at: FeedbackBinding| {
                check_transition(&at, enabled)?;
                Ok(FeedbackBinding {
                    state: target,
                    reason: None,
                    ..at
                })
            };
            bindings.update(binding_id, params.revision, Box::new(change)).await?
        };

        let outcome = match cancelling {
            Some((held_runs, cancel_runs)) => {
                let held = held_runs(binding.clone()).await?;
                let snapshot = snapshot_of(held, binding_id, params.revision);
                self.fence(&binding).await?;
                if snapshot.is_empty() {
                    TriggerCancelOutcome::default()
                } else {
                    let asked = snapshot.iter().cloned().collect();
                    settled(snapshot, cancel_runs(binding.clone(), asked).await?)
                }
            }
            None => TriggerCancelOutcome::default(),
        };
        let not_cancelled = outcome.not_cancelled.into_iter();
        Ok(TriggersSetEnabledResult {
            reason: binding.reason.map(|reason| reason.as_str().to_owned()),
            binding_id: binding.binding_id,
            revision: binding.revision,
            state: binding.state,
            cancelled: outcome.cancelled,
            not_cancelled: not_cancelled
                .map(|TriggerNotCancelled { run_id, reason }| TriggersSetEnabledResultNotCancelled { run_id, reason })
                .collect(),
        })
    }

    /// The fence: the snapshot is the pause's only while the binding is still paused at its revision.
    async fn fence(&self, paused: &FeedbackBinding) -> Result<()> {
        let binding_id = &paused.binding_id;
        let now = self.source.bindings.get(binding_id).await?;
        let still =
            |now: &FeedbackBinding| now.revision == paused.revision && now.state == FeedbackBindingState::Disabled;
        if now.as_ref().is_some_and(still) {
            return Ok(());
        }
        let message = format!(
            "{binding_id} changed while its runs were being read; it was paused at revision {} and nothing was \
             cancelled; read it again",
            paused.revision
        );
        Err(stale(message, now.as_ref(), binding_id))
    }
}

/// The runs a pause of `binding_id` read at `revision` may cancel, each once.
fn snapshot_of(held: Vec<TriggerHeldRun>, binding_id: &str, revision: i64) -> IndexSet<String> {
    held.into_iter()
        .filter(|run| run.binding_id == binding_id && run.binding_revision <= revision)
        .map(|run| run.run_id)
        .collect()
}

/// Only what was asked, and a run the canceller did not answer for is not cancelled.
fn settled(snapshot: IndexSet<String>, answered: TriggerCancelOutcome) -> TriggerCancelOutcome {
    let stopped: IndexSet<String> = answered.cancelled.into_iter().collect();
    let mut refused: IndexMap<String, String> = answered
        .not_cancelled
        .into_iter()
        .map(|refusal| (refusal.run_id, refusal.reason))
        .collect();
    let mut outcome = TriggerCancelOutcome::default();
    for run_id in snapshot {
        if stopped.contains(&run_id) {
            outcome.cancelled.push(run_id);
        } else {
            let reason = refused.swap_remove(&run_id);
            let reason = reason.unwrap_or_else(|| "not-answered".to_owned());
            outcome.not_cancelled.push(TriggerNotCancelled { run_id, reason });
        }
    }
    outcome
}
