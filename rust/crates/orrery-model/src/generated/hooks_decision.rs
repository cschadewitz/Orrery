//! Generated from packages/core/src/hooks/decision.ts by rust/schema-export. Do not edit.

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
