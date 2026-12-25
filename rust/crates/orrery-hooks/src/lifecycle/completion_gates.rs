//! Gates (#1941, experimental flag `hooks`; docs/hooks.md): the `step.completing` and
//! `memory.admitting` decision points, as an agent step's completion loop and project memory's
//! admission ask them. Kept apart from `gates.rs`, which asks the gates; this file builds each
//! event and turns a verdict into what the decision point does and records.
//!
//! `step.completing` (after deliverables are collected and pass Orrery's own checks, before the
//! step completes):
//! - `continue`: the step completes as it would have.
//! - `retry`: one more turn, using one of `completion.maxFollowUps`, never more: the loop's bound is
//!   the step's own. Its prompt is each retrying gate's reason in a labelled
//!   `<orrery-hook id="..." event="step.completing">` block, redacted by the run's redaction and
//!   defused so it cannot close its block. With no follow-up left the step fails `HOOK_BLOCKED`,
//!   naming the gate. The turn's record never holds that text: its preview is `[REDACTED]`.
//! - `fail` (or a failure that counts as one): the step fails `HOOK_BLOCKED`, not retried, naming
//!   the gate and, when it failed, the fixed failure code; a reason only for a gate that opted in,
//!   redacted and bounded (`retained_gate_reason`), in `details.reason`, never in the message.
//!
//! `memory.admitting` (before a note the `auto` method would admit becomes active): `hold` keeps it
//! waiting for a person, recorded by the gate's id and fixed codes only. Nothing a gate answers can
//! make a note active: the gate is asked only once the owner's method has said yes, and its only
//! effect is to say no. A gate runner that throws holds the note.

use std::rc::Rc;

use orrery_base::{AbortSignal, Json, JsonObject, LocalBoxFuture, Result, json};
use orrery_core::hooks::{HookDecisionValue, HookEventName};
use orrery_js::string;

use super::event::{LifecycleEventIds, gate_event};
use super::gate_outcomes::{defused, label_id};
use super::gates::{GateAnswerRecord, GateFailureReason, LifecycleGateRunner, retained_gate_reason};

