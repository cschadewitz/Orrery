//! From packages/store/test/sqlite-recovery.test.ts. Recovery for the SQLite metadata backend (#339):
//! import from a file-backed store (rerunnable, never over history it does not know), verification as
//! the diagnosable repair state, and a process killed mid-write at random commit boundaries.
//!
//! The daemon never backs a database up or restores one, so those tests stay with the TypeScript. What
//! they say about a database that came back without its blobs, or that is not one, is checked here on a
//! copy of the file.

use std::io::{BufRead as _, BufReader};
use std::process::Stdio;
use std::rc::Rc;

use orrery_base::{ErrorCode, FakeClock, Json, json, node_path};
use orrery_core::util::hash::sha256;
use orrery_js::regexp;
use orrery_store::{ArtifactQuery, Stores, as_versioned_document_store, file_stores};
use orrery_store_format::sqlite::maintenance::{
    SqliteImportOptions, SqliteImportReport, SqliteProblem, SqliteVerifyReport, import_file_metadata_under_format_lock,
    verify_sqlite_metadata,
};
use orrery_store_format::sqlite::stores::SQLITE_METADATA_FILE;
use orrery_sys::fs::sync as fs;
use orrery_testkit::local;
use pretty_assertions::assert_eq;
use rusqlite::Connection;

use crate::sqlite_fixture::*;
use crate::support::{TempStore, assert_code, assert_refused, child, child_role};
use orrery_store_format::store_format_carryover::Hook;

/// A file-backed store with something in every seam the import moves.
async fn seeded() -> (TempStore, Stores) {
    let store = TempStore::made();
    let files = file_stores(&store.dir, Some(Rc::new(FakeClock::new())), None).unwrap();
    files
        .plan
        .plans
        .put_many(vec![plan("plan_1", "P"), plan("plan_2", "P")])
        .await
        .unwrap();
    for _ in 0..12 {
        files.events.append(run_started("run_1")).await.unwrap();
    }
    files.events.append(run_started("run_2")).await.unwrap();
    for n in 0..3 {
        let linked = request_linked("plan_1", &format!("req_{n}"));
        files.plan.journal.append(linked).await.unwrap();
    }
    put_artifact(&files, "art_1", "run_1", "one").await;
    put_artifact(&files, "art_2", "run_1", "two").await;
    (store, files)
}

async fn import(store: &TempStore) -> orrery_base::Result<SqliteImportReport> {
    import_file_metadata_under_format_lock(&store.dir, SqliteImportOptions::default()).await
}

async fn verify(store: &TempStore) -> SqliteVerifyReport {
    verify_sqlite_metadata(&store.dir).await.unwrap()
}

/// Change the database with a connection of its own.
fn change(store: &TempStore, sql: &str) {
    let raw = Connection::open(store.at(SQLITE_METADATA_FILE)).unwrap();
    raw.execute_batch(sql).unwrap();
}

async fn plan_ids(stores: &Stores) -> Vec<String> {
    let plans = stores.plan.plans.list().await.unwrap();
    plans.into_iter().map(|plan| plan.id).collect()
}

#[track_caller]
fn assert_conflict(result: orrery_base::Result<SqliteImportReport>, expected: &Json) {
    let error = assert_code(result, ErrorCode::StoreFormat);
    assert_eq!(error.detail("reason"), Some(&json!("IMPORT_CONFLICT")), "{error:?}");
    for (name, value) in expected.as_object().unwrap() {
        assert_eq!(error.detail(name), Some(value), "{error:?}");
    }
}

