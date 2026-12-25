//! The lifecycle bus (#1932, experimental flag `hooks`; docs/hooks.md): gates, the one interface every
//! decision point asks, and the check that a gate only ever makes Orrery stricter.
//!
//! A decision point (a step about to start, a tool call Orrery has decided, …) holds a `current`
//! decision in its event's chain (`hook_decision_order`) and asks its gates in turn. A gate answers
//! with the decision it wants to stand, as a decision object of its event (`parse_hook_decision`): no
//! answer, or no `decision`, leaves `current` as it is. The answer must be at least as strict as
//! `current` (`run_gates` checks it), so the result is never weaker than what Orrery decided.
//!
//! A gate fails when it throws, outlasts its timeout, answers something its event does not take,
//! or answers a weaker decision. A failed gate is recorded (`GateFailure`) and counts as its
//! event's failure decision (`hook_failure_decision`): `deny` at `tool.pre`, `continue` at
//! `permission.request` (the ask still reaches a person), the strongest decision at every other
//! gate. Once the decision is the event's strongest, no further gate is asked: nothing it says can
//! change the outcome.
//!
//! What a failure or an answer may leave behind. A failure is recorded by a fixed code
//! (`GateFailureReason::code`) and a fixed message (`gate_failure_message`): never a thrown error's
//! message, a schema issue's text or anything else the gate wrote, which could hold a secret. A
//! gate's `reason` is free text, so it is kept in the verdict (`decided_by.reason`) only for a gate
//! that opted in (`Gate::retain_reason`), as the schema bounded it; a decision point that records it
//! passes it through `retained_gate_reason`, which redacts first and only then cuts to
//! `HOOK_LIMITS.reason_chars`. `answers` are the decision point's raw input, in process only, and
//! never recorded.
//!
//! Plugins' gates (`plugin_lifecycle.rs`) and the hook dispatcher (#1937, #1939-#1941) are gates
//! of this kind; the dispatcher folds its hooks' answers with `strictest()` and answers with that.

use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_base::{AbortController, AbortSignal, Json, OrreryError, Result, json};
use orrery_core::hooks::{
    HOOK_LIMITS, HookDecisionObject, HookDecisionValue, HookEventName, at_least_as_strict, hook_failure_decision,
    parse_hook_decision, strictest, strongest_hook_decision,
};
use orrery_js::string;

use super::event::RawLifecycleEvent;

#[async_trait(?Send)]
pub trait Gate {
    /// Names the gate in failure records and in what a decision point says decided it.
    fn id(&self) -> &str;

    /// Keep this gate's `reason` in the verdict, so a decision point may record it (bounded and
    /// redacted, `retained_gate_reason`). Off by default: the reason is then dropped.
    fn retain_reason(&self) -> bool {
        false
    }

    /// Answer for `event`, given the decision that stands so far: a decision object of the event, or
    /// nothing for "no objection". `signal` is aborted at the gate's timeout or when the decision
    /// point is abandoned (the run was cancelled).
    async fn gate(
        &self,
        event: RawLifecycleEvent,
        current: HookDecisionValue,
        signal: AbortSignal,
    ) -> Result<Option<Json>>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateFailureReason {
    Threw,
    Timeout,
    Invalid,
    Weaker,
}

impl GateFailureReason {
    pub fn as_str(self) -> &'static str {
        match self {
            GateFailureReason::Threw => "threw",
            GateFailureReason::Timeout => "timeout",
            GateFailureReason::Invalid => "invalid",
            GateFailureReason::Weaker => "weaker",
        }
    }

    /// `GATE_FAILURE_CODES[reason]`: the fixed code a gate failure is recorded by, one per reason.
    pub fn code(self) -> &'static str {
        match self {
            GateFailureReason::Threw => "HOOK_GATE_THREW",
            GateFailureReason::Timeout => "HOOK_GATE_TIMEOUT",
            GateFailureReason::Invalid => "HOOK_GATE_INVALID",
            GateFailureReason::Weaker => "HOOK_GATE_WEAKER",
        }
    }
}

/// What `gate_failure_message` may say: Orrery's own values only.
#[derive(Debug, Clone, Copy)]
pub struct GateFailureDetail {
    pub event: HookEventName,
    pub timeout_ms: Option<u64>,
    pub wanted: Option<HookDecisionValue>,
    pub current: Option<HookDecisionValue>,
}

