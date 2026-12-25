//! Generated from packages/core/src/hooks/delivery.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use orrery_schema::SchemaTable;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use super::hooks_envelope::{HookEnvelopeDaemon, HookEnvelopeRun, HookEnvelopeStep};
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

/// `limits` of a deliverable envelope: every string from the run has passed redaction.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct HookDeliveryLimits {
    /// Paths of the fields cut to their bound, such as `payload.title`.
    pub truncated: Vec<String>,
}

impl Serialize for HookDeliveryLimits {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("truncated", &self.truncated)?;
        map.serialize_entry("redacted", &true)?;
        map.end()
    }
}

impl HookDeliveryLimits {
    pub const REDACTED: bool = true;
}

/// Any envelope that may be sent: redacted, true to its payload mode, within its byte bound.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookDeliveryEnvelope {
    RunAdmit(HookDeliveryEnvelopeRunAdmit),
    StepPre(HookDeliveryEnvelopeStepPre),
    PromptPre(HookDeliveryEnvelopePromptPre),
    ToolPre(HookDeliveryEnvelopeToolPre),
    PermissionRequest(HookDeliveryEnvelopePermissionRequest),
    StepCompleting(HookDeliveryEnvelopeStepCompleting),
    MemoryAdmitting(HookDeliveryEnvelopeMemoryAdmitting),
    RunStarted(HookDeliveryEnvelopeRunStarted),
    RunPaused(HookDeliveryEnvelopeRunPaused),
    RunResumed(HookDeliveryEnvelopeRunResumed),
    RunFinished(HookDeliveryEnvelopeRunFinished),
    StepStarted(HookDeliveryEnvelopeStepStarted),
    StepWaiting(HookDeliveryEnvelopeStepWaiting),
    StepFinished(HookDeliveryEnvelopeStepFinished),
    NodeTransition(HookDeliveryEnvelopeNodeTransition),
    AgentSessionOpened(HookDeliveryEnvelopeAgentSessionOpened),
    AgentSessionClosed(HookDeliveryEnvelopeAgentSessionClosed),
    ToolPost(HookDeliveryEnvelopeToolPost),
    PermissionDecided(HookDeliveryEnvelopePermissionDecided),
    InputOpened(HookDeliveryEnvelopeInputOpened),
    InputAnswered(HookDeliveryEnvelopeInputAnswered),
    ArtifactRecorded(HookDeliveryEnvelopeArtifactRecorded),
    PlanChanged(HookDeliveryEnvelopePlanChanged),
    MemoryChanged(HookDeliveryEnvelopeMemoryChanged),
    RemoteChanged(HookDeliveryEnvelopeRemoteChanged),
    ConfigApplied(HookDeliveryEnvelopeConfigApplied),
    DaemonStarted(HookDeliveryEnvelopeDaemonStarted),
    DaemonStopping(HookDeliveryEnvelopeDaemonStopping),
}

impl<'de> Deserialize<'de> for HookDeliveryEnvelope {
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
            _ => Err(types::unknown_tag("HookDeliveryEnvelope", "event", &value)),
        }
    }
}

