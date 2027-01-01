//! Complete public observations share the append mutex, never execution authority or recovery.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use orrery_base::{ErrorCode, Json, Result, json, system_clock};
use orrery_js::json as js;
use orrery_model::OrreryEvent;
use orrery_store::{EventFilter, EventObservation, EventStore, InMemoryEventStore, JsonlEventStore, ObservationLimits};
use pretty_assertions::assert_eq;
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};

use crate::support::{
    TempDir, act_before, append, assert_code, at, capture, child, child_role, fail_once, hold_once, names_in,
    run_created, run_started, snapshot, typed, write,
};

const LIMITS: ObservationLimits = ObservationLimits {
    max_events: 100_000,
    max_bytes: 64 * 1024 * 1024,
};

struct Fixture {
    dir: TempDir,
    file: String,
    events: JsonlEventStore,
    created: OrreryEvent,
    started: OrreryEvent,
    messages: Rc<std::cell::RefCell<Vec<String>>>,
}

fn open(dir: &str) -> JsonlEventStore {
    JsonlEventStore::new(dir, system_clock(), None)
}

async fn fixture() -> Fixture {
    let dir = TempDir::new();
    let (logger, messages) = capture();
    let events = JsonlEventStore::new(dir.path(), system_clock(), Some(logger));
    let created = events.append(run_created("run")).await.unwrap();
    let started = events.append(run_started("run")).await.unwrap();
    Fixture {
        file: dir.join("runs/run.jsonl"),
        dir,
        events,
        created,
        started,
        messages,
    }
}

async fn observe(events: &dyn EventStore, limits: ObservationLimits) -> Result<EventObservation> {
    events.observations().unwrap().read_observation("run", limits).await
}

fn changed(event: &OrreryEvent, change: Json) -> OrreryEvent {
    let mut raw = js::to_value(event);
    for (name, value) in change.as_object().unwrap() {
        raw[name] = value.clone();
    }
    typed(raw)
}

fn serialize<'a>(events: impl IntoIterator<Item = &'a OrreryEvent>) -> String {
    events.into_iter().map(|event| js::stringify(event) + "\n").collect()
}

#[tokio::test(flavor = "local")]
async fn syncs_existing_bytes_without_rewriting_publishing_logging_or_allocating_persistence() {
    let f = fixture().await;
    let before = snapshot(&f.file);
    let calls = Rc::new(Cell::new(0));
    let counted = calls.clone();
    let listener = Rc::new(move |_: &OrreryEvent| counted.set(counted.get() + 1));
    let _subscription = f.events.subscribe(listener, EventFilter::default());
    let observation = observe(&f.events, LIMITS).await.unwrap();
    assert_eq!(observation.events, [f.created, f.started]);
    observation.verify_unchanged().await.unwrap();
    assert_eq!(calls.get(), 0);
    assert!(f.messages.borrow().is_empty());
    assert_eq!(snapshot(&f.file), before);
    assert_eq!(names_in(f.dir.path()), ["runs"]);
    assert_eq!(names_in(&f.dir.join("runs")), ["run.jsonl"]);
}

#[tokio::test(flavor = "local")]
async fn fails_closed_on_missing_files_and_directories_without_creating_them() {
    let f = fixture().await;
    let observation = observe(&f.events, LIMITS).await.unwrap();
    let missing = f.dir.join("missing");
    for target in [f.dir.path(), &missing] {
        let events = open(target);
        let absent = events.observations().unwrap().read_observation("absent", LIMITS).await;
        assert_code(absent, ErrorCode::RunState);
    }
    assert!(!std::path::Path::new(&missing).exists());
    std::fs::remove_file(&f.file).unwrap();
    assert_code(observation.verify_unchanged().await, ErrorCode::RunState);
    assert_code(observe(&open(f.dir.path()), LIMITS).await, ErrorCode::RunState);
    assert!(names_in(&f.dir.join("runs")).is_empty());
}

#[tokio::test(flavor = "local")]
async fn says_whether_a_history_changed_or_went_away_while_it_was_read() {
    for (change, because) in [
        ("grown", "Event observation changed during its read"),
        ("gone", "Event observation could not verify complete existing history"),
    ] {
        let f = fixture().await;
        let file = f.file.clone();
        // The path is looked at once the whole file is read.
        let changed = act_before("stat", at(&f.file), move || match change {
            "gone" => std::fs::remove_file(&file).unwrap(),
            _ => append(&file, "\n"),
        });
        let error = assert_code(observe(&f.events, LIMITS).await, ErrorCode::RunState);
        assert!(changed.happened());
        assert_eq!(error.message(), because);
    }
}

#[tokio::test(flavor = "local")]
async fn rejects_changed_valid_public_material() {
    let f = fixture().await;
    let mut observation = observe(&f.events, LIMITS).await.unwrap();
    observation.events.pop();
    observation.verify_unchanged().await.unwrap();
    for change in [
        json!({ "id": "different-id" }),
        json!({ "at": "different-time" }),
        json!({ "executionPayloadRef": "different-private-reference" }),
    ] {
        write(&f.file, serialize([&f.created, &changed(&f.started, change)]));
        let before = snapshot(&f.file);
        let error = assert_code(observation.verify_unchanged().await, ErrorCode::RunState);
        assert_eq!(error.message(), "Event observation history changed");
        assert_eq!(snapshot(&f.file), before);
    }
}