impl GateFailureDetail {
    pub fn at(event: HookEventName) -> Self {
        GateFailureDetail {
            event,
            timeout_ms: None,
            wanted: None,
            current: None,
        }
    }
}

/// The fixed message of a gate failure. It is made only of Orrery's own values (the event's name,
/// its decision values, the timeout), never of what the gate threw or wrote.
pub fn gate_failure_message(reason: GateFailureReason, detail: GateFailureDetail) -> String {
    let value = |value: Option<HookDecisionValue>| value.map_or("(unknown)", HookDecisionValue::as_str);
    match reason {
        GateFailureReason::Threw => "the gate threw".to_owned(),
        GateFailureReason::Timeout => format!("no answer within {} ms", detail.timeout_ms.unwrap_or(0)),
        GateFailureReason::Invalid => format!("not a {} decision", detail.event),
        GateFailureReason::Weaker => format!(
            "answered {}, weaker than {}",
            value(detail.wanted),
            value(detail.current)
        ),
    }
}

/// A retained gate reason as a decision point records it: redacted by the run's redaction first
/// (`RunContext::redact_secrets`), then cut to `HOOK_LIMITS.reason_chars`. Redaction comes first so
/// the cut can never leave part of a secret behind.
pub fn retained_gate_reason(reason: &str, redact: &dyn Fn(&str) -> String) -> String {
    let redacted = redact(reason);
    if string::len(&redacted) > HOOK_LIMITS.reason_chars {
        string::slice(&redacted, 0, Some(HOOK_LIMITS.reason_chars as isize))
    } else {
        redacted
    }
}

/// A gate that failed, and what its failure counted as. Holds nothing the gate wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateFailure {
    pub gate_id: String,
    pub event: HookEventName,
    pub run_id: Option<String>,
    pub step_run_id: Option<String>,
    pub reason: GateFailureReason,
    pub code: &'static str,
    /// `gate_failure_message`: fixed text, never a thrown error's message.
    pub message: String,
    /// The decision the failure counted as (`hook_failure_decision`).
    pub counted: HookDecisionValue,
}

/// One gate's accepted answer: the decision point's raw input, in process only and never recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateAnswerRecord {
    pub gate_id: String,
    pub answer: HookDecisionObject,
}

/// The gate whose answer or failure last raised the decision.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GateDecidedBy {
    pub gate_id: String,
    pub failed: bool,
    /// The failure's code when it failed.
    pub failure: Option<String>,
    /// The gate's own reason, present only when the gate opted in (`retain_reason`), as the schema
    /// bounded it and not yet redacted; it is cut to `HOOK_LIMITS.reason_chars` only after
    /// redaction, when it is recorded.
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateVerdict {
    /// At least as strict as the decision the gates were asked with.
    pub decision: HookDecisionValue,
    /// Present when a gate changed the decision.
    pub decided_by: Option<GateDecidedBy>,
    /// The answers gates gave that were accepted, in the order the gates were asked.
    pub answers: Vec<GateAnswerRecord>,
    pub failures: Vec<GateFailure>,
}

#[derive(Clone, Default)]
pub struct RunGatesOptions {
    /// How long one gate may take, in milliseconds.
    pub timeout_ms: u64,
    /// Abandons the decision point: `run_gates` fails with its reason.
    pub signal: Option<AbortSignal>,
    /// Told of each failure as it happens.
    pub failed: Option<Rc<dyn Fn(&GateFailure)>>,
}

/// What a decision point holds: something that asks the gates registered for an event.
#[async_trait(?Send)]
pub trait LifecycleGateRunner {
    /// Whether any gate is registered for `name`: a decision point with none need build no event.
    fn has(&self, name: HookEventName) -> bool;

    async fn decide(
        &self,
        event: RawLifecycleEvent,
        current: HookDecisionValue,
        signal: Option<AbortSignal>,
    ) -> Result<GateVerdict>;
}

