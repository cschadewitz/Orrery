//! Generated from packages/core/src/hooks/lifecycle-event.ts by rust/schema-export. Do not edit.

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
    HookPayloadAgentSessionClosed, HookPayloadAgentSessionOpened, HookPayloadArtifactRecorded,
    HookPayloadConfigApplied, HookPayloadDaemonStarted, HookPayloadDaemonStopping, HookPayloadInputAnswered,
    HookPayloadInputOpened, HookPayloadMemoryAdmitting, HookPayloadMemoryChanged, HookPayloadNodeTransition,
    HookPayloadPermissionDecided, HookPayloadPermissionRequest, HookPayloadPlanChanged, HookPayloadPromptPre,
    HookPayloadRemoteChanged, HookPayloadRunAdmit, HookPayloadRunFinished, HookPayloadRunPaused, HookPayloadRunResumed,
    HookPayloadRunStarted, HookPayloadStepCompleting, HookPayloadStepFinished, HookPayloadStepPre,
    HookPayloadStepStarted, HookPayloadStepWaiting, HookPayloadToolPost, HookPayloadToolPre,
};

pub const LIFECYCLE_EVENT_VERSION: i64 = 1;

/// Any lifecycle event. Only version 1 exists.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum LifecycleEvent {
    RunAdmit(LifecycleEventRunAdmit),
    StepPre(LifecycleEventStepPre),
    PromptPre(LifecycleEventPromptPre),
    ToolPre(LifecycleEventToolPre),
    PermissionRequest(LifecycleEventPermissionRequest),
    StepCompleting(LifecycleEventStepCompleting),
    MemoryAdmitting(LifecycleEventMemoryAdmitting),
    RunStarted(LifecycleEventRunStarted),
    RunPaused(LifecycleEventRunPaused),
    RunResumed(LifecycleEventRunResumed),
    RunFinished(LifecycleEventRunFinished),
    StepStarted(LifecycleEventStepStarted),
    StepWaiting(LifecycleEventStepWaiting),
    StepFinished(LifecycleEventStepFinished),
    NodeTransition(LifecycleEventNodeTransition),
    AgentSessionOpened(LifecycleEventAgentSessionOpened),
    AgentSessionClosed(LifecycleEventAgentSessionClosed),
    ToolPost(LifecycleEventToolPost),
    PermissionDecided(LifecycleEventPermissionDecided),
    InputOpened(LifecycleEventInputOpened),
    InputAnswered(LifecycleEventInputAnswered),
    ArtifactRecorded(LifecycleEventArtifactRecorded),
    PlanChanged(LifecycleEventPlanChanged),
    MemoryChanged(LifecycleEventMemoryChanged),
    RemoteChanged(LifecycleEventRemoteChanged),
    ConfigApplied(LifecycleEventConfigApplied),
    DaemonStarted(LifecycleEventDaemonStarted),
    DaemonStopping(LifecycleEventDaemonStopping),
}

impl<'de> Deserialize<'de> for LifecycleEvent {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("name").and_then(Value::as_str) {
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
            _ => Err(types::unknown_tag("LifecycleEvent", "name", &value)),
        }
    }
}

impl LifecycleEvent {
    pub fn name(&self) -> &'static str {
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

    pub fn at(&self) -> &str {
        match self {
            Self::RunAdmit(inner) => &inner.at,
            Self::StepPre(inner) => &inner.at,
            Self::PromptPre(inner) => &inner.at,
            Self::ToolPre(inner) => &inner.at,
            Self::PermissionRequest(inner) => &inner.at,
            Self::StepCompleting(inner) => &inner.at,
            Self::MemoryAdmitting(inner) => &inner.at,
            Self::RunStarted(inner) => &inner.at,
            Self::RunPaused(inner) => &inner.at,
            Self::RunResumed(inner) => &inner.at,
            Self::RunFinished(inner) => &inner.at,
            Self::StepStarted(inner) => &inner.at,
            Self::StepWaiting(inner) => &inner.at,
            Self::StepFinished(inner) => &inner.at,
            Self::NodeTransition(inner) => &inner.at,
            Self::AgentSessionOpened(inner) => &inner.at,
            Self::AgentSessionClosed(inner) => &inner.at,
            Self::ToolPost(inner) => &inner.at,
            Self::PermissionDecided(inner) => &inner.at,
            Self::InputOpened(inner) => &inner.at,
            Self::InputAnswered(inner) => &inner.at,
            Self::ArtifactRecorded(inner) => &inner.at,
            Self::PlanChanged(inner) => &inner.at,
            Self::MemoryChanged(inner) => &inner.at,
            Self::RemoteChanged(inner) => &inner.at,
            Self::ConfigApplied(inner) => &inner.at,
            Self::DaemonStarted(inner) => &inner.at,
            Self::DaemonStopping(inner) => &inner.at,
        }
    }
}

