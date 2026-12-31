//! The feedback batcher (#452; experimental flag `feedback-triggers`, #1852): moves accepted intake
//! observations into their pull request's lane, and seals a lane's pending events into one
//! immutable batch when the debounce says so and every quota allows it. Design:
//! docs/feedback-triggers.md, "Lane and batch".
//!
//! - **Intake.** The batcher is a named consumer of the intake journal, one per workspace and
//!   binding ([`feedback_batcher_consumer`]), so a cursor never moves past entries it skipped as
//!   another binding's, and a re-enrolled repository starts its own. Accepted events join their
//!   lane's pending list (once: a replay finds them there); an `APPROVED` review from an enrolled
//!   reviewer resets the lane's round count. Lanes are written first, the cursor moved after, so a
//!   crash in between replays into lanes that already hold the events. The cursor moves only
//!   inside the writer's lease guard, after the binding is re-read at the same revision and still
//!   enabled: a worker that lost its lease, or works from a binding that changed, moves nothing.
//! - **Debounce.** A lane seals 60 seconds after its last pending event, and at most 5 minutes
//!   after its first, by the injected clock.
//! - **Quotas.** Before sealing, in order: the round limit (`round-limit`), the batches per pull
//!   request per day (`daily-batch-limit`), and the active batches per repository
//!   (`repository-run-limit`; a lane with a batch sealed, dispatched, running, publishing or
//!   uncertain is active). Over a quota the lane is `held` with that reason and keeps its events; it
//!   is checked again on the next pass. One active batch per lane is structural.
//! - **Profile.** The execution profile is checked before sealing; a changed one suspends the
//!   binding (`profile-changed`) and nothing is sealed.
//! - **Revalidation.** Before sealing, the pull request and the pending events are read again from
//!   the provider (`revalidate`): a pull request that is no longer eligible holds the lane with the
//!   router's reason; events gone at the provider leave the batch; the batch records the head it
//!   was checked against.
//! - **Sealing.** The batch is stored (write-once, id = digest of its content), then the lane moves
//!   to `sealed` naming it. A crash in between seals the same batch again.
//! - **Supersede.** A head that moves before admission returns the batch's events to the front of
//!   the pending list, to seal again against the new head ([`supersede_feedback_batch`]).
//!
//! Every lane write is a compare-and-swap under the dispatcher's fence (`FeedbackLaneStore`).

use std::collections::HashSet;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{Clock, ErrorCode, OrreryError, Result, json};
use orrery_core::util::hash::sha256;
use orrery_js::date;
use orrery_model::{
    FeedbackBatch, FeedbackBatchEvent, FeedbackBinding, FeedbackBindingState, FeedbackEventKind, FeedbackEventState,
    FeedbackLane, FeedbackLaneKey, FeedbackLaneQuota, FeedbackLaneState, FeedbackReasonCode, FeedbackReviewState,
};
use orrery_store::{
    FeedbackBatchContent, FeedbackLaneStore, FeedbackLaneWriter, FileFeedbackBindingStore, IntakeEntry,
    feedback_batch_id,
};

use crate::router::FEEDBACK_ROUTER_RULE_VERSION;

/// The agreed debounce (#1852).
#[derive(Clone, Copy, Debug)]
pub struct FeedbackBatchTiming {
    pub debounce_ms: i64,
    pub max_wait_ms: i64,
}

pub const FEEDBACK_BATCH_TIMING: FeedbackBatchTiming = FeedbackBatchTiming {
    debounce_ms: 60_000,
    max_wait_ms: 5 * 60_000,
};

/// The prefix of every batcher consumer name in the intake journal ([`feedback_batcher_consumer`]).
pub const FEEDBACK_BATCHER_CONSUMER: &str = "batcher";

/// The intake journal consumer for `binding`'s batcher: scoped to its workspace and binding id, so
/// no two bindings (another workspace's, or one enrolled again) ever share a cursor.
pub fn feedback_batcher_consumer(binding: &FeedbackBinding) -> String {
    let scope = sha256(&format!("{}\0{}", binding.workspace_id, binding.binding_id));
    format!("{FEEDBACK_BATCHER_CONSUMER}:{}", &scope[..32])
}

/// Lane states that hold a batch: each counts against the repository's active batches.
fn is_active(state: FeedbackLaneState) -> bool {
    match state {
        FeedbackLaneState::Sealed
        | FeedbackLaneState::Dispatched
        | FeedbackLaneState::Running
        | FeedbackLaneState::Publishing
        | FeedbackLaneState::Uncertain => true,
        FeedbackLaneState::Idle | FeedbackLaneState::Accumulating | FeedbackLaneState::Held => false,
    }
}

