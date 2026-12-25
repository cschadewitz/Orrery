//! Feedback triggers' daemon reads (#1852, protocol 2.79; experimental flag `feedback-triggers`).
//!
//! `triggers.list` and `triggers.get` are answered from a `TriggersReadSource`: a read-only view of
//! the binding store, the lane store, the effect outbox, the intake journal's counts and the
//! poller's health record. The source has no method that writes, and this model calls nothing
//! else, so a read cannot advance a cursor, repair a projection or touch a lease; a store that
//! implements the source opens its files for reading only. Constructed only when the source is, so
//! without it the methods are not in the table and answer as unknown methods do.
//!
//! Every answer is bounded on the wire, whatever the stores hold: a `triggers.list` page stops at
//! `limit` bindings or `TRIGGERS_RESULT_MAX_BYTES`, a `triggers.get` page at `laneLimit` lanes or the
//! same bytes, and each list inside a view is capped by count and bytes with the rest counted
//! (`within`). A page always holds at least one row when any is left: one binding or one lane is
//! bounded far below the budget by those caps, and a row that somehow is not is refused, never cut.
//!
//! What a view leaves out, on purpose: reviewer prose (it lives only in protected payloads, which
//! this model never opens), the secret ids and command vectors of a binding, and anything a token
//! could be recovered from. Ids, logins for display, object ids, digests, counts and reason codes.

use std::cmp::Reverse;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_auth::ChangeFeed;
use orrery_base::{Clock, ErrorCode, Json, OrreryError, Result, Subscription, json, system_clock};
use orrery_js::{json as js, string};
use orrery_model::{
    FeedbackBatch, FeedbackBinding, FeedbackDispatchIntent, FeedbackEffectIntent, FeedbackEffectOutcome, FeedbackLane,
    FeedbackLaneKey, FeedbackLaneState, FeedbackLimits, FeedbackReasonCode,
};
use orrery_protocol::generated::runs::{RunSummaryView, RunSummaryViewTrigger};
use orrery_protocol::generated::subscriptions::{NotificationMethod, TriggersChangedParamsKind};
use orrery_protocol::generated::triggers::{
    TRIGGER_BATCH_EFFECTS_MAX, TRIGGER_BATCH_EVENTS_MAX, TRIGGER_LANE_BATCHES_MAX, TRIGGER_LANES_LIMIT_DEFAULT,
    TRIGGER_LIST_FIELD_MAX_BYTES, TRIGGER_PROTECTED_BRANCHES_MAX, TRIGGER_REVIEWERS_MAX, TRIGGERS_LIST_LIMIT_DEFAULT,
    TRIGGERS_RESULT_MAX_BYTES, TriggerBatchView, TriggerBatchViewDispatch, TriggerBatchViewEvents, TriggerDetailView,
    TriggerDetailViewBaseline, TriggerDetailViewLimits, TriggerEffectView, TriggerEffectViewKind,
    TriggerEffectViewOutcome, TriggerEventCountsView, TriggerLaneView, TriggerSourceHealthView,
    TriggerSourceHealthViewState, TriggerSummaryView, TriggerSummaryViewReviewers, TriggersGetParams,
    TriggersGetResult, TriggersListParams, TriggersListResult,
};
use serde::Serialize;

#[cfg(test)]
mod tests;

/// Where a source is, as its poller recorded it. A source nothing has polled has no record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TriggerSourceState {
    Healthy,
    Backoff,
    Saturated,
    Failing,
}

/// The poller's health record for one binding, as the source keeps it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TriggerSourceHealth {
    pub state: TriggerSourceState,
    pub reason: Option<FeedbackReasonCode>,
    pub last_complete_scan_at: Option<String>,
    pub last_scan_at: Option<String>,
    pub dropped: i64,
    pub saturated_prs: i64,
}

/// A run's trigger provenance (2.81): ids only.
pub type RunTriggerView = RunSummaryViewTrigger;

/// One effect: its intent and, once decided, its single outcome.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TriggerEffectRecord {
    pub intent: FeedbackEffectIntent,
    pub outcome: Option<FeedbackEffectOutcome>,
}

/// A change a source tells its listeners about; ids only. `triggers.changed` without the
/// subscription's id.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggerChange {
    pub binding_id: String,
    pub kind: TriggersChangedParamsKind,
    /// `lane` and `effect`: the pull request.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pr_number: Option<i64>,
    /// `lane` and `effect`: the batch, when the change concerns one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub batch_id: Option<String>,
    /// `effect`: the effect.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effect_id: Option<String>,
    /// When the change was made, by the daemon's clock. Not a cursor.
    pub at: String,
}

