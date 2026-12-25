//! Hooks (#1950, experimental flag `hooks`; docs/hooks.md): the event catalogue. Every name a hook
//! may name, whether it is a gate (a hook may make Orrery's decision there stricter) or an observe
//! event (a hook is told afterwards and decides nothing), which gates the owner may not relax, and
//! which run and step context each event carries. Names under the reserved prefixes belong to
//! other workstreams and are published by them; until then no hook may name them.

use orrery_base::Json;

use super::limits::{HOOK_TIMEOUT_SECONDS, HookTimeoutBounds};
use crate::HookEventName;
pub use crate::{RESERVED_LIFECYCLE_EVENT_NAMES, RESERVED_LIFECYCLE_EVENT_PREFIXES};

/// The gates, in the order Orrery reaches them in a run.
pub const HOOK_GATE_EVENTS: [HookEventName; 7] = [
    HookEventName::RunAdmit,
    HookEventName::StepPre,
    HookEventName::PromptPre,
    HookEventName::ToolPre,
    HookEventName::PermissionRequest,
    HookEventName::StepCompleting,
    HookEventName::MemoryAdmitting,
];

/// Every event, gates first.
pub const HOOK_EVENTS: &[HookEventName] = HookEventName::ALL;

/// The gates whose failure outcome the owner cannot change (`onFailure` is refused on them):
/// the two that decide tool calls.
pub const HOOK_FIXED_EVENTS: [HookEventName; 2] = [HookEventName::ToolPre, HookEventName::PermissionRequest];

/// Whether `name` is under a reserved prefix.
pub fn is_reserved_lifecycle_event_name(name: &str) -> bool {
    RESERVED_LIFECYCLE_EVENT_PREFIXES
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

pub fn is_hook_gate_event(name: HookEventName) -> bool {
    HOOK_GATE_EVENTS.contains(&name)
}

pub fn is_hook_fixed_event(name: HookEventName) -> bool {
    HOOK_FIXED_EVENTS.contains(&name)
}

/// Why `input` is not a hook event name.
pub fn hook_event_name_problem(input: Option<&Json>) -> String {
    match input.and_then(Json::as_str) {
        Some(name) if is_reserved_lifecycle_event_name(name) => {
            format!("\"{name}\" is reserved for another feature's events and is not published yet")
        }
        _ => {
            let names: Vec<_> = HOOK_EVENTS.iter().map(|name| name.as_str()).collect();
            format!("not a hook event; one of: {}", names.join(", "))
        }
    }
}

/// Why a hook's `event` field, one name or a list, is refused; `None` leaves the schema's own words.
pub fn hook_events_problem(input: Option<&Json>) -> Option<String> {
    let good = |name: &Json| name.as_str().is_some_and(|name| HookEventName::parse(name).is_some());
    match input {
        Some(Json::Array(names)) => names
            .iter()
            .find(|name| !good(name))
            .map(|name| hook_event_name_problem(Some(name))),
        Some(name) if good(name) => None,
        name => Some(hook_event_name_problem(name)),
    }
}

/// The timeout bounds for a hook on `event`, in whole seconds.
pub fn hook_timeout_seconds(event: HookEventName) -> HookTimeoutBounds {
    if is_hook_fixed_event(event) {
        return HOOK_TIMEOUT_SECONDS.security;
    }
    if is_hook_gate_event(event) {
        HOOK_TIMEOUT_SECONDS.gate
    } else {
        HOOK_TIMEOUT_SECONDS.observe
    }
}

/// Whether an event always, sometimes or never happens inside a run, and inside one step of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookContextPresence {
    Required,
    Optional,
    Absent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HookEventContext {
    pub run: HookContextPresence,
    pub step: HookContextPresence,
}

/// Which context each event carries: `run` and `step` in its envelope, `runId` and `stepRunId` in
/// its lifecycle event. `Optional` is for events that happen both inside a run and outside one.
pub fn hook_event_context(event: HookEventName) -> HookEventContext {
    use HookContextPresence::{Absent, Optional, Required};
    use HookEventName::*;
    let (run, step) = match event {
        RunAdmit | RunStarted | RunPaused | RunResumed | RunFinished | NodeTransition => (Required, Absent),
        StepPre | PromptPre | ToolPre | PermissionRequest | StepCompleting | StepStarted | StepWaiting
        | StepFinished | AgentSessionOpened | AgentSessionClosed | ToolPost | PermissionDecided | InputOpened
        | InputAnswered | ArtifactRecorded => (Required, Required),
        MemoryAdmitting | RemoteChanged => (Optional, Optional),
        PlanChanged | MemoryChanged | ConfigApplied | DaemonStarted | DaemonStopping => (Absent, Absent),
    };
    HookEventContext { run, step }
}
