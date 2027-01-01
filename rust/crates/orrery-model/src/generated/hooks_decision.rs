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
pub static HOOK_ON_FAILURE_SCHEMA: Schema = Schema::at(&super::GRAPH, 995);
/// `reason`
pub static REASON_SCHEMA: Schema = Schema::at(&super::GRAPH, 996);
/// `HOOK_DECISION_SCHEMAS`
pub static HOOK_DECISION_SCHEMAS: SchemaTable = SchemaTable::new(&[
    ("run.admit", &super::GRAPH, 1000),
    ("step.pre", &super::GRAPH, 1001),
    ("prompt.pre", &super::GRAPH, 1004),
    ("tool.pre", &super::GRAPH, 1007),
    ("permission.request", &super::GRAPH, 1010),
    ("step.completing", &super::GRAPH, 1013),
    ("memory.admitting", &super::GRAPH, 1016),
    ("run.started", &super::GRAPH, 1019),
    ("run.paused", &super::GRAPH, 1020),
    ("run.resumed", &super::GRAPH, 1021),
    ("run.finished", &super::GRAPH, 1022),
    ("step.started", &super::GRAPH, 1023),
    ("step.waiting", &super::GRAPH, 1024),
    ("step.finished", &super::GRAPH, 1025),
    ("node.transition", &super::GRAPH, 1026),
    ("agent.session.opened", &super::GRAPH, 1027),
    ("agent.session.closed", &super::GRAPH, 1028),
    ("tool.post", &super::GRAPH, 1029),
    ("permission.decided", &super::GRAPH, 1030),
    ("input.opened", &super::GRAPH, 1031),
    ("input.answered", &super::GRAPH, 1032),
    ("artifact.recorded", &super::GRAPH, 1033),
    ("plan.changed", &super::GRAPH, 1034),
    ("memory.changed", &super::GRAPH, 1035),
    ("remote.changed", &super::GRAPH, 1036),
    ("config.applied", &super::GRAPH, 1037),
    ("daemon.started", &super::GRAPH, 1038),
    ("daemon.stopping", &super::GRAPH, 1039),
]);