#[tokio::test(flavor = "local")]
async fn refuses_empty_torn_malformed_foreign_duplicate_and_gapped_history_without_repair_or_warnings() {
    let f = fixture().await;
    let observation = observe(&f.events, LIMITS).await.unwrap();
    let (created, started) = (&f.created, &f.started);
    let created_line = serialize([created]);
    let with = |change| serialize([created, &changed(started, change)]).into_bytes();
    let mut invalid_byte = serialize([&changed(created, json!({ "id": "invalid-byte" }))]).into_bytes();
    let at = invalid_byte
        .windows(12)
        .position(|part| part == b"invalid-byte")
        .unwrap();
    invalid_byte[at] = 0xff;
    let mut no_type = js::to_value(started);
    no_type.as_object_mut().unwrap().shift_remove("type");
    for bytes in [
        Vec::new(),
        b"\n".to_vec(),
        serialize([created, started]).trim_end().as_bytes().to_vec(),
        format!("{created_line}{{\"seq\":").into_bytes(),
        format!("{created_line}invalid\n").into_bytes(),
        format!("{created_line}{}\n", js::stringify(&no_type)).into_bytes(),
        with(json!({ "runId": "foreign" })),
        with(json!({ "id": created.id })),
        with(json!({ "seq": 0 })),
        with(json!({ "seq": 2 })),
        serialize([&changed(created, json!({ "seq": 1 })), started]).into_bytes(),
        invalid_byte,
    ] {
        write(&f.file, &bytes);
        let before = snapshot(&f.file);
        assert_code(observe(&f.events, LIMITS).await, ErrorCode::RunState);
        assert_code(observation.verify_unchanged().await, ErrorCode::RunState);
        assert_eq!(snapshot(&f.file), before);
    }
    assert!(f.messages.borrow().is_empty());
}

#[tokio::test(flavor = "local")]
async fn supports_exactly_100_000_events_and_refuses_one_extra_without_clipping() {
    let f = fixture().await;
    let row = |seq: i64| changed(&f.started, json!({ "seq": seq, "id": format!("event-{seq}") }));
    let rows: Vec<_> = (0..LIMITS.max_events).map(row).collect();
    let text = serialize(&rows);
    write(&f.file, &text);
    let observed = observe(&f.events, LIMITS).await.unwrap();
    assert_eq!(observed.events.len(), 100_000);
    assert_eq!(observed.events.last().unwrap().seq, 99_999);
    observed.verify_unchanged().await.unwrap();
    write(&f.file, text + &serialize([&row(LIMITS.max_events)]));
    let error = assert_code(observe(&f.events, LIMITS).await, ErrorCode::RunState);
    assert_eq!(error.message(), "Event observation exceeds its event limit");
    assert_code(observed.verify_unchanged().await, ErrorCode::RunState);
}

#[tokio::test(flavor = "local")]
async fn bounds_reads_in_bytes_including_a_large_multibyte_record() {
    let f = fixture().await;
    let mut payload = js::to_value(&f.created)["payload"].clone();
    payload["vars"] = json!({ "text": "🐳".repeat(40_000) });
    let large = changed(&f.created, json!({ "payload": payload }));
    let text = serialize([&large, &f.started]);
    write(&f.file, &text);
    let mut limits = ObservationLimits {
        max_events: 2,
        max_bytes: text.len() as i64,
    };
    let observation = observe(&f.events, limits).await.unwrap();
    assert_eq!(observation.events, [large, f.started]);
    observation.verify_unchanged().await.unwrap();
    limits.max_bytes -= 1;
    let error = assert_code(observe(&f.events, limits).await, ErrorCode::RunState);
    assert_eq!(error.message(), "Event observation exceeds its byte limit");
    assert_eq!(crate::support::read(&f.file), text);
}

#[tokio::test(flavor = "local")]
async fn rejects_invalid_limits_before_opening_persistence() {
    let dir = TempDir::new();
    let missing = dir.join("missing");
    for limit in [0, -1, i64::MAX] {
        for (max_events, max_bytes) in [(limit, 100), (100, limit)] {
            let limits = ObservationLimits { max_events, max_bytes };
            let error = assert_code(observe(&open(&missing), limits).await, ErrorCode::RunState);
            assert_eq!(error.message(), "Invalid event observation limits");
        }
    }
    assert!(!std::path::Path::new(&missing).exists());
}

#[tokio::test(flavor = "local")]
async fn orders_observations_with_the_same_instances_pending_appends() {
    let f = fixture().await;
    let (first, observation, second) = futures_util::join!(
        f.events.append(run_started("run")),
        observe(&f.events, LIMITS),
        f.events.append(run_started("run")),
    );
    assert_eq!(observation.unwrap().events, [f.created, f.started, first.unwrap()]);
    assert_eq!(second.unwrap().seq, 3);
}

