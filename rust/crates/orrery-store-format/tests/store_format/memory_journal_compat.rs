//! From packages/store/test/memory-journal-compat.test.ts. Adding the memory journal (#1394, incubating
//! flag `project-memory`) changes no store format: the journal is a new directory of JSONL files,
//! `memory/`, on the file and the SQLite backend alike, so the store format epoch, the format marker and
//! the SQLite schema stay exactly as a released Orrery wrote them, and a store holding memory data opens
//! and works as before. Nothing creates `memory/` until something writes memory.
//!
//! The TypeScript converts a store into another directory, which only the command line does. The switch
//! in place moves the same things.

use orrery_base::json;
use orrery_model::MemoryEventInput;
use orrery_store::{MEMORY_JOURNAL_DIR, MemoryAppendOptions, STORE_FORMAT_FILE, Stores};
use orrery_store_format::sqlite::schema::{SQLITE_MIGRATIONS, expected_schema_objects, schema_objects};
use orrery_store_format::sqlite::stores::{SQLITE_METADATA_FILE, SqliteStoresOptions, sqlite_stores};
use orrery_store_format::store_format::{STORE_FORMAT_EPOCH, StoreFormatStatus, read_store_format};
use orrery_store_format::store_format_switch::switch_store_to_sqlite;
use orrery_sys::fs::sync as fs;
use orrery_testkit::local;
use pretty_assertions::assert_eq;
use rusqlite::{Connection, OpenFlags};

use crate::sqlite_fixture::{request_linked, sqlite};
use crate::support::{TempStore, typed};
use crate::switch_fixture::{enter, files, populated, request, request_ids, switch_options, switched};

fn added(id: &str) -> MemoryEventInput {
    let at = "2026-12-01T00:00:00Z";
    let entry = json!({
        "id": id,
        "kind": "lesson",
        "owner": { "kind": "shared" },
        "place": { "kind": "everywhere" },
        "text": format!("text of {id}"),
        "sources": [{ "kind": "run", "ref": "run_a" }],
        "trust": "inferred",
        "level": "L1",
        "status": "proposed",
        "visibility": "private",
        "validFrom": at,
        "supersedes": [],
        "copies": [],
        "origin": { "kind": "agent" },
        "createdAt": at,
        "updatedAt": at,
    });
    typed(json!({ "type": "memory.added", "origin": { "kind": "agent" }, "payload": { "entry": entry } }))
}

async fn remember(stores: &Stores, id: &str) {
    let memory = stores.memory.as_ref().unwrap();
    memory
        .append("ws-1", added(id), MemoryAppendOptions::default())
        .await
        .unwrap();
}

async fn remembered(stores: &Stores) -> Vec<String> {
    let state = stores.memory.as_ref().unwrap().state("ws-1").await.unwrap();
    let mut ids: Vec<_> = state.entries.keys().cloned().collect();
    ids.sort();
    ids
}

#[test]
fn is_not_created_by_opening_a_store_or_by_ordinary_work() {
    local(async {
        let store = populated().await;
        let stores = files(&store.dir);
        stores.requests.put(request("req_2")).await.unwrap();
        stores
            .plan
            .journal
            .append(request_linked("plan_1", "req_2"))
            .await
            .unwrap();
        assert!(!fs::exists(store.at(MEMORY_JOURNAL_DIR)));
    });
}

#[test]
fn leaves_a_file_stores_marker_and_epoch_alone_and_the_store_opens_and_works_as_before() {
    local(async {
        let store = populated().await;
        let marker = store.read(STORE_FORMAT_FILE);
        remember(&files(&store.dir), "mem_1").await;
        assert!(fs::exists(store.at(&format!("{MEMORY_JOURNAL_DIR}/ws-1.jsonl"))));
        assert_eq!(enter(&store.dir).await.unwrap().status, StoreFormatStatus::Current);
        assert_eq!(store.read(STORE_FORMAT_FILE), marker);
        let recorded = read_store_format(&store.dir).await.unwrap().unwrap();
        assert_eq!(recorded.epoch, STORE_FORMAT_EPOCH);
        let stores = files(&store.dir);
        stores.requests.put(request("req_2")).await.unwrap();
        assert_eq!(request_ids(&stores.requests).await, ["req_1", "req_2"]);
        assert_eq!(remembered(&stores).await, ["mem_1"]);
    });
}

#[test]
fn adds_nothing_to_a_sqlite_stores_schema_and_survives_the_switch_from_files() {
    local(async {
        let store = populated().await;
        remember(&files(&store.dir), "mem_1").await;
        switched(switch_store_to_sqlite(&store.dir, switch_options()).await);
        let stores = sqlite(&store.dir);
        assert_eq!(remembered(&stores).await, ["mem_1"]);
        remember(&stores, "mem_2").await;
        assert_eq!(remembered(&stores).await, ["mem_1", "mem_2"]);
        drop(stores);
        let file = store.at(SQLITE_METADATA_FILE);
        let db = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let version: u32 = db.query_row("PRAGMA user_version", [], |row| row.get(0)).unwrap();
        let version = version as usize;
        assert_eq!(version, SQLITE_MIGRATIONS.len());
        assert_eq!(schema_objects(&db).unwrap(), expected_schema_objects(version).unwrap());
    });
}

#[test]
fn works_on_a_fresh_sqlite_store_without_touching_its_database() {
    let store = TempStore::new();
    local(async {
        let options = SqliteStoresOptions {
            unselected: true,
            ..SqliteStoresOptions::default()
        };
        let stores = sqlite_stores(&store.dir, options).unwrap();
        remember(&stores, "mem_1").await;
        assert!(fs::exists(store.at(&format!("{MEMORY_JOURNAL_DIR}/ws-1.jsonl"))));
        stores.close.as_ref().unwrap()();
    });
}
