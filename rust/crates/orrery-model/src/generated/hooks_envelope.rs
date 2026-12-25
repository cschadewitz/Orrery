//! Generated from packages/core/src/hooks/envelope.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use orrery_schema::SchemaTable;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use super::hooks_payloads::{
    HookFullPayloadAgentSessionClosed, HookFullPayloadAgentSessionOpened, HookFullPayloadArtifactRecorded,
    HookFullPayloadDaemonStarted, HookFullPayloadDaemonStopping, HookFullPayloadInputAnswered,
    HookFullPayloadInputOpened, HookFullPayloadNodeTransition, HookFullPayloadPermissionDecided,
    HookFullPayloadPermissionRequest, HookFullPayloadPlanChanged, HookFullPayloadRemoteChanged,
    HookFullPayloadRunAdmit, HookFullPayloadRunFinished, HookFullPayloadRunPaused, HookFullPayloadRunResumed,
    HookFullPayloadRunStarted, HookFullPayloadStepCompleting, HookFullPayloadStepFinished, HookFullPayloadStepPre,
    HookFullPayloadStepStarted, HookFullPayloadStepWaiting, HookFullPayloadToolPost, HookFullPayloadToolPre,
    HookPayloadConfigApplied, HookPayloadMemoryAdmitting, HookPayloadMemoryChanged, HookPayloadPromptPre,
    HookSummaryPayloadAgentSessionClosed, HookSummaryPayloadAgentSessionOpened, HookSummaryPayloadArtifactRecorded,
    HookSummaryPayloadDaemonStarted, HookSummaryPayloadDaemonStopping, HookSummaryPayloadInputAnswered,
    HookSummaryPayloadInputOpened, HookSummaryPayloadMemoryAdmitting, HookSummaryPayloadNodeTransition,
    HookSummaryPayloadPermissionDecided, HookSummaryPayloadPermissionRequest, HookSummaryPayloadPlanChanged,
    HookSummaryPayloadPromptPre, HookSummaryPayloadRemoteChanged, HookSummaryPayloadRunAdmit,
    HookSummaryPayloadRunFinished, HookSummaryPayloadRunPaused, HookSummaryPayloadRunResumed,
    HookSummaryPayloadRunStarted, HookSummaryPayloadStepCompleting, HookSummaryPayloadStepFinished,
    HookSummaryPayloadStepPre, HookSummaryPayloadStepStarted, HookSummaryPayloadStepWaiting,
    HookSummaryPayloadToolPost, HookSummaryPayloadToolPre,
};

pub const HOOK_ENVELOPE_VERSION: i64 = 1;

/// The daemon that ran the hook.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopeDaemon {
    pub instance_id: String,
    pub workspace_id: String,
    pub orrery_version: String,
    /// The daemon's protocol version, `\<major>.\<minor>`.
    pub protocol: String,
}

/// The run the event belongs to. For `run.admit`, the run being admitted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopeRun {
    pub id: String,
    pub root_run_id: String,
    pub workflow_id: String,
    pub workflow_version: String,
}

/// The step the event belongs to. `agentId` and `hostId` are absent for a step with no agent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopeStep {
    pub id: String,
    pub node_id: String,
    pub node_type: String,
    pub attempt: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_id: Option<String>,
}

impl HookEnvelopeStep {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, node_id: String, node_type: String, attempt: i64) -> Self {
        Self {
            id,
            node_id,
            node_type,
            attempt,
            agent_id: None,
            host_id: None,
        }
    }
}

/// What building the envelope did to it: the fields it cut, and whether it redacted strings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookEnvelopeLimits {
    /// Paths of the fields cut to their bound, such as `payload.title`.
    pub truncated: Vec<String>,
    /// True once every string from the run has passed the run's secret redaction.
    pub redacted: bool,
}

/// Any version 1 envelope.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookEnvelope {
    RunAdmit(HookEnvelopeRunAdmit),
    StepPre(HookEnvelopeStepPre),
    PromptPre(HookEnvelopePromptPre),
    ToolPre(HookEnvelopeToolPre),
    PermissionRequest(HookEnvelopePermissionRequest),
    StepCompleting(HookEnvelopeStepCompleting),
    MemoryAdmitting(HookEnvelopeMemoryAdmitting),
    RunStarted(HookEnvelopeRunStarted),
    RunPaused(HookEnvelopeRunPaused),
    RunResumed(HookEnvelopeRunResumed),
    RunFinished(HookEnvelopeRunFinished),
    StepStarted(HookEnvelopeStepStarted),
    StepWaiting(HookEnvelopeStepWaiting),
    StepFinished(HookEnvelopeStepFinished),
    NodeTransition(HookEnvelopeNodeTransition),
    AgentSessionOpened(HookEnvelopeAgentSessionOpened),
    AgentSessionClosed(HookEnvelopeAgentSessionClosed),
    ToolPost(HookEnvelopeToolPost),
    PermissionDecided(HookEnvelopePermissionDecided),
    InputOpened(HookEnvelopeInputOpened),
    InputAnswered(HookEnvelopeInputAnswered),
    ArtifactRecorded(HookEnvelopeArtifactRecorded),
    PlanChanged(HookEnvelopePlanChanged),
    MemoryChanged(HookEnvelopeMemoryChanged),
    RemoteChanged(HookEnvelopeRemoteChanged),
    ConfigApplied(HookEnvelopeConfigApplied),
    DaemonStarted(HookEnvelopeDaemonStarted),
    DaemonStopping(HookEnvelopeDaemonStopping),
}

impl<'de> Deserialize<'de> for HookEnvelope {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("event").and_then(Value::as_str) {
            Some("run.admit") => types::read(value).map(Self::RunAdmit),
            Some("step.pre") => types::read(value).map(Self::StepPre),
            Some("prompt.pre") => types::read(value).map(Self::PromptPre),
            Some("tool.pre") => types::read(value).map(Self::ToolPre),
            Some("permission.request") => types::read(value).map(Self::PermissionRequest),
            Some("step.completing") => types::read(value).map(Self::StepCompleting),
            Some("memory.admitting") => types::read(value).map(Self::MemoryAdmitting),
            Some("run.started") => types::read(value).map(Self::RunStarted),
            Some("run.paused") => types::read(value).map(Self::RunPaused),
            Some("run.resumed") => types::read(value).map(Self::RunResumed),
            Some("run.finished") => types::read(value).map(Self::RunFinished),
            Some("step.started") => types::read(value).map(Self::StepStarted),
            Some("step.waiting") => types::read(value).map(Self::StepWaiting),
            Some("step.finished") => types::read(value).map(Self::StepFinished),
            Some("node.transition") => types::read(value).map(Self::NodeTransition),
            Some("agent.session.opened") => types::read(value).map(Self::AgentSessionOpened),
            Some("agent.session.closed") => types::read(value).map(Self::AgentSessionClosed),
            Some("tool.post") => types::read(value).map(Self::ToolPost),
            Some("permission.decided") => types::read(value).map(Self::PermissionDecided),
            Some("input.opened") => types::read(value).map(Self::InputOpened),
            Some("input.answered") => types::read(value).map(Self::InputAnswered),
            Some("artifact.recorded") => types::read(value).map(Self::ArtifactRecorded),
            Some("plan.changed") => types::read(value).map(Self::PlanChanged),
            Some("memory.changed") => types::read(value).map(Self::MemoryChanged),
            Some("remote.changed") => types::read(value).map(Self::RemoteChanged),
            Some("config.applied") => types::read(value).map(Self::ConfigApplied),
            Some("daemon.started") => types::read(value).map(Self::DaemonStarted),
            Some("daemon.stopping") => types::read(value).map(Self::DaemonStopping),
            _ => Err(types::unknown_tag("HookEnvelope", "event", &value)),
        }
    }
}

impl HookEnvelope {
    pub fn event(&self) -> &'static str {
        match self {
            Self::RunAdmit(_) => "run.admit",
            Self::StepPre(_) => "step.pre",
            Self::PromptPre(_) => "prompt.pre",
            Self::ToolPre(_) => "tool.pre",
            Self::PermissionRequest(_) => "permission.request",
            Self::StepCompleting(_) => "step.completing",
            Self::MemoryAdmitting(_) => "memory.admitting",
            Self::RunStarted(_) => "run.started",
            Self::RunPaused(_) => "run.paused",
            Self::RunResumed(_) => "run.resumed",
            Self::RunFinished(_) => "run.finished",
            Self::StepStarted(_) => "step.started",
            Self::StepWaiting(_) => "step.waiting",
            Self::StepFinished(_) => "step.finished",
            Self::NodeTransition(_) => "node.transition",
            Self::AgentSessionOpened(_) => "agent.session.opened",
            Self::AgentSessionClosed(_) => "agent.session.closed",
            Self::ToolPost(_) => "tool.post",
            Self::PermissionDecided(_) => "permission.decided",
            Self::InputOpened(_) => "input.opened",
            Self::InputAnswered(_) => "input.answered",
            Self::ArtifactRecorded(_) => "artifact.recorded",
            Self::PlanChanged(_) => "plan.changed",
            Self::MemoryChanged(_) => "memory.changed",
            Self::RemoteChanged(_) => "remote.changed",
            Self::ConfigApplied(_) => "config.applied",
            Self::DaemonStarted(_) => "daemon.started",
            Self::DaemonStopping(_) => "daemon.stopping",
        }
    }
}

impl From<HookEnvelopeRunAdmit> for HookEnvelope {
    fn from(value: HookEnvelopeRunAdmit) -> Self {
        Self::RunAdmit(value)
    }
}

impl From<HookEnvelopeStepPre> for HookEnvelope {
    fn from(value: HookEnvelopeStepPre) -> Self {
        Self::StepPre(value)
    }
}

impl From<HookEnvelopePromptPre> for HookEnvelope {
    fn from(value: HookEnvelopePromptPre) -> Self {
        Self::PromptPre(value)
    }
}

impl From<HookEnvelopeToolPre> for HookEnvelope {
    fn from(value: HookEnvelopeToolPre) -> Self {
        Self::ToolPre(value)
    }
}

impl From<HookEnvelopePermissionRequest> for HookEnvelope {
    fn from(value: HookEnvelopePermissionRequest) -> Self {
        Self::PermissionRequest(value)
    }
}

impl From<HookEnvelopeStepCompleting> for HookEnvelope {
    fn from(value: HookEnvelopeStepCompleting) -> Self {
        Self::StepCompleting(value)
    }
}

impl From<HookEnvelopeMemoryAdmitting> for HookEnvelope {
    fn from(value: HookEnvelopeMemoryAdmitting) -> Self {
        Self::MemoryAdmitting(value)
    }
}

impl From<HookEnvelopeRunStarted> for HookEnvelope {
    fn from(value: HookEnvelopeRunStarted) -> Self {
        Self::RunStarted(value)
    }
}

impl From<HookEnvelopeRunPaused> for HookEnvelope {
    fn from(value: HookEnvelopeRunPaused) -> Self {
        Self::RunPaused(value)
    }
}

impl From<HookEnvelopeRunResumed> for HookEnvelope {
    fn from(value: HookEnvelopeRunResumed) -> Self {
        Self::RunResumed(value)
    }
}

impl From<HookEnvelopeRunFinished> for HookEnvelope {
    fn from(value: HookEnvelopeRunFinished) -> Self {
        Self::RunFinished(value)
    }
}

impl From<HookEnvelopeStepStarted> for HookEnvelope {
    fn from(value: HookEnvelopeStepStarted) -> Self {
        Self::StepStarted(value)
    }
}

impl From<HookEnvelopeStepWaiting> for HookEnvelope {
    fn from(value: HookEnvelopeStepWaiting) -> Self {
        Self::StepWaiting(value)
    }
}

