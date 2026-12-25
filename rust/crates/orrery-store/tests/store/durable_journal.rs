//! The journal that continuations and revisions are published in: one marker for one correlation,
//! durable before anyone is told of it, and confirmed again without writing.

use std::cell::Cell;
use std::io::Write as _;
use std::rc::Rc;
use std::sync::atomic::Ordering;

use futures_util::future::join_all;
use orrery_base::{ErrorCode, Json, OrreryError, Result, Subscription, json, system_clock};
use orrery_js::json as js;
use orrery_model::{OrreryEvent, OrreryEventInput};
use orrery_store::{
    Appended, DurableEventAppend, DurableUniqueAppend, EventFilter, EventStore, FileExecutionStore, InMemoryEventStore,
    JsonlEventStore, JsonlLogDir, ProtectedEventStore, Sequenced,
};
use orrery_sys::fs::faults;
use pretty_assertions::assert_eq;
use serde::{Deserialize, Serialize};

use crate::support::{
    TempDir, append as add, assert_code, at, child, child_role, count, fail_once, parse, read, run_started, typed,
    under, write,
};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Record {
    seq: i64,
    correlation: String,
    value: String,
}

impl Sequenced for Record {
    fn seq(&self) -> i64 {
        self.seq
    }
}

/// `{ seq }`, as another kind of record has it.
#[derive(Debug, PartialEq, Serialize)]
struct Bare {
    seq: i64,
}

impl Sequenced for Bare {
    fn seq(&self) -> i64 {
        self.seq
    }
}

struct Fixture {
    dir: TempDir,
    log: JsonlLogDir,
    file: String,
}

fn logs(dir: &TempDir) -> JsonlLogDir {
    JsonlLogDir::logged(dir.path(), None)
}

fn fixture() -> Fixture {
    let dir = TempDir::new();
    let (log, file) = (logs(&dir), dir.join("run.jsonl"));
    Fixture { dir, log, file }
}

const MARKER: &str = r#"{"seq":0,"correlation":"continuation-1","value":"accepted"}"#;

async fn append_as(log: &JsonlLogDir, expected_seq: i64, correlation: &str, value: &str) -> Result<Appended<Record>> {
    let options = DurableUniqueAppend {
        expected_seq,
        stale: None,
        find_existing: async |raw: Json| {
            if raw["correlation"] != correlation {
                return Ok(None);
            }
            if raw["value"] != value {
                return Err(OrreryError::plain("correlation conflict"));
            }
            parse::<Record>(raw).map(Some)
        },
        build: async |seq| {
            Ok(Record {
                seq,
                correlation: correlation.to_owned(),
                value: value.to_owned(),
            })
        },
    };
    log.append_durable_unique("run", options).await
}

async fn append(log: &JsonlLogDir) -> Result<Appended<Record>> {
    append_as(log, 0, "continuation-1", "accepted").await
}

#[track_caller]
fn refused<T: std::fmt::Debug>(result: Result<T>, with: &str) {
    let error = result.unwrap_err();
    assert!(error.message().contains(with), "{error:?}");
}

fn lines(file: &str) -> usize {
    read(file).trim().split('\n').count()
}

#[tokio::test(flavor = "local")]
async fn replays_one_marker_across_instances_and_ignores_an_obsolete_boundary_only_for_that_marker() {
    let f = fixture();
    let first = append(&f.log).await.unwrap();
    assert!(first.fresh);
    let replay = append(&logs(&f.dir)).await.unwrap();
    assert_eq!((replay.record, replay.fresh), (first.record, false));
    assert_eq!(read(&f.file), format!("{MARKER}\n"));
    refused(append_as(&f.log, 0, "another", "accepted").await, "boundary changed");
    refused(
        append_as(&f.log, 0, "continuation-1", "different").await,
        "correlation conflict",
    );
}

#[tokio::test(flavor = "local")]
async fn does_not_acknowledge_a_failed_file_sync_and_syncs_the_same_marker_on_a_retry() {
    let f = fixture();
    let fault = fail_once("fsync", at(&f.file));
    assert_eq!(append(&f.log).await.unwrap_err().errno(), Some("EIO"));
    assert!(fault.happened());
    let (syncs, _guard) = count("fsync", at(&f.file));
    assert!(!append(&logs(&f.dir)).await.unwrap().fresh);
    assert_eq!(syncs.load(Ordering::SeqCst), 1);
    assert_eq!(read(&f.file), format!("{MARKER}\n"));
}

