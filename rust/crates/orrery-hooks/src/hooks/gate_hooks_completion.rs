//! Hooks (#1941, experimental flag `hooks`; docs/hooks.md "Decisions"): configured command hooks as
//! the gates of `step.completing` and `memory.admitting`. `HookCompletionGates` is a
//! `LifecycleGateRunner`, so a decision point asks it exactly as it asks plugins' gates, and every
//! answer goes through `run_gates`: a hook can only make the decision stricter. It follows
//! `HookGates` (#1940) case for case; the two differ only in their events, in `step.completing`'s
//! `artifactKind` matcher, and in `memory.admitting` taking an event outside a run.
//!
//! - **Which hooks.** The caller resolves the hooks that apply to the event (a run's, from its
//!   admitted generation and pinned workflow, `run_hooks`; the daemon's for an event outside a run)
//!   with their variables and, for an event in a run, the run's envelope context. Each enabled hook
//!   whose events, scope and matcher take the event is asked, in scope then declaration order, at
//!   most `HOOK_LIMITS.hooks_per_gate`, one at a time, until the decision is the event's strongest.
//!   `step.completing`'s `artifactKind` takes the event when any collected artifact's kind matches.
//! - **What runs.** As for an observe delivery, every time: the trust store is asked afresh and only
//!   a `trusted` answer's pinned copy runs (`hook_launch`), the program and interpreter are checked
//!   against every directory agents can write now, and the hook gets only `build_hook_envelope`'s
//!   bytes, redacted and bounded (artifact ids, kinds and sizes; a note's length and digest, its text
//!   only with `payload: full`).
//! - **What counts.** A command hook's answer is taken only through `require_accepted_completion`: a
//!   pid namespace's `verified` end, or a Windows Job Object's `observed` one with `assurance: job`.
//!   From any other end (a cgroup leaf's bare `observed`, `unknown`) the hook's answer is never read
//!   and the hook counts as failed. An `http` hook's answer (#1942) is taken only from a whole answer its event takes (`judge_hook_http_gate_result`).
//! - **Closed by default.** A hook that fails counts as `hook_failure_decision(event, on_failure)`:
//!   `fail` at `step.completing` and `hold` at `memory.admitting`, unless the hook set
//!   `onFailure: continue`. A failure never counts as `retry`: only a hook's own accepted answer asks
//!   for another try. If the hooks that apply cannot be found at all, the decision is the strongest.
//! - **What is kept.** Nothing a hook wrote, except a `retry`'s reason in the verdict's `answers`, in
//!   process only, which the decision point turns into the follow-up prompt (redacted, bounded and
//!   labelled, `completion_gates`), and a reason in `decided_by` only with `retain_reasons`.
//!
//! Constructed only with the flag on.

use async_trait::async_trait;
use orrery_base::{AbortSignal, Json, JsonObject, Result};
use orrery_core::hooks::{DeclaredHook, HookDecisionObject, HookDecisionValue, HookEventName};

use super::envelope::HookEnvelopeScope;
use super::gate_hooks::{GateRules, HookAsker, HookGatesOptions};
use super::matching::hook_matches;
use crate::lifecycle::{GateVerdict, LifecycleGateRunner, RawLifecycleEvent};

/// The gates whose hooks this runner asks: closed by default, with a per-hook `onFailure: continue`.
pub const HOOK_COMPLETION_GATES: [HookEventName; 2] = [HookEventName::StepCompleting, HookEventName::MemoryAdmitting];

/// Configured command hooks at `step.completing` and `memory.admitting`.
#[derive(Clone)]
pub struct HookCompletionGates(HookAsker);

impl HookCompletionGates {
    /// The gates of `events` that are this runner's; `HOOK_COMPLETION_GATES` for both.
    pub fn new(options: HookGatesOptions, events: &[HookEventName]) -> Result<Self> {
        let rules = GateRules {
            matches: completion_hook_matches,
            answer: |_, answer| completion_answer(answer),
        };
        HookAsker::new(options, &HOOK_COMPLETION_GATES, events, rules).map(HookCompletionGates)
    }
}

#[async_trait(?Send)]
impl LifecycleGateRunner for HookCompletionGates {
    fn has(&self, name: HookEventName) -> bool {
        self.0.has(name)
    }

    async fn decide(
        &self,
        event: RawLifecycleEvent,
        current: HookDecisionValue,
        signal: Option<AbortSignal>,
    ) -> Result<GateVerdict> {
        self.0.decide(event, current, signal).await
    }
}

/// `continue` is no objection: it leaves the decision as it stands. Sent as a decision, it would read
/// as weaker than a `retry` an earlier hook asked for, and fail the step.
fn completion_answer(answer: HookDecisionObject) -> HookDecisionObject {
    HookDecisionObject {
        decision: answer
            .decision
            .filter(|decision| *decision != HookDecisionValue::Continue),
        reason: answer.reason,
        context: None,
        note: None,
    }
}

/// Whether `hook` takes `event`. `step.completing`'s `artifactKind` is not a payload field: it
/// matches when any collected artifact's kind matches, and never when no artifact was collected.
pub fn completion_hook_matches(
    hook: &DeclaredHook,
    event: &RawLifecycleEvent,
    run: Option<&HookEnvelopeScope>,
) -> bool {
    const ARTIFACT_KIND: &str = "artifactKind";
    let matcher = hook.definition.r#match.clone().unwrap_or_default();
    if event.name != HookEventName::StepCompleting || !matcher.contains_key(ARTIFACT_KIND) {
        return hook_matches(hook, event.name, &event.payload, run);
    }
    let (on_kind, rest) = matcher.into_iter().partition(|(field, _)| field == ARTIFACT_KIND);
    let matching = |matcher| {
        let mut hook = hook.clone();
        hook.definition.r#match = Some(matcher);
        hook
    };
    if !hook_matches(&matching(rest), event.name, &event.payload, run) {
        return false;
    }
    let on_kind = matching(on_kind);
    let artifacts = event.payload.get("artifacts").and_then(Json::as_array);
    artifacts.into_iter().flatten().any(|artifact| {
        let kind = JsonObject::from_iter([(ARTIFACT_KIND.to_owned(), artifact["kind"].clone())]);
        hook_matches(&on_kind, event.name, &kind, run)
    })
}