impl HookDeliveryEnvelope {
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

impl From<HookDeliveryEnvelopeRunAdmit> for HookDeliveryEnvelope {
    fn from(value: HookDeliveryEnvelopeRunAdmit) -> Self {
        Self::RunAdmit(value)
    }
}

impl From<HookDeliveryEnvelopeStepPre> for HookDeliveryEnvelope {
    fn from(value: HookDeliveryEnvelopeStepPre) -> Self {
        Self::StepPre(value)
    }
}

impl From<HookDeliveryEnvelopePromptPre> for HookDeliveryEnvelope {
    fn from(value: HookDeliveryEnvelopePromptPre) -> Self {
        Self::PromptPre(value)
    }
}

impl From<HookDeliveryEnvelopeToolPre> for HookDeliveryEnvelope {
    fn from(value: HookDeliveryEnvelopeToolPre) -> Self {
        Self::ToolPre(value)
    }
}

impl From<HookDeliveryEnvelopePermissionRequest> for HookDeliveryEnvelope {
    fn from(value: HookDeliveryEnvelopePermissionRequest) -> Self {
        Self::PermissionRequest(value)
    }
}

impl From<HookDeliveryEnvelopeStepCompleting> for HookDeliveryEnvelope {
    fn from(value: HookDeliveryEnvelopeStepCompleting) -> Self {
        Self::StepCompleting(value)
    }
}

impl From<HookDeliveryEnvelopeMemoryAdmitting> for HookDeliveryEnvelope {
    fn from(value: HookDeliveryEnvelopeMemoryAdmitting) -> Self {
        Self::MemoryAdmitting(value)
    }
}

impl From<HookDeliveryEnvelopeRunStarted> for HookDeliveryEnvelope {
    fn from(value: HookDeliveryEnvelopeRunStarted) -> Self {
        Self::RunStarted(value)
    }
}

impl From<HookDeliveryEnvelopeRunPaused> for HookDeliveryEnvelope {
    fn from(value: HookDeliveryEnvelopeRunPaused) -> Self {
        Self::RunPaused(value)
    }
}

impl From<HookDeliveryEnvelopeRunResumed> for HookDeliveryEnvelope {
    fn from(value: HookDeliveryEnvelopeRunResumed) -> Self {
        Self::RunResumed(value)
    }
}

impl From<HookDeliveryEnvelopeRunFinished> for HookDeliveryEnvelope {
    fn from(value: HookDeliveryEnvelopeRunFinished) -> Self {
        Self::RunFinished(value)
    }
}

impl From<HookDeliveryEnvelopeStepStarted> for HookDeliveryEnvelope {
    fn from(value: HookDeliveryEnvelopeStepStarted) -> Self {
        Self::StepStarted(value)
    }
}

impl From<HookDeliveryEnvelopeStepWaiting> for HookDeliveryEnvelope {
    fn from(value: HookDeliveryEnvelopeStepWaiting) -> Self {
        Self::StepWaiting(value)
    }
}

impl From<HookDeliveryEnvelopeStepFinished> for HookDeliveryEnvelope {
    fn from(value: HookDeliveryEnvelopeStepFinished) -> Self {
        Self::StepFinished(value)
    }
}

impl From<HookDeliveryEnvelopeNodeTransition> for HookDeliveryEnvelope {
    fn from(value: HookDeliveryEnvelopeNodeTransition) -> Self {
        Self::NodeTransition(value)
    }
}

impl From<HookDeliveryEnvelopeAgentSessionOpened> for HookDeliveryEnvelope {
    fn from(value: HookDeliveryEnvelopeAgentSessionOpened) -> Self {
        Self::AgentSessionOpened(value)
    }
}

impl From<HookDeliveryEnvelopeAgentSessionClosed> for HookDeliveryEnvelope {
    fn from(value: HookDeliveryEnvelopeAgentSessionClosed) -> Self {
        Self::AgentSessionClosed(value)
    }
}

impl From<HookDeliveryEnvelopeToolPost> for HookDeliveryEnvelope {
    fn from(value: HookDeliveryEnvelopeToolPost) -> Self {
        Self::ToolPost(value)
    }
}

impl From<HookDeliveryEnvelopePermissionDecided> for HookDeliveryEnvelope {
    fn from(value: HookDeliveryEnvelopePermissionDecided) -> Self {
        Self::PermissionDecided(value)
    }
}

impl From<HookDeliveryEnvelopeInputOpened> for HookDeliveryEnvelope {
    fn from(value: HookDeliveryEnvelopeInputOpened) -> Self {
        Self::InputOpened(value)
    }
}

impl From<HookDeliveryEnvelopeInputAnswered> for HookDeliveryEnvelope {
    fn from(value: HookDeliveryEnvelopeInputAnswered) -> Self {
        Self::InputAnswered(value)
    }
}

impl From<HookDeliveryEnvelopeArtifactRecorded> for HookDeliveryEnvelope {
    fn from(value: HookDeliveryEnvelopeArtifactRecorded) -> Self {
        Self::ArtifactRecorded(value)
    }
}

impl From<HookDeliveryEnvelopePlanChanged> for HookDeliveryEnvelope {
    fn from(value: HookDeliveryEnvelopePlanChanged) -> Self {
        Self::PlanChanged(value)
    }
}

impl From<HookDeliveryEnvelopeMemoryChanged> for HookDeliveryEnvelope {
    fn from(value: HookDeliveryEnvelopeMemoryChanged) -> Self {
        Self::MemoryChanged(value)
    }
}

impl From<HookDeliveryEnvelopeRemoteChanged> for HookDeliveryEnvelope {
    fn from(value: HookDeliveryEnvelopeRemoteChanged) -> Self {
        Self::RemoteChanged(value)
    }
}

impl From<HookDeliveryEnvelopeConfigApplied> for HookDeliveryEnvelope {
    fn from(value: HookDeliveryEnvelopeConfigApplied) -> Self {
        Self::ConfigApplied(value)
    }
}

impl From<HookDeliveryEnvelopeDaemonStarted> for HookDeliveryEnvelope {
    fn from(value: HookDeliveryEnvelopeDaemonStarted) -> Self {
        Self::DaemonStarted(value)
    }
}

impl From<HookDeliveryEnvelopeDaemonStopping> for HookDeliveryEnvelope {
    fn from(value: HookDeliveryEnvelopeDaemonStopping) -> Self {
        Self::DaemonStopping(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookDeliveryEnvelopeRunAdmit {
    Summary(HookDeliveryEnvelopeRunAdmitSummary),
    Full(HookDeliveryEnvelopeRunAdmitFull),
}

impl<'de> Deserialize<'de> for HookDeliveryEnvelopeRunAdmit {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag(
                "HookDeliveryEnvelopeRunAdmit",
                "payloadMode",
                &value,
            )),
        }
    }
}

impl HookDeliveryEnvelopeRunAdmit {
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

