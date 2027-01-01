//! A store that TypeScript wrote, opened by [`file_stores`]: rust/vectors/store/whole-store.rec.mjs.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::rc::Rc;

use indexmap::IndexSet;
use orrery_base::{ErrorCode, FakeClock, Json, JsonObject, Result, json, node_path};
use orrery_js::regexp::RegExp;
use orrery_js::{buffer, json as js};
use orrery_model::PeerEvent;
use orrery_store::{
    ArtifactQuery, EventRange, FILE_STORE_CAPABILITIES, LeaseRequest, MEMORY_STORE_CAPABILITIES, MailboxAppendOptions,
    MailboxDecide, MemoryAppendOptions, SQLITE_STORE_FORMAT_EPOCH, Stores, ToolTelemetryScope, file_stores,
    memory_stores,
};
use orrery_sys::protected_file::read_private_json;
use pretty_assertions::assert_eq;
use serde::{Deserialize, Serialize};

use crate::support::{self, TempDir, assert_code, names_in, read, restore, run_created, run_started, typed, write};

#[derive(Deserialize)]
struct Written {
    run: String,
    scope: String,
    /// Every write that made the files, in order: what, and with which input.
    writes: Vec<(String, Json)>,
    files: Vec<support::Written>,
    reads: JsonObject,
}