impl From<LifecycleEventRunAdmit> for LifecycleEvent {
    fn from(value: LifecycleEventRunAdmit) -> Self {
        Self::RunAdmit(value)
    }
}

impl From<LifecycleEventStepPre> for LifecycleEvent {
    fn from(value: LifecycleEventStepPre) -> Self {
        Self::StepPre(value)
    }
}

impl From<LifecycleEventPromptPre> for LifecycleEvent {
    fn from(value: LifecycleEventPromptPre) -> Self {
        Self::PromptPre(value)
    }
}

impl From<LifecycleEventToolPre> for LifecycleEvent {
    fn from(value: LifecycleEventToolPre) -> Self {
        Self::ToolPre(value)
    }
}

impl From<LifecycleEventPermissionRequest> for LifecycleEvent {
    fn from(value: LifecycleEventPermissionRequest) -> Self {
        Self::PermissionRequest(value)
    }
}

impl From<LifecycleEventStepCompleting> for LifecycleEvent {
    fn from(value: LifecycleEventStepCompleting) -> Self {
        Self::StepCompleting(value)
    }
}

impl From<LifecycleEventMemoryAdmitting> for LifecycleEvent {
    fn from(value: LifecycleEventMemoryAdmitting) -> Self {
        Self::MemoryAdmitting(value)
    }
}

impl From<LifecycleEventRunStarted> for LifecycleEvent {
    fn from(value: LifecycleEventRunStarted) -> Self {
        Self::RunStarted(value)
    }
}

impl From<LifecycleEventRunPaused> for LifecycleEvent {
    fn from(value: LifecycleEventRunPaused) -> Self {
        Self::RunPaused(value)
    }
}

impl From<LifecycleEventRunResumed> for LifecycleEvent {
    fn from(value: LifecycleEventRunResumed) -> Self {
        Self::RunResumed(value)
    }
}

impl From<LifecycleEventRunFinished> for LifecycleEvent {
    fn from(value: LifecycleEventRunFinished) -> Self {
        Self::RunFinished(value)
    }
}

impl From<LifecycleEventStepStarted> for LifecycleEvent {
    fn from(value: LifecycleEventStepStarted) -> Self {
        Self::StepStarted(value)
    }
}

impl From<LifecycleEventStepWaiting> for LifecycleEvent {
    fn from(value: LifecycleEventStepWaiting) -> Self {
        Self::StepWaiting(value)
    }
}

impl From<LifecycleEventStepFinished> for LifecycleEvent {
    fn from(value: LifecycleEventStepFinished) -> Self {
        Self::StepFinished(value)
    }
}

impl From<LifecycleEventNodeTransition> for LifecycleEvent {
    fn from(value: LifecycleEventNodeTransition) -> Self {
        Self::NodeTransition(value)
    }
}

impl From<LifecycleEventAgentSessionOpened> for LifecycleEvent {
    fn from(value: LifecycleEventAgentSessionOpened) -> Self {
        Self::AgentSessionOpened(value)
    }
}

impl From<LifecycleEventAgentSessionClosed> for LifecycleEvent {
    fn from(value: LifecycleEventAgentSessionClosed) -> Self {
        Self::AgentSessionClosed(value)
    }
}

impl From<LifecycleEventToolPost> for LifecycleEvent {
    fn from(value: LifecycleEventToolPost) -> Self {
        Self::ToolPost(value)
    }
}

