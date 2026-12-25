//! Generated from packages/core/src/hooks/payloads.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use orrery_schema::SchemaTable;
use serde::Deserialize;
use serde::Serialize;

use super::model_run::RunOutcome;

/// What a path outside the workspace is in a `summary` payload.
pub const HOOK_OUTSIDE_PATH: &str = "<outside>";

/// A text field cut to its bound, with the length it had before.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookText {
    pub text: String,
    pub length: i64,
}

orrery_schema::string_enum! {
    /// How much of the run a payload carries: a hook definition's `payload` setting; absent is `summary`.
    pub enum HookPayloadMode {
        Summary = "summary",
        Full = "full",
    }
}

/// Content that travels as its length and SHA-256 digest, and as text only with `payload: full`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookContent {
    pub length: i64,
    pub digest: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

impl HookContent {
    /// The fields without a default. The others have theirs.
    pub fn new(length: i64, digest: String) -> Self {
        Self {
            length,
            digest,
            text: None,
        }
    }
}

/// Content in a `summary` payload: its length and digest, and never its text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookSummaryContent {
    pub length: i64,
    pub digest: String,
}

orrery_schema::string_enum! {
    /// Where a run is being admitted from. `trigger` is for feedback triggers, when they land.
    pub enum HookRunOrigin {
        Local = "local",
        Delegated = "delegated",
        Trigger = "trigger",
    }
}

orrery_schema::string_enum! {
    /// How a step ended.
    pub enum HookStepEnd {
        Completed = "completed",
        Failed = "failed",
        Cancelled = "cancelled",
        Skipped = "skipped",
    }
}

orrery_schema::string_enum! {
    /// How a tool call ended.
    pub enum HookToolEnd {
        Completed = "completed",
        Failed = "failed",
    }
}

orrery_schema::string_enum! {
    /// What decided a tool call: the values of `agent.permission`'s `rule.basis`.
    pub enum HookPermissionBasis {
        Protected = "protected",
        Rule = "rule",
        Default = "default",
        CommandRestricted = "command-restricted",
        UnverifiedIdentity = "unverified-identity",
        Judged = "judged",
    }
}

orrery_schema::string_enum! {
    /// The kind of a person's input.
    pub enum HookInputKind {
        Decision = "decision",
        Permission = "permission",
        Question = "question",
    }
}

orrery_schema::string_enum! {
    /// A memory note's kind, level, owner and place (by kind only), spelled as project memory spells
    /// them (`model/memory.ts`). Listed here rather than imported, so that nothing in core outside the
    /// barrels imports project memory while its flag is off; a test keeps the lists equal.
    pub enum HookMemoryKind {
        Preference = "preference",
        Convention = "convention",
        Lesson = "lesson",
        Person = "person",
        Rationale = "rationale",
        Context = "context",
    }
}

orrery_schema::string_enum! {
    pub enum HookMemoryLevel {
        L1 = "L1",
        L2 = "L2",
        L3 = "L3",
    }
}

orrery_schema::string_enum! {
    pub enum HookMemoryOwner {
        Shared = "shared",
        User = "user",
    }
}

orrery_schema::string_enum! {
    pub enum HookMemoryPlace {
        Everywhere = "everywhere",
        Project = "project",
        Repo = "repo",
    }
}