/// What the completion loop does after asking `step.completing`.
#[derive(Debug, Clone, PartialEq)]
pub enum StepCompletingOutcome {
    Continue,
    /// One more turn with `prompt`: each retrying gate's reason, labelled. `gates` names them.
    Retry {
        prompt: String,
        gates: Vec<String>,
    },
    Failed {
        error: StepCompletingError,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct StepCompletingError {
    pub code: String,
    pub message: String,
    pub details: JsonObject,
}

/// A deliverable collected, as the gate's event names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepCompletingArtifact {
    pub id: String,
    pub kind: String,
    pub size: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepCompletingInput {
    /// The follow-up this turn was: 0 for the first prompt.
    pub follow_up: i64,
    /// The step's `completion.maxFollowUps`.
    pub max_follow_ups: i64,
    /// The deliverables collected, after Orrery's own checks.
    pub artifacts: Vec<StepCompletingArtifact>,
}

/// A retry, by gate id and follow-up only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepRetried {
    pub gates: Vec<String>,
    pub follow_up: i64,
}

#[derive(Clone)]
pub struct StepCompletingContext {
    pub run_id: String,
    pub step_run_id: String,
    pub now: Rc<dyn Fn() -> String>,
    pub redact: Rc<dyn Fn(&str) -> String>,
    pub signal: Option<AbortSignal>,
    /// Told of a retry.
    pub retried: Option<Rc<dyn Fn(&StepRetried)>>,
}

/// The follow-up prompt a `retry` sends: each retrying gate's reason in its own labelled block.
pub fn step_retry_prompt(answers: &[GateAnswerRecord], redact: &dyn Fn(&str) -> String) -> (String, Vec<String>) {
    let mut blocks = Vec::new();
    let mut gates = Vec::new();
    for GateAnswerRecord { gate_id, answer } in answers {
        if answer.decision != Some(HookDecisionValue::Retry) {
            continue;
        }
        let reason = retained_gate_reason(answer.reason.as_deref().unwrap_or_default(), redact);
        let reason = string::trim(&reason);
        if reason.is_empty() {
            continue;
        }
        let gate = label_id(&redact(gate_id));
        blocks.push(format!(
            "<orrery-hook id=\"{gate}\" event=\"step.completing\">\n{}\n</orrery-hook>",
            defused(reason)
        ));
        gates.push(gate);
    }
    let prompt = format!(
        "Before this step completes, a step.completing check asked for one more try. Address what it \
         says below, then finish the step. Do not start unrelated work.\n\n{}",
        blocks.join("\n\n")
    );
    (prompt, gates)
}

/// The `step.completing` decision point for one step, asked by its completion loop.
pub struct StepCompletingGate {
    gates: Rc<dyn LifecycleGateRunner>,
    context: StepCompletingContext,
}

/// `stepCompletingGate(gates, context)`.
pub fn step_completing_gate(gates: Rc<dyn LifecycleGateRunner>, context: StepCompletingContext) -> StepCompletingGate {
    StepCompletingGate { gates, context }
}

impl StepCompletingGate {
    pub async fn ask(&self, input: &StepCompletingInput) -> Result<StepCompletingOutcome> {
        let context = &self.context;
        let (follow_up, max_follow_ups) = (input.follow_up, input.max_follow_ups);
        let follow_ups_left = (max_follow_ups - follow_up).max(0);
        let artifacts: Vec<Json> = input
            .artifacts
            .iter()
            .map(|artifact| json!({ "id": artifact.id, "kind": artifact.kind, "size": artifact.size }))
            .collect();
        let mut payload = JsonObject::new();
        payload.insert("artifacts".to_owned(), Json::Array(artifacts));
        payload.insert("followUpsLeft".to_owned(), json!(follow_ups_left));
        let event = gate_event(
            HookEventName::StepCompleting,
            &(context.now)(),
            LifecycleEventIds::step(&context.run_id, &context.step_run_id),
            payload,
        );
        let verdict = self
            .gates
            .decide(event, HookDecisionValue::Continue, context.signal.clone())
            .await?;
        if verdict.decision == HookDecisionValue::Continue {
            return Ok(StepCompletingOutcome::Continue);
        }
        let by = verdict.decided_by.as_ref();
        let redact = &*context.redact;
        let gate = redact(by.map_or("(unknown)", |by| &by.gate_id));
        let failure = by.and_then(|by| by.failure.as_deref());
        let mut details = JsonObject::new();
        details.insert("gate".to_owned(), json!(gate));
        details.insert("failed".to_owned(), json!(by.is_some_and(|by| by.failed)));
        if let Some(failure) = failure {
            details.insert("failure".to_owned(), json!(failure));
        }
        if let Some(reason) = by.and_then(|by| by.reason.as_deref()) {
            details.insert("reason".to_owned(), json!(retained_gate_reason(reason, redact)));
        }
        details.insert("followUp".to_owned(), json!(follow_up));

        let failed = |message: String, details: JsonObject| {
            Ok(StepCompletingOutcome::Failed {
                error: StepCompletingError {
                    code: "HOOK_BLOCKED".to_owned(),
                    message,
                    details,
                },
            })
        };
        if verdict.decision == HookDecisionValue::Retry {
            let (prompt, gates) = step_retry_prompt(&verdict.answers, redact);
            if follow_ups_left == 0 || gates.is_empty() {
                details.insert("decision".to_owned(), json!("retry"));
                details.insert("maxFollowUps".to_owned(), json!(max_follow_ups));
                return failed(
                    format!(
                        "step.completing gate {gate} asked for another try, but the step has no follow-ups left \
                         (completion.maxFollowUps: {max_follow_ups})"
                    ),
                    details,
                );
            }
            if let Some(retried) = &context.retried {
                retried(&StepRetried {
                    gates: gates.clone(),
                    follow_up,
                });
            }
            return Ok(StepCompletingOutcome::Retry { prompt, gates });
        }
        details.insert("decision".to_owned(), json!("fail"));
        failed(
            match failure.filter(|failure| !failure.is_empty()) {
                Some(failure) => {
                    format!("step.completing gate {gate} failed ({failure}), which counts as a failure")
                }
                None => format!("step.completing gate {gate} failed the step"),
            },
            details,
        )
    }
}

/// What the `memory.admitting` gate said of one note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemoryAdmittingVerdict {
    Admit,
    Hold {
        gate: String,
        failed: bool,
        failure: Option<String>,
    },
}

