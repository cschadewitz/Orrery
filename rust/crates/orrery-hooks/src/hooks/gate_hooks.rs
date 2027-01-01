//! Hooks (#1940, experimental flag `hooks`; docs/hooks.md "Decisions"): configured command hooks as
//! the gates of `run.admit`, `step.pre` and `prompt.pre`. `HookGates` is a `LifecycleGateRunner`, so
//! a decision point asks it exactly as it asks plugins' gates (`chain_gate_runners` asks both), and
//! every answer goes through `run_gates`: a hook can only make the decision stricter.
//!
//! - **Which hooks.** The caller resolves the hooks that apply to the event's run (its admitted
//!   generation and pinned workflow, `run_hooks`) with their variables and the run's envelope
//!   context. Each enabled hook whose events, scope and matcher take the event is asked, in scope
//!   then declaration order, at most `HOOK_LIMITS.hooks_per_gate`, one at a time, until the decision
//!   is the event's strongest. `prompt.pre`'s `followUp` matcher is `true` for a follow-up.
//! - **What runs.** As for an observe delivery (`dispatcher`), every time: the trust store is asked
//!   afresh and only a `trusted` answer's pinned copy runs (`hook_launch`), the program and
//!   interpreter are checked against every directory agents can write now, and the hook gets only
//!   `build_hook_envelope`'s bytes, redacted and bounded.
//! - **What counts.** A command hook's answer is taken only through `require_accepted_completion`: a
//!   pid namespace's `verified` end, or a Windows Job Object's `observed` one with `assurance: job`.
//!   From any other end (a cgroup leaf's bare `observed`, `unknown`) the hook's answer is never read
//!   and the hook counts as failed. An `http` hook's answer (#1942) is taken only from a whole answer its event takes (`judge_hook_http_gate_result`): a `200` decision body or a `204`,
//!   from a URL `hooks.http.allowedUrls` allows at that send; anything else fails.
//! - **Closed by default.** A hook that fails (untrusted, refused, its end not accepted, timed out, exited
//!   other than 0 or 2, answered something its event does not take) counts as its event's failure
//!   decision, `hook_failure_decision(event, on_failure)`: the strongest decision unless the hook set
//!   `onFailure: continue`. A failure that counts as the strongest is recorded by `run_gates` as
//!   `HOOK_GATE_THREW` (`HOOK_GATE_TIMEOUT` if the runner itself never returned), so the decision
//!   point names the hook and says it failed; one that counts as `continue` objects to nothing. The
//!   hook's own failure reason, a fixed code, goes to `failed`. If the hooks that apply cannot be
//!   found at all, the decision is the strongest: nothing says whether a hook would have refused.
//! - **What is kept.** Nothing a hook wrote, except what the decision point may keep under the
//!   contract: a reason only with `retain_reasons` (redacted and bounded where it is recorded) and
//!   `prompt.pre` context (redacted and bounded where it is appended, `gate_outcomes`).
//!
//! Constructed only with the flag on.
//!
//! `HookCompletionGates` (`gate_hooks_completion`) asks the same way: `HookAsker` is what they share.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AbortSignal, ErrorCode, Json, LocalBoxFuture, OrreryError, Result};
use orrery_core::features::feature_enabled;
use orrery_core::hooks::{
    DeclaredHook, HOOK_LIMITS, HOOKS_FLAG, HOOKS_OFF_MESSAGE, HookCommandVariables, HookDecisionObject,
    HookDecisionValue, HookEventName, hook_failure_decision, strongest_hook_decision,
};
use orrery_js::json;
use orrery_store::HookFailureReason;
use orrery_sys::crypto;

use super::delivery_id::CROCKFORD;
use super::envelope::HookEnvelopeScope;
use super::http::{HookGateAnswer, HookGateAsk, ask_hook_http};
use super::launch::hook_launch;
use super::matching::hook_matches;
use super::setup::{HookCommandLaunch, HookSetup, HookWritableRoots, command_args, hook_seconds};
use super::tools::ask_hook_tool;
use crate::hook_runner::{
    HookCommandOutcome, HookCommandResult, HookCompletion, HookRunnerOptions, require_accepted_completion,
};
use crate::lifecycle::{
    Gate, GateDecidedBy, GateFailure, GateFailureDetail, GateFailureReason, GateVerdict, LifecycleGateRunner,
    RawLifecycleEvent, RunGatesOptions, gate_failure_message, run_gates,
};

/// The gates whose hooks `HookGates` asks: closed by default, with a per-hook `onFailure: continue`.
pub const HOOK_ADMISSION_GATES: [HookEventName; 3] = [
    HookEventName::RunAdmit,
    HookEventName::StepPre,
    HookEventName::PromptPre,
];

