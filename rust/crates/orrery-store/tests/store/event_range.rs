//! `EventStore::read_range` (#208): a page of a run's log, by sequence number, without reading the
//! log. The contract is stated as "equal to slicing `read()`", so every case here is checked
//! against a slice computed in the test rather than against the other store, and both stores are
//! checked against the same expectation, because a page must not depend on which store is
//! underneath.
//!
//! The `stops` tests are the reason the method exists. They poison the part of the file a correct
//! scan never reaches with a record that is well-formed JSON but not an event: `read()` fails on it
//! (a schema failure is not a torn line), so a ranged read that succeeds is a ranged read that did
//! not go there.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_base::{FakeClock, Json, OrreryError, json};
use orrery_model::{OrreryEvent, OrreryEventInput, OrreryEventType};
use orrery_store::{EventRange, EventStore, EventTest, InMemoryEventStore, JsonlEventStore};
use pretty_assertions::assert_eq;

use crate::support::{TempDir, read, run_created, run_started, typed, write};

const RUN: &str = "run_x";
const PAST_THE_END: i64 = 9_007_199_254_740_991;

fn jsonl(dir: &TempDir) -> JsonlEventStore {
    JsonlEventStore::new(dir.path(), Rc::new(FakeClock::new()), None)
}

fn event(kind: &str, payload: Json) -> OrreryEventInput {
    typed(json!({ "type": kind, "runId": RUN, "payload": payload }))
}

