//! Generated from packages/protocol/src/triggers.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;

use orrery_model::generated::model_feedback_triggers::{
    FeedbackBindingState, FeedbackEffectOutcomeKind, FeedbackEventKind, FeedbackLaneState, FeedbackProvider,
};

pub const TRIGGERS_LIST_METHOD: &str = "triggers.list";

pub const TRIGGERS_GET_METHOD: &str = "triggers.get";

pub const TRIGGERS_READ_METHODS: &[&str] = &["triggers.list", "triggers.get"];

/// 2.81: pause or resume a binding (`triggers.manage`).
pub const TRIGGERS_SET_ENABLED_METHOD: &str = "triggers.setEnabled";

/// 2.180: stop an effect left open for a person (`triggers.manage`).
pub const TRIGGERS_SETTLE_EFFECT_METHOD: &str = "triggers.settleEffect";

/// The most a `triggers.list` or `triggers.get` result encodes to, as UTF-8 JSON. The daemon fills a
/// page up to this and no further, and the caps below keep one binding or one lane well inside it,
/// so every page makes progress.
pub const TRIGGERS_RESULT_MAX_BYTES: i64 = 262_144;

/// Bindings per `triggers.list` page: the default and the largest a caller may ask for.
pub const TRIGGERS_LIST_LIMIT_DEFAULT: i64 = 50;

pub const TRIGGERS_LIST_LIMIT_MAX: i64 = 100;

/// Lanes per `triggers.get` page: the default and the largest a caller may ask for.
pub const TRIGGER_LANES_LIMIT_DEFAULT: i64 = 50;

pub const TRIGGER_LANES_MAX: i64 = 200;

/// How many batches `triggers.get` shows per lane, newest first; `olderBatches` says there are more.
pub const TRIGGER_LANE_BATCHES_MAX: i64 = 5;

/// Reviewers on a summary, and protected branches on a detail: at most this many, and this many bytes.
pub const TRIGGER_REVIEWERS_MAX: i64 = 50;

pub const TRIGGER_PROTECTED_BRANCHES_MAX: i64 = 50;

/// A batch's events and effects: at most this many each, and this many bytes each.
pub const TRIGGER_BATCH_EVENTS_MAX: i64 = 50;

pub const TRIGGER_BATCH_EFFECTS_MAX: i64 = 20;

/// The byte cap on each list above, as encoded JSON.
pub const TRIGGER_LIST_FIELD_MAX_BYTES: i64 = 16_384;

/// Where the binding's source is, as its poller last recorded it. `unknown`: no poll has recorded
/// anything yet (or this daemon runs no poller). Ages are the client's to compute from `asOf`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggerSourceHealthView {
    pub state: TriggerSourceHealthViewState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The last scan that enumerated every tracked pull request. Never a partial one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_complete_scan_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_scan_at: Option<String>,
    /// Reviews from accounts that are not enrolled: counted, then dropped.
    pub dropped: i64,
    /// Pull requests over a scan bound, shown `saturated` with nothing dropped silently.
    pub saturated_prs: i64,
}

impl TriggerSourceHealthView {
    /// The fields without a default. The others have theirs.
    pub fn new(state: TriggerSourceHealthViewState, dropped: i64, saturated_prs: i64) -> Self {
        Self {
            state,
            reason: None,
            last_complete_scan_at: None,
            last_scan_at: None,
            dropped,
            saturated_prs,
        }
    }
}

/// The intake journal's latest observation of each event, by state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TriggerEventCountsView {
    pub baseline: i64,
    pub accepted: i64,
    pub suppressed: i64,
    pub superseded: i64,
    pub tombstoned: i64,
}

/// One enrolled repository, as `triggers.list` shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggerSummaryView {
    pub binding_id: String,
    pub revision: i64,
    pub provider: FeedbackProvider,
    pub repository_id: i64,
    /// For display only: decisions use `repositoryId`.
    pub repository_name: String,
    pub state: FeedbackBindingState,
    /// Why a binding is suspended.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub workflow_id: String,
    pub agent_id: String,
    /// By numeric id; logins are for display only. At most `TRIGGER_REVIEWERS_MAX`, in enrollment order.
    pub reviewers: Vec<TriggerSummaryViewReviewers>,
    /// Reviewers enrolled beyond what `reviewers` shows.
    pub omitted_reviewers: i64,
    pub source: TriggerSourceHealthView,
    pub events: TriggerEventCountsView,
    /// How many lanes are in each state. A state with none is absent.
    pub lanes: IndexMap<FeedbackLaneState, i64>,
}

