//! One SQLite store under both implementations: what TypeScript wrote, switched and read is recorded by
//! rust/vectors/store-format/sqlite.rec.mjs, and has to be what Rust writes, switches and reads.
//!
//! The writes, and how they are made and read, are those of the file store: `whole_store.rs` in orrery-store.

// The switch is refused on Windows, and it is what puts a store on SQLite.
#![cfg(unix)]

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::rc::Rc;

use indexmap::IndexSet;
use orrery_base::{FakeClock, Json, JsonObject, Result, json, node_path};
use orrery_js::regexp::RegExp;
use orrery_js::{buffer, date, json as js};
use orrery_model::PeerEvent;
use orrery_store::{
    ArtifactQuery, LeaseRequest, MailboxAppendOptions, MailboxDecide, MemoryAppendOptions, Stores, ToolTelemetryScope,
    file_stores,
};
use orrery_store_format::sqlite::stores::{SQLITE_METADATA_FILE, SqliteStoresOptions, sqlite_stores};
use orrery_store_format::store_format::{Injected, StoreFormatMode, StoreFormatOptions, enter_store_format};
use orrery_store_format::store_format_carryover::Hook;
use orrery_store_format::store_format_switch::{
    SwitchHooks, SwitchOptions, SwitchOutcome, switch_store_to_files, switch_store_to_sqlite,
};
use orrery_sys::protected_file::read_private_json;
use pretty_assertions::assert_eq;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, Row};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

/// The time of the recorder, and the version it writes with.
const AT: &str = "2026-12-01T00:00:00.000Z";
const APP_VERSION: &str = "0.11.0";

/// What the recorder found in a directory, by name.
type Tree = BTreeMap<String, Entry>;

#[derive(Deserialize)]
struct Entry {
    mode: u32,
    /// What is in it, for a directory.
    holds: Option<Tree>,
    /// Which of the recorded contents it is, for a file.
    is: Option<usize>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Content {
    Text(String),
    Bytes {
        size: usize,
        /// All but the zeros: where, and what in base64.
        parts: Vec<(usize, String)>,
        database: Option<Database>,
    },
}

/// Everything in a database, as a connection to it finds it.
#[derive(Clone, Debug, PartialEq, Deserialize)]
struct Database {
    pragmas: BTreeMap<String, Json>,
    /// `sqlite_schema`, in its order.
    schema: Vec<JsonObject>,
    tables: BTreeMap<String, Table>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
struct Table {
    columns: Vec<String>,
    rows: Vec<Vec<Json>>,
}

#[derive(Deserialize)]
struct Store {
    files: Tree,
    contents: Vec<Content>,
    reads: JsonObject,
}

#[derive(Deserialize)]
struct Switch {
    steps: BTreeMap<String, Tree>,
    contents: Vec<Content>,
}

/// The writes that made every store here, and the ids that the reads ask for.
#[derive(Deserialize)]
struct Writes {
    run: String,
    scope: String,
    writes: Vec<(String, Json)>,
}

fn recorded<T: DeserializeOwned>(name: &str) -> T {
    orrery_vectors::load(name).cases()[0].answer.output()
}

fn store() -> Store {
    recorded("store-format/sqlite.store")
}

fn switch() -> Switch {
    recorded("store-format/sqlite.switch")
}

fn writes() -> Writes {
    recorded("store/whole-store.file")
}

impl Content {
    /// Its bytes, in the store at `dir`.
    fn bytes(&self, dir: &str) -> Vec<u8> {
        match self {
            Content::Text(text) => text.replace("{store}", dir).into_bytes(),
            Content::Bytes { size, parts, .. } => {
                let mut bytes = vec![0; *size];
                for (at, part) in parts {
                    let part = buffer::from_base64(part);
                    bytes[*at..at + part.len()].copy_from_slice(&part);
                }
                bytes
            }
        }
    }
}

struct TempDir(tempfile::TempDir);

impl TempDir {
    fn new() -> Self {
        let dir = tempfile::Builder::new().prefix("orrery-store-format-").tempdir();
        TempDir(dir.unwrap())
    }

    fn path(&self) -> &str {
        self.0.path().to_str().unwrap()
    }