impl From<HookEnvelopeStepFinished> for HookEnvelope {
    fn from(value: HookEnvelopeStepFinished) -> Self {
        Self::StepFinished(value)
    }
}

impl From<HookEnvelopeNodeTransition> for HookEnvelope {
    fn from(value: HookEnvelopeNodeTransition) -> Self {
        Self::NodeTransition(value)
    }
}

impl From<HookEnvelopeAgentSessionOpened> for HookEnvelope {
    fn from(value: HookEnvelopeAgentSessionOpened) -> Self {
        Self::AgentSessionOpened(value)
    }
}

impl From<HookEnvelopeAgentSessionClosed> for HookEnvelope {
    fn from(value: HookEnvelopeAgentSessionClosed) -> Self {
        Self::AgentSessionClosed(value)
    }
}

impl From<HookEnvelopeToolPost> for HookEnvelope {
    fn from(value: HookEnvelopeToolPost) -> Self {
        Self::ToolPost(value)
    }
}

impl From<HookEnvelopePermissionDecided> for HookEnvelope {
    fn from(value: HookEnvelopePermissionDecided) -> Self {
        Self::PermissionDecided(value)
    }
}

impl From<HookEnvelopeInputOpened> for HookEnvelope {
    fn from(value: HookEnvelopeInputOpened) -> Self {
        Self::InputOpened(value)
    }
}

impl From<HookEnvelopeInputAnswered> for HookEnvelope {
    fn from(value: HookEnvelopeInputAnswered) -> Self {
        Self::InputAnswered(value)
    }
}

impl From<HookEnvelopeArtifactRecorded> for HookEnvelope {
    fn from(value: HookEnvelopeArtifactRecorded) -> Self {
        Self::ArtifactRecorded(value)
    }
}

impl From<HookEnvelopePlanChanged> for HookEnvelope {
    fn from(value: HookEnvelopePlanChanged) -> Self {
        Self::PlanChanged(value)
    }
}

impl From<HookEnvelopeMemoryChanged> for HookEnvelope {
    fn from(value: HookEnvelopeMemoryChanged) -> Self {
        Self::MemoryChanged(value)
    }
}

impl From<HookEnvelopeRemoteChanged> for HookEnvelope {
    fn from(value: HookEnvelopeRemoteChanged) -> Self {
        Self::RemoteChanged(value)
    }
}

impl From<HookEnvelopeConfigApplied> for HookEnvelope {
    fn from(value: HookEnvelopeConfigApplied) -> Self {
        Self::ConfigApplied(value)
    }
}

impl From<HookEnvelopeDaemonStarted> for HookEnvelope {
    fn from(value: HookEnvelopeDaemonStarted) -> Self {
        Self::DaemonStarted(value)
    }
}

impl From<HookEnvelopeDaemonStopping> for HookEnvelope {
    fn from(value: HookEnvelopeDaemonStopping) -> Self {
        Self::DaemonStopping(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookEnvelopeRunAdmit {
    Summary(HookEnvelopeRunAdmitSummary),
    Full(HookEnvelopeRunAdmitFull),
}

impl<'de> Deserialize<'de> for HookEnvelopeRunAdmit {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag("HookEnvelopeRunAdmit", "payloadMode", &value)),
        }
    }
}