/// Held reasons a later pass checks again by itself: the quotas, and a pull request that was not
/// eligible when last read. Any other hold (a publisher gate, say) waits for whoever set it.
fn is_rechecked(hold: FeedbackReasonCode) -> bool {
    matches!(
        hold,
        FeedbackReasonCode::RoundLimit
            | FeedbackReasonCode::DailyBatchLimit
            | FeedbackReasonCode::RepositoryRunLimit
            | FeedbackReasonCode::PrNotOpen
            | FeedbackReasonCode::PrDraft
            | FeedbackReasonCode::PrFork
            | FeedbackReasonCode::PrDefaultBranch
            | FeedbackReasonCode::PrProtectedBranch
            | FeedbackReasonCode::PrOptOutLabel
            // The batch's run was interrupted and ended: the next batch starts from the current head.
            | FeedbackReasonCode::RunInterrupted
    )
}

/// The narrow part of the intake journal the batcher reads.
#[async_trait(?Send)]
pub trait FeedbackIntakeSource {
    async fn pending(&self, repository_id: i64, consumer: &str) -> Result<Vec<IntakeEntry>>;
    async fn advance(&self, repository_id: i64, consumer: &str, seq: i64) -> Result<()>;
}

/// The bindings as they stand.
#[async_trait(?Send)]
pub trait FeedbackBindings {
    async fn get(&self, binding_id: &str) -> Result<Option<FeedbackBinding>>;
}

#[async_trait(?Send)]
impl FeedbackBindings for FileFeedbackBindingStore {
    async fn get(&self, binding_id: &str) -> Result<Option<FeedbackBinding>> {
        self.get(binding_id).await
    }
}

/// The provider's current answer for a lane's pull request and pending events.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FeedbackRevalidation {
    Ineligible(FeedbackReasonCode),
    Eligible {
        /// The pull request's head now.
        head_sha: String,
        /// The pending events still current, in order, at most one per `(kind, native_id)`.
        events: Vec<FeedbackBatchEvent>,
    },
}

/// What the batcher asks of the daemon around it.
#[async_trait(?Send)]
pub trait FeedbackBatcherHost {
    /// Read the pull request and the pending events again, from the provider.
    async fn revalidate(
        &self,
        binding: &FeedbackBinding,
        key: &FeedbackLaneKey,
        pending: &[String],
    ) -> Result<FeedbackRevalidation>;
    /// Whether the binding's profile digest is still current.
    async fn profile_current(&self, binding: &FeedbackBinding) -> Result<bool>;
    /// Suspend the binding: it fails closed until a person acts.
    async fn suspend(&self, binding: &FeedbackBinding, reason: FeedbackReasonCode) -> Result<()>;
}

#[derive(Clone)]
pub struct FeedbackBatcherDeps {
    pub lanes: Rc<FeedbackLaneStore>,
    pub intake: Rc<dyn FeedbackIntakeSource>,
    /// The batcher re-reads its binding here before it moves a cursor or seals.
    pub bindings: Rc<dyn FeedbackBindings>,
    pub clock: Rc<dyn Clock>,
    pub writer: FeedbackLaneWriter,
    pub host: Rc<dyn FeedbackBatcherHost>,
}

/// The UTC day of a time as `toISOString()` writes it.
fn day_of(at: &str) -> &str {
    at.get(..10).unwrap_or(at)
}

fn empty_lane(key: FeedbackLaneKey, at: &str) -> FeedbackLane {
    FeedbackLane {
        key,
        generation: 0,
        fence: 0,
        state: FeedbackLaneState::Idle,
        reason: None,
        active_batch_id: None,
        last_sequence: 0,
        pending: vec![],
        pending_first_at: None,
        pending_last_at: None,
        rounds: 0,
        quota: FeedbackLaneQuota {
            day: day_of(at).to_owned(),
            batches: 0,
        },
        updated_at: at.to_owned(),
    }
}

/// `lane` with `event_id` pending, or `None` when it already is (nothing to write).
pub fn accept_into_lane(lane: &FeedbackLane, event_id: &str, at: &str) -> Option<FeedbackLane> {
    if lane.pending.iter().any(|pending| pending == event_id) {
        return None;
    }
    let mut next = lane.clone();
    if next.state == FeedbackLaneState::Idle {
        next.state = FeedbackLaneState::Accumulating;
    }
    next.pending.push(event_id.to_owned());
    next.pending_first_at.get_or_insert_with(|| at.to_owned());
    next.pending_last_at = Some(at.to_owned());
    Some(next)
}

