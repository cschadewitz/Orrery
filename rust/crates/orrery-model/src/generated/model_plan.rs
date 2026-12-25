//! Generated from packages/core/src/model/plan.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

pub const RISK_LEVELS: &[&str] = &["low", "medium", "high", "critical"];

pub const DEFAULT_RISK_SCALE: i64 = 5;

pub const MAX_RISK_SCALE: i64 = 10;

/// Statuses that count towards an item's exposure. `realized` is deliberately
/// open: the harm is happening, so exposed items stay held above the appetite
/// until a human closes or accepts the risk. `mitigated`, `accepted` and
/// `closed` no longer count.
pub const OPEN_RISK_STATUSES: &[&str] = &["open", "mitigating", "realized"];

/// The longest plan key; `slugify` (plan/signals.ts) truncates to the same bound.
pub const SLUG_MAX_LENGTH: i64 = 48;

/// The dependent's phase by which the dependency must be satisfied. `start` = before dispatch.
pub const DEPENDENCY_START_PHASE: &str = "start";

/// The type of [`DEFAULT_SCHEDULING_POLICY`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DefaultSchedulingPolicy {
    pub strategy: &'static str,
    pub concurrency: i64,
    pub risk_appetite: &'static str,
    pub hold_above_appetite: bool,
    pub mitigate_first: bool,
    pub order_soft_dependencies: bool,
}

pub const DEFAULT_SCHEDULING_POLICY: DefaultSchedulingPolicy = DefaultSchedulingPolicy {
    strategy: "critical-path",
    concurrency: 2,
    risk_appetite: "high",
    hold_above_appetite: true,
    mitigate_first: true,
    order_soft_dependencies: true,
};

/// The type of [`PRIORITY_RANK`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PriorityRank {
    pub critical: i64,
    pub high: i64,
    pub normal: i64,
    pub low: i64,
}

pub const PRIORITY_RANK: PriorityRank = PriorityRank {
    critical: 3,
    high: 2,
    normal: 1,
    low: 0,
};

/// Where a plan entity came from. Recorded on every entity and journal event.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanOrigin {
    pub kind: PlanOriginKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artifact_id: Option<String>,
    /// Free text: user name, agent id, CLI ...
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
}

impl PlanOrigin {
    /// The fields without a default. The others have theirs.
    pub fn new(kind: PlanOriginKind) -> Self {
        Self {
            kind,
            run_id: None,
            artifact_id: None,
            actor: None,
        }
    }
}

orrery_schema::string_enum! {
    pub enum RiskLevel {
        Low = "low",
        Medium = "medium",
        High = "high",
        Critical = "critical",
    }
}

/// The *minimum* score for each level above `low`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RiskThresholds {
    pub medium: f64,
    pub high: f64,
    pub critical: f64,
}

/// What config files and callers may pass: everything optional; missing thresholds follow `scale`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RiskMatrixInput {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scale: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thresholds: Option<RiskMatrixInputThresholds>,
}

/// A likelihood x impact matrix. Scores are `likelihood * impact` on a 1..scale
/// grid; `thresholds` are the *minimum* score for each level above `low`.
/// Parsing fills thresholds the input leaves out from the scale, then checks
/// that the levels are ordered and that `critical` is reachable on the grid.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RiskMatrixConfig {
    pub scale: i64,
    /// Minimum score for each level above `low`.
    pub thresholds: RiskThresholds,
}

orrery_schema::string_enum! {
    pub enum RiskCategory {
        Technical = "technical",
        Schedule = "schedule",
        Security = "security",
        Dependency = "dependency",
        Operational = "operational",
        Product = "product",
        Compliance = "compliance",
        Other = "other",
    }
}