impl From<LifecycleEventPermissionDecided> for LifecycleEvent {
    fn from(value: LifecycleEventPermissionDecided) -> Self {
        Self::PermissionDecided(value)
    }
}

impl From<LifecycleEventInputOpened> for LifecycleEvent {
    fn from(value: LifecycleEventInputOpened) -> Self {
        Self::InputOpened(value)
    }
}

impl From<LifecycleEventInputAnswered> for LifecycleEvent {
    fn from(value: LifecycleEventInputAnswered) -> Self {
        Self::InputAnswered(value)
    }
}

impl From<LifecycleEventArtifactRecorded> for LifecycleEvent {
    fn from(value: LifecycleEventArtifactRecorded) -> Self {
        Self::ArtifactRecorded(value)
    }
}

impl From<LifecycleEventPlanChanged> for LifecycleEvent {
    fn from(value: LifecycleEventPlanChanged) -> Self {
        Self::PlanChanged(value)
    }
}

impl From<LifecycleEventMemoryChanged> for LifecycleEvent {
    fn from(value: LifecycleEventMemoryChanged) -> Self {
        Self::MemoryChanged(value)
    }
}

impl From<LifecycleEventRemoteChanged> for LifecycleEvent {
    fn from(value: LifecycleEventRemoteChanged) -> Self {
        Self::RemoteChanged(value)
    }
}

impl From<LifecycleEventConfigApplied> for LifecycleEvent {
    fn from(value: LifecycleEventConfigApplied) -> Self {
        Self::ConfigApplied(value)
    }
}

impl From<LifecycleEventDaemonStarted> for LifecycleEvent {
    fn from(value: LifecycleEventDaemonStarted) -> Self {
        Self::DaemonStarted(value)
    }
}

impl From<LifecycleEventDaemonStopping> for LifecycleEvent {
    fn from(value: LifecycleEventDaemonStopping) -> Self {
        Self::DaemonStopping(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LifecycleEventRunAdmit {
    /// When it happened, by Orrery's clock.
    pub at: String,
    pub run_id: String,
    pub payload: HookPayloadRunAdmit,
}

impl Serialize for LifecycleEventRunAdmit {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("name", "run.admit")?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("runId", &self.run_id)?;
        map.serialize_entry("payload", &self.payload)?;
        map.end()
    }
}

impl LifecycleEventRunAdmit {
    pub const VERSION: i64 = 1;
    pub const NAME: &'static str = "run.admit";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LifecycleEventStepPre {
    /// When it happened, by Orrery's clock.
    pub at: String,
    pub run_id: String,
    pub step_run_id: String,
    pub payload: HookPayloadStepPre,
}

impl Serialize for LifecycleEventStepPre {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("name", "step.pre")?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("runId", &self.run_id)?;
        map.serialize_entry("stepRunId", &self.step_run_id)?;
        map.serialize_entry("payload", &self.payload)?;
        map.end()
    }
}

impl LifecycleEventStepPre {
    pub const VERSION: i64 = 1;
    pub const NAME: &'static str = "step.pre";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LifecycleEventPromptPre {
    /// When it happened, by Orrery's clock.
    pub at: String,
    pub run_id: String,
    pub step_run_id: String,
    pub payload: HookPayloadPromptPre,
}

impl Serialize for LifecycleEventPromptPre {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("name", "prompt.pre")?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("runId", &self.run_id)?;
        map.serialize_entry("stepRunId", &self.step_run_id)?;
        map.serialize_entry("payload", &self.payload)?;
        map.end()
    }
}

impl LifecycleEventPromptPre {
    pub const VERSION: i64 = 1;
    pub const NAME: &'static str = "prompt.pre";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LifecycleEventToolPre {
    /// When it happened, by Orrery's clock.
    pub at: String,
    pub run_id: String,
    pub step_run_id: String,
    pub payload: HookPayloadToolPre,
}

impl Serialize for LifecycleEventToolPre {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("name", "tool.pre")?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("runId", &self.run_id)?;
        map.serialize_entry("stepRunId", &self.step_run_id)?;
        map.serialize_entry("payload", &self.payload)?;
        map.end()
    }
}

