//! The publishing sweep (#453, #454; experimental flag `feedback-triggers`, #1852; design 9.5): walks
//! the lanes in `publishing` (the recovery sweep moved them there when their run ended), publishes
//! each batch's effects through `FeedbackPublication`, and frees the lane only when every effect
//! the batch needs has a settled outcome.
//!
//! - **At most `limit` lanes published per sweep, rotating within one process.** In a stable order
//!   (the lane id) that starts after the last lane the previous sweep handled and wraps around: a
//!   cursor kept in memory by this sweep object. A lane that stays pending or uncertain is not
//!   written to make room (it keeps its state and `updated_at`); it waits for its turn again, so
//!   while the process runs a page full of such lanes cannot keep a later lane from its turn. This
//!   is not durable fairness: the cursor is lost on restart and the rotation begins at the first
//!   lane again. Nor is discovery bounded: every sweep reads the lane store's whole listing.
//! - **Occupied until settled.** A pending or uncertain effect leaves the lane in `publishing`; the
//!   next sweep publishes again, which reconciles by reading, never by sending twice. No timeout
//!   frees it. The effect's own state (and its reason) is in the outbox. An effect left open that
//!   will not settle on its own (an uncertain one, or a push whose resend or authority is refused,
//!   `blocked`) asks for a person: the lane keeps `publishing` and takes that reason
//!   (`feedback_publication_open`), written only when it changes, so Attention lists it (#2152).
//! - **How a batch ends.** Settled, the lane drops its batch and keeps its pending events:
//!   - pushed, or nothing to push from a completed run: free (`idle`, or `accumulating` when
//!     events are waiting);
//!   - a run that failed or was cancelled, with nothing pushed: `held` `run-interrupted`, a hold
//!     the batcher lifts with the next feedback, and the round is given back (#2327);
//!   - a push refused by the remote because the branch moved (`head-moved`): free as well, so the
//!     next batch seals against the new head;
//!   - a push a person stopped (`settled-by-person`): free as well, they have looked at it;
//!   - a push held by a gate or refused for any other reason: `held` with that reason, which the
//!     batcher does not lift by itself unless it is one it checks again (the pull request reasons).
//! - **A person can stop an open effect** (`settle`, `triggers.settleEffect`): only one the lane
//!   already asks a person about, and only after publishing once more could not decide it. The
//!   caller runs it between sweeps, never beside one.
//! - **Nothing guessed.** A run whose end cannot be read, a lane without its batch or intent, a run
//!   id that was never recorded, or a read that failed: the lane stays as it is.
//!
//! Every lane write is a compare-and-swap under the writer's fence; a lane another writer moved is
//! skipped for this sweep.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_base::{Clock, ErrorCode, LocalBoxFuture, OrreryError, Result, json};
use orrery_js::string;
use orrery_model::{
    FeedbackDispatchIntent, FeedbackEffectOutcome, FeedbackLane, FeedbackLaneKey, FeedbackLaneState, FeedbackReasonCode,
};
use orrery_store::{EffectState, FeedbackLaneStore, FeedbackLaneWriter, feedback_lane_id};

use super::publication::{
    FeedbackPublicationResult, FeedbackPublisher, FeedbackRunEnd, FeedbackRunEndStatus, feedback_effect_ids,
};
use crate::batcher::{feedback_round_refunded, write_lane};
use crate::dispatcher::is_stale;

/// Reads how a batch's run (the intent's `receipt.run_id`) ended; `None` when it cannot be read now.
pub type FeedbackRunEndReader =
    Rc<dyn Fn(FeedbackDispatchIntent) -> LocalBoxFuture<'static, Result<Option<FeedbackRunEndStatus>>>>;

#[derive(Clone)]
pub struct FeedbackPublishingDeps {
    pub lanes: Rc<FeedbackLaneStore>,
    pub clock: Rc<dyn Clock>,
    pub writer: FeedbackLaneWriter,
    pub publication: Rc<dyn FeedbackPublisher>,
    pub run_end: FeedbackRunEndReader,
    /// Lanes per sweep. `FEEDBACK_RECOVERY_LIMIT` usually.
    pub limit: usize,
}

#[derive(Clone, Debug)]
pub enum FeedbackPublished {
    Ended,
    Unchanged,
    Skipped,
    /// Effects not yet settled: the lane stays in `publishing`. `reason`: why one is left open for a
    /// person; `marked` when this sweep wrote that reason (or cleared it) on the lane.
    Pending {
        result: FeedbackPublicationResult,
        reason: Option<FeedbackReasonCode>,
        marked: bool,
    },
    Held(FeedbackPublicationResult),
    /// Publishing failed before an outcome (a read that failed): the lane stays, the next sweep
    /// retries.
    Error(OrreryError),
}

#[derive(Clone, Debug)]
pub struct FeedbackPublishingOutcome {
    pub key: FeedbackLaneKey,
    pub kind: FeedbackPublished,
}