    pub fn limits(&self) -> &HookDeliveryLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookDeliveryEnvelopeRunAdmitSummary> for HookDeliveryEnvelopeRunAdmit {
    fn from(value: HookDeliveryEnvelopeRunAdmitSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookDeliveryEnvelopeRunAdmitFull> for HookDeliveryEnvelopeRunAdmit {
    fn from(value: HookDeliveryEnvelopeRunAdmitFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookDeliveryEnvelopeStepPre {
    Summary(HookDeliveryEnvelopeStepPreSummary),
    Full(HookDeliveryEnvelopeStepPreFull),
}

impl<'de> Deserialize<'de> for HookDeliveryEnvelopeStepPre {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag("HookDeliveryEnvelopeStepPre", "payloadMode", &value)),
        }
    }
}

impl HookDeliveryEnvelopeStepPre {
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

    pub fn limits(&self) -> &HookDeliveryLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookDeliveryEnvelopeStepPreSummary> for HookDeliveryEnvelopeStepPre {
    fn from(value: HookDeliveryEnvelopeStepPreSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookDeliveryEnvelopeStepPreFull> for HookDeliveryEnvelopeStepPre {
    fn from(value: HookDeliveryEnvelopeStepPreFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookDeliveryEnvelopePromptPre {
    Summary(HookDeliveryEnvelopePromptPreSummary),
    Full(HookDeliveryEnvelopePromptPreFull),
}

impl<'de> Deserialize<'de> for HookDeliveryEnvelopePromptPre {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag(
                "HookDeliveryEnvelopePromptPre",
                "payloadMode",
                &value,
            )),
        }
    }
}

impl HookDeliveryEnvelopePromptPre {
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

    pub fn limits(&self) -> &HookDeliveryLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookDeliveryEnvelopePromptPreSummary> for HookDeliveryEnvelopePromptPre {
    fn from(value: HookDeliveryEnvelopePromptPreSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookDeliveryEnvelopePromptPreFull> for HookDeliveryEnvelopePromptPre {
    fn from(value: HookDeliveryEnvelopePromptPreFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookDeliveryEnvelopeToolPre {
    Summary(HookDeliveryEnvelopeToolPreSummary),
    Full(HookDeliveryEnvelopeToolPreFull),
}

impl<'de> Deserialize<'de> for HookDeliveryEnvelopeToolPre {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag("HookDeliveryEnvelopeToolPre", "payloadMode", &value)),
        }
    }
}

impl HookDeliveryEnvelopeToolPre {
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

    pub fn limits(&self) -> &HookDeliveryLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookDeliveryEnvelopeToolPreSummary> for HookDeliveryEnvelopeToolPre {
    fn from(value: HookDeliveryEnvelopeToolPreSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookDeliveryEnvelopeToolPreFull> for HookDeliveryEnvelopeToolPre {
    fn from(value: HookDeliveryEnvelopeToolPreFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookDeliveryEnvelopePermissionRequest {
    Summary(HookDeliveryEnvelopePermissionRequestSummary),
    Full(HookDeliveryEnvelopePermissionRequestFull),
}

impl<'de> Deserialize<'de> for HookDeliveryEnvelopePermissionRequest {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag(
                "HookDeliveryEnvelopePermissionRequest",
                "payloadMode",
                &value,
            )),
        }
    }
}

impl HookDeliveryEnvelopePermissionRequest {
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

    pub fn limits(&self) -> &HookDeliveryLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookDeliveryEnvelopePermissionRequestSummary> for HookDeliveryEnvelopePermissionRequest {
    fn from(value: HookDeliveryEnvelopePermissionRequestSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookDeliveryEnvelopePermissionRequestFull> for HookDeliveryEnvelopePermissionRequest {
    fn from(value: HookDeliveryEnvelopePermissionRequestFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookDeliveryEnvelopeStepCompleting {
    Summary(HookDeliveryEnvelopeStepCompletingSummary),
    Full(HookDeliveryEnvelopeStepCompletingFull),
}

impl<'de> Deserialize<'de> for HookDeliveryEnvelopeStepCompleting {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag(
                "HookDeliveryEnvelopeStepCompleting",
                "payloadMode",
                &value,
            )),
        }
    }
}

impl HookDeliveryEnvelopeStepCompleting {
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

    pub fn limits(&self) -> &HookDeliveryLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookDeliveryEnvelopeStepCompletingSummary> for HookDeliveryEnvelopeStepCompleting {
    fn from(value: HookDeliveryEnvelopeStepCompletingSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookDeliveryEnvelopeStepCompletingFull> for HookDeliveryEnvelopeStepCompleting {
    fn from(value: HookDeliveryEnvelopeStepCompletingFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookDeliveryEnvelopeMemoryAdmitting {
    Summary(HookDeliveryEnvelopeMemoryAdmittingSummary),
    Full(HookDeliveryEnvelopeMemoryAdmittingFull),
}

impl<'de> Deserialize<'de> for HookDeliveryEnvelopeMemoryAdmitting {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag(
                "HookDeliveryEnvelopeMemoryAdmitting",
                "payloadMode",
                &value,
            )),
        }
    }
}

impl HookDeliveryEnvelopeMemoryAdmitting {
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

    pub fn limits(&self) -> &HookDeliveryLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookDeliveryEnvelopeMemoryAdmittingSummary> for HookDeliveryEnvelopeMemoryAdmitting {
    fn from(value: HookDeliveryEnvelopeMemoryAdmittingSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookDeliveryEnvelopeMemoryAdmittingFull> for HookDeliveryEnvelopeMemoryAdmitting {
    fn from(value: HookDeliveryEnvelopeMemoryAdmittingFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookDeliveryEnvelopeRunStarted {
    Summary(HookDeliveryEnvelopeRunStartedSummary),
    Full(HookDeliveryEnvelopeRunStartedFull),
}

impl<'de> Deserialize<'de> for HookDeliveryEnvelopeRunStarted {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag(
                "HookDeliveryEnvelopeRunStarted",
                "payloadMode",
                &value,
            )),
        }
    }
}

impl HookDeliveryEnvelopeRunStarted {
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

    pub fn limits(&self) -> &HookDeliveryLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookDeliveryEnvelopeRunStartedSummary> for HookDeliveryEnvelopeRunStarted {
    fn from(value: HookDeliveryEnvelopeRunStartedSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookDeliveryEnvelopeRunStartedFull> for HookDeliveryEnvelopeRunStarted {
    fn from(value: HookDeliveryEnvelopeRunStartedFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookDeliveryEnvelopeRunPaused {
    Summary(HookDeliveryEnvelopeRunPausedSummary),
    Full(HookDeliveryEnvelopeRunPausedFull),
}

impl<'de> Deserialize<'de> for HookDeliveryEnvelopeRunPaused {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag(
                "HookDeliveryEnvelopeRunPaused",
                "payloadMode",
                &value,
            )),
        }
    }
}

impl HookDeliveryEnvelopeRunPaused {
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

    pub fn limits(&self) -> &HookDeliveryLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookDeliveryEnvelopeRunPausedSummary> for HookDeliveryEnvelopeRunPaused {
    fn from(value: HookDeliveryEnvelopeRunPausedSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookDeliveryEnvelopeRunPausedFull> for HookDeliveryEnvelopeRunPaused {
    fn from(value: HookDeliveryEnvelopeRunPausedFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookDeliveryEnvelopeRunResumed {
    Summary(HookDeliveryEnvelopeRunResumedSummary),
    Full(HookDeliveryEnvelopeRunResumedFull),
}

impl<'de> Deserialize<'de> for HookDeliveryEnvelopeRunResumed {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag(
                "HookDeliveryEnvelopeRunResumed",
                "payloadMode",
                &value,
            )),
        }
    }
}

impl HookDeliveryEnvelopeRunResumed {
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

    pub fn limits(&self) -> &HookDeliveryLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookDeliveryEnvelopeRunResumedSummary> for HookDeliveryEnvelopeRunResumed {
    fn from(value: HookDeliveryEnvelopeRunResumedSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookDeliveryEnvelopeRunResumedFull> for HookDeliveryEnvelopeRunResumed {
    fn from(value: HookDeliveryEnvelopeRunResumedFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookDeliveryEnvelopeRunFinished {
    Summary(HookDeliveryEnvelopeRunFinishedSummary),
    Full(HookDeliveryEnvelopeRunFinishedFull),
}

impl<'de> Deserialize<'de> for HookDeliveryEnvelopeRunFinished {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag(
                "HookDeliveryEnvelopeRunFinished",
                "payloadMode",
                &value,
            )),
        }
    }
}

impl HookDeliveryEnvelopeRunFinished {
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

    pub fn limits(&self) -> &HookDeliveryLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookDeliveryEnvelopeRunFinishedSummary> for HookDeliveryEnvelopeRunFinished {
    fn from(value: HookDeliveryEnvelopeRunFinishedSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookDeliveryEnvelopeRunFinishedFull> for HookDeliveryEnvelopeRunFinished {
    fn from(value: HookDeliveryEnvelopeRunFinishedFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookDeliveryEnvelopeStepStarted {
    Summary(HookDeliveryEnvelopeStepStartedSummary),
    Full(HookDeliveryEnvelopeStepStartedFull),
}

impl<'de> Deserialize<'de> for HookDeliveryEnvelopeStepStarted {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag(
                "HookDeliveryEnvelopeStepStarted",
                "payloadMode",
                &value,
            )),
        }
    }
}

impl HookDeliveryEnvelopeStepStarted {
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

    pub fn limits(&self) -> &HookDeliveryLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookDeliveryEnvelopeStepStartedSummary> for HookDeliveryEnvelopeStepStarted {
    fn from(value: HookDeliveryEnvelopeStepStartedSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookDeliveryEnvelopeStepStartedFull> for HookDeliveryEnvelopeStepStarted {
    fn from(value: HookDeliveryEnvelopeStepStartedFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookDeliveryEnvelopeStepWaiting {
    Summary(HookDeliveryEnvelopeStepWaitingSummary),
    Full(HookDeliveryEnvelopeStepWaitingFull),
}

impl<'de> Deserialize<'de> for HookDeliveryEnvelopeStepWaiting {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag(
                "HookDeliveryEnvelopeStepWaiting",
                "payloadMode",
                &value,
            )),
        }
    }
}

impl HookDeliveryEnvelopeStepWaiting {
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

    pub fn limits(&self) -> &HookDeliveryLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookDeliveryEnvelopeStepWaitingSummary> for HookDeliveryEnvelopeStepWaiting {
    fn from(value: HookDeliveryEnvelopeStepWaitingSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookDeliveryEnvelopeStepWaitingFull> for HookDeliveryEnvelopeStepWaiting {
    fn from(value: HookDeliveryEnvelopeStepWaitingFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookDeliveryEnvelopeStepFinished {
    Summary(HookDeliveryEnvelopeStepFinishedSummary),
    Full(HookDeliveryEnvelopeStepFinishedFull),
}

impl<'de> Deserialize<'de> for HookDeliveryEnvelopeStepFinished {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag(
                "HookDeliveryEnvelopeStepFinished",
                "payloadMode",
                &value,
            )),
        }
    }
}

impl HookDeliveryEnvelopeStepFinished {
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

    pub fn limits(&self) -> &HookDeliveryLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookDeliveryEnvelopeStepFinishedSummary> for HookDeliveryEnvelopeStepFinished {
    fn from(value: HookDeliveryEnvelopeStepFinishedSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookDeliveryEnvelopeStepFinishedFull> for HookDeliveryEnvelopeStepFinished {
    fn from(value: HookDeliveryEnvelopeStepFinishedFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookDeliveryEnvelopeNodeTransition {
    Summary(HookDeliveryEnvelopeNodeTransitionSummary),
    Full(HookDeliveryEnvelopeNodeTransitionFull),
}

impl<'de> Deserialize<'de> for HookDeliveryEnvelopeNodeTransition {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag(
                "HookDeliveryEnvelopeNodeTransition",
                "payloadMode",
                &value,
            )),
        }
    }
}

impl HookDeliveryEnvelopeNodeTransition {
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

    pub fn limits(&self) -> &HookDeliveryLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookDeliveryEnvelopeNodeTransitionSummary> for HookDeliveryEnvelopeNodeTransition {
    fn from(value: HookDeliveryEnvelopeNodeTransitionSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookDeliveryEnvelopeNodeTransitionFull> for HookDeliveryEnvelopeNodeTransition {
    fn from(value: HookDeliveryEnvelopeNodeTransitionFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookDeliveryEnvelopeAgentSessionOpened {
    Summary(HookDeliveryEnvelopeAgentSessionOpenedSummary),
    Full(HookDeliveryEnvelopeAgentSessionOpenedFull),
}

impl<'de> Deserialize<'de> for HookDeliveryEnvelopeAgentSessionOpened {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag(
                "HookDeliveryEnvelopeAgentSessionOpened",
                "payloadMode",
                &value,
            )),
        }
    }
}

impl HookDeliveryEnvelopeAgentSessionOpened {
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

    pub fn limits(&self) -> &HookDeliveryLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookDeliveryEnvelopeAgentSessionOpenedSummary> for HookDeliveryEnvelopeAgentSessionOpened {
    fn from(value: HookDeliveryEnvelopeAgentSessionOpenedSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookDeliveryEnvelopeAgentSessionOpenedFull> for HookDeliveryEnvelopeAgentSessionOpened {
    fn from(value: HookDeliveryEnvelopeAgentSessionOpenedFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookDeliveryEnvelopeAgentSessionClosed {
    Summary(HookDeliveryEnvelopeAgentSessionClosedSummary),
    Full(HookDeliveryEnvelopeAgentSessionClosedFull),
}

impl<'de> Deserialize<'de> for HookDeliveryEnvelopeAgentSessionClosed {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag(
                "HookDeliveryEnvelopeAgentSessionClosed",
                "payloadMode",
                &value,
            )),
        }
    }
}

impl HookDeliveryEnvelopeAgentSessionClosed {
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

    pub fn limits(&self) -> &HookDeliveryLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookDeliveryEnvelopeAgentSessionClosedSummary> for HookDeliveryEnvelopeAgentSessionClosed {
    fn from(value: HookDeliveryEnvelopeAgentSessionClosedSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookDeliveryEnvelopeAgentSessionClosedFull> for HookDeliveryEnvelopeAgentSessionClosed {
    fn from(value: HookDeliveryEnvelopeAgentSessionClosedFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookDeliveryEnvelopeToolPost {
    Summary(HookDeliveryEnvelopeToolPostSummary),
    Full(HookDeliveryEnvelopeToolPostFull),
}

impl<'de> Deserialize<'de> for HookDeliveryEnvelopeToolPost {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag(
                "HookDeliveryEnvelopeToolPost",
                "payloadMode",
                &value,
            )),
        }
    }
}

impl HookDeliveryEnvelopeToolPost {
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

    pub fn limits(&self) -> &HookDeliveryLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookDeliveryEnvelopeToolPostSummary> for HookDeliveryEnvelopeToolPost {
    fn from(value: HookDeliveryEnvelopeToolPostSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookDeliveryEnvelopeToolPostFull> for HookDeliveryEnvelopeToolPost {
    fn from(value: HookDeliveryEnvelopeToolPostFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookDeliveryEnvelopePermissionDecided {
    Summary(HookDeliveryEnvelopePermissionDecidedSummary),
    Full(HookDeliveryEnvelopePermissionDecidedFull),
}

impl<'de> Deserialize<'de> for HookDeliveryEnvelopePermissionDecided {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag(
                "HookDeliveryEnvelopePermissionDecided",
                "payloadMode",
                &value,
            )),
        }
    }
}

impl HookDeliveryEnvelopePermissionDecided {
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

    pub fn limits(&self) -> &HookDeliveryLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookDeliveryEnvelopePermissionDecidedSummary> for HookDeliveryEnvelopePermissionDecided {
    fn from(value: HookDeliveryEnvelopePermissionDecidedSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookDeliveryEnvelopePermissionDecidedFull> for HookDeliveryEnvelopePermissionDecided {
    fn from(value: HookDeliveryEnvelopePermissionDecidedFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookDeliveryEnvelopeInputOpened {
    Summary(HookDeliveryEnvelopeInputOpenedSummary),
    Full(HookDeliveryEnvelopeInputOpenedFull),
}

impl<'de> Deserialize<'de> for HookDeliveryEnvelopeInputOpened {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag(
                "HookDeliveryEnvelopeInputOpened",
                "payloadMode",
                &value,
            )),
        }
    }
}

impl HookDeliveryEnvelopeInputOpened {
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

    pub fn limits(&self) -> &HookDeliveryLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookDeliveryEnvelopeInputOpenedSummary> for HookDeliveryEnvelopeInputOpened {
    fn from(value: HookDeliveryEnvelopeInputOpenedSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookDeliveryEnvelopeInputOpenedFull> for HookDeliveryEnvelopeInputOpened {
    fn from(value: HookDeliveryEnvelopeInputOpenedFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookDeliveryEnvelopeInputAnswered {
    Summary(HookDeliveryEnvelopeInputAnsweredSummary),
    Full(HookDeliveryEnvelopeInputAnsweredFull),
}

impl<'de> Deserialize<'de> for HookDeliveryEnvelopeInputAnswered {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag(
                "HookDeliveryEnvelopeInputAnswered",
                "payloadMode",
                &value,
            )),
        }
    }
}

impl HookDeliveryEnvelopeInputAnswered {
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

    pub fn limits(&self) -> &HookDeliveryLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookDeliveryEnvelopeInputAnsweredSummary> for HookDeliveryEnvelopeInputAnswered {
    fn from(value: HookDeliveryEnvelopeInputAnsweredSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookDeliveryEnvelopeInputAnsweredFull> for HookDeliveryEnvelopeInputAnswered {
    fn from(value: HookDeliveryEnvelopeInputAnsweredFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookDeliveryEnvelopeArtifactRecorded {
    Summary(HookDeliveryEnvelopeArtifactRecordedSummary),
    Full(HookDeliveryEnvelopeArtifactRecordedFull),
}

impl<'de> Deserialize<'de> for HookDeliveryEnvelopeArtifactRecorded {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag(
                "HookDeliveryEnvelopeArtifactRecorded",
                "payloadMode",
                &value,
            )),
        }
    }
}

impl HookDeliveryEnvelopeArtifactRecorded {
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

    pub fn limits(&self) -> &HookDeliveryLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookDeliveryEnvelopeArtifactRecordedSummary> for HookDeliveryEnvelopeArtifactRecorded {
    fn from(value: HookDeliveryEnvelopeArtifactRecordedSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookDeliveryEnvelopeArtifactRecordedFull> for HookDeliveryEnvelopeArtifactRecorded {
    fn from(value: HookDeliveryEnvelopeArtifactRecordedFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookDeliveryEnvelopePlanChanged {
    Summary(HookDeliveryEnvelopePlanChangedSummary),
    Full(HookDeliveryEnvelopePlanChangedFull),
}

impl<'de> Deserialize<'de> for HookDeliveryEnvelopePlanChanged {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag(
                "HookDeliveryEnvelopePlanChanged",
                "payloadMode",
                &value,
            )),
        }
    }
}

impl HookDeliveryEnvelopePlanChanged {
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

    pub fn limits(&self) -> &HookDeliveryLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookDeliveryEnvelopePlanChangedSummary> for HookDeliveryEnvelopePlanChanged {
    fn from(value: HookDeliveryEnvelopePlanChangedSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookDeliveryEnvelopePlanChangedFull> for HookDeliveryEnvelopePlanChanged {
    fn from(value: HookDeliveryEnvelopePlanChangedFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookDeliveryEnvelopeMemoryChanged {
    Summary(HookDeliveryEnvelopeMemoryChangedSummary),
    Full(HookDeliveryEnvelopeMemoryChangedFull),
}

impl<'de> Deserialize<'de> for HookDeliveryEnvelopeMemoryChanged {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag(
                "HookDeliveryEnvelopeMemoryChanged",
                "payloadMode",
                &value,
            )),
        }
    }
}

impl HookDeliveryEnvelopeMemoryChanged {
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

    pub fn limits(&self) -> &HookDeliveryLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookDeliveryEnvelopeMemoryChangedSummary> for HookDeliveryEnvelopeMemoryChanged {
    fn from(value: HookDeliveryEnvelopeMemoryChangedSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookDeliveryEnvelopeMemoryChangedFull> for HookDeliveryEnvelopeMemoryChanged {
    fn from(value: HookDeliveryEnvelopeMemoryChangedFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookDeliveryEnvelopeRemoteChanged {
    Summary(HookDeliveryEnvelopeRemoteChangedSummary),
    Full(HookDeliveryEnvelopeRemoteChangedFull),
}

impl<'de> Deserialize<'de> for HookDeliveryEnvelopeRemoteChanged {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag(
                "HookDeliveryEnvelopeRemoteChanged",
                "payloadMode",
                &value,
            )),
        }
    }
}

impl HookDeliveryEnvelopeRemoteChanged {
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

    pub fn limits(&self) -> &HookDeliveryLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookDeliveryEnvelopeRemoteChangedSummary> for HookDeliveryEnvelopeRemoteChanged {
    fn from(value: HookDeliveryEnvelopeRemoteChangedSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookDeliveryEnvelopeRemoteChangedFull> for HookDeliveryEnvelopeRemoteChanged {
    fn from(value: HookDeliveryEnvelopeRemoteChangedFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookDeliveryEnvelopeConfigApplied {
    Summary(HookDeliveryEnvelopeConfigAppliedSummary),
    Full(HookDeliveryEnvelopeConfigAppliedFull),
}

impl<'de> Deserialize<'de> for HookDeliveryEnvelopeConfigApplied {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag(
                "HookDeliveryEnvelopeConfigApplied",
                "payloadMode",
                &value,
            )),
        }
    }
}

impl HookDeliveryEnvelopeConfigApplied {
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

    pub fn limits(&self) -> &HookDeliveryLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookDeliveryEnvelopeConfigAppliedSummary> for HookDeliveryEnvelopeConfigApplied {
    fn from(value: HookDeliveryEnvelopeConfigAppliedSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookDeliveryEnvelopeConfigAppliedFull> for HookDeliveryEnvelopeConfigApplied {
    fn from(value: HookDeliveryEnvelopeConfigAppliedFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookDeliveryEnvelopeDaemonStarted {
    Summary(HookDeliveryEnvelopeDaemonStartedSummary),
    Full(HookDeliveryEnvelopeDaemonStartedFull),
}

impl<'de> Deserialize<'de> for HookDeliveryEnvelopeDaemonStarted {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag(
                "HookDeliveryEnvelopeDaemonStarted",
                "payloadMode",
                &value,
            )),
        }
    }
}

impl HookDeliveryEnvelopeDaemonStarted {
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

    pub fn limits(&self) -> &HookDeliveryLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookDeliveryEnvelopeDaemonStartedSummary> for HookDeliveryEnvelopeDaemonStarted {
    fn from(value: HookDeliveryEnvelopeDaemonStartedSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookDeliveryEnvelopeDaemonStartedFull> for HookDeliveryEnvelopeDaemonStarted {
    fn from(value: HookDeliveryEnvelopeDaemonStartedFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookDeliveryEnvelopeDaemonStopping {
    Summary(HookDeliveryEnvelopeDaemonStoppingSummary),
    Full(HookDeliveryEnvelopeDaemonStoppingFull),
}

impl<'de> Deserialize<'de> for HookDeliveryEnvelopeDaemonStopping {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("payloadMode").and_then(Value::as_str) {
            Some("summary") => types::read(value).map(Self::Summary),
            Some("full") => types::read(value).map(Self::Full),
            _ => Err(types::unknown_tag(
                "HookDeliveryEnvelopeDaemonStopping",
                "payloadMode",
                &value,
            )),
        }
    }
}

impl HookDeliveryEnvelopeDaemonStopping {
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

    pub fn limits(&self) -> &HookDeliveryLimits {
        match self {
            Self::Summary(inner) => &inner.limits,
            Self::Full(inner) => &inner.limits,
        }
    }
}

impl From<HookDeliveryEnvelopeDaemonStoppingSummary> for HookDeliveryEnvelopeDaemonStopping {
    fn from(value: HookDeliveryEnvelopeDaemonStoppingSummary) -> Self {
        Self::Summary(value)
    }
}

impl From<HookDeliveryEnvelopeDaemonStoppingFull> for HookDeliveryEnvelopeDaemonStopping {
    fn from(value: HookDeliveryEnvelopeDaemonStoppingFull) -> Self {
        Self::Full(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopeRunAdmitSummary {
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
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopeRunAdmitSummary {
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

impl HookDeliveryEnvelopeRunAdmitSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "run.admit";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopeRunAdmitFull {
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
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopeRunAdmitFull {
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

impl HookDeliveryEnvelopeRunAdmitFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "run.admit";
    pub const PAYLOAD_MODE: &'static str = "full";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopeStepPreSummary {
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
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopeStepPreSummary {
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

impl HookDeliveryEnvelopeStepPreSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "step.pre";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopeStepPreFull {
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
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopeStepPreFull {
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

impl HookDeliveryEnvelopeStepPreFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "step.pre";
    pub const PAYLOAD_MODE: &'static str = "full";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopePromptPreSummary {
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
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopePromptPreSummary {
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

impl HookDeliveryEnvelopePromptPreSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "prompt.pre";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopePromptPreFull {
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
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopePromptPreFull {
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

impl HookDeliveryEnvelopePromptPreFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "prompt.pre";
    pub const PAYLOAD_MODE: &'static str = "full";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopeToolPreSummary {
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
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopeToolPreSummary {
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

impl HookDeliveryEnvelopeToolPreSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "tool.pre";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopeToolPreFull {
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
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopeToolPreFull {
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

impl HookDeliveryEnvelopeToolPreFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "tool.pre";
    pub const PAYLOAD_MODE: &'static str = "full";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopePermissionRequestSummary {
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
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopePermissionRequestSummary {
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

impl HookDeliveryEnvelopePermissionRequestSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "permission.request";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopePermissionRequestFull {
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
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopePermissionRequestFull {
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

impl HookDeliveryEnvelopePermissionRequestFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "permission.request";
    pub const PAYLOAD_MODE: &'static str = "full";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopeStepCompletingSummary {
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
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopeStepCompletingSummary {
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

impl HookDeliveryEnvelopeStepCompletingSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "step.completing";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopeStepCompletingFull {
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
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopeStepCompletingFull {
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

impl HookDeliveryEnvelopeStepCompletingFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "step.completing";
    pub const PAYLOAD_MODE: &'static str = "full";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopeMemoryAdmittingSummary {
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
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopeMemoryAdmittingSummary {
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

impl HookDeliveryEnvelopeMemoryAdmittingSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "memory.admitting";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

impl HookDeliveryEnvelopeMemoryAdmittingSummary {
    /// The fields without a default. The others have theirs.
    pub fn new(
        hook_id: String,
        delivery_id: String,
        redelivery: bool,
        at: String,
        daemon: HookEnvelopeDaemon,
        payload: HookSummaryPayloadMemoryAdmitting,
        limits: HookDeliveryLimits,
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
pub struct HookDeliveryEnvelopeMemoryAdmittingFull {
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
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopeMemoryAdmittingFull {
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

impl HookDeliveryEnvelopeMemoryAdmittingFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "memory.admitting";
    pub const PAYLOAD_MODE: &'static str = "full";
}

impl HookDeliveryEnvelopeMemoryAdmittingFull {
    /// The fields without a default. The others have theirs.
    pub fn new(
        hook_id: String,
        delivery_id: String,
        redelivery: bool,
        at: String,
        daemon: HookEnvelopeDaemon,
        payload: HookPayloadMemoryAdmitting,
        limits: HookDeliveryLimits,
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
pub struct HookDeliveryEnvelopeRunStartedSummary {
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
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopeRunStartedSummary {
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

impl HookDeliveryEnvelopeRunStartedSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "run.started";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopeRunStartedFull {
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
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopeRunStartedFull {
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

impl HookDeliveryEnvelopeRunStartedFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "run.started";
    pub const PAYLOAD_MODE: &'static str = "full";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopeRunPausedSummary {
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
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopeRunPausedSummary {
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

impl HookDeliveryEnvelopeRunPausedSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "run.paused";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopeRunPausedFull {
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
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopeRunPausedFull {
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

impl HookDeliveryEnvelopeRunPausedFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "run.paused";
    pub const PAYLOAD_MODE: &'static str = "full";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopeRunResumedSummary {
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
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopeRunResumedSummary {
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

impl HookDeliveryEnvelopeRunResumedSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "run.resumed";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopeRunResumedFull {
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
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopeRunResumedFull {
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

impl HookDeliveryEnvelopeRunResumedFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "run.resumed";
    pub const PAYLOAD_MODE: &'static str = "full";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopeRunFinishedSummary {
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
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopeRunFinishedSummary {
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

impl HookDeliveryEnvelopeRunFinishedSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "run.finished";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopeRunFinishedFull {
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
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopeRunFinishedFull {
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

impl HookDeliveryEnvelopeRunFinishedFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "run.finished";
    pub const PAYLOAD_MODE: &'static str = "full";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopeStepStartedSummary {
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
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopeStepStartedSummary {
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

impl HookDeliveryEnvelopeStepStartedSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "step.started";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopeStepStartedFull {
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
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopeStepStartedFull {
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

impl HookDeliveryEnvelopeStepStartedFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "step.started";
    pub const PAYLOAD_MODE: &'static str = "full";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopeStepWaitingSummary {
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
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopeStepWaitingSummary {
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

impl HookDeliveryEnvelopeStepWaitingSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "step.waiting";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopeStepWaitingFull {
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
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopeStepWaitingFull {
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

impl HookDeliveryEnvelopeStepWaitingFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "step.waiting";
    pub const PAYLOAD_MODE: &'static str = "full";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopeStepFinishedSummary {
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
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopeStepFinishedSummary {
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

impl HookDeliveryEnvelopeStepFinishedSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "step.finished";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopeStepFinishedFull {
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
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopeStepFinishedFull {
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

impl HookDeliveryEnvelopeStepFinishedFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "step.finished";
    pub const PAYLOAD_MODE: &'static str = "full";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopeNodeTransitionSummary {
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
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopeNodeTransitionSummary {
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

impl HookDeliveryEnvelopeNodeTransitionSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "node.transition";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopeNodeTransitionFull {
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
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopeNodeTransitionFull {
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

impl HookDeliveryEnvelopeNodeTransitionFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "node.transition";
    pub const PAYLOAD_MODE: &'static str = "full";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopeAgentSessionOpenedSummary {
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
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopeAgentSessionOpenedSummary {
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

impl HookDeliveryEnvelopeAgentSessionOpenedSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "agent.session.opened";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopeAgentSessionOpenedFull {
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
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopeAgentSessionOpenedFull {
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

impl HookDeliveryEnvelopeAgentSessionOpenedFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "agent.session.opened";
    pub const PAYLOAD_MODE: &'static str = "full";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopeAgentSessionClosedSummary {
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
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopeAgentSessionClosedSummary {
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

impl HookDeliveryEnvelopeAgentSessionClosedSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "agent.session.closed";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopeAgentSessionClosedFull {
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
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopeAgentSessionClosedFull {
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

impl HookDeliveryEnvelopeAgentSessionClosedFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "agent.session.closed";
    pub const PAYLOAD_MODE: &'static str = "full";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopeToolPostSummary {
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
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopeToolPostSummary {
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

impl HookDeliveryEnvelopeToolPostSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "tool.post";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopeToolPostFull {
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
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopeToolPostFull {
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

impl HookDeliveryEnvelopeToolPostFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "tool.post";
    pub const PAYLOAD_MODE: &'static str = "full";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopePermissionDecidedSummary {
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
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopePermissionDecidedSummary {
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

impl HookDeliveryEnvelopePermissionDecidedSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "permission.decided";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopePermissionDecidedFull {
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
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopePermissionDecidedFull {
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

impl HookDeliveryEnvelopePermissionDecidedFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "permission.decided";
    pub const PAYLOAD_MODE: &'static str = "full";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopeInputOpenedSummary {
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
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopeInputOpenedSummary {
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

impl HookDeliveryEnvelopeInputOpenedSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "input.opened";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopeInputOpenedFull {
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
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopeInputOpenedFull {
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

impl HookDeliveryEnvelopeInputOpenedFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "input.opened";
    pub const PAYLOAD_MODE: &'static str = "full";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopeInputAnsweredSummary {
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
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopeInputAnsweredSummary {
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

impl HookDeliveryEnvelopeInputAnsweredSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "input.answered";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopeInputAnsweredFull {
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
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopeInputAnsweredFull {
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

impl HookDeliveryEnvelopeInputAnsweredFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "input.answered";
    pub const PAYLOAD_MODE: &'static str = "full";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopeArtifactRecordedSummary {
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
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopeArtifactRecordedSummary {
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

impl HookDeliveryEnvelopeArtifactRecordedSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "artifact.recorded";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopeArtifactRecordedFull {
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
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopeArtifactRecordedFull {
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

impl HookDeliveryEnvelopeArtifactRecordedFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "artifact.recorded";
    pub const PAYLOAD_MODE: &'static str = "full";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopePlanChangedSummary {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub payload: HookSummaryPayloadPlanChanged,
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopePlanChangedSummary {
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

impl HookDeliveryEnvelopePlanChangedSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "plan.changed";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopePlanChangedFull {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub payload: HookFullPayloadPlanChanged,
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopePlanChangedFull {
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

impl HookDeliveryEnvelopePlanChangedFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "plan.changed";
    pub const PAYLOAD_MODE: &'static str = "full";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopeMemoryChangedSummary {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub payload: HookPayloadMemoryChanged,
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopeMemoryChangedSummary {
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

impl HookDeliveryEnvelopeMemoryChangedSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "memory.changed";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopeMemoryChangedFull {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub payload: HookPayloadMemoryChanged,
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopeMemoryChangedFull {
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

impl HookDeliveryEnvelopeMemoryChangedFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "memory.changed";
    pub const PAYLOAD_MODE: &'static str = "full";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopeRemoteChangedSummary {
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
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopeRemoteChangedSummary {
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

impl HookDeliveryEnvelopeRemoteChangedSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "remote.changed";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

impl HookDeliveryEnvelopeRemoteChangedSummary {
    /// The fields without a default. The others have theirs.
    pub fn new(
        hook_id: String,
        delivery_id: String,
        redelivery: bool,
        at: String,
        daemon: HookEnvelopeDaemon,
        payload: HookSummaryPayloadRemoteChanged,
        limits: HookDeliveryLimits,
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
pub struct HookDeliveryEnvelopeRemoteChangedFull {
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
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopeRemoteChangedFull {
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

impl HookDeliveryEnvelopeRemoteChangedFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "remote.changed";
    pub const PAYLOAD_MODE: &'static str = "full";
}

impl HookDeliveryEnvelopeRemoteChangedFull {
    /// The fields without a default. The others have theirs.
    pub fn new(
        hook_id: String,
        delivery_id: String,
        redelivery: bool,
        at: String,
        daemon: HookEnvelopeDaemon,
        payload: HookFullPayloadRemoteChanged,
        limits: HookDeliveryLimits,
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
pub struct HookDeliveryEnvelopeConfigAppliedSummary {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub payload: HookPayloadConfigApplied,
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopeConfigAppliedSummary {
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

impl HookDeliveryEnvelopeConfigAppliedSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "config.applied";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopeConfigAppliedFull {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub payload: HookPayloadConfigApplied,
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopeConfigAppliedFull {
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

impl HookDeliveryEnvelopeConfigAppliedFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "config.applied";
    pub const PAYLOAD_MODE: &'static str = "full";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopeDaemonStartedSummary {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub payload: HookSummaryPayloadDaemonStarted,
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopeDaemonStartedSummary {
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

impl HookDeliveryEnvelopeDaemonStartedSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "daemon.started";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopeDaemonStartedFull {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub payload: HookFullPayloadDaemonStarted,
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopeDaemonStartedFull {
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

impl HookDeliveryEnvelopeDaemonStartedFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "daemon.started";
    pub const PAYLOAD_MODE: &'static str = "full";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopeDaemonStoppingSummary {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub payload: HookSummaryPayloadDaemonStopping,
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopeDaemonStoppingSummary {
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

impl HookDeliveryEnvelopeDaemonStoppingSummary {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "daemon.stopping";
    pub const PAYLOAD_MODE: &'static str = "summary";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryEnvelopeDaemonStoppingFull {
    pub hook_id: String,
    /// Stable across redeliveries of the same delivery, so a receiver can drop a duplicate.
    pub delivery_id: String,
    /// True when this delivery was sent before and its outcome was not recorded.
    pub redelivery: bool,
    /// When the event happened, by Orrery's clock.
    pub at: String,
    pub daemon: HookEnvelopeDaemon,
    pub payload: HookFullPayloadDaemonStopping,
    pub limits: HookDeliveryLimits,
}

impl Serialize for HookDeliveryEnvelopeDaemonStoppingFull {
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

impl HookDeliveryEnvelopeDaemonStoppingFull {
    pub const VERSION: i64 = 1;
    pub const EVENT: &'static str = "daemon.stopping";
    pub const PAYLOAD_MODE: &'static str = "full";
}

/// `HookDeliveryLimitsSchema`
pub static HOOK_DELIVERY_LIMITS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1828);
/// `HookDeliveryEnvelopeSchema`
pub static HOOK_DELIVERY_ENVELOPE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1941);
/// `HOOK_DELIVERY_ENVELOPE_SCHEMAS`
pub static HOOK_DELIVERY_ENVELOPE_SCHEMAS: SchemaTable = SchemaTable::new(&[
    ("run.admit", &super::GRAPH, 1831),
    ("step.pre", &super::GRAPH, 1834),
    ("prompt.pre", &super::GRAPH, 1837),
    ("tool.pre", &super::GRAPH, 1840),
    ("permission.request", &super::GRAPH, 1843),
    ("step.completing", &super::GRAPH, 1846),
    ("memory.admitting", &super::GRAPH, 1849),
    ("run.started", &super::GRAPH, 1852),
    ("run.paused", &super::GRAPH, 1855),
    ("run.resumed", &super::GRAPH, 1858),
    ("run.finished", &super::GRAPH, 1861),
    ("step.started", &super::GRAPH, 1864),
    ("step.waiting", &super::GRAPH, 1867),
    ("step.finished", &super::GRAPH, 1870),
    ("node.transition", &super::GRAPH, 1873),
    ("agent.session.opened", &super::GRAPH, 1876),
    ("agent.session.closed", &super::GRAPH, 1879),
    ("tool.post", &super::GRAPH, 1882),
    ("permission.decided", &super::GRAPH, 1885),
    ("input.opened", &super::GRAPH, 1888),
    ("input.answered", &super::GRAPH, 1891),
    ("artifact.recorded", &super::GRAPH, 1894),
    ("plan.changed", &super::GRAPH, 1897),
    ("memory.changed", &super::GRAPH, 1900),
    ("remote.changed", &super::GRAPH, 1903),
    ("config.applied", &super::GRAPH, 1906),
    ("daemon.started", &super::GRAPH, 1909),
    ("daemon.stopping", &super::GRAPH, 1912),
]);
orrery_schema::parsed!(HookDeliveryLimits, HOOK_DELIVERY_LIMITS_SCHEMA);
orrery_schema::parsed!(HookDeliveryEnvelope, HOOK_DELIVERY_ENVELOPE_SCHEMA);