/// What the daemon knows about one gate event's hooks.
#[derive(Clone)]
pub struct HookGateScope {
    /// The hooks the event can reach, in scope then declaration order (`run_hooks`).
    pub hooks: Vec<DeclaredHook>,
    pub variables: HookCommandVariables,
    /// The run (and step) and the run's redaction. Required for an event that names a run, which every
    /// one but a `memory.admitting` asked outside a consolidation run does.
    pub run: Option<HookEnvelopeScope>,
    /// `hooks.http.allowedUrls` of the configuration the hooks were loaded from (#1942); nothing is
    /// allowed when absent.
    pub allowed_urls: Option<Vec<String>>,
}

/// One hook that failed at a gate, by fixed code, and what its failure counted as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookGateFailure {
    pub hook_ref: String,
    pub hook_id: String,
    pub event: HookEventName,
    /// A fixed code: the launch's skip or failure, the runner's failure, `completion-unverified`, …
    pub reason: &'static str,
    pub counted: HookDecisionValue,
}

/// The event's hooks and context; `None` (or an error) when they cannot be found.
pub type HookGateScopes = Rc<dyn Fn(RawLifecycleEvent) -> LocalBoxFuture<'static, Result<Option<HookGateScope>>>>;

#[derive(Clone)]
pub struct HookGatesOptions {
    pub setup: HookSetup,
    pub scope: HookGateScopes,
    /// Whether any hook could apply at an event: a decision point with none builds no event. Default: yes.
    pub has_hooks: Option<Rc<dyn Fn(HookEventName) -> bool>>,
    /// Every directory agents can write now for the event (its run's, when it has one), asked at every
    /// launch.
    pub writable_roots: HookWritableRoots,
    /// Keep hooks' reasons in the verdict (`Gate::retain_reason`).
    pub retain_reasons: bool,
    /// How long past a hook's own timeout its run may take to come back, in ms.
    pub grace_ms: u64,
    /// Told of each hook that failed, by fixed code.
    pub failed: Option<Rc<dyn Fn(HookGateFailure)>>,
    /// Told of each gate failure `run_gates` recorded.
    pub gate_failed: Option<Rc<dyn Fn(&GateFailure)>>,
}

impl HookGatesOptions {
    pub fn new(setup: HookSetup, scope: HookGateScopes, writable_roots: HookWritableRoots) -> Self {
        HookGatesOptions {
            setup,
            scope,
            has_hooks: None,
            writable_roots,
            retain_reasons: false,
            grace_ms: 5_000,
            failed: None,
            gate_failed: None,
        }
    }
}

/// A fresh delivery id for one gate ask: a gate is asked once, never redelivered.
pub fn hook_gate_delivery_id() -> String {
    let digits = crypto::random_bytes::<26>().map(|byte| char::from(CROCKFORD[usize::from(byte) & 31]));
    format!("hd_{}", String::from_iter(digits))
}

/// Configured command hooks at `run.admit`, `step.pre` and `prompt.pre`.
#[derive(Clone)]
pub struct HookGates(HookAsker);

impl HookGates {
    /// The gates of `events` that are this runner's; `HOOK_ADMISSION_GATES` for all of them.
    pub fn new(options: HookGatesOptions, events: &[HookEventName]) -> Result<Self> {
        let rules = GateRules {
            matches: admission_hook_matches,
            answer: admission_answer,
        };
        HookAsker::new(options, &HOOK_ADMISSION_GATES, events, rules).map(HookGates)
    }
}

#[async_trait(?Send)]
impl LifecycleGateRunner for HookGates {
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

/// Whether `hook` takes `event`: a matcher reads `prompt.pre`'s `followUp` as `true` for any follow-up.
fn admission_hook_matches(hook: &DeclaredHook, event: &RawLifecycleEvent, run: Option<&HookEnvelopeScope>) -> bool {
    if event.name != HookEventName::PromptPre {
        return hook_matches(hook, event.name, &event.payload, run);
    }
    let mut payload = event.payload.clone();
    let follow_up = payload
        .get("followUp")
        .and_then(Json::as_f64)
        .is_some_and(|nth| nth > 0.0);
    payload.insert("followUp".to_owned(), Json::Bool(follow_up));
    hook_matches(hook, event.name, &payload, run)
}

/// What an admission gate takes of a command's or a receiver's answer.
fn admission_answer(event: HookEventName, answer: HookDecisionObject) -> HookDecisionObject {
    HookDecisionObject {
        context: answer.context.filter(|_| event == HookEventName::PromptPre),
        note: None,
        ..answer
    }
}

// ------------------------------------------------------------ asking hooks at a gate

/// Where the two gate runners differ.
#[derive(Clone, Copy)]
pub(super) struct GateRules {
    pub matches: fn(&DeclaredHook, &RawLifecycleEvent, Option<&HookEnvelopeScope>) -> bool,
    pub answer: fn(HookEventName, HookDecisionObject) -> HookDecisionObject,
}

/// Asks the configured hooks of some gates, one at a time.
#[derive(Clone)]
pub(super) struct HookAsker {
    options: Rc<HookGatesOptions>,
    events: Vec<HookEventName>,
    rules: GateRules,
}

impl HookAsker {
    /// Serves those of `events` that are in `served`.
    pub fn new(
        options: HookGatesOptions,
        served: &[HookEventName],
        events: &[HookEventName],
        rules: GateRules,
    ) -> Result<Self> {
        if !feature_enabled(HOOKS_FLAG) {
            return Err(OrreryError::new(ErrorCode::NotSupported, HOOKS_OFF_MESSAGE));
        }
        Ok(HookAsker {
            options: Rc::new(options),
            events: events.iter().copied().filter(|name| served.contains(name)).collect(),
            rules,
        })
    }

