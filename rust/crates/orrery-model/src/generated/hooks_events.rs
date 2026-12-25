//! Generated from packages/core/src/hooks/events.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde_json::Value;

/// The gates, in the order Orrery reaches them in a run.
pub const HOOK_GATE_EVENTS: &[&str] = &[
    "run.admit",
    "step.pre",
    "prompt.pre",
    "tool.pre",
    "permission.request",
    "step.completing",
    "memory.admitting",
];

/// The observe events. A hook on one of these never blocks or changes anything.
pub const HOOK_OBSERVE_EVENTS: &[&str] = &[
    "run.started",
    "run.paused",
    "run.resumed",
    "run.finished",
    "step.started",
    "step.waiting",
    "step.finished",
    "node.transition",
    "agent.session.opened",
    "agent.session.closed",
    "tool.post",
    "permission.decided",
    "input.opened",
    "input.answered",
    "artifact.recorded",
    "plan.changed",
    "memory.changed",
    "remote.changed",
    "config.applied",
    "daemon.started",
    "daemon.stopping",
];

pub const HOOK_EVENTS: &[&str] = &[
    "run.admit",
    "step.pre",
    "prompt.pre",
    "tool.pre",
    "permission.request",
    "step.completing",
    "memory.admitting",
    "run.started",
    "run.paused",
    "run.resumed",
    "run.finished",
    "step.started",
    "step.waiting",
    "step.finished",
    "node.transition",
    "agent.session.opened",
    "agent.session.closed",
    "tool.post",
    "permission.decided",
    "input.opened",
    "input.answered",
    "artifact.recorded",
    "plan.changed",
    "memory.changed",
    "remote.changed",
    "config.applied",
    "daemon.started",
    "daemon.stopping",
];

/// The gates whose failure outcome the owner cannot change (`onFailure` is refused on them):
/// the two that decide tool calls.
pub const HOOK_FIXED_EVENTS: &[&str] = &["tool.pre", "permission.request"];

/// Prefixes held for events other workstreams publish on the same lifecycle stream: peer
/// collaboration (#1853), the coordinator (#1875) and feedback triggers (`intake.`, `effect.`).
/// All will be observe-only. No name under them is in `HOOK_EVENTS` until its owner adds it.
pub const RESERVED_LIFECYCLE_EVENT_PREFIXES: &[&str] = &["peer.", "coordinator.", "intake.", "effect."];

/// The reserved names already chosen by their owners (docs/hooks.md, "Reserved names").
pub const RESERVED_LIFECYCLE_EVENT_NAMES: &[&str] = &[
    "peer.message.admitted",
    "peer.message.delivered",
    "coordinator.action.proposed",
    "coordinator.action.decided",
    "intake.accepted",
    "effect.settled",
];

orrery_schema::string_enum! {
    /// A hook event name. A reserved or unknown name is refused, and the message says which.
    pub enum HookEventName {
        RunAdmit = "run.admit",
        StepPre = "step.pre",
        PromptPre = "prompt.pre",
        ToolPre = "tool.pre",
        PermissionRequest = "permission.request",
        StepCompleting = "step.completing",
        MemoryAdmitting = "memory.admitting",
        RunStarted = "run.started",
        RunPaused = "run.paused",
        RunResumed = "run.resumed",
        RunFinished = "run.finished",
        StepStarted = "step.started",
        StepWaiting = "step.waiting",
        StepFinished = "step.finished",
        NodeTransition = "node.transition",
        AgentSessionOpened = "agent.session.opened",
        AgentSessionClosed = "agent.session.closed",
        ToolPost = "tool.post",
        PermissionDecided = "permission.decided",
        InputOpened = "input.opened",
        InputAnswered = "input.answered",
        ArtifactRecorded = "artifact.recorded",
        PlanChanged = "plan.changed",
        MemoryChanged = "memory.changed",
        RemoteChanged = "remote.changed",
        ConfigApplied = "config.applied",
        DaemonStarted = "daemon.started",
        DaemonStopping = "daemon.stopping",
    }
}

/// One event name or a non-empty list of them, as a hook's `event` field takes it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookEvents {
    HookEventName(HookEventName),
    List(Vec<HookEventName>),
}

impl<'de> Deserialize<'de> for HookEvents {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if value.is_string()
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::HookEventName(inner));
        }
        if value.is_array()
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::List(inner));
        }
        Err(types::no_variant("HookEvents"))
    }
}

impl From<HookEventName> for HookEvents {
    fn from(value: HookEventName) -> Self {
        Self::HookEventName(value)
    }
}

/// `HookEventNameSchema`
pub static HOOK_EVENT_NAME_SCHEMA: Schema = Schema::at(&super::GRAPH, 977);
/// `HookEventsSchema`
pub static HOOK_EVENTS_SCHEMA: Schema = Schema::at(&super::GRAPH, 979);
orrery_schema::parsed!(HookEvents, HOOK_EVENTS_SCHEMA);