#[test]
fn copies_ids_order_and_timestamps_exactly_and_a_rerun_imports_only_what_is_new() {
    local(async {
        let (store, files) = seeded().await;
        let first = import(&store).await.unwrap();
        assert_eq!((first.runs, first.events_imported), (2, 13));
        assert_eq!((first.plans, first.plan_events_imported, first.artifacts), (1, 3, 2));
        assert_eq!(first.documents["plans"], 2);

        let stores = sqlite(&store.dir);
        assert_eq!(
            stores.plan.plans.list().await.unwrap(),
            files.plan.plans.list().await.unwrap()
        );
        for run in ["run_1", "run_2"] {
            assert_eq!(
                stores.events.read(run).await.unwrap(),
                files.events.read(run).await.unwrap()
            );
        }
        assert_eq!(
            stores.events.list_runs().await.unwrap(),
            files.events.list_runs().await.unwrap()
        );
        let journal = stores.plan.journal.read("plan_1").await.unwrap();
        assert_eq!(journal, files.plan.journal.read("plan_1").await.unwrap());
        let artifacts = stores.artifacts.list(ArtifactQuery::default()).await.unwrap();
        assert_eq!(artifacts, files.artifacts.list(ArtifactQuery::default()).await.unwrap());
        assert_eq!(stores.artifacts.content("art_2").await.unwrap(), "two");

        let again = import(&store).await.unwrap();
        assert_eq!((again.events_imported, again.plan_events_imported), (0, 0));
        files.events.append(run_started("run_1")).await.unwrap();
        files.plan.plans.delete("plan_2").await.unwrap();
        let more = import(&store).await.unwrap();
        assert_eq!((more.events_imported, more.documents["plans"]), (1, 1));
        assert_eq!(stores.events.read("run_1").await.unwrap().len(), 13);
        assert_eq!(plan_ids(&stores).await, ["plan_1"]);
    });
}

#[test]
fn an_interrupted_import_is_finished_by_a_rerun() {
    local(async {
        let (store, files) = seeded().await;
        import(&store).await.unwrap();
        // What a kill between transactions leaves: a run with only its first events.
        change(
            &store,
            "DELETE FROM events WHERE run_id = 'run_1' AND seq >= 5; DELETE FROM plan_events",
        );
        let again = import(&store).await.unwrap();
        assert_eq!((again.events_imported, again.plan_events_imported), (7, 3));
        let events = sqlite(&store.dir).events.read("run_1").await.unwrap();
        assert_eq!(events, files.events.read("run_1").await.unwrap());
        assert!(verify(&store).await.ok());
    });
}

#[test]
fn refuses_to_import_over_history_the_database_has_and_the_files_do_not() {
    local(async {
        let (store, files) = seeded().await;
        import(&store).await.unwrap();
        let stores = sqlite(&store.dir);
        stores.events.append(run_started("run_2")).await.unwrap();
        // The file store has also changed in ways the import would apply before reaching run_2.
        files.plan.plans.delete("plan_2").await.unwrap();
        files.events.append(run_started("run_1")).await.unwrap();
        let before = verify(&store).await;
        assert_conflict(import(&store).await, &json!({ "runId": "run_2" }));
        // Refused before any write: nothing the import would have changed has changed.
        assert_eq!(verify(&store).await, before);
        assert_eq!(plan_ids(&stores).await, ["plan_1", "plan_2"]);
        assert_eq!(stores.events.read("run_1").await.unwrap().len(), 12);
    });
}

#[test]
fn refuses_history_only_the_database_has_or_the_same_id_with_different_content_and_changes_nothing() {
    let cases = [
        // A run only the database has.
        (
            "INSERT INTO runs (run_id) VALUES ('run_x');
             INSERT INTO events (run_id, seq, id, type, body) SELECT 'run_x', 0, 'evt_x', type,
               json_set(json_set(body, '$.runId', 'run_x'), '$.id', 'evt_x') FROM events WHERE run_id = 'run_2'",
            json!({ "runId": "run_x" }),
        ),
        // An event with the same id and different content.
        (
            "UPDATE events SET body = json_set(body, '$.at', '1999-01-01T00:00:00.000Z') WHERE run_id = 'run_1' AND seq = 3",
            json!({ "runId": "run_1", "seq": 3 }),
        ),
        // A plan journal only the database has.
        (
            "INSERT INTO plan_journals (plan_id) VALUES ('plan_x')",
            json!({ "planId": "plan_x" }),
        ),
        // An artifact record only the database has.
        (
            "INSERT INTO artifacts (id, content_hash, run_id, kind, name, body) SELECT 'art_x', content_hash, run_id, kind, name, json_set(body, '$.id', 'art_x') FROM artifacts WHERE id = 'art_1'",
            json!({ "artifactId": "art_x" }),
        ),
    ];
    local(async {
        for (sql, details) in cases {
            let (store, files) = seeded().await;
            import(&store).await.unwrap();
            change(&store, sql);
            files.plan.plans.delete("plan_2").await.unwrap();
            let before = verify(&store).await;
            assert_conflict(import(&store).await, &details);
            assert_eq!(verify(&store).await, before);
        }
    });
}