impl TriggerSummaryView {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        binding_id: String,
        revision: i64,
        provider: FeedbackProvider,
        repository_id: i64,
        repository_name: String,
        state: FeedbackBindingState,
        workflow_id: String,
        agent_id: String,
        reviewers: Vec<TriggerSummaryViewReviewers>,
        omitted_reviewers: i64,
        source: TriggerSourceHealthView,
        events: TriggerEventCountsView,
        lanes: IndexMap<FeedbackLaneState, i64>,
    ) -> Self {
        Self {
            binding_id,
            revision,
            provider,
            repository_id,
            repository_name,
            state,
            reason: None,
            workflow_id,
            agent_id,
            reviewers,
            omitted_reviewers,
            source,
            events,
            lanes,
        }
    }
}

/// One effect of a batch: its immutable intent and, once decided, its single outcome. No outcome
/// is an intent whose call has not been decided yet; it is never shown as done.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggerEffectView {
    pub effect_id: String,
    pub kind: TriggerEffectViewKind,
    pub run_id: String,
    pub created_at: String,
    /// `push`: the branch, the head it was leased on and the commit it publishes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub r#ref: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_head: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub candidate: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<TriggerEffectViewOutcome>,
}

impl TriggerEffectView {
    /// The fields without a default. The others have theirs.
    pub fn new(effect_id: String, kind: TriggerEffectViewKind, run_id: String, created_at: String) -> Self {
        Self {
            effect_id,
            kind,
            run_id,
            created_at,
            r#ref: None,
            expected_head: None,
            candidate: None,
            outcome: None,
        }
    }
}

/// One sealed batch, its events by id, how it was dispatched and what it published.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggerBatchView {
    pub batch_id: String,
    pub sequence: i64,
    pub head_sha: String,
    pub binding_revision: i64,
    pub profile_digest: String,
    pub rule_version: i64,
    pub sealed_at: String,
    /// In batch order, at most `TRIGGER_BATCH_EVENTS_MAX`; `omittedEvents` counts the rest.
    pub events: Vec<TriggerBatchViewEvents>,
    pub omitted_events: i64,
    /// The admission, once its intent is durable; ids filled in as the answer is known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dispatch: Option<TriggerBatchViewDispatch>,
    /// In the order their intents were written, at most `TRIGGER_BATCH_EFFECTS_MAX`; `omittedEffects` counts the rest.
    pub effects: Vec<TriggerEffectView>,
    pub omitted_effects: i64,
}

impl TriggerBatchView {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        batch_id: String,
        sequence: i64,
        head_sha: String,
        binding_revision: i64,
        profile_digest: String,
        rule_version: i64,
        sealed_at: String,
        events: Vec<TriggerBatchViewEvents>,
        omitted_events: i64,
        effects: Vec<TriggerEffectView>,
        omitted_effects: i64,
    ) -> Self {
        Self {
            batch_id,
            sequence,
            head_sha,
            binding_revision,
            profile_digest,
            rule_version,
            sealed_at,
            events,
            omitted_events,
            dispatch: None,
            effects,
            omitted_effects,
        }
    }
}

/// One pull request's lane.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggerLaneView {
    pub pr_number: i64,
    pub state: FeedbackLaneState,
    /// Why a lane is held or uncertain; on a `publishing` lane, why an effect is left open for a
    /// person (#2152).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The batch the lane is working on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_batch_id: Option<String>,
    /// Accepted events waiting for the debounce, and when the first and last arrived.
    pub pending: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending_first_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending_last_at: Option<String>,
    pub rounds: i64,
    /// Batches sealed today (UTC), against the binding's daily limit.
    pub batches_today: i64,
    pub updated_at: String,
    /// The most recent batches, newest first, at most `TRIGGER_LANE_BATCHES_MAX`.
    pub batches: Vec<TriggerBatchView>,
    /// Whether the lane sealed batches older than those shown.
    pub older_batches: bool,
}

impl TriggerLaneView {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        pr_number: i64,
        state: FeedbackLaneState,
        pending: i64,
        rounds: i64,
        batches_today: i64,
        updated_at: String,
        batches: Vec<TriggerBatchView>,
        older_batches: bool,
    ) -> Self {
        Self {
            pr_number,
            state,
            reason: None,
            active_batch_id: None,
            pending,
            pending_first_at: None,
            pending_last_at: None,
            rounds,
            batches_today,
            updated_at,
            batches,
            older_batches,
        }
    }
}