impl TriggerChange {
    /// The fields every change has.
    pub fn new(binding_id: impl Into<String>, kind: TriggersChangedParamsKind, at: impl Into<String>) -> Self {
        TriggerChange {
            binding_id: binding_id.into(),
            kind,
            pr_number: None,
            batch_id: None,
            effect_id: None,
            at: at.into(),
        }
    }
}

pub type TriggerChangeListener = Rc<dyn Fn(&TriggerChange)>;

/// What the reads need from the trigger stores, and nothing that writes. The stores implement it
/// (binding store, lane store, effect outbox, intake journal, poller health); tests use fakes.
#[async_trait(?Send)]
pub trait TriggersReadSource {
    /// Every binding in this workspace, in any order.
    async fn bindings(&self) -> Result<Vec<FeedbackBinding>>;
    async fn binding(&self, binding_id: &str) -> Result<Option<FeedbackBinding>>;
    /// The binding's lanes, in any order.
    async fn lanes(&self, binding: &FeedbackBinding) -> Result<Vec<FeedbackLane>>;
    /// The lane's sealed batches, newest first, at most `limit`.
    async fn batches(&self, lane: &FeedbackLaneKey, limit: usize) -> Result<Vec<FeedbackBatch>>;
    /// The batch's dispatch intent, once it is durable.
    async fn dispatch(&self, batch_id: &str) -> Result<Option<FeedbackDispatchIntent>>;
    /// The batch's effects, in the order their intents were written.
    async fn effects(&self, batch_id: &str) -> Result<Vec<TriggerEffectRecord>>;
    /// The poller's last health record; absent before the first poll.
    async fn health(&self, binding_id: &str) -> Result<Option<TriggerSourceHealth>>;
    /// The intake journal's latest observation of each event, counted by state.
    async fn event_counts(&self, binding_id: &str) -> Result<TriggerEventCountsView>;
    /// The trigger provenance of each of these runs that a dispatch intent recorded as its admitted
    /// run (2.81), by run id. A run no intent names is absent, whatever its vars or principal look
    /// like.
    async fn run_triggers(&self, run_ids: &[&str]) -> Result<IndexMap<String, RunTriggerView>>;
    /// This process's trigger writes, for `triggers.changed`. A source without them tells nobody.
    fn on_change(&self, _listener: TriggerChangeListener) -> Subscription {
        Subscription::none()
    }
}

/// Bytes `value` takes as JSON: what the wire carries.
fn bytes(value: &impl Serialize) -> usize {
    js::stringify(value).len()
}

/// The start of a list that fits, and how many entries were left out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Within<T> {
    pub kept: Vec<T>,
    pub omitted: i64,
}

/// The longest prefix of `items` with at most `count` entries and at most `max` bytes as a JSON
/// array, and how many were left out. Never a partial entry.
pub fn within<T: Serialize>(items: Vec<T>, count: i64, max: i64) -> Within<T> {
    let (count, max) = (room(count), room(max));
    let mut used = 2;
    let mut fit = 0;
    for item in items.iter().take(count) {
        used += bytes(item) + usize::from(fit > 0);
        if used > max {
            break;
        }
        fit += 1;
    }
    let omitted = i64::try_from(items.len() - fit).unwrap_or(i64::MAX);
    let mut kept = items;
    kept.truncate(fit);
    Within { kept, omitted }
}

/// A bound of the protocol, or a caller's checked page size, as a length.
fn room(bound: i64) -> usize {
    usize::try_from(bound).unwrap_or(0)
}

fn count(items: usize) -> i64 {
    i64::try_from(items).unwrap_or(i64::MAX)
}

/// Room left for rows once the frame around a result is counted: the response envelope and its id,
/// which `bytes(result)` does not see.
fn result_budget() -> usize {
    room(TRIGGERS_RESULT_MAX_BYTES - 1024)
}

/// A row that alone does not fit an empty page: the caps above make this a store fault.
fn over_budget(what: &str, binding_id: &str, pr_number: Option<i64>) -> OrreryError {
    let mut details = json!({ "reason": "over-budget", "bindingId": binding_id });
    if let Some(pr_number) = pr_number {
        details["prNumber"] = Json::from(pr_number);
    }
    let message = format!("a feedback trigger {what} does not fit one answer");
    OrreryError::new(ErrorCode::StoreFormat, message).with_details(details)
}