    pub fn has(&self, name: HookEventName) -> bool {
        self.events.contains(&name) && self.options.has_hooks.as_ref().is_none_or(|has_hooks| has_hooks(name))
    }

    pub async fn decide(
        &self,
        event: RawLifecycleEvent,
        current: HookDecisionValue,
        signal: Option<AbortSignal>,
    ) -> Result<GateVerdict> {
        let name = event.name;
        let strongest = strongest_hook_decision(name);
        let mut decided = GateVerdict {
            decision: current,
            decided_by: None,
            answers: Vec::new(),
            failures: Vec::new(),
        };
        if !self.has(name) {
            return Ok(decided);
        }
        let scope = (self.options.scope)(event.clone()).await;
        if let Some(signal) = &signal {
            signal.check()?;
        }
        let Ok(Some(scope)) = scope else {
            // Nothing says whether a hook would have refused: closed.
            return Ok(self.unscoped(&event, strongest));
        };
        let scope = Rc::new(scope);
        let takes = |hook: &&DeclaredHook| {
            hook.definition.enabled != Some(false) && (self.rules.matches)(hook, &event, scope.run.as_ref())
        };
        for hook in scope.hooks.iter().filter(takes).take(HOOK_LIMITS.hooks_per_gate) {
            if decided.decision == strongest {
                break;
            }
            let seconds = hook_seconds(hook, name);
            let gate: Rc<dyn Gate> = Rc::new(AskedHook {
                asker: self.clone(),
                hook: hook.clone(),
                scope: scope.clone(),
                seconds,
            });
            let options = RunGatesOptions {
                timeout_ms: u64::try_from(seconds).unwrap_or_default() * 1_000 + 2 * self.options.grace_ms,
                signal: signal.clone(),
                failed: self.options.gate_failed.clone(),
            };
            let verdict = run_gates(event.clone(), decided.decision, &[gate], &options).await?;
            if verdict.decision != decided.decision {
                decided.decided_by = verdict.decided_by;
            }
            decided.decision = verdict.decision;
            decided.answers.extend(verdict.answers);
            decided.failures.extend(verdict.failures);
        }
        Ok(decided)
    }

    /// The verdict when the hooks that apply cannot be found.
    fn unscoped(&self, event: &RawLifecycleEvent, strongest: HookDecisionValue) -> GateVerdict {
        let reason = GateFailureReason::Threw;
        let failure = GateFailure {
            gate_id: "hooks".to_owned(),
            event: event.name,
            run_id: event.run_id.clone(),
            step_run_id: event.step_run_id.clone(),
            reason,
            code: reason.code(),
            message: gate_failure_message(reason, GateFailureDetail::at(event.name)),
            counted: strongest,
        };
        if let Some(gate_failed) = &self.options.gate_failed {
            gate_failed(&failure);
        }
        GateVerdict {
            decision: strongest,
            decided_by: Some(GateDecidedBy {
                gate_id: "hooks".to_owned(),
                failed: true,
                failure: Some(reason.code().to_owned()),
                reason: None,
            }),
            answers: Vec::new(),
            failures: vec![failure],
        }
    }
}

/// One hook as the gate `run_gates` asks.
struct AskedHook {
    asker: HookAsker,
    hook: DeclaredHook,
    scope: Rc<HookGateScope>,
    seconds: i64,
}

#[async_trait(?Send)]
impl Gate for AskedHook {
    fn id(&self) -> &str {
        &self.hook.definition.id
    }

    fn retain_reason(&self) -> bool {
        self.asker.options.retain_reasons
    }

