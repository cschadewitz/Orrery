//! #1941: a `memory.admitting` hold is a `memory.held` record in the memory journal itself, not kept
//! beside it. The fence: a reader from before the record (its event schema without `memory.held`)
//! refuses the whole journal when it reads one, rather than skip the line, so an older daemon can
//! neither admit a held note nor rewrite the hold away. The refusal writes nothing. A journal with no
//! hold is as an older daemon wrote it.

use orrery_base::{Json, Result, json, system_clock};
use orrery_js::json as js;
use orrery_model::MEMORY_EVENT_SCHEMA;
use orrery_schema::{Kind, Node, Schema};
use orrery_store::{
    JsonlLogDir, JsonlMemoryJournal, MEMORY_JOURNAL_DIR, MEMORY_USAGE_DIR, MemoryAppendOptions, MemoryJournal as _,
};
use pretty_assertions::assert_eq;

use crate::support::{TempDir, read, typed};

const WS: &str = "ws-1";

/// The event schema a daemon from before #1941 reads the journal with.
fn older() -> Schema {
    let Kind::Tagged { tag, of, options } = &MEMORY_EVENT_SCHEMA.node().kind else {
        panic!("memory events are told apart by their type");
    };
    let mut options = options.clone();
    let before = options.len();
    options.retain(|(value, _)| value != "memory.held");
    assert_eq!(options.len(), before - 1);
    let (tag, of) = (tag.clone(), of.clone());
    Schema::build(Node::new(Kind::Tagged { tag, of, options }))
}

async fn read_as_older(log: &JsonlLogDir) -> Result<Vec<Json>> {
    log.read(WS, |raw| older().parse(&raw)).await
}

/// The one hold there is: its entry, when, by which gate, and whether that failed.
async fn hold(journal: &JsonlMemoryJournal) -> (String, String, String, bool) {
    let state = journal.state(WS).await.unwrap();
    assert_eq!(state.held.len(), 1);
    let (id, hold) = state.held.first().unwrap();
    assert_eq!(hold.failure, None);
    (id.clone(), hold.at.clone(), hold.gate.clone(), hold.failed)
}

#[tokio::test(flavor = "local")]
async fn a_hold_is_kept_in_the_journal_and_an_older_reader_refuses_the_journal_and_writes_nothing() {
    let dir = TempDir::new();
    let journal = || JsonlMemoryJournal::new(dir.path(), system_clock(), None);
    let proposal = typed(json!({
        "type": "memory.added",
        "origin": { "kind": "agent" },
        "payload": {
            "entry": {
                "id": "mem_1",
                "kind": "convention",
                "owner": { "kind": "user", "principal": "casey" },
                "place": { "kind": "project", "workspace": WS },
                "text": "Use pnpm.",
                "sources": [{ "kind": "run", "ref": "run_a" }],
                "trust": "inferred",
                "level": "L1",
                "status": "proposed",
                "visibility": "private",
                "validFrom": "2026-12-01T00:00:00Z",
                "supersedes": [],
                "copies": [],
                "origin": { "kind": "agent" },
                "createdAt": "2026-12-01T00:00:00Z",
                "updatedAt": "2026-12-01T00:00:00Z",
            },
        },
    }));
    let writer = journal();
    writer
        .append(WS, proposal, MemoryAppendOptions::default())
        .await
        .unwrap();
    let file = dir.join(&format!("{MEMORY_JOURNAL_DIR}/{WS}.jsonl"));
    let log = JsonlLogDir::logged(dir.join(MEMORY_JOURNAL_DIR), None);
    // Before any hold an older reader reads it whole.
    assert_eq!(read_as_older(&log).await.unwrap().len(), 1);

    let held = typed(json!({
        "type": "memory.held",
        "origin": { "kind": "system", "runId": "run_c" },
        "payload": { "entryId": "mem_1", "gate": "review", "failed": false },
    }));
    let written = writer.append(WS, held, MemoryAppendOptions::default()).await.unwrap();
    let at = js::to_value(&written)["at"].as_str().unwrap().to_owned();
    let expected = ("mem_1".to_owned(), at, "review".to_owned(), false);
    assert_eq!(hold(&writer).await, expected);
    // Nothing was written beside the journal.
    let beside = dir.join(&format!("{MEMORY_JOURNAL_DIR}/{MEMORY_USAGE_DIR}/{WS}.json"));
    assert!(!std::path::Path::new(&beside).exists());

    let before = read(&file);
    assert!(read_as_older(&log).await.is_err());
    assert_eq!(read(&file), before);
    // The current reader still reads it, and the hold stands.
    assert_eq!(hold(&journal()).await, expected);
}