/// Ask `gates` in order about `event`, starting from `current`. Never returns a weaker decision.
pub async fn run_gates(
    event: RawLifecycleEvent,
    current: HookDecisionValue,
    gates: &[Rc<dyn Gate>],
    options: &RunGatesOptions,
) -> Result<GateVerdict> {
    let name = event.name;
    let strongest = strongest_hook_decision(name);
    let mut verdict = GateVerdict {
        decision: current,
        decided_by: None,
        answers: Vec::new(),
        failures: Vec::new(),
    };

    let fail = |verdict: &mut GateVerdict, gate_id: &str, reason: GateFailureReason, message: String| -> Result<()> {
        let counted = hook_failure_decision(name, None);
        let failure = GateFailure {
            gate_id: gate_id.to_owned(),
            event: name,
            run_id: event.run_id.clone(),
            step_run_id: event.step_run_id.clone(),
            reason,
            code: reason.code(),
            message,
            counted,
        };
        if let Some(failed) = &options.failed {
            failed(&failure);
        }
        verdict.failures.push(failure);
        let next = strictest(name, [verdict.decision, counted])?;
        if next != verdict.decision {
            verdict.decided_by = Some(GateDecidedBy {
                gate_id: gate_id.to_owned(),
                failed: true,
                failure: Some(reason.code().to_owned()),
                reason: None,
            });
        }
        verdict.decision = next;
        Ok(())
    };

    for gate in gates {
        if verdict.decision == strongest {
            break;
        }
        if let Some(signal) = &options.signal {
            signal.check()?;
        }
        let raw = match ask(gate, event.clone(), verdict.decision, options).await {
            Ok(raw) => raw,
            Err(reason) => {
                if let Some(signal) = &options.signal {
                    signal.check()?;
                }
                // What the gate threw is dropped: its message may hold anything, a secret included.
                let detail = GateFailureDetail {
                    timeout_ms: Some(options.timeout_ms),
                    ..GateFailureDetail::at(name)
                };
                fail(&mut verdict, gate.id(), reason, gate_failure_message(reason, detail))?;
                continue;
            }
        };
        let raw = raw.filter(|raw| !raw.is_null()).unwrap_or_else(|| json!({}));
        let Ok(answer) = parse_hook_decision(name, &raw) else {
            // Not the schema's issues either: they can quote the gate's own keys.
            let reason = GateFailureReason::Invalid;
            fail(
                &mut verdict,
                gate.id(),
                reason,
                gate_failure_message(reason, GateFailureDetail::at(name)),
            )?;
            continue;
        };
        let wanted = answer.decision.unwrap_or(verdict.decision);
        if !at_least_as_strict(name, wanted, verdict.decision)? {
            let reason = GateFailureReason::Weaker;
            let detail = GateFailureDetail {
                wanted: Some(wanted),
                current: Some(verdict.decision),
                ..GateFailureDetail::at(name)
            };
            fail(&mut verdict, gate.id(), reason, gate_failure_message(reason, detail))?;
            continue;
        }
        let next = strictest(name, [verdict.decision, wanted])?;
        if next != verdict.decision {
            verdict.decided_by = Some(GateDecidedBy {
                gate_id: gate.id().to_owned(),
                failed: false,
                failure: None,
                reason: answer.reason.clone().filter(|_| gate.retain_reason()),
            });
        }
        verdict.decision = next;
        verdict.answers.push(GateAnswerRecord {
            gate_id: gate.id().to_owned(),
            answer,
        });
    }
    Ok(verdict)
}

/// One gate's answer, within its timeout; abandoned with the decision point. The gate itself goes on
/// until it heeds its signal: it runs as its own task.
async fn ask(
    gate: &Rc<dyn Gate>,
    event: RawLifecycleEvent,
    current: HookDecisionValue,
    options: &RunGatesOptions,
) -> Result<Option<Json>, GateFailureReason> {
    let controller = AbortController::new();
    let _abandon = options.signal.as_ref().map(|signal| {
        let controller = controller.clone();
        signal.on_abort(move |reason| controller.abort(reason.clone()))
    });
    let signal = controller.signal();
    let mut work = orrery_base::spawn({
        let (gate, signal) = (gate.clone(), signal.clone());
        async move { gate.gate(event, current, signal).await }
    });
    tokio::select! {
        biased;
        _ = signal.wait() => Err(GateFailureReason::Threw),
        answer = &mut work => match answer {
            Ok(Ok(answer)) => Ok(answer),
            Ok(Err(_)) | Err(_) => Err(GateFailureReason::Threw),
        },
        () = tokio::time::sleep(Duration::from_millis(options.timeout_ms)) => {
            controller.abort(OrreryError::plain(""));
            Err(GateFailureReason::Timeout)
        }
    }
}
