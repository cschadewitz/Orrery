//! Every observe event in the catalogue is mapped from a recorded record to exactly one expected
//! lifecycle event, and every event the mappers make is a valid version 1 lifecycle event: what
//! packages/engine/test/lifecycle-mapping-1932.test.ts checks, against what the TypeScript answers
//! (`rust/vectors/lifecycle/mapping`).

use std::cell::RefCell;
use std::collections::BTreeSet;

use orrery_base::{Json, OrreryError, json};
use orrery_core::hooks::{HookEventName, is_hook_gate_event};
use orrery_hooks::lifecycle::*;
use orrery_js::json::from_value;
use orrery_vectors::{Answer, load};

thread_local! {
    static COVERED: RefCell<BTreeSet<HookEventName>> = RefCell::default();
}

/// What a record yields, and which of it the bus would publish.
fn shown(events: Vec<LifecycleEvent>) -> Json {
    events
        .into_iter()
        .map(|event| {
            COVERED.with_borrow_mut(|covered| covered.insert(event.name));
            json!({ "event": event.to_json(), "published": check_lifecycle_event(event).is_some() })
        })
        .collect()
}

fn answer(result: Result<Json, OrreryError>) -> Answer {
    match result {
        Ok(value) => Answer::json(&value),
        Err(error) => Answer::error(None, error.message(), None),
    }
}

fn runs() {
    load("lifecycle/mapping.run").check(|case| {
        let input: Json = case.input();
        let mut fold = RunLifecycleFold::new(input["runId"].as_str().unwrap());
        answer(
            input["records"]
                .as_array()
                .unwrap()
                .iter()
                .map(|record| Ok(shown(map_run_event(&mut fold, &from_value(record.clone()).unwrap())?)))
                .collect(),
        )
    });
}

fn plans() {
    load("lifecycle/mapping.plan").check(|case| Answer::json(&shown(map_plan_event(&case.input()))));
}

fn memories() {
    load("lifecycle/mapping.memory").check(|case| {
        let mut fold = MemoryLifecycleFold::new("ws");
        answer(
            case.input::<Vec<Json>>()
                .into_iter()
                .map(|record| Ok(shown(map_memory_event(&mut fold, &from_value(record).unwrap())?)))
                .collect(),
        )
    });
}

fn daemons() {
    load("lifecycle/mapping.daemon").check(|case| {
        let input: Json = case.input();
        let text = |key: &str| input[key].as_str().map(str::to_owned);
        let at = text("at").unwrap();
        let record = match input["type"].as_str().unwrap() {
            "daemon.started" => DaemonLifecycleRecord::DaemonStarted { at },
            "daemon.stopping" => DaemonLifecycleRecord::DaemonStopping { at },
            "config.applied" => DaemonLifecycleRecord::ConfigApplied {
                at,
                generation_id: text("generationId").unwrap(),
                revision: text("revision").unwrap(),
            },
            _ => DaemonLifecycleRecord::RemoteChanged {
                at,
                run_id: text("runId"),
                step_run_id: text("stepRunId"),
                remote_id: text("remoteId").unwrap(),
                state: text("state").unwrap(),
                reason_code: text("reasonCode"),
            },
        };
        Answer::json(&shown(map_daemon_record(&record)))
    });
}

#[test]
fn every_observe_event_is_mapped_as_the_typescript_maps_it() {
    runs();
    plans();
    memories();
    daemons();
    let observed: BTreeSet<_> = HookEventName::ALL
        .iter()
        .copied()
        .filter(|name| !is_hook_gate_event(*name))
        .collect();
    assert_eq!(COVERED.take(), observed);
}

#[test]
fn a_text_is_cut_to_the_run_logs_bound_and_keeps_its_length() {
    assert_eq!(
        hook_text(&"t".repeat(5_000)),
        json!({ "text": "t".repeat(2_000), "length": 5_000 })
    );
}
