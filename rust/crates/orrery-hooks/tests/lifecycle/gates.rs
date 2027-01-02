//! A gate may only make a decision stricter. A weaker, invalid, thrown or late answer is refused,
//! recorded as a gate failure and counts as the event's failure decision. A failure is recorded by a
//! fixed code and message, never by what the gate threw or wrote, and a gate's reason is kept only
//! when it opted in. Also `api.lifecycle`'s registration rules:
//! packages/engine/test/lifecycle-gates-1932.test.ts.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AbortController, AbortSignal, Json, JsonObject, OrreryError, Result, json};
use orrery_core::hooks::{HOOK_LIMITS, HookDecisionValue, HookEventName};
use orrery_hooks::lifecycle::*;
use orrery_testkit::{local, local_paused};

use crate::fixtures::{RUN, STEP, at};

use HookDecisionValue::{Ask, Block, Continue, Deny, Fail, Retry};

fn object(value: Json) -> JsonObject {
    match value {
        Json::Object(object) => object,
        other => panic!("{other}"),
    }
}

fn event(name: HookEventName, payload: Json) -> RawLifecycleEvent {
    gate_event(name, &at(0), LifecycleEventIds::step(RUN, STEP), object(payload))
}

fn tool_pre() -> RawLifecycleEvent {
    event(
        HookEventName::ToolPre,
        json!({
            "tool": "Bash", "kind": "execute", "title": { "text": "psql", "length": 4 }, "paths": [],
            "decision": "allow", "basis": "rule",
        }),
    )
}

fn step_pre() -> RawLifecycleEvent {
    event(HookEventName::StepPre, json!({ "inputArtifactIds": [] }))
}

fn permission_request() -> RawLifecycleEvent {
    event(
        HookEventName::PermissionRequest,
        json!({
            "tool": "Bash", "title": { "text": "psql", "length": 4 }, "paths": [], "basis": "default",
            "options": [{ "id": "allow-once", "label": "Allow once" }],
        }),
    )
}

type Answers = Box<dyn Fn(HookDecisionValue) -> Result<Option<Json>>>;

/// Answers at once, or never when it has no answer to give.
struct Answering {
    id: &'static str,
    retain_reason: bool,
    answer: Option<Answers>,
    asked: Rc<RefCell<Vec<AbortSignal>>>,
}

impl Answering {
    async fn answer(&self, current: HookDecisionValue, signal: AbortSignal) -> Result<Option<Json>> {
        self.asked.borrow_mut().push(signal);
        match &self.answer {
            Some(answer) => answer(current),
            None => std::future::pending().await,
        }
    }
}

#[async_trait(?Send)]
impl Gate for Answering {
    fn id(&self) -> &str {
        self.id
    }

    fn retain_reason(&self) -> bool {
        self.retain_reason
    }

    async fn gate(
        &self,
        _: RawLifecycleEvent,
        current: HookDecisionValue,
        signal: AbortSignal,
    ) -> Result<Option<Json>> {
        self.answer(current, signal).await
    }
}

#[async_trait(?Send)]
impl PluginGate for Answering {
    async fn gate(
        &self,
        _: RawLifecycleEvent,
        current: HookDecisionValue,
        signal: AbortSignal,
    ) -> Result<Option<Json>> {
        self.answer(current, signal).await
    }
}

fn gate_with(id: &'static str, answer: impl Fn(HookDecisionValue) -> Result<Option<Json>> + 'static) -> Answering {
    Answering {
        id,
        retain_reason: false,
        answer: Some(Box::new(answer)),
        asked: Rc::default(),
    }
}

fn gate(id: &'static str, answer: Json) -> Answering {
    gate_with(id, move |_| Ok(Some(answer.clone())))
}

fn retaining(gate: Answering) -> Answering {
    Answering {
        retain_reason: true,
        ..gate
    }
}

fn hung(id: &'static str) -> Answering {
    Answering {
        id,
        retain_reason: false,
        answer: None,
        asked: Rc::default(),
    }
}

/// A harmless synthetic canary standing in for a secret a gate might throw or write. Its tail has
/// i/l/o/u, which no ULID or hex id holds, so finding any six characters of it is a disclosure.
const CANARY: &str = "SYNTHETIC-CANARY-GATE-q4uL8iO2lX7uK3oW";