    /// The hook's answer, or its failure as its `onFailure` counts it.
    async fn gate(
        &self,
        event: RawLifecycleEvent,
        _current: HookDecisionValue,
        signal: AbortSignal,
    ) -> Result<Option<Json>> {
        let options = &self.asker.options;
        let definition = &self.hook.definition;
        let ask = HookGateAsk {
            setup: &options.setup,
            variables: &self.scope.variables,
            allowed_urls: self.scope.allowed_urls.as_deref(),
            run: self.scope.run.as_ref(),
            delivery_id: hook_gate_delivery_id(),
            seconds: self.seconds,
            grace_ms: options.grace_ms,
            signal: &signal,
        };
        let take = self.asker.rules.answer;
        let asked = if definition.mcp.is_some() || definition.orrery.is_some() {
            // A tool hook's answer is never a decision: a call that succeeded is no objection (#1943).
            ask_hook_tool(&self.hook, &event, &ask).await?
        } else if definition.http.is_some() {
            let asked = ask_hook_http(&self.hook, &event, &ask).await?;
            asked.map(|answer| take(event.name, answer))
        } else {
            let asked = ask_hook_command(&self.hook, &event, &ask, &options.writable_roots).await?;
            asked.map(|answer| take(event.name, answer))
        };
        match asked {
            Ok(answer) => Ok(Some(json::to_value(&answer))),
            Err(reason) => self.failed(event.name, reason).map(|()| None),
        }
    }
}

impl AskedHook {
    /// An error when the failure counts as the event's strongest decision. Its message is fixed.
    fn failed(&self, event: HookEventName, reason: &'static str) -> Result<()> {
        let counted = hook_failure_decision(event, self.hook.definition.on_failure);
        if let Some(failed) = &self.asker.options.failed {
            failed(HookGateFailure {
                hook_ref: self.hook.r#ref.clone(),
                hook_id: self.hook.definition.id.clone(),
                event,
                reason,
                counted,
            });
        }
        if counted == HookDecisionValue::Continue {
            return Ok(());
        }
        Err(OrreryError::plain("the hook failed"))
    }
}

/// Ask one command hook at a gate. Fails only when `ask.signal` was aborted.
async fn ask_hook_command(
    hook: &DeclaredHook,
    event: &RawLifecycleEvent,
    ask: &HookGateAsk<'_>,
    writable_roots: &HookWritableRoots,
) -> Result<HookGateAnswer> {
    let roots = async || writable_roots(event.clone()).await;
    let launched = match hook_launch(hook, ask.setup, ask.variables, roots).await {
        Ok(launched) => launched,
        Err(refused) => return Ok(Err(refused.as_str())),
    };
    let envelope = match ask.setup.envelope(hook, event, ask.delivery(), ask.run.cloned()) {
        Ok(envelope) => envelope,
        Err(reason) => return Ok(Err(reason.as_str())),
    };
    let Ok(args) = command_args(hook, ask.variables) else {
        return Ok(Err(HookFailureReason::Refused.as_str()));
    };
    let launch = HookCommandLaunch {
        event,
        delivery_id: ask.delivery_id.clone(),
        launched,
        args,
        envelope,
        on_failure: hook.definition.on_failure,
    };
    let request = ask.setup.command_request(hook, launch);
    let result = ask.within_deadline(async |signal| {
        let options = HookRunnerOptions {
            signal: Some(signal),
            ..HookRunnerOptions::new(ask.setup.slots.clone())
        };
        ask.setup.run_command(request, options).await
    });
    Ok(result.await?.and_then(judge_command_gate_result))
}

/// The one place a gate takes a command hook's answer: through `require_accepted_completion`, only.
pub(super) fn judge_command_gate_result(result: HookCommandResult) -> HookGateAnswer {
    let (failure, completion) = (result.failure, result.completion);
    let failed = |otherwise: HookFailureReason| Err(failure.map_or(otherwise.as_str(), |failure| failure.as_str()));
    // The program started (or not) and the end of everything it started was not accepted: its
    // answer, whatever it was, is not read.
    let Ok(accepted) = require_accepted_completion(result) else {
        if completion == HookCompletion::NotStarted {
            return failed(HookFailureReason::Refused);
        }
        return Err(HookFailureReason::CompletionUnverified.as_str());
    };
    match accepted.outcome {
        HookCommandOutcome::Timeout => failed(HookFailureReason::Timeout),
        HookCommandOutcome::Failed => failed(HookFailureReason::DecisionInvalid),
        HookCommandOutcome::Ok | HookCommandOutcome::Blocked => Ok(HookDecisionObject {
            decision: Some(accepted.decision),
            reason: accepted.reason.clone(),
            context: accepted.context.clone(),
            note: accepted.note.clone(),
        }),
    }
}