impl HookEnvelopeRunAdmit {
    pub fn payload_mode(&self) -> &'static str {
        match self {
            Self::Summary(_) => "summary",
            Self::Full(_) => "full",
        }
    }

    pub fn hook_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.hook_id,
            Self::Full(inner) => &inner.hook_id,
        }
    }

    pub fn delivery_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.delivery_id,
            Self::Full(inner) => &inner.delivery_id,
        }
    }

    pub fn redelivery(&self) -> bool {
        match self {
            Self::Summary(inner) => inner.redelivery,
            Self::Full(inner) => inner.redelivery,
        }
    }

    pub fn at(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.at,
            Self::Full(inner) => &inner.at,
        }
    }

    pub fn daemon(&self) -> &HookEnvelopeDaemon {
        match self {
            Self::Summary(inner) => &inner.daemon,
            Self::Full(inner) => &inner.daemon,
        }
    }

    pub fn run(&self) -> &HookEnvelopeRun {
        match self {
            Self::Summary(inner) => &inner.run,
            Self::Full(inner) => &inner.run,
        }
    }

    pub fn limits(&self) -> &HookEnvelopeLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookEnvelopeRunAdmitSummary> for HookEnvelopeRunAdmit {
    fn from(value: HookEnvelopeRunAdmitSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookEnvelopeRunAdmitFull> for HookEnvelopeRunAdmit {
    fn from(value: HookEnvelopeRunAdmitFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookEnvelopeStepPre {
    Summary(HookEnvelopeStepPreSummary),
    Full(HookEnvelopeStepPreFull),
}

impl<'de> Deserialize<'de> for HookEnvelopeStepPre {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag("HookEnvelopeStepPre", "payloadMode", &value)),
        }
    }
}

impl HookEnvelopeStepPre {
    pub fn payload_mode(&self) -> &'static str {
        match self {
            Self::Summary(_) => "summary",
            Self::Full(_) => "full",
        }
    }

    pub fn hook_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.hook_id,
            Self::Full(inner) => &inner.hook_id,
        }
    }

    pub fn delivery_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.delivery_id,
            Self::Full(inner) => &inner.delivery_id,
        }
    }

    pub fn redelivery(&self) -> bool {
        match self {
            Self::Summary(inner) => inner.redelivery,
            Self::Full(inner) => inner.redelivery,
        }
    }

    pub fn at(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.at,
            Self::Full(inner) => &inner.at,
        }
    }

    pub fn daemon(&self) -> &HookEnvelopeDaemon {
        match self {
            Self::Summary(inner) => &inner.daemon,
            Self::Full(inner) => &inner.daemon,
        }
    }

    pub fn run(&self) -> &HookEnvelopeRun {
        match self {
            Self::Summary(inner) => &inner.run,
            Self::Full(inner) => &inner.run,
        }
    }

    pub fn step(&self) -> &HookEnvelopeStep {
        match self {
            Self::Summary(inner) => &inner.step,
            Self::Full(inner) => &inner.step,
        }
    }

    pub fn limits(&self) -> &HookEnvelopeLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookEnvelopeStepPreSummary> for HookEnvelopeStepPre {
    fn from(value: HookEnvelopeStepPreSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookEnvelopeStepPreFull> for HookEnvelopeStepPre {
    fn from(value: HookEnvelopeStepPreFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookEnvelopePromptPre {
    Summary(HookEnvelopePromptPreSummary),
    Full(HookEnvelopePromptPreFull),
}

impl<'de> Deserialize<'de> for HookEnvelopePromptPre {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag("HookEnvelopePromptPre", "payloadMode", &value)),
        }
    }
}

impl HookEnvelopePromptPre {
    pub fn payload_mode(&self) -> &'static str {
        match self {
            Self::Summary(_) => "summary",
            Self::Full(_) => "full",
        }
    }

    pub fn hook_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.hook_id,
            Self::Full(inner) => &inner.hook_id,
        }
    }

    pub fn delivery_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.delivery_id,
            Self::Full(inner) => &inner.delivery_id,
        }
    }

    pub fn redelivery(&self) -> bool {
        match self {
            Self::Summary(inner) => inner.redelivery,
            Self::Full(inner) => inner.redelivery,
        }
    }

    pub fn at(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.at,
            Self::Full(inner) => &inner.at,
        }
    }

    pub fn daemon(&self) -> &HookEnvelopeDaemon {
        match self {
            Self::Summary(inner) => &inner.daemon,
            Self::Full(inner) => &inner.daemon,
        }
    }

    pub fn run(&self) -> &HookEnvelopeRun {
        match self {
            Self::Summary(inner) => &inner.run,
            Self::Full(inner) => &inner.run,
        }
    }

    pub fn step(&self) -> &HookEnvelopeStep {
        match self {
            Self::Summary(inner) => &inner.step,
            Self::Full(inner) => &inner.step,
        }
    }

    pub fn limits(&self) -> &HookEnvelopeLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookEnvelopePromptPreSummary> for HookEnvelopePromptPre {
    fn from(value: HookEnvelopePromptPreSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookEnvelopePromptPreFull> for HookEnvelopePromptPre {
    fn from(value: HookEnvelopePromptPreFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookEnvelopeToolPre {
    Summary(HookEnvelopeToolPreSummary),
    Full(HookEnvelopeToolPreFull),
}

impl<'de> Deserialize<'de> for HookEnvelopeToolPre {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag("HookEnvelopeToolPre", "payloadMode", &value)),
        }
    }
}

impl HookEnvelopeToolPre {
    pub fn payload_mode(&self) -> &'static str {
        match self {
            Self::Summary(_) => "summary",
            Self::Full(_) => "full",
        }
    }

    pub fn hook_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.hook_id,
            Self::Full(inner) => &inner.hook_id,
        }
    }

    pub fn delivery_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.delivery_id,
            Self::Full(inner) => &inner.delivery_id,
        }
    }

    pub fn redelivery(&self) -> bool {
        match self {
            Self::Summary(inner) => inner.redelivery,
            Self::Full(inner) => inner.redelivery,
        }
    }

    pub fn at(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.at,
            Self::Full(inner) => &inner.at,
        }
    }

    pub fn daemon(&self) -> &HookEnvelopeDaemon {
        match self {
            Self::Summary(inner) => &inner.daemon,
            Self::Full(inner) => &inner.daemon,
        }
    }

    pub fn run(&self) -> &HookEnvelopeRun {
        match self {
            Self::Summary(inner) => &inner.run,
            Self::Full(inner) => &inner.run,
        }
    }

    pub fn step(&self) -> &HookEnvelopeStep {
        match self {
            Self::Summary(inner) => &inner.step,
            Self::Full(inner) => &inner.step,
        }
    }

    pub fn limits(&self) -> &HookEnvelopeLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookEnvelopeToolPreSummary> for HookEnvelopeToolPre {
    fn from(value: HookEnvelopeToolPreSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookEnvelopeToolPreFull> for HookEnvelopeToolPre {
    fn from(value: HookEnvelopeToolPreFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookEnvelopePermissionRequest {
    Summary(HookEnvelopePermissionRequestSummary),
    Full(HookEnvelopePermissionRequestFull),
}

impl<'de> Deserialize<'de> for HookEnvelopePermissionRequest {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag(
                "HookEnvelopePermissionRequest",
                "payloadMode",
                &value,
            )),
        }
    }
}

impl HookEnvelopePermissionRequest {
    pub fn payload_mode(&self) -> &'static str {
        match self {
            Self::Summary(_) => "summary",
            Self::Full(_) => "full",
        }
    }

    pub fn hook_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.hook_id,
            Self::Full(inner) => &inner.hook_id,
        }
    }

    pub fn delivery_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.delivery_id,
            Self::Full(inner) => &inner.delivery_id,
        }
    }

    pub fn redelivery(&self) -> bool {
        match self {
            Self::Summary(inner) => inner.redelivery,
            Self::Full(inner) => inner.redelivery,
        }
    }

    pub fn at(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.at,
            Self::Full(inner) => &inner.at,
        }
    }

    pub fn daemon(&self) -> &HookEnvelopeDaemon {
        match self {
            Self::Summary(inner) => &inner.daemon,
            Self::Full(inner) => &inner.daemon,
        }
    }

    pub fn run(&self) -> &HookEnvelopeRun {
        match self {
            Self::Summary(inner) => &inner.run,
            Self::Full(inner) => &inner.run,
        }
    }

    pub fn step(&self) -> &HookEnvelopeStep {
        match self {
            Self::Summary(inner) => &inner.step,
            Self::Full(inner) => &inner.step,
        }
    }

    pub fn limits(&self) -> &HookEnvelopeLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookEnvelopePermissionRequestSummary> for HookEnvelopePermissionRequest {
    fn from(value: HookEnvelopePermissionRequestSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookEnvelopePermissionRequestFull> for HookEnvelopePermissionRequest {
    fn from(value: HookEnvelopePermissionRequestFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookEnvelopeStepCompleting {
    Summary(HookEnvelopeStepCompletingSummary),
    Full(HookEnvelopeStepCompletingFull),
}

impl<'de> Deserialize<'de> for HookEnvelopeStepCompleting {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag("HookEnvelopeStepCompleting", "payloadMode", &value)),
        }
    }
}

impl HookEnvelopeStepCompleting {
    pub fn payload_mode(&self) -> &'static str {
        match self {
            Self::Summary(_) => "summary",
            Self::Full(_) => "full",
        }
    }

    pub fn hook_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.hook_id,
            Self::Full(inner) => &inner.hook_id,
        }
    }

    pub fn delivery_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.delivery_id,
            Self::Full(inner) => &inner.delivery_id,
        }
    }

    pub fn redelivery(&self) -> bool {
        match self {
            Self::Summary(inner) => inner.redelivery,
            Self::Full(inner) => inner.redelivery,
        }
    }

    pub fn at(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.at,
            Self::Full(inner) => &inner.at,
        }
    }

    pub fn daemon(&self) -> &HookEnvelopeDaemon {
        match self {
            Self::Summary(inner) => &inner.daemon,
            Self::Full(inner) => &inner.daemon,
        }
    }

    pub fn run(&self) -> &HookEnvelopeRun {
        match self {
            Self::Summary(inner) => &inner.run,
            Self::Full(inner) => &inner.run,
        }
    }

    pub fn step(&self) -> &HookEnvelopeStep {
        match self {
            Self::Summary(inner) => &inner.step,
            Self::Full(inner) => &inner.step,
        }
    }

    pub fn limits(&self) -> &HookEnvelopeLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookEnvelopeStepCompletingSummary> for HookEnvelopeStepCompleting {
    fn from(value: HookEnvelopeStepCompletingSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookEnvelopeStepCompletingFull> for HookEnvelopeStepCompleting {
    fn from(value: HookEnvelopeStepCompletingFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookEnvelopeMemoryAdmitting {
    Summary(HookEnvelopeMemoryAdmittingSummary),
    Full(HookEnvelopeMemoryAdmittingFull),
}

impl<'de> Deserialize<'de> for HookEnvelopeMemoryAdmitting {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag("HookEnvelopeMemoryAdmitting", "payloadMode", &value)),
        }
    }
}

impl HookEnvelopeMemoryAdmitting {
    pub fn payload_mode(&self) -> &'static str {
        match self {
            Self::Summary(_) => "summary",
            Self::Full(_) => "full",
        }
    }

    pub fn hook_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.hook_id,
            Self::Full(inner) => &inner.hook_id,
        }
    }

    pub fn delivery_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.delivery_id,
            Self::Full(inner) => &inner.delivery_id,
        }
    }

    pub fn redelivery(&self) -> bool {
        match self {
            Self::Summary(inner) => inner.redelivery,
            Self::Full(inner) => inner.redelivery,
        }
    }

    pub fn at(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.at,
            Self::Full(inner) => &inner.at,
        }
    }

    pub fn daemon(&self) -> &HookEnvelopeDaemon {
        match self {
            Self::Summary(inner) => &inner.daemon,
            Self::Full(inner) => &inner.daemon,
        }
    }

    pub fn run(&self) -> Option<&HookEnvelopeRun> {
        match self {
            Self::Summary(inner) => inner.run.as_ref(),
            Self::Full(inner) => inner.run.as_ref(),
        }
    }

    pub fn step(&self) -> Option<&HookEnvelopeStep> {
        match self {
            Self::Summary(inner) => inner.step.as_ref(),
            Self::Full(inner) => inner.step.as_ref(),
        }
    }

    pub fn limits(&self) -> &HookEnvelopeLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookEnvelopeMemoryAdmittingSummary> for HookEnvelopeMemoryAdmitting {
    fn from(value: HookEnvelopeMemoryAdmittingSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookEnvelopeMemoryAdmittingFull> for HookEnvelopeMemoryAdmitting {
    fn from(value: HookEnvelopeMemoryAdmittingFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookEnvelopeRunStarted {
    Summary(HookEnvelopeRunStartedSummary),
    Full(HookEnvelopeRunStartedFull),
}

impl<'de> Deserialize<'de> for HookEnvelopeRunStarted {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag("HookEnvelopeRunStarted", "payloadMode", &value)),
        }
    }
}

impl HookEnvelopeRunStarted {
    pub fn payload_mode(&self) -> &'static str {
        match self {
            Self::Summary(_) => "summary",
            Self::Full(_) => "full",
        }
    }

    pub fn hook_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.hook_id,
            Self::Full(inner) => &inner.hook_id,
        }
    }

    pub fn delivery_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.delivery_id,
            Self::Full(inner) => &inner.delivery_id,
        }
    }

    pub fn redelivery(&self) -> bool {
        match self {
            Self::Summary(inner) => inner.redelivery,
            Self::Full(inner) => inner.redelivery,
        }
    }

    pub fn at(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.at,
            Self::Full(inner) => &inner.at,
        }
    }

    pub fn daemon(&self) -> &HookEnvelopeDaemon {
        match self {
            Self::Summary(inner) => &inner.daemon,
            Self::Full(inner) => &inner.daemon,
        }
    }

    pub fn run(&self) -> &HookEnvelopeRun {
        match self {
            Self::Summary(inner) => &inner.run,
            Self::Full(inner) => &inner.run,
        }
    }

    pub fn limits(&self) -> &HookEnvelopeLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookEnvelopeRunStartedSummary> for HookEnvelopeRunStarted {
    fn from(value: HookEnvelopeRunStartedSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookEnvelopeRunStartedFull> for HookEnvelopeRunStarted {
    fn from(value: HookEnvelopeRunStartedFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookEnvelopeRunPaused {
    Summary(HookEnvelopeRunPausedSummary),
    Full(HookEnvelopeRunPausedFull),
}

impl<'de> Deserialize<'de> for HookEnvelopeRunPaused {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag("HookEnvelopeRunPaused", "payloadMode", &value)),
        }
    }
}

impl HookEnvelopeRunPaused {
    pub fn payload_mode(&self) -> &'static str {
        match self {
            Self::Summary(_) => "summary",
            Self::Full(_) => "full",
        }
    }

    pub fn hook_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.hook_id,
            Self::Full(inner) => &inner.hook_id,
        }
    }

    pub fn delivery_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.delivery_id,
            Self::Full(inner) => &inner.delivery_id,
        }
    }

    pub fn redelivery(&self) -> bool {
        match self {
            Self::Summary(inner) => inner.redelivery,
            Self::Full(inner) => inner.redelivery,
        }
    }

    pub fn at(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.at,
            Self::Full(inner) => &inner.at,
        }
    }

    pub fn daemon(&self) -> &HookEnvelopeDaemon {
        match self {
            Self::Summary(inner) => &inner.daemon,
            Self::Full(inner) => &inner.daemon,
        }
    }

    pub fn run(&self) -> &HookEnvelopeRun {
        match self {
            Self::Summary(inner) => &inner.run,
            Self::Full(inner) => &inner.run,
        }
    }

    pub fn limits(&self) -> &HookEnvelopeLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookEnvelopeRunPausedSummary> for HookEnvelopeRunPaused {
    fn from(value: HookEnvelopeRunPausedSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookEnvelopeRunPausedFull> for HookEnvelopeRunPaused {
    fn from(value: HookEnvelopeRunPausedFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookEnvelopeRunResumed {
    Summary(HookEnvelopeRunResumedSummary),
    Full(HookEnvelopeRunResumedFull),
}

impl<'de> Deserialize<'de> for HookEnvelopeRunResumed {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag("HookEnvelopeRunResumed", "payloadMode", &value)),
        }
    }
}

impl HookEnvelopeRunResumed {
    pub fn payload_mode(&self) -> &'static str {
        match self {
            Self::Summary(_) => "summary",
            Self::Full(_) => "full",
        }
    }

    pub fn hook_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.hook_id,
            Self::Full(inner) => &inner.hook_id,
        }
    }

    pub fn delivery_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.delivery_id,
            Self::Full(inner) => &inner.delivery_id,
        }
    }

    pub fn redelivery(&self) -> bool {
        match self {
            Self::Summary(inner) => inner.redelivery,
            Self::Full(inner) => inner.redelivery,
        }
    }

    pub fn at(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.at,
            Self::Full(inner) => &inner.at,
        }
    }

    pub fn daemon(&self) -> &HookEnvelopeDaemon {
        match self {
            Self::Summary(inner) => &inner.daemon,
            Self::Full(inner) => &inner.daemon,
        }
    }

    pub fn run(&self) -> &HookEnvelopeRun {
        match self {
            Self::Summary(inner) => &inner.run,
            Self::Full(inner) => &inner.run,
        }
    }

    pub fn limits(&self) -> &HookEnvelopeLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookEnvelopeRunResumedSummary> for HookEnvelopeRunResumed {
    fn from(value: HookEnvelopeRunResumedSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookEnvelopeRunResumedFull> for HookEnvelopeRunResumed {
    fn from(value: HookEnvelopeRunResumedFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookEnvelopeRunFinished {
    Summary(HookEnvelopeRunFinishedSummary),
    Full(HookEnvelopeRunFinishedFull),
}

impl<'de> Deserialize<'de> for HookEnvelopeRunFinished {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag("HookEnvelopeRunFinished", "payloadMode", &value)),
        }
    }
}

impl HookEnvelopeRunFinished {
    pub fn payload_mode(&self) -> &'static str {
        match self {
            Self::Summary(_) => "summary",
            Self::Full(_) => "full",
        }
    }

    pub fn hook_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.hook_id,
            Self::Full(inner) => &inner.hook_id,
        }
    }

    pub fn delivery_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.delivery_id,
            Self::Full(inner) => &inner.delivery_id,
        }
    }

    pub fn redelivery(&self) -> bool {
        match self {
            Self::Summary(inner) => inner.redelivery,
            Self::Full(inner) => inner.redelivery,
        }
    }

    pub fn at(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.at,
            Self::Full(inner) => &inner.at,
        }
    }

    pub fn daemon(&self) -> &HookEnvelopeDaemon {
        match self {
            Self::Summary(inner) => &inner.daemon,
            Self::Full(inner) => &inner.daemon,
        }
    }

    pub fn run(&self) -> &HookEnvelopeRun {
        match self {
            Self::Summary(inner) => &inner.run,
            Self::Full(inner) => &inner.run,
        }
    }

    pub fn limits(&self) -> &HookEnvelopeLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookEnvelopeRunFinishedSummary> for HookEnvelopeRunFinished {
    fn from(value: HookEnvelopeRunFinishedSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookEnvelopeRunFinishedFull> for HookEnvelopeRunFinished {
    fn from(value: HookEnvelopeRunFinishedFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookEnvelopeStepStarted {
    Summary(HookEnvelopeStepStartedSummary),
    Full(HookEnvelopeStepStartedFull),
}

impl<'de> Deserialize<'de> for HookEnvelopeStepStarted {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag("HookEnvelopeStepStarted", "payloadMode", &value)),
        }
    }
}

impl HookEnvelopeStepStarted {
    pub fn payload_mode(&self) -> &'static str {
        match self {
            Self::Summary(_) => "summary",
            Self::Full(_) => "full",
        }
    }

    pub fn hook_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.hook_id,
            Self::Full(inner) => &inner.hook_id,
        }
    }

    pub fn delivery_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.delivery_id,
            Self::Full(inner) => &inner.delivery_id,
        }
    }

    pub fn redelivery(&self) -> bool {
        match self {
            Self::Summary(inner) => inner.redelivery,
            Self::Full(inner) => inner.redelivery,
        }
    }

    pub fn at(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.at,
            Self::Full(inner) => &inner.at,
        }
    }

    pub fn daemon(&self) -> &HookEnvelopeDaemon {
        match self {
            Self::Summary(inner) => &inner.daemon,
            Self::Full(inner) => &inner.daemon,
        }
    }

    pub fn run(&self) -> &HookEnvelopeRun {
        match self {
            Self::Summary(inner) => &inner.run,
            Self::Full(inner) => &inner.run,
        }
    }

    pub fn step(&self) -> &HookEnvelopeStep {
        match self {
            Self::Summary(inner) => &inner.step,
            Self::Full(inner) => &inner.step,
        }
    }

    pub fn limits(&self) -> &HookEnvelopeLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookEnvelopeStepStartedSummary> for HookEnvelopeStepStarted {
    fn from(value: HookEnvelopeStepStartedSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookEnvelopeStepStartedFull> for HookEnvelopeStepStarted {
    fn from(value: HookEnvelopeStepStartedFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookEnvelopeStepWaiting {
    Summary(HookEnvelopeStepWaitingSummary),
    Full(HookEnvelopeStepWaitingFull),
}

impl<'de> Deserialize<'de> for HookEnvelopeStepWaiting {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag("HookEnvelopeStepWaiting", "payloadMode", &value)),
        }
    }
}

impl HookEnvelopeStepWaiting {
    pub fn payload_mode(&self) -> &'static str {
        match self {
            Self::Summary(_) => "summary",
            Self::Full(_) => "full",
        }
    }

    pub fn hook_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.hook_id,
            Self::Full(inner) => &inner.hook_id,
        }
    }

    pub fn delivery_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.delivery_id,
            Self::Full(inner) => &inner.delivery_id,
        }
    }

    pub fn redelivery(&self) -> bool {
        match self {
            Self::Summary(inner) => inner.redelivery,
            Self::Full(inner) => inner.redelivery,
        }
    }

    pub fn at(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.at,
            Self::Full(inner) => &inner.at,
        }
    }

    pub fn daemon(&self) -> &HookEnvelopeDaemon {
        match self {
            Self::Summary(inner) => &inner.daemon,
            Self::Full(inner) => &inner.daemon,
        }
    }

    pub fn run(&self) -> &HookEnvelopeRun {
        match self {
            Self::Summary(inner) => &inner.run,
            Self::Full(inner) => &inner.run,
        }
    }

    pub fn step(&self) -> &HookEnvelopeStep {
        match self {
            Self::Summary(inner) => &inner.step,
            Self::Full(inner) => &inner.step,
        }
    }

    pub fn limits(&self) -> &HookEnvelopeLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookEnvelopeStepWaitingSummary> for HookEnvelopeStepWaiting {
    fn from(value: HookEnvelopeStepWaitingSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookEnvelopeStepWaitingFull> for HookEnvelopeStepWaiting {
    fn from(value: HookEnvelopeStepWaitingFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookEnvelopeStepFinished {
    Summary(HookEnvelopeStepFinishedSummary),
    Full(HookEnvelopeStepFinishedFull),
}

impl<'de> Deserialize<'de> for HookEnvelopeStepFinished {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag("HookEnvelopeStepFinished", "payloadMode", &value)),
        }
    }
}

impl HookEnvelopeStepFinished {
    pub fn payload_mode(&self) -> &'static str {
        match self {
            Self::Summary(_) => "summary",
            Self::Full(_) => "full",
        }
    }

    pub fn hook_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.hook_id,
            Self::Full(inner) => &inner.hook_id,
        }
    }

    pub fn delivery_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.delivery_id,
            Self::Full(inner) => &inner.delivery_id,
        }
    }

    pub fn redelivery(&self) -> bool {
        match self {
            Self::Summary(inner) => inner.redelivery,
            Self::Full(inner) => inner.redelivery,
        }
    }

    pub fn at(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.at,
            Self::Full(inner) => &inner.at,
        }
    }

    pub fn daemon(&self) -> &HookEnvelopeDaemon {
        match self {
            Self::Summary(inner) => &inner.daemon,
            Self::Full(inner) => &inner.daemon,
        }
    }

    pub fn run(&self) -> &HookEnvelopeRun {
        match self {
            Self::Summary(inner) => &inner.run,
            Self::Full(inner) => &inner.run,
        }
    }

    pub fn step(&self) -> &HookEnvelopeStep {
        match self {
            Self::Summary(inner) => &inner.step,
            Self::Full(inner) => &inner.step,
        }
    }

    pub fn limits(&self) -> &HookEnvelopeLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookEnvelopeStepFinishedSummary> for HookEnvelopeStepFinished {
    fn from(value: HookEnvelopeStepFinishedSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookEnvelopeStepFinishedFull> for HookEnvelopeStepFinished {
    fn from(value: HookEnvelopeStepFinishedFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookEnvelopeNodeTransition {
    Summary(HookEnvelopeNodeTransitionSummary),
    Full(HookEnvelopeNodeTransitionFull),
}

impl<'de> Deserialize<'de> for HookEnvelopeNodeTransition {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag("HookEnvelopeNodeTransition", "payloadMode", &value)),
        }
    }
}

impl HookEnvelopeNodeTransition {
    pub fn payload_mode(&self) -> &'static str {
        match self {
            Self::Summary(_) => "summary",
            Self::Full(_) => "full",
        }
    }

    pub fn hook_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.hook_id,
            Self::Full(inner) => &inner.hook_id,
        }
    }

    pub fn delivery_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.delivery_id,
            Self::Full(inner) => &inner.delivery_id,
        }
    }

    pub fn redelivery(&self) -> bool {
        match self {
            Self::Summary(inner) => inner.redelivery,
            Self::Full(inner) => inner.redelivery,
        }
    }

    pub fn at(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.at,
            Self::Full(inner) => &inner.at,
        }
    }

    pub fn daemon(&self) -> &HookEnvelopeDaemon {
        match self {
            Self::Summary(inner) => &inner.daemon,
            Self::Full(inner) => &inner.daemon,
        }
    }

    pub fn run(&self) -> &HookEnvelopeRun {
        match self {
            Self::Summary(inner) => &inner.run,
            Self::Full(inner) => &inner.run,
        }
    }

    pub fn limits(&self) -> &HookEnvelopeLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookEnvelopeNodeTransitionSummary> for HookEnvelopeNodeTransition {
    fn from(value: HookEnvelopeNodeTransitionSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookEnvelopeNodeTransitionFull> for HookEnvelopeNodeTransition {
    fn from(value: HookEnvelopeNodeTransitionFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookEnvelopeAgentSessionOpened {
    Summary(HookEnvelopeAgentSessionOpenedSummary),
    Full(HookEnvelopeAgentSessionOpenedFull),
}

impl<'de> Deserialize<'de> for HookEnvelopeAgentSessionOpened {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag(
                "HookEnvelopeAgentSessionOpened",
                "payloadMode",
                &value,
            )),
        }
    }
}

impl HookEnvelopeAgentSessionOpened {
    pub fn payload_mode(&self) -> &'static str {
        match self {
            Self::Summary(_) => "summary",
            Self::Full(_) => "full",
        }
    }

    pub fn hook_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.hook_id,
            Self::Full(inner) => &inner.hook_id,
        }
    }

    pub fn delivery_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.delivery_id,
            Self::Full(inner) => &inner.delivery_id,
        }
    }

    pub fn redelivery(&self) -> bool {
        match self {
            Self::Summary(inner) => inner.redelivery,
            Self::Full(inner) => inner.redelivery,
        }
    }

    pub fn at(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.at,
            Self::Full(inner) => &inner.at,
        }
    }

    pub fn daemon(&self) -> &HookEnvelopeDaemon {
        match self {
            Self::Summary(inner) => &inner.daemon,
            Self::Full(inner) => &inner.daemon,
        }
    }

    pub fn run(&self) -> &HookEnvelopeRun {
        match self {
            Self::Summary(inner) => &inner.run,
            Self::Full(inner) => &inner.run,
        }
    }

    pub fn step(&self) -> &HookEnvelopeStep {
        match self {
            Self::Summary(inner) => &inner.step,
            Self::Full(inner) => &inner.step,
        }
    }

    pub fn limits(&self) -> &HookEnvelopeLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookEnvelopeAgentSessionOpenedSummary> for HookEnvelopeAgentSessionOpened {
    fn from(value: HookEnvelopeAgentSessionOpenedSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookEnvelopeAgentSessionOpenedFull> for HookEnvelopeAgentSessionOpened {
    fn from(value: HookEnvelopeAgentSessionOpenedFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookEnvelopeAgentSessionClosed {
    Summary(HookEnvelopeAgentSessionClosedSummary),
    Full(HookEnvelopeAgentSessionClosedFull),
}

impl<'de> Deserialize<'de> for HookEnvelopeAgentSessionClosed {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag(
                "HookEnvelopeAgentSessionClosed",
                "payloadMode",
                &value,
            )),
        }
    }
}

impl HookEnvelopeAgentSessionClosed {
    pub fn payload_mode(&self) -> &'static str {
        match self {
            Self::Summary(_) => "summary",
            Self::Full(_) => "full",
        }
    }

    pub fn hook_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.hook_id,
            Self::Full(inner) => &inner.hook_id,
        }
    }

    pub fn delivery_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.delivery_id,
            Self::Full(inner) => &inner.delivery_id,
        }
    }

    pub fn redelivery(&self) -> bool {
        match self {
            Self::Summary(inner) => inner.redelivery,
            Self::Full(inner) => inner.redelivery,
        }
    }

    pub fn at(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.at,
            Self::Full(inner) => &inner.at,
        }
    }

    pub fn daemon(&self) -> &HookEnvelopeDaemon {
        match self {
            Self::Summary(inner) => &inner.daemon,
            Self::Full(inner) => &inner.daemon,
        }
    }

    pub fn run(&self) -> &HookEnvelopeRun {
        match self {
            Self::Summary(inner) => &inner.run,
            Self::Full(inner) => &inner.run,
        }
    }

    pub fn step(&self) -> &HookEnvelopeStep {
        match self {
            Self::Summary(inner) => &inner.step,
            Self::Full(inner) => &inner.step,
        }
    }

    pub fn limits(&self) -> &HookEnvelopeLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookEnvelopeAgentSessionClosedSummary> for HookEnvelopeAgentSessionClosed {
    fn from(value: HookEnvelopeAgentSessionClosedSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookEnvelopeAgentSessionClosedFull> for HookEnvelopeAgentSessionClosed {
    fn from(value: HookEnvelopeAgentSessionClosedFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookEnvelopeToolPost {
    Summary(HookEnvelopeToolPostSummary),
    Full(HookEnvelopeToolPostFull),
}

impl<'de> Deserialize<'de> for HookEnvelopeToolPost {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag("HookEnvelopeToolPost", "payloadMode", &value)),
        }
    }
}

impl HookEnvelopeToolPost {
    pub fn payload_mode(&self) -> &'static str {
        match self {
            Self::Summary(_) => "summary",
            Self::Full(_) => "full",
        }
    }

    pub fn hook_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.hook_id,
            Self::Full(inner) => &inner.hook_id,
        }
    }

    pub fn delivery_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.delivery_id,
            Self::Full(inner) => &inner.delivery_id,
        }
    }

    pub fn redelivery(&self) -> bool {
        match self {
            Self::Summary(inner) => inner.redelivery,
            Self::Full(inner) => inner.redelivery,
        }
    }

    pub fn at(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.at,
            Self::Full(inner) => &inner.at,
        }
    }

    pub fn daemon(&self) -> &HookEnvelopeDaemon {
        match self {
            Self::Summary(inner) => &inner.daemon,
            Self::Full(inner) => &inner.daemon,
        }
    }

    pub fn run(&self) -> &HookEnvelopeRun {
        match self {
            Self::Summary(inner) => &inner.run,
            Self::Full(inner) => &inner.run,
        }
    }

    pub fn step(&self) -> &HookEnvelopeStep {
        match self {
            Self::Summary(inner) => &inner.step,
            Self::Full(inner) => &inner.step,
        }
    }

    pub fn limits(&self) -> &HookEnvelopeLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookEnvelopeToolPostSummary> for HookEnvelopeToolPost {
    fn from(value: HookEnvelopeToolPostSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookEnvelopeToolPostFull> for HookEnvelopeToolPost {
    fn from(value: HookEnvelopeToolPostFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookEnvelopePermissionDecided {
    Summary(HookEnvelopePermissionDecidedSummary),
    Full(HookEnvelopePermissionDecidedFull),
}

impl<'de> Deserialize<'de> for HookEnvelopePermissionDecided {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag(
                "HookEnvelopePermissionDecided",
                "payloadMode",
                &value,
            )),
        }
    }
}

impl HookEnvelopePermissionDecided {
    pub fn payload_mode(&self) -> &'static str {
        match self {
            Self::Summary(_) => "summary",
            Self::Full(_) => "full",
        }
    }

    pub fn hook_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.hook_id,
            Self::Full(inner) => &inner.hook_id,
        }
    }

    pub fn delivery_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.delivery_id,
            Self::Full(inner) => &inner.delivery_id,
        }
    }

    pub fn redelivery(&self) -> bool {
        match self {
            Self::Summary(inner) => inner.redelivery,
            Self::Full(inner) => inner.redelivery,
        }
    }

    pub fn at(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.at,
            Self::Full(inner) => &inner.at,
        }
    }

    pub fn daemon(&self) -> &HookEnvelopeDaemon {
        match self {
            Self::Summary(inner) => &inner.daemon,
            Self::Full(inner) => &inner.daemon,
        }
    }

    pub fn run(&self) -> &HookEnvelopeRun {
        match self {
            Self::Summary(inner) => &inner.run,
            Self::Full(inner) => &inner.run,
        }
    }

    pub fn step(&self) -> &HookEnvelopeStep {
        match self {
            Self::Summary(inner) => &inner.step,
            Self::Full(inner) => &inner.step,
        }
    }

    pub fn limits(&self) -> &HookEnvelopeLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookEnvelopePermissionDecidedSummary> for HookEnvelopePermissionDecided {
    fn from(value: HookEnvelopePermissionDecidedSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookEnvelopePermissionDecidedFull> for HookEnvelopePermissionDecided {
    fn from(value: HookEnvelopePermissionDecidedFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookEnvelopeInputOpened {
    Summary(HookEnvelopeInputOpenedSummary),
    Full(HookEnvelopeInputOpenedFull),
}

impl<'de> Deserialize<'de> for HookEnvelopeInputOpened {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag("HookEnvelopeInputOpened", "payloadMode", &value)),
        }
    }
}

impl HookEnvelopeInputOpened {
    pub fn payload_mode(&self) -> &'static str {
        match self {
            Self::Summary(_) => "summary",
            Self::Full(_) => "full",
        }
    }

    pub fn hook_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.hook_id,
            Self::Full(inner) => &inner.hook_id,
        }
    }

    pub fn delivery_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.delivery_id,
            Self::Full(inner) => &inner.delivery_id,
        }
    }

    pub fn redelivery(&self) -> bool {
        match self {
            Self::Summary(inner) => inner.redelivery,
            Self::Full(inner) => inner.redelivery,
        }
    }

    pub fn at(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.at,
            Self::Full(inner) => &inner.at,
        }
    }

    pub fn daemon(&self) -> &HookEnvelopeDaemon {
        match self {
            Self::Summary(inner) => &inner.daemon,
            Self::Full(inner) => &inner.daemon,
        }
    }

    pub fn run(&self) -> &HookEnvelopeRun {
        match self {
            Self::Summary(inner) => &inner.run,
            Self::Full(inner) => &inner.run,
        }
    }

    pub fn step(&self) -> &HookEnvelopeStep {
        match self {
            Self::Summary(inner) => &inner.step,
            Self::Full(inner) => &inner.step,
        }
    }

    pub fn limits(&self) -> &HookEnvelopeLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookEnvelopeInputOpenedSummary> for HookEnvelopeInputOpened {
    fn from(value: HookEnvelopeInputOpenedSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookEnvelopeInputOpenedFull> for HookEnvelopeInputOpened {
    fn from(value: HookEnvelopeInputOpenedFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookEnvelopeInputAnswered {
    Summary(HookEnvelopeInputAnsweredSummary),
    Full(HookEnvelopeInputAnsweredFull),
}

impl<'de> Deserialize<'de> for HookEnvelopeInputAnswered {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag("HookEnvelopeInputAnswered", "payloadMode", &value)),
        }
    }
}

impl HookEnvelopeInputAnswered {
    pub fn payload_mode(&self) -> &'static str {
        match self {
            Self::Summary(_) => "summary",
            Self::Full(_) => "full",
        }
    }

    pub fn hook_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.hook_id,
            Self::Full(inner) => &inner.hook_id,
        }
    }

    pub fn delivery_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.delivery_id,
            Self::Full(inner) => &inner.delivery_id,
        }
    }

    pub fn redelivery(&self) -> bool {
        match self {
            Self::Summary(inner) => inner.redelivery,
            Self::Full(inner) => inner.redelivery,
        }
    }

    pub fn at(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.at,
            Self::Full(inner) => &inner.at,
        }
    }

    pub fn daemon(&self) -> &HookEnvelopeDaemon {
        match self {
            Self::Summary(inner) => &inner.daemon,
            Self::Full(inner) => &inner.daemon,
        }
    }

    pub fn run(&self) -> &HookEnvelopeRun {
        match self {
            Self::Summary(inner) => &inner.run,
            Self::Full(inner) => &inner.run,
        }
    }

    pub fn step(&self) -> &HookEnvelopeStep {
        match self {
            Self::Summary(inner) => &inner.step,
            Self::Full(inner) => &inner.step,
        }
    }

    pub fn limits(&self) -> &HookEnvelopeLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookEnvelopeInputAnsweredSummary> for HookEnvelopeInputAnswered {
    fn from(value: HookEnvelopeInputAnsweredSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookEnvelopeInputAnsweredFull> for HookEnvelopeInputAnswered {
    fn from(value: HookEnvelopeInputAnsweredFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookEnvelopeArtifactRecorded {
    Summary(HookEnvelopeArtifactRecordedSummary),
    Full(HookEnvelopeArtifactRecordedFull),
}

impl<'de> Deserialize<'de> for HookEnvelopeArtifactRecorded {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag(
                "HookEnvelopeArtifactRecorded",
                "payloadMode",
                &value,
            )),
        }
    }
}

impl HookEnvelopeArtifactRecorded {
    pub fn payload_mode(&self) -> &'static str {
        match self {
            Self::Summary(_) => "summary",
            Self::Full(_) => "full",
        }
    }

    pub fn hook_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.hook_id,
            Self::Full(inner) => &inner.hook_id,
        }
    }

    pub fn delivery_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.delivery_id,
            Self::Full(inner) => &inner.delivery_id,
        }
    }

    pub fn redelivery(&self) -> bool {
        match self {
            Self::Summary(inner) => inner.redelivery,
            Self::Full(inner) => inner.redelivery,
        }
    }

    pub fn at(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.at,
            Self::Full(inner) => &inner.at,
        }
    }

    pub fn daemon(&self) -> &HookEnvelopeDaemon {
        match self {
            Self::Summary(inner) => &inner.daemon,
            Self::Full(inner) => &inner.daemon,
        }
    }

    pub fn run(&self) -> &HookEnvelopeRun {
        match self {
            Self::Summary(inner) => &inner.run,
            Self::Full(inner) => &inner.run,
        }
    }

    pub fn step(&self) -> &HookEnvelopeStep {
        match self {
            Self::Summary(inner) => &inner.step,
            Self::Full(inner) => &inner.step,
        }
    }

    pub fn limits(&self) -> &HookEnvelopeLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookEnvelopeArtifactRecordedSummary> for HookEnvelopeArtifactRecorded {
    fn from(value: HookEnvelopeArtifactRecordedSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookEnvelopeArtifactRecordedFull> for HookEnvelopeArtifactRecorded {
    fn from(value: HookEnvelopeArtifactRecordedFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookEnvelopePlanChanged {
    Summary(HookEnvelopePlanChangedSummary),
    Full(HookEnvelopePlanChangedFull),
}

impl<'de> Deserialize<'de> for HookEnvelopePlanChanged {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag("HookEnvelopePlanChanged", "payloadMode", &value)),
        }
    }
}

impl HookEnvelopePlanChanged {
    pub fn payload_mode(&self) -> &'static str {
        match self {
            Self::Summary(_) => "summary",
            Self::Full(_) => "full",
        }
    }

    pub fn hook_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.hook_id,
            Self::Full(inner) => &inner.hook_id,
        }
    }

    pub fn delivery_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.delivery_id,
            Self::Full(inner) => &inner.delivery_id,
        }
    }

    pub fn redelivery(&self) -> bool {
        match self {
            Self::Summary(inner) => inner.redelivery,
            Self::Full(inner) => inner.redelivery,
        }
    }

    pub fn at(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.at,
            Self::Full(inner) => &inner.at,
        }
    }

    pub fn daemon(&self) -> &HookEnvelopeDaemon {
        match self {
            Self::Summary(inner) => &inner.daemon,
            Self::Full(inner) => &inner.daemon,
        }
    }

    pub fn limits(&self) -> &HookEnvelopeLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookEnvelopePlanChangedSummary> for HookEnvelopePlanChanged {
    fn from(value: HookEnvelopePlanChangedSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookEnvelopePlanChangedFull> for HookEnvelopePlanChanged {
    fn from(value: HookEnvelopePlanChangedFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookEnvelopeMemoryChanged {
    Summary(HookEnvelopeMemoryChangedSummary),
    Full(HookEnvelopeMemoryChangedFull),
}

impl<'de> Deserialize<'de> for HookEnvelopeMemoryChanged {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag("HookEnvelopeMemoryChanged", "payloadMode", &value)),
        }
    }
}

impl HookEnvelopeMemoryChanged {
    pub fn payload_mode(&self) -> &'static str {
        match self {
            Self::Summary(_) => "summary",
            Self::Full(_) => "full",
        }
    }

    pub fn hook_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.hook_id,
            Self::Full(inner) => &inner.hook_id,
        }
    }

    pub fn delivery_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.delivery_id,
            Self::Full(inner) => &inner.delivery_id,
        }
    }

    pub fn redelivery(&self) -> bool {
        match self {
            Self::Summary(inner) => inner.redelivery,
            Self::Full(inner) => inner.redelivery,
        }
    }

    pub fn at(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.at,
            Self::Full(inner) => &inner.at,
        }
    }

    pub fn daemon(&self) -> &HookEnvelopeDaemon {
        match self {
            Self::Summary(inner) => &inner.daemon,
            Self::Full(inner) => &inner.daemon,
        }
    }

    pub fn payload(&self) -> &HookPayloadMemoryChanged {
        match self {
            Self::Summary(inner) => &inner.payload,
            Self::Full(inner) => &inner.payload,
        }
    }

    pub fn limits(&self) -> &HookEnvelopeLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookEnvelopeMemoryChangedSummary> for HookEnvelopeMemoryChanged {
    fn from(value: HookEnvelopeMemoryChangedSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookEnvelopeMemoryChangedFull> for HookEnvelopeMemoryChanged {
    fn from(value: HookEnvelopeMemoryChangedFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookEnvelopeRemoteChanged {
    Summary(HookEnvelopeRemoteChangedSummary),
    Full(HookEnvelopeRemoteChangedFull),
}

impl<'de> Deserialize<'de> for HookEnvelopeRemoteChanged {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag("HookEnvelopeRemoteChanged", "payloadMode", &value)),
        }
    }
}

impl HookEnvelopeRemoteChanged {
    pub fn payload_mode(&self) -> &'static str {
        match self {
            Self::Summary(_) => "summary",
            Self::Full(_) => "full",
        }
    }

    pub fn hook_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.hook_id,
            Self::Full(inner) => &inner.hook_id,
        }
    }

    pub fn delivery_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.delivery_id,
            Self::Full(inner) => &inner.delivery_id,
        }
    }

    pub fn redelivery(&self) -> bool {
        match self {
            Self::Summary(inner) => inner.redelivery,
            Self::Full(inner) => inner.redelivery,
        }
    }

    pub fn at(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.at,
            Self::Full(inner) => &inner.at,
        }
    }

    pub fn daemon(&self) -> &HookEnvelopeDaemon {
        match self {
            Self::Summary(inner) => &inner.daemon,
            Self::Full(inner) => &inner.daemon,
        }
    }

    pub fn run(&self) -> Option<&HookEnvelopeRun> {
        match self {
            Self::Summary(inner) => inner.run.as_ref(),
            Self::Full(inner) => inner.run.as_ref(),
        }
    }

    pub fn step(&self) -> Option<&HookEnvelopeStep> {
        match self {
            Self::Summary(inner) => inner.step.as_ref(),
            Self::Full(inner) => inner.step.as_ref(),
        }
    }

    pub fn limits(&self) -> &HookEnvelopeLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookEnvelopeRemoteChangedSummary> for HookEnvelopeRemoteChanged {
    fn from(value: HookEnvelopeRemoteChangedSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookEnvelopeRemoteChangedFull> for HookEnvelopeRemoteChanged {
    fn from(value: HookEnvelopeRemoteChangedFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookEnvelopeConfigApplied {
    Summary(HookEnvelopeConfigAppliedSummary),
    Full(HookEnvelopeConfigAppliedFull),
}

impl<'de> Deserialize<'de> for HookEnvelopeConfigApplied {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag("HookEnvelopeConfigApplied", "payloadMode", &value)),
        }
    }
}

impl HookEnvelopeConfigApplied {
    pub fn payload_mode(&self) -> &'static str {
        match self {
            Self::Summary(_) => "summary",
            Self::Full(_) => "full",
        }
    }

    pub fn hook_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.hook_id,
            Self::Full(inner) => &inner.hook_id,
        }
    }

    pub fn delivery_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.delivery_id,
            Self::Full(inner) => &inner.delivery_id,
        }
    }

    pub fn redelivery(&self) -> bool {
        match self {
            Self::Summary(inner) => inner.redelivery,
            Self::Full(inner) => inner.redelivery,
        }
    }

    pub fn at(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.at,
            Self::Full(inner) => &inner.at,
        }
    }

    pub fn daemon(&self) -> &HookEnvelopeDaemon {
        match self {
            Self::Summary(inner) => &inner.daemon,
            Self::Full(inner) => &inner.daemon,
        }
    }

    pub fn payload(&self) -> &HookPayloadConfigApplied {
        match self {
            Self::Summary(inner) => &inner.payload,
            Self::Full(inner) => &inner.payload,
        }
    }

    pub fn limits(&self) -> &HookEnvelopeLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookEnvelopeConfigAppliedSummary> for HookEnvelopeConfigApplied {
    fn from(value: HookEnvelopeConfigAppliedSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookEnvelopeConfigAppliedFull> for HookEnvelopeConfigApplied {
    fn from(value: HookEnvelopeConfigAppliedFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookEnvelopeDaemonStarted {
    Summary(HookEnvelopeDaemonStartedSummary),
    Full(HookEnvelopeDaemonStartedFull),
}

impl<'de> Deserialize<'de> for HookEnvelopeDaemonStarted {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag("HookEnvelopeDaemonStarted", "payloadMode", &value)),
        }
    }
}

impl HookEnvelopeDaemonStarted {
    pub fn payload_mode(&self) -> &'static str {
        match self {
            Self::Summary(_) => "summary",
            Self::Full(_) => "full",
        }
    }

    pub fn hook_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.hook_id,
            Self::Full(inner) => &inner.hook_id,
        }
    }

    pub fn delivery_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.delivery_id,
            Self::Full(inner) => &inner.delivery_id,
        }
    }

    pub fn redelivery(&self) -> bool {
        match self {
            Self::Summary(inner) => inner.redelivery,
            Self::Full(inner) => inner.redelivery,
        }
    }

    pub fn at(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.at,
            Self::Full(inner) => &inner.at,
        }
    }

    pub fn daemon(&self) -> &HookEnvelopeDaemon {
        match self {
            Self::Summary(inner) => &inner.daemon,
            Self::Full(inner) => &inner.daemon,
        }
    }

    pub fn limits(&self) -> &HookEnvelopeLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookEnvelopeDaemonStartedSummary> for HookEnvelopeDaemonStarted {
    fn from(value: HookEnvelopeDaemonStartedSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookEnvelopeDaemonStartedFull> for HookEnvelopeDaemonStarted {
    fn from(value: HookEnvelopeDaemonStartedFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookEnvelopeDaemonStopping {
    Summary(HookEnvelopeDaemonStoppingSummary),
    Full(HookEnvelopeDaemonStoppingFull),
}

impl<'de> Deserialize<'de> for HookEnvelopeDaemonStopping {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag("HookEnvelopeDaemonStopping", "payloadMode", &value)),
        }
    }
}

impl HookEnvelopeDaemonStopping {
    pub fn payload_mode(&self) -> &'static str {
        match self {
            Self::Summary(_) => "summary",
            Self::Full(_) => "full",
        }
    }

    pub fn hook_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.hook_id,
            Self::Full(inner) => &inner.hook_id,
        }
    }

    pub fn delivery_id(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.delivery_id,
            Self::Full(inner) => &inner.delivery_id,
        }
    }

    pub fn redelivery(&self) -> bool {
        match self {
            Self::Summary(inner) => inner.redelivery,
            Self::Full(inner) => inner.redelivery,
        }
    }

    pub fn at(&self) -> &str {
        match self {
            Self::Summary(inner) => &inner.at,
            Self::Full(inner) => &inner.at,
        }
    }

    pub fn daemon(&self) -> &HookEnvelopeDaemon {
        match self {
            Self::Summary(inner) => &inner.daemon,
            Self::Full(inner) => &inner.daemon,
        }
    }

    pub fn limits(&self) -> &HookEnvelopeLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookEnvelopeDaemonStoppingSummary> for HookEnvelopeDaemonStopping {
    fn from(value: HookEnvelopeDaemonStoppingSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookEnvelopeDaemonStoppingFull> for HookEnvelopeDaemonStopping {
    fn from(value: HookEnvelopeDaemonStoppingFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopeRunAdmitSummary {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub run: HookEnvelopeRun,
    pub payload: HookSummaryPayloadRunAdmit,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopeRunAdmitSummary {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "run.admit")?;
        map.serialize_entry("payloadMode", "summary")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("run", &self.run)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopeRunAdmitSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "run.admit";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopeRunAdmitFull {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub run: HookEnvelopeRun,
    pub payload: HookFullPayloadRunAdmit,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopeRunAdmitFull {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "run.admit")?;
        map.serialize_entry("payloadMode", "full")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("run", &self.run)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopeRunAdmitFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "run.admit";
    pub const PAYLOAD_MODE: &'static str = "full";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopeStepPreSummary {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub run: HookEnvelopeRun,
    pub step: HookEnvelopeStep,
    pub payload: HookSummaryPayloadStepPre,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopeStepPreSummary {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "step.pre")?;
        map.serialize_entry("payloadMode", "summary")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("run", &self.run)?;
        map.serialize_entry("step", &self.step)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopeStepPreSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "step.pre";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopeStepPreFull {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub run: HookEnvelopeRun,
    pub step: HookEnvelopeStep,
    pub payload: HookFullPayloadStepPre,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopeStepPreFull {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "step.pre")?;
        map.serialize_entry("payloadMode", "full")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("run", &self.run)?;
        map.serialize_entry("step", &self.step)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopeStepPreFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "step.pre";
    pub const PAYLOAD_MODE: &'static str = "full";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopePromptPreSummary {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub run: HookEnvelopeRun,
    pub step: HookEnvelopeStep,
    pub payload: HookSummaryPayloadPromptPre,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopePromptPreSummary {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "prompt.pre")?;
        map.serialize_entry("payloadMode", "summary")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("run", &self.run)?;
        map.serialize_entry("step", &self.step)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopePromptPreSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "prompt.pre";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopePromptPreFull {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub run: HookEnvelopeRun,
    pub step: HookEnvelopeStep,
    pub payload: HookPayloadPromptPre,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopePromptPreFull {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "prompt.pre")?;
        map.serialize_entry("payloadMode", "full")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("run", &self.run)?;
        map.serialize_entry("step", &self.step)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopePromptPreFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "prompt.pre";
    pub const PAYLOAD_MODE: &'static str = "full";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopeToolPreSummary {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub run: HookEnvelopeRun,
    pub step: HookEnvelopeStep,
    pub payload: HookSummaryPayloadToolPre,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopeToolPreSummary {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "tool.pre")?;
        map.serialize_entry("payloadMode", "summary")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("run", &self.run)?;
        map.serialize_entry("step", &self.step)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopeToolPreSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "tool.pre";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopeToolPreFull {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub run: HookEnvelopeRun,
    pub step: HookEnvelopeStep,
    pub payload: HookFullPayloadToolPre,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopeToolPreFull {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "tool.pre")?;
        map.serialize_entry("payloadMode", "full")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("run", &self.run)?;
        map.serialize_entry("step", &self.step)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopeToolPreFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "tool.pre";
    pub const PAYLOAD_MODE: &'static str = "full";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopePermissionRequestSummary {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub run: HookEnvelopeRun,
    pub step: HookEnvelopeStep,
    pub payload: HookSummaryPayloadPermissionRequest,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopePermissionRequestSummary {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "permission.request")?;
        map.serialize_entry("payloadMode", "summary")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("run", &self.run)?;
        map.serialize_entry("step", &self.step)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopePermissionRequestSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "permission.request";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopePermissionRequestFull {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub run: HookEnvelopeRun,
    pub step: HookEnvelopeStep,
    pub payload: HookFullPayloadPermissionRequest,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopePermissionRequestFull {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "permission.request")?;
        map.serialize_entry("payloadMode", "full")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("run", &self.run)?;
        map.serialize_entry("step", &self.step)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopePermissionRequestFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "permission.request";
    pub const PAYLOAD_MODE: &'static str = "full";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopeStepCompletingSummary {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub run: HookEnvelopeRun,
    pub step: HookEnvelopeStep,
    pub payload: HookSummaryPayloadStepCompleting,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopeStepCompletingSummary {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "step.completing")?;
        map.serialize_entry("payloadMode", "summary")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("run", &self.run)?;
        map.serialize_entry("step", &self.step)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopeStepCompletingSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "step.completing";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopeStepCompletingFull {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub run: HookEnvelopeRun,
    pub step: HookEnvelopeStep,
    pub payload: HookFullPayloadStepCompleting,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopeStepCompletingFull {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "step.completing")?;
        map.serialize_entry("payloadMode", "full")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("run", &self.run)?;
        map.serialize_entry("step", &self.step)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopeStepCompletingFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "step.completing";
    pub const PAYLOAD_MODE: &'static str = "full";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopeMemoryAdmittingSummary {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub run: Option<HookEnvelopeRun>,
    pub step: Option<HookEnvelopeStep>,
    pub payload: HookSummaryPayloadMemoryAdmitting,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopeMemoryAdmittingSummary {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "memory.admitting")?;
        map.serialize_entry("payloadMode", "summary")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        if let Some(value) = &self.run {
            map.serialize_entry("run", value)?;
        }
        if let Some(value) = &self.step {
            map.serialize_entry("step", value)?;
        }
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopeMemoryAdmittingSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "memory.admitting";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

impl HookEnvelopeMemoryAdmittingSummary {
    /// The fields without a default. The others have theirs.
    pub fn new(
        hook_id: String,
        delivery_id: String,
        redelivery: bool,
        at: String,
        daemon: HookEnvelopeDaemon,
        payload: HookSummaryPayloadMemoryAdmitting,
        limits: HookEnvelopeLimits,
    ) -> Self {
        Self {
            hook_id,
            delivery_id,
            redelivery,
            at,
            daemon,
            run: None,
            step: None,
            payload,
            limits,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopeMemoryAdmittingFull {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub run: Option<HookEnvelopeRun>,
    pub step: Option<HookEnvelopeStep>,
    pub payload: HookPayloadMemoryAdmitting,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopeMemoryAdmittingFull {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "memory.admitting")?;
        map.serialize_entry("payloadMode", "full")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        if let Some(value) = &self.run {
            map.serialize_entry("run", value)?;
        }
        if let Some(value) = &self.step {
            map.serialize_entry("step", value)?;
        }
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopeMemoryAdmittingFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "memory.admitting";
    pub const PAYLOAD_MODE: &'static str = "full";
}

impl HookEnvelopeMemoryAdmittingFull {
    /// The fields without a default. The others have theirs.
    pub fn new(
        hook_id: String,
        delivery_id: String,
        redelivery: bool,
        at: String,
        daemon: HookEnvelopeDaemon,
        payload: HookPayloadMemoryAdmitting,
        limits: HookEnvelopeLimits,
    ) -> Self {
        Self {
            hook_id,
            delivery_id,
            redelivery,
            at,
            daemon,
            run: None,
            step: None,
            payload,
            limits,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopeRunStartedSummary {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub run: HookEnvelopeRun,
    pub payload: HookSummaryPayloadRunStarted,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopeRunStartedSummary {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "run.started")?;
        map.serialize_entry("payloadMode", "summary")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("run", &self.run)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopeRunStartedSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "run.started";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopeRunStartedFull {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub run: HookEnvelopeRun,
    pub payload: HookFullPayloadRunStarted,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopeRunStartedFull {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "run.started")?;
        map.serialize_entry("payloadMode", "full")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("run", &self.run)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopeRunStartedFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "run.started";
    pub const PAYLOAD_MODE: &'static str = "full";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopeRunPausedSummary {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub run: HookEnvelopeRun,
    pub payload: HookSummaryPayloadRunPaused,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopeRunPausedSummary {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "run.paused")?;
        map.serialize_entry("payloadMode", "summary")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("run", &self.run)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopeRunPausedSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "run.paused";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopeRunPausedFull {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub run: HookEnvelopeRun,
    pub payload: HookFullPayloadRunPaused,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopeRunPausedFull {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "run.paused")?;
        map.serialize_entry("payloadMode", "full")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("run", &self.run)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopeRunPausedFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "run.paused";
    pub const PAYLOAD_MODE: &'static str = "full";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopeRunResumedSummary {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub run: HookEnvelopeRun,
    pub payload: HookSummaryPayloadRunResumed,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopeRunResumedSummary {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "run.resumed")?;
        map.serialize_entry("payloadMode", "summary")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("run", &self.run)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopeRunResumedSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "run.resumed";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopeRunResumedFull {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub run: HookEnvelopeRun,
    pub payload: HookFullPayloadRunResumed,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopeRunResumedFull {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "run.resumed")?;
        map.serialize_entry("payloadMode", "full")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("run", &self.run)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopeRunResumedFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "run.resumed";
    pub const PAYLOAD_MODE: &'static str = "full";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopeRunFinishedSummary {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub run: HookEnvelopeRun,
    pub payload: HookSummaryPayloadRunFinished,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopeRunFinishedSummary {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "run.finished")?;
        map.serialize_entry("payloadMode", "summary")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("run", &self.run)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopeRunFinishedSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "run.finished";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopeRunFinishedFull {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub run: HookEnvelopeRun,
    pub payload: HookFullPayloadRunFinished,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopeRunFinishedFull {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "run.finished")?;
        map.serialize_entry("payloadMode", "full")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("run", &self.run)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopeRunFinishedFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "run.finished";
    pub const PAYLOAD_MODE: &'static str = "full";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopeStepStartedSummary {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub run: HookEnvelopeRun,
    pub step: HookEnvelopeStep,
    pub payload: HookSummaryPayloadStepStarted,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopeStepStartedSummary {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "step.started")?;
        map.serialize_entry("payloadMode", "summary")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("run", &self.run)?;
        map.serialize_entry("step", &self.step)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopeStepStartedSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "step.started";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopeStepStartedFull {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub run: HookEnvelopeRun,
    pub step: HookEnvelopeStep,
    pub payload: HookFullPayloadStepStarted,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopeStepStartedFull {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "step.started")?;
        map.serialize_entry("payloadMode", "full")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("run", &self.run)?;
        map.serialize_entry("step", &self.step)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopeStepStartedFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "step.started";
    pub const PAYLOAD_MODE: &'static str = "full";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopeStepWaitingSummary {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub run: HookEnvelopeRun,
    pub step: HookEnvelopeStep,
    pub payload: HookSummaryPayloadStepWaiting,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopeStepWaitingSummary {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "step.waiting")?;
        map.serialize_entry("payloadMode", "summary")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("run", &self.run)?;
        map.serialize_entry("step", &self.step)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopeStepWaitingSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "step.waiting";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopeStepWaitingFull {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub run: HookEnvelopeRun,
    pub step: HookEnvelopeStep,
    pub payload: HookFullPayloadStepWaiting,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopeStepWaitingFull {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "step.waiting")?;
        map.serialize_entry("payloadMode", "full")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("run", &self.run)?;
        map.serialize_entry("step", &self.step)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopeStepWaitingFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "step.waiting";
    pub const PAYLOAD_MODE: &'static str = "full";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopeStepFinishedSummary {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub run: HookEnvelopeRun,
    pub step: HookEnvelopeStep,
    pub payload: HookSummaryPayloadStepFinished,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopeStepFinishedSummary {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "step.finished")?;
        map.serialize_entry("payloadMode", "summary")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("run", &self.run)?;
        map.serialize_entry("step", &self.step)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopeStepFinishedSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "step.finished";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopeStepFinishedFull {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub run: HookEnvelopeRun,
    pub step: HookEnvelopeStep,
    pub payload: HookFullPayloadStepFinished,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopeStepFinishedFull {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "step.finished")?;
        map.serialize_entry("payloadMode", "full")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("run", &self.run)?;
        map.serialize_entry("step", &self.step)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopeStepFinishedFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "step.finished";
    pub const PAYLOAD_MODE: &'static str = "full";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopeNodeTransitionSummary {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub run: HookEnvelopeRun,
    pub payload: HookSummaryPayloadNodeTransition,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopeNodeTransitionSummary {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "node.transition")?;
        map.serialize_entry("payloadMode", "summary")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("run", &self.run)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopeNodeTransitionSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "node.transition";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopeNodeTransitionFull {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub run: HookEnvelopeRun,
    pub payload: HookFullPayloadNodeTransition,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopeNodeTransitionFull {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "node.transition")?;
        map.serialize_entry("payloadMode", "full")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("run", &self.run)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopeNodeTransitionFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "node.transition";
    pub const PAYLOAD_MODE: &'static str = "full";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopeAgentSessionOpenedSummary {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub run: HookEnvelopeRun,
    pub step: HookEnvelopeStep,
    pub payload: HookSummaryPayloadAgentSessionOpened,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopeAgentSessionOpenedSummary {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "agent.session.opened")?;
        map.serialize_entry("payloadMode", "summary")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("run", &self.run)?;
        map.serialize_entry("step", &self.step)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopeAgentSessionOpenedSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "agent.session.opened";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopeAgentSessionOpenedFull {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub run: HookEnvelopeRun,
    pub step: HookEnvelopeStep,
    pub payload: HookFullPayloadAgentSessionOpened,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopeAgentSessionOpenedFull {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "agent.session.opened")?;
        map.serialize_entry("payloadMode", "full")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("run", &self.run)?;
        map.serialize_entry("step", &self.step)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopeAgentSessionOpenedFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "agent.session.opened";
    pub const PAYLOAD_MODE: &'static str = "full";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopeAgentSessionClosedSummary {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub run: HookEnvelopeRun,
    pub step: HookEnvelopeStep,
    pub payload: HookSummaryPayloadAgentSessionClosed,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopeAgentSessionClosedSummary {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "agent.session.closed")?;
        map.serialize_entry("payloadMode", "summary")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("run", &self.run)?;
        map.serialize_entry("step", &self.step)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopeAgentSessionClosedSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "agent.session.closed";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopeAgentSessionClosedFull {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub run: HookEnvelopeRun,
    pub step: HookEnvelopeStep,
    pub payload: HookFullPayloadAgentSessionClosed,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopeAgentSessionClosedFull {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "agent.session.closed")?;
        map.serialize_entry("payloadMode", "full")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("run", &self.run)?;
        map.serialize_entry("step", &self.step)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopeAgentSessionClosedFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "agent.session.closed";
    pub const PAYLOAD_MODE: &'static str = "full";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopeToolPostSummary {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub run: HookEnvelopeRun,
    pub step: HookEnvelopeStep,
    pub payload: HookSummaryPayloadToolPost,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopeToolPostSummary {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "tool.post")?;
        map.serialize_entry("payloadMode", "summary")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("run", &self.run)?;
        map.serialize_entry("step", &self.step)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopeToolPostSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "tool.post";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopeToolPostFull {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub run: HookEnvelopeRun,
    pub step: HookEnvelopeStep,
    pub payload: HookFullPayloadToolPost,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopeToolPostFull {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "tool.post")?;
        map.serialize_entry("payloadMode", "full")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("run", &self.run)?;
        map.serialize_entry("step", &self.step)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopeToolPostFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "tool.post";
    pub const PAYLOAD_MODE: &'static str = "full";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopePermissionDecidedSummary {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub run: HookEnvelopeRun,
    pub step: HookEnvelopeStep,
    pub payload: HookSummaryPayloadPermissionDecided,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopePermissionDecidedSummary {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "permission.decided")?;
        map.serialize_entry("payloadMode", "summary")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("run", &self.run)?;
        map.serialize_entry("step", &self.step)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopePermissionDecidedSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "permission.decided";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopePermissionDecidedFull {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub run: HookEnvelopeRun,
    pub step: HookEnvelopeStep,
    pub payload: HookFullPayloadPermissionDecided,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopePermissionDecidedFull {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "permission.decided")?;
        map.serialize_entry("payloadMode", "full")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("run", &self.run)?;
        map.serialize_entry("step", &self.step)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopePermissionDecidedFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "permission.decided";
    pub const PAYLOAD_MODE: &'static str = "full";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopeInputOpenedSummary {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub run: HookEnvelopeRun,
    pub step: HookEnvelopeStep,
    pub payload: HookSummaryPayloadInputOpened,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopeInputOpenedSummary {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "input.opened")?;
        map.serialize_entry("payloadMode", "summary")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("run", &self.run)?;
        map.serialize_entry("step", &self.step)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopeInputOpenedSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "input.opened";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopeInputOpenedFull {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub run: HookEnvelopeRun,
    pub step: HookEnvelopeStep,
    pub payload: HookFullPayloadInputOpened,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopeInputOpenedFull {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "input.opened")?;
        map.serialize_entry("payloadMode", "full")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("run", &self.run)?;
        map.serialize_entry("step", &self.step)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopeInputOpenedFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "input.opened";
    pub const PAYLOAD_MODE: &'static str = "full";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopeInputAnsweredSummary {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub run: HookEnvelopeRun,
    pub step: HookEnvelopeStep,
    pub payload: HookSummaryPayloadInputAnswered,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopeInputAnsweredSummary {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "input.answered")?;
        map.serialize_entry("payloadMode", "summary")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("run", &self.run)?;
        map.serialize_entry("step", &self.step)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopeInputAnsweredSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "input.answered";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopeInputAnsweredFull {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub run: HookEnvelopeRun,
    pub step: HookEnvelopeStep,
    pub payload: HookFullPayloadInputAnswered,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopeInputAnsweredFull {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "input.answered")?;
        map.serialize_entry("payloadMode", "full")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("run", &self.run)?;
        map.serialize_entry("step", &self.step)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopeInputAnsweredFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "input.answered";
    pub const PAYLOAD_MODE: &'static str = "full";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopeArtifactRecordedSummary {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub run: HookEnvelopeRun,
    pub step: HookEnvelopeStep,
    pub payload: HookSummaryPayloadArtifactRecorded,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopeArtifactRecordedSummary {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "artifact.recorded")?;
        map.serialize_entry("payloadMode", "summary")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("run", &self.run)?;
        map.serialize_entry("step", &self.step)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopeArtifactRecordedSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "artifact.recorded";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopeArtifactRecordedFull {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub run: HookEnvelopeRun,
    pub step: HookEnvelopeStep,
    pub payload: HookFullPayloadArtifactRecorded,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopeArtifactRecordedFull {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "artifact.recorded")?;
        map.serialize_entry("payloadMode", "full")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("run", &self.run)?;
        map.serialize_entry("step", &self.step)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopeArtifactRecordedFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "artifact.recorded";
    pub const PAYLOAD_MODE: &'static str = "full";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopePlanChangedSummary {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub payload: HookSummaryPayloadPlanChanged,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopePlanChangedSummary {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "plan.changed")?;
        map.serialize_entry("payloadMode", "summary")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopePlanChangedSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "plan.changed";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopePlanChangedFull {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub payload: HookFullPayloadPlanChanged,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopePlanChangedFull {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "plan.changed")?;
        map.serialize_entry("payloadMode", "full")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopePlanChangedFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "plan.changed";
    pub const PAYLOAD_MODE: &'static str = "full";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopeMemoryChangedSummary {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub payload: HookPayloadMemoryChanged,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopeMemoryChangedSummary {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "memory.changed")?;
        map.serialize_entry("payloadMode", "summary")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopeMemoryChangedSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "memory.changed";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopeMemoryChangedFull {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub payload: HookPayloadMemoryChanged,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopeMemoryChangedFull {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "memory.changed")?;
        map.serialize_entry("payloadMode", "full")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopeMemoryChangedFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "memory.changed";
    pub const PAYLOAD_MODE: &'static str = "full";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopeRemoteChangedSummary {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub run: Option<HookEnvelopeRun>,
    pub step: Option<HookEnvelopeStep>,
    pub payload: HookSummaryPayloadRemoteChanged,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopeRemoteChangedSummary {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "remote.changed")?;
        map.serialize_entry("payloadMode", "summary")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        if let Some(value) = &self.run {
            map.serialize_entry("run", value)?;
        }
        if let Some(value) = &self.step {
            map.serialize_entry("step", value)?;
        }
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopeRemoteChangedSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "remote.changed";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

impl HookEnvelopeRemoteChangedSummary {
    /// The fields without a default. The others have theirs.
    pub fn new(
        hook_id: String,
        delivery_id: String,
        redelivery: bool,
        at: String,
        daemon: HookEnvelopeDaemon,
        payload: HookSummaryPayloadRemoteChanged,
        limits: HookEnvelopeLimits,
    ) -> Self {
        Self {
            hook_id,
            delivery_id,
            redelivery,
            at,
            daemon,
            run: None,
            step: None,
            payload,
            limits,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopeRemoteChangedFull {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub run: Option<HookEnvelopeRun>,
    pub step: Option<HookEnvelopeStep>,
    pub payload: HookFullPayloadRemoteChanged,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopeRemoteChangedFull {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "remote.changed")?;
        map.serialize_entry("payloadMode", "full")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        if let Some(value) = &self.run {
            map.serialize_entry("run", value)?;
        }
        if let Some(value) = &self.step {
            map.serialize_entry("step", value)?;
        }
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopeRemoteChangedFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "remote.changed";
    pub const PAYLOAD_MODE: &'static str = "full";
}

impl HookEnvelopeRemoteChangedFull {
    /// The fields without a default. The others have theirs.
    pub fn new(
        hook_id: String,
        delivery_id: String,
        redelivery: bool,
        at: String,
        daemon: HookEnvelopeDaemon,
        payload: HookFullPayloadRemoteChanged,
        limits: HookEnvelopeLimits,
    ) -> Self {
        Self {
            hook_id,
            delivery_id,
            redelivery,
            at,
            daemon,
            run: None,
            step: None,
            payload,
            limits,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopeConfigAppliedSummary {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub payload: HookPayloadConfigApplied,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopeConfigAppliedSummary {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "config.applied")?;
        map.serialize_entry("payloadMode", "summary")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopeConfigAppliedSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "config.applied";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopeConfigAppliedFull {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub payload: HookPayloadConfigApplied,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopeConfigAppliedFull {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "config.applied")?;
        map.serialize_entry("payloadMode", "full")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopeConfigAppliedFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "config.applied";
    pub const PAYLOAD_MODE: &'static str = "full";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopeDaemonStartedSummary {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub payload: HookSummaryPayloadDaemonStarted,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopeDaemonStartedSummary {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "daemon.started")?;
        map.serialize_entry("payloadMode", "summary")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopeDaemonStartedSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "daemon.started";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopeDaemonStartedFull {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub payload: HookFullPayloadDaemonStarted,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopeDaemonStartedFull {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "daemon.started")?;
        map.serialize_entry("payloadMode", "full")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopeDaemonStartedFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "daemon.started";
    pub const PAYLOAD_MODE: &'static str = "full";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopeDaemonStoppingSummary {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub payload: HookSummaryPayloadDaemonStopping,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopeDaemonStoppingSummary {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "daemon.stopping")?;
        map.serialize_entry("payloadMode", "summary")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopeDaemonStoppingSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "daemon.stopping";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEnvelopeDaemonStoppingFull {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub payload: HookFullPayloadDaemonStopping,
    pub limits: HookEnvelopeLimits,
}

impl Serialize for HookEnvelopeDaemonStoppingFull {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("event", "daemon.stopping")?;
        map.serialize_entry("payloadMode", "full")?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("daemon", &self.daemon)?;
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl HookEnvelopeDaemonStoppingFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "daemon.stopping";
    pub const PAYLOAD_MODE: &'static str = "full";
}

/// `id`
pub static ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 1722);
/// `HookEnvelopeDaemonSchema`
pub static HOOK_ENVELOPE_DAEMON_SCHEMA: Schema = Schema::at(&super::GRAPH, 1724);
/// `HookEnvelopeRunSchema`
pub static HOOK_ENVELOPE_RUN_SCHEMA: Schema = Schema::at(&super::GRAPH, 1725);
/// `HookEnvelopeStepSchema`
pub static HOOK_ENVELOPE_STEP_SCHEMA: Schema = Schema::at(&super::GRAPH, 1727);
/// `HookEnvelopeLimitsSchema`
pub static HOOK_ENVELOPE_LIMITS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1728);
/// `HookEnvelopeSchema`
pub static HOOK_ENVELOPE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1837);
/// `HOOK_ENVELOPE_SCHEMAS`
pub static HOOK_ENVELOPE_SCHEMAS: SchemaTable = SchemaTable::new(&[
    ("run.admit", &super::GRAPH, 1734),
    ("step.pre", &super::GRAPH, 1738),
    ("prompt.pre", &super::GRAPH, 1742),
    ("tool.pre", &super::GRAPH, 1746),
    ("permission.request", &super::GRAPH, 1750),
    ("step.completing", &super::GRAPH, 1754),
    ("memory.admitting", &super::GRAPH, 1760),
    ("run.started", &super::GRAPH, 1763),
    ("run.paused", &super::GRAPH, 1766),
    ("run.resumed", &super::GRAPH, 1769),
    ("run.finished", &super::GRAPH, 1773),
    ("step.started", &super::GRAPH, 1776),
    ("step.waiting", &super::GRAPH, 1779),
    ("step.finished", &super::GRAPH, 1783),
    ("node.transition", &super::GRAPH, 1787),
    ("agent.session.opened", &super::GRAPH, 1790),
    ("agent.session.closed", &super::GRAPH, 1793),
    ("tool.post", &super::GRAPH, 1797),
    ("permission.decided", &super::GRAPH, 1801),
    ("input.opened", &super::GRAPH, 1805),
    ("input.answered", &super::GRAPH, 1809),
    ("artifact.recorded", &super::GRAPH, 1812),
    ("plan.changed", &super::GRAPH, 1816),
    ("memory.changed", &super::GRAPH, 1820),
    ("remote.changed", &super::GRAPH, 1824),
    ("config.applied", &super::GRAPH, 1828),
    ("daemon.started", &super::GRAPH, 1832),
    ("daemon.stopping", &super::GRAPH, 1836),
]);
orrery_schema::parsed!(HookEnvelopeDaemon, HOOK_ENVELOPE_DAEMON_SCHEMA);
orrery_schema::parsed!(HookEnvelopeRun, HOOK_ENVELOPE_RUN_SCHEMA);
orrery_schema::parsed!(HookEnvelopeStep, HOOK_ENVELOPE_STEP_SCHEMA);
orrery_schema::parsed!(HookEnvelopeLimits, HOOK_ENVELOPE_LIMITS_SCHEMA);
orrery_schema::parsed!(HookEnvelope, HOOK_ENVELOPE_SCHEMA);