fn leaks(value: &impl std::fmt::Debug) -> bool {
    let text = format!("{value:?}").to_lowercase();
    let tail = CANARY.rsplit('-').next().unwrap().to_lowercase();
    (0..tail.len() - 5).any(|at| text.contains(&tail[at..at + 6]))
}

async fn asked(
    event: RawLifecycleEvent,
    current: HookDecisionValue,
    gates: Vec<Answering>,
    timeout_ms: u64,
) -> Result<GateVerdict> {
    let told = Rc::new(RefCell::new(Vec::new()));
    let options = RunGatesOptions {
        timeout_ms,
        signal: None,
        failed: Some({
            let told = told.clone();
            Rc::new(move |failure: &GateFailure| told.borrow_mut().push(failure.clone()))
        }),
    };
    let gates: Vec<Rc<dyn Gate>> = gates.into_iter().map(|gate| Rc::new(gate) as Rc<dyn Gate>).collect();
    let verdict = run_gates(event, current, &gates, &options).await?;
    // Whoever is told of failures hears of each one the verdict holds.
    assert_eq!(*told.borrow(), verdict.failures);
    Ok(verdict)
}

async fn verdict(event: RawLifecycleEvent, current: HookDecisionValue, gates: Vec<Answering>) -> GateVerdict {
    asked(event, current, gates, 1_000).await.unwrap()
}

fn failed_by(gate_id: &str, reason: GateFailureReason) -> Option<GateDecidedBy> {
    Some(GateDecidedBy {
        gate_id: gate_id.to_owned(),
        failed: true,
        failure: Some(reason.code().to_owned()),
        reason: None,
    })
}

fn decided_by(gate_id: &str, reason: Option<&str>) -> Option<GateDecidedBy> {
    Some(GateDecidedBy {
        gate_id: gate_id.to_owned(),
        failed: false,
        failure: None,
        reason: reason.map(str::to_owned),
    })
}

#[test]
fn a_weaker_decision_is_refused_and_recorded_as_a_gate_failure() {
    local(async {
        let gates = vec![gate("loosen", json!({ "decision": "continue" }))];
        let verdict = verdict(tool_pre(), Ask, gates).await;
        // A failed tool.pre gate counts as deny: the weaker answer made things stricter, never looser.
        assert_eq!(verdict.decision, Deny);
        assert_eq!(
            verdict.failures,
            [GateFailure {
                gate_id: "loosen".to_owned(),
                event: HookEventName::ToolPre,
                run_id: Some(RUN.to_owned()),
                step_run_id: Some(STEP.to_owned()),
                reason: GateFailureReason::Weaker,
                code: "HOOK_GATE_WEAKER",
                message: "answered continue, weaker than ask".to_owned(),
                counted: Deny,
            }]
        );
        assert_eq!(verdict.decided_by, failed_by("loosen", GateFailureReason::Weaker));
        assert!(verdict.answers.is_empty());
    });
}

#[test]
fn stricter_answers_are_taken_in_turn_and_no_gate_is_asked_past_the_strongest() {
    local(async {
        let late = gate("late", json!({}));
        let asked = late.asked.clone();
        let gates = vec![
            gate("ask", json!({ "decision": "ask" })),
            gate_with("same", |current| Ok(Some(json!({ "decision": current.as_str() })))),
            retaining(gate(
                "deny",
                json!({ "decision": "deny", "reason": "production database" }),
            )),
            late,
        ];
        let verdict = verdict(tool_pre(), Continue, gates).await;
        assert_eq!(verdict.decision, Deny);
        assert_eq!(verdict.decided_by, decided_by("deny", Some("production database")));
        let answered: Vec<_> = verdict.answers.iter().map(|answer| answer.gate_id.as_str()).collect();
        assert_eq!(answered, ["ask", "same", "deny"]);
        assert!(verdict.failures.is_empty());
        assert!(asked.borrow().is_empty());
    });
}

#[test]
fn each_gate_is_told_the_decision_that_stands_so_far() {
    local(async {
        let seen = Rc::new(RefCell::new(Vec::new()));
        let recording = |id, answer: Option<Json>| {
            let seen = seen.clone();
            gate_with(id, move |current| {
                seen.borrow_mut().push(current);
                Ok(answer.clone())
            })
        };
        let gates = vec![recording("a", Some(json!({ "decision": "ask" }))), recording("b", None)];
        verdict(tool_pre(), Continue, gates).await;
        assert_eq!(*seen.borrow(), [Continue, Ask]);
    });
}