fn health_view(health: Option<TriggerSourceHealth>) -> TriggerSourceHealthView {
    let Some(health) = health else {
        return TriggerSourceHealthView::new(TriggerSourceHealthViewState::Unknown, 0, 0);
    };
    TriggerSourceHealthView {
        state: match health.state {
            TriggerSourceState::Healthy => TriggerSourceHealthViewState::Healthy,
            TriggerSourceState::Backoff => TriggerSourceHealthViewState::Backoff,
            TriggerSourceState::Saturated => TriggerSourceHealthViewState::Saturated,
            TriggerSourceState::Failing => TriggerSourceHealthViewState::Failing,
        },
        reason: reason_view(health.reason),
        last_complete_scan_at: health.last_complete_scan_at,
        last_scan_at: health.last_scan_at,
        dropped: health.dropped,
        saturated_prs: health.saturated_prs,
    }
}

fn reason_view(reason: Option<FeedbackReasonCode>) -> Option<String> {
    reason.map(|reason| reason.as_str().to_owned())
}

fn lane_counts(lanes: &[FeedbackLane]) -> IndexMap<FeedbackLaneState, i64> {
    let mut counts = IndexMap::new();
    for lane in lanes {
        *counts.entry(lane.state).or_insert(0) += 1;
    }
    counts
}

fn effect_view(TriggerEffectRecord { intent, outcome }: TriggerEffectRecord) -> TriggerEffectView {
    let outcome = outcome.map(|outcome| {
        let (kind, reason, at, remote_head, comment_id) = match outcome {
            FeedbackEffectOutcome::Push(push) => (push.outcome, push.reason, push.at, push.remote_head, None),
            FeedbackEffectOutcome::Comment(comment) => {
                (comment.outcome, comment.reason, comment.at, None, comment.comment_id)
            }
        };
        TriggerEffectViewOutcome {
            outcome: kind,
            reason: reason_view(reason),
            at,
            remote_head,
            comment_id,
        }
    });
    let view = match intent {
        FeedbackEffectIntent::Push(push) => TriggerEffectView {
            r#ref: Some(push.r#ref),
            expected_head: Some(push.expected_head),
            candidate: Some(push.candidate),
            ..TriggerEffectView::new(
                push.effect_id,
                TriggerEffectViewKind::Push,
                push.run_id,
                push.created_at,
            )
        },
        FeedbackEffectIntent::Comment(comment) => TriggerEffectView::new(
            comment.effect_id,
            TriggerEffectViewKind::Comment,
            comment.run_id,
            comment.created_at,
        ),
    };
    TriggerEffectView { outcome, ..view }
}

/// Answers `triggers.list` and `triggers.get`, and names the trigger of a run.
pub struct TriggersModel {
    source: Rc<dyn TriggersReadSource>,
    clock: Rc<dyn Clock>,
}

impl TriggersModel {
    /// `clock` is the system's unless a test gives one.
    pub fn new(source: Rc<dyn TriggersReadSource>, clock: Option<Rc<dyn Clock>>) -> Self {
        TriggersModel {
            source,
            clock: clock.unwrap_or_else(system_clock),
        }
    }

    /// The source's changes as `triggers.changed` frames: what a store-wide subscription listens to.
    pub fn changes(&self) -> ChangeFeed {
        let source = self.source.clone();
        Rc::new(move |announce| {
            source.on_change(Rc::new(move |change| {
                announce(NotificationMethod::TriggersChanged, js::to_value(change));
            }))
        })
    }

    /// Set `trigger` on each run summary a dispatch intent admitted (2.81); the others stay as they
    /// are.
    pub async fn with_triggers(&self, runs: &mut [RunSummaryView]) -> Result<()> {
        if runs.is_empty() {
            return Ok(());
        }
        let ids: Vec<&str> = runs.iter().map(|run| run.id.as_str()).collect();
        let known = self.source.run_triggers(&ids).await?;
        for run in runs {
            if let Some(trigger) = known.get(&run.id) {
                run.trigger = Some(trigger.clone());
            }
        }
        Ok(())
    }