#[tokio::test(flavor = "local")]
async fn refuses_a_file_or_directory_sync_failure_leaves_history_intact_and_permits_the_existing_writer_afterward() {
    let f = fixture().await;
    let runs = f.dir.join("runs");
    let mut events = vec![f.created.clone(), f.started.clone()];
    for synced in [&f.file, &runs] {
        if cfg!(windows) && synced == &runs {
            continue;
        }
        let observation = observe(&f.events, LIMITS).await.unwrap();
        let before = snapshot(&f.file);
        let fault = fail_once("fsync", at(synced));
        assert_code(observe(&f.events, LIMITS).await, ErrorCode::RunState);
        assert!(fault.happened());
        let _fault = fail_once("fsync", at(synced));
        assert_code(observation.verify_unchanged().await, ErrorCode::RunState);
        assert_eq!(snapshot(&f.file), before);
        events.push(f.events.append(run_started("run")).await.unwrap());
        assert_eq!(observe(&f.events, LIMITS).await.unwrap().events, events);
    }
}

#[tokio::test(flavor = "local")]
async fn holds_the_shared_append_mutex_until_synchronization_finishes_across_two_instances() {
    let f = fixture().await;
    let sync = hold_once("fsync", at(&f.file));
    let events = f.events.clone();
    let observation = tokio::task::spawn_local(async move { observe(&events, LIMITS).await });
    sync.reached().await;
    let other = open(f.dir.path());
    let writer = tokio::task::spawn_local(async move { other.append(run_started("run")).await });
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(!writer.is_finished());
    sync.release();
    let observation = observation.await.unwrap().unwrap();
    assert_eq!(observation.events, [f.created, f.started]);
    assert_eq!(writer.await.unwrap().unwrap().seq, 2);
    assert_code(observation.verify_unchanged().await, ErrorCode::RunState);
    assert_eq!(observe(&f.events, LIMITS).await.unwrap().events.len(), 3);
}

const CHILD: &str = "event_observation::waits_for_another_process_to_finish_a_partial_append";

/// The other process: it holds the append lock over half of one event, finishes it when told to,
/// and then appends an event of its own.
async fn writer(dir: &str) {
    use orrery_store::{JsonlLogDir, LockedJsonlLog};
    let mut input = BufReader::new(tokio::io::stdin()).lines();
    let next =
        json!({ "id": "process-event", "seq": 2, "runId": "run", "at": "t", "type": "run.started", "payload": {} });
    let line = js::stringify(&next) + "\n";
    let logs = JsonlLogDir::logged(format!("{dir}/runs"), None);
    let half = line.len() / 2;
    logs.with_locked_log("run", async |log: LockedJsonlLog<'_>| {
        log.append(line[..half].to_owned()).await?;
        println!("partial");
        input.next_line().await.unwrap();
        log.append(line[half..].to_owned()).await
    })
    .await
    .unwrap();
    input.next_line().await.unwrap();
    open(dir).append(run_started("run")).await.unwrap();
}

#[tokio::test(flavor = "local")]
async fn waits_for_another_process_to_finish_a_partial_append() {
    if let Some(dir) = child_role() {
        return writer(&dir).await;
    }
    let f = fixture().await;
    let mut process = child(CHILD, f.dir.path())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = process.stdin.take().unwrap();
    let mut output = BufReader::new(process.stdout.take().unwrap()).lines();
    while !output.next_line().await.unwrap().unwrap().contains("partial") {}

    let events = f.events.clone();
    let observation = tokio::task::spawn_local(async move { observe(&events, LIMITS).await });
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(!observation.is_finished());
    input.write_all(b"finish\n").await.unwrap();
    let observation = observation.await.unwrap().unwrap();
    let ids: Vec<_> = observation.events.iter().map(|event| event.id.as_str()).collect();
    assert_eq!(ids, [&*f.created.id, &*f.started.id, "process-event"]);
    observation.verify_unchanged().await.unwrap();
    input.write_all(b"append\n").await.unwrap();
    while output.next_line().await.unwrap().is_some() {}
    assert!(process.wait().await.unwrap().success());
    assert_eq!(observe(&f.events, LIMITS).await.unwrap().events.len(), 4);
    assert_eq!(names_in(&f.dir.join("runs")), ["run.jsonl"]);
}

#[tokio::test(flavor = "local")]
async fn in_memory_applies_complete_history_limits_and_sees_changes() {
    let events = InMemoryEventStore::default();
    assert_code(observe(&events, LIMITS).await, ErrorCode::RunState);
    let created = events.append(run_created("run")).await.unwrap();
    let observed = observe(&events, LIMITS).await.unwrap();
    assert_eq!(observed.events, [created]);
    observed.verify_unchanged().await.unwrap();
    events.append(run_started("run")).await.unwrap();
    assert_code(observed.verify_unchanged().await, ErrorCode::RunState);
    for (max_events, max_bytes) in [(1, LIMITS.max_bytes), (LIMITS.max_events, 1)] {
        let limits = ObservationLimits { max_events, max_bytes };
        assert_code(observe(&events, limits).await, ErrorCode::RunState);
    }
}