#[test]
fn a_gate_without_an_objection_leaves_the_decision() {
    local(async {
        for answer in [
            None,
            Some(Json::Null),
            Some(json!({})),
            Some(json!({ "reason": "fine" })),
        ] {
            let quiet = gate_with("quiet", move |_| Ok(answer.clone()));
            assert_eq!(verdict(tool_pre(), Ask, vec![quiet]).await.decision, Ask);
        }
        assert_eq!(verdict(step_pre(), Continue, vec![]).await.decision, Continue);
    });
}

#[test]
fn an_answer_its_event_does_not_take_is_refused() {
    local(async {
        for answer in [
            json!({ "decision": "allow" }),
            json!({ "decision": "deny" }),
            json!({ "note": "n" }),
            json!({ "verdict": "ok" }),
            json!("block"),
        ] {
            let verdict = verdict(step_pre(), Continue, vec![gate("bad", answer)]).await;
            assert_eq!(verdict.decision, Block);
            let failure = &verdict.failures[0];
            assert_eq!(failure.reason, GateFailureReason::Invalid);
            assert_eq!(failure.code, "HOOK_GATE_INVALID");
            assert_eq!(failure.message, "not a step.pre decision");
            assert_eq!(failure.counted, Block);
        }
    });
}

#[test]
fn a_gate_that_throws_counts_as_its_events_failure_decision() {
    let boom = || gate_with("boom", |_| Err(OrreryError::plain("no database")));
    local(async {
        let at_step = verdict(step_pre(), Continue, vec![boom()]).await;
        assert_eq!(at_step.decision, Block);
        assert_eq!(at_step.failures[0].code, "HOOK_GATE_THREW");
        assert_eq!(at_step.failures[0].message, "the gate threw");
        assert_eq!(at_step.failures[0].counted, Block);
        // At permission.request a failure leaves the ask to reach the person unchanged.
        let ask = verdict(permission_request(), Continue, vec![boom()]).await;
        assert_eq!(ask.decision, Continue);
        assert_eq!(ask.failures[0].reason, GateFailureReason::Threw);
        assert_eq!(ask.failures[0].counted, Continue);
    });
}

#[test]
fn a_gate_that_panics_counts_as_one_that_throws() {
    local(async {
        let gates = vec![gate_with("boom", |_| panic!("a gate's own bug"))];
        let verdict = verdict(step_pre(), Continue, gates).await;
        assert_eq!(verdict.decided_by, failed_by("boom", GateFailureReason::Threw));
    });
}

#[test]
fn a_gate_that_outlasts_its_timeout_has_failed_and_is_aborted() {
    local_paused(async {
        let hung = hung("hung");
        let signals = hung.asked.clone();
        let verdict = asked(step_pre(), Continue, vec![hung], 30_000).await.unwrap();
        assert_eq!(verdict.decision, Block);
        assert_eq!(verdict.failures[0].code, "HOOK_GATE_TIMEOUT");
        assert_eq!(verdict.failures[0].message, "no answer within 30000 ms");
        assert!(signals.borrow()[0].aborted());
    });
}

#[test]
fn a_failure_never_records_what_the_gate_threw_or_wrote() {
    local(async {
        let threw = gate_with("boom", |_| Err(OrreryError::plain(format!("token {CANARY}"))));
        let threw = verdict(step_pre(), Continue, vec![threw]).await;
        assert_eq!(threw.decided_by, failed_by("boom", GateFailureReason::Threw));
        assert!(!leaks(&threw));
        // An invalid answer: the schema's issues would quote the gate's own key, so they are not kept.
        let invalid = retaining(gate("bad", json!({ "decision": "block", CANARY: true })));
        let invalid = verdict(step_pre(), Continue, vec![invalid]).await;
        assert_eq!(invalid.decided_by, failed_by("bad", GateFailureReason::Invalid));
        assert!(!leaks(&invalid));
    });
}

#[test]
fn a_gates_reason_is_kept_only_when_it_opted_in_within_the_contracts_bound() {
    let reason = format!("frozen: {CANARY}");
    let blocking = || gate("freeze", json!({ "decision": "block", "reason": reason }));
    local(async {
        let dropped = verdict(step_pre(), Continue, vec![blocking()]).await;
        assert_eq!(dropped.decided_by, decided_by("freeze", None));
        let kept = verdict(step_pre(), Continue, vec![retaining(blocking())]).await;
        assert_eq!(kept.decided_by, decided_by("freeze", Some(&reason)));
        // The schema refuses a reason over the bound, so an over-long one fails the gate: no reason is kept.
        let long = json!({ "decision": "block", "reason": "r".repeat(HOOK_LIMITS.reason_chars + 1) });
        let long = verdict(step_pre(), Continue, vec![retaining(gate("long", long))]).await;
        assert_eq!(long.decided_by, failed_by("long", GateFailureReason::Invalid));
    });
}