#[test]
fn refuses_a_source_that_changes_while_it_is_read_and_changes_nothing() {
    local(async {
        let (store, files) = seeded().await;
        import(&store).await.unwrap();
        let before = verify(&store).await;
        let append: Hook = Rc::new(move || {
            let events = files.events.clone();
            Box::pin(async move { events.append(run_started("run_1")).await.map(|_| ()) })
        });
        let options = SqliteImportOptions {
            between_source_reads: Some(append),
            ..SqliteImportOptions::default()
        };
        let refused = import_file_metadata_under_format_lock(&store.dir, options).await;
        let error = assert_code(refused, ErrorCode::StoreWrite);
        assert_eq!(error.detail("reason"), Some(&json!("SOURCE_CHANGED")));
        assert_eq!(verify(&store).await, before);
    });
}

#[test]
fn verify_names_the_blobs_a_database_came_back_without() {
    local(async {
        let (store, _files) = seeded().await;
        import(&store).await.unwrap();
        let fresh = TempStore::made();
        let database = fs::read_file(store.at(SQLITE_METADATA_FILE)).unwrap();
        fs::write_file(fresh.at(SQLITE_METADATA_FILE), database).unwrap();
        let (original, restored) = (verify(&store).await, verify(&fresh).await);
        let counts = |report: &SqliteVerifyReport| {
            let counts = (
                report.runs,
                report.events,
                report.plans,
                report.plan_events,
                report.artifacts,
            );
            (report.documents.clone(), counts)
        };
        assert_eq!(counts(&restored), counts(&original));
        assert!(original.ok());
        // Every reference is reported, nothing is guessed.
        let missing: Vec<_> = restored
            .problems
            .iter()
            .map(|problem| (problem.kind, &problem.detail["id"]))
            .collect();
        assert_eq!(
            missing,
            [
                ("artifactBlobMissing", &json!("art_1")),
                ("artifactBlobMissing", &json!("art_2")),
            ]
        );
        fs::mkdir_all(fresh.at("artifacts/blobs")).unwrap();
        for name in fs::readdir(store.at("artifacts/blobs")).unwrap() {
            let name = format!("artifacts/blobs/{name}");
            fs::copy_file(store.at(&name), fresh.at(&name), true).unwrap();
        }
        assert!(verify(&fresh).await.ok());
        assert_eq!(sqlite(&fresh.dir).artifacts.content("art_1").await.unwrap(), "one");
    });
}

#[test]
fn verify_refuses_a_store_with_no_database_and_one_that_is_newer_or_not_a_database() {
    local(async {
        let store = TempStore::made();
        assert_code(verify_sqlite_metadata(&store.dir).await, ErrorCode::StoreFormat);
        assert_eq!(names(&store), Vec::<String>::new());

        store.write(SQLITE_METADATA_FILE, "not a database, however long it is".repeat(200));
        verify_sqlite_metadata(&store.dir).await.unwrap_err();

        let (store, _files) = seeded().await;
        import(&store).await.unwrap();
        change(&store, "PRAGMA user_version = 99");
        assert_refused(verify_sqlite_metadata(&store.dir).await, "NEWER");
    });
}

