//! The lifecycle gates a step asks: `step.pre`, `prompt.pre` and `step.completing` (docs/hooks.md).

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AbortSignal, Clock, ErrorCode, Json, JsonObject, Result, json};
use orrery_core::hooks::{HookDecisionValue, HookEventName};
use orrery_core::util::hash::sha256;
use orrery_hooks::lifecycle::completion_gates::{StepCompletingContext, StepCompletingGate, step_completing_gate};
use orrery_hooks::lifecycle::event::{LifecycleEventIds, gate_event};
use orrery_hooks::lifecycle::gate_outcomes::{GateRefusalWords, append_prompt_hook_context, gate_refusal};
use orrery_hooks::lifecycle::gates::{LifecycleGateRunner, retained_gate_reason};
use orrery_js::json::to_value;
use orrery_js::string;
use orrery_run::run_context::RunContext;
use orrery_run::step::{StepEffect, StepError, StepOutcome};

use super::Orchestrator;
use crate::executors::seams::{PromptGate, PromptGated};

/// `rc.redactSecrets(text)`.
pub(super) fn redact_text(rc: &RunContext, text: &str) -> String {
    match rc.redact_secrets(Json::String(text.to_owned())) {
        Json::String(text) => text,
        // A text is redacted to a text.
        _ => String::new(),
    }
}

/// The `prompt.pre` gate (#1940, docs/hooks.md), as a step's executor asks it before each prompt it
/// sends, first and follow-ups. A `block` (or a failure that counts as one) answers with the step's
/// `HOOK_BLOCKED` error; otherwise the prompt comes back with any context gates added appended in
/// labelled blocks, redacted by the run's redaction and bounded, never rewritten.
struct StepPromptGate {
    gates: Rc<dyn LifecycleGateRunner>,
    clock: Rc<dyn Clock>,
    rc: Rc<RunContext>,
    step_run_id: String,
    signal: AbortSignal,
}

#[async_trait(?Send)]
impl PromptGate for StepPromptGate {
    async fn ask(&self, follow_up: i64, prompt: &str) -> Result<PromptGated> {
        let asked = JsonObject::from_iter([
            ("followUp".to_owned(), json!(follow_up)),
            // In process only: the envelope builder recomputes length and digest from the redacted
            // text.
            (
                "prompt".to_owned(),
                json!({
                    "length": string::len(prompt),
                    "digest": format!("sha256:{}", sha256(prompt)),
                    "text": prompt,
                }),
            ),
        ]);
        let ids = LifecycleEventIds::step(&self.rc.id, &self.step_run_id);
        let event = gate_event(HookEventName::PromptPre, &self.clock.iso_now(), ids, asked);
        let verdict = self
            .gates
            .decide(event, HookDecisionValue::Continue, Some(self.signal.clone()))
            .await?;
        let redact = |text: &str| redact_text(&self.rc, text);
        if verdict.decision == HookDecisionValue::Block {
            let words = GateRefusalWords {
                decided: "blocked the prompt",
                counts_as: "a block",
            };
            let refusal = gate_refusal(HookEventName::PromptPre, verdict.decided_by.as_ref(), &redact, words);
            let mut details = to_value(&refusal.details);
            details["followUp"] = json!(follow_up);
            let error = StepError::new(ErrorCode::HookBlocked, refusal.message, details);
            return Ok(PromptGated::Blocked(error));
        }
        let sent = append_prompt_hook_context(prompt, &verdict.answers, &redact);
        Ok(PromptGated::Send(sent))
    }
}

impl Orchestrator {
    fn gates_at(&self, event: HookEventName) -> Option<Rc<dyn LifecycleGateRunner>> {
        self.lifecycle_gates.get().filter(|gates| gates.has(event))
    }

    pub(super) fn prompt_gate(&self, rc: &Rc<RunContext>, step_run_id: &str) -> Option<Rc<dyn PromptGate>> {
        Some(Rc::new(StepPromptGate {
            gates: self.gates_at(HookEventName::PromptPre)?,
            clock: self.clock.clone(),
            rc: rc.clone(),
            step_run_id: step_run_id.to_owned(),
            signal: rc.abort.signal(),
        }))
    }

    /// The `step.completing` gate (#1941), only when a gate is registered there.
    pub(super) fn completion_gate(&self, rc: &Rc<RunContext>, step_run_id: &str) -> Option<Rc<StepCompletingGate>> {
        let gates = self.gates_at(HookEventName::StepCompleting)?;
        let clock = self.clock.clone();
        let (redacted, retried) = (rc.clone(), rc.clone());
        let id = step_run_id.to_owned();
        let context = StepCompletingContext {
            run_id: rc.id.clone(),
            step_run_id: step_run_id.to_owned(),
            now: Rc::new(move || clock.iso_now()),
            redact: Rc::new(move |text| redact_text(&redacted, text)),
            signal: Some(rc.abort.signal()),
            retried: Some(Rc::new(move |retry| {
                let line = json!({
                    "runId": retried.id,
                    "stepRunId": id,
                    "gates": retry.gates,
                    "followUp": retry.follow_up,
                });
                retried.logger().info("step.completing asked for another try", line);
            })),
        };
        Some(Rc::new(step_completing_gate(gates, context)))
    }

    /// The `step.pre` gate (#1932): asked before the step starts, only when a gate is registered
    /// there. A `block` fails the step `HOOK_BLOCKED`, naming the gate, before it did anything, so it
    /// is not retried and states no effect outside Orrery. The error's message is fixed text; its
    /// details name the gate, the failure's code when the gate failed (never what it threw), and the
    /// gate's reason only when the gate opted in to keep it, redacted by the run's redaction and
    /// bounded.
    pub(super) async fn step_pre_gate(&self, rc: &RunContext, step_run_id: &str) -> Result<Option<StepOutcome>> {
        let Some(gates) = self.gates_at(HookEventName::StepPre) else {
            return Ok(None);
        };
        let ids = LifecycleEventIds::step(&rc.id, step_run_id);
        let asked = JsonObject::from_iter([("inputArtifactIds".to_owned(), json!([]))]);
        let event = gate_event(HookEventName::StepPre, &self.clock.iso_now(), ids, asked);
        let signal = Some(rc.abort.signal());
        let verdict = gates.decide(event, HookDecisionValue::Continue, signal).await?;
        if verdict.decision != HookDecisionValue::Block {
            return Ok(None);
        }
        let by = verdict.decided_by.as_ref();
        let redact = |text: &str| redact_text(rc, text);
        let gate = redact(by.map_or("(unknown)", |by| &by.gate_id));
        let failure = by.and_then(|by| by.failure.as_deref());
        let message = match failure.filter(|failure| !failure.is_empty()) {
            Some(failure) => format!("step.pre gate {gate} failed ({failure}), which counts as a block"),
            None => format!("step.pre gate {gate} blocked the step"),
        };
        let mut details = json!({ "gate": gate, "failed": by.is_some_and(|by| by.failed) });
        if let Some(failure) = failure {
            details["failure"] = json!(failure);
        }
        if let Some(reason) = by.and_then(|by| by.reason.as_deref()) {
            details["reason"] = json!(retained_gate_reason(reason, &redact));
        }
        let blocked = StepOutcome::failed(ErrorCode::HookBlocked, message);
        Ok(Some(blocked.with_details(details).with_effect(StepEffect::None)))
    }
}