#[test]
fn a_retained_reason_is_redacted_first_then_cut() {
    let redact = |text: &str| text.replace(CANARY, "[REDACTED]");
    assert_eq!(
        retained_gate_reason(&format!("frozen: {CANARY}"), &redact),
        "frozen: [REDACTED]"
    );
    // The canary straddles the bound: cutting first would keep its head, unredacted.
    let head = "r".repeat(HOOK_LIMITS.reason_chars - 10);
    let recorded = retained_gate_reason(&format!("{head}{CANARY}"), &redact);
    assert_eq!(recorded, format!("{head}[REDACTED]"));
    assert!(!leaks(&recorded));
}

#[test]
fn an_abandoned_decision_point_fails_with_the_reason() {
    local(async {
        let controller = AbortController::new();
        let options = RunGatesOptions {
            timeout_ms: 30_000,
            signal: Some(controller.signal()),
            failed: None,
        };
        let gates: Vec<Rc<dyn Gate>> = vec![Rc::new(hung("hung"))];
        let (verdict, ()) = tokio::join!(run_gates(step_pre(), Continue, &gates, &options), async {
            orrery_testkit::settle().await;
            controller.abort(OrreryError::plain("run cancelled"));
        });
        assert_eq!(verdict.unwrap_err().message(), "run cancelled");
    });
}

/// Pushes the outcome it was told of, fails, or never returns.
enum Observing {
    Seen(Rc<RefCell<Vec<String>>>),
    Failing,
    Hung,
}

#[async_trait(?Send)]
impl LifecycleObserver for Observing {
    async fn observe(&self, event: RawLifecycleEvent, _: AbortSignal) -> Result<()> {
        match self {
            Observing::Seen(seen) => {
                seen.borrow_mut()
                    .push(event.payload["outcome"].as_str().unwrap().to_owned());
                Ok(())
            }
            Observing::Failing => Err(OrreryError::plain(format!("observer broke: {CANARY}"))),
            Observing::Hung => std::future::pending().await,
        }
    }
}

fn no_objection() -> Rc<dyn PluginGate> {
    Rc::new(gate_with("quiet", |_| Ok(None)))
}

#[test]
fn observers_and_gates_register_at_their_own_events_only() {
    let registry = LifecycleRegistry::default();
    let on = |name: &str| {
        let refused = registry.on(name, Rc::new(Observing::Hung)).err().unwrap();
        refused.message().to_owned()
    };
    let gate = |name: &str| {
        let refused = registry.gate(name, no_objection(), PluginGateOptions::default());
        refused.err().unwrap().message().to_owned()
    };
    assert_eq!(
        on("step.pre"),
        "step.pre is a gate: register it with api.lifecycle.gate"
    );
    assert_eq!(
        gate("run.finished"),
        "run.finished is an observe event: register it with api.lifecycle.on"
    );
    assert!(on("peer.message.delivered").contains("reserved for another feature"));
    assert!(gate("coordinator.action.decided").contains("reserved"));
    for name in ["tool.pre", "permission.request"] {
        let refused = format!("a plugin's gate is not asked at {name}: configure a hook there (docs/hooks.md)");
        assert_eq!(gate(name), refused);
    }
    assert!(on("run.done").contains("not a hook event"));
    assert!(!registry.observing());
    assert!(!registry.gating());

    let options = PluginGateOptions {
        id: Some("mine".to_owned()),
        ..PluginGateOptions::default()
    };
    let stop = registry.gate("step.pre", no_objection(), options).unwrap();
    registry.on("run.finished", Rc::new(Observing::Hung)).unwrap();
    assert!(registry.has(HookEventName::StepPre));
    assert!(!registry.has(HookEventName::ToolPre));
    assert_eq!(registry.consumer().names(), Some(vec![HookEventName::RunFinished]));
    stop.stop();
    assert!(!registry.has(HookEventName::StepPre));
}