/// The TypeScript tests this rule through a restore. The daemon reaches it only through this check.
#[test]
fn verify_refuses_a_healthy_sqlite_file_that_is_not_exactly_an_orrery_metadata_database() {
    local(async {
        for (sql, reason) in [
            ("CREATE TABLE notes (id INTEGER PRIMARY KEY, text TEXT)", "FOREIGN"),
            ("PRAGMA user_version = 0", "FOREIGN"),
            (
                "PRAGMA application_id = 42; PRAGMA user_version = 1; CREATE TABLE t (x)",
                "FOREIGN",
            ),
            // Orrery's numbers, but not its tables.
            (
                "PRAGMA application_id = 1330791233; PRAGMA user_version = 1; CREATE TABLE t (x)",
                "SCHEMA_MISMATCH",
            ),
        ] {
            let store = TempStore::made();
            change(&store, sql);
            assert_refused(verify_sqlite_metadata(&store.dir).await, reason);
        }
        // An otherwise valid database with one extra object of each kind. The last name differs from
        // SQLite's own prefix only where a `LIKE` pattern would let any character stand.
        for (sql, extra) in [
            (
                "CREATE TRIGGER wipe AFTER INSERT ON events BEGIN DELETE FROM artifacts; END",
                "trigger wipe",
            ),
            ("CREATE VIEW everything AS SELECT * FROM documents", "view everything"),
            ("CREATE TABLE sqliteXnotes (x)", "table sqliteXnotes"),
        ] {
            let (store, _files) = seeded().await;
            import(&store).await.unwrap();
            change(&store, sql);
            let error = assert_refused(verify_sqlite_metadata(&store.dir).await, "SCHEMA_MISMATCH");
            assert_eq!(error.detail("missing"), Some(&json!([])));
            assert_eq!(error.detail("unexpected"), Some(&json!([extra])));
        }
    });
}

/// Every path under `dir` with its kind or size, its time and its mode.
fn tree(dir: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut names = fs::readdir(dir).unwrap();
    names.sort();
    for name in names {
        let path = node_path::join(&[dir, &name]);
        let info = fs::stat(&path).unwrap();
        let size = if info.is_directory() {
            "dir".to_owned()
        } else {
            info.size.to_string()
        };
        found.push(format!("{path} {size} {} {}", info.mtime_ms(), info.mode));
        if info.is_directory() {
            found.extend(tree(&path));
        }
    }
    found
}

#[test]
fn verify_writes_nothing_anywhere_in_the_store() {
    local(async {
        let (store, _files) = seeded().await;
        import(&store).await.unwrap();
        let before = tree(&store.dir);
        assert!(verify(&store).await.ok());
        // SQLite itself creates its WAL coordination files (an empty `-wal` and the `-shm` index) when
        // a reader opens a WAL database nobody else has open; a reader cannot remove them safely, and
        // the next writer's clean close does. Nothing else, data or metadata, changes.
        let mut after = tree(&store.dir);
        after.retain(|line| !regexp!(r"metadata\.sqlite-(wal 0|shm \d+) ").test(line));
        assert_eq!(after, before);
    });
}

#[test]
fn verify_reports_a_blob_whose_bytes_no_longer_match_its_hash() {
    local(async {
        let (store, _files) = seeded().await;
        import(&store).await.unwrap();
        let hash = sha256("one");
        store.write(&format!("artifacts/blobs/{hash}"), "tampered");
        let problems = verify(&store).await.problems;
        let [SqliteProblem { kind, detail }] = problems.as_slice() else {
            panic!("{problems:?}");
        };
        assert_eq!(*kind, "artifactBlobMismatch");
        assert_eq!(json!(detail), json!({ "id": "art_1", "contentHash": hash }));
    });
}

/// Writes to a SQLite metadata store until it is killed. After each write is acknowledged it prints
/// one line, so the parent knows exactly which writes the store promised before the kill.
async fn write_until_killed(dir: &str, tag: &str) {
    let stores = sqlite(dir);
    let plans = as_versioned_document_store(stores.plan.plans.clone()).unwrap();
    let ack = |line: String| println!("{line}");
    // The test runner may have begun a line.
    ack(String::new());
    for n in 0..u32::MAX {
        loop {
            let mut current = plans.get_versioned("plan_counter").await.unwrap().unwrap();
            let next = (current.doc.name.parse::<i64>().unwrap() + 1).to_string();
            current.doc.name = next.clone();
            let written = plans.put_if_version(current.doc, Some(&current.version)).await;
            if written.unwrap().ok() {
                ack(format!("counter {next}"));
                break;
            }
        }
        let op = format!("{tag}-{n}");
        stores
            .plan
            .journal
            .append(request_linked("plan_ops", &op))
            .await
            .unwrap();
        ack(format!("journal {op}"));
        let event = stores.events.append(run_started("run_crash")).await.unwrap();
        ack(format!("event {}", event.seq));
        put_artifact(&stores, &format!("art_{op}"), "run_crash", &format!("artifact {op}")).await;
        ack(format!("artifact art_{op}"));
    }
}