impl LifecycleEventToolPre {
    pub const VERSION: i64 = 1;
    pub const NAME: &'static str = "tool.pre";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LifecycleEventPermissionRequest {
    /// When it happened, by Orrery's clock.
    pub at: String,
    pub run_id: String,
    pub step_run_id: String,
    pub payload: HookPayloadPermissionRequest,
}

impl Serialize for LifecycleEventPermissionRequest {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("name", "permission.request")?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("runId", &self.run_id)?;
        map.serialize_entry("stepRunId", &self.step_run_id)?;
        map.serialize_entry("payload", &self.payload)?;
        map.end()
    }
}

impl LifecycleEventPermissionRequest {
    pub const VERSION: i64 = 1;
    pub const NAME: &'static str = "permission.request";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LifecycleEventStepCompleting {
    /// When it happened, by Orrery's clock.
    pub at: String,
    pub run_id: String,
    pub step_run_id: String,
    pub payload: HookPayloadStepCompleting,
}

impl Serialize for LifecycleEventStepCompleting {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("name", "step.completing")?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("runId", &self.run_id)?;
        map.serialize_entry("stepRunId", &self.step_run_id)?;
        map.serialize_entry("payload", &self.payload)?;
        map.end()
    }
}

impl LifecycleEventStepCompleting {
    pub const VERSION: i64 = 1;
    pub const NAME: &'static str = "step.completing";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LifecycleEventMemoryAdmitting {
    /// When it happened, by Orrery's clock.
    pub at: String,
    pub run_id: Option<String>,
    pub step_run_id: Option<String>,
    pub payload: HookPayloadMemoryAdmitting,
}

impl Serialize for LifecycleEventMemoryAdmitting {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("name", "memory.admitting")?;
        map.serialize_entry("at", &self.at)?;
        if let Some(value) = &self.run_id {
            map.serialize_entry("runId", value)?;
        }
        if let Some(value) = &self.step_run_id {
            map.serialize_entry("stepRunId", value)?;
        }
        map.serialize_entry("payload", &self.payload)?;
        map.end()
    }
}

impl LifecycleEventMemoryAdmitting {
    pub const VERSION: i64 = 1;
    pub const NAME: &'static str = "memory.admitting";
}

impl LifecycleEventMemoryAdmitting {
    /// The fields without a default. The others have theirs.
    pub fn new(at: String, payload: HookPayloadMemoryAdmitting) -> Self {
        Self {
            at,
            run_id: None,
            step_run_id: None,
            payload,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LifecycleEventRunStarted {
    /// When it happened, by Orrery's clock.
    pub at: String,
    pub run_id: String,
    pub payload: HookPayloadRunStarted,
}

impl Serialize for LifecycleEventRunStarted {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("name", "run.started")?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("runId", &self.run_id)?;
        map.serialize_entry("payload", &self.payload)?;
        map.end()
    }
}

impl LifecycleEventRunStarted {
    pub const VERSION: i64 = 1;
    pub const NAME: &'static str = "run.started";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LifecycleEventRunPaused {
    /// When it happened, by Orrery's clock.
    pub at: String,
    pub run_id: String,
    pub payload: HookPayloadRunPaused,
}

impl Serialize for LifecycleEventRunPaused {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("name", "run.paused")?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("runId", &self.run_id)?;
        map.serialize_entry("payload", &self.payload)?;
        map.end()
    }
}

impl LifecycleEventRunPaused {
    pub const VERSION: i64 = 1;
    pub const NAME: &'static str = "run.paused";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LifecycleEventRunResumed {
    /// When it happened, by Orrery's clock.
    pub at: String,
    pub run_id: String,
    pub payload: HookPayloadRunResumed,
}

impl Serialize for LifecycleEventRunResumed {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("name", "run.resumed")?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("runId", &self.run_id)?;
        map.serialize_entry("payload", &self.payload)?;
        map.end()
    }
}

impl LifecycleEventRunResumed {
    pub const VERSION: i64 = 1;
    pub const NAME: &'static str = "run.resumed";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LifecycleEventRunFinished {
    /// When it happened, by Orrery's clock.
    pub at: String,
    pub run_id: String,
    pub payload: HookPayloadRunFinished,
}