#[test]
fn registration_is_bounded_and_ends_when_bootstrap_seals_it() {
    let registry = LifecycleRegistry::default();
    let gate = |name: &str, id: Option<String>| {
        let options = PluginGateOptions {
            id,
            ..PluginGateOptions::default()
        };
        registry.gate(name, no_objection(), options).map(|_| ())
    };
    for _ in 0..8 {
        gate("step.pre", None).unwrap();
    }
    assert_eq!(
        gate("step.pre", None).unwrap_err().message(),
        "at most 8 plugin gates at step.pre"
    );
    for id in [String::new(), "g".repeat(HOOK_LIMITS.id_chars + 1)] {
        assert_eq!(
            gate("prompt.pre", Some(id)).unwrap_err().message(),
            "a gate's id is a non-empty string of at most 64 characters"
        );
    }
    registry.seal();
    let sealed = registry.on("run.finished", Rc::new(Observing::Hung)).err().unwrap();
    assert!(sealed.message().contains("only while the plugin is registering"));
}

#[test]
fn registered_gates_are_asked_and_their_failures_told() {
    local(async {
        let failures = Rc::new(RefCell::new(Vec::new()));
        let registry = LifecycleRegistry::new(LifecycleRegistryOptions {
            gate_failed: Some({
                let failures = failures.clone();
                Rc::new(move |failure: &GateFailure| failures.borrow_mut().push(failure.clone()))
            }),
            ..LifecycleRegistryOptions::default()
        });
        let named = |id: &str, retain_reason| PluginGateOptions {
            id: Some(id.to_owned()),
            retain_reason,
        };
        let loosen = Rc::new(gate("", json!({ "decision": "continue" })));
        registry
            .gate("step.completing", loosen, named("loosen", false))
            .unwrap();
        let payload = json!({ "artifacts": [], "followUpsLeft": 1 });
        let completing = event(HookEventName::StepCompleting, payload);
        let verdict = registry.decide(completing, Retry, None).await.unwrap();
        assert_eq!(verdict.decision, Fail);
        assert_eq!(failures.borrow()[0].gate_id, "loosen");
        assert_eq!(failures.borrow()[0].reason, GateFailureReason::Weaker);

        // A plugin gate's reason is kept only when it registered with retain_reason.
        for (retain_reason, reason) in [(false, None), (true, Some("why"))] {
            let registry = LifecycleRegistry::default();
            let block = Rc::new(gate("", json!({ "decision": "block", "reason": "why" })));
            registry.gate("step.pre", block, named("g", retain_reason)).unwrap();
            let verdict = registry.decide(step_pre(), Continue, None).await.unwrap();
            assert_eq!(verdict.decided_by, decided_by("g", reason));
        }
    });
}

#[test]
fn an_observer_that_throws_or_runs_out_is_reported_and_stops_nobody() {
    local_paused(async {
        let failures = Rc::new(RefCell::new(Vec::new()));
        let registry = LifecycleRegistry::new(LifecycleRegistryOptions {
            timeout_ms: Some(Rc::new(|_| 1_000)),
            observer_failed: Some({
                let failures = failures.clone();
                Rc::new(move |failure| failures.borrow_mut().push(failure))
            }),
            ..LifecycleRegistryOptions::default()
        });
        let seen = Rc::new(RefCell::new(Vec::new()));
        for observer in [Observing::Failing, Observing::Hung, Observing::Seen(seen.clone())] {
            registry.on("run.finished", Rc::new(observer)).unwrap();
        }
        let cursor = LifecycleCursor {
            source: LifecycleSourceKind::Run,
            key: RUN.to_owned(),
            seq: 9,
            index: 0,
        };
        let finished = lifecycle_event(
            HookEventName::RunFinished,
            &at(9),
            LifecycleEventIds::run(RUN),
            object(json!({ "status": "completed", "outcome": "success", "durationMs": 9_000 })),
        );
        let delivery = LifecycleDelivery {
            cursor: cursor.clone(),
            event: check_lifecycle_event(finished).unwrap(),
        };
        registry.consumer().deliver(delivery).await.unwrap();
        assert_eq!(*seen.borrow(), ["success"]);
        let failure = |reason, message: &str| ObserverFailure {
            event: HookEventName::RunFinished,
            cursor: cursor.clone(),
            reason,
            message: message.to_owned(),
        };
        assert_eq!(
            *failures.borrow(),
            [
                failure(ObserverFailureReason::Threw, "the observer threw"),
                failure(ObserverFailureReason::Timeout, "no return within 1000 ms"),
            ]
        );
    });
}