/// Whether `lane`'s pending events are due to seal at `now`.
pub fn feedback_lane_due(lane: &FeedbackLane, now: i64, timing: FeedbackBatchTiming) -> bool {
    let waited = |since: &Option<String>, bound: i64| {
        let since = since.as_deref().and_then(date::parse);
        since.is_some_and(|since| now - since >= bound)
    };
    !lane.pending.is_empty()
        && lane.pending_first_at.is_some()
        && lane.pending_last_at.is_some()
        && (waited(&lane.pending_last_at, timing.debounce_ms) || waited(&lane.pending_first_at, timing.max_wait_ms))
}

/// `lane` after its batch was superseded before any run: the head moved before admission,
/// admission refused finally because it had (`GIT_REF_MOVED`), or its key was fenced.
pub fn supersede_feedback_batch(lane: &FeedbackLane, batch: &FeedbackBatch, at: &str) -> Result<FeedbackLane> {
    // The states whose batch may still be superseded, when it is known that no run exists for it.
    let supersedable = matches!(
        lane.state,
        FeedbackLaneState::Sealed | FeedbackLaneState::Dispatched | FeedbackLaneState::Uncertain
    );
    if !supersedable || lane.active_batch_id.as_ref() != Some(&batch.batch_id) {
        let message = "only the lane's batch that never ran can be superseded";
        return Err(OrreryError::plain(message));
    }
    let mut next = lane.clone();
    next.state = FeedbackLaneState::Accumulating;
    next.active_batch_id = None;
    next.reason = None;
    let returned = batch.events.iter().map(|event| event.event_id.clone());
    let mut pending: Vec<String> = returned.filter(|id| !lane.pending.contains(id)).collect();
    pending.append(&mut next.pending);
    next.pending = pending;
    next.pending_first_at.get_or_insert_with(|| at.to_owned());
    next.pending_last_at.get_or_insert_with(|| at.to_owned());
    // It never ran: it is not a round, and it does not count against the day.
    next.rounds = feedback_round_refunded(lane.rounds);
    if lane.quota.day == day_of(&batch.sealed_at) {
        next.quota.batches = (lane.quota.batches - 1).max(0);
    }
    at.clone_into(&mut next.updated_at);
    Ok(next)
}

/// A round given back (#2327): a batch whose run ended without publishing anything did not push to
/// the pull request, so it is not a round of the loop the round limit bounds. It still counts
/// against the day's batches, which bound how often a failing run is tried.
pub fn feedback_round_refunded(rounds: i64) -> i64 {
    (rounds - 1).max(0)
}

/// Write `next` over `lane` (read at its generation), under the writer's fence.
pub(crate) async fn write_lane(
    lanes: &FeedbackLaneStore,
    writer: &FeedbackLaneWriter,
    lane: Option<&FeedbackLane>,
    next: FeedbackLane,
) -> Result<FeedbackLane> {
    let next = FeedbackLane {
        generation: lane.map_or(0, |lane| lane.generation + 1),
        fence: writer.fence,
        ..next
    };
    lanes.write(next, lane.map(|lane| lane.generation), writer).await
}