impl Serialize for LifecycleEventRunFinished {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("name", "run.finished")?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("runId", &self.run_id)?;
        map.serialize_entry("payload", &self.payload)?;
        map.end()
    }
}

impl LifecycleEventRunFinished {
    pub const VERSION: i64 = 1;
    pub const NAME: &'static str = "run.finished";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LifecycleEventStepStarted {
    /// When it happened, by Orrery's clock.
    pub at: String,
    pub run_id: String,
    pub step_run_id: String,
    pub payload: HookPayloadStepStarted,
}

impl Serialize for LifecycleEventStepStarted {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("name", "step.started")?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("runId", &self.run_id)?;
        map.serialize_entry("stepRunId", &self.step_run_id)?;
        map.serialize_entry("payload", &self.payload)?;
        map.end()
    }
}

impl LifecycleEventStepStarted {
    pub const VERSION: i64 = 1;
    pub const NAME: &'static str = "step.started";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LifecycleEventStepWaiting {
    /// When it happened, by Orrery's clock.
    pub at: String,
    pub run_id: String,
    pub step_run_id: String,
    pub payload: HookPayloadStepWaiting,
}

impl Serialize for LifecycleEventStepWaiting {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("name", "step.waiting")?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("runId", &self.run_id)?;
        map.serialize_entry("stepRunId", &self.step_run_id)?;
        map.serialize_entry("payload", &self.payload)?;
        map.end()
    }
}

impl LifecycleEventStepWaiting {
    pub const VERSION: i64 = 1;
    pub const NAME: &'static str = "step.waiting";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LifecycleEventStepFinished {
    /// When it happened, by Orrery's clock.
    pub at: String,
    pub run_id: String,
    pub step_run_id: String,
    pub payload: HookPayloadStepFinished,
}

impl Serialize for LifecycleEventStepFinished {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("name", "step.finished")?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("runId", &self.run_id)?;
        map.serialize_entry("stepRunId", &self.step_run_id)?;
        map.serialize_entry("payload", &self.payload)?;
        map.end()
    }
}

impl LifecycleEventStepFinished {
    pub const VERSION: i64 = 1;
    pub const NAME: &'static str = "step.finished";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LifecycleEventNodeTransition {
    /// When it happened, by Orrery's clock.
    pub at: String,
    pub run_id: String,
    pub payload: HookPayloadNodeTransition,
}

impl Serialize for LifecycleEventNodeTransition {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("name", "node.transition")?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("runId", &self.run_id)?;
        map.serialize_entry("payload", &self.payload)?;
        map.end()
    }
}

impl LifecycleEventNodeTransition {
    pub const VERSION: i64 = 1;
    pub const NAME: &'static str = "node.transition";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LifecycleEventAgentSessionOpened {
    /// When it happened, by Orrery's clock.
    pub at: String,
    pub run_id: String,
    pub step_run_id: String,
    pub payload: HookPayloadAgentSessionOpened,
}

impl Serialize for LifecycleEventAgentSessionOpened {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("name", "agent.session.opened")?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("runId", &self.run_id)?;
        map.serialize_entry("stepRunId", &self.step_run_id)?;
        map.serialize_entry("payload", &self.payload)?;
        map.end()
    }
}

impl LifecycleEventAgentSessionOpened {
    pub const VERSION: i64 = 1;
    pub const NAME: &'static str = "agent.session.opened";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LifecycleEventAgentSessionClosed {
    /// When it happened, by Orrery's clock.
    pub at: String,
    pub run_id: String,
    pub step_run_id: String,
    pub payload: HookPayloadAgentSessionClosed,
}

impl Serialize for LifecycleEventAgentSessionClosed {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("name", "agent.session.closed")?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("runId", &self.run_id)?;
        map.serialize_entry("stepRunId", &self.step_run_id)?;
        map.serialize_entry("payload", &self.payload)?;
        map.end()
    }
}

impl LifecycleEventAgentSessionClosed {
    pub const VERSION: i64 = 1;
    pub const NAME: &'static str = "agent.session.closed";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LifecycleEventToolPost {
    /// When it happened, by Orrery's clock.
    pub at: String,
    pub run_id: String,
    pub step_run_id: String,
    pub payload: HookPayloadToolPost,
}

