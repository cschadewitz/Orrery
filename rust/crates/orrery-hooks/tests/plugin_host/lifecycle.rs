//! `register_lifecycle`: the plugins' observers and gates in the daemon's own registry.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_base::{AbortController, Json, json};
use orrery_core::hooks::{HookDecisionValue, HookEventName};
use orrery_hooks::lifecycle::*;
use orrery_hooks::plugin_host::registered::RegisteredLifecycle;
use orrery_hooks::plugin_host::{PluginHost, register_lifecycle};
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use HookDecisionValue::{Ask, Block, Continue, Deny};

use crate::support::{caught_up, plugins};

const AT: &str = "2026-12-10T21:00:00.000Z";

fn step_pre() -> RawLifecycleEvent {
    let Json::Object(payload) = json!({ "inputArtifactIds": [] }) else {
        unreachable!()
    };
    gate_event(
        HookEventName::StepPre,
        AT,
        LifecycleEventIds::step("run_1", "step_1"),
        payload,
    )
}

fn tool_pre() -> RawLifecycleEvent {
    let payload = json!({
        "tool": "Bash", "kind": "execute", "title": { "text": "psql", "length": 4 }, "paths": [],
        "decision": "allow", "basis": "rule",
    });
    let Json::Object(payload) = payload else { unreachable!() };
    gate_event(
        HookEventName::ToolPre,
        AT,
        LifecycleEventIds::step("run_1", "step_1"),
        payload,
    )
}

fn gate(registration: u64, event: &str) -> RegisteredLifecycle {
    RegisteredLifecycle::Gate {
        registration,
        event: event.to_owned(),
        id: Some(format!("gate-{registration}")),
        retain_reason: registration == 2,
    }
}

fn on(registration: u64, event: &str) -> RegisteredLifecycle {
    RegisteredLifecycle::On {
        registration,
        event: event.to_owned(),
    }
}

/// A registry with these registrations, whose time runs out after `timeout_ms`, and what failed in it.
struct Registered {
    registry: LifecycleRegistry,
    gates_failed: Rc<RefCell<Vec<GateFailure>>>,
    observers_failed: Rc<RefCell<Vec<ObserverFailure>>>,
}

fn register(host: &PluginHost, entries: &[RegisteredLifecycle], timeout_ms: u64) -> Registered {
    let (gates_failed, observers_failed) = (Rc::<RefCell<Vec<_>>>::default(), Rc::<RefCell<Vec<_>>>::default());
    let registry = LifecycleRegistry::new(LifecycleRegistryOptions {
        timeout_ms: Some(Rc::new(move |_| timeout_ms)),
        gate_failed: Some({
            let failed = gates_failed.clone();
            Rc::new(move |failure: &GateFailure| failed.borrow_mut().push(failure.clone()))
        }),
        observer_failed: Some({
            let failed = observers_failed.clone();
            Rc::new(move |failure| failed.borrow_mut().push(failure))
        }),
    });
    register_lifecycle(host, &registry, entries).unwrap();
    Registered {
        registry,
        gates_failed,
        observers_failed,
    }
}

fn finished() -> LifecycleDelivery {
    let Json::Object(payload) = json!({ "status": "completed", "outcome": "success", "durationMs": 9_000 }) else {
        unreachable!()
    };
    let event = lifecycle_event(HookEventName::RunFinished, AT, LifecycleEventIds::run("run_1"), payload);
    LifecycleDelivery {
        cursor: LifecycleCursor {
            source: LifecycleSourceKind::Run,
            key: "run_1".to_owned(),
            seq: 9,
            index: 0,
        },
        event: check_lifecycle_event(event).unwrap(),
    }
}

#[test]
fn gates_are_asked_in_order_with_the_event_and_the_decision_so_far() {
    local(async {
        let host = plugins(
            "{
                'lifecycle.gate': (params) => {
                    (globalThis.asked ??= []).push([params.registration, params.event.name, params.current]);
                    return [undefined, { decision: 'ask' }, { decision: 'deny', reason: 'frozen' }][params.registration];
                },
                asked: () => globalThis.asked,
            }",
        )
        .await;
        let entries = [gate(0, "tool.pre"), gate(1, "tool.pre"), gate(2, "tool.pre")];
        let Registered {
            registry, gates_failed, ..
        } = register(&host, &entries, 10_000);
        let verdict = registry.decide(tool_pre(), Continue, None).await.unwrap();
        assert_eq!(verdict.decision, Deny);
        let decided_by = verdict.decided_by.unwrap();
        assert_eq!(
            (&*decided_by.gate_id, decided_by.reason.as_deref()),
            ("gate-2", Some("frozen"))
        );
        assert!(gates_failed.borrow().is_empty());
        assert_eq!(
            host.call("asked", json!({}), None).await.unwrap(),
            Some(json!([
                [0, "tool.pre", "continue"],
                [1, "tool.pre", "continue"],
                [2, "tool.pre", "ask"]
            ]))
        );
        assert_eq!(
            registry.decide(step_pre(), Continue, None).await.unwrap().decision,
            Continue
        );
    });
}

/// How a gate that is the text of a JavaScript function `(params, id) => answer` fails.
async fn failure(gate_function: &str, timeout_ms: u64) -> (HookDecisionValue, GateFailure) {
    let host = plugins(&format!("{{ 'lifecycle.gate': {gate_function} }}")).await;
    let registered = register(&host, &[gate(1, "step.pre")], timeout_ms);
    let verdict = registered.registry.decide(step_pre(), Continue, None).await.unwrap();
    assert_eq!(*registered.gates_failed.borrow(), verdict.failures);
    (verdict.decision, verdict.failures[0].clone())
}

