//! Hooks (#1950, experimental flag `hooks`; docs/hooks.md): combining decisions at one gate.
//!
//! Each event's decisions are a chain (`hook_decision_order`), so the strictest of any
//! decisions is the one highest in it: the join of the lattice the chain forms. It is
//! commutative, associative and idempotent, `continue` is its identity, and its result is never
//! weaker than any input. With no decisions it is `continue`. A value the event does not take is
//! a programming error; parse a hook's answer with its event's schema first.

use orrery_base::{OrreryError, Result};

use super::decision::{HookDecisionValue, hook_decision_order};
use super::events::HookEventName;

/// `decision`'s place in `event`'s chain: 0 for `continue`, higher is stricter.
pub fn hook_decision_rank(event: HookEventName, decision: HookDecisionValue) -> Result<usize> {
    hook_decision_order(event)
        .iter()
        .position(|value| *value == decision)
        .ok_or_else(|| {
            OrreryError::plain(format!(
                "\"{decision}\" is not a decision of the hook event \"{event}\""
            ))
        })
}

/// Whether `candidate` is at least as strict as `current` at `event`.
pub fn at_least_as_strict(
    event: HookEventName,
    candidate: HookDecisionValue,
    current: HookDecisionValue,
) -> Result<bool> {
    Ok(hook_decision_rank(event, candidate)? >= hook_decision_rank(event, current)?)
}

/// The strictest of `decisions` at `event`; `continue` when there are none.
pub fn strictest(
    event: HookEventName,
    decisions: impl IntoIterator<Item = HookDecisionValue>,
) -> Result<HookDecisionValue> {
    let mut result = HookDecisionValue::Continue;
    let mut rank = 0;
    for decision in decisions {
        let next = hook_decision_rank(event, decision)?;
        if next > rank {
            result = decision;
            rank = next;
        }
    }
    Ok(result)
}