    pub async fn list(&self, params: &TriggersListParams) -> Result<TriggersListResult> {
        let as_of = self.clock.iso_now();
        let limit = room(params.limit.unwrap_or(TRIGGERS_LIST_LIMIT_DEFAULT));
        // By id: an id never changes, so a page's place in the order never moves.
        let mut bindings = self.source.bindings().await?;
        if let Some(after) = &params.cursor {
            bindings.retain(|binding| string::compare(&binding.binding_id, after).is_gt());
        }
        bindings.sort_by(|a, b| string::compare(&a.binding_id, &b.binding_id));
        let mut result = TriggersListResult::new(Vec::new(), as_of);
        let mut used = bytes(&result) + bytes(&json!({ "nextCursor": "x".repeat(200) }));
        for binding in &bindings {
            if result.triggers.len() == limit {
                break;
            }
            let lanes = self.source.lanes(binding).await?;
            let view = self.summary(binding, &lanes).await?;
            let size = bytes(&view) + 1;
            if used + size > result_budget() {
                if result.triggers.is_empty() {
                    return Err(over_budget("summary", &binding.binding_id, None));
                }
                break;
            }
            result.triggers.push(view);
            used += size;
        }
        if let Some(last) = result.triggers.last()
            && bindings.len() > result.triggers.len()
        {
            result.next_cursor = Some(last.binding_id.clone());
        }
        Ok(result)
    }

    pub async fn get(&self, params: &TriggersGetParams) -> Result<TriggersGetResult> {
        let as_of = self.clock.iso_now();
        let Some(binding) = self.source.binding(&params.binding_id).await? else {
            return Err(trigger_not_found(&params.binding_id));
        };
        let lanes = self.source.lanes(&binding).await?;
        let summary = self.summary(&binding, &lanes).await?;
        let mut rest = lanes;
        if let Some(states) = &params.lane_states {
            rest.retain(|lane| states.contains(&lane.state));
        }
        let lanes_total = count(rest.len());
        // By pull request number, highest first. It never moves.
        rest.sort_by_key(|lane| Reverse(lane.key.pr_number));
        if let Some(after) = params.lane_cursor {
            rest.retain(|lane| lane.key.pr_number < after);
        }
        let limit = room(params.lane_limit.unwrap_or(TRIGGER_LANES_LIMIT_DEFAULT));
        let trigger = detail(binding, summary, lanes_total);
        let mut result = TriggersGetResult { trigger, as_of };
        let mut used = bytes(&result) + bytes(&json!({ "nextLaneCursor": MAX_SAFE_INTEGER }));
        // One lane at a time, so a page reads no more of the stores than it can send.
        for lane in &rest {
            if result.trigger.lane_views.len() == limit {
                break;
            }
            let view = self.lane_view(lane).await?;
            let size = bytes(&view) + 1;
            if used + size > result_budget() {
                if result.trigger.lane_views.is_empty() {
                    let binding_id = &result.trigger.binding_id;
                    return Err(over_budget("lane", binding_id, Some(lane.key.pr_number)));
                }
                break;
            }
            result.trigger.lane_views.push(view);
            used += size;
        }
        let shown = &result.trigger.lane_views;
        let next = shown.last().filter(|_| rest.len() > shown.len());
        result.trigger.next_lane_cursor = next.map(|lane| lane.pr_number);
        Ok(result)
    }

    async fn summary(&self, binding: &FeedbackBinding, lanes: &[FeedbackLane]) -> Result<TriggerSummaryView> {
        let named = binding.reviewers.iter().map(|reviewer| TriggerSummaryViewReviewers {
            id: reviewer.id,
            login: reviewer.login.clone(),
        });
        let reviewers = within(named.collect(), TRIGGER_REVIEWERS_MAX, TRIGGER_LIST_FIELD_MAX_BYTES);
        let health = self.source.health(&binding.binding_id).await?;
        let events = self.source.event_counts(&binding.binding_id).await?;
        Ok(TriggerSummaryView {
            binding_id: binding.binding_id.clone(),
            revision: binding.revision,
            provider: binding.provider,
            repository_id: binding.repository_id,
            repository_name: binding.repository_name.clone(),
            state: binding.state,
            reason: reason_view(binding.reason),
            workflow_id: binding.workflow_id.clone(),
            agent_id: binding.agent_id.clone(),
            reviewers: reviewers.kept,
            omitted_reviewers: reviewers.omitted,
            source: health_view(health),
            events,
            lanes: lane_counts(lanes),
        })
    }