#[derive(Default)]
struct Acknowledged {
    counter: i64,
    journal: Vec<String>,
    events: i64,
    artifacts: Vec<String>,
}

#[test]
fn keeps_every_acknowledged_write_with_no_duplicate_or_dangling_one_across_repeated_kills() {
    if let Some(role) = child_role() {
        let (tag, dir) = role.split_once(' ').unwrap();
        return local(write_until_killed(dir, tag));
    }
    let store = TempStore::made();
    local(async {
        sqlite(&store.dir)
            .plan
            .plans
            .put(plan("plan_counter", "0"))
            .await
            .unwrap()
    });
    let mut acked = Acknowledged {
        events: -1,
        ..Acknowledged::default()
    };
    let name =
        "sqlite_recovery::keeps_every_acknowledged_write_with_no_duplicate_or_dangling_one_across_repeated_kills";
    for round in 0..4 {
        let after = 15 + std::time::SystemTime::UNIX_EPOCH.elapsed().unwrap().subsec_micros() % 40;
        let mut writer = child(name, &format!("r{round} {}", store.dir));
        let mut writer = writer.stdout(Stdio::piped()).spawn().unwrap();
        let mut lines = 0;
        // What it acknowledged before the kill landed is still read after it.
        for line in BufReader::new(writer.stdout.take().unwrap()).lines() {
            let line = line.unwrap();
            let Some((kind, value)) = line.split_once(' ') else {
                continue;
            };
            match kind {
                "counter" => acked.counter = value.parse().unwrap(),
                "journal" => acked.journal.push(value.to_owned()),
                "event" => acked.events = value.parse().unwrap(),
                "artifact" => acked.artifacts.push(value.to_owned()),
                _ => continue,
            }
            lines += 1;
            if lines == after {
                writer.kill().unwrap();
            }
        }
        assert!(!writer.wait().unwrap().success());
        assert!(lines >= after);
    }

    local(async {
        let stores = sqlite(&store.dir);
        let counter: i64 = stores
            .plan
            .plans
            .get("plan_counter")
            .await
            .unwrap()
            .unwrap()
            .name
            .parse()
            .unwrap();
        // The kill can land after a commit and before its acknowledgement: at most one more.
        assert!(
            (0..=1).contains(&(counter - acked.counter)),
            "{counter} {}",
            acked.counter
        );
        let journal = stores.plan.journal.read("plan_ops").await.unwrap();
        let ops: Vec<_> = journal
            .iter()
            .map(|event| json!(event)["payload"]["requestId"].clone())
            .collect();
        let once: std::collections::HashSet<_> = ops.iter().map(Json::to_string).collect();
        assert_eq!(once.len(), ops.len());
        for op in &acked.journal {
            assert!(ops.contains(&json!(op)), "{op}");
        }
        let events = stores.events.read("run_crash").await.unwrap();
        assert!(events.iter().map(|event| event.seq).eq(0..events.len() as i64));
        assert!(events.len() as i64 > acked.events);
        for id in &acked.artifacts {
            let content = stores.artifacts.content(id).await.unwrap();
            assert_eq!(content, id.replacen("art_", "artifact ", 1));
        }
        let report = verify(&store).await;
        assert_eq!(report.problems, []);
        // A kill between a blob and its index row leaves at most an unreferenced blob per round, never
        // a dangling row.
        assert!(report.unreferenced_blobs.len() <= 4, "{:?}", report.unreferenced_blobs);
    });
}