    fn join(&self, name: &str) -> String {
        node_path::join(&[self.path(), name])
    }
}

fn set_mode(path: &str, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

/// A store that TypeScript left, in a directory of its own.
fn restore(files: &Tree, contents: &[Content]) -> TempDir {
    fn put(store: &str, directory: &str, files: &Tree, contents: &[Content]) {
        for (name, Entry { mode, holds, is }) in files {
            let path = node_path::join(&[directory, name]);
            match (holds, is) {
                (Some(holds), None) => {
                    fs::create_dir(&path).unwrap();
                    put(store, &path, holds, contents);
                }
                (None, Some(is)) => fs::write(&path, contents[*is].bytes(store)).unwrap(),
                _ => panic!("{path}: neither a file nor a directory"),
            }
            set_mode(&path, *mode);
        }
    }
    let dir = TempDir::new();
    put(dir.path(), dir.path(), files, contents);
    dir
}

impl Table {
    /// What `sql` answers with.
    fn of(db: &Connection, sql: &str) -> Self {
        let mut statement = db.prepare(sql).unwrap();
        let columns: Vec<String> = statement.column_names().map(str::to_owned).collect();
        let value = |value: ValueRef<'_>| match value {
            ValueRef::Null => Json::Null,
            ValueRef::Integer(number) => json!(number),
            ValueRef::Text(text) => json!(std::str::from_utf8(text).unwrap()),
            other => panic!("nothing in this database is a {}", other.data_type()),
        };
        let row = |row: &Row<'_>| (0..columns.len()).map(|at| Ok(value(row.get_ref(at)?))).collect();
        let rows: rusqlite::Result<_> = statement.query_map([], row).unwrap().collect();
        let rows = rows.unwrap();
        Table { columns, rows }
    }
}

impl Database {
    /// The database whose bytes these are. A copy is opened, so the original stays as it was found.
    fn of(bytes: &[u8]) -> Self {
        let scratch = TempDir::new();
        let copy = scratch.join(SQLITE_METADATA_FILE);
        fs::write(&copy, bytes).unwrap();
        let db = Connection::open(&copy).unwrap();
        let settings = [
            "application_id",
            "user_version",
            "page_size",
            "encoding",
            "auto_vacuum",
            "journal_mode",
        ];
        let setting = |name: &str| {
            let answer = Table::of(&db, &format!("PRAGMA {name}"));
            (name.to_owned(), answer.rows[0][0].clone())
        };
        let schema = "SELECT type, name, tbl_name, rootpage, sql FROM sqlite_schema ORDER BY rowid";
        let schema = Table::of(&db, schema);
        let object = |row: &Vec<Json>| schema.columns.iter().cloned().zip(row.iter().cloned()).collect();
        let tables = "SELECT name, wr FROM pragma_table_list WHERE schema = 'main' AND name NOT GLOB 'sqlite_*'";
        let table = |row: &Vec<Json>| {
            let name = row[0].as_str().unwrap();
            // The rowid is data: the documents of a collection are listed in its order.
            let rows = if row[1] == 1 {
                format!("SELECT * FROM {name}")
            } else {
                format!("SELECT rowid AS \"rowid\", * FROM {name} ORDER BY rowid")
            };
            (name.to_owned(), Table::of(&db, &rows))
        };
        Database {
            pragmas: settings.map(setting).into(),
            schema: schema.rows.iter().map(object).collect(),
            tables: Table::of(&db, tables).rows.iter().map(table).collect(),
        }
    }
}

/// Every file of a store by its path, and whether it is for its owner only: the rest of its mode is the
/// umask's.
type Files = BTreeMap<String, (bool, Held)>;

#[derive(Clone, Debug, PartialEq)]
enum Held {
    Directory,
    Text(String),
    /// In base64.
    Bytes(String),
    /// With its bytes, but for the number of the SQLite library that wrote them.
    Database(Database, Vec<u8>),
}

/// The files of the store at `dir`. Where the store is, which process holds it and which file its database is
/// have the names that the recorder gives them.
fn files_of(dir: &str) -> Files {
    let token = RegExp::new(r"^owner\..*\.json$", "").unwrap();
    let identity = RegExp::new(r#"("database":")\d+:\d+(:\d+)?""#, "").unwrap();
    let process = RegExp::new(r#""pid":\d+,"host":"[^"]*"|"since":"[^"]*""#, "g").unwrap();
    let mut files = Files::new();
    let mut directories = vec![String::new()];
    while let Some(directory) = directories.pop() {
        for entry in fs::read_dir(node_path::join(&[dir, &directory])).unwrap() {
            let mut name = entry.unwrap().file_name().into_string().unwrap();
            let file = node_path::join(&[dir, &directory, &name]);
            let info = fs::symlink_metadata(&file).unwrap();
            if token.test(&name) {
                name = "{owner}".to_owned();
            }
            let path = node_path::join(&[&directory, &name]);
            let held = if info.is_dir() {
                directories.push(path.clone());
                Held::Directory
            } else if name == "{owner}" {
                Held::Text(name)
            } else if name == SQLITE_METADATA_FILE {
                let mut bytes = fs::read(&file).unwrap();
                bytes[96..100].fill(0);
                Held::Database(Database::of(&bytes), bytes)
            } else {
                match String::from_utf8(fs::read(&file).unwrap()) {
                    Ok(text) => {
                        let text = text.replace(dir, "{store}");
                        Held::Text(match &*path {
                            ".sqlite-switch/journal.json" => identity.replace(&text, "$1{database}\""),
                            ".store-switch.json" => process.replace(&text, "{process}"),
                            _ => text,
                        })
                    }
                    Err(binary) => Held::Bytes(buffer::to_base64(binary.as_bytes())),
                }
            };
            files.insert(path, (info.permissions().mode() & 0o077 == 0, held));
        }
    }
    files
}

#[track_caller]
fn assert_same(ours: &Files, theirs: &Files) {
    let names = |files: &Files| files.keys().cloned().collect::<Vec<_>>();
    assert_eq!(names(ours), names(theirs));
    for (path, theirs) in theirs {
        let ours = &ours[path];
        if let ((ours, Held::Database(our_rows, our_bytes)), (theirs, Held::Database(their_rows, their_bytes))) =
            (ours, theirs)
        {
            assert_eq!((ours, our_rows), (theirs, their_rows), "{path}");
            // Only where they differ first: shown whole, these are too long to read.
            let differs = our_bytes
                .iter()
                .zip(their_bytes)
                .position(|(ours, theirs)| ours != theirs);
            assert_eq!(differs, None, "{path}: the same contents in other bytes");
            assert_eq!(our_bytes.len(), their_bytes.len(), "{path}");
            continue;
        }
        assert_eq!(ours, theirs, "{path}");
    }
}

/// A typed value from what TypeScript writes as an object literal.
#[track_caller]
fn typed<T: DeserializeOwned>(raw: Json) -> T {
    js::from_value(raw).unwrap()
}

fn value(read: Result<impl Serialize>) -> Json {
    js::to_value(&read.unwrap())
}

/// What `readAll` of whole-store.rec.mjs reads, under the same names.
async fn read_all(stores: &Stores, Writes { run, scope, .. }: &Writes) -> JsonObject {
    let mut reads = JsonObject::new();
    let mut put = |name: &str, read: Json| {
        reads.insert(name.to_owned(), read);
    };
    put("runs", value(stores.events.list_runs().await));
    put("events", value(stores.events.read(run).await));
    put("lastSeq", value(stores.events.last_seq(run).await));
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
    let telemetry = stores.tool_telemetry.as_ref().unwrap();
    let of_run = ToolTelemetryScope::run(run);
    put("telemetry", value(telemetry.list(&of_run, None).await));
    put("telemetryRuns", value(telemetry.runs(None).await));

    let memory = stores.memory.as_ref().unwrap();
    put("memories", value(memory.list().await));
    put("memoryEvents", value(memory.read("ws-1").await));
    put("memoryReads", value(memory.usage().read("ws-1").await));
    put("memoryDeclines", value(memory.usage().declines("ws-1").await));

    let peers = stores.peers.as_ref().unwrap();
    put("scopes", value(peers.list().await));
    let events = peers.read(scope).await.unwrap();
    let events = events.iter().map(|event| js::to_value(&**event));
    put("peerEvents", events.collect());
    reads
}

#[track_caller]
fn assert_reads(reads: &JsonObject, expected: &JsonObject) {
    let names = |reads: &JsonObject| reads.keys().cloned().collect::<Vec<_>>();
    assert_eq!(names(reads), names(expected));
    for (name, expected) in expected {
        assert_eq!(&reads[name], expected, "{name}");
    }
}

/// One of the recorder's writes, made here.
async fn make(stores: &Stores, clock: &FakeClock, scope: &str, what: &str, input: Json) {
    let live = || IndexSet::from(["mem_1".to_owned()]);
    let memory = stores.memory.as_ref().unwrap();
    let telemetry = stores.tool_telemetry.as_ref().unwrap();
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
            let artifact = typed(input["artifact"].clone());
            stores.artifacts.put(artifact, body).await.unwrap();
        }
        "telemetry.append" => drop(telemetry.append(typed(input)).await.unwrap()),
        "telemetry.delete" => {
            let scope = ToolTelemetryScope {
                session_id: Some(input["sessionId"].as_str().unwrap().to_owned()),
                ..ToolTelemetryScope::run(input["runId"].as_str().unwrap())
            };
            telemetry.delete(&scope).await.unwrap();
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
            let appended = peers.append(scope, decide, MailboxAppendOptions::default());
            appended.await.unwrap();
        }
        other => panic!("the recorder makes a write this test does not know: {other}"),
    }
}

fn at_recording() -> Injected {
    let at = date::parse(AT).unwrap();
    Injected {
        now: Some(Rc::new(move || at)),
        ..Injected::default()
    }
}

/// What a start does with a store before it opens it.
async fn enter(dir: &str) {
    let options = StoreFormatOptions {
        injected: at_recording(),
        ..StoreFormatOptions::new(APP_VERSION, StoreFormatMode::Write)
    };
    enter_store_format(dir, options).await.unwrap();
}

/// How to switch the store at `dir`, and its files as they are just before the marker is written.
fn watched(dir: &str) -> (SwitchOptions, Rc<RefCell<Files>>) {
    let halfway: Rc<RefCell<Files>> = Rc::default();
    let (kept, dir) = (halfway.clone(), dir.to_owned());
    let before_marker: Hook = Rc::new(move || {
        kept.replace(files_of(&dir));
        Box::pin(async { Ok(()) })
    });
    let options = SwitchOptions {
        injected: at_recording(),
        hooks: SwitchHooks {
            before_marker: Some(before_marker),
            ..SwitchHooks::default()
        },
        ..SwitchOptions::new(APP_VERSION)
    };
    (options, halfway)
}

#[track_caller]
fn assert_switched(outcome: Result<SwitchOutcome>) {
    let outcome = outcome.unwrap();
    assert!(matches!(outcome, SwitchOutcome::Switched { .. }), "{outcome:?}");
}

/// `work` with the store on SQLite at `dir`, which is closed afterwards: that leaves the database in one file.
async fn on_sqlite<T>(dir: &str, clock: &Rc<FakeClock>, work: impl AsyncFnOnce(&Stores) -> T) -> T {
    let options = SqliteStoresOptions {
        clock: Some(clock.clone()),
        ..SqliteStoresOptions::default()
    };
    let stores = sqlite_stores(dir, options).unwrap();
    let done = work(&stores).await;
    stores.close.as_ref().unwrap()();
    done
}

/// Rust's SQLite finds in the recorded bytes what TypeScript's found.
#[test]
fn finds_every_row_that_typescript_wrote() {
    let mut databases = 0;
    for content in store().contents.iter().chain(&switch().contents) {
        let Content::Bytes { database, .. } = content else {
            continue;
        };
        if let Some(expected) = database {
            assert_eq!(&Database::of(&content.bytes("")), expected);
            databases += 1;
        }
    }
    assert_eq!(databases, 2);
}

/// And looking changes nothing.
#[tokio::test(flavor = "local")]
async fn reads_everything_that_typescript_wrote() {
    let store = store();
    let dir = restore(&store.files, &store.contents);
    let before = files_of(dir.path());
    enter(dir.path()).await;
    let clock = Rc::new(FakeClock::new());
    let reads = on_sqlite(dir.path(), &clock, async |stores| read_all(stores, &writes()).await).await;
    assert_reads(&reads, &store.reads);
    assert_same(&files_of(dir.path()), &before);
}

/// The files of a store on SQLite, with sealed records opened, and everything that is random or names this
/// process the same in every store: `comparable` of `whole_store.rs`, for rows as well.
async fn comparable(dir: &str) -> Files {
    let uuid = RegExp::new(
        "[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}",
        "g",
    )
    .unwrap();
    // The first ten characters are the time, which the clock gives.
    let ulid = RegExp::new("((?:evt|pev|mev)_[0-9A-Z]{10})[0-9A-Z]{16}", "g").unwrap();
    let process = RegExp::new(r#""pid": \d+|"guardedHost": "[^"]*"|"deletedAt":"[^"]*""#, "g").unwrap();
    let mut files = files_of(dir);
    let Held::Database(database, _) = &files[SQLITE_METADATA_FILE].1 else {
        panic!("not on SQLite");
    };
    // The private records are named in the order in which the run's events refer to them.
    let events = database.tables["events"].rows.iter().flatten().filter_map(Json::as_str);
    let records: IndexSet<String> = events
        .flat_map(|text| uuid.match_all(text))
        .map(|found| found.text().to_owned())
        .collect();
    let same = |text: &str| {
        let text = uuid.replace_with(text, |found| match records.get_index_of(found.text()) {
            Some(index) => format!("record-{index}"),
            None => "uuid".to_owned(),
        });
        process.replace(&ulid.replace(&text, "$1"), "this process")
    };
    for (path, (_, held)) in &mut files {
        let (directory, name) = path.rsplit_once('/').unwrap_or(("", path));
        match held {
            Held::Bytes(key) if name == ".execution-key" => {
                *held = Held::Text(format!("{} bytes", buffer::from_base64(key).len()));
            }
            Held::Text(sealed) if directory.starts_with("private-") => {
                let record = read_private_json(&node_path::join(&[dir, directory]), name).await;
                *sealed = same(&js::stringify(&record.unwrap().unwrap()));
            }
            Held::Text(text) => *text = same(text),
            Held::Database(database, bytes) => {
                // The random ids decide where the rows are in an index.
                bytes.clear();
                for cell in database.tables.values_mut().flat_map(|table| &mut table.rows).flatten() {
                    if let Json::String(text) = cell {
                        *text = same(text);
                    }
                }
            }
            Held::Directory | Held::Bytes(_) => {}
        }
    }
    files.into_iter().map(|(path, file)| (same(&path), file)).collect()
}

/// OPEN DIFFERENCE, not settled: TypeScript writes a run's event, and the sealed original of its payload, with
/// the fields in the order in which the caller named them, and Rust in the order of the schema. `fields_of_lines`
/// of `whole_store.rs` says more. So for these records alone, the order of a record's own fields is left out of
/// the comparison; every value, and the order within it, still has to be the same.
fn without_order_of_event_fields(mut files: Files) -> Files {
    let sort = |record: &mut String| {
        let fields: JsonObject = typed(js::parse(record).unwrap());
        *record = js::stringify(&fields.into_iter().collect::<BTreeMap<_, _>>());
    };
    for (path, (_, held)) in &mut files {
        match held {
            Held::Database(database, _) => {
                let events = database.tables.get_mut("events").unwrap();
                let body = events.columns.iter().position(|name| name == "body").unwrap();
                for row in &mut events.rows {
                    let Json::String(event) = &mut row[body] else {
                        panic!("an event that is not text");
                    };
                    sort(event);
                }
            }
            Held::Text(record) if path.ends_with(".payload.json") => sort(record),
            _ => {}
        }
    }
    files
}

/// The same writes leave the same rows and files: a TypeScript command line and an older daemon read them.
#[tokio::test(flavor = "local")]
async fn writes_what_typescript_writes() {
    let store = store();
    let theirs = restore(&store.files, &store.contents);
    let ours = TempDir::new();
    enter(ours.path()).await;
    let (options, _) = watched(ours.path());
    assert_switched(switch_store_to_sqlite(ours.path(), options).await);
    let Writes { scope, writes, .. } = writes();
    let clock = Rc::new(FakeClock::new());
    on_sqlite(ours.path(), &clock, async |stores| {
        for (what, input) in writes {
            make(stores, &clock, &scope, &what, input).await;
        }
    })
    .await;
    let ours = without_order_of_event_fields(comparable(ours.path()).await);
    let theirs = without_order_of_event_fields(comparable(theirs.path()).await);
    assert_same(&ours, &theirs);
}

/// Reading is not enough: the next writer continues every log and list where TypeScript stopped.
#[tokio::test(flavor = "local")]
async fn continues_a_store_that_typescript_started() {
    let store = store();
    let dir = restore(&store.files, &store.contents);
    enter(dir.path()).await;
    let recorded = writes();
    let named = |list: &str, id: &str| {
        let mut record = store.reads[list][0].clone();
        record["id"] = json!(id);
        record
    };
    let (request, artifact) = (named("requests", "req_2"), named("artifacts", "art_again"));
    let body = &store.reads["bodies"][store.reads["artifacts"][0]["id"].as_str().unwrap()];
    let more = [
        (
            "events.append",
            json!({ "type": "run.started", "runId": recorded.run, "payload": {} }),
        ),
        ("requests.put", request.clone()),
        (
            "planJournal.append",
            json!({ "type": "request.linked", "planId": "plan_1", "origin": { "kind": "api" }, "payload": { "requestId": "req_2" } }),
        ),
        ("artifacts.put", json!({ "artifact": artifact, "body": body })),
        (
            "memory.append",
            json!({ "type": "memory.forgotten", "origin": { "kind": "agent" }, "payload": { "entryId": "mem_1" } }),
        ),
    ];
    let clock = Rc::new(FakeClock::new());
    on_sqlite(dir.path(), &clock, async |stores| {
        for (what, input) in more {
            make(stores, &clock, &recorded.scope, what, input).await;
        }
    })
    .await;

    // By a connection of its own, so nothing comes from memory.
    let reads = on_sqlite(dir.path(), &clock, async |stores| read_all(stores, &recorded).await).await;
    for (name, before) in &store.reads {
        let after = &reads[name];
        match &**name {
            "events" | "requests" | "planEvents" | "artifacts" | "memoryEvents" => {
                let (before, after) = (before.as_array().unwrap(), after.as_array().unwrap());
                assert_eq!(after.len(), before.len() + 1, "{name}");
                assert_eq!(after[..before.len()], before[..], "{name}");
                let last = after.last().unwrap();
                match &**name {
                    "requests" => assert_eq!(last, &request),
                    "artifacts" => assert_eq!(last, &artifact),
                    _ => assert_eq!(last["seq"], before.len(), "{name}"),
                }
            }
            "lastSeq" => assert_eq!(after, &json!(before.as_i64().unwrap() + 1)),
            "bodies" => assert_eq!(&after["art_again"], body),
            _ => assert_eq!(after, before, "{name}"),
        }
    }
}

/// `files`, with one name for the id that the switch gave the database. It is random, and stands in the
/// database, in the marker and in the journal.
fn with_named_database(mut files: Files) -> Files {
    let id = files.values().find_map(|(_, held)| match held {
        Held::Database(database, _) => database.tables["store_binding"].rows[0][2].as_str(),
        _ => None,
    });
    let id = id.unwrap().to_owned();
    for (_, held) in files.values_mut() {
        match held {
            Held::Text(text) => *text = text.replace(&id, "{sqlite id}"),
            Held::Database(database, bytes) => {
                let bound = &mut database.tables.get_mut("store_binding").unwrap().rows[0][2];
                assert_eq!(bound, &json!(id));
                *bound = json!("{sqlite id}");
                let at = bytes.windows(id.len()).position(|bytes| bytes == id.as_bytes());
                bytes[at.unwrap()..][..id.len()].fill(0);
            }
            Held::Directory | Held::Bytes(_) => {}
        }
    }
    files
}

impl Switch {
    fn store(&self, step: &str) -> TempDir {
        restore(&self.steps[step], &self.contents)
    }

    /// The store is as TypeScript has it at `step`, with its backups.
    #[track_caller]
    fn assert_at(&self, step: &str, ours: Files) {
        let theirs = files_of(self.store(step).path());
        assert_same(&with_named_database(ours), &with_named_database(theirs));
    }

    async fn assert_switches_back(&self, dir: &str) {
        let (options, halfway) = watched(dir);
        assert_switched(switch_store_to_files(dir, options).await);
        self.assert_at("restored", halfway.take());
        self.assert_at("files-again", files_of(dir));
    }
}

/// Every record is one that TypeScript wrote, so only the id of the database is another. Halfway counts as well:
/// it is what the next start finds after a crash, and that start may be the other implementation's.
#[tokio::test(flavor = "local")]
async fn switches_to_sqlite_and_back_as_typescript_does() {
    let recorded = switch();
    let dir = recorded.store("files");
    let read = async || {
        enter(dir.path()).await;
        let stores = file_stores(dir.path(), Some(Rc::new(FakeClock::new())), None).unwrap();
        read_all(&stores, &writes()).await
    };
    let before = read().await;

    let (options, halfway) = watched(dir.path());
    assert_switched(switch_store_to_sqlite(dir.path(), options).await);
    recorded.assert_at("fenced", halfway.take());
    recorded.assert_at("sqlite", files_of(dir.path()));

    // The backup is signed with the modes of what it holds, and the umask had a part in this one.
    let mode = recorded.steps["sqlite"][SQLITE_METADATA_FILE].mode;
    set_mode(&dir.join(SQLITE_METADATA_FILE), mode);
    recorded.assert_switches_back(dir.path()).await;
    assert_reads(&read().await, &before);
}

#[tokio::test(flavor = "local")]
async fn switches_back_a_store_that_typescript_switched() {
    let recorded = switch();
    let dir = recorded.store("sqlite");
    recorded.assert_switches_back(dir.path()).await;
}