/// A log with three step runs, run-level events among them, and `agent.update` as the bulk.
async fn fill(store: &dyn EventStore) {
    let mut script = vec![run_created(RUN), run_started(RUN)];
    for step in ["s1", "s2", "s3"] {
        script.push(event(
            "step.started",
            json!({ "stepRunId": step, "inputArtifactIds": [] }),
        ));
        for i in 0..5 {
            let update = match (i, step) {
                // An agent may report tokens and no cost (#345).
                (2, "s2") => {
                    json!({ "kind": "usage_update", "tokens": { "input": 10, "cachedInput": 4, "output": 2 } })
                }
                (2, _) => json!({ "kind": "usage_update", "cost": { "amount": i, "currency": "USD" } }),
                _ => json!({ "kind": "agent_message_chunk", "text": format!(r#"{i} "cost":{{ "tokens":{{"#) }),
            };
            script.push(event(
                "agent.update",
                json!({ "stepRunId": step, "sessionId": format!("sess-{step}"), "update": update }),
            ));
        }
        let result = json!({ "artifactIds": [], "data": {} });
        script.push(event("step.completed", json!({ "stepRunId": step, "result": result })));
    }
    script.push(event("run.completed", json!({ "outcome": "success" })));
    for input in script {
        store.append(input).await.unwrap();
    }
}

fn step_run_id_is(step: &'static str) -> Option<EventTest> {
    Some(Rc::new(move |event| {
        Ok(orrery_js::json::to_value(event).pointer("/payload/stepRunId") == Some(&json!(step)))
    }))
}

fn has_usage(event: &OrreryEvent) -> bool {
    let event = orrery_js::json::to_value(event);
    let carries = |name| event.pointer(name).is_some();
    carries("/payload/update/cost") || carries("/payload/update/tokens")
}

/// What `read_range` must equal: filter the whole log, then cut the page off the right end.
fn slice(all: &[OrreryEvent], range: &EventRange) -> Vec<OrreryEvent> {
    let types = range.types.clone().unwrap_or_default();
    let limit = range.limit.map_or(usize::MAX, |limit| limit as usize);
    let mut page: Vec<_> = all
        .iter()
        .filter(|event| types.is_empty() || types.iter().any(|kind| kind == event.event_type().as_str()))
        .filter(|event| {
            !range.usage_updates_only || event.event_type() != OrreryEventType::AgentUpdate || has_usage(event)
        })
        .filter(|event| range.matches.as_ref().is_none_or(|matches| matches(event).unwrap()))
        .cloned()
        .collect();
    if let Some(before) = range.before {
        page.retain(|event| event.seq < before && event.seq > range.since.unwrap_or(-1));
        page.split_off(page.len().saturating_sub(limit))
    } else {
        page.retain(|event| range.after.is_none_or(|after| event.seq > after));
        page.truncate(limit);
        page
    }
}

fn types(types: &[&str]) -> Option<Vec<String>> {
    Some(types.iter().map(|kind| (*kind).to_owned()).collect())
}

macro_rules! ranges {
    ($($name:literal { $($field:ident: $value:expr),* })*) => {
        vec![$(($name, EventRange { $($field: $value,)* ..EventRange::default() })),*]
    };
}

fn cases() -> Vec<(&'static str, EventRange)> {
    let steps = || types(&["step.started", "step.completed"]);
    ranges! {
        "everything" {}
        "a forward page from the start" { limit: Some(4) }
        "a forward page from a cursor" { after: Some(6), limit: Some(4) }
        "a forward page that runs out" { after: Some(18), limit: Some(10) }
        "a forward page from past the end" { after: Some(999), limit: Some(4) }
        "a backward page from past the end" { before: Some(PAST_THE_END), limit: Some(4) }
        "a backward page from a cursor" { before: Some(12), limit: Some(5) }
        "a backward page that runs out" { before: Some(3), limit: Some(10) }
        "a backward page from the very start" { before: Some(0), limit: Some(4) }
        "a type filter" { types: steps(), limit: Some(4) }
        "a type filter backwards" { types: steps(), before: Some(20), limit: Some(3) }
        "a type nothing emits" { types: types(&["nope.not.a.type"]), limit: Some(4) }
        "a step filter" { matches: step_run_id_is("s2"), limit: Some(4) }
        "a step filter backwards" { matches: step_run_id_is("s2"), before: Some(20), limit: Some(3) }
        "both filters" { types: types(&["agent.update"]), matches: step_run_id_is("s3"), limit: Some(3) }
        "a filter and a cursor" { types: types(&["agent.update"]), after: Some(10), limit: Some(3) }
        "no limit at all" { after: Some(15) }
        "back to a sequence number" { before: Some(20), since: Some(12) }
        "back to a sequence number, from past the end" { before: Some(PAST_THE_END), since: Some(12) }
        "back to a sequence number, limited" { before: Some(20), since: Some(5), limit: Some(3) }
        "back to one at or past the anchor" { before: Some(12), since: Some(12) }
        "back to before the start" { before: Some(6), since: Some(-1) }
        "a filter with the text its events' records hold" {
            matches: step_run_id_is("s2"), record_holds: Some("\"s2\"".to_owned())
        }
        "a filter with the text its events' records hold, backwards" {
            matches: step_run_id_is("s2"), record_holds: Some("\"s2\"".to_owned()), before: Some(20), limit: Some(3)
        }
        "only updates with usage" { usage_updates_only: true }
        "only updates with usage, limited" { types: types(&["agent.update"]), usage_updates_only: true, limit: Some(2) }
        "only updates with usage, back to a sequence number" {
            usage_updates_only: true, before: Some(20), since: Some(6), limit: Some(4)
        }
    }
}

async fn check(store: &dyn EventStore) {
    let all = store.read(RUN).await.unwrap();
    assert_eq!(all.len(), 24);
    for (name, range) in cases() {
        let page = store.read_range(RUN, range.clone()).await.unwrap();
        assert_eq!(page, slice(&all, &range), "{name}");
    }
    assert_eq!(store.last_seq(RUN).await.unwrap(), Some(23));
    let limited = EventRange {
        limit: Some(4),
        ..EventRange::default()
    };
    assert!(store.read_range("run_missing", limited).await.unwrap().is_empty());
    assert_eq!(store.last_seq("run_missing").await.unwrap(), None);
}

#[tokio::test(flavor = "local")]
async fn memory_pages_equal_slicing_the_whole_log() {
    let store = InMemoryEventStore::new(Rc::new(FakeClock::new()));
    fill(&store).await;
    check(&store).await;
}

#[tokio::test(flavor = "local")]
async fn jsonl_pages_equal_slicing_the_whole_log_also_over_a_torn_tail() {
    let dir = TempDir::new();
    let store = jsonl(&dir);
    fill(&store).await;
    check(&store).await;
    // Whatever `read()` skips, a page must skip too.
    let file = dir.join("runs/run_x.jsonl");
    write(
        &file,
        read(&file) + r#"{"type":"run.started","runId":"run_x","payload":{},"id":"evt_t","seq":99,"at":"2"#,
    );
    check(&store).await;
}

const POISON: &str = "{\"seq\":-1,\"nonsense\":true}\n";

async fn seqs(store: &JsonlEventStore, range: EventRange) -> Vec<i64> {
    let page = store.read_range(RUN, range).await.unwrap();
    page.iter().map(|event| event.seq).collect()
}

#[tokio::test(flavor = "local")]
async fn a_forward_page_stops_at_the_limit_instead_of_reading_to_the_end() {
    let dir = TempDir::new();
    let store = jsonl(&dir);
    fill(&store).await;
    let file = dir.join("runs/run_x.jsonl");
    write(&file, read(&file) + POISON);
    assert!(store.read(RUN).await.is_err());
    let range = EventRange {
        limit: Some(3),
        ..EventRange::default()
    };
    assert_eq!(seqs(&store, range).await, [0, 1, 2]);
}

#[tokio::test(flavor = "local")]
async fn a_backward_page_stops_at_the_limit_or_at_a_sequence_number_instead_of_reading_to_the_start() {
    let dir = TempDir::new();
    let store = jsonl(&dir);
    fill(&store).await;
    let file = dir.join("runs/run_x.jsonl");
    write(&file, POISON.to_owned() + &read(&file));
    assert!(store.read(RUN).await.is_err());
    let limited = EventRange {
        before: Some(21),
        limit: Some(3),
        ..EventRange::default()
    };
    assert_eq!(seqs(&store, limited).await, [18, 19, 20]);
    assert_eq!(store.last_seq(RUN).await.unwrap(), Some(23));
    // However few events match.
    let since = EventRange {
        before: Some(24),
        since: Some(0),
        types: types(&["step.started"]),
        ..EventRange::default()
    };
    assert_eq!(seqs(&store, since).await, [2, 9, 16]);
}

/// What a filter throws is the answer, and nothing past the event it threw on is looked at.
#[tokio::test(flavor = "local")]
async fn a_filter_that_fails_ends_the_read_with_its_failure() {
    let dir = TempDir::new();
    let file = jsonl(&dir);
    fill(&file).await;
    let memory = InMemoryEventStore::new(Rc::new(FakeClock::new()));
    fill(&memory).await;
    // The file is read from its end for a page before an event. The log in memory never is.
    let cases = [
        (&file as &dyn EventStore, None, [0, 1, 2]),
        (&file, Some(24), [23, 22, 21]),
        (&memory, None, [0, 1, 2]),
        (&memory, Some(24), [0, 1, 2]),
    ];
    for (store, before, order) in cases {
        let asked = Rc::new(RefCell::new(Vec::new()));
        let seen = asked.clone();
        let matches: EventTest = Rc::new(move |event| {
            seen.borrow_mut().push(event.seq);
            if seen.borrow().len() == 3 {
                return Err(OrreryError::plain("enough"));
            }
            Ok(true)
        });
        let range = EventRange {
            before,
            limit: before,
            matches: Some(matches),
            ..EventRange::default()
        };
        assert_eq!(store.read_range(RUN, range).await.unwrap_err().message(), "enough");
        assert_eq!(*asked.borrow(), order);
    }
}
