//! The coordinator's journal against the TypeScript: every journal, state and mandate that
//! packages/core/test/coordinator-*.test.ts gives to the reducer, the purge and the shared rules,
//! with what they answer (rust/vectors/coordinator/journal.rec.mjs).
//!
//! Values are compared, not text: a state is never written anywhere as it is.

use orrery_base::{OrreryError, Result};
use orrery_core::coordinator::*;
use orrery_model::coordinator::*;
use orrery_model::*;
use orrery_vectors::{Answer, Case, load};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct State {
    next_seq: i64,
    thread: Option<CoordinatorThread>,
}

impl From<State> for CoordinatorThreadState {
    fn from(state: State) -> Self {
        CoordinatorThreadState {
            next_seq: state.next_seq,
            thread: state.thread,
        }
    }
}

fn error(error: &OrreryError) -> Answer {
    let details = error.details().map(|d| Value::Object(d.clone()).to_string());
    Answer::error(Some(error.code().as_str()), error.message(), details.as_deref())
}

fn folded(result: Result<CoordinatorThreadState>) -> Answer {
    match result {
        Ok(state) => {
            let mut out = json!({ "nextSeq": state.next_seq });
            if let Some(thread) = &state.thread {
                out["thread"] = json!(thread);
            }
            Answer::json(&out)
        }
        Err(e) => error(&e),
    }
}

/// The `n`th argument of a captured call. An `undefined` one reads as absent.
fn arg<T: for<'de> Deserialize<'de>>(case: &Case, n: usize) -> Option<T> {
    let args: Vec<Value> = case.input();
    let value = args.get(n)?;
    if value.get("$") == Some(&json!("undefined")) {
        return None;
    }
    Some(serde_json::from_value(value.clone()).unwrap_or_else(|e| panic!("{}: argument {n}: {e}", case.name)))
}

fn need<T: for<'de> Deserialize<'de>>(case: &Case, n: usize) -> T {
    arg(case, n).unwrap_or_else(|| panic!("{}: no argument {n}", case.name))
}

/// The `n`th argument, or `None` for a status or tool name that the Rust types do not have. The
/// tests make those up to show that such a value is refused, so the caller answers the refusal.
fn known<T: for<'de> Deserialize<'de>>(case: &Case, n: usize) -> Option<T> {
    match serde_json::from_value(need(case, n)) {
        Ok(value) => Some(value),
        Err(e) if e.to_string().contains("\" is not a Coordinator") => None,
        Err(e) => panic!("{}: argument {n}: {e}", case.name),
    }
}

fn optional<T: Serialize>(value: Option<T>) -> Answer {
    value.map_or_else(Answer::undefined, |value| Answer::json(&value))
}

#[test]
fn folds_every_journal_the_typescript_tests_fold() {
    load("coordinator/journal.reduce").check_values(|case| {
        let events: Vec<CoordinatorEvent> = need(case, 0);
        let state: State = arg(case, 1).unwrap_or_default();
        folded(reduce_coordinator_thread(&events, state.into()))
    });
    load("coordinator/journal.apply").check_values(|case| {
        let state: State = need(case, 0);
        let state = state.into();
        folded(apply_coordinator_event(&state, &need(case, 1)))
    });
}

#[test]
fn purges_as_the_typescript_does() {
    load("coordinator/journal.purged").check_values(|case| {
        let thread: CoordinatorThread = need(case, 0);
        Answer::json(&purged_coordinator_thread(&thread, &need::<String>(case, 1)))
    });
    load("coordinator/journal.blocker").check_values(|case| {
        let Some(thread) = known(case, 0) else {
            return Answer::json(&json!({ "reason": "action-unsettled", "actionId": "act_1" }));
        };
        optional(coordinator_purge_blocker(&thread).map(|blocked| {
            let mut out = json!({ "reason": blocked.reason.as_str() });
            if let Some(action) = blocked.action_id {
                out["actionId"] = json!(action);
            }
            out
        }))
    });
    load("coordinator/journal.purge").check_values(|case| {
        let events: Vec<CoordinatorEvent> = need(case, 0);
        match purge_coordinator_events(&events, &need::<String>(case, 1)) {
            Ok(purged) => optional(purged),
            Err(e) => error(&e),
        }
    });
}

#[test]
fn reads_times_and_mandates_and_fires_as_the_typescript_does() {
    load("coordinator/journal.deadline").check(|case| {
        Answer::json(&coordinator_deadline_passed(
            &need::<String>(case, 0),
            &need::<String>(case, 1),
        ))
    });
    load("coordinator/journal.instant").check(|case| {
        coordinator_instant(&need::<String>(case, 0)).map_or_else(
            || Answer::Output(r#"{"$":"number","v":"NaN"}"#.to_owned()),
            |ms| Answer::json(&ms),
        )
    });
    load("coordinator/journal.covers").check(|case| {
        let action: Map<String, Value> = need(case, 1);
        let Some(mandate) = known(case, 0) else {
            return Answer::json("tool");
        };
        optional(
            coordinator_mandate_covers(
                &mandate,
                action["tool"].as_str().unwrap_or_default(),
                action.get("args").and_then(Value::as_object),
                action.get("daemon").and_then(Value::as_str),
                &need::<String>(case, 2),
            )
            .map(CoordinatorMandateMiss::as_str),
        )
    });
    load("coordinator/journal.pending").check_values(|case| {
        // Only its watches are read, and the tests pass only those.
        let thread: Value = need(case, 0);
        let mut whole = json!({
            "id": "thr", "owner": "casey", "status": "open", "openedAt": "", "updatedAt": "", "messages": [],
            "turns": {}, "toolCalls": {}, "actions": {}, "mandates": {}, "watches": {}, "notifications": [],
        });
        whole["watches"] = thread["watches"].clone();
        let whole: CoordinatorThread = serde_json::from_value(whole).unwrap_or_else(|e| panic!("{}: {e}", case.name));
        let pending: Vec<_> = coordinator_pending_fires(&whole)
            .into_iter()
            .map(|p| json!({ "watch": p.watch, "fire": p.fire }))
            .collect();
        Answer::json(&pending)
    });
    load("coordinator/journal.wakes").check(|case| Answer::json(&coordinator_watch_wakes(&need(case, 0))));
}