fn written() -> Written {
    let vectors = orrery_vectors::load("store/whole-store.file");
    vectors.cases()[0].answer.output()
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
    let dir = restore(&written.files);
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

/// One of the recorder's writes, made here.
async fn make(stores: &Stores, clock: &FakeClock, scope: &str, what: &str, input: Json) {
    let live = || IndexSet::from(["mem_1".to_owned()]);
    let memory = stores.memory.as_ref().unwrap();
    let options = || MemoryAppendOptions {
        secrets: vec![json!("so")],
        ..MemoryAppendOptions::default()
    };
    match what {
        "workflows.put" => assert!(stores.workflows.put(&typed(input)).await.unwrap()),
        "execution.putInputs" => stores.execution.put_inputs(typed(input)).await.unwrap(),
        "events.append" => drop(stores.events.append(typed(input)).await.unwrap()),
        "clock.advance" => clock.advance(input.as_i64().unwrap()),
        "requests.put" => stores.requests.put(typed(input)).await.unwrap(),
        "workItems.put" => stores.work_items.put(typed(input)).await.unwrap(),
        "claims.claim" => drop(stores.claims.claim(typed(input)).await.unwrap()),
        "leases.acquire" => {
            let text = |name: &str| input[name].as_str().unwrap().to_owned();
            let request = LeaseRequest {
                resource: text("resource"),
                holder: text("holder"),
                ttl_ms: input["ttlMs"].as_i64(),
                note: Some(text("note")),
            };
            drop(stores.leases.acquire(request).await.unwrap());
        }
        "plans.put" => stores.plan.plans.put(typed(input)).await.unwrap(),
        "planJournal.append" => drop(stores.plan.journal.append(typed(input)).await.unwrap()),
        "artifacts.put" => {
            let body = buffer::from_base64(input["body"].as_str().unwrap());
            stores
                .artifacts
                .put(typed(input["artifact"].clone()), body)
                .await
                .unwrap();
        }
        "telemetry.append" | "telemetry.delete" => {
            // Windows keeps no tool telemetry: its files could not be made private there.
            if let Some(telemetry) = &stores.tool_telemetry {
                if what == "telemetry.append" {
                    telemetry.append(typed(input)).await.unwrap();
                } else {
                    let scope = ToolTelemetryScope {
                        session_id: Some(input["sessionId"].as_str().unwrap().to_owned()),
                        ..ToolTelemetryScope::run(input["runId"].as_str().unwrap())
                    };
                    telemetry.delete(&scope).await.unwrap();
                }
            }
        }
        "memory.append" => drop(memory.append("ws-1", typed(input), options()).await.unwrap()),
        "memory.purge" => drop(memory.purge("ws-1", input.as_str().unwrap()).await.unwrap()),
        "memory.record" => {
            let ids: Vec<String> = typed(input);
            memory.usage().record("ws-1", &ids, AT, &live()).await.unwrap();
        }
        "memory.decline" => {
            let decline = typed(input);
            memory.usage().decline("ws-1", "mem_1", decline, &live()).await.unwrap();
        }
        "peers.append" => {
            let mut draft = input;
            draft["seq"] = json!(0);
            let draft: PeerEvent = typed(draft);
            let decide: MailboxDecide = Rc::new(move |_| Ok(Some(draft.clone())));
            let peers = stores.peers.as_ref().unwrap();
            peers
                .append(scope, decide, MailboxAppendOptions::default())
                .await
                .unwrap();
        }
        other => panic!("the recorder makes a write this test does not know: {other}"),
    }
}

/// The time of the recorder.
const AT: &str = "2026-12-01T00:00:00.000Z";

/// Every file below `dir` by its path, and whether it is for its owner only: with sealed records
/// opened, and everything that is random or names this process the same in every store.
async fn comparable(dir: &str, run: &str) -> BTreeMap<String, (bool, String)> {
    let uuid = RegExp::new(
        "[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}",
        "g",
    )
    .unwrap();
    // The first ten characters are the time, which the clock gives.
    let ulid = RegExp::new("((?:evt|pev|mev)_[0-9A-Z]{10})[0-9A-Z]{16}", "g").unwrap();
    let process = RegExp::new(r#""pid": \d+|"guardedHost": "[^"]*"|"deletedAt":"[^"]*""#, "g").unwrap();
    // The private records are named in the order in which the run's log refers to them.
    let log = read(&node_path::join(&[dir, "runs", &format!("{run}.jsonl")]));
    let records: IndexSet<String> = uuid
        .match_all(&log)
        .iter()
        .map(|found| found.text().to_owned())
        .collect();
    let same = |text: &str| {
        let text = uuid.replace_with(text, |found| match records.get_index_of(found.text()) {
            Some(index) => format!("record-{index}"),
            None => "uuid".to_owned(),
        });
        process.replace(&ulid.replace(&text, "$1"), "this process")
    };
    let mut files = BTreeMap::new();
    let mut directories = vec![String::new()];
    while let Some(directory) = directories.pop() {
        for name in names_in(&node_path::join(&[dir, &directory])) {
            let path = node_path::join(&[&directory, &name]).replace('\\', "/");
            let file = node_path::join(&[dir, &path]);
            let stat = orrery_sys::fs::sync::stat(&file).unwrap();
            let contents = if stat.is_directory() {
                directories.push(path.clone());
                String::new()
            } else if name == ".execution-key" {
                format!("{} bytes", stat.size)
            } else if directory.starts_with("private-") {
                let within = node_path::join(&[dir, &directory]);
                js::stringify(&read_private_json(&within, &name).await.unwrap().unwrap())
            } else {
                let bytes = fs::read(&file).unwrap();
                String::from_utf8(bytes).unwrap_or_else(|binary| buffer::to_base64(binary.as_bytes()))
            };
            files.insert(same(&path), (stat.mode & 0o077 == 0, same(&contents)));
        }
    }
    files
}

/// The same writes leave the same files: a TypeScript command line and an older daemon read them.
#[tokio::test(flavor = "local")]
async fn writes_the_files_that_typescript_writes() {
    let written = written();
    let theirs = restore(&written.files);
    let ours = TempDir::new();
    let clock = Rc::new(FakeClock::new());
    let stores = file_stores(ours.path(), Some(clock.clone()), None).unwrap();
    for (what, input) in written.writes {
        make(&stores, &clock, &written.scope, &what, input).await;
    }
    let mut theirs = comparable(theirs.path(), &written.run).await;
    let ours = comparable(ours.path(), &written.run).await;
    // Entering the store's format writes it: orrery-store-format.
    theirs.remove("store-format.json").unwrap();
    if cfg!(windows) {
        theirs.retain(|path, _| !path.starts_with("diagnostics"));
    }
    let names = |files: &BTreeMap<String, _>| files.keys().cloned().collect::<Vec<_>>();
    assert_eq!(names(&ours), names(&theirs));
    for (path, expected) in &theirs {
        if path.starts_with("runs/") || path.ends_with(".payload.json") {
            let (ours, theirs) = (&ours[path], expected);
            assert_eq!(ours.0, theirs.0, "{path}");
            assert_eq!(ours.1.ends_with('\n'), theirs.1.ends_with('\n'), "{path}");
            assert_eq!(fields_of_lines(&ours.1), fields_of_lines(&theirs.1), "{path}");
        } else {
            assert_eq!(&ours[path], expected, "{path}");
        }
    }
}

/// The one accepted difference (rust/PORTING.md): TypeScript writes a run's event, and the sealed
/// original of its payload, with the fields in the order in which the caller named them (`type,
/// payload, runId` from a step, `type, runId, payload` from the orchestrator, then `id, seq, at`).
/// Rust writes the order of the schema. So for these files alone, the order of a record's own fields
/// is left out of the comparison; every value, and the order within it, still has to be the same.
fn fields_of_lines(text: &str) -> Vec<BTreeMap<String, String>> {
    let fields = |line: &str| {
        let record: JsonObject = typed(js::parse(line).unwrap());
        let field = |(name, value): (String, Json)| (name, js::stringify(&value));
        record.into_iter().map(field).collect()
    };
    text.lines().map(fields).collect()
}

/// Reading is not enough: the next writer continues every log where TypeScript stopped.
#[tokio::test(flavor = "local")]
async fn continues_a_run_that_typescript_started() {
    let written = written();
    let dir = restore(&written.files);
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
