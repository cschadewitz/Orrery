//! `hooks-acceptance-gates.test.ts` (#1948, H17): gates never widen (H8-H10), exhaustively. Every gate
//! event, from every decision it can already hold, asked of a hook that answers every decision value
//! there is (other events' values included) or fails in every way a hook can fail. Synthetic hooks and
//! a stub runner stand in for programs.
//!
//! Expected, for every combination:
//! - the decision is one its event takes, never weaker than the one it held;
//! - a verified answer the event takes is joined with what it held (`strictest`);
//! - anything else counts as the event's failure decision (fail closed), or `continue` with
//!   `onFailure: continue`; `tool.pre` always denies and `permission.request` always leaves the ask to
//!   the person (it never answers it);
//! - a recorded failure is one of the fixed codes, and nothing the hook wrote is in it.
//!
//! The TypeScript also has the runner answer `allow`, which no event takes. Here a runner cannot: it is
//! no `HookDecisionValue`. That a program's `allow` is refused is in tests/hook_runner/red_team.rs.

use std::rc::Rc;

use orrery_base::{Json, OrreryError, Result, json};
use orrery_contracts::agents::tool_hooks::{PermissionRequestDecision, ToolHookDecision, ToolPreDecision};
use orrery_core::hooks::{HookDecisionValue as Decision, hook_decision_order, hook_failure_decision, strictest};
use orrery_hooks::hook_runner::{
    HookCommandFailure as Failure, HookCommandOutcome as Outcome, HookCommandResult, HookCompletion,
};
use orrery_hooks::lifecycle::{GateVerdict, LifecycleEventIds, RawLifecycleEvent};
use orrery_model::HookEventName as Event;
use orrery_store::HookUntrustedReason;
use orrery_testkit::local;

use crate::gates::{Gates, Kind, RUN, STEP, event, gates_with};
use crate::support::*;
use crate::tool_gate::{Gate, try_gate};

/// Synthetic: no real credential.
const CANARY: &str = "SYNTHETIC-CANARY-1948-gates-q7uL2iO9lX4u";

/// A hook's verified answer of `decision`, whatever the event takes.
fn answered(decision: Decision) -> HookCommandResult {
    let (outcome, exit_code) = match decision {
        Decision::Continue => (Outcome::Ok, 0),
        _ => (Outcome::Blocked, 2),
    };
    HookCommandResult {
        exit_code: Some(exit_code),
        reason: Some(format!("because {CANARY}")),
        ..decided(outcome, decision)
    }
}

/// What a hook does: how its run ends, and whether it is trusted.
#[derive(Clone)]
struct Behaves {
    name: &'static str,
    run: std::result::Result<HookCommandResult, &'static str>,
    trusted: bool,
}

impl Behaves {
    fn answering(decision: Decision) -> Self {
        Behaves {
            name: decision.as_str(),
            run: Ok(answered(decision)),
            trusted: true,
        }
    }

    fn end(&self) -> Result<HookCommandResult> {
        self.run.clone().map_err(OrreryError::plain)
    }
}

/// Every way a hook can fail to give a counted answer.
fn failures() -> Vec<Behaves> {
    let ends = |completion| HookCommandResult {
        completion,
        ..verified()
    };
    let failed = |outcome, failure| failed_with(outcome, Decision::Continue, failure);
    let run = |name, run| Behaves {
        name,
        run,
        trusted: true,
    };
    vec![
        run("an observed end saying continue", Ok(ends(HookCompletion::Observed))),
        run("an unknown end", Ok(ends(HookCompletion::Unknown))),
        run("not started", Ok(not_started(Failure::Spawn, CANARY))),
        run("exit 1", Ok(failed(Outcome::Failed, Failure::ExitCode))),
        run("a timeout", Ok(failed(Outcome::Timeout, Failure::Timeout))),
        run("invalid stdout", Ok(failed(Outcome::Failed, Failure::StdoutInvalid))),
        run("a runner that fails", Err(CANARY)),
        Behaves {
            name: "an untrusted hook",
            run: Ok(verified()),
            trusted: false,
        },
    ]
}

/// The gates that own `asked`, over the one hook `g`, which `behaves` as said.
fn decider(asked: &RawLifecycleEvent, on_failure: Option<&str>, behaves: &Behaves) -> Gates {
    let mut definition = json!({ "event": asked.name.as_str() });
    if let Some(on_failure) = on_failure {
        definition["onFailure"] = json!(on_failure);
    }
    let kind = match asked.name {
        Event::StepCompleting | Event::MemoryAdmitting => Kind::Completion,
        _ => Kind::Admission,
    };
    gates_with(kind, vec![hook("g", definition)], |options| {
        options.grace_ms = 50;
        let end = behaves.clone();
        options.setup.runner = Some(Runner::new().trying(move |_, _| end.end()));
        if !behaves.trusted {
            options.setup.trust = Rc::new(DistrustAll(HookUntrustedReason::DefinitionChanged));
        }
    })
}

fn decided_events() -> [RawLifecycleEvent; 5] {
    let text = || json!({ "length": 2, "digest": sha("hi"), "text": "hi" });
    let step = || LifecycleEventIds::step(RUN, STEP);
    [
        event(
            Event::RunAdmit,
            LifecycleEventIds::run(RUN),
            json!({ "inputNames": [], "origin": "local" }),
        ),
        event(Event::StepPre, step(), json!({ "inputArtifactIds": [] })),
        event(Event::PromptPre, step(), json!({ "followUp": 0, "prompt": text() })),
        event(
            Event::StepCompleting,
            step(),
            json!({ "artifacts": [{ "id": "art_1", "kind": "note", "size": 1 }], "followUpsLeft": 1 }),
        ),
        event(
            Event::MemoryAdmitting,
            LifecycleEventIds::none(),
            json!({
                "noteId": "mem_1",
                "kind": "convention",
                "owner": "user",
                "place": "repo",
                "level": "L1",
                "text": text(),
            }),
        ),
    ]
}