orrery_schema::string_enum! {
    /// open -> mitigating -> mitigated | accepted | realized -> closed.
    pub enum RiskStatus {
        Open = "open",
        Mitigating = "mitigating",
        Mitigated = "mitigated",
        Accepted = "accepted",
        Realized = "realized",
        Closed = "closed",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Risk {
    pub id: String,
    pub plan_id: String,
    /// Stable key within the plan (e.g. "token-leak"); agents refer to risks by key.
    pub key: String,
    pub title: String,
    pub description: String,
    pub category: RiskCategory,
    /// 1..scale of the plan's risk matrix (PlanService enforces the scale).
    pub likelihood: i64,
    pub impact: i64,
    pub status: RiskStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mitigation: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub contingency: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    /// Observable signals that the risk is materialising.
    pub triggers: Vec<String>,
    /// Work items exposed to this risk.
    pub affects: Vec<String>,
    /// Work items whose delivery reduces this risk (the scheduler can pull them forward).
    pub mitigated_by: Vec<String>,
    pub origin: PlanOrigin,
    pub created_at: String,
    pub updated_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closed_at: Option<String>,
}

impl Risk {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: String,
        plan_id: String,
        key: String,
        title: String,
        likelihood: i64,
        impact: i64,
        origin: PlanOrigin,
        created_at: String,
        updated_at: String,
    ) -> Self {
        Self {
            id,
            plan_id,
            key,
            title,
            description: String::new(),
            category: RiskCategory::Technical,
            likelihood,
            impact,
            status: RiskStatus::Open,
            mitigation: None,
            contingency: None,
            owner: None,
            triggers: Vec::new(),
            affects: Vec::new(),
            mitigated_by: Vec::new(),
            origin,
            created_at,
            updated_at,
            closed_at: None,
        }
    }
}

orrery_schema::string_enum! {
    pub enum DecisionStatus {
        Open = "open",
        Decided = "decided",
        Deferred = "deferred",
        Superseded = "superseded",
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DecisionCriterion {
    /// Stable key within the plan (e.g. "token-leak"); agents refer to risks by key.
    pub key: String,
    pub name: String,
    /// Relative importance; any positive number, normalised at evaluation time.
    pub weight: f64,
    /// `maximize`: higher scores are better (default). `minimize`: lower is better (cost, effort).
    pub direction: DecisionCriterionDirection,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

impl DecisionCriterion {
    /// The fields without a default. The others have theirs.
    pub fn new(key: String, name: String) -> Self {
        Self {
            key,
            name,
            weight: 1.0,
            direction: DecisionCriterionDirection::Maximize,
            description: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DecisionOption {
    /// Stable key within the plan (e.g. "token-leak"); agents refer to risks by key.
    pub key: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// criterion key -> score on the matrix scale (0..scale).
    pub scores: IndexMap<String, f64>,
    pub pros: Vec<String>,
    pub cons: Vec<String>,
    /// Risk keys this option introduces or worsens.
    pub risks: Vec<String>,
}

impl DecisionOption {
    /// The fields without a default. The others have theirs.
    pub fn new(key: String, name: String) -> Self {
        Self {
            key,
            name,
            description: None,
            scores: IndexMap::new(),
            pros: Vec::new(),
            cons: Vec::new(),
            risks: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecisionRankingEntry {
    pub option: String,
    /// Weighted sum on the matrix scale.
    pub score: f64,
    /// 0..1 share of the best possible score.
    pub normalized: f64,
    pub by_criterion: IndexMap<String, f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecisionMatrixResult {
    pub ranking: Vec<DecisionRankingEntry>,
    pub recommended: String,
    /// Normalised gap between the first and second option.
    pub margin: f64,
    /// `clear` when margin >= 0.1, `close` when > 0, `tie` otherwise.
    pub confidence: DecisionMatrixResultConfidence,
    /// Criteria whose weight change would flip the recommendation (sensitivity hint).
    pub pivotal_criteria: Vec<String>,
    pub evaluated_at: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Decision {
    pub id: String,
    pub plan_id: String,
    /// Stable key within the plan (e.g. "token-leak"); agents refer to risks by key.
    pub key: String,
    pub title: String,
    pub question: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    pub status: DecisionStatus,
    pub criteria: Vec<DecisionCriterion>,
    pub options: Vec<DecisionOption>,
    /// Score scale used by options (scores are 0..scale).
    pub scale: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<DecisionMatrixResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chosen: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decided_by: Option<DecisionDecidedBy>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rationale: Option<String>,
    /// Follow-ups the choice implies (new work, constraints). Informational.
    pub consequences: Vec<String>,
    /// The work items a decision gates are not stored here: they are the
    /// `Dependency` records targeting it (see `decisionBlocks` in `plan/schedule`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supersedes: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub due_by: Option<String>,
    pub origin: PlanOrigin,
    pub created_at: String,
    pub updated_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decided_at: Option<String>,
}

impl Decision {
    /// The fields without a default. The others have theirs.
    pub fn new(
        id: String,
        plan_id: String,
        key: String,
        title: String,
        origin: PlanOrigin,
        created_at: String,
        updated_at: String,
    ) -> Self {
        Self {
            id,
            plan_id,
            key,
            title,
            question: String::new(),
            context: None,
            status: DecisionStatus::Open,
            criteria: Vec::new(),
            options: Vec::new(),
            scale: 10,
            result: None,
            chosen: None,
            decided_by: None,
            rationale: None,
            consequences: Vec::new(),
            supersedes: None,
            due_by: None,
            origin,
            created_at,
            updated_at,
            decided_at: None,
        }
    }
}

/// What a work item waits for. `stage` on a work-item target makes the
/// dependency *stage-level*: satisfied as soon as the upstream item has produced
/// an artifact of that kind (e.g. its `spec`), which lets downstream design start
/// while upstream is still building.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum DependencyTarget {
    WorkItem(DependencyTargetWorkItem),
    Decision(DependencyTargetDecision),
    External(DependencyTargetExternal),
}

impl<'de> Deserialize<'de> for DependencyTarget {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("kind").and_then(Value::as_str) {
            Some("work-item") => types::read(value).map(Self::WorkItem),
            Some("decision") => types::read(value).map(Self::Decision),
            Some("external") => types::read(value).map(Self::External),
            _ => Err(types::unknown_tag("DependencyTarget", "kind", &value)),
        }
    }
}

impl DependencyTarget {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::WorkItem(_) => "work-item",
            Self::Decision(_) => "decision",
            Self::External(_) => "external",
        }
    }
}

impl From<DependencyTargetWorkItem> for DependencyTarget {
    fn from(value: DependencyTargetWorkItem) -> Self {
        Self::WorkItem(value)
    }
}

impl From<DependencyTargetDecision> for DependencyTarget {
    fn from(value: DependencyTargetDecision) -> Self {
        Self::Decision(value)
    }
}

impl From<DependencyTargetExternal> for DependencyTarget {
    fn from(value: DependencyTargetExternal) -> Self {
        Self::External(value)
    }
}

orrery_schema::string_enum! {
    /// `blocks`: hard ordering, the dependent cannot start (or reach `requiredBy`).
    /// `soft`: preferred ordering; scheduled after when possible, never blocks.
    /// `informs`: no ordering, but the upstream artifacts are handed to the dependent's agents.
    pub enum DependencyType {
        Blocks = "blocks",
        Soft = "soft",
        Informs = "informs",
    }
}

orrery_schema::string_enum! {
    pub enum DependencyStatus {
        Open = "open",
        Satisfied = "satisfied",
        Failed = "failed",
        Waived = "waived",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Dependency {
    pub id: String,
    pub plan_id: String,
    /// The dependent work item.
    pub from: String,
    pub target: DependencyTarget,
    pub r#type: DependencyType,
    pub required_by: String,
    pub status: DependencyStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rationale: Option<String>,
    pub origin: PlanOrigin,
    pub created_at: String,
    pub updated_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved_at: Option<String>,
    /// Why it was satisfied / failed / waived.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolution: Option<String>,
}

impl Dependency {
    /// The fields without a default. The others have theirs.
    pub fn new(
        id: String,
        plan_id: String,
        from: String,
        target: DependencyTarget,
        origin: PlanOrigin,
        created_at: String,
        updated_at: String,
    ) -> Self {
        Self {
            id,
            plan_id,
            from,
            target,
            r#type: DependencyType::Blocks,
            required_by: "start".to_owned(),
            status: DependencyStatus::Open,
            rationale: None,
            origin,
            created_at,
            updated_at,
            resolved_at: None,
            resolution: None,
        }
    }
}

orrery_schema::string_enum! {
    pub enum SchedulingStrategy {
        CriticalPath = "critical-path",
        RiskFirst = "risk-first",
        MostDependents = "most-dependents",
        Fifo = "fifo",
    }
}

/// Weights applied to the normalised priority factors of a work item.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PriorityWeights {
    pub critical_path: f64,
    pub dependents: f64,
    pub risk: f64,
    pub mitigation: f64,
    pub priority: f64,
    pub age: f64,
}

impl Default for PriorityWeights {
    fn default() -> Self {
        Self {
            critical_path: 3.0,
            dependents: 2.0,
            risk: 2.0,
            mitigation: 2.0,
            priority: 1.5,
            age: 0.5,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SchedulingPolicy {
    pub strategy: SchedulingStrategy,
    /// Overrides the strategy's preset weights.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weights: Option<SchedulingPolicyWeights>,
    pub concurrency: i64,
    /// Highest open-risk level an item may carry and still be dispatched without a human accepting the risk.
    pub risk_appetite: RiskLevel,
    /// Hold items whose exposure exceeds the appetite (else only report).
    pub hold_above_appetite: bool,
    /// Pull items that mitigate open high/critical risks forward.
    pub mitigate_first: bool,
    /// Treat `soft` dependencies as ordering hints in wave layout.
    pub order_soft_dependencies: bool,
}

impl Default for SchedulingPolicy {
    fn default() -> Self {
        Self {
            strategy: SchedulingStrategy::CriticalPath,
            weights: None,
            concurrency: 2,
            risk_appetite: RiskLevel::High,
            hold_above_appetite: true,
            mitigate_first: true,
            order_soft_dependencies: true,
        }
    }
}

orrery_schema::string_enum! {
    pub enum PlanStatus {
        Active = "active",
        Paused = "paused",
        Completed = "completed",
        Archived = "archived",
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    pub id: String,
    /// Stable key within the plan (e.g. "token-leak"); agents refer to risks by key.
    pub key: String,
    pub name: String,
    pub description: String,
    pub status: PlanStatus,
    /// Requests that contributed work items, oldest first.
    pub request_ids: Vec<String>,
    pub risk_matrix: RiskMatrixConfig,
    pub policy: SchedulingPolicy,
    pub meta: IndexMap<String, Value>,
    pub created_at: String,
    pub updated_at: String,
}

impl Plan {
    /// The fields without a default. The others have theirs.
    pub fn new(
        id: String,
        key: String,
        name: String,
        risk_matrix: RiskMatrixConfig,
        policy: SchedulingPolicy,
        created_at: String,
        updated_at: String,
    ) -> Self {
        Self {
            id,
            key,
            name,
            description: String::new(),
            status: PlanStatus::Active,
            request_ids: Vec::new(),
            risk_matrix,
            policy,
            meta: IndexMap::new(),
            created_at,
            updated_at,
        }
    }
}

/// Dependency reference as agents write it in front matter (decomposition
/// `dependsOn`, spec `dependencies`). String grammar:
///
/// slug                 blocks, satisfied when the item is done
/// slug@spec            blocks, satisfied once the item produced a `spec`
/// soft:slug            soft ordering
/// informs:slug@spec    hand the upstream spec to this item's agents
/// decision:key         wait for a decision
/// external:key         wait for something outside Orrery (a human satisfies it)
/// ...#build            (suffix) the dependency must hold before this item's `build` phase
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DependencyRefObject {
    /// A reference in the string grammar above. Prefixes/suffixes it carries are honoured.
    pub on: String,
    /// Defaults to the `on` prefix, else `blocks`. Must agree with the prefix when both are given.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub r#type: Option<DependencyType>,
    /// Defaults to the `@stage` in `on`. Must agree with it when both are given.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,
    /// Defaults to the `#phase` in `on`, else `start`. Must agree with it when both are given.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub required_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rationale: Option<String>,
}

impl DependencyRefObject {
    /// The fields without a default. The others have theirs.
    pub fn new(on: String) -> Self {
        Self {
            on,
            r#type: None,
            stage: None,
            required_by: None,
            rationale: None,
        }
    }
}

/// Stored raw references predate grammar validation; retain their readable shape.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum StoredDependencyRef {
    String(String),
    DependencyRefObject(DependencyRefObject),
}

impl<'de> Deserialize<'de> for StoredDependencyRef {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if value.is_string() {
            return types::read(value).map(Self::String);
        }
        if types::only(&value, &["on", "type", "stage", "requiredBy", "rationale"])
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::DependencyRefObject(inner));
        }
        Err(types::no_variant("StoredDependencyRef"))
    }
}

impl From<DependencyRefObject> for StoredDependencyRef {
    fn from(value: DependencyRefObject) -> Self {
        Self::DependencyRefObject(value)
    }
}

/// A risk as agents write it (risk registers, spec front matter, decompositions).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RiskInput {
    /// Stable key within the plan (e.g. "token-leak"); agents refer to risks by key.
    pub key: String,
    pub title: String,
    pub description: String,
    pub category: RiskCategory,
    /// 1..scale of the plan's risk matrix; the plan fills the midpoint when omitted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub likelihood: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub impact: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<RiskStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mitigation: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub contingency: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    pub triggers: Vec<String>,
    /// Work item slugs.
    pub affects: Vec<String>,
    pub mitigated_by: Vec<String>,
}

impl RiskInput {
    /// The fields without a default. The others have theirs.
    pub fn new(key: String, title: String) -> Self {
        Self {
            key,
            title,
            description: String::new(),
            category: RiskCategory::Technical,
            likelihood: None,
            impact: None,
            status: None,
            mitigation: None,
            contingency: None,
            owner: None,
            triggers: Vec::new(),
            affects: Vec::new(),
            mitigated_by: Vec::new(),
        }
    }
}

/// A decision as agents open it (decomposition) or fill it in (decision-matrix artifact).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecisionInput {
    /// Stable key within the plan (e.g. "token-leak"); agents refer to risks by key.
    pub key: String,
    pub title: String,
    pub question: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    pub criteria: Vec<DecisionCriterion>,
    pub options: Vec<DecisionOption>,
    pub scale: i64,
    /// Option key the author picks (overrides the matrix recommendation when valid).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chosen: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rationale: Option<String>,
    pub consequences: Vec<String>,
    /// Work item slugs that must wait for this decision.
    pub blocks: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub due_by: Option<String>,
}

impl DecisionInput {
    /// The fields without a default. The others have theirs.
    pub fn new(key: String, title: String) -> Self {
        Self {
            key,
            title,
            question: String::new(),
            context: None,
            criteria: Vec::new(),
            options: Vec::new(),
            scale: 10,
            chosen: None,
            rationale: None,
            consequences: Vec::new(),
            blocks: Vec::new(),
            due_by: None,
        }
    }
}

/// Front matter of a `risk-register` artifact.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RiskRegister {
    pub risks: Vec<RiskInput>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
}

orrery_schema::string_enum! {
    pub enum WorkItemPriority {
        Critical = "critical",
        High = "high",
        Normal = "normal",
        Low = "low",
    }
}

orrery_schema::string_enum! {
    pub enum PlanOriginKind {
        Decomposition = "decomposition",
        Artifact = "artifact",
        Agent = "agent",
        Human = "human",
        Api = "api",
        System = "system",
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RiskMatrixInputThresholds {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub medium: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub high: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub critical: Option<f64>,
}

/// Kebab-case, at most SLUG_MAX_LENGTH characters, never starting or ending in `-` — what `slugify` produces.
pub type PlanKey = String;

orrery_schema::string_enum! {
    /// `maximize`: higher scores are better (default). `minimize`: lower is better (cost, effort).
    pub enum DecisionCriterionDirection {
        Maximize = "maximize",
        Minimize = "minimize",
    }
}

orrery_schema::string_enum! {
    /// `clear` when margin >= 0.1, `close` when > 0, `tie` otherwise.
    pub enum DecisionMatrixResultConfidence {
        Clear = "clear",
        Close = "close",
        Tie = "tie",
    }
}

orrery_schema::string_enum! {
    pub enum DecisionDecidedBy {
        Matrix = "matrix",
        Agent = "agent",
        Human = "human",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DependencyTargetWorkItem {
    pub work_item_id: String,
    pub stage: Option<String>,
}

impl Serialize for DependencyTargetWorkItem {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "work-item")?;
        map.serialize_entry("workItemId", &self.work_item_id)?;
        if let Some(value) = &self.stage {
            map.serialize_entry("stage", value)?;
        }
        map.end()
    }
}

impl DependencyTargetWorkItem {
    pub const KIND: &'static str = "work-item";
}

impl DependencyTargetWorkItem {
    /// The fields without a default. The others have theirs.
    pub fn new(work_item_id: String) -> Self {
        Self {
            work_item_id,
            stage: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DependencyTargetDecision {
    pub decision_id: String,
}

impl Serialize for DependencyTargetDecision {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "decision")?;
        map.serialize_entry("decisionId", &self.decision_id)?;
        map.end()
    }
}

impl DependencyTargetDecision {
    pub const KIND: &'static str = "decision";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DependencyTargetExternal {
    pub key: String,
    pub description: Option<String>,
}

impl Serialize for DependencyTargetExternal {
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

impl DependencyTargetExternal {
    pub const KIND: &'static str = "external";
}

impl DependencyTargetExternal {
    /// The fields without a default. The others have theirs.
    pub fn new(key: String) -> Self {
        Self { key, description: None }
    }
}

/// Overrides the strategy's preset weights.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SchedulingPolicyWeights {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub critical_path: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dependents: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub risk: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mitigation: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub age: Option<f64>,
}

pub type DependencyRef = StoredDependencyRef;

/// Front matter of a `decision-matrix` artifact (one decision per artifact).
pub type DecisionMatrixArtifact = DecisionInput;

/// `PlanOriginSchema`
pub static PLAN_ORIGIN_SCHEMA: Schema = Schema::at(&super::GRAPH, 267);
/// `RiskLevelSchema`
pub static RISK_LEVEL_SCHEMA: Schema = Schema::at(&super::GRAPH, 268);
/// `RiskThresholdsSchema`
pub static RISK_THRESHOLDS_SCHEMA: Schema = Schema::at(&super::GRAPH, 269);
/// `RiskMatrixInputSchema`
pub static RISK_MATRIX_INPUT_SCHEMA: Schema = Schema::at(&super::GRAPH, 274);
/// `RiskMatrixConfigSchema`
pub static RISK_MATRIX_CONFIG_SCHEMA: Schema = Schema::at(&super::GRAPH, 278);
/// `RiskCategorySchema`
pub static RISK_CATEGORY_SCHEMA: Schema = Schema::at(&super::GRAPH, 279);
/// `RiskStatusSchema`
pub static RISK_STATUS_SCHEMA: Schema = Schema::at(&super::GRAPH, 280);
/// `PlanKeySchema`
pub static PLAN_KEY_SCHEMA: Schema = Schema::at(&super::GRAPH, 281);
/// `RiskSchema`
pub static RISK_SCHEMA: Schema = Schema::at(&super::GRAPH, 285);
/// `DecisionStatusSchema`
pub static DECISION_STATUS_SCHEMA: Schema = Schema::at(&super::GRAPH, 286);
/// `DecisionCriterionSchema`
pub static DECISION_CRITERION_SCHEMA: Schema = Schema::at(&super::GRAPH, 290);
/// `DecisionOptionSchema`
pub static DECISION_OPTION_SCHEMA: Schema = Schema::at(&super::GRAPH, 294);
/// `DecisionRankingEntrySchema`
pub static DECISION_RANKING_ENTRY_SCHEMA: Schema = Schema::at(&super::GRAPH, 295);
/// `DecisionMatrixResultSchema`
pub static DECISION_MATRIX_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 298);
/// `DecisionSchema`
pub static DECISION_SCHEMA: Schema = Schema::at(&super::GRAPH, 309);
/// `DependencyTargetSchema`
pub static DEPENDENCY_TARGET_SCHEMA: Schema = Schema::at(&super::GRAPH, 316);
/// `DependencyTypeSchema`
pub static DEPENDENCY_TYPE_SCHEMA: Schema = Schema::at(&super::GRAPH, 317);
/// `DependencyStatusSchema`
pub static DEPENDENCY_STATUS_SCHEMA: Schema = Schema::at(&super::GRAPH, 318);
/// `DependencySchema`
pub static DEPENDENCY_SCHEMA: Schema = Schema::at(&super::GRAPH, 322);
/// `SchedulingStrategySchema`
pub static SCHEDULING_STRATEGY_SCHEMA: Schema = Schema::at(&super::GRAPH, 323);
/// `PriorityWeightsSchema`
pub static PRIORITY_WEIGHTS_SCHEMA: Schema = Schema::at(&super::GRAPH, 328);
/// `SchedulingPolicySchema`
pub static SCHEDULING_POLICY_SCHEMA: Schema = Schema::at(&super::GRAPH, 339);
/// `PlanStatusSchema`
pub static PLAN_STATUS_SCHEMA: Schema = Schema::at(&super::GRAPH, 340);
/// `PlanSchema`
pub static PLAN_SCHEMA: Schema = Schema::at(&super::GRAPH, 346);
/// `DependencyRefObjectSchema`
pub static DEPENDENCY_REF_OBJECT_SCHEMA: Schema = Schema::at(&super::GRAPH, 348);
/// `StoredDependencyRefSchema`
pub static STORED_DEPENDENCY_REF_SCHEMA: Schema = Schema::at(&super::GRAPH, 349);
/// `DependencyRefSchema`
pub static DEPENDENCY_REF_SCHEMA: Schema = Schema::at(&super::GRAPH, 350);
/// `RiskInputSchema`
pub static RISK_INPUT_SCHEMA: Schema = Schema::at(&super::GRAPH, 353);
/// `DecisionInputSchema`
pub static DECISION_INPUT_SCHEMA: Schema = Schema::at(&super::GRAPH, 354);
/// `RiskRegisterSchema`
pub static RISK_REGISTER_SCHEMA: Schema = Schema::at(&super::GRAPH, 357);
/// `DecisionMatrixArtifactSchema`
pub static DECISION_MATRIX_ARTIFACT_SCHEMA: Schema = Schema::at(&super::GRAPH, 354);
/// `WorkItemPrioritySchema`
pub static WORK_ITEM_PRIORITY_SCHEMA: Schema = Schema::at(&super::GRAPH, 358);
orrery_schema::parsed!(PlanOrigin, PLAN_ORIGIN_SCHEMA);
orrery_schema::parsed!(RiskThresholds, RISK_THRESHOLDS_SCHEMA);
orrery_schema::parsed!(RiskMatrixInput, RISK_MATRIX_INPUT_SCHEMA);
orrery_schema::parsed!(RiskMatrixConfig, RISK_MATRIX_CONFIG_SCHEMA);
orrery_schema::parsed!(Risk, RISK_SCHEMA);
orrery_schema::parsed!(DecisionCriterion, DECISION_CRITERION_SCHEMA);
orrery_schema::parsed!(DecisionOption, DECISION_OPTION_SCHEMA);
orrery_schema::parsed!(DecisionRankingEntry, DECISION_RANKING_ENTRY_SCHEMA);
orrery_schema::parsed!(DecisionMatrixResult, DECISION_MATRIX_RESULT_SCHEMA);
orrery_schema::parsed!(Decision, DECISION_SCHEMA);
orrery_schema::parsed!(DependencyTarget, DEPENDENCY_TARGET_SCHEMA);
orrery_schema::parsed!(Dependency, DEPENDENCY_SCHEMA);
orrery_schema::parsed!(PriorityWeights, PRIORITY_WEIGHTS_SCHEMA);
orrery_schema::parsed!(SchedulingPolicy, SCHEDULING_POLICY_SCHEMA);
orrery_schema::parsed!(Plan, PLAN_SCHEMA);
orrery_schema::parsed!(DependencyRefObject, DEPENDENCY_REF_OBJECT_SCHEMA);
orrery_schema::parsed!(StoredDependencyRef, STORED_DEPENDENCY_REF_SCHEMA);
orrery_schema::parsed!(RiskInput, RISK_INPUT_SCHEMA);
orrery_schema::parsed!(DecisionInput, DECISION_INPUT_SCHEMA);
orrery_schema::parsed!(RiskRegister, RISK_REGISTER_SCHEMA);
