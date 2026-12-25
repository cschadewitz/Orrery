//! Generated from packages/protocol/src/plan.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use orrery_model::generated::model_plan::{
    DecisionCriterion, DecisionMatrixResult, DecisionOption, DecisionStatus, DependencyStatus, DependencyType,
    PlanOrigin, PlanStatus, RiskCategory, RiskLevel, RiskStatus, RiskThresholds, SchedulingStrategy, WorkItemPriority,
};
use orrery_model::generated::model_request::WorkItemStatus;

pub const PLANS_LIST_METHOD: &str = "plans.list";

pub const PLAN_GET_METHOD: &str = "plan.get";

pub const ITEMS_LIST_METHOD: &str = "items.list";

pub const SCHEDULE_GET_METHOD: &str = "schedule.get";

pub const SCHEDULE_EXPLAIN_METHOD: &str = "schedule.explain";

pub const DEPENDENCIES_LIST_METHOD: &str = "dependencies.list";

pub const RISKS_LIST_METHOD: &str = "risks.list";

pub const DECISIONS_LIST_METHOD: &str = "decisions.list";

pub const JOURNAL_LIST_METHOD: &str = "journal.list";

/// Where the scheduler put an item. Five of these are the design system's `ScheduleClass`
/// (`@orrery/design`), which draws a badge for each; `done` and `failed` are the two settled
/// buckets, which a badge does not draw but a filter and a count do.
///
/// A *cancelled* item reports `failed`. The scheduler tracks `settled.cancelled` separately
/// and this view does not, because the seven values are what a person may filter by and both
/// mean the same thing to a plan: the item will not be delivered. The item's own
/// `status` is on the view beside this, and it still says `cancelled`.
pub const ITEM_CLASSIFICATIONS: &[&str] = &["ready", "running", "waiting", "held", "unschedulable", "done", "failed"];

orrery_schema::string_enum! {
    pub enum ItemClassification {
        Ready = "ready",
        Running = "running",
        Waiting = "waiting",
        Held = "held",
        Unschedulable = "unschedulable",
        Done = "done",
        Failed = "failed",
    }
}

/// A work item as another object points at it: enough to render a link and nothing more.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemRef {
    pub id: String,
    pub slug: String,
}

/// The plan's likelihood x impact grid, so a client can draw the matrix it scores against.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RiskMatrixView {
    pub scale: i64,
    /// Minimum score for each level above `low`.
    pub thresholds: RiskThresholds,
}

/// One risk as something else's exposure names it: scored and levelled, without the prose.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ScoredRiskView {
    pub id: String,
    pub key: String,
    pub title: String,
    pub status: RiskStatus,
    /// likelihood x impact.
    pub score: f64,
    pub level: RiskLevel,
}

/// What the open risks affecting one item add up to. `level` is the highest of them, which is
/// what the policy's `riskAppetite` is compared against; `none` means no open risk names it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RiskExposureView {
    pub score: f64,
    pub level: RiskExposureViewLevel,
    pub risks: Vec<ScoredRiskView>,
}

/// A priority score and, more usefully, why it is that: the reasons render in the explain popover.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ItemPriorityView {
    pub score: f64,
    /// One line each, already human-readable ("on the critical path", "mitigates token-leak (high)").
    pub reasons: Vec<String>,
}

/// One plan as a row and as a header. `counts` is the schedule folded to seven numbers, so a
/// plan picker says "4 ready, 9 waiting" without a second call; it is the only reason this
/// read computes a schedule at all.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanView {
    pub id: String,
    /// Kebab-case, unique in the store, and what `orrery plan --plan \<key>` takes.
    pub key: String,
    /// The plan's name. `title` here to match every other view's naming.
    pub title: String,
    pub description: String,
    pub status: PlanStatus,
    /// Requests that contributed work items, oldest first.
    pub request_ids: Vec<String>,
    /// How many items sit in each classification. Every item is in exactly one.
    pub counts: IndexMap<ItemClassification, i64>,
    pub risk_matrix: RiskMatrixView,
    pub policy: PlanViewPolicy,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlansListParams {}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlansListResult {
    /// Oldest first, by creation.
    pub plans: Vec<PlanView>,
    pub as_of: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanGetParams {
    pub plan_id: String,
}

/// The plan and its counts - deliberately not the snapshot. Items, dependencies, risks,
/// decisions and the journal are five paged calls of their own, because a plan that has run
/// for a month would otherwise ship its whole history to draw a header.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanGetResult {
    pub plan: PlanView,
    pub as_of: String,
}