#[cfg(unix)]
#[tokio::test(flavor = "local")]
async fn does_not_acknowledge_a_failed_directory_sync_when_the_log_is_new() {
    let f = fixture();
    let fault = fail_once("fsync", at(f.dir.path()));
    assert_eq!(append(&f.log).await.unwrap_err().errno(), Some("EIO"));
    assert!(fault.happened());
    assert!(!append(&logs(&f.dir)).await.unwrap().fresh);
    assert_eq!(read(&f.file), format!("{MARKER}\n"));
}

#[tokio::test(flavor = "local")]
async fn recovers_a_partial_append_after_reopening_without_duplicating_its_correlation() {
    let f = fixture();
    append(&f.log).await.unwrap();
    add(&f.file, r#"{"seq":1,"correlation":"continuation-2""#);
    let recovered = append_as(&logs(&f.dir), 1, "continuation-2", "accepted").await.unwrap();
    assert_eq!(recovered.record.seq, 1);
    let text = read(&f.file);
    let lines: Vec<_> = text.trim().split('\n').collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(typed::<Record>(js::parse(lines[1]).unwrap()), recovered.record);
}

#[tokio::test(flavor = "local")]
async fn recovers_after_a_writer_process_exits_during_the_actual_append() {
    if let Some(dir) = child_role() {
        // Dies after writing half of the marker, where the file handle would write it.
        let _guard = faults::on(|call| {
            if call.syscall == "write" && call.path.ends_with("run.jsonl") {
                let mut file = std::fs::OpenOptions::new().append(true).open(call.path).unwrap();
                file.write_all(&MARKER.as_bytes()[..MARKER.len() / 2]).unwrap();
                std::process::exit(87);
            }
            None
        });
        append(&JsonlLogDir::logged(dir, None)).await.unwrap();
        return;
    }
    let f = fixture();
    let name = "durable_journal::recovers_after_a_writer_process_exits_during_the_actual_append";
    let writer = child(name, f.dir.path()).output().await.unwrap();
    assert_eq!(writer.status.code(), Some(87), "{writer:?}");
    assert_eq!(read(&f.file), MARKER[..MARKER.len() / 2]);
    assert!(append(&logs(&f.dir)).await.unwrap().fresh);
    assert!(!append(&logs(&f.dir)).await.unwrap().fresh);
    assert_eq!(lines(&f.file), 1);
}

#[tokio::test(flavor = "local")]
async fn preserves_a_complete_matching_marker_missing_only_its_newline() {
    let f = fixture();
    write(&f.file, MARKER);
    assert!(!append(&f.log).await.unwrap().fresh);
    assert_eq!(read(&f.file), format!("{MARKER}\n"));
    write(&f.file, MARKER);
    refused(
        append_as(&logs(&f.dir), 0, "continuation-1", "different").await,
        "correlation conflict",
    );
    assert_eq!(read(&f.file), MARKER);
}

#[tokio::test(flavor = "local")]
async fn never_truncates_a_complete_unrelated_record_that_lacks_its_newline() {
    let f = fixture();
    let other = MARKER.replace("continuation-1", "other");
    write(&f.file, &other);
    refused(append(&f.log).await, "explicit recovery");
    assert_eq!(read(&f.file), other);
}

#[tokio::test(flavor = "local")]
async fn recovers_a_complete_append_with_a_lost_process_acknowledgement() {
    let f = fixture();
    // Complete bytes may survive the death of a process before the sync or the answer. Recovery must
    // sync them and then return exactly this marker, without building it again.
    write(&f.file, format!("{MARKER}\n"));
    let (syncs, _guard) = count("fsync", at(&f.file));
    assert!(!append(&f.log).await.unwrap().fresh);
    assert_eq!(syncs.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "local")]
async fn refuses_corruption_a_sequence_rewind_and_a_duplicate_correlation_without_repairing_history() {
    for contents in [
        "{\"seq\":0}\nnot-json\n".to_owned(),
        "{\"seq\":0}\n{\"seq\":0}\n".to_owned(),
        format!("{MARKER}\n{}\n", MARKER.replace("\"seq\":0", "\"seq\":1")),
    ] {
        let f = fixture();
        write(&f.file, &contents);
        assert_code(append(&f.log).await, ErrorCode::RunState);
        assert_eq!(read(&f.file), contents);
    }
}

#[tokio::test(flavor = "local")]
async fn leaves_a_partial_tail_untouched_when_the_boundary_is_stale() {
    let f = fixture();
    let contents = MARKER.replace("continuation-1", "old") + "\n{\"seq\":";
    write(&f.file, &contents);
    refused(append(&f.log).await, "boundary changed");
    assert_eq!(read(&f.file), contents);
}

#[tokio::test(flavor = "local")]
async fn shares_its_lock_and_sequence_with_ordinary_appends_and_concurrent_instances() {
    let f = fixture();
    let ordinary = |seq| {
        Ok(Record {
            seq,
            correlation: "ordinary".to_owned(),
            value: "event".to_owned(),
        })
    };
    f.log.append("run", ordinary).await.unwrap();
    let other = logs(&f.dir);
    let both = [&f.log, &other].map(|log| append_as(log, 1, "continuation-1", "accepted"));
    let mut fresh: Vec<_> = join_all(both).await.into_iter().map(|it| it.unwrap().fresh).collect();
    fresh.sort();
    assert_eq!(fresh, [false, true]);
    assert_eq!(
        f.log.append("run", |seq| Ok(Bare { seq })).await.unwrap(),
        Bare { seq: 2 }
    );
    assert_eq!(lines(&f.file), 3);
}

#[tokio::test(flavor = "local")]
async fn does_not_change_history_when_preparing_private_material_fails() {
    let f = fixture();
    write(&f.file, "{\"seq\":");
    let options = DurableUniqueAppend {
        expected_seq: 0,
        stale: None,
        find_existing: async |_| Ok(None),
        build: async |_| Err::<Record, _>(OrreryError::plain("private material unavailable")),
    };
    let result = f.log.append_durable_unique("run", options).await;
    refused(result, "private material unavailable");
    assert_eq!(read(&f.file), "{\"seq\":");
}

// ------------------------------------------------------------------------------ event stores

fn open(dir: &TempDir) -> JsonlEventStore {
    JsonlEventStore::new(dir.path(), system_clock(), None)
}

fn correlated(id: &str, equivalent: bool) -> DurableEventAppend {
    DurableEventAppend {
        expected_seq: -1,
        correlation: typed(json!({ "kind": "continuation", "id": id, "revision": 1 })),
        equivalent: Rc::new(move |_| Box::pin(async move { Ok(equivalent) })),
    }
}

async fn publish(events: &dyn EventStore, input: OrreryEventInput, how: DurableEventAppend) -> Result<OrreryEvent> {
    events.journal().unwrap().append_durable_unique(input, how).await
}

async fn synchronize(events: &dyn EventStore, id: &str, revision: i64) -> Result<()> {
    let correlation = typed(json!({ "kind": "continuation", "id": id, "revision": revision }));
    let journal = events.journal().unwrap();
    journal.synchronize_journal("run", &correlation).await
}

/// How often a listener is called.
fn heard(events: &dyn EventStore) -> (Rc<Cell<u32>>, Subscription) {
    let calls = Rc::new(Cell::new(0));
    let counted = calls.clone();
    let listener = Rc::new(move |_: &OrreryEvent| counted.set(counted.get() + 1));
    (calls, events.subscribe(listener, EventFilter::default()))
}

#[tokio::test(flavor = "local")]
async fn tells_a_listener_only_after_a_successful_sync_and_never_of_a_replay() {
    let dir = TempDir::new();
    let events = open(&dir);
    let (calls, _subscription) = heard(&events);
    let failed = fail_once("fsync", under(dir.path(), "run.jsonl"));
    assert!(
        publish(&events, run_started("run"), correlated("c0", true))
            .await
            .is_err()
    );
    assert!(failed.happened());
    assert_eq!(calls.get(), 0);
    std::fs::remove_file(dir.join("runs/run.jsonl")).unwrap();

    let first = publish(&events, run_started("run"), correlated("c1", true))
        .await
        .unwrap();
    assert_eq!(first.journal, Some(correlated("c1", true).correlation));
    assert_eq!(calls.get(), 1);
    let again = publish(&events, run_started("run"), correlated("c1", true))
        .await
        .unwrap();
    assert_eq!(again, first);
    assert_eq!(calls.get(), 1);
    assert_code(
        publish(&events, run_started("run"), correlated("c1", false)).await,
        ErrorCode::RetryConflict,
    );
    assert_code(
        publish(&events, run_started("run"), correlated("c2", true)).await,
        ErrorCode::ContinuationStale,
    );
    assert_eq!(calls.get(), 1);
}

#[tokio::test(flavor = "local")]
async fn reconfirms_a_marker_whose_sync_failed_without_writing_or_notifying() {
    let dir = TempDir::new();
    let file = dir.join("runs/run.jsonl");
    let failure = fail_once("fsync", at(&file));
    let published = publish(&open(&dir), run_started("run"), correlated("inspect-c1", true)).await;
    assert_eq!(published.unwrap_err().errno(), Some("EIO"));
    assert!(failure.happened());
    let contents = read(&file);
    let reopened = open(&dir);
    let (calls, _subscription) = heard(&reopened);
    let failure = fail_once("fsync", at(&file));
    let inspected = synchronize(&reopened, "inspect-c1", 1).await;
    assert_eq!(inspected.unwrap_err().errno(), Some("EIO"));
    assert!(failure.happened());
    let (writes, _guard) = count("write", at(&file));
    synchronize(&reopened, "inspect-c1", 1).await.unwrap();
    assert_eq!(writes.load(Ordering::SeqCst), 0);
    assert_eq!(calls.get(), 0);
    assert_eq!(read(&file), contents);
}

#[tokio::test(flavor = "local")]
async fn refuses_missing_or_rewound_markers_missing_files_and_incomplete_tails_without_reconstruction() {
    let dir = TempDir::new();
    let events = open(&dir);
    publish(&events, run_started("run"), correlated("c1", true))
        .await
        .unwrap();
    let file = dir.join("runs/run.jsonl");
    let marker = read(&file);
    refused(synchronize(&events, "c1", 2).await, "missing");
    assert_eq!(read(&file), marker);
    for text in ["", marker.trim_end(), &format!("{marker}{{\"seq\":")] {
        write(&file, text);
        assert_code(synchronize(&events, "c1", 1).await, ErrorCode::RunState);
        assert_eq!(read(&file), text);
    }
    std::fs::remove_file(&file).unwrap();
    let missing = synchronize(&events, "c1", 1).await.unwrap_err();
    assert_eq!(missing.errno(), Some("ENOENT"));
    assert!(!std::path::Path::new(&file).exists());
}

#[tokio::test(flavor = "local")]
async fn refuses_a_duplicate_correlation_and_another_runs_history() {
    let dir = TempDir::new();
    let events = open(&dir);
    let marker = publish(&events, run_started("run"), correlated("c1", true))
        .await
        .unwrap();
    let file = dir.join("runs/run.jsonl");
    let with = |name: &str, value: Json| {
        let mut raw = js::to_value(&marker);
        raw[name] = value;
        js::stringify(&raw) + "\n"
    };
    let duplicate = with("seq", json!(0)) + &with("seq", json!(1));
    write(&file, &duplicate);
    refused(synchronize(&events, "c1", 1).await, "duplicate correlations");
    assert_eq!(read(&file), duplicate);
    let foreign = with("runId", json!("foreign"));
    write(&file, &foreign);
    refused(synchronize(&events, "c1", 1).await, "run identity");
    assert_eq!(read(&file), foreign);
}

#[tokio::test(flavor = "local")]
async fn authenticates_protected_material_without_new_private_writes_or_notifying() {
    let dir = TempDir::new();
    let execution = Rc::new(FileExecutionStore::new(dir.path()));
    let inputs = json!({
        "runId": "run",
        "workflowId": "workflow",
        "workflowVersion": "1",
        "vars": {},
        "sensitiveNames": [],
        "secrets": [],
    });
    orrery_store::ExecutionStore::put_inputs(&*execution, typed(inputs))
        .await
        .unwrap();
    let public = Rc::new(open(&dir));
    let events = ProtectedEventStore::new(public, execution, None);
    let input = typed(json!({
        "runId": "run",
        "type": "continuation.recorded",
        "payload": { "continuationId": "c1", "state": "accepted", "entry": { "schemaVersion": 1, "secret": "private" } },
    }));
    publish(&events, input, correlated("c1", true)).await.unwrap();
    let private = dir.join("private-execution");
    let (writes, _guard) = count("write", under(&private, ""));
    let (calls, _subscription) = heard(&events);
    let file = dir.join("runs/run.jsonl");
    let contents = read(&file);
    synchronize(&events, "c1", 1).await.unwrap();
    assert_eq!(calls.get(), 0);
    assert_eq!(read(&file), contents);
    let marker = events.read("run").await.unwrap().remove(0);
    let payload = marker.execution_payload_ref.unwrap();
    std::fs::remove_file(format!("{private}/{payload}.payload.json")).unwrap();
    assert!(synchronize(&events, "c1", 1).await.is_err());
    assert_eq!(writes.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "local")]
async fn fails_closed_when_the_public_store_cannot_synchronize_a_journal() {
    let dir = TempDir::new();
    let public = Rc::new(InMemoryEventStore::default());
    let execution = Rc::new(FileExecutionStore::new(dir.path()));
    let events = ProtectedEventStore::new(public, execution, None);
    let refused = synchronize(&events, "c1", 1).await;
    assert_code(refused, ErrorCode::NotSupported);
}