/// One enrolled repository with its lanes, as `triggers.get` shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggerDetailView {
    pub binding_id: String,
    pub revision: i64,
    pub provider: FeedbackProvider,
    pub repository_id: i64,
    /// For display only: decisions use `repositoryId`.
    pub repository_name: String,
    pub state: FeedbackBindingState,
    /// Why a binding is suspended.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub workflow_id: String,
    pub agent_id: String,
    /// By numeric id; logins are for display only. At most `TRIGGER_REVIEWERS_MAX`, in enrollment order.
    pub reviewers: Vec<TriggerSummaryViewReviewers>,
    /// Reviewers enrolled beyond what `reviewers` shows.
    pub omitted_reviewers: i64,
    pub source: TriggerSourceHealthView,
    pub events: TriggerEventCountsView,
    /// How many lanes are in each state. A state with none is absent.
    pub lanes: IndexMap<FeedbackLaneState, i64>,
    pub profile_digest: String,
    /// At most `TRIGGER_PROTECTED_BRANCHES_MAX`; `omittedProtectedBranches` counts the rest.
    pub protected_branches: Vec<String>,
    pub omitted_protected_branches: i64,
    pub limits: TriggerDetailViewLimits,
    /// Absent while the binding is enrolling.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub baseline: Option<TriggerDetailViewBaseline>,
    /// One page of the lanes `laneStates` asks for (all of them without it), by pull request number,
    /// highest first: a lane's place never moves, so paging never skips or repeats one.
    pub lane_views: Vec<TriggerLaneView>,
    /// How many lanes match `laneStates`, on every page.
    pub lanes_total: i64,
    /// Pass as `laneCursor` for the next page; absent on the last.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_lane_cursor: Option<i64>,
}

