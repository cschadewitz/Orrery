//! Hooks (#1950, experimental flag `hooks`; docs/hooks.md): what a hook may answer, per event.
//!
//! A hook only ever makes Orrery stricter. There is no `allow` in any event's decisions:
//! `continue` (or no decision at all) means "no objection", and every other value is stronger.
//! Each event's values form a chain from `continue` up to its strongest value, which is what an
//! exit 2 means. A gate hook that fails resolves to its event's failure decision
//! (`hook_failure_decision`); for most gates that is the strongest value, unless the owner set
//! `onFailure: continue` where that is allowed. Observe events take only `continue`.

use serde::{Deserialize, Serialize};

use super::events::{HookEventName, is_hook_fixed_event, is_hook_gate_event};
use super::names;

names! {
    /// Every decision value any event takes. `allow` is not one, on purpose.
    HookDecisionValue {
        Continue = "continue",
        Ask = "ask",
        Deny = "deny",
        Block = "block",
        Retry = "retry",
        Fail = "fail",
        Hold = "hold",
    }
}

names! {
    /// What a gate hook may say about its own failure. Refused on observe events and fixed gates.
    HookOnFailure {
        Block = "block",
        Continue = "continue",
    }
}

/// `event`'s decisions, weakest first. Every chain starts at `continue`; an observe event takes nothing else.
pub fn hook_decision_order(event: HookEventName) -> &'static [HookDecisionValue] {
    use HookDecisionValue::*;
    match event {
        HookEventName::RunAdmit | HookEventName::StepPre | HookEventName::PromptPre => &[Continue, Block],
        HookEventName::ToolPre => &[Continue, Ask, Deny],
        HookEventName::PermissionRequest => &[Continue, Deny],
        HookEventName::StepCompleting => &[Continue, Retry, Fail],
        HookEventName::MemoryAdmitting => &[Continue, Hold],
        _ => &[Continue],
    }
}

/// `event`'s strongest decision: what an exit 2 from a command hook means there.
pub fn strongest_hook_decision(event: HookEventName) -> HookDecisionValue {
    let order = hook_decision_order(event);
    order[order.len() - 1]
}

/// The decision a failed hook counts as: it could not start, exited other than 0 or 2, was killed
/// at its timeout, wrote more than its output bound, wrote anything but one decision object this
/// event allows, or was not trusted.
///
/// - `tool.pre`: `deny`, always.
/// - `permission.request`: `continue`, always: the ask reaches the person unchanged. A failed
///   hook never denies it and never answers it.
/// - Every other gate: its strongest decision, or `continue` when the hook set `onFailure: continue`.
/// - Observe events: `continue`; the failure is recorded and blocks nothing.
pub fn hook_failure_decision(event: HookEventName, on_failure: Option<HookOnFailure>) -> HookDecisionValue {
    if event == HookEventName::PermissionRequest || !is_hook_gate_event(event) {
        return HookDecisionValue::Continue;
    }
    if !is_hook_fixed_event(event) && on_failure == Some(HookOnFailure::Continue) {
        return HookDecisionValue::Continue;
    }
    strongest_hook_decision(event)
}

/// A decision as any event's schema accepts it: one JSON object on a command hook's stdout or an
/// HTTP hook's response body. `context` is for `prompt.pre` only and `note` for
/// `permission.request` only; the schema of the event refuses the rest.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookDecisionObject {
    /// One of the event's values; absent means `continue`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<HookDecisionValue>,
    /// Why, kept in the hook's record. Required with `retry`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Text appended to the prompt in a labelled block.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    /// A note shown on the ask's card.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}
