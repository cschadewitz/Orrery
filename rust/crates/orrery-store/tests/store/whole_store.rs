//! A store that TypeScript wrote, opened by [`file_stores`]: rust/vectors/store/whole-store.rec.mjs.

use std::collections::BTreeSet;
use std::fs;
use std::rc::Rc;

use orrery_base::{ErrorCode, FakeClock, Json, JsonObject, Result, json};
use orrery_js::buffer;
use orrery_js::json as js;
use orrery_store::{
    ArtifactQuery, EventRange, FILE_STORE_CAPABILITIES, MEMORY_STORE_CAPABILITIES, SQLITE_STORE_FORMAT_EPOCH, Stores,
    ToolTelemetryScope, file_stores, memory_stores,
};
use serde::{Deserialize, Serialize};

use crate::support::{TempDir, assert_code, run_created, run_started, write};

#[derive(Deserialize)]
struct Written {
    run: String,
    scope: String,
    files: Vec<Entry>,
    reads: JsonObject,
}

#[derive(Deserialize)]
struct Entry {
    path: String,
    #[cfg_attr(windows, allow(dead_code))]
    mode: u32,
    /// Absent for a directory.
    bytes: Option<String>,
}

fn written() -> Written {
    let vectors = orrery_vectors::load("store/whole-store.file");
    vectors.cases()[0].answer.output()
}

/// The files of `written`, in a directory of their own.
fn restore(written: &Written) -> TempDir {
    let dir = TempDir::new();
    for Entry { path, mode, bytes } in &written.files {
        let path = dir.join(path);
        match bytes {
            Some(bytes) => fs::write(&path, buffer::from_base64(bytes)).unwrap(),
            None => fs::create_dir(&path).unwrap(),
        }
        #[cfg(unix)]
        fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(*mode)).unwrap();
        #[cfg(windows)]
        let _ = mode;
    }
    dir
}

fn value(read: Result<impl Serialize>) -> Json {
    js::to_value(&read.unwrap())
}

/// What the recorder's `readAll` reads, under the same names.
async fn read_all(stores: &Stores, run: &str, scope: &str) -> JsonObject {
    let mut reads = JsonObject::new();
    let mut put = |name: &str, read: Json| {
        reads.insert(name.to_owned(), read);
    };
    let events = &stores.events;
    put("runs", value(events.list_runs().await));
    put("events", value(events.read(run).await));
    put("lastSeq", value(events.last_seq(run).await));
    put("inputs", value(stores.execution.get_inputs(run).await));
    put("requests", value(stores.requests.list().await));
    put("workItems", value(stores.work_items.list().await));
    put("claims", value(stores.claims.list().await));
    put("leases", value(stores.leases.list().await));
    put("plans", value(stores.plan.plans.list().await));
    put("planEvents", value(stores.plan.journal.read("plan_1").await));

    let artifacts = stores.artifacts.list(ArtifactQuery::default()).await.unwrap();
    let mut bodies = JsonObject::new();
    for artifact in &artifacts {
        let bytes = stores.artifacts.bytes(&artifact.id).await.unwrap();
        bodies.insert(artifact.id.clone(), json!(buffer::to_base64(&bytes)));
    }
    put("artifacts", value(Ok(artifacts)));
    put("bodies", Json::Object(bodies));

    put("workflow", value(stores.workflows.get("flow", "1").await));
    put("workflowVersions", value(stores.workflows.versions("flow").await));
    // Windows keeps no tool telemetry: its files could not be made private there.
    if let Some(telemetry) = &stores.tool_telemetry {
        put(
            "telemetry",
            value(telemetry.list(&ToolTelemetryScope::run(run), None).await),
        );
        put("telemetryRuns", value(telemetry.runs(None).await));
    }

    let memory = stores.memory.as_ref().unwrap();
    put("memories", value(memory.list().await));
    put("memoryEvents", value(memory.read("ws-1").await));
    put("memoryReads", value(memory.usage().read("ws-1").await));
    put("memoryDeclines", value(memory.usage().declines("ws-1").await));

    let peers = stores.peers.as_ref().unwrap();
    put("scopes", value(peers.list().await));
    let events = peers.read(scope).await.unwrap();
    put(
        "peerEvents",
        events.iter().map(|event| js::to_value(&**event)).collect(),
    );
    reads
}