#[test]
fn a_gate_that_throws_or_answers_nonsense_counts_as_closed() {
    local(async {
        let (decision, failed) = failure("() => { throw new Error('no database') }", 10_000).await;
        assert_eq!((decision, failed.reason), (Block, GateFailureReason::Threw));
        assert_eq!((&*failed.gate_id, &*failed.message), ("gate-1", "the gate threw"));
        let (decision, failed) = failure("() => ({ decision: 'perhaps' })", 10_000).await;
        assert_eq!((decision, failed.reason), (Block, GateFailureReason::Invalid));
    });
}

#[test]
fn a_gate_that_runs_out_of_time_counts_as_closed_and_is_told() {
    local(async {
        let host = plugins(
            "{
                'lifecycle.gate': async (_params, id) => { globalThis.told = String(await cancellation(id)); },
                told: async () => { while (!globalThis.told) await new Promise((next) => setTimeout(next, 5)); return true; },
            }",
        )
        .await;
        let registered = register(&host, &[gate(1, "step.pre")], 50);
        let verdict = registered.registry.decide(step_pre(), Continue, None).await.unwrap();
        assert_eq!(
            (verdict.decision, verdict.failures[0].reason),
            (Block, GateFailureReason::Timeout)
        );
        assert_eq!(host.call("told", json!({}), None).await.unwrap(), Some(json!(true)));
    });
}

#[test]
fn a_host_that_dies_while_a_gate_is_asked_counts_as_closed_at_once() {
    local(async {
        let (decision, failed) = failure("() => process.exit(1)", 60_000).await;
        assert_eq!((decision, failed.reason), (Block, GateFailureReason::Threw));
        // And so does every gate after that.
        let host = plugins("{}").await;
        let registered = register(&host, &[gate(1, "step.pre")], 60_000);
        host.close().await;
        let verdict = registered.registry.decide(step_pre(), Continue, None).await.unwrap();
        assert_eq!(
            (verdict.decision, verdict.failures[0].reason),
            (Block, GateFailureReason::Threw)
        );
    });
}

#[test]
fn a_decision_that_is_abandoned_cancels_the_gate() {
    local(async {
        let host = plugins(
            "{
                'lifecycle.gate': async (_params, id) => { globalThis.reason = await cancellation(id); },
                reason: async () => { while (!globalThis.reason) await new Promise((next) => setTimeout(next, 5)); return globalThis.reason; },
            }",
        )
        .await;
        let registered = register(&host, &[gate(1, "step.pre")], 60_000);
        let stop = AbortController::new();
        let (verdict, ()) = tokio::join!(
            registered.registry.decide(step_pre(), Ask, Some(stop.signal())),
            async {
                orrery_testkit::settle().await;
                caught_up(&host).await;
                stop.abort("run cancelled");
            }
        );
        assert_eq!(verdict.unwrap_err().message(), "run cancelled");
        assert_eq!(
            host.call("reason", json!({}), None).await.unwrap(),
            Some(json!("run cancelled"))
        );
    });
}

#[test]
fn observers_hear_their_events_and_one_that_fails_stops_nobody() {
    local(async {
        let host = plugins(
            "{
                'lifecycle.observe': async ({ registration, event }, id) => {
                    if (registration === 1) throw new Error('observer broke');
                    if (registration === 2) return cancellation(id);
                    (globalThis.seen ??= []).push([registration, event.payload.outcome]);
                },
                seen: () => globalThis.seen,
            }",
        )
        .await;
        let entries = [1, 2, 3].map(|registration| on(registration, "run.finished"));
        let registered = register(&host, &entries, 500);
        assert_eq!(
            registered.registry.consumer().names(),
            Some(vec![HookEventName::RunFinished])
        );
        registered.registry.consumer().deliver(finished()).await.unwrap();
        assert_eq!(
            host.call("seen", json!({}), None).await.unwrap(),
            Some(json!([[3, "success"]]))
        );
        let failed = registered.observers_failed.borrow();
        let reasons: Vec<_> = failed.iter().map(|failure| failure.reason).collect();
        assert_eq!(reasons, [ObserverFailureReason::Threw, ObserverFailureReason::Timeout]);
    });
}

#[test]
fn a_registration_the_plugin_stops_is_asked_no_more() {
    local(async {
        let host = plugins(
            "{
                'lifecycle.gate': ({ registration }) => (registration === 1 ? { decision: 'block' } : undefined),
                stop: ({ registration }) => notify('lifecycle.stop', { registration }),
            }",
        )
        .await;
        let entries = [gate(1, "step.pre"), gate(3, "step.pre"), on(4, "run.finished")];
        let Registered { registry, .. } = register(&host, &entries, 10_000);
        assert_eq!(
            registry.decide(step_pre(), Continue, None).await.unwrap().decision,
            Block
        );
        // The second time, and for one that never was, there is nothing to stop.
        for registration in [1, 1, 9] {
            host.call("stop", json!({ "registration": registration }), None)
                .await
                .unwrap();
        }
        assert!(registry.has(HookEventName::StepPre) && registry.observing());
        let verdict = registry.decide(step_pre(), Continue, None).await.unwrap();
        assert_eq!((verdict.decision, verdict.failures.len()), (Continue, 0));
        for registration in [3, 4] {
            host.call("stop", json!({ "registration": registration }), None)
                .await
                .unwrap();
        }
        assert!(!registry.gating() && !registry.observing());
    });
}

#[test]
fn a_registration_the_daemon_does_not_know_is_refused() {
    local(async {
        let host = plugins("{}").await;
        let registry = LifecycleRegistry::default();
        let error = register_lifecycle(&host, &registry, &[on(1, "step.pre")]).unwrap_err();
        assert_eq!(
            error.message(),
            "step.pre is a gate: register it with api.lifecycle.gate"
        );
    });
}