orrery_schema::string_enum! {
    /// A remote daemon's state, or a step it refused.
    pub enum HookRemoteState {
        Reachable = "reachable",
        Unreachable = "unreachable",
        Refused = "refused",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookPayloadRunAdmit {
    pub input_names: Vec<String>,
    pub origin: HookRunOrigin,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actor_principal_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_run_id: Option<String>,
}

impl HookPayloadRunAdmit {
    /// The fields without a default. The others have theirs.
    pub fn new(input_names: Vec<String>, origin: HookRunOrigin) -> Self {
        Self {
            input_names,
            origin,
            actor_principal_id: None,
            parent_run_id: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookPayloadStepPre {
    pub input_artifact_ids: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookPayloadPromptPre {
    pub follow_up: i64,
    pub prompt: HookContent,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookPayloadToolPre {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    pub tool: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    pub title: HookText,
    pub paths: Vec<String>,
    pub decision: HookPayloadToolPreDecision,
    pub basis: HookPermissionBasis,
}

impl HookPayloadToolPre {
    /// The fields without a default. The others have theirs.
    pub fn new(
        tool: String,
        title: HookText,
        paths: Vec<String>,
        decision: HookPayloadToolPreDecision,
        basis: HookPermissionBasis,
    ) -> Self {
        Self {
            tool_call_id: None,
            tool,
            kind: None,
            title,
            paths,
            decision,
            basis,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookPayloadPermissionRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    pub tool: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    pub title: HookText,
    pub paths: Vec<String>,
    pub basis: HookPermissionBasis,
    pub options: Vec<HookPayloadPermissionRequestOptions>,
}

impl HookPayloadPermissionRequest {
    /// The fields without a default. The others have theirs.
    pub fn new(
        tool: String,
        title: HookText,
        paths: Vec<String>,
        basis: HookPermissionBasis,
        options: Vec<HookPayloadPermissionRequestOptions>,
    ) -> Self {
        Self {
            tool_call_id: None,
            tool,
            kind: None,
            title,
            paths,
            basis,
            options,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookPayloadStepCompleting {
    pub artifacts: Vec<HookPayloadStepCompletingArtifacts>,
    pub follow_ups_left: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookPayloadMemoryAdmitting {
    pub note_id: String,
    pub kind: HookMemoryKind,
    pub owner: HookMemoryOwner,
    pub place: HookMemoryPlace,
    pub level: HookMemoryLevel,
    pub text: HookContent,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookPayloadRunStarted {}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookPayloadRunPaused {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<HookText>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookPayloadRunResumed {}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookPayloadRunFinished {
    pub status: HookPayloadRunFinishedStatus,
    pub outcome: RunOutcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    pub duration_ms: i64,
}

impl HookPayloadRunFinished {
    /// The fields without a default. The others have theirs.
    pub fn new(status: HookPayloadRunFinishedStatus, outcome: RunOutcome, duration_ms: i64) -> Self {
        Self {
            status,
            outcome,
            error_code: None,
            duration_ms,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookPayloadStepStarted {
    pub input_artifact_ids: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookPayloadStepWaiting {
    pub on: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<HookText>,
}

impl HookPayloadStepWaiting {
    /// The fields without a default. The others have theirs.
    pub fn new(on: String) -> Self {
        Self { on, detail: None }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookPayloadStepFinished {
    pub status: HookStepEnd,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retryable: Option<bool>,
}

impl HookPayloadStepFinished {
    /// The fields without a default. The others have theirs.
    pub fn new(status: HookStepEnd) -> Self {
        Self {
            status,
            error_code: None,
            retryable: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookPayloadNodeTransition {
    pub from: String,
    pub to: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

impl HookPayloadNodeTransition {
    /// The fields without a default. The others have theirs.
    pub fn new(from: String, to: String) -> Self {
        Self { from, to, label: None }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookPayloadAgentSessionOpened {
    pub session_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub driver: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

impl HookPayloadAgentSessionOpened {
    /// The fields without a default. The others have theirs.
    pub fn new(session_id: String) -> Self {
        Self {
            session_id,
            driver: None,
            model: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookPayloadAgentSessionClosed {
    pub session_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
}

impl HookPayloadAgentSessionClosed {
    /// The fields without a default. The others have theirs.
    pub fn new(session_id: String) -> Self {
        Self {
            session_id,
            error_code: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookPayloadToolPost {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    pub title: HookText,
    pub status: HookToolEnd,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<HookContent>,
}

impl HookPayloadToolPost {
    /// The fields without a default. The others have theirs.
    pub fn new(title: HookText, status: HookToolEnd) -> Self {
        Self {
            tool_call_id: None,
            tool: None,
            kind: None,
            title,
            status,
            duration_ms: None,
            output: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookPayloadPermissionDecided {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    pub decision: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub basis: Option<HookPermissionBasis>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rule: Option<HookPayloadPermissionDecidedRule>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hooks: Option<Vec<HookPayloadPermissionDecidedHooks>>,
}

impl HookPayloadPermissionDecided {
    /// The fields without a default. The others have theirs.
    pub fn new(decision: String) -> Self {
        Self {
            tool_call_id: None,
            decision,
            basis: None,
            rule: None,
            hooks: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookPayloadInputOpened {
    pub request_id: String,
    pub kind: HookInputKind,
    pub question: HookText,
    pub options: Vec<HookPayloadInputOpenedOptions>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookPayloadInputAnswered {
    pub request_id: String,
    pub kind: HookInputKind,
    pub answer: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answered_by_principal_id: Option<String>,
}

impl HookPayloadInputAnswered {
    /// The fields without a default. The others have theirs.
    pub fn new(request_id: String, kind: HookInputKind, answer: String) -> Self {
        Self {
            request_id,
            kind,
            answer,
            answered_by_principal_id: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookPayloadArtifactRecorded {
    pub artifact_id: String,
    pub kind: String,
    pub name: String,
    pub size: i64,
    pub digest: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookPayloadPlanChanged {
    pub plan_id: String,
    pub change: String,
    pub item_ids: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookPayloadMemoryChanged {
    pub note_id: String,
    pub change: String,
    pub owner: HookMemoryOwner,
    pub place: HookMemoryPlace,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookPayloadRemoteChanged {
    pub remote_id: String,
    pub state: HookRemoteState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason_code: Option<String>,
}

impl HookPayloadRemoteChanged {
    /// The fields without a default. The others have theirs.
    pub fn new(remote_id: String, state: HookRemoteState) -> Self {
        Self {
            remote_id,
            state,
            reason_code: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookPayloadConfigApplied {
    pub generation_id: String,
    pub revision: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookPayloadDaemonStarted {}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookPayloadDaemonStopping {}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookFullPayloadRunAdmit {
    pub input_names: Vec<String>,
    pub origin: HookRunOrigin,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actor_principal_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_run_id: Option<String>,
}

impl HookFullPayloadRunAdmit {
    /// The fields without a default. The others have theirs.
    pub fn new(input_names: Vec<String>, origin: HookRunOrigin) -> Self {
        Self {
            input_names,
            origin,
            actor_principal_id: None,
            parent_run_id: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookFullPayloadStepPre {
    pub input_artifact_ids: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookFullPayloadToolPre {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    pub tool: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    pub title: HookText,
    pub paths: Vec<String>,
    pub decision: HookFullPayloadToolPreDecision,
    pub basis: HookPermissionBasis,
}

impl HookFullPayloadToolPre {
    /// The fields without a default. The others have theirs.
    pub fn new(
        tool: String,
        title: HookText,
        paths: Vec<String>,
        decision: HookFullPayloadToolPreDecision,
        basis: HookPermissionBasis,
    ) -> Self {
        Self {
            tool_call_id: None,
            tool,
            kind: None,
            title,
            paths,
            decision,
            basis,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookFullPayloadPermissionRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    pub tool: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    pub title: HookText,
    pub paths: Vec<String>,
    pub basis: HookPermissionBasis,
    pub options: Vec<HookFullPayloadPermissionRequestOptions>,
}

impl HookFullPayloadPermissionRequest {
    /// The fields without a default. The others have theirs.
    pub fn new(
        tool: String,
        title: HookText,
        paths: Vec<String>,
        basis: HookPermissionBasis,
        options: Vec<HookFullPayloadPermissionRequestOptions>,
    ) -> Self {
        Self {
            tool_call_id: None,
            tool,
            kind: None,
            title,
            paths,
            basis,
            options,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookFullPayloadStepCompleting {
    pub artifacts: Vec<HookPayloadStepCompletingArtifacts>,
    pub follow_ups_left: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookFullPayloadRunStarted {}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookFullPayloadRunPaused {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<HookText>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookFullPayloadRunResumed {}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookFullPayloadRunFinished {
    pub status: HookFullPayloadRunFinishedStatus,
    pub outcome: RunOutcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    pub duration_ms: i64,
}

impl HookFullPayloadRunFinished {
    /// The fields without a default. The others have theirs.
    pub fn new(status: HookFullPayloadRunFinishedStatus, outcome: RunOutcome, duration_ms: i64) -> Self {
        Self {
            status,
            outcome,
            error_code: None,
            duration_ms,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookFullPayloadStepStarted {
    pub input_artifact_ids: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookFullPayloadStepWaiting {
    pub on: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<HookText>,
}

impl HookFullPayloadStepWaiting {
    /// The fields without a default. The others have theirs.
    pub fn new(on: String) -> Self {
        Self { on, detail: None }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookFullPayloadStepFinished {
    pub status: HookStepEnd,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retryable: Option<bool>,
}

impl HookFullPayloadStepFinished {
    /// The fields without a default. The others have theirs.
    pub fn new(status: HookStepEnd) -> Self {
        Self {
            status,
            error_code: None,
            retryable: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookFullPayloadNodeTransition {
    pub from: String,
    pub to: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

impl HookFullPayloadNodeTransition {
    /// The fields without a default. The others have theirs.
    pub fn new(from: String, to: String) -> Self {
        Self { from, to, label: None }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookFullPayloadAgentSessionOpened {
    pub session_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub driver: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

impl HookFullPayloadAgentSessionOpened {
    /// The fields without a default. The others have theirs.
    pub fn new(session_id: String) -> Self {
        Self {
            session_id,
            driver: None,
            model: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookFullPayloadAgentSessionClosed {
    pub session_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
}

impl HookFullPayloadAgentSessionClosed {
    /// The fields without a default. The others have theirs.
    pub fn new(session_id: String) -> Self {
        Self {
            session_id,
            error_code: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookFullPayloadToolPost {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    pub title: HookText,
    pub status: HookToolEnd,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<HookContent>,
}

impl HookFullPayloadToolPost {
    /// The fields without a default. The others have theirs.
    pub fn new(title: HookText, status: HookToolEnd) -> Self {
        Self {
            tool_call_id: None,
            tool: None,
            kind: None,
            title,
            status,
            duration_ms: None,
            output: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookFullPayloadPermissionDecided {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    pub decision: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub basis: Option<HookPermissionBasis>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rule: Option<HookFullPayloadPermissionDecidedRule>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hooks: Option<Vec<HookFullPayloadPermissionDecidedHooks>>,
}

impl HookFullPayloadPermissionDecided {
    /// The fields without a default. The others have theirs.
    pub fn new(decision: String) -> Self {
        Self {
            tool_call_id: None,
            decision,
            basis: None,
            rule: None,
            hooks: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookFullPayloadInputOpened {
    pub request_id: String,
    pub kind: HookInputKind,
    pub question: HookText,
    pub options: Vec<HookFullPayloadInputOpenedOptions>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookFullPayloadInputAnswered {
    pub request_id: String,
    pub kind: HookInputKind,
    pub answer: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answered_by_principal_id: Option<String>,
}

impl HookFullPayloadInputAnswered {
    /// The fields without a default. The others have theirs.
    pub fn new(request_id: String, kind: HookInputKind, answer: String) -> Self {
        Self {
            request_id,
            kind,
            answer,
            answered_by_principal_id: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookFullPayloadArtifactRecorded {
    pub artifact_id: String,
    pub kind: String,
    pub name: String,
    pub size: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
}

impl HookFullPayloadArtifactRecorded {
    /// The fields without a default. The others have theirs.
    pub fn new(artifact_id: String, kind: String, name: String, size: i64) -> Self {
        Self {
            artifact_id,
            kind,
            name,
            size,
            digest: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookFullPayloadPlanChanged {
    pub plan_id: String,
    pub change: String,
    pub item_ids: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookFullPayloadRemoteChanged {
    pub remote_id: String,
    pub state: HookRemoteState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason_code: Option<String>,
}

impl HookFullPayloadRemoteChanged {
    /// The fields without a default. The others have theirs.
    pub fn new(remote_id: String, state: HookRemoteState) -> Self {
        Self {
            remote_id,
            state,
            reason_code: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookFullPayloadDaemonStarted {}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookFullPayloadDaemonStopping {}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookSummaryPayloadRunAdmit {
    pub input_names: Vec<String>,
    pub origin: HookRunOrigin,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actor_principal_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_run_id: Option<String>,
}

impl HookSummaryPayloadRunAdmit {
    /// The fields without a default. The others have theirs.
    pub fn new(input_names: Vec<String>, origin: HookRunOrigin) -> Self {
        Self {
            input_names,
            origin,
            actor_principal_id: None,
            parent_run_id: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookSummaryPayloadStepPre {
    pub input_artifact_ids: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookSummaryPayloadPromptPre {
    pub follow_up: i64,
    pub prompt: HookSummaryContent,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookSummaryPayloadToolPre {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    pub tool: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    pub title: HookText,
    pub paths: Vec<String>,
    pub decision: HookSummaryPayloadToolPreDecision,
    pub basis: HookPermissionBasis,
}

impl HookSummaryPayloadToolPre {
    /// The fields without a default. The others have theirs.
    pub fn new(
        tool: String,
        title: HookText,
        paths: Vec<String>,
        decision: HookSummaryPayloadToolPreDecision,
        basis: HookPermissionBasis,
    ) -> Self {
        Self {
            tool_call_id: None,
            tool,
            kind: None,
            title,
            paths,
            decision,
            basis,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookSummaryPayloadPermissionRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    pub tool: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    pub title: HookText,
    pub paths: Vec<String>,
    pub basis: HookPermissionBasis,
    pub options: Vec<HookSummaryPayloadPermissionRequestOptions>,
}

impl HookSummaryPayloadPermissionRequest {
    /// The fields without a default. The others have theirs.
    pub fn new(
        tool: String,
        title: HookText,
        paths: Vec<String>,
        basis: HookPermissionBasis,
        options: Vec<HookSummaryPayloadPermissionRequestOptions>,
    ) -> Self {
        Self {
            tool_call_id: None,
            tool,
            kind: None,
            title,
            paths,
            basis,
            options,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookSummaryPayloadStepCompleting {
    pub artifacts: Vec<HookPayloadStepCompletingArtifacts>,
    pub follow_ups_left: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookSummaryPayloadMemoryAdmitting {
    pub note_id: String,
    pub kind: HookMemoryKind,
    pub owner: HookMemoryOwner,
    pub place: HookMemoryPlace,
    pub level: HookMemoryLevel,
    pub text: HookSummaryContent,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookSummaryPayloadRunStarted {}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookSummaryPayloadRunPaused {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<HookText>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookSummaryPayloadRunResumed {}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookSummaryPayloadRunFinished {
    pub status: HookSummaryPayloadRunFinishedStatus,
    pub outcome: RunOutcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    pub duration_ms: i64,
}

impl HookSummaryPayloadRunFinished {
    /// The fields without a default. The others have theirs.
    pub fn new(status: HookSummaryPayloadRunFinishedStatus, outcome: RunOutcome, duration_ms: i64) -> Self {
        Self {
            status,
            outcome,
            error_code: None,
            duration_ms,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookSummaryPayloadStepStarted {
    pub input_artifact_ids: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookSummaryPayloadStepWaiting {
    pub on: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<HookText>,
}

impl HookSummaryPayloadStepWaiting {
    /// The fields without a default. The others have theirs.
    pub fn new(on: String) -> Self {
        Self { on, detail: None }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookSummaryPayloadStepFinished {
    pub status: HookStepEnd,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retryable: Option<bool>,
}

impl HookSummaryPayloadStepFinished {
    /// The fields without a default. The others have theirs.
    pub fn new(status: HookStepEnd) -> Self {
        Self {
            status,
            error_code: None,
            retryable: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookSummaryPayloadNodeTransition {
    pub from: String,
    pub to: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

impl HookSummaryPayloadNodeTransition {
    /// The fields without a default. The others have theirs.
    pub fn new(from: String, to: String) -> Self {
        Self { from, to, label: None }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookSummaryPayloadAgentSessionOpened {
    pub session_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub driver: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

impl HookSummaryPayloadAgentSessionOpened {
    /// The fields without a default. The others have theirs.
    pub fn new(session_id: String) -> Self {
        Self {
            session_id,
            driver: None,
            model: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookSummaryPayloadAgentSessionClosed {
    pub session_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
}

impl HookSummaryPayloadAgentSessionClosed {
    /// The fields without a default. The others have theirs.
    pub fn new(session_id: String) -> Self {
        Self {
            session_id,
            error_code: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookSummaryPayloadToolPost {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    pub title: HookText,
    pub status: HookToolEnd,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<HookSummaryContent>,
}

impl HookSummaryPayloadToolPost {
    /// The fields without a default. The others have theirs.
    pub fn new(title: HookText, status: HookToolEnd) -> Self {
        Self {
            tool_call_id: None,
            tool: None,
            kind: None,
            title,
            status,
            duration_ms: None,
            output: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookSummaryPayloadPermissionDecided {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    pub decision: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub basis: Option<HookPermissionBasis>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rule: Option<HookSummaryPayloadPermissionDecidedRule>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hooks: Option<Vec<HookSummaryPayloadPermissionDecidedHooks>>,
}

impl HookSummaryPayloadPermissionDecided {
    /// The fields without a default. The others have theirs.
    pub fn new(decision: String) -> Self {
        Self {
            tool_call_id: None,
            decision,
            basis: None,
            rule: None,
            hooks: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookSummaryPayloadInputOpened {
    pub request_id: String,
    pub kind: HookInputKind,
    pub question: HookText,
    pub options: Vec<HookSummaryPayloadInputOpenedOptions>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookSummaryPayloadInputAnswered {
    pub request_id: String,
    pub kind: HookInputKind,
    pub answer: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answered_by_principal_id: Option<String>,
}

impl HookSummaryPayloadInputAnswered {
    /// The fields without a default. The others have theirs.
    pub fn new(request_id: String, kind: HookInputKind, answer: String) -> Self {
        Self {
            request_id,
            kind,
            answer,
            answered_by_principal_id: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookSummaryPayloadArtifactRecorded {
    pub artifact_id: String,
    pub kind: String,
    pub name: String,
    pub size: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
}

impl HookSummaryPayloadArtifactRecorded {
    /// The fields without a default. The others have theirs.
    pub fn new(artifact_id: String, kind: String, name: String, size: i64) -> Self {
        Self {
            artifact_id,
            kind,
            name,
            size,
            digest: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookSummaryPayloadPlanChanged {
    pub plan_id: String,
    pub change: String,
    pub item_ids: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookSummaryPayloadRemoteChanged {
    pub remote_id: String,
    pub state: HookRemoteState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason_code: Option<String>,
}

impl HookSummaryPayloadRemoteChanged {
    /// The fields without a default. The others have theirs.
    pub fn new(remote_id: String, state: HookRemoteState) -> Self {
        Self {
            remote_id,
            state,
            reason_code: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookSummaryPayloadDaemonStarted {}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookSummaryPayloadDaemonStopping {}

/// A path in a `summary` payload: workspace-relative, or `\<outside>`. Never absolute.
pub type HookSummaryPath = String;

orrery_schema::string_enum! {
    pub enum HookPayloadToolPreDecision {
        Allow = "allow",
        Ask = "ask",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookPayloadPermissionRequestOptions {
    pub id: String,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookPayloadStepCompletingArtifacts {
    pub id: String,
    pub kind: String,
    pub size: i64,
}

orrery_schema::string_enum! {
    pub enum HookPayloadRunFinishedStatus {
        Completed = "completed",
        Failed = "failed",
        Cancelled = "cancelled",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookPayloadPermissionDecidedRule {
    pub layer: HookPayloadPermissionDecidedRuleLayer,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index: Option<i64>,
}

impl HookPayloadPermissionDecidedRule {
    /// The fields without a default. The others have theirs.
    pub fn new(layer: HookPayloadPermissionDecidedRuleLayer) -> Self {
        Self { layer, index: None }
    }
}

orrery_schema::string_enum! {
    pub enum HookPayloadPermissionDecidedRuleLayer {
        Config = "config",
        Sidecar = "sidecar",
        Default = "default",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookPayloadPermissionDecidedHooks {
    pub hook_id: String,
    pub decision: HookPayloadPermissionDecidedHooksDecision,
}

orrery_schema::string_enum! {
    pub enum HookPayloadPermissionDecidedHooksDecision {
        Ask = "ask",
        Deny = "deny",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookPayloadInputOpenedOptions {
    pub id: String,
    pub label: String,
}

orrery_schema::string_enum! {
    pub enum HookFullPayloadToolPreDecision {
        Allow = "allow",
        Ask = "ask",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookFullPayloadPermissionRequestOptions {
    pub id: String,
    pub label: String,
}

orrery_schema::string_enum! {
    pub enum HookFullPayloadRunFinishedStatus {
        Completed = "completed",
        Failed = "failed",
        Cancelled = "cancelled",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookFullPayloadPermissionDecidedRule {
    pub layer: HookFullPayloadPermissionDecidedRuleLayer,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index: Option<i64>,
}

impl HookFullPayloadPermissionDecidedRule {
    /// The fields without a default. The others have theirs.
    pub fn new(layer: HookFullPayloadPermissionDecidedRuleLayer) -> Self {
        Self { layer, index: None }
    }
}

orrery_schema::string_enum! {
    pub enum HookFullPayloadPermissionDecidedRuleLayer {
        Config = "config",
        Sidecar = "sidecar",
        Default = "default",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookFullPayloadPermissionDecidedHooks {
    pub hook_id: String,
    pub decision: HookFullPayloadPermissionDecidedHooksDecision,
}

orrery_schema::string_enum! {
    pub enum HookFullPayloadPermissionDecidedHooksDecision {
        Ask = "ask",
        Deny = "deny",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookFullPayloadInputOpenedOptions {
    pub id: String,
    pub label: String,
}

orrery_schema::string_enum! {
    pub enum HookSummaryPayloadToolPreDecision {
        Allow = "allow",
        Ask = "ask",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookSummaryPayloadPermissionRequestOptions {
    pub id: String,
    pub label: String,
}

orrery_schema::string_enum! {
    pub enum HookSummaryPayloadRunFinishedStatus {
        Completed = "completed",
        Failed = "failed",
        Cancelled = "cancelled",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookSummaryPayloadPermissionDecidedRule {
    pub layer: HookSummaryPayloadPermissionDecidedRuleLayer,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index: Option<i64>,
}

impl HookSummaryPayloadPermissionDecidedRule {
    /// The fields without a default. The others have theirs.
    pub fn new(layer: HookSummaryPayloadPermissionDecidedRuleLayer) -> Self {
        Self { layer, index: None }
    }
}

orrery_schema::string_enum! {
    pub enum HookSummaryPayloadPermissionDecidedRuleLayer {
        Config = "config",
        Sidecar = "sidecar",
        Default = "default",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookSummaryPayloadPermissionDecidedHooks {
    pub hook_id: String,
    pub decision: HookSummaryPayloadPermissionDecidedHooksDecision,
}

orrery_schema::string_enum! {
    pub enum HookSummaryPayloadPermissionDecidedHooksDecision {
        Ask = "ask",
        Deny = "deny",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookSummaryPayloadInputOpenedOptions {
    pub id: String,
    pub label: String,
}

/// `id`
pub static ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 1015);
/// `count`
pub static COUNT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1016);
/// `code`
pub static CODE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1017);
/// `HookTextSchema`
pub static HOOK_TEXT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1018);
/// `HookPayloadModeSchema`
pub static HOOK_PAYLOAD_MODE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1019);
/// `digest`
pub static DIGEST_SCHEMA: Schema = Schema::at(&super::GRAPH, 1020);
/// `HookContentSchema`
pub static HOOK_CONTENT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1021);
/// `HookSummaryContentSchema`
pub static HOOK_SUMMARY_CONTENT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1022);
/// `HookSummaryPathSchema`
pub static HOOK_SUMMARY_PATH_SCHEMA: Schema = Schema::at(&super::GRAPH, 1023);
/// `HookRunOriginSchema`
pub static HOOK_RUN_ORIGIN_SCHEMA: Schema = Schema::at(&super::GRAPH, 1024);
/// `HookStepEndSchema`
pub static HOOK_STEP_END_SCHEMA: Schema = Schema::at(&super::GRAPH, 1025);
/// `HookToolEndSchema`
pub static HOOK_TOOL_END_SCHEMA: Schema = Schema::at(&super::GRAPH, 1026);
/// `HookPermissionBasisSchema`
pub static HOOK_PERMISSION_BASIS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1027);
/// `HookInputKindSchema`
pub static HOOK_INPUT_KIND_SCHEMA: Schema = Schema::at(&super::GRAPH, 1028);
/// `HookMemoryKindSchema`
pub static HOOK_MEMORY_KIND_SCHEMA: Schema = Schema::at(&super::GRAPH, 1029);
/// `HookMemoryLevelSchema`
pub static HOOK_MEMORY_LEVEL_SCHEMA: Schema = Schema::at(&super::GRAPH, 1030);
/// `HookMemoryOwnerSchema`
pub static HOOK_MEMORY_OWNER_SCHEMA: Schema = Schema::at(&super::GRAPH, 1031);
/// `HookMemoryPlaceSchema`
pub static HOOK_MEMORY_PLACE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1032);
/// `HookRemoteStateSchema`
pub static HOOK_REMOTE_STATE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1033);
/// `storeDigest`
pub static STORE_DIGEST_SCHEMA: Schema = Schema::at(&super::GRAPH, 1034);
/// `HOOK_PAYLOAD_SCHEMAS`
pub static HOOK_PAYLOAD_SCHEMAS: SchemaTable = SchemaTable::new(&[
    ("run.admit", &super::GRAPH, 1037),
    ("step.pre", &super::GRAPH, 1038),
    ("prompt.pre", &super::GRAPH, 1039),
    ("tool.pre", &super::GRAPH, 1041),
    ("permission.request", &super::GRAPH, 1044),
    ("step.completing", &super::GRAPH, 1047),
    ("memory.admitting", &super::GRAPH, 1048),
    ("run.started", &super::GRAPH, 1049),
    ("run.paused", &super::GRAPH, 1051),
    ("run.resumed", &super::GRAPH, 1052),
    ("run.finished", &super::GRAPH, 1055),
    ("step.started", &super::GRAPH, 1056),
    ("step.waiting", &super::GRAPH, 1057),
    ("step.finished", &super::GRAPH, 1058),
    ("node.transition", &super::GRAPH, 1059),
    ("agent.session.opened", &super::GRAPH, 1060),
    ("agent.session.closed", &super::GRAPH, 1061),
    ("tool.post", &super::GRAPH, 1064),
    ("permission.decided", &super::GRAPH, 1071),
    ("input.opened", &super::GRAPH, 1072),
    ("input.answered", &super::GRAPH, 1073),
    ("artifact.recorded", &super::GRAPH, 1074),
    ("plan.changed", &super::GRAPH, 1075),
    ("memory.changed", &super::GRAPH, 1076),
    ("remote.changed", &super::GRAPH, 1077),
    ("config.applied", &super::GRAPH, 1078),
    ("daemon.started", &super::GRAPH, 1079),
    ("daemon.stopping", &super::GRAPH, 1080),
]);
/// `HOOK_FULL_PAYLOAD_SCHEMAS`
pub static HOOK_FULL_PAYLOAD_SCHEMAS: SchemaTable = SchemaTable::new(&[
    ("run.admit", &super::GRAPH, 1081),
    ("step.pre", &super::GRAPH, 1082),
    ("prompt.pre", &super::GRAPH, 1083),
    ("tool.pre", &super::GRAPH, 1084),
    ("permission.request", &super::GRAPH, 1085),
    ("step.completing", &super::GRAPH, 1086),
    ("memory.admitting", &super::GRAPH, 1087),
    ("run.started", &super::GRAPH, 1088),
    ("run.paused", &super::GRAPH, 1089),
    ("run.resumed", &super::GRAPH, 1090),
    ("run.finished", &super::GRAPH, 1091),
    ("step.started", &super::GRAPH, 1092),
    ("step.waiting", &super::GRAPH, 1093),
    ("step.finished", &super::GRAPH, 1094),
    ("node.transition", &super::GRAPH, 1095),
    ("agent.session.opened", &super::GRAPH, 1096),
    ("agent.session.closed", &super::GRAPH, 1097),
    ("tool.post", &super::GRAPH, 1098),
    ("permission.decided", &super::GRAPH, 1099),
    ("input.opened", &super::GRAPH, 1100),
    ("input.answered", &super::GRAPH, 1101),
    ("artifact.recorded", &super::GRAPH, 1103),
    ("plan.changed", &super::GRAPH, 1104),
    ("memory.changed", &super::GRAPH, 1105),
    ("remote.changed", &super::GRAPH, 1106),
    ("config.applied", &super::GRAPH, 1107),
    ("daemon.started", &super::GRAPH, 1108),
    ("daemon.stopping", &super::GRAPH, 1109),
]);
/// `HOOK_SUMMARY_PAYLOAD_SCHEMAS`
pub static HOOK_SUMMARY_PAYLOAD_SCHEMAS: SchemaTable = SchemaTable::new(&[
    ("run.admit", &super::GRAPH, 1110),
    ("step.pre", &super::GRAPH, 1111),
    ("prompt.pre", &super::GRAPH, 1112),
    ("tool.pre", &super::GRAPH, 1114),
    ("permission.request", &super::GRAPH, 1115),
    ("step.completing", &super::GRAPH, 1116),
    ("memory.admitting", &super::GRAPH, 1117),
    ("run.started", &super::GRAPH, 1118),
    ("run.paused", &super::GRAPH, 1119),
    ("run.resumed", &super::GRAPH, 1120),
    ("run.finished", &super::GRAPH, 1121),
    ("step.started", &super::GRAPH, 1122),
    ("step.waiting", &super::GRAPH, 1123),
    ("step.finished", &super::GRAPH, 1124),
    ("node.transition", &super::GRAPH, 1125),
    ("agent.session.opened", &super::GRAPH, 1126),
    ("agent.session.closed", &super::GRAPH, 1127),
    ("tool.post", &super::GRAPH, 1129),
    ("permission.decided", &super::GRAPH, 1130),
    ("input.opened", &super::GRAPH, 1131),
    ("input.answered", &super::GRAPH, 1132),
    ("artifact.recorded", &super::GRAPH, 1133),
    ("plan.changed", &super::GRAPH, 1134),
    ("memory.changed", &super::GRAPH, 1135),
    ("remote.changed", &super::GRAPH, 1136),
    ("config.applied", &super::GRAPH, 1137),
    ("daemon.started", &super::GRAPH, 1138),
    ("daemon.stopping", &super::GRAPH, 1139),
]);
orrery_schema::parsed!(HookText, HOOK_TEXT_SCHEMA);
orrery_schema::parsed!(HookContent, HOOK_CONTENT_SCHEMA);
orrery_schema::parsed!(HookSummaryContent, HOOK_SUMMARY_CONTENT_SCHEMA);