/// One row of the schedule table: the work item, where the scheduler put it, why it is in
/// that order, what it is exposed to, and which run is holding it.
///
/// `classification`, `priority` and `risk` all come off one `computeSchedule` over the whole
/// plan, so they agree with `schedule.get` and with `schedule.explain` by construction.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanItemView {
    pub id: String,
    pub slug: String,
    pub title: String,
    pub status: String,
    /// The request this item was decomposed from; the table groups by it.
    pub request_id: String,
    pub kind: String,
    pub priority_band: WorkItemPriority,
    pub classification: ItemClassification,
    /// Present for every unsettled item; a settled one is not in the ordering.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority: Option<ItemPriorityView>,
    pub risk: RiskExposureView,
    /// The run holding this item's claim, when one does. A claim outlives its run (#88).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claim: Option<PlanItemViewClaim>,
    /// The run that most recently advanced the item, as the work item records it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    /// Why the plan is not dispatching it, when the plan wrote one down.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deferred_reason: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

impl PlanItemView {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: String,
        slug: String,
        title: String,
        status: String,
        request_id: String,
        kind: String,
        priority_band: WorkItemPriority,
        classification: ItemClassification,
        risk: RiskExposureView,
        created_at: String,
        updated_at: String,
    ) -> Self {
        Self {
            id,
            slug,
            title,
            status,
            request_id,
            kind,
            priority_band,
            classification,
            priority: None,
            risk,
            claim: None,
            run_id: None,
            deferred_reason: None,
            created_at,
            updated_at,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemsListParams {
    pub plan_id: String,
    /// Keep only these work-item statuses. Empty or absent means all of them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<Vec<WorkItemStatus>>,
    /// Keep only these schedule classifications.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub classification: Option<Vec<ItemClassification>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    /// Case-insensitive substring of the slug or the title - the table's text filter.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    pub limit: i64,
    pub offset: i64,
}

impl ItemsListParams {
    /// The fields without a default. The others have theirs.
    pub fn new(plan_id: String) -> Self {
        Self {
            plan_id,
            status: None,
            classification: None,
            request_id: None,
            text: None,
            limit: 200,
            offset: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemsListResult {
    /// In schedule order: ready first and best first, then running, waiting, held, unschedulable, settled.
    pub items: Vec<PlanItemView>,
    /// How many items match the filter, so a client can page without asking again.
    pub total: i64,
    pub as_of: String,
}

/// The schedule as `compactSchedule` renders it, plus the work-item id on every entry.
///
/// The compact form is slug-based because it goes into prompts and run vars, where a slug is
/// the name an agent uses. A screen needs to *link*, so the id travels beside it; `waves`,
/// `criticalPath`, `cycles`, `running`, `done` and `failed` stay slugs, since those are
/// orderings a person reads rather than rows to click.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleView {
    pub plan_id: String,
    pub computed_at: String,
    pub strategy: SchedulingStrategy,
    /// Dispatchable now, best first. `reasons` is why it is in this position.
    pub ready: Vec<ScheduleViewReady>,
    pub running: Vec<String>,
    /// `on` is one line per unmet dependency, in `core`'s own words.
    pub waiting: Vec<ScheduleViewWaiting>,
    /// Held above the plan's risk appetite; `level` is the exposure that holds it.
    pub held: Vec<ScheduleViewHeld>,
    /// Cannot run at all: a cycle, or a failed blocking dependency.
    pub unschedulable: Vec<ScheduleViewUnschedulable>,
    pub done: Vec<String>,
    pub failed: Vec<String>,
    /// Topological layers over every unsettled item: the plan view, not the dispatch order.
    pub waves: Vec<Vec<String>>,
    pub critical_path: Vec<String>,
    /// In the plan's estimate units. **Not** a duration and not an ETA (#174).
    pub critical_path_length: f64,
    /// Cycles among `blocks` edges; every item in one is unschedulable.
    pub cycles: Vec<Vec<String>>,
    pub risk: ScheduleViewRisk,
    pub open_decisions: Vec<ScheduleViewOpenDecisions>,
    pub as_of: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleGetParams {
    pub plan_id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleGetResult {
    pub schedule: ScheduleView,
    pub as_of: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleExplainParams {
    pub plan_id: String,
    /// The work item's id or its slug - `PlanService.requireItem` takes either.
    pub work_item_id: String,
}

/// The lines `orrery plan explain \<slug>` prints, in the same order and word for word: the
/// item's position, what it waits on, why it is held, its priority reasons, the critical path
/// and the wave, then one line per dependency and one per risk that names it.
///
/// They are strings and not a structure on purpose. The explanation is the scheduler's own
/// account of its decision; giving a client the parts to re-sentence would let the popover and
/// the terminal disagree about why an item is blocked, which is the one thing this method
/// exists to prevent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleExplainResult {
    pub lines: Vec<String>,
    pub as_of: String,
}

/// What a dependency points at. The three kinds the plan knows, each resolved for display.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum DependencyTargetView {
    WorkItem(DependencyTargetViewWorkItem),
    Decision(DependencyTargetViewDecision),
    External(DependencyTargetViewExternal),
}

impl<'de> Deserialize<'de> for DependencyTargetView {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("kind").and_then(Value::as_str) {
            Some("work-item") => types::read(value).map(Self::WorkItem),
            Some("decision") => types::read(value).map(Self::Decision),
            Some("external") => types::read(value).map(Self::External),
            _ => Err(types::unknown_tag("DependencyTargetView", "kind", &value)),
        }
    }
}

impl DependencyTargetView {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::WorkItem(_) => "work-item",
            Self::Decision(_) => "decision",
            Self::External(_) => "external",
        }
    }
}

impl From<DependencyTargetViewWorkItem> for DependencyTargetView {
    fn from(value: DependencyTargetViewWorkItem) -> Self {
        Self::WorkItem(value)
    }
}

impl From<DependencyTargetViewDecision> for DependencyTargetView {
    fn from(value: DependencyTargetViewDecision) -> Self {
        Self::Decision(value)
    }
}

impl From<DependencyTargetViewExternal> for DependencyTargetView {
    fn from(value: DependencyTargetViewExternal) -> Self {
        Self::External(value)
    }
}

/// One dependency, with the scheduler's *live* evaluation beside the stored status.
///
/// The two can differ, and that is the point: `status` is what was last written to the
/// document, `evaluation` is what `computeSchedule` decided against the plan as it stands
/// now. A dependency whose upstream finished a second ago is `open` and `satisfied`
/// respectively until `reconcile` catches up, and a screen should show the live one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DependencyView {
    pub id: String,
    /// The dependent work item.
    pub from: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_slug: Option<String>,
    pub target: DependencyTargetView,
    pub r#type: DependencyType,
    /// The dependent's phase by which it must hold; `start` means before dispatch.
    pub required_by: String,
    pub status: DependencyStatus,
    pub evaluation: DependencyViewEvaluation,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rationale: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolution: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

impl DependencyView {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: String,
        from: String,
        target: DependencyTargetView,
        r#type: DependencyType,
        required_by: String,
        status: DependencyStatus,
        evaluation: DependencyViewEvaluation,
        created_at: String,
        updated_at: String,
    ) -> Self {
        Self {
            id,
            from,
            from_slug: None,
            target,
            r#type,
            required_by,
            status,
            evaluation,
            rationale: None,
            resolution: None,
            resolved_at: None,
            created_at,
            updated_at,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DependenciesListParams {
    pub plan_id: String,
    /// Only the dependencies *of* this item (its `from` side). Id or slug.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work_item_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<Vec<DependencyStatus>>,
}

impl DependenciesListParams {
    /// The fields without a default. The others have theirs.
    pub fn new(plan_id: String) -> Self {
        Self {
            plan_id,
            work_item_id: None,
            status: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DependenciesListResult {
    /// Oldest first.
    pub dependencies: Vec<DependencyView>,
    pub as_of: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RiskView {
    pub id: String,
    pub key: String,
    pub title: String,
    pub description: String,
    pub category: RiskCategory,
    /// 1..`matrix.scale`.
    pub likelihood: i64,
    pub impact: i64,
    /// likelihood x impact, and where that sits on the plan's matrix.
    pub score: f64,
    pub level: RiskLevel,
    pub status: RiskStatus,
    /// True while the risk counts towards exposure (`open`, `mitigating`, `realized`).
    pub open: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mitigation: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub contingency: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    pub triggers: Vec<String>,
    /// Work items exposed to it.
    pub affects: Vec<ItemRef>,
    /// Work items whose delivery reduces it.
    pub mitigated_by: Vec<ItemRef>,
    pub created_at: String,
    pub updated_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closed_at: Option<String>,
}

impl RiskView {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: String,
        key: String,
        title: String,
        description: String,
        category: RiskCategory,
        likelihood: i64,
        impact: i64,
        score: f64,
        level: RiskLevel,
        status: RiskStatus,
        open: bool,
        triggers: Vec<String>,
        affects: Vec<ItemRef>,
        mitigated_by: Vec<ItemRef>,
        created_at: String,
        updated_at: String,
    ) -> Self {
        Self {
            id,
            key,
            title,
            description,
            category,
            likelihood,
            impact,
            score,
            level,
            status,
            open,
            mitigation: None,
            contingency: None,
            owner: None,
            triggers,
            affects,
            mitigated_by,
            created_at,
            updated_at,
            closed_at: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RisksListParams {
    pub plan_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<Vec<RiskStatus>>,
    /// Only risks that affect this item (id or slug).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work_item_id: Option<String>,
}

impl RisksListParams {
    /// The fields without a default. The others have theirs.
    pub fn new(plan_id: String) -> Self {
        Self {
            plan_id,
            status: None,
            work_item_id: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RisksListResult {
    /// Highest score first.
    pub risks: Vec<RiskView>,
    pub matrix: RiskMatrixView,
    /// The plan's `policy.riskAppetite`: exposure above it holds an item.
    pub appetite: RiskLevel,
    pub as_of: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecisionView {
    pub id: String,
    pub key: String,
    pub title: String,
    pub question: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    pub status: DecisionStatus,
    pub criteria: Vec<DecisionCriterion>,
    pub options: Vec<DecisionOption>,
    /// Option scores run 0..`scale`.
    pub scale: i64,
    /// The weighted matrix: ranking, recommendation, margin and the pivotal criteria.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<DecisionMatrixResult>,
    /// True when `result` was computed for this read rather than stored: the decision has never
    /// been evaluated or decided, so the daemon ran the matrix to show what it would recommend.
    /// Absent when `result` is the stored one, or when there is no result at all.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result_is_preview: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chosen: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decided_by: Option<DecisionViewDecidedBy>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rationale: Option<String>,
    pub consequences: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supersedes: Option<String>,
    /// When the decision is wanted by, as the decomposition wrote it. It is an input somebody
    /// stated, never a projection: Orrery computes no dates (#174).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub due_by: Option<String>,
    /// The work items this decision gates - the `from` side of every `blocks` dependency
    /// targeting it. `Decision` keeps no copy of this; the dependencies are the truth.
    pub blocks: Vec<ItemRef>,
    pub created_at: String,
    pub updated_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decided_at: Option<String>,
}

impl DecisionView {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: String,
        key: String,
        title: String,
        question: String,
        status: DecisionStatus,
        criteria: Vec<DecisionCriterion>,
        options: Vec<DecisionOption>,
        scale: i64,
        consequences: Vec<String>,
        blocks: Vec<ItemRef>,
        created_at: String,
        updated_at: String,
    ) -> Self {
        Self {
            id,
            key,
            title,
            question,
            context: None,
            status,
            criteria,
            options,
            scale,
            result: None,
            result_is_preview: None,
            chosen: None,
            decided_by: None,
            rationale: None,
            consequences,
            supersedes: None,
            due_by: None,
            blocks,
            created_at,
            updated_at,
            decided_at: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecisionsListParams {
    pub plan_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<Vec<DecisionStatus>>,
}

impl DecisionsListParams {
    /// The fields without a default. The others have theirs.
    pub fn new(plan_id: String) -> Self {
        Self { plan_id, status: None }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecisionsListResult {
    /// Oldest first.
    pub decisions: Vec<DecisionView>,
    pub as_of: String,
}

/// One plan journal entry. `payload` travels as the journal recorded it - the entry types are
/// `core`'s `PlanEvent` union and a client that wants a particular one narrows on `type` -
/// and `summary` is the same one-line rendering `orrery plan journal` prints, so a timeline row
/// needs no second fold of a payload shape it would have to keep in step.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanJournalEntryView {
    pub id: String,
    /// Per-plan, monotonic, gap-free: the cursor this method pages by.
    pub seq: i64,
    pub plan_id: String,
    pub at: String,
    pub r#type: String,
    pub origin: PlanOrigin,
    pub payload: IndexMap<String, Value>,
    /// One line, slugs resolved. What the CLI prints in its last column.
    pub summary: String,
}

/// One page of the plan journal, with `runs.events`'s cursor semantics: `after` walks forward
/// from a sequence number, `before` walks back to the `limit` entries immediately preceding
/// one, and either way the page reads oldest first. Giving both is an error - a page has one
/// anchor.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JournalListParams {
    pub plan_id: String,
    /// Entries with `seq` greater than this, oldest first.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<i64>,
    /// Entries with `seq` less than this: the `limit` immediately before it, still oldest first.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<i64>,
    /// Only these entry types. An unknown type matches nothing rather than failing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub types: Option<Vec<String>>,
    pub limit: i64,
}

impl JournalListParams {
    /// The fields without a default. The others have theirs.
    pub fn new(plan_id: String) -> Self {
        Self {
            plan_id,
            after: None,
            before: None,
            types: None,
            limit: 200,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JournalListResult {
    /// Oldest first, whichever direction the page was taken in.
    pub entries: Vec<PlanJournalEntryView>,
    /// Pass as `after` for the next page forward; absent when the page is empty.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<i64>,
    /// Pass as `before` for the next page backward; absent when the page is empty.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prev_cursor: Option<i64>,
    /// Whether the journal continues past this page, in the direction it was taken.
    pub has_more: bool,
    /// The highest sequence number in the plan's journal, filter or no filter.
    pub last_seq: i64,
    pub as_of: String,
}

impl JournalListResult {
    /// The fields without a default. The others have theirs.
    pub fn new(entries: Vec<PlanJournalEntryView>, has_more: bool, last_seq: i64, as_of: String) -> Self {
        Self {
            entries,
            next_cursor: None,
            prev_cursor: None,
            has_more,
            last_seq,
            as_of,
        }
    }
}

orrery_schema::string_enum! {
    pub enum RiskExposureViewLevel {
        Low = "low",
        Medium = "medium",
        High = "high",
        Critical = "critical",
        None = "none",
    }
}

impl From<RiskLevel> for RiskExposureViewLevel {
    fn from(value: RiskLevel) -> Self {
        match value {
            RiskLevel::Low => Self::Low,
            RiskLevel::Medium => Self::Medium,
            RiskLevel::High => Self::High,
            RiskLevel::Critical => Self::Critical,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanViewPolicy {
    pub strategy: SchedulingStrategy,
    pub concurrency: i64,
    /// Highest open-risk level an item may carry and still be dispatched.
    pub risk_appetite: RiskLevel,
}

/// The run holding this item's claim, when one does. A claim outlives its run (#88).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanItemViewClaim {
    pub run_id: String,
}

/// Dispatchable now, best first. `reasons` is why it is in this position.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleViewReady {
    pub work_item_id: String,
    pub slug: String,
    pub score: f64,
    pub reasons: Vec<String>,
}

/// `on` is one line per unmet dependency, in `core`'s own words.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleViewWaiting {
    pub work_item_id: String,
    pub slug: String,
    pub on: Vec<String>,
}

/// Held above the plan's risk appetite; `level` is the exposure that holds it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleViewHeld {
    pub work_item_id: String,
    pub slug: String,
    pub level: ScheduleViewHeldLevel,
    pub reason: String,
}

orrery_schema::string_enum! {
    pub enum ScheduleViewHeldLevel {
        Low = "low",
        Medium = "medium",
        High = "high",
        Critical = "critical",
        None = "none",
    }
}

impl From<RiskLevel> for ScheduleViewHeldLevel {
    fn from(value: RiskLevel) -> Self {
        match value {
            RiskLevel::Low => Self::Low,
            RiskLevel::Medium => Self::Medium,
            RiskLevel::High => Self::High,
            RiskLevel::Critical => Self::Critical,
        }
    }
}

/// Cannot run at all: a cycle, or a failed blocking dependency.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleViewUnschedulable {
    pub work_item_id: String,
    pub slug: String,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleViewRisk {
    pub open: i64,
    pub highest_level: ScheduleViewRiskHighestLevel,
    pub by_level: IndexMap<RiskLevel, i64>,
    pub top: Vec<ScheduleViewRiskTop>,
}

orrery_schema::string_enum! {
    pub enum ScheduleViewRiskHighestLevel {
        Low = "low",
        Medium = "medium",
        High = "high",
        Critical = "critical",
        None = "none",
    }
}

impl From<RiskLevel> for ScheduleViewRiskHighestLevel {
    fn from(value: RiskLevel) -> Self {
        match value {
            RiskLevel::Low => Self::Low,
            RiskLevel::Medium => Self::Medium,
            RiskLevel::High => Self::High,
            RiskLevel::Critical => Self::Critical,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ScheduleViewRiskTop {
    pub key: String,
    pub level: RiskLevel,
    pub score: f64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleViewOpenDecisions {
    pub key: String,
    pub title: String,
    pub blocks: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DependencyTargetViewWorkItem {
    pub work_item_id: String,
    /// The upstream item's slug, when it is still in the plan.
    pub slug: Option<String>,
    /// Set on a stage-level edge: satisfied as soon as the upstream produces this kind.
    pub stage: Option<String>,
}

impl Serialize for DependencyTargetViewWorkItem {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "work-item")?;
        map.serialize_entry("workItemId", &self.work_item_id)?;
        if let Some(value) = &self.slug {
            map.serialize_entry("slug", value)?;
        }
        if let Some(value) = &self.stage {
            map.serialize_entry("stage", value)?;
        }
        map.end()
    }
}

impl DependencyTargetViewWorkItem {
    pub const KIND: &'static str = "work-item";
}

impl DependencyTargetViewWorkItem {
    /// The fields without a default. The others have theirs.
    pub fn new(work_item_id: String) -> Self {
        Self {
            work_item_id,
            slug: None,
            stage: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DependencyTargetViewDecision {
    pub decision_id: String,
    pub key: Option<String>,
}

impl Serialize for DependencyTargetViewDecision {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "decision")?;
        map.serialize_entry("decisionId", &self.decision_id)?;
        if let Some(value) = &self.key {
            map.serialize_entry("key", value)?;
        }
        map.end()
    }
}

impl DependencyTargetViewDecision {
    pub const KIND: &'static str = "decision";
}

impl DependencyTargetViewDecision {
    /// The fields without a default. The others have theirs.
    pub fn new(decision_id: String) -> Self {
        Self { decision_id, key: None }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DependencyTargetViewExternal {
    pub key: String,
    pub description: Option<String>,
}

impl Serialize for DependencyTargetViewExternal {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "external")?;
        map.serialize_entry("key", &self.key)?;
        if let Some(value) = &self.description {
            map.serialize_entry("description", value)?;
        }
        map.end()
    }
}

impl DependencyTargetViewExternal {
    pub const KIND: &'static str = "external";
}

impl DependencyTargetViewExternal {
    /// The fields without a default. The others have theirs.
    pub fn new(key: String) -> Self {
        Self { key, description: None }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DependencyViewEvaluation {
    pub state: DependencyViewEvaluationState,
    /// One line a person can read: "waiting for auth-api to produce spec".
    pub detail: String,
}

orrery_schema::string_enum! {
    pub enum DependencyViewEvaluationState {
        Satisfied = "satisfied",
        Waiting = "waiting",
        Failed = "failed",
        Waived = "waived",
    }
}

orrery_schema::string_enum! {
    pub enum DecisionViewDecidedBy {
        Matrix = "matrix",
        Agent = "agent",
        Human = "human",
    }
}

/// `ItemClassificationSchema`
pub static ITEM_CLASSIFICATION_SCHEMA: Schema = Schema::at(&super::GRAPH, 309);
/// `ItemRefSchema`
pub static ITEM_REF_SCHEMA: Schema = Schema::at(&super::GRAPH, 310);
/// `RiskMatrixViewSchema`
pub static RISK_MATRIX_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 311);
/// `ScoredRiskViewSchema`
pub static SCORED_RISK_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 312);
/// `RiskExposureViewSchema`
pub static RISK_EXPOSURE_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 316);
/// `ItemPriorityViewSchema`
pub static ITEM_PRIORITY_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 317);
/// `PlanViewSchema`
pub static PLAN_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 320);
/// `PlansListParamsSchema`
pub static PLANS_LIST_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 321);
/// `PlansListResultSchema`
pub static PLANS_LIST_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 323);
/// `PlanGetParamsSchema`
pub static PLAN_GET_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 324);
/// `PlanGetResultSchema`
pub static PLAN_GET_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 325);
/// `PlanItemViewSchema`
pub static PLAN_ITEM_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 329);
/// `ItemsListParamsSchema`
pub static ITEMS_LIST_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 334);
/// `ItemsListResultSchema`
pub static ITEMS_LIST_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 336);
/// `ScheduleViewSchema`
pub static SCHEDULE_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 352);
/// `ScheduleGetParamsSchema`
pub static SCHEDULE_GET_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 353);
/// `ScheduleGetResultSchema`
pub static SCHEDULE_GET_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 354);
/// `ScheduleExplainParamsSchema`
pub static SCHEDULE_EXPLAIN_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 355);
/// `ScheduleExplainResultSchema`
pub static SCHEDULE_EXPLAIN_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 356);
/// `DependencyTargetViewSchema`
pub static DEPENDENCY_TARGET_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 363);
/// `DependencyViewSchema`
pub static DEPENDENCY_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 366);
/// `DependenciesListParamsSchema`
pub static DEPENDENCIES_LIST_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 369);
/// `DependenciesListResultSchema`
pub static DEPENDENCIES_LIST_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 371);
/// `RiskViewSchema`
pub static RISK_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 373);
/// `RisksListParamsSchema`
pub static RISKS_LIST_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 376);
/// `RisksListResultSchema`
pub static RISKS_LIST_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 378);
/// `DecisionViewSchema`
pub static DECISION_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 384);
/// `DecisionsListParamsSchema`
pub static DECISIONS_LIST_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 387);
/// `DecisionsListResultSchema`
pub static DECISIONS_LIST_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 389);
/// `PlanJournalEntryViewSchema`
pub static PLAN_JOURNAL_ENTRY_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 390);
/// `JournalListParamsSchema`
pub static JOURNAL_LIST_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 391);
/// `JournalListResultSchema`
pub static JOURNAL_LIST_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 393);
orrery_schema::parsed!(ItemRef, ITEM_REF_SCHEMA);
orrery_schema::parsed!(RiskMatrixView, RISK_MATRIX_VIEW_SCHEMA);
orrery_schema::parsed!(ScoredRiskView, SCORED_RISK_VIEW_SCHEMA);
orrery_schema::parsed!(RiskExposureView, RISK_EXPOSURE_VIEW_SCHEMA);
orrery_schema::parsed!(ItemPriorityView, ITEM_PRIORITY_VIEW_SCHEMA);
orrery_schema::parsed!(PlanView, PLAN_VIEW_SCHEMA);
orrery_schema::parsed!(PlansListParams, PLANS_LIST_PARAMS_SCHEMA);
orrery_schema::parsed!(PlansListResult, PLANS_LIST_RESULT_SCHEMA);
orrery_schema::parsed!(PlanGetParams, PLAN_GET_PARAMS_SCHEMA);
orrery_schema::parsed!(PlanGetResult, PLAN_GET_RESULT_SCHEMA);
orrery_schema::parsed!(PlanItemView, PLAN_ITEM_VIEW_SCHEMA);
orrery_schema::parsed!(ItemsListParams, ITEMS_LIST_PARAMS_SCHEMA);
orrery_schema::parsed!(ItemsListResult, ITEMS_LIST_RESULT_SCHEMA);
orrery_schema::parsed!(ScheduleView, SCHEDULE_VIEW_SCHEMA);
orrery_schema::parsed!(ScheduleGetParams, SCHEDULE_GET_PARAMS_SCHEMA);
orrery_schema::parsed!(ScheduleGetResult, SCHEDULE_GET_RESULT_SCHEMA);
orrery_schema::parsed!(ScheduleExplainParams, SCHEDULE_EXPLAIN_PARAMS_SCHEMA);
orrery_schema::parsed!(ScheduleExplainResult, SCHEDULE_EXPLAIN_RESULT_SCHEMA);
orrery_schema::parsed!(DependencyTargetView, DEPENDENCY_TARGET_VIEW_SCHEMA);
orrery_schema::parsed!(DependencyView, DEPENDENCY_VIEW_SCHEMA);
orrery_schema::parsed!(DependenciesListParams, DEPENDENCIES_LIST_PARAMS_SCHEMA);
orrery_schema::parsed!(DependenciesListResult, DEPENDENCIES_LIST_RESULT_SCHEMA);
orrery_schema::parsed!(RiskView, RISK_VIEW_SCHEMA);
orrery_schema::parsed!(RisksListParams, RISKS_LIST_PARAMS_SCHEMA);
orrery_schema::parsed!(RisksListResult, RISKS_LIST_RESULT_SCHEMA);
orrery_schema::parsed!(DecisionView, DECISION_VIEW_SCHEMA);
orrery_schema::parsed!(DecisionsListParams, DECISIONS_LIST_PARAMS_SCHEMA);
orrery_schema::parsed!(DecisionsListResult, DECISIONS_LIST_RESULT_SCHEMA);
orrery_schema::parsed!(PlanJournalEntryView, PLAN_JOURNAL_ENTRY_VIEW_SCHEMA);
orrery_schema::parsed!(JournalListParams, JOURNAL_LIST_PARAMS_SCHEMA);
orrery_schema::parsed!(JournalListResult, JOURNAL_LIST_RESULT_SCHEMA);