impl TriggerDetailView {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        binding_id: String,
        revision: i64,
        provider: FeedbackProvider,
        repository_id: i64,
        repository_name: String,
        state: FeedbackBindingState,
        workflow_id: String,
        agent_id: String,
        reviewers: Vec<TriggerSummaryViewReviewers>,
        omitted_reviewers: i64,
        source: TriggerSourceHealthView,
        events: TriggerEventCountsView,
        lanes: IndexMap<FeedbackLaneState, i64>,
        profile_digest: String,
        protected_branches: Vec<String>,
        omitted_protected_branches: i64,
        limits: TriggerDetailViewLimits,
        lane_views: Vec<TriggerLaneView>,
        lanes_total: i64,
    ) -> Self {
        Self {
            binding_id,
            revision,
            provider,
            repository_id,
            repository_name,
            state,
            reason: None,
            workflow_id,
            agent_id,
            reviewers,
            omitted_reviewers,
            source,
            events,
            lanes,
            profile_digest,
            protected_branches,
            omitted_protected_branches,
            limits,
            baseline: None,
            lane_views,
            lanes_total,
            next_lane_cursor: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TriggersListParams {
    /// Bindings after this id: the `nextCursor` of the page before. Absent: from the first.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggersListResult {
    /// By binding id, so a page's place never moves; a client sorts by name to show them.
    pub triggers: Vec<TriggerSummaryView>,
    /// Pass as `cursor` for the next page; absent on the last.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    pub as_of: String,
}

impl TriggersListResult {
    /// The fields without a default. The others have theirs.
    pub fn new(triggers: Vec<TriggerSummaryView>, as_of: String) -> Self {
        Self {
            triggers,
            next_cursor: None,
            as_of,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggersGetParams {
    pub binding_id: String,
    /// Only lanes in these states (for example `held` and `uncertain`). Absent: every lane.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lane_states: Option<Vec<FeedbackLaneState>>,
    /// Lanes below this pull request number: the `nextLaneCursor` of the page before.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lane_cursor: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lane_limit: Option<i64>,
}

impl TriggersGetParams {
    /// The fields without a default. The others have theirs.
    pub fn new(binding_id: String) -> Self {
        Self {
            binding_id,
            lane_states: None,
            lane_cursor: None,
            lane_limit: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggersGetResult {
    pub trigger: TriggerDetailView,
    pub as_of: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggersSetEnabledParams {
    pub binding_id: String,
    /// The binding's revision as the caller last read it. The change applies only from it: a binding
    /// that has moved since is refused with `REVISION_STALE`, and nothing is written or cancelled.
    pub revision: i64,
    pub enabled: bool,
    /// With `enabled: false` only: also cancel the runs the binding's lanes hold once it is paused,
    /// of batches sealed at or before `revision`, and only while it is still paused.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cancel: Option<bool>,
}

impl TriggersSetEnabledParams {
    /// The fields without a default. The others have theirs.
    pub fn new(binding_id: String, revision: i64, enabled: bool) -> Self {
        Self {
            binding_id,
            revision,
            enabled,
            cancel: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggersSetEnabledResult {
    pub binding_id: String,
    pub revision: i64,
    pub state: FeedbackBindingState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The runs a cancel stopped, by id; empty without `cancel`.
    pub cancelled: Vec<String>,
    /// Runs a cancel is not known to have stopped, with why: refused, already ended, or still stopping.
    pub not_cancelled: Vec<TriggersSetEnabledResultNotCancelled>,
}

impl TriggersSetEnabledResult {
    /// The fields without a default. The others have theirs.
    pub fn new(
        binding_id: String,
        revision: i64,
        state: FeedbackBindingState,
        cancelled: Vec<String>,
        not_cancelled: Vec<TriggersSetEnabledResultNotCancelled>,
    ) -> Self {
        Self {
            binding_id,
            revision,
            state,
            reason: None,
            cancelled,
            not_cancelled,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggersSettleEffectParams {
    pub binding_id: String,
    pub effect_id: String,
    /// The reason the effect's lane showed for asking a person. An effect no longer open for it is
    /// refused with `REVISION_STALE`, and nothing is written.
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggersSettleEffectResult {
    pub binding_id: String,
    pub effect_id: String,
    /// `person`: stopped as asked, `failed` with `settled-by-person`; whether it had reached the
    /// provider is not known. `read`: a last read of the provider decided it, and that outcome stands.
    pub settled_by: TriggersSettleEffectResultSettledBy,
    pub kind: TriggersSettleEffectResultKind,
    pub outcome: TriggersSettleEffectResultOutcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl TriggersSettleEffectResult {
    /// The fields without a default. The others have theirs.
    pub fn new(
        binding_id: String,
        effect_id: String,
        settled_by: TriggersSettleEffectResultSettledBy,
        kind: TriggersSettleEffectResultKind,
        outcome: TriggersSettleEffectResultOutcome,
    ) -> Self {
        Self {
            binding_id,
            effect_id,
            settled_by,
            kind,
            outcome,
            reason: None,
        }
    }
}

orrery_schema::string_enum! {
    pub enum TriggerSourceHealthViewState {
        Unknown = "unknown",
        Healthy = "healthy",
        Backoff = "backoff",
        Saturated = "saturated",
        Failing = "failing",
    }
}

/// By numeric id; logins are for display only. At most `TRIGGER_REVIEWERS_MAX`, in enrollment order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TriggerSummaryViewReviewers {
    pub id: i64,
    pub login: String,
}

orrery_schema::string_enum! {
    pub enum TriggerEffectViewKind {
        Push = "push",
        Comment = "comment",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggerEffectViewOutcome {
    pub outcome: FeedbackEffectOutcomeKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub at: String,
    /// `push`: the remote ref as read when deciding.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_head: Option<String>,
    /// `comment`: the comment's id.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comment_id: Option<i64>,
}

impl TriggerEffectViewOutcome {
    /// The fields without a default. The others have theirs.
    pub fn new(outcome: FeedbackEffectOutcomeKind, at: String) -> Self {
        Self {
            outcome,
            reason: None,
            at,
            remote_head: None,
            comment_id: None,
        }
    }
}

/// In batch order, at most `TRIGGER_BATCH_EVENTS_MAX`; `omittedEvents` counts the rest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggerBatchViewEvents {
    pub event_id: String,
    pub kind: FeedbackEventKind,
    pub native_id: i64,
}

/// The admission, once its intent is durable; ids filled in as the answer is known.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggerBatchViewDispatch {
    pub created_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operation_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub admission_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
}

impl TriggerBatchViewDispatch {
    /// The fields without a default. The others have theirs.
    pub fn new(created_at: String) -> Self {
        Self {
            created_at,
            operation_id: None,
            admission_id: None,
            run_id: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggerDetailViewLimits {
    pub runs_per_pr: i64,
    pub runs_per_repository: i64,
    pub batches_per_pr_per_day: i64,
    pub rounds: i64,
}

/// Absent while the binding is enrolling.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggerDetailViewBaseline {
    pub max_pr_number: i64,
    pub completed_at: String,
}

/// Runs a cancel is not known to have stopped, with why: refused, already ended, or still stopping.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggersSetEnabledResultNotCancelled {
    pub run_id: String,
    pub reason: String,
}

orrery_schema::string_enum! {
    /// `person`: stopped as asked, `failed` with `settled-by-person`; whether it had reached the
    /// provider is not known. `read`: a last read of the provider decided it, and that outcome stands.
    pub enum TriggersSettleEffectResultSettledBy {
        Person = "person",
        Read = "read",
    }
}

orrery_schema::string_enum! {
    pub enum TriggersSettleEffectResultKind {
        Push = "push",
        Comment = "comment",
    }
}

orrery_schema::string_enum! {
    pub enum TriggersSettleEffectResultOutcome {
        Success = "success",
        Failed = "failed",
        Held = "held",
    }
}

/// `Id`
pub static ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 2297);
/// `ProviderId`
pub static PROVIDER_ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 2298);
/// `ObjectId`
pub static OBJECT_ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 2299);
/// `Digest`
pub static DIGEST_SCHEMA: Schema = Schema::at(&super::GRAPH, 2300);
/// `Count`
pub static COUNT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2301);
/// `Reason`
pub static REASON_SCHEMA: Schema = Schema::at(&super::GRAPH, 2302);
/// `TriggerSourceHealthViewSchema`
pub static TRIGGER_SOURCE_HEALTH_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 2305);
/// `TriggerEventCountsViewSchema`
pub static TRIGGER_EVENT_COUNTS_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 2306);
/// `TriggerSummaryViewSchema`
pub static TRIGGER_SUMMARY_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 2310);
/// `TriggerEffectViewSchema`
pub static TRIGGER_EFFECT_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 2316);
/// `TriggerBatchViewSchema`
pub static TRIGGER_BATCH_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 2323);
/// `TriggerLaneViewSchema`
pub static TRIGGER_LANE_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 2326);
/// `TriggerDetailViewSchema`
pub static TRIGGER_DETAIL_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 2331);
/// `TriggersListParamsSchema`
pub static TRIGGERS_LIST_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2332);
/// `TriggersListResultSchema`
pub static TRIGGERS_LIST_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2334);
/// `TriggersGetParamsSchema`
pub static TRIGGERS_GET_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2337);
/// `TriggersGetResultSchema`
pub static TRIGGERS_GET_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2338);
/// `TriggersSetEnabledParamsSchema`
pub static TRIGGERS_SET_ENABLED_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2339);
/// `TriggersSetEnabledResultSchema`
pub static TRIGGERS_SET_ENABLED_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2343);
/// `TriggersSettleEffectParamsSchema`
pub static TRIGGERS_SETTLE_EFFECT_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2344);
/// `TriggersSettleEffectResultSchema`
pub static TRIGGERS_SETTLE_EFFECT_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2347);
orrery_schema::parsed!(TriggerSourceHealthView, TRIGGER_SOURCE_HEALTH_VIEW_SCHEMA);
orrery_schema::parsed!(TriggerEventCountsView, TRIGGER_EVENT_COUNTS_VIEW_SCHEMA);
orrery_schema::parsed!(TriggerSummaryView, TRIGGER_SUMMARY_VIEW_SCHEMA);
orrery_schema::parsed!(TriggerEffectView, TRIGGER_EFFECT_VIEW_SCHEMA);
orrery_schema::parsed!(TriggerBatchView, TRIGGER_BATCH_VIEW_SCHEMA);
orrery_schema::parsed!(TriggerLaneView, TRIGGER_LANE_VIEW_SCHEMA);
orrery_schema::parsed!(TriggerDetailView, TRIGGER_DETAIL_VIEW_SCHEMA);
orrery_schema::parsed!(TriggersListParams, TRIGGERS_LIST_PARAMS_SCHEMA);
orrery_schema::parsed!(TriggersListResult, TRIGGERS_LIST_RESULT_SCHEMA);
orrery_schema::parsed!(TriggersGetParams, TRIGGERS_GET_PARAMS_SCHEMA);
orrery_schema::parsed!(TriggersGetResult, TRIGGERS_GET_RESULT_SCHEMA);
orrery_schema::parsed!(TriggersSetEnabledParams, TRIGGERS_SET_ENABLED_PARAMS_SCHEMA);
orrery_schema::parsed!(TriggersSetEnabledResult, TRIGGERS_SET_ENABLED_RESULT_SCHEMA);
orrery_schema::parsed!(TriggersSettleEffectParams, TRIGGERS_SETTLE_EFFECT_PARAMS_SCHEMA);
orrery_schema::parsed!(TriggersSettleEffectResult, TRIGGERS_SETTLE_EFFECT_RESULT_SCHEMA);