    async fn lane_view(&self, lane: &FeedbackLane) -> Result<TriggerLaneView> {
        let shown = room(TRIGGER_LANE_BATCHES_MAX);
        // One more than is shown, to say whether there are older ones without counting them all.
        let mut sealed = self.source.batches(&lane.key, shown + 1).await?;
        let older_batches = sealed.len() > shown;
        sealed.truncate(shown);
        let now = self.clock.iso_now();
        let today = now.split_once('T').map_or(now.as_str(), |(day, _)| day);
        let mut batches = Vec::with_capacity(sealed.len());
        for batch in sealed {
            batches.push(self.batch_view(batch).await?);
        }
        Ok(TriggerLaneView {
            pr_number: lane.key.pr_number,
            state: lane.state,
            reason: reason_view(lane.reason),
            active_batch_id: lane.active_batch_id.clone(),
            pending: count(lane.pending.len()),
            pending_first_at: lane.pending_first_at.clone(),
            pending_last_at: lane.pending_last_at.clone(),
            rounds: lane.rounds,
            // A quota counted on another day is today's zero, not yesterday's count.
            batches_today: if lane.quota.day == today { lane.quota.batches } else { 0 },
            updated_at: lane.updated_at.clone(),
            batches,
            older_batches,
        })
    }

    async fn batch_view(&self, batch: FeedbackBatch) -> Result<TriggerBatchView> {
        let dispatch = self.source.dispatch(&batch.batch_id).await?;
        let named = batch.events.into_iter().map(|event| TriggerBatchViewEvents {
            event_id: event.event_id,
            kind: event.kind,
            native_id: event.native_id,
        });
        let events = within(named.collect(), TRIGGER_BATCH_EVENTS_MAX, TRIGGER_LIST_FIELD_MAX_BYTES);
        let recorded = self.source.effects(&batch.batch_id).await?;
        let effects = within(
            recorded.into_iter().map(effect_view).collect(),
            TRIGGER_BATCH_EFFECTS_MAX,
            TRIGGER_LIST_FIELD_MAX_BYTES,
        );
        Ok(TriggerBatchView {
            batch_id: batch.batch_id,
            sequence: batch.sequence,
            head_sha: batch.head_sha,
            binding_revision: batch.binding_revision,
            profile_digest: batch.profile_digest,
            rule_version: batch.rule_version,
            sealed_at: batch.sealed_at,
            events: events.kept,
            omitted_events: events.omitted,
            dispatch: dispatch.map(|dispatch| {
                let receipt = dispatch.receipt;
                TriggerBatchViewDispatch {
                    created_at: dispatch.created_at,
                    operation_id: receipt.as_ref().map(|receipt| receipt.operation_id.clone()),
                    admission_id: receipt.as_ref().and_then(|receipt| receipt.admission_id.clone()),
                    run_id: receipt.and_then(|receipt| receipt.run_id),
                }
            }),
            effects: effects.kept,
            omitted_effects: effects.omitted,
        })
    }
}

/// `Number.MAX_SAFE_INTEGER`
const MAX_SAFE_INTEGER: i64 = (1 << 53) - 1;

/// `TRIGGER_NOT_FOUND`, for an id no binding of this workspace has.
pub(crate) fn trigger_not_found(binding_id: &str) -> OrreryError {
    let message = format!("no feedback trigger '{binding_id}' in this workspace");
    OrreryError::new(ErrorCode::TriggerNotFound, message).with_details(json!({ "bindingId": binding_id }))
}

/// `triggers.get`'s trigger, before its lanes.
fn detail(binding: FeedbackBinding, summary: TriggerSummaryView, lanes_total: i64) -> TriggerDetailView {
    let branches = within(
        binding.protected_branches,
        TRIGGER_PROTECTED_BRANCHES_MAX,
        TRIGGER_LIST_FIELD_MAX_BYTES,
    );
    TriggerDetailView {
        binding_id: summary.binding_id,
        revision: summary.revision,
        provider: summary.provider,
        repository_id: summary.repository_id,
        repository_name: summary.repository_name,
        state: summary.state,
        reason: summary.reason,
        workflow_id: summary.workflow_id,
        agent_id: summary.agent_id,
        reviewers: summary.reviewers,
        omitted_reviewers: summary.omitted_reviewers,
        source: summary.source,
        events: summary.events,
        lanes: summary.lanes,
        profile_digest: binding.profile_digest,
        protected_branches: branches.kept,
        omitted_protected_branches: branches.omitted,
        limits: TriggerDetailViewLimits {
            runs_per_pr: FeedbackLimits::RUNS_PER_PR,
            runs_per_repository: binding.limits.runs_per_repository,
            batches_per_pr_per_day: binding.limits.batches_per_pr_per_day,
            rounds: binding.limits.rounds,
        },
        baseline: binding.baseline.map(|baseline| TriggerDetailViewBaseline {
            max_pr_number: baseline.max_pr_number,
            completed_at: baseline.completed_at,
        }),
        lane_views: Vec::new(),
        lanes_total,
        next_lane_cursor: None,
    }
}
