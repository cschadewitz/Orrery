//! Generated from packages/core/src/hooks/decision.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use orrery_schema::SchemaTable;
use serde::Deserialize;
use serde::Serialize;

/// Every decision value any event takes. `allow` is not one, on purpose.
pub const HOOK_DECISION_VALUES: &[&str] = &["continue", "ask", "deny", "block", "retry", "fail", "hold"];

orrery_schema::string_enum! {
    /// What a gate hook may say about its own failure. Refused on observe events and fixed gates.
    pub enum HookOnFailure {
        Block = "block",
        Continue = "continue",
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookDecisionRunAdmit {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<HookDecisionRunAdmitDecision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookDecisionStepPre {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<HookDecisionStepPreDecision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookDecisionPromptPre {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<HookDecisionPromptPreDecision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookDecisionToolPre {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<HookDecisionToolPreDecision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookDecisionPermissionRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<HookDecisionPermissionRequestDecision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookDecisionStepCompleting {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<HookDecisionStepCompletingDecision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookDecisionMemoryAdmitting {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<HookDecisionMemoryAdmittingDecision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookDecisionRunStarted {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<HookDecisionRunStartedDecision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookDecisionRunPaused {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<HookDecisionRunStartedDecision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookDecisionRunResumed {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<HookDecisionRunStartedDecision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookDecisionRunFinished {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<HookDecisionRunStartedDecision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookDecisionStepStarted {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<HookDecisionRunStartedDecision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookDecisionStepWaiting {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<HookDecisionRunStartedDecision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookDecisionStepFinished {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<HookDecisionRunStartedDecision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookDecisionNodeTransition {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<HookDecisionRunStartedDecision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookDecisionAgentSessionOpened {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<HookDecisionRunStartedDecision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookDecisionAgentSessionClosed {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<HookDecisionRunStartedDecision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookDecisionToolPost {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<HookDecisionRunStartedDecision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookDecisionPermissionDecided {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<HookDecisionRunStartedDecision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookDecisionInputOpened {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<HookDecisionRunStartedDecision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookDecisionInputAnswered {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<HookDecisionRunStartedDecision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookDecisionArtifactRecorded {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<HookDecisionRunStartedDecision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookDecisionPlanChanged {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<HookDecisionRunStartedDecision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookDecisionMemoryChanged {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<HookDecisionRunStartedDecision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookDecisionRemoteChanged {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<HookDecisionRunStartedDecision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookDecisionConfigApplied {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<HookDecisionRunStartedDecision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookDecisionDaemonStarted {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<HookDecisionRunStartedDecision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookDecisionDaemonStopping {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<HookDecisionRunStartedDecision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

orrery_schema::string_enum! {
    pub enum HookDecisionRunAdmitDecision {
        Continue = "continue",
        Block = "block",
    }
}

orrery_schema::string_enum! {
    pub enum HookDecisionStepPreDecision {
        Continue = "continue",
        Block = "block",
    }
}

orrery_schema::string_enum! {
    pub enum HookDecisionPromptPreDecision {
        Continue = "continue",
        Block = "block",
    }
}

orrery_schema::string_enum! {
    pub enum HookDecisionToolPreDecision {
        Continue = "continue",
        Ask = "ask",
        Deny = "deny",
    }
}

orrery_schema::string_enum! {
    pub enum HookDecisionPermissionRequestDecision {
        Continue = "continue",
        Deny = "deny",
    }
}

orrery_schema::string_enum! {
    pub enum HookDecisionStepCompletingDecision {
        Continue = "continue",
        Retry = "retry",
        Fail = "fail",
    }
}

orrery_schema::string_enum! {
    pub enum HookDecisionMemoryAdmittingDecision {
        Continue = "continue",
        Hold = "hold",
    }
}

orrery_schema::string_enum! {
    pub enum HookDecisionRunStartedDecision {
        Continue = "continue",
    }
}

/// `HookOnFailureSchema`
pub static HOOK_ON_FAILURE_SCHEMA: Schema = Schema::at(&super::GRAPH, 970);
/// `reason`
pub static REASON_SCHEMA: Schema = Schema::at(&super::GRAPH, 971);
/// `HOOK_DECISION_SCHEMAS`
pub static HOOK_DECISION_SCHEMAS: SchemaTable = SchemaTable::new(&[
    ("run.admit", &super::GRAPH, 975),
    ("step.pre", &super::GRAPH, 976),
    ("prompt.pre", &super::GRAPH, 979),
    ("tool.pre", &super::GRAPH, 982),
    ("permission.request", &super::GRAPH, 985),
    ("step.completing", &super::GRAPH, 988),
    ("memory.admitting", &super::GRAPH, 991),
    ("run.started", &super::GRAPH, 994),
    ("run.paused", &super::GRAPH, 995),
    ("run.resumed", &super::GRAPH, 996),
    ("run.finished", &super::GRAPH, 997),
    ("step.started", &super::GRAPH, 998),
    ("step.waiting", &super::GRAPH, 999),
    ("step.finished", &super::GRAPH, 1000),
    ("node.transition", &super::GRAPH, 1001),
    ("agent.session.opened", &super::GRAPH, 1002),
    ("agent.session.closed", &super::GRAPH, 1003),
    ("tool.post", &super::GRAPH, 1004),
    ("permission.decided", &super::GRAPH, 1005),
    ("input.opened", &super::GRAPH, 1006),
    ("input.answered", &super::GRAPH, 1007),
    ("artifact.recorded", &super::GRAPH, 1008),
    ("plan.changed", &super::GRAPH, 1009),
    ("memory.changed", &super::GRAPH, 1010),
    ("remote.changed", &super::GRAPH, 1011),
    ("config.applied", &super::GRAPH, 1012),
    ("daemon.started", &super::GRAPH, 1013),
    ("daemon.stopping", &super::GRAPH, 1014),
]);
