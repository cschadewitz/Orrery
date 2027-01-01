//! Generated from packages/engine/src/plan/nodes.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;

use orrery_model::generated::model_plan::{RiskLevel, SchedulingStrategy};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PolicyOverrides {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub strategy: Option<SchedulingStrategy>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weights: Option<PolicyOverridesWeights>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub concurrency: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub risk_appetite: Option<RiskLevel>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hold_above_appetite: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mitigate_first: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub order_soft_dependencies: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanRegisterNode {
    pub artifact: String,
    pub plan: Option<String>,
    pub plan_name: Option<String>,
}

impl Serialize for PlanRegisterNode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("type", "custom:plan-register")?;
        map.serialize_entry("artifact", &self.artifact)?;
        if let Some(value) = &self.plan {
            map.serialize_entry("plan", value)?;
        }
        if let Some(value) = &self.plan_name {
            map.serialize_entry("planName", value)?;
        }
        map.end()
    }
}

impl PlanRegisterNode {
    pub const TYPE: &'static str = "custom:plan-register";
}

impl Default for PlanRegisterNode {
    fn default() -> Self {
        Self {
            artifact: "decomposition".to_owned(),
            plan: None,
            plan_name: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DecisionMatrixNode {
    pub artifact: String,
    pub decision: Option<String>,
}

impl Serialize for DecisionMatrixNode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("type", "custom:decision-matrix")?;
        map.serialize_entry("artifact", &self.artifact)?;
        if let Some(value) = &self.decision {
            map.serialize_entry("decision", value)?;
        }
        map.end()
    }
}

impl DecisionMatrixNode {
    pub const TYPE: &'static str = "custom:decision-matrix";
}

impl Default for DecisionMatrixNode {
    fn default() -> Self {
        Self {
            artifact: "decisionMatrix".to_owned(),
            decision: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanScheduleNode {
    pub plan: Option<String>,
    pub artifact_path: String,
    pub policy: Option<PolicyOverrides>,
    pub record: bool,
}

impl Serialize for PlanScheduleNode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("type", "custom:plan-schedule")?;
        if let Some(value) = &self.plan {
            map.serialize_entry("plan", value)?;
        }
        map.serialize_entry("artifactPath", &self.artifact_path)?;
        if let Some(value) = &self.policy {
            map.serialize_entry("policy", value)?;
        }
        map.serialize_entry("record", &self.record)?;
        map.end()
    }
}

impl PlanScheduleNode {
    pub const TYPE: &'static str = "custom:plan-schedule";
}

impl Default for PlanScheduleNode {
    fn default() -> Self {
        Self {
            plan: None,
            artifact_path: ".orrery/plans/{{ vars.plan }}/schedule.md".to_owned(),
            policy: None,
            record: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanDispatchNode {
    pub workflow: Option<String>,
    pub concurrency: Option<i64>,
    pub scope: PlanDispatchNodeScope,
    pub leaves_only: bool,
    pub fail_fast: bool,
    pub on_waiting: PlanDispatchNodeOnWaiting,
    pub poll_ms: i64,
    pub wait_timeout_ms: i64,
    pub policy: Option<PolicyOverrides>,
}

impl Serialize for PlanDispatchNode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("type", "custom:plan-dispatch")?;
        if let Some(value) = &self.workflow {
            map.serialize_entry("workflow", value)?;
        }
        if let Some(value) = &self.concurrency {
            map.serialize_entry("concurrency", value)?;
        }
        map.serialize_entry("scope", &self.scope)?;
        map.serialize_entry("leavesOnly", &self.leaves_only)?;
        map.serialize_entry("failFast", &self.fail_fast)?;
        map.serialize_entry("onWaiting", &self.on_waiting)?;
        map.serialize_entry("pollMs", &self.poll_ms)?;
        map.serialize_entry("waitTimeoutMs", &self.wait_timeout_ms)?;
        if let Some(value) = &self.policy {
            map.serialize_entry("policy", value)?;
        }
        map.end()
    }
}

impl PlanDispatchNode {
    pub const TYPE: &'static str = "custom:plan-dispatch";
}

impl Default for PlanDispatchNode {
    fn default() -> Self {
        Self {
            workflow: None,
            concurrency: None,
            scope: PlanDispatchNodeScope::Request,
            leaves_only: true,
            fail_fast: false,
            on_waiting: PlanDispatchNodeOnWaiting::Defer,
            poll_ms: 5000,
            wait_timeout_ms: 1800000,
            policy: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanAwaitNode {
    pub phase: String,
    pub poll_ms: i64,
    pub timeout_ms: i64,
}

impl Serialize for PlanAwaitNode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("type", "custom:plan-await")?;
        map.serialize_entry("phase", &self.phase)?;
        map.serialize_entry("pollMs", &self.poll_ms)?;
        map.serialize_entry("timeoutMs", &self.timeout_ms)?;
        map.end()
    }
}

impl PlanAwaitNode {
    pub const TYPE: &'static str = "custom:plan-await";
}

impl Default for PlanAwaitNode {
    fn default() -> Self {
        Self {
            phase: "build".to_owned(),
            poll_ms: 2000,
            timeout_ms: 1800000,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PolicyOverridesWeights {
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

orrery_schema::string_enum! {
    pub enum PlanDispatchNodeScope {
        Request = "request",
        Plan = "plan",
    }
}

orrery_schema::string_enum! {
    pub enum PlanDispatchNodeOnWaiting {
        Defer = "defer",
        Wait = "wait",
    }
}

/// `PolicyOverridesSchema`
pub static POLICY_OVERRIDES_SCHEMA: Schema = Schema::at(&super::GRAPH, 10);
/// `PlanRegisterNodeSchema`
pub static PLAN_REGISTER_NODE_SCHEMA: Schema = Schema::at(&super::GRAPH, 16);
/// `DecisionMatrixNodeSchema`
pub static DECISION_MATRIX_NODE_SCHEMA: Schema = Schema::at(&super::GRAPH, 19);
/// `PlanScheduleNodeSchema`
pub static PLAN_SCHEDULE_NODE_SCHEMA: Schema = Schema::at(&super::GRAPH, 25);
/// `PlanDispatchNodeSchema`
pub static PLAN_DISPATCH_NODE_SCHEMA: Schema = Schema::at(&super::GRAPH, 38);
/// `PlanAwaitNodeSchema`
pub static PLAN_AWAIT_NODE_SCHEMA: Schema = Schema::at(&super::GRAPH, 43);
orrery_schema::parsed!(PolicyOverrides, POLICY_OVERRIDES_SCHEMA);
orrery_schema::parsed!(PlanRegisterNode, PLAN_REGISTER_NODE_SCHEMA);
orrery_schema::parsed!(DecisionMatrixNode, DECISION_MATRIX_NODE_SCHEMA);
orrery_schema::parsed!(PlanScheduleNode, PLAN_SCHEDULE_NODE_SCHEMA);
orrery_schema::parsed!(PlanDispatchNode, PLAN_DISPATCH_NODE_SCHEMA);
orrery_schema::parsed!(PlanAwaitNode, PLAN_AWAIT_NODE_SCHEMA);