impl Serialize for LifecycleEventToolPost {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("name", "tool.post")?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("runId", &self.run_id)?;
        map.serialize_entry("stepRunId", &self.step_run_id)?;
        map.serialize_entry("payload", &self.payload)?;
        map.end()
    }
}

impl LifecycleEventToolPost {
    pub const VERSION: i64 = 1;
    pub const NAME: &'static str = "tool.post";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LifecycleEventPermissionDecided {
    /// When it happened, by Orrery's clock.
    pub at: String,
    pub run_id: String,
    pub step_run_id: String,
    pub payload: HookPayloadPermissionDecided,
}

impl Serialize for LifecycleEventPermissionDecided {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("name", "permission.decided")?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("runId", &self.run_id)?;
        map.serialize_entry("stepRunId", &self.step_run_id)?;
        map.serialize_entry("payload", &self.payload)?;
        map.end()
    }
}

impl LifecycleEventPermissionDecided {
    pub const VERSION: i64 = 1;
    pub const NAME: &'static str = "permission.decided";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LifecycleEventInputOpened {
    /// When it happened, by Orrery's clock.
    pub at: String,
    pub run_id: String,
    pub step_run_id: String,
    pub payload: HookPayloadInputOpened,
}

impl Serialize for LifecycleEventInputOpened {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("name", "input.opened")?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("runId", &self.run_id)?;
        map.serialize_entry("stepRunId", &self.step_run_id)?;
        map.serialize_entry("payload", &self.payload)?;
        map.end()
    }
}

impl LifecycleEventInputOpened {
    pub const VERSION: i64 = 1;
    pub const NAME: &'static str = "input.opened";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LifecycleEventInputAnswered {
    /// When it happened, by Orrery's clock.
    pub at: String,
    pub run_id: String,
    pub step_run_id: String,
    pub payload: HookPayloadInputAnswered,
}

impl Serialize for LifecycleEventInputAnswered {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("name", "input.answered")?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("runId", &self.run_id)?;
        map.serialize_entry("stepRunId", &self.step_run_id)?;
        map.serialize_entry("payload", &self.payload)?;
        map.end()
    }
}

impl LifecycleEventInputAnswered {
    pub const VERSION: i64 = 1;
    pub const NAME: &'static str = "input.answered";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LifecycleEventArtifactRecorded {
    /// When it happened, by Orrery's clock.
    pub at: String,
    pub run_id: String,
    pub step_run_id: String,
    pub payload: HookPayloadArtifactRecorded,
}

impl Serialize for LifecycleEventArtifactRecorded {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("name", "artifact.recorded")?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("runId", &self.run_id)?;
        map.serialize_entry("stepRunId", &self.step_run_id)?;
        map.serialize_entry("payload", &self.payload)?;
        map.end()
    }
}

impl LifecycleEventArtifactRecorded {
    pub const VERSION: i64 = 1;
    pub const NAME: &'static str = "artifact.recorded";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct LifecycleEventPlanChanged {
    /// When it happened, by Orrery's clock.
    pub at: String,
    pub payload: HookPayloadPlanChanged,
}

impl Serialize for LifecycleEventPlanChanged {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("name", "plan.changed")?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("payload", &self.payload)?;
        map.end()
    }
}

impl LifecycleEventPlanChanged {
    pub const VERSION: i64 = 1;
    pub const NAME: &'static str = "plan.changed";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct LifecycleEventMemoryChanged {
    /// When it happened, by Orrery's clock.
    pub at: String,
    pub payload: HookPayloadMemoryChanged,
}

impl Serialize for LifecycleEventMemoryChanged {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("name", "memory.changed")?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("payload", &self.payload)?;
        map.end()
    }
}

impl LifecycleEventMemoryChanged {
    pub const VERSION: i64 = 1;
    pub const NAME: &'static str = "memory.changed";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LifecycleEventRemoteChanged {
    /// When it happened, by Orrery's clock.
    pub at: String,
    pub run_id: Option<String>,
    pub step_run_id: Option<String>,
    pub payload: HookPayloadRemoteChanged,
}

