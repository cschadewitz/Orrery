//! `hooks-ran-1938.test.ts` (protocol 2.131), the parts a daemon reaches: the dispatcher tells its
//! `ran` listener of each delivery it ends, once, in ids and fixed codes; `hook.ran` is not a
//! lifecycle event, so a hook never runs for a hook; and the bus carries an `agent.permission` rule's
//! `hooks` into `permission.decided`. The daemon appends no `hook.ran` for an observe delivery, so
//! `hookRanEvent` (ran.ts) is not here.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_base::{Json, json};
use orrery_core::hooks::HookHandlerKind;
use orrery_hooks::hooks::HookRan;
use orrery_hooks::lifecycle::{LifecycleEvent, RunLifecycleFold, map_run_event};
use orrery_js::json::from_value;
use orrery_model::HookEventName as Event;
use orrery_store::{HookAttemptOutcome, HookAttemptOutcomeCompletion};
use orrery_testkit::local;

use crate::fixtures::{RUN, STEP, run_log};
use crate::harness::*;
use crate::support::*;

#[test]
fn each_ended_delivery_is_told_once_with_its_handler_in_ids_and_codes_only() {
    local(async {
        let fixture = Fixture::new();
        let hooks = vec![
            hook("notify", json!({ "event": "run.started" })),
            hook(
                "webhook",
                json!({ "event": "run.started", "http": { "url": "https://h.example.test/x" } }),
            ),
        ];
        let runner = Runner::new().answering(|_, _| {
            let mut result = observed();
            result.stderr = format!("stderr {CANARY}");
            result.duration_ms = 7;
            result
        });
        let told: Rc<RefCell<Vec<HookRan>>> = Rc::default();
        let listener = told.clone();
        let harness = Setup::new(&fixture, hooks, runner)
            .with(|options| options.ran = Some(Rc::new(move |ran| listener.borrow_mut().push(ran))))
            .build()
            .await;
        harness.accept_all().await;
        harness.dispatcher.settled().await;

        {
            let told = told.borrow();
            let seen: Vec<_> = told
                .iter()
                .map(|ran| (ran.delivery.hook.r#ref.as_str(), ran.handler, end(&ran.delivery)))
                .collect();
            assert_eq!(
                seen,
                [
                    (
                        "daemon/webhook",
                        Some(HookHandlerKind::Http),
                        ("skipped", Some("handler-unavailable"), 0)
                    ),
                    (
                        "daemon/notify",
                        Some(HookHandlerKind::Command),
                        ("failed", Some("completion-unverified"), 1)
                    ),
                ]
            );
            for ran in told.iter() {
                assert_eq!(ran.delivery.run_id.as_deref(), Some(RUN));
                assert_eq!(ran.delivery.event, Event::RunStarted);
            }
            assert_eq!(
                told[1].delivery.outcome,
                Some(HookAttemptOutcome {
                    completion: Some(HookAttemptOutcomeCompletion::Observed),
                    assurance: None,
                    exit_code: Some(Some(0)),
                    duration_ms: Some(7),
                    http_status: None,
                })
            );
            assert!(!format!("{told:?}").contains(CANARY));
        }

        // Seeing the events again finds them final in the journal: nothing is told twice.
        harness.accept_all().await;
        harness.dispatcher.settled().await;
        assert_eq!(told.borrow().len(), 2);
        harness.dispatcher.close().await;
    });
}

/// What the bus makes of a run's log that says `record` after the run was created.
fn mapped(record: Option<Json>) -> Vec<LifecycleEvent> {
    let created = json!({
        "type": "run.created",
        "payload": {
            "workflowId": "ai-sdlc",
            "workflowVersion": "3",
            "workspace": { "hostId": "local", "cwd": "/w" },
            "vars": {},
        },
    });
    let bodies: Vec<Json> = [created].into_iter().chain(record).collect();
    let mut fold = RunLifecycleFold::new(RUN);
    let records = run_log(RUN, &bodies).into_iter();
    records
        .flat_map(|record| map_run_event(&mut fold, &from_value(record).unwrap()).unwrap())
        .collect()
}

#[test]
fn a_permission_carries_the_hooks_that_made_it_stricter_ids_and_decisions_only() {
    let hooks = json!([{ "hookRef": "daemon/guard", "hookId": "guard", "decision": "ask" }]);
    let events = mapped(Some(json!({
        "type": "agent.permission",
        "payload": {
            "stepRunId": STEP,
            "sessionId": "sess_1",
            "toolCallId": "call-1",
            "title": "Run tests",
            "decision": "ask",
            "rule": { "basis": "rule", "layer": "config", "index": 0, "hooks": hooks },
        },
    })));
    let decided = events
        .iter()
        .find(|event| event.name == Event::PermissionDecided)
        .unwrap();
    assert_eq!(decided.payload["decision"], "ask");
    let told: Vec<_> = decided.payload["hooks"].as_array().unwrap().iter().collect();
    assert_eq!(told.len(), 1);
    assert_eq!(
        (&told[0]["hookId"], &told[0]["decision"]),
        (&json!("guard"), &json!("ask"))
    );
}

#[test]
fn a_hooks_own_record_is_no_lifecycle_event_so_no_hook_runs_for_a_hook() {
    let events = mapped(Some(json!({
        "type": "hook.ran",
        "payload": {
            "hookRef": "daemon/notify",
            "hookId": "notify",
            "event": "run.created",
            "deliveryId": "hd_01JFZ0000000000000000000AB",
            "outcome": "ok",
            "attempts": 1,
        },
    })));
    assert_eq!(events, mapped(None));
}