#[tokio::test(flavor = "local")]
async fn reads_everything_that_typescript_wrote() {
    let mut written = written();
    let dir = restore(&written);
    let stores = file_stores(dir.path(), Some(Rc::new(FakeClock::new())), None).unwrap();
    let reads = read_all(&stores, &written.run, &written.scope).await;

    if cfg!(windows) {
        written.reads.shift_remove("telemetry");
        written.reads.shift_remove("telemetryRuns");
    }
    let names = |reads: &JsonObject| reads.keys().cloned().collect::<BTreeSet<_>>();
    assert_eq!(names(&reads), names(&written.reads));
    for (name, expected) in &written.reads {
        assert_eq!(&reads[name], expected, "{name}");
    }
}

/// Reading is not enough: the next writer continues every log where TypeScript stopped.
#[tokio::test(flavor = "local")]
async fn continues_a_run_that_typescript_started() {
    let written = written();
    let dir = restore(&written);
    let stores = file_stores(dir.path(), Some(Rc::new(FakeClock::new())), None).unwrap();
    let before = stores.events.read(&written.run).await.unwrap();

    let event = stores.events.append(run_started(&written.run)).await.unwrap();
    assert_eq!(event.seq, before.len() as i64);
    // Read by a store of its own, so nothing comes from memory.
    let again = file_stores(dir.path(), None, None).unwrap();
    let after = again.events.read(&written.run).await.unwrap();
    assert_eq!(after[..before.len()], before[..]);
    assert_eq!(after[before.len()..], [event]);
}

#[tokio::test(flavor = "local")]
async fn refuses_a_store_recorded_for_sqlite() {
    let dir = TempDir::new();
    write(
        &dir.join("store-format.json"),
        json!({
            "format": 1,
            "epoch": SQLITE_STORE_FORMAT_EPOCH,
            "writtenBy": "0.11.0",
            "updatedAt": "2026-12-01T00:00:00.000Z",
        })
        .to_string(),
    );
    assert_code(file_stores(dir.path(), None, None).map(|_| ()), ErrorCode::StoreFormat);
}

#[tokio::test(flavor = "local")]
async fn opens_an_empty_directory_without_writing_to_it() {
    let dir = TempDir::new();
    let stores = file_stores(dir.path(), None, None).unwrap();
    assert_eq!(stores.capabilities, Some(FILE_STORE_CAPABILITIES));
    assert!(stores.unit_of_work.is_none() && stores.close.is_none());
    assert_eq!(stores.events.list_runs().await.unwrap(), Vec::<String>::new());
    assert!(stores.requests.list().await.unwrap().is_empty());
    assert!(stores.memory.unwrap().list().await.unwrap().is_empty());
    assert!(stores.peers.unwrap().list().await.unwrap().is_empty());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[tokio::test(flavor = "local")]
async fn keeps_a_store_in_memory() {
    let clock = Rc::new(FakeClock::new());
    let stores = memory_stores(Some(clock.clone()));
    assert_eq!(stores.capabilities, Some(MEMORY_STORE_CAPABILITIES));
    stores.events.append(run_created("run_1")).await.unwrap();
    clock.advance(1);
    stores.events.append(run_started("run_1")).await.unwrap();
    let events = stores.events.read("run_1").await.unwrap();
    assert_eq!(events.iter().map(|event| event.seq).collect::<Vec<_>>(), [0, 1]);
    assert_eq!(events[1].at, "2026-01-01T00:00:00.001Z");
    let from = EventRange {
        after: Some(0),
        ..EventRange::default()
    };
    assert_eq!(stores.events.read_range("run_1", from).await.unwrap(), events[1..]);
    // The private half of what a run was started with stays out of its events.
    assert!(stores.execution.get_inputs("run_1").await.unwrap().is_none());
    assert!(!stores.peers.unwrap().durable());
}
