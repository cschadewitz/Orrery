//! Exact existing-event admission evidence, without publication, repair or private allocation.

use std::cell::Cell;
use std::rc::Rc;

use orrery_base::{ErrorCode, Json, json, system_clock};
use orrery_js::json as js;
use orrery_model::OrreryEvent;
use orrery_store::{EventFilter, EventStore, InMemoryEventStore, JsonlEventStore};
use pretty_assertions::assert_eq;

use crate::support::{
    TempDir, assert_code, at, fail_once, names_in, read, run_created, run_started, snapshot, typed, write,
};

struct Fixture {
    dir: TempDir,
    file: String,
    events: JsonlEventStore,
    created: OrreryEvent,
    started: OrreryEvent,
}

fn open(dir: &str) -> JsonlEventStore {
    JsonlEventStore::new(dir, system_clock(), None)
}

async fn fixture() -> Fixture {
    let dir = TempDir::new();
    let events = open(dir.path());
    let created = events.append(run_created("run")).await.unwrap();
    let started = events.append(run_started("run")).await.unwrap();
    Fixture {
        file: dir.join("runs/run.jsonl"),
        dir,
        events,
        created,
        started,
    }
}

async fn synchronize(events: &dyn EventStore, expected: &OrreryEvent) -> orrery_base::Result<OrreryEvent> {
    events.event_sync().unwrap().synchronize_event(expected).await
}

/// `{ ...event, ...change }`
fn changed(event: &OrreryEvent, change: Json) -> OrreryEvent {
    let mut raw = js::to_value(event);
    for (name, value) in change.as_object().unwrap() {
        raw[name] = value.clone();
    }
    typed(raw)
}

fn line(event: &OrreryEvent) -> String {
    js::stringify(event) + "\n"
}

/// A listener that must not be called, and how often it was.
fn silent(events: &dyn EventStore) -> (Rc<Cell<u32>>, orrery_base::Subscription) {
    let calls = Rc::new(Cell::new(0));
    let counted = calls.clone();
    let listener = Rc::new(move |_: &OrreryEvent| counted.set(counted.get() + 1));
    (calls, events.subscribe(listener, EventFilter::default()))
}

#[tokio::test(flavor = "local")]
async fn returns_exact_existing_events_after_syncing_without_changing_history_or_notifying() {
    let f = fixture().await;
    let before = snapshot(&f.file);
    let reopened = open(f.dir.path());
    let (calls, _subscription) = silent(&reopened);
    assert_eq!(synchronize(&reopened, &f.created).await.unwrap(), f.created);
    assert_eq!(synchronize(&reopened, &f.started).await.unwrap(), f.started);
    assert_eq!(calls.get(), 0);
    assert_eq!(snapshot(&f.file), before);
    assert_eq!(names_in(&f.dir.join("runs")), ["run.jsonl"]);
}

#[tokio::test(flavor = "local")]
async fn refuses_any_difference_without_changing_history() {
    let f = fixture().await;
    let before = snapshot(&f.file);
    for change in [
        json!({ "id": "another-event" }),
        json!({ "seq": 2 }),
        json!({ "at": "changed" }),
        json!({ "type": "run.resumed" }),
        json!({ "executionPayloadRef": "another-private-ref" }),
        json!({ "journal": { "kind": "continuation", "id": "unrelated", "revision": 1 } }),
    ] {
        assert_code(
            synchronize(&f.events, &changed(&f.started, change)).await,
            ErrorCode::RunState,
        );
    }
    let mut payload = js::to_value(&f.created)["payload"].clone();
    payload["directAdmissionId"] = json!("another");
    let other = changed(&f.created, json!({ "payload": payload }));
    assert_code(synchronize(&f.events, &other).await, ErrorCode::RunState);
    assert_eq!(snapshot(&f.file), before);
}

#[tokio::test(flavor = "local")]
async fn refuses_missing_rewound_torn_and_inconsistent_histories_without_reconstruction() {
    let f = fixture().await;
    let creation = line(&f.created);
    let complete = read(&f.file);
    for text in [
        String::new(),
        creation.clone(),
        complete.trim_end().to_owned(),
        format!("{complete}{{\"seq\":"),
        format!("{complete}invalid\n"),
        creation.clone() + &line(&changed(&f.started, json!({ "seq": 3 }))),
        creation.clone() + &line(&changed(&f.started, json!({ "runId": "foreign" }))),
        complete.clone() + &line(&changed(&f.started, json!({ "seq": 2 }))),
    ] {
        write(&f.file, &text);
        assert!(synchronize(&f.events, &f.started).await.is_err(), "{text}");
        assert_eq!(read(&f.file), text);
    }
    std::fs::remove_file(&f.file).unwrap();
    let error = synchronize(&f.events, &f.started).await.unwrap_err();
    assert_eq!(error.errno(), Some("ENOENT"));
    assert!(names_in(&f.dir.join("runs")).is_empty());
}

#[tokio::test(flavor = "local")]
async fn does_not_initialize_a_missing_store_directory() {
    let f = fixture().await;
    let missing = f.dir.join("missing");
    let error = synchronize(&open(&missing), &f.created).await.unwrap_err();
    assert_eq!(error.errno(), Some("ENOENT"));
    assert!(!std::path::Path::new(&missing).exists());
}

#[tokio::test(flavor = "local")]
async fn refuses_a_file_or_directory_sync_failure_and_retries_only_the_existing_record() {
    let f = fixture().await;
    let before = snapshot(&f.file);
    let runs = f.dir.join("runs");
    for synced in [&f.file, &runs] {
        if cfg!(windows) && synced == &runs {
            continue;
        }
        let _fault = fail_once("fsync", at(synced));
        let error = synchronize(&f.events, &f.started).await.unwrap_err();
        assert_eq!(error.errno(), Some("EIO"));
        let reopened = open(f.dir.path());
        assert_eq!(synchronize(&reopened, &f.started).await.unwrap(), f.started);
        assert_eq!(snapshot(&f.file), before);
    }
}

mod in_memory {
    use pretty_assertions::assert_eq;

    use super::*;

    #[tokio::test(flavor = "local")]
    async fn returns_exact_evidence_without_appending_or_notifying() {
        let events = InMemoryEventStore::default();
        let created = events.append(run_created("run")).await.unwrap();
        let (calls, _subscription) = silent(&events);
        assert_eq!(synchronize(&events, &created).await.unwrap(), created);
        assert_eq!(events.read("run").await.unwrap(), [created]);
        assert_eq!(calls.get(), 0);
    }

    #[tokio::test(flavor = "local")]
    async fn refuses_absent_or_changed_events_without_creating_or_reconstructing_them() {
        let events = InMemoryEventStore::default();
        let created = events.append(run_created("run")).await.unwrap();
        for change in [
            json!({ "runId": "missing" }),
            json!({ "id": "missing", "seq": 1 }),
            json!({ "at": "changed" }),
            json!({ "id": "changed" }),
            json!({ "seq": 1 }),
        ] {
            let other = changed(&created, change);
            assert_code(synchronize(&events, &other).await, ErrorCode::RunState);
        }
        assert_eq!(events.list_runs().await.unwrap(), ["run"]);
        assert_eq!(events.read("run").await.unwrap(), [created]);
    }
}