/// The note a `memory.admitting` gate is asked about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryAdmittingEntry {
    pub id: String,
    pub kind: String,
    pub owner: String,
    pub place: String,
    pub level: String,
    pub text: String,
}

/// The `memory.admitting` gate, asked for each note the admission method would admit, just before it
/// is made active. It can only hold a note.
pub type MemoryAdmittingGate = Rc<dyn Fn(MemoryAdmittingEntry) -> LocalBoxFuture<'static, MemoryAdmittingVerdict>>;

#[derive(Clone)]
pub struct MemoryAdmittingContext {
    /// The consolidation run admitting the note, when there is one.
    pub run_id: Option<String>,
    pub now: Rc<dyn Fn() -> String>,
    pub signal: Option<AbortSignal>,
}

/// The `memory.admitting` decision point, as `MemoryService::admit` asks it for each note.
pub fn memory_admitting_gate(
    gates: Rc<dyn LifecycleGateRunner>,
    context: MemoryAdmittingContext,
) -> MemoryAdmittingGate {
    Rc::new(move |entry| {
        let (gates, context) = (gates.clone(), context.clone());
        Box::pin(async move { ask_memory_admitting(&*gates, &context, &entry).await })
    })
}

async fn ask_memory_admitting(
    gates: &dyn LifecycleGateRunner,
    context: &MemoryAdmittingContext,
    entry: &MemoryAdmittingEntry,
) -> MemoryAdmittingVerdict {
    let mut payload = JsonObject::new();
    payload.insert("noteId".to_owned(), json!(entry.id));
    payload.insert("kind".to_owned(), json!(entry.kind));
    payload.insert("owner".to_owned(), json!(entry.owner));
    payload.insert("place".to_owned(), json!(entry.place));
    payload.insert("level".to_owned(), json!(entry.level));
    // In process only: the envelope builder recomputes length and digest from the redacted text,
    // and keeps the text only for a hook with `payload: full`.
    payload.insert(
        "text".to_owned(),
        json!({
            "length": string::len(&entry.text),
            "digest": format!("sha256:{}", orrery_sys::crypto::sha256_hex(string::to_utf8(&entry.text).as_bytes())),
            "text": entry.text,
        }),
    );
    let ids = LifecycleEventIds {
        run_id: context.run_id.clone().filter(|id| !id.is_empty()),
        step_run_id: None,
    };
    let event = gate_event(HookEventName::MemoryAdmitting, &(context.now)(), ids, payload);
    match gates
        .decide(event, HookDecisionValue::Continue, context.signal.clone())
        .await
    {
        Ok(verdict) if verdict.decision == HookDecisionValue::Continue => MemoryAdmittingVerdict::Admit,
        Ok(verdict) => {
            let by = verdict.decided_by.unwrap_or_default();
            MemoryAdmittingVerdict::Hold {
                gate: if by.gate_id.is_empty() {
                    "(unknown)".to_owned()
                } else {
                    by.gate_id
                },
                failed: by.failed,
                failure: by.failure,
            }
        }
        // Nothing says whether a gate would have held it: closed.
        Err(_) => MemoryAdmittingVerdict::Hold {
            gate: "hooks".to_owned(),
            failed: true,
            failure: Some(GateFailureReason::Threw.code().to_owned()),
        },
    }
}