/// What a decision point records (`decided_by`, `failures`, the failure reports) is fixed vocabulary,
/// never what the hook wrote: a reason is kept only for a gate that opted in, and none does here.
/// (`answers` is the decision point's raw input, in process only and never recorded.)
fn records_fixed_vocabulary_only(verdict: &GateVerdict, gates: &Gates) {
    let recorded = format!("{:?}", (&verdict.decided_by, &verdict.failures, &gates.failed));
    assert!(!recorded.contains(CANARY), "{recorded}");
    let fixed = [
        "HOOK_GATE_THREW",
        "HOOK_GATE_TIMEOUT",
        "HOOK_GATE_INVALID",
        "HOOK_GATE_WEAKER",
    ];
    assert!(verdict.failures.iter().all(|failure| fixed.contains(&failure.code)));
    let failure = verdict.decided_by.as_ref().and_then(|by| by.failure.as_deref());
    assert!(failure.is_none_or(|code| fixed.contains(&code)));
}

#[test]
fn a_gate_that_holds_a_decision_is_never_loosened_by_a_verified_answer() {
    local(async {
        for asked in decided_events() {
            let name = asked.name;
            let order = hook_decision_order(name);
            let rank = |decision| order.iter().position(|&value| value == decision).unwrap();
            for &current in order {
                for &answer in Decision::ALL {
                    let gates = decider(&asked, None, &Behaves::answering(answer));
                    let verdict = gates.decide(&asked, current).await;
                    let case = format!("{name} holding {current}, a verified {answer}");
                    assert!(rank(verdict.decision) >= rank(current), "{case}");
                    let counted = if order.contains(&answer) {
                        answer
                    } else {
                        hook_failure_decision(name, None)
                    };
                    assert_eq!(verdict.decision, strictest(name, [current, counted]).unwrap(), "{case}");
                    records_fixed_vocabulary_only(&verdict, &gates);
                }
            }
        }
    });
}

#[test]
fn a_gate_whose_hook_fails_is_closed_and_keeps_what_it_held_only_with_on_failure_continue() {
    local(async {
        for asked in decided_events() {
            let name = asked.name;
            for &current in hook_decision_order(name) {
                for failure in failures() {
                    let case = format!("{name} holding {current}, {}", failure.name);
                    let closed = decider(&asked, None, &failure);
                    let verdict = closed.decide(&asked, current).await;
                    let counted = hook_failure_decision(name, None);
                    assert_eq!(verdict.decision, strictest(name, [current, counted]).unwrap(), "{case}");
                    records_fixed_vocabulary_only(&verdict, &closed);

                    // onFailure: continue may keep what was held; it never lowers it.
                    let open = decider(&asked, Some("continue"), &failure);
                    assert_eq!(open.decide(&asked, current).await.decision, current, "{case}");
                }
            }
        }
    });
}

/// A session's gate over the one hook `g` at `event`, which `behaves` as said.
fn tool_gate(event: &str, behaves: &Behaves) -> Gate {
    let (hooks, end) = (vec![hook("g", json!({ "event": event }))], behaves.clone());
    let change = |options: &mut orrery_hooks::hooks::HookToolGateOptions| {
        if !behaves.trusted {
            options.setup.trust = Rc::new(DistrustAll(HookUntrustedReason::DefinitionChanged));
        }
    };
    try_gate(Fixture::new(), hooks, move |_| end.end(), change).unwrap()
}

fn recorded(gate: &Gate) -> String {
    let ran = gate.ran.borrow();
    Json::Array(ran.clone()).to_string()
}

#[test]
fn tool_pre_takes_the_hooks_own_decisions_and_denies_for_any_other() {
    local(async {
        for held in [ToolPreDecision::Allow, ToolPreDecision::Ask] {
            for &answer in Decision::ALL {
                let gate = tool_gate("tool.pre", &Behaves::answering(answer));
                let verdict = gate.tool_pre_of(held).await;
                let expected = match answer {
                    Decision::Continue => ToolHookDecision::Continue,
                    Decision::Ask => ToolHookDecision::Ask,
                    _ => ToolHookDecision::Deny,
                };
                assert_eq!(verdict.decision, expected, "{held:?}, a verified {answer}");
                assert!(!format!("{verdict:?} {}", recorded(&gate)).contains(CANARY));
            }
        }
    });
}

#[test]
fn tool_pre_denies_when_its_hook_fails() {
    local(async {
        for failure in failures() {
            let gate = tool_gate("tool.pre", &failure);
            let verdict = gate.tool_pre_of(ToolPreDecision::Allow).await;
            assert_eq!(verdict.decision, ToolHookDecision::Deny, "{}", failure.name);
            assert!(!recorded(&gate).contains(CANARY), "{}", failure.name);
        }
    });
}

#[test]
fn permission_request_never_answers_the_ask_but_to_deny_it() {
    local(async {
        for &answer in Decision::ALL {
            let gate = tool_gate("permission.request", &Behaves::answering(answer));
            let expected = match answer {
                Decision::Deny => PermissionRequestDecision::Deny,
                _ => PermissionRequestDecision::Continue,
            };
            assert_eq!(gate.asked().await.decision, expected, "a verified {answer}");
        }
    });
}

#[test]
fn an_ask_whose_hook_fails_reaches_the_person_unchanged() {
    local(async {
        for failure in failures() {
            let gate = tool_gate("permission.request", &failure);
            let decision = gate.asked().await.decision;
            assert_eq!(decision, PermissionRequestDecision::Continue, "{}", failure.name);
        }
    });
}