/// The lanes of `binding`'s repository in its workspace.
pub(crate) async fn lanes_of(
    lanes: &FeedbackLaneStore,
    workspace_id: &str,
    repository_id: i64,
) -> Result<Vec<FeedbackLane>> {
    let mut lanes = lanes.list().await?;
    lanes.retain(|lane| lane.key.workspace_id == workspace_id && lane.key.repository_id == repository_id);
    Ok(lanes)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FeedbackSealOutcome {
    Sealed(Box<FeedbackBatch>),
    Held(FeedbackReasonCode),
    Emptied,
    Suspended,
    Waiting,
}

/// What one pull request's new entries do to its lane.
#[derive(Default)]
struct Touched {
    accept: Vec<String>,
    approved: bool,
}

pub struct FeedbackBatcher {
    deps: FeedbackBatcherDeps,
}

impl FeedbackBatcher {
    pub fn new(deps: FeedbackBatcherDeps) -> Self {
        FeedbackBatcher { deps }
    }

    async fn write(&self, lane: Option<&FeedbackLane>, next: FeedbackLane) -> Result<FeedbackLane> {
        write_lane(&self.deps.lanes, &self.deps.writer, lane, next).await
    }

    /// Whether `binding` is still the stored binding, at the same revision, and enabled.
    async fn current(&self, binding: &FeedbackBinding) -> Result<bool> {
        let now = self.deps.bindings.get(&binding.binding_id).await?;
        Ok(now.is_some_and(|now| {
            now.binding_id == binding.binding_id
                && now.revision == binding.revision
                && now.state == FeedbackBindingState::Enabled
        }))
    }

    /// Move the binding's new intake observations into lanes; returns the lanes touched.
    pub async fn intake(&self, binding: &FeedbackBinding) -> Result<Vec<FeedbackLaneKey>> {
        // The cursor carries no fence of its own: only the lease guard can stop a worker that lost
        // its lease from moving it, so without one nothing is consumed.
        if self.deps.writer.guard.is_none() {
            let message = "the batcher moves the intake cursor only under its lease guard";
            return Err(OrreryError::new(ErrorCode::ConfigInvalid, message));
        }
        if !self.current(binding).await? {
            return Ok(vec![]);
        }
        let consumer = feedback_batcher_consumer(binding);
        let entries = self.deps.intake.pending(binding.repository_id, &consumer).await?;
        let Some(last) = entries.last().map(|entry| entry.seq) else {
            return Ok(vec![]);
        };
        let at = self.deps.clock.iso_now();
        let enrolled: HashSet<i64> = binding.reviewers.iter().map(|reviewer| reviewer.id).collect();
        let mut touched: IndexMap<i64, Touched> = IndexMap::new();
        for IntakeEntry { event, .. } in entries {
            if event.source.repository_id != binding.repository_id || event.source.binding_id != binding.binding_id {
                continue;
            }
            let approval = event.kind == FeedbackEventKind::Review
                && event.review_state == Some(FeedbackReviewState::Approved)
                && enrolled.contains(&event.actor.id);
            if event.state == FeedbackEventState::Accepted {
                let entry = touched.entry(event.subject.pr_number).or_default();
                entry.accept.push(event.event_id);
            } else if approval {
                touched.entry(event.subject.pr_number).or_default().approved = true;
            }
        }
        let mut keys = vec![];
        for (pr_number, Touched { accept, approved }) in touched {
            let key = FeedbackLaneKey {
                workspace_id: binding.workspace_id.clone(),
                repository_id: binding.repository_id,
                pr_number,
            };
            let lane = self.deps.lanes.get(&key).await?;
            let mut changed = lane.is_none();
            let mut next = lane.clone().unwrap_or_else(|| empty_lane(key.clone(), &at));
            for event_id in accept {
                if let Some(accepted) = accept_into_lane(&next, &event_id, &at) {
                    (next, changed) = (accepted, true);
                }
            }
            if approved && next.rounds > 0 {
                next.rounds = 0;
                // An approval ends a round-limit hold.
                if next.state == FeedbackLaneState::Held && next.reason == Some(FeedbackReasonCode::RoundLimit) {
                    next = unheld(next);
                }
                changed = true;
            }
            if changed {
                at.clone_into(&mut next.updated_at);
                self.write(lane.as_ref(), next).await?;
            }
            keys.push(key);
        }
        // Under the lease guard, which refuses a worker that no longer holds the lease, and only
        // while the binding is still the one these entries were read for.
        let moved = self.deps.writer.run(async || {
            if !self.current(binding).await? {
                let message = format!("binding {} changed; the intake cursor stays", binding.binding_id);
                return Err(OrreryError::new(ErrorCode::RevisionStale, message)
                    .with_details(json!({ "reason": "binding-not-current" })));
            }
            self.deps.intake.advance(binding.repository_id, &consumer, last).await
        });
        moved.await?;
        Ok(keys)
    }

    /// Seal `key`'s pending events if they are due and every quota allows it.
    pub async fn seal(&self, binding: &FeedbackBinding, key: &FeedbackLaneKey) -> Result<FeedbackSealOutcome> {
        let FeedbackBatcherDeps { lanes, clock, host, .. } = &self.deps;
        let Some(lane) = lanes.get(key).await? else {
            return Ok(FeedbackSealOutcome::Waiting);
        };
        if binding.state != FeedbackBindingState::Enabled || !self.current(binding).await? {
            return Ok(FeedbackSealOutcome::Waiting);
        }
        let open = match lane.state {
            FeedbackLaneState::Accumulating => true,
            FeedbackLaneState::Held => lane.reason.is_some_and(is_rechecked),
            _ => false,
        };
        let sealable = lane.active_batch_id.is_none() && open;
        if !sealable || !feedback_lane_due(&lane, clock.now(), FEEDBACK_BATCH_TIMING) {
            return Ok(FeedbackSealOutcome::Waiting);
        }
        let at = clock.iso_now();
        let quota = if lane.quota.day == day_of(&at) {
            lane.quota.clone()
        } else {
            FeedbackLaneQuota {
                day: day_of(&at).to_owned(),
                batches: 0,
            }
        };
        let hold = async |reason: FeedbackReasonCode| {
            if lane.state != FeedbackLaneState::Held || lane.reason != Some(reason) {
                let held = FeedbackLane {
                    state: FeedbackLaneState::Held,
                    reason: Some(reason),
                    quota: quota.clone(),
                    updated_at: at.clone(),
                    ..lane.clone()
                };
                self.write(Some(&lane), held).await?;
            }
            Ok(FeedbackSealOutcome::Held(reason))
        };

        if lane.rounds >= binding.limits.rounds {
            return hold(FeedbackReasonCode::RoundLimit).await;
        }
        if quota.batches >= binding.limits.batches_per_pr_per_day {
            return hold(FeedbackReasonCode::DailyBatchLimit).await;
        }
        let siblings = lanes_of(lanes, &key.workspace_id, key.repository_id).await?;
        let active = siblings
            .iter()
            .filter(|other| other.key.pr_number != key.pr_number && is_active(other.state));
        if active.count() as i64 >= binding.limits.runs_per_repository {
            return hold(FeedbackReasonCode::RepositoryRunLimit).await;
        }

        if !host.profile_current(binding).await? {
            host.suspend(binding, FeedbackReasonCode::ProfileChanged).await?;
            return Ok(FeedbackSealOutcome::Suspended);
        }

        let (head_sha, events) = match host.revalidate(binding, key, &lane.pending).await? {
            FeedbackRevalidation::Ineligible(reason) => return hold(reason).await,
            FeedbackRevalidation::Eligible { head_sha, events } => (head_sha, events),
        };
        // The lane with nothing pending any more.
        let emptied = FeedbackLane {
            reason: None,
            pending: vec![],
            pending_first_at: None,
            pending_last_at: None,
            updated_at: at.clone(),
            ..lane.clone()
        };
        if events.is_empty() {
            let idle = FeedbackLane {
                state: FeedbackLaneState::Idle,
                quota,
                ..emptied
            };
            self.write(Some(&lane), idle).await?;
            return Ok(FeedbackSealOutcome::Emptied);
        }
        let mut batch = FeedbackBatch {
            batch_id: String::new(),
            lane: key.clone(),
            sequence: lane.last_sequence + 1,
            head_sha,
            binding_id: binding.binding_id.clone(),
            binding_revision: binding.revision,
            profile_digest: binding.profile_digest.clone(),
            rule_version: FEEDBACK_ROUTER_RULE_VERSION,
            events,
            sealed_at: at.clone(),
        };
        batch.batch_id = feedback_batch_id(&FeedbackBatchContent::of(&batch));
        let batch = lanes.put_batch(batch, &self.deps.writer).await?;
        let sealed = FeedbackLane {
            state: FeedbackLaneState::Sealed,
            active_batch_id: Some(batch.batch_id.clone()),
            last_sequence: batch.sequence,
            rounds: lane.rounds + 1,
            quota: FeedbackLaneQuota {
                batches: quota.batches + 1,
                ..quota
            },
            ..emptied
        };
        self.write(Some(&lane), sealed).await?;
        Ok(FeedbackSealOutcome::Sealed(Box::new(batch)))
    }

    /// One pass for a binding: intake, then every lane of its repository that may seal.
    pub async fn pass(&self, binding: &FeedbackBinding) -> Result<Vec<FeedbackSealOutcome>> {
        if binding.state != FeedbackBindingState::Enabled {
            return Ok(vec![]);
        }
        self.intake(binding).await?;
        let mut outcomes = vec![];
        for lane in lanes_of(&self.deps.lanes, &binding.workspace_id, binding.repository_id).await? {
            let outcome = self.seal(binding, &lane.key).await?;
            let suspended = outcome == FeedbackSealOutcome::Suspended;
            outcomes.push(outcome);
            if suspended {
                break;
            }
        }
        Ok(outcomes)
    }
}

/// A held lane released: back to accumulating, or idle with nothing pending.
fn unheld(lane: FeedbackLane) -> FeedbackLane {
    let state = if lane.pending.is_empty() {
        FeedbackLaneState::Idle
    } else {
        FeedbackLaneState::Accumulating
    };
    FeedbackLane {
        state,
        reason: None,
        ..lane
    }
}

#[cfg(test)]
mod tests;