/// The lane's state once its batch's publication settled: the hold reason, or none (free).
pub fn feedback_publication_hold(result: &FeedbackPublicationResult) -> Option<FeedbackReasonCode> {
    let push = result.push.as_ref().filter(|push| push.state != EffectState::Success)?;
    let reason = push.outcome.as_ref().and_then(|outcome| outcome.reason());
    let frees = matches!(
        reason,
        Some(FeedbackReasonCode::HeadMoved | FeedbackReasonCode::SettledByPerson)
    );
    if push.state == EffectState::Failed && frees {
        return None;
    }
    reason.or(result.reason).or(Some(FeedbackReasonCode::ProviderRefused))
}

/// The hold for a batch whose run failed or was cancelled and pushed nothing (#2327): the lane is
/// held `run-interrupted`, as the recovery sweep holds a run that was interrupted, so the lane says
/// why and Attention lists it, and the next accepted feedback seals a new batch from the current
/// head (`run-interrupted` is a hold the batcher checks again). `None` when a push was recorded: its
/// own outcome decides (`feedback_publication_hold`).
pub fn feedback_run_not_completed(result: &FeedbackPublicationResult) -> Option<FeedbackReasonCode> {
    result.push.is_none().then_some(FeedbackReasonCode::RunInterrupted)
}

/// Why an unsettled publication asks for a person, or `None` while it may still settle on its own:
/// an effect whose authority or resend is refused (`blocked`, with why), or one whose outcome is
/// uncertain (`effect-uncertain`), which a sweep reconciles by reading but never sends again.
pub fn feedback_publication_open(result: &FeedbackPublicationResult) -> Option<FeedbackReasonCode> {
    let effects = || result.push.iter().chain(&result.comment);
    let uncertain = || {
        effects()
            .any(|effect| effect.state == EffectState::Uncertain)
            .then_some(FeedbackReasonCode::EffectUncertain)
    };
    effects().find_map(|effect| effect.blocked).or_else(uncertain)
}