impl Serialize for LifecycleEventRemoteChanged {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("name", "remote.changed")?;
        map.serialize_entry("at", &self.at)?;
        if let Some(value) = &self.run_id {
            map.serialize_entry("runId", value)?;
        }
        if let Some(value) = &self.step_run_id {
            map.serialize_entry("stepRunId", value)?;
        }
        map.serialize_entry("payload", &self.payload)?;
        map.end()
    }
}

impl LifecycleEventRemoteChanged {
    pub const VERSION: i64 = 1;
    pub const NAME: &'static str = "remote.changed";
}

impl LifecycleEventRemoteChanged {
    /// The fields without a default. The others have theirs.
    pub fn new(at: String, payload: HookPayloadRemoteChanged) -> Self {
        Self {
            at,
            run_id: None,
            step_run_id: None,
            payload,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct LifecycleEventConfigApplied {
    /// When it happened, by Orrery's clock.
    pub at: String,
    pub payload: HookPayloadConfigApplied,
}

impl Serialize for LifecycleEventConfigApplied {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("name", "config.applied")?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("payload", &self.payload)?;
        map.end()
    }
}

impl LifecycleEventConfigApplied {
    pub const VERSION: i64 = 1;
    pub const NAME: &'static str = "config.applied";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct LifecycleEventDaemonStarted {
    /// When it happened, by Orrery's clock.
    pub at: String,
    pub payload: HookPayloadDaemonStarted,
}

impl Serialize for LifecycleEventDaemonStarted {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("name", "daemon.started")?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("payload", &self.payload)?;
        map.end()
    }
}

impl LifecycleEventDaemonStarted {
    pub const VERSION: i64 = 1;
    pub const NAME: &'static str = "daemon.started";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct LifecycleEventDaemonStopping {
    /// When it happened, by Orrery's clock.
    pub at: String,
    pub payload: HookPayloadDaemonStopping,
}

impl Serialize for LifecycleEventDaemonStopping {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("name", "daemon.stopping")?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("payload", &self.payload)?;
        map.end()
    }
}

impl LifecycleEventDaemonStopping {
    pub const VERSION: i64 = 1;
    pub const NAME: &'static str = "daemon.stopping";
}

/// `id`
pub static ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 1954);
/// `LifecycleEventSchema`
pub static LIFECYCLE_EVENT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1984);
/// `LIFECYCLE_EVENT_SCHEMAS`
pub static LIFECYCLE_EVENT_SCHEMAS: SchemaTable = SchemaTable::new(&[
    ("run.admit", &super::GRAPH, 1955),
    ("step.pre", &super::GRAPH, 1956),
    ("prompt.pre", &super::GRAPH, 1957),
    ("tool.pre", &super::GRAPH, 1958),
    ("permission.request", &super::GRAPH, 1959),
    ("step.completing", &super::GRAPH, 1960),
    ("memory.admitting", &super::GRAPH, 1962),
    ("run.started", &super::GRAPH, 1963),
    ("run.paused", &super::GRAPH, 1964),
    ("run.resumed", &super::GRAPH, 1965),
    ("run.finished", &super::GRAPH, 1966),
    ("step.started", &super::GRAPH, 1967),
    ("step.waiting", &super::GRAPH, 1968),
    ("step.finished", &super::GRAPH, 1969),
    ("node.transition", &super::GRAPH, 1970),
    ("agent.session.opened", &super::GRAPH, 1971),
    ("agent.session.closed", &super::GRAPH, 1972),
    ("tool.post", &super::GRAPH, 1973),
    ("permission.decided", &super::GRAPH, 1974),
    ("input.opened", &super::GRAPH, 1975),
    ("input.answered", &super::GRAPH, 1976),
    ("artifact.recorded", &super::GRAPH, 1977),
    ("plan.changed", &super::GRAPH, 1978),
    ("memory.changed", &super::GRAPH, 1979),
    ("remote.changed", &super::GRAPH, 1980),
    ("config.applied", &super::GRAPH, 1981),
    ("daemon.started", &super::GRAPH, 1982),
    ("daemon.stopping", &super::GRAPH, 1983),
]);
orrery_schema::parsed!(LifecycleEvent, LIFECYCLE_EVENT_SCHEMA);
