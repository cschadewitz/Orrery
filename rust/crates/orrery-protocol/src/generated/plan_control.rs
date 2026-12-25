//! Generated from packages/protocol/src/plan-control.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;

use super::plan::{DecisionView, DependencyView, RiskView};
use orrery_model::generated::model_plan::RiskStatus;

pub const DEPENDENCIES_WAIVE_METHOD: &str = "dependencies.waive";

pub const DECISIONS_DECIDE_METHOD: &str = "decisions.decide";

pub const DECISIONS_REOPEN_METHOD: &str = "decisions.reopen";

pub const RISKS_UPDATE_METHOD: &str = "risks.update";

/// Waive a dependency: a person saying "this no longer has to hold". It is the one dependency
/// status a human sets - `satisfied` and `failed` are the scheduler's to decide from the plan
/// - and it is irreversible from here on the same grounds `orrery plan waive` is: the way back
/// is to add the dependency again, which the journal then shows as two acts and not one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DependenciesWaiveParams {
    pub plan_id: String,
    pub dependency_id: String,
    /// Why. Recorded as the dependency's `resolution` and shown wherever it is explained.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rationale: Option<String>,
}

impl DependenciesWaiveParams {
    /// The fields without a default. The others have theirs.
    pub fn new(plan_id: String, dependency_id: String) -> Self {
        Self {
            plan_id,
            dependency_id,
            rationale: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DependenciesWaiveResult {
    /// The dependency as it now stands, with the live evaluation recomputed.
    pub dependency: DependencyView,
    pub as_of: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecisionsDecideParams {
    pub plan_id: String,
    /// The decision's key within the plan, or its id.
    pub key: String,
    /// An option's `key`. It must be one the decision offers; the daemon does not invent one.
    pub option: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rationale: Option<String>,
}

impl DecisionsDecideParams {
    /// The fields without a default. The others have theirs.
    pub fn new(plan_id: String, key: String, option: String) -> Self {
        Self {
            plan_id,
            key,
            option,
            rationale: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecisionsDecideResult {
    pub decision: DecisionView,
    /// What was recorded. Equal to `option`; present so a caller need not re-read the view.
    pub choice: String,
    /// What the weighted matrix would have chosen, when the decision has one. A person is
    /// entitled to decide against it, and a client that shows the disagreement is showing
    /// something true rather than warning about it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recommended: Option<String>,
    pub as_of: String,
}

impl DecisionsDecideResult {
    /// The fields without a default. The others have theirs.
    pub fn new(decision: DecisionView, choice: String, as_of: String) -> Self {
        Self {
            decision,
            choice,
            recommended: None,
            as_of,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecisionsReopenParams {
    pub plan_id: String,
    pub key: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecisionsReopenResult {
    pub decision: DecisionView,
    /// The dependencies this reopened - every `satisfied` one that was satisfied *by* the
    /// choice. They are back to `open`, so the items they gate stop being dispatchable, which
    /// is the consequence a person has to see before they reopen anything.
    pub reopened_dependency_ids: Vec<String>,
    pub as_of: String,
}

/// Move a risk along its lifecycle: `open -> mitigating -> mitigated | accepted | realized ->
/// closed`. Accepting one is how an item held above the plan's appetite is released without
/// changing the appetite, which is why this is a write the palette needs and not an admin
/// task.
///
/// Only `status` may be set from here. A risk's likelihood and impact are ratings the
/// decomposition or a human author gave it, and re-scoring one from a list is the kind of
/// change that wants the whole record in front of it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RisksUpdateParams {
    pub plan_id: String,
    /// The risk's key within the plan, or its id.
    pub key: String,
    pub status: RiskStatus,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RisksUpdateResult {
    pub risk: RiskView,
    pub as_of: String,
}

/// `DependenciesWaiveParamsSchema`
pub static DEPENDENCIES_WAIVE_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1819);
/// `DependenciesWaiveResultSchema`
pub static DEPENDENCIES_WAIVE_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1820);
/// `DecisionsDecideParamsSchema`
pub static DECISIONS_DECIDE_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1821);
/// `DecisionsDecideResultSchema`
pub static DECISIONS_DECIDE_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1822);
/// `DecisionsReopenParamsSchema`
pub static DECISIONS_REOPEN_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1823);
/// `DecisionsReopenResultSchema`
pub static DECISIONS_REOPEN_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1824);
/// `RisksUpdateParamsSchema`
pub static RISKS_UPDATE_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1825);
/// `RisksUpdateResultSchema`
pub static RISKS_UPDATE_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1826);
orrery_schema::parsed!(DependenciesWaiveParams, DEPENDENCIES_WAIVE_PARAMS_SCHEMA);
orrery_schema::parsed!(DependenciesWaiveResult, DEPENDENCIES_WAIVE_RESULT_SCHEMA);
orrery_schema::parsed!(DecisionsDecideParams, DECISIONS_DECIDE_PARAMS_SCHEMA);
orrery_schema::parsed!(DecisionsDecideResult, DECISIONS_DECIDE_RESULT_SCHEMA);
orrery_schema::parsed!(DecisionsReopenParams, DECISIONS_REOPEN_PARAMS_SCHEMA);
orrery_schema::parsed!(DecisionsReopenResult, DECISIONS_REOPEN_RESULT_SCHEMA);
orrery_schema::parsed!(RisksUpdateParams, RISKS_UPDATE_PARAMS_SCHEMA);
orrery_schema::parsed!(RisksUpdateResult, RISKS_UPDATE_RESULT_SCHEMA);