/// One open effect, as the person asked about it was shown it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeedbackOpenEffect {
    pub effect_id: String,
    /// The reason the lane showed for it.
    pub reason: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeedbackSettledBy {
    /// Stopped as asked.
    Person,
    /// Publishing once more decided it first, and that stands.
    Read,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeedbackSettled {
    pub by: FeedbackSettledBy,
    pub outcome: FeedbackEffectOutcome,
}

pub(crate) fn effect_moved(effect_id: &str, message: String) -> OrreryError {
    OrreryError::new(ErrorCode::RevisionStale, message).with_details(json!({ "effectId": effect_id }))
}

pub struct FeedbackPublishingSweep {
    deps: FeedbackPublishingDeps,
    /// The id of the last lane a sweep handled: the next sweep starts after it.
    cursor: RefCell<Option<String>>,
}

impl FeedbackPublishingSweep {
    pub fn new(deps: FeedbackPublishingDeps) -> Self {
        FeedbackPublishingSweep {
            deps,
            cursor: RefCell::default(),
        }
    }

    /// One sweep of at most `limit` lanes, from where the last one in this process stopped.
    pub async fn sweep(&self) -> Result<Vec<FeedbackPublishingOutcome>> {
        let mut publishing: Vec<_> = self.deps.lanes.list().await?;
        publishing.retain(|lane| lane.state == FeedbackLaneState::Publishing && lane.active_batch_id.is_some());
        let mut publishing: Vec<_> = publishing
            .into_iter()
            .map(|lane| (feedback_lane_id(&lane.key), lane))
            .collect();
        publishing.sort_by(|(a, _), (b, _)| string::compare(a, b));
        let after = self.cursor.borrow().clone();
        let next = |after: String| {
            publishing
                .iter()
                .position(|(id, _)| string::compare(id, &after).is_gt())
        };
        let start = after.and_then(next).unwrap_or_default();
        publishing.rotate_left(start);
        publishing.truncate(self.deps.limit);
        let mut outcomes = Vec::new();
        for (id, lane) in publishing {
            // One lane's failure does not stop the others; its own state is left as it was.
            let kind = match self.publish(&lane).await {
                Ok(kind) => kind,
                Err(error) if is_stale(&error) => FeedbackPublished::Skipped,
                Err(error) => FeedbackPublished::Error(error),
            };
            outcomes.push(FeedbackPublishingOutcome { key: lane.key, kind });
            *self.cursor.borrow_mut() = Some(id);
        }
        Ok(outcomes)
    }

    /// Stop the open effect a person was asked about, so its lane can go on. Refused (`REVISION_STALE`,
    /// nothing written) unless the lane still publishes that effect's batch for the reason they were
    /// shown. The lane is published once more first: if that decides the effect, its outcome stands
    /// and nothing is stopped. A publish that fails (the provider cannot be read) does not keep a
    /// person from stopping it, unless it failed because this writer no longer holds the lane. After
    /// the outcome is durable the lane is published again, which ends it or goes on to the comment;
    /// if that fails, the next sweep does it.
    pub async fn settle(&self, key: &FeedbackLaneKey, effect: &FeedbackOpenEffect) -> Result<FeedbackSettled> {
        let FeedbackPublishingDeps { lanes, publication, .. } = &self.deps;
        let FeedbackOpenEffect { effect_id, reason } = effect;
        let is_open = |lane: &FeedbackLane| {
            let ids = lane.active_batch_id.as_deref().map(feedback_effect_ids);
            lane.state == FeedbackLaneState::Publishing
                && ids.is_some_and(|ids| [ids.push, ids.comment].contains(effect_id))
                && lane.reason.is_some_and(|shown| shown.as_str() == reason)
        };
        let Some(lane) = lanes.get(key).await?.filter(is_open) else {
            let message = format!("effect {effect_id} is no longer open for the reason shown; read the trigger again");
            return Err(effect_moved(effect_id, message));
        };

        match self.publish(&lane).await {
            // Its run cannot be read now, so nothing says what this effect is still waiting for.
            Ok(FeedbackPublished::Unchanged) => {
                let message = format!("the run of effect {effect_id} cannot be read now; try again later");
                return Err(effect_moved(effect_id, message));
            }
            Err(error) if is_stale(&error) => return Err(error),
            Ok(_) | Err(_) => {}
        }

        // An effect that publish just decided keeps its outcome: this only stops an open one.
        let outcome = publication.stop_effect(key, effect_id).await?;
        let same = |now: &FeedbackLane| {
            now.state == FeedbackLaneState::Publishing && now.active_batch_id == lane.active_batch_id
        };
        if let Some(now) = lanes.get(key).await?.filter(same) {
            let _ = self.publish(&now).await;
        }
        let by = if outcome.reason() == Some(FeedbackReasonCode::SettledByPerson) {
            FeedbackSettledBy::Person
        } else {
            FeedbackSettledBy::Read
        };
        Ok(FeedbackSettled { by, outcome })
    }

    async fn write(&self, lane: &FeedbackLane, next: FeedbackLane) -> Result<()> {
        write_lane(&self.deps.lanes, &self.deps.writer, Some(lane), next).await?;
        Ok(())
    }

    async fn publish(&self, lane: &FeedbackLane) -> Result<FeedbackPublished> {
        let lanes = &self.deps.lanes;
        let batch_id = lane.active_batch_id.as_deref().unwrap_or_default();
        let (intent, batch) = tokio::try_join!(lanes.get_intent(batch_id), lanes.get_batch(batch_id))?;
        let run_id = intent
            .as_ref()
            .and_then(|intent| intent.receipt.as_ref()?.run_id.clone())
            .filter(|run_id| !run_id.is_empty());
        let (Some(intent), Some(batch), Some(run_id)) = (intent, batch, run_id) else {
            return Ok(FeedbackPublished::Unchanged);
        };
        let Some(status) = (self.deps.run_end)(intent).await? else {
            return Ok(FeedbackPublished::Unchanged);
        };
        let end = FeedbackRunEnd { batch, run_id, status };
        let result = self.deps.publication.publish(end).await?;
        let updated_at = self.deps.clock.iso_now();
        if !result.complete {
            let reason = feedback_publication_open(&result);
            let marked = reason != lane.reason;
            if marked {
                let next = FeedbackLane {
                    reason,
                    updated_at,
                    ..lane.clone()
                };
                self.write(lane, next).await?;
            }
            return Ok(FeedbackPublished::Pending { result, reason, marked });
        }

        let interrupted = || match status {
            FeedbackRunEndStatus::Completed => None,
            FeedbackRunEndStatus::Failed | FeedbackRunEndStatus::Cancelled | FeedbackRunEndStatus::Interrupted => {
                feedback_run_not_completed(&result)
            }
        };
        let hold = feedback_publication_hold(&result).or_else(interrupted);
        let rounds = if hold == Some(FeedbackReasonCode::RunInterrupted) {
            feedback_round_refunded(lane.rounds)
        } else {
            lane.rounds
        };
        let state = match hold {
            Some(_) => FeedbackLaneState::Held,
            None if lane.pending.is_empty() => FeedbackLaneState::Idle,
            None => FeedbackLaneState::Accumulating,
        };
        let next = FeedbackLane {
            active_batch_id: None,
            reason: hold,
            state,
            rounds,
            updated_at,
            ..lane.clone()
        };
        self.write(lane, next).await?;
        Ok(if hold.is_some() {
            FeedbackPublished::Held(result)
        } else {
            FeedbackPublished::Ended
        })
    }
}

#[cfg(test)]
mod tests;
