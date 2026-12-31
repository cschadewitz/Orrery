//! From packages/store/test/sqlite-store.test.ts. What the SQLite metadata backend (#339) promises
//! beyond the shared conformance suite: real processes racing on one database, durability across
//! reopen, schema versioning, bounded busy handling, code-unit id order, and the optimistic unit of
//! work. A list in a unit of work that another connection commits into is tested beside the unit of
//! work's source.

use orrery_base::{ErrorCode, OrreryError, Result, json, node_path, system_clock};
use orrery_js::string;
use orrery_model::{Artifact, Risk};
use orrery_schema::Parse;
use orrery_store::{
    ArtifactQuery, Document, DocumentQuery, DocumentStore as _, EventStore as _, ObservationLimits,
    VersionedDocumentStore as _, as_versioned_document_store, run_unit_of_work,
};
use orrery_store_format::sqlite::database::{SqliteDatabase, SqliteOptions, sqlite_error};
use orrery_store_format::sqlite::documents::SqliteDocumentStore;
use orrery_store_format::sqlite::events::SqliteEventStore;
use orrery_store_format::sqlite::schema::SQLITE_MIGRATIONS;
use orrery_store_format::sqlite::stores::{SQLITE_METADATA_FILE, SqliteStoresOptions, sqlite_stores};
use orrery_sys::fs::sync as fs;
use orrery_testkit::local;
use pretty_assertions::assert_eq;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};

use crate::sqlite_fixture::*;
use crate::support::{TempStore, assert_code, assert_refused, child, child_role, typed};

fn database(store: &TempStore) -> String {
    store.at(SQLITE_METADATA_FILE)
}

fn open(store: &TempStore) -> SqliteDatabase {
    SqliteDatabase::new(&database(store), SqliteOptions::default()).unwrap()
}

/// Race on one SQLite metadata database: compare-and-swap a shared counter and append to a shared run
/// and plan, 15 times each.
async fn race(dir: &str, prefix: &str) {
    let stores = sqlite(dir);
    let plans = as_versioned_document_store(stores.plan.plans.clone()).unwrap();
    for n in 0..15 {
        loop {
            let mut current = plans.get_versioned("plan_counter").await.unwrap().unwrap();
            current.doc.name = (current.doc.name.parse::<i64>().unwrap() + 1).to_string();
            let written = plans.put_if_version(current.doc, Some(&current.version)).await;
            if written.unwrap().ok() {
                break;
            }
        }
        stores.events.append(run_started("run_shared")).await.unwrap();
        let linked = request_linked("plan_shared", &format!("req_{prefix}{n}"));
        stores.plan.journal.append(linked).await.unwrap();
    }
}

#[test]
fn keeps_every_cas_increment_event_and_journal_entry_two_real_child_processes_write() {
    if let Some(role) = child_role() {
        let (prefix, dir) = role.split_once(' ').unwrap();
        return local(race(dir, prefix));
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
    let name = "sqlite_store::keeps_every_cas_increment_event_and_journal_entry_two_real_child_processes_write";
    let writers = ["a", "b"].map(|prefix| child(name, &format!("{prefix} {}", store.dir)).spawn().unwrap());
    for mut writer in writers {
        assert!(writer.wait().unwrap().success());
    }
    local(async {
        let stores = sqlite(&store.dir);
        assert_eq!(stores.plan.plans.get("plan_counter").await.unwrap().unwrap().name, "30");
        let events = stores.events.read("run_shared").await.unwrap();
        assert!(events.iter().map(|event| event.seq).eq(0..30));
        let linked = stores.plan.journal.read("plan_shared").await.unwrap();
        assert!(linked.iter().map(|event| event.seq).eq(0..30));
    });
}

#[test]
fn reads_back_everything_after_the_connection_closes_and_the_database_is_reopened() {
    let store = TempStore::made();
    local(async {
        let first = sqlite(&store.dir);
        let plans = vec![plan("plan_a", "P"), plan("plan_b", "P")];
        first.plan.plans.put_many(plans.clone()).await.unwrap();
        first.events.append(run_started("run_1")).await.unwrap();
        first
            .plan
            .journal
            .append(request_linked("plan_a", "req_1"))
            .await
            .unwrap();
        put_artifact(&first, "art_1", "run_1", "kept").await;
        drop(first);

        let again = sqlite(&store.dir);
        assert_eq!(again.plan.plans.list().await.unwrap(), plans);
        assert_eq!(kinds(&again.events.read("run_1").await.unwrap()), ["run.started"]);
        assert_eq!(again.events.list_runs().await.unwrap(), ["run_1"]);
        assert_eq!(again.plan.journal.list_plans().await.unwrap(), ["plan_a"]);
        assert_eq!(again.artifacts.content("art_1").await.unwrap(), "kept");
        let query = ArtifactQuery {
            run_id: Some("run_1".to_owned()),
            ..ArtifactQuery::default()
        };
        let artifacts = again.artifacts.list(query).await.unwrap();
        assert_eq!(artifacts, [artifact("art_1", "run_1", "kept")]);
    });
}

/// From packages/store/test/artifact-index.test.ts.
#[test]
fn refuses_an_artifact_it_could_not_read_back_and_still_reads_the_others() {
    let store = TempStore::made();
    local(async {
        let stores = sqlite(&store.dir);
        put_artifact(&stores, "art_before", "run_1", "kept").await;
        let mut odd = artifact("art_odd", "run_1", "odd");
        odd.kind = "Test Report".to_owned();
        let refused = stores.artifacts.put(odd, b"odd".to_vec()).await.unwrap_err();
        assert_eq!(refused.code(), &ErrorCode::ArtifactInvalid);
        let message = "artifact art_odd cannot be recorded: kind: artifact kinds are kebab-case";
        assert_eq!(refused.message(), message);
        let listed = stores.artifacts.list(ArtifactQuery::default()).await.unwrap();
        assert_eq!(listed, [artifact("art_before", "run_1", "kept")]);
        assert_eq!(stores.artifacts.content("art_before").await.unwrap(), "kept");
    });
}

#[test]
fn refuses_a_database_written_by_a_newer_schema_and_names_both_versions() {
    let store = TempStore::made();
    drop(sqlite(&store.dir));
    let raw = Connection::open(database(&store)).unwrap();
    raw.execute_batch("PRAGMA user_version = 99").unwrap();
    drop(raw);
    let error = assert_refused(sqlite_stores(&store.dir, SqliteStoresOptions::default()), "NEWER");
    assert_eq!(error.detail("schema"), Some(&json!(99)));
    assert_eq!(error.detail("supported"), Some(&json!(SQLITE_MIGRATIONS.len())));
}

#[test]
fn refuses_a_newer_database_before_changing_anything_about_it_journal_mode_included() {
    let store = TempStore::made();
    let file = database(&store);
    let raw = Connection::open(&file).unwrap();
    raw.execute_batch("CREATE TABLE t (x); PRAGMA user_version = 99")
        .unwrap();
    drop(raw);
    // It carries no application id either, and that is looked at first.
    assert_refused(SqliteDatabase::new(&file, SqliteOptions::default()), "FOREIGN");
    let after = Connection::open(&file).unwrap();
    let mode: String = after.query_row("PRAGMA journal_mode", [], |row| row.get(0)).unwrap();
    assert_eq!(mode, "delete");
    assert!(!fs::exists(format!("{file}-wal")));
}

/// From sqlite-recovery.test.ts: a healthy SQLite file that is not Orrery metadata.
#[test]
fn refuses_another_programs_database_before_changing_anything() {
    let store = TempStore::made();
    let file = database(&store);
    let raw = Connection::open(&file).unwrap();
    raw.execute_batch("CREATE TABLE notes (id INTEGER PRIMARY KEY, text TEXT)")
        .unwrap();
    drop(raw);
    let before = fs::read_file(&file).unwrap();
    assert_refused(SqliteDatabase::new(&file, SqliteOptions::default()), "FOREIGN");
    assert_eq!(fs::read_file(&file).unwrap(), before);
}

#[test]
fn bounds_an_event_observation_in_sql_before_reading_any_event_body() {
    let store = TempStore::made();
    let db = open(&store);
    let events = SqliteEventStore::new(db.clone(), system_clock());
    let observations = events.observations().unwrap();
    local(async {
        for _ in 0..5 {
            events.append(run_started("run_big")).await.unwrap();
        }
        let limits = |max_events, max_bytes| ObservationLimits { max_events, max_bytes };
        let observed = observations.read_observation("run_big", limits(5, 1_000_000)).await;
        assert_eq!(observed.unwrap().events.len(), 5);
        // The bodies no longer parse, so a read of any of them fails in another way than its bounds.
        let damage = "UPDATE events SET body = replace(body, '{', '!')";
        db.write(|db| db.execute(damage, []).map_err(OrreryError::foreign))
            .await
            .unwrap();
        for (limits, what) in [(limits(4, 1_000_000), "event"), (limits(100, 200), "byte")] {
            let error = assert_code(
                observations.read_observation("run_big", limits).await.map(|_| ()),
                ErrorCode::RunState,
            );
            assert_eq!(error.message(), format!("Event observation exceeds its {what} limit"));
        }
        let error = observations
            .read_observation("run_big", limits(5, 1_000_000))
            .await
            .map(|_| ())
            .unwrap_err();
        assert!(!error.message().contains("limit"), "{error:?}");
    });
    db.close();
}

#[test]
fn a_write_blocked_by_another_connections_lock_times_out_and_succeeds_after() {
    let store = TempStore::made();
    let options = SqliteOptions {
        busy_deadline_ms: Some(150),
        ..SqliteOptions::default()
    };
    let db = SqliteDatabase::new(&database(&store), options).unwrap();
    let holder = Connection::open(database(&store)).unwrap();
    holder.execute_batch("BEGIN IMMEDIATE").unwrap();
    let insert = |db: &Connection| {
        let insert = "INSERT INTO runs (run_id) VALUES ('r')";
        db.execute(insert, []).map_err(OrreryError::foreign)
    };
    local(async {
        let started = std::time::Instant::now();
        assert_code(db.write(insert).await, ErrorCode::StoreLockTimeout);
        assert!(started.elapsed().as_millis() >= 150);
        holder.execute_batch("ROLLBACK").unwrap();
        db.write(insert).await.unwrap();
    });
    db.close();
}

#[test]
fn a_closed_store_refuses_work_instead_of_reopening_behind_the_callers_back() {
    let store = TempStore::made();
    let stores = sqlite_stores(&store.dir, SqliteStoresOptions::default()).unwrap();
    stores.close.as_ref().unwrap()();
    assert_code(local(stores.plan.plans.get("x")), ErrorCode::StoreWrite);
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Doc {
    id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    flag: Option<orrery_base::Json>,
    /// `Some(null)` when it is there.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present")]
    v: Option<orrery_base::Json>,
}

fn present<'de, D: serde::Deserializer<'de>>(value: D) -> std::result::Result<Option<orrery_base::Json>, D::Error> {
    orrery_base::Json::deserialize(value).map(Some)
}

impl Document for Doc {
    fn id(&self) -> &str {
        &self.id
    }
}

impl Parse for Doc {
    fn parse(value: &orrery_base::Json) -> Result<Self, orrery_schema::ZodError> {
        Ok(orrery_js::json::from_value(value.clone()).unwrap())
    }
}

#[test]
fn orders_ids_by_utf_16_code_unit_not_by_utf_8_byte_in_queries_and_cursors() {
    let store = TempStore::made();
    let docs = SqliteDocumentStore::<Doc>::new(open(&store), "ids");
    let ids = ["\u{ffff}", "\u{10000}", "a", "\u{e000}"];
    let mut expected = ids.to_vec();
    expected.sort_by(|a, b| string::compare(a, b));
    assert_eq!(expected, ["a", "\u{10000}", "\u{e000}", "\u{ffff}"]);
    let found = async |after: Option<&str>| {
        let query = DocumentQuery {
            after: after.map(str::to_owned),
            ..DocumentQuery::default()
        };
        let page = docs.query(query).await.unwrap();
        page.items.into_iter().map(|doc| doc.id).collect::<Vec<_>>()
    };
    local(async {
        let put = ids.map(|id| Doc {
            id: id.to_owned(),
            ..Doc::default()
        });
        docs.put_many(put.to_vec()).await.unwrap();
        assert_eq!(found(None).await, expected);
        assert_eq!(found(Some("\u{10000}")).await, expected[2..]);
    });
    docs.collection.db.close();
}

/// Half a surrogate pair, which a JavaScript string can hold and SQLite's text cannot.
fn half() -> String {
    let half = orrery_js::json::parse(r#""\ud83d""#).unwrap();
    half.as_str().unwrap().to_owned()
}

#[test]
fn finds_an_artifact_by_a_name_with_half_a_surrogate_pair_stored_as_node_sqlite_stores_it() {
    let store = TempStore::made();
    let name = format!("icon {}", half());
    let named = Artifact {
        name: name.clone(),
        ..artifact("art_1", "run_1", "one")
    };
    local(async {
        let stores = sqlite(&store.dir);
        stores.artifacts.put(named.clone(), b"one".to_vec()).await.unwrap();
        put_artifact(&stores, "art_2", "run_1", "two").await;
        let query = ArtifactQuery {
            name: Some(name),
            ..ArtifactQuery::default()
        };
        // Its record is whole: only the column that is searched has the replacement character.
        assert_eq!(stores.artifacts.list(query).await.unwrap(), [named]);
    });
    let raw = Connection::open(database(&store)).unwrap();
    let column = "SELECT name FROM artifacts WHERE id = 'art_1'";
    let column: String = raw.query_row(column, [], |row| row.get(0)).unwrap();
    assert_eq!(column, "icon \u{fffd}");
}

#[test]
fn finds_a_document_by_an_id_with_half_a_surrogate_pair_and_orders_it_by_the_code_unit_it_has() {
    let store = TempStore::made();
    let docs = SqliteDocumentStore::<Doc>::new(open(&store), "halves");
    let doc = Doc {
        id: half(),
        ..Doc::default()
    };
    local(async {
        docs.put(doc.clone()).await.unwrap();
        assert_eq!(docs.get(&doc.id).await.unwrap(), Some(doc.clone()));
        let stored = docs.collection.db.read(|db| {
            let columns = "SELECT id, sort_key FROM documents";
            db.query_row(columns, [], |row| Ok((row.get(0)?, row.get(1)?)))
                .map_err(OrreryError::foreign)
        });
        let stored: (String, String) = stored.await.unwrap();
        assert_eq!(stored, ("\u{fffd}".to_owned(), "d83d".to_owned()));
        docs.delete(&doc.id).await.unwrap();
        assert_eq!(docs.list().await.unwrap(), []);
    });
    docs.collection.db.close();
}

#[test]
fn typed_queries_match_json_types_exactly() {
    let store = TempStore::made();
    let docs = SqliteDocumentStore::<Doc>::new(open(&store), "typed");
    let found = async |field: &'static str, value: orrery_base::Json| {
        let query = DocumentQuery {
            r#where: vec![(field, value)],
            ..DocumentQuery::default()
        };
        let page = docs.query(query).await.unwrap();
        page.items.into_iter().map(|doc| doc.id).collect::<Vec<_>>()
    };
    local(async {
        let put = [
            json!({ "id": "a", "flag": true, "v": null }),
            json!({ "id": "b", "flag": 1 }),
            json!({ "id": "c", "flag": false }),
        ];
        docs.put_many(put.map(typed).to_vec()).await.unwrap();
        assert_eq!(found("flag", json!(true)).await, ["a"]);
        assert_eq!(found("flag", json!(1)).await, ["b"]);
        assert_eq!(found("flag", json!(false)).await, ["c"]);
        // `null` is not missing.
        assert_eq!(found("v", json!(null)).await, ["a"]);
    });
    docs.collection.db.close();
}

#[test]
fn a_unit_of_work_reads_its_own_staged_writes_and_nothing_is_visible_outside_until_it_commits() {
    let store = TempStore::made();
    let first = plan("plan_1", "P");
    local(async {
        let (stores, outside) = (sqlite(&store.dir), sqlite(&store.dir));
        let failed = run_unit_of_work(&stores, async |tx| {
            tx.plans.put(first.clone()).await?;
            assert_eq!(tx.plans.get("plan_1").await?, Some(first.clone()));
            assert_eq!(tx.plans.list().await?, std::slice::from_ref(&first));
            assert_eq!(outside.plan.plans.get("plan_1").await?, None);
            // This does not parse, so the commit fails and nothing is written.
            let mut unreadable = first.clone();
            unreadable.id = "plan_2".to_owned();
            unreadable.key = "Not a key".to_owned();
            tx.plans.put(unreadable).await
        });
        failed.await.unwrap_err();
        assert_eq!(outside.plan.plans.get("plan_1").await.unwrap(), None);
        run_unit_of_work(&stores, async |tx| tx.plans.put(first.clone()).await)
            .await
            .unwrap();
        assert_eq!(outside.plan.plans.get("plan_1").await.unwrap(), Some(first));
    });
}

#[test]
fn a_unit_of_work_refuses_to_commit_over_a_document_it_read_that_another_writer_changed() {
    let store = TempStore::made();
    local(async {
        let (stores, other) = (sqlite(&store.dir), sqlite(&store.dir));
        stores.plan.plans.put(plan("plan_1", "before")).await.unwrap();
        let ran = run_unit_of_work(&stores, async |tx| {
            let mut current = tx.plans.get("plan_1").await?.unwrap();
            other.plan.plans.put(plan("plan_1", "concurrent")).await?;
            current.name = "derived".to_owned();
            tx.plans.put(current).await?;
            let risk = json!({
                "id": "risk_1", "key": "risk-1", "planId": "plan_1", "title": "R", "likelihood": 1, "impact": 1,
                "origin": { "kind": "api" }, "createdAt": "t", "updatedAt": "t",
            });
            tx.risks.put(Risk::parse(&risk)?).await
        });
        let error = assert_code(ran.await, ErrorCode::RevisionStale);
        let details = json!({ "unitOfWork": true, "collection": "plans", "id": "plan_1" });
        assert_eq!(error.details().map(|details| json!(details)), Some(details));
        assert_eq!(stores.plan.plans.list().await.unwrap(), [plan("plan_1", "concurrent")]);
        assert_eq!(stores.plan.risks.list().await.unwrap(), []);
    });
}

#[test]
fn a_unit_of_work_refuses_to_commit_after_a_list_it_made_was_changed_by_another_writer() {
    let store = TempStore::made();
    local(async {
        let (stores, other) = (sqlite(&store.dir), sqlite(&store.dir));
        let ran = run_unit_of_work(&stores, async |tx| {
            let existing = tx.plans.list().await?.len();
            other.plan.plans.put(plan("plan_new", "P")).await?;
            tx.plans.put(plan(&format!("plan_{existing}"), "P")).await
        });
        assert_code(ran.await, ErrorCode::RevisionStale);
        assert_eq!(stores.plan.plans.list().await.unwrap(), [plan("plan_new", "P")]);
    });
}

#[test]
fn compare_and_swap_inside_the_unit_sees_staged_state_and_commits_with_it() {
    let store = TempStore::made();
    local(async {
        let stores = sqlite(&store.dir);
        stores.plan.plans.put(plan("plan_1", "0")).await.unwrap();
        let ran = run_unit_of_work(&stores, async |tx| {
            let plans = as_versioned_document_store(tx.plans)?;
            let version = plans.get_versioned("plan_1").await?.unwrap().version;
            assert!(plans.put_if_version(plan("plan_1", "1"), Some(&version)).await?.ok());
            assert!(!plans.put_if_version(plan("plan_1", "x"), Some(&version)).await?.ok());
            assert!(plans.put_if_version(plan("plan_2", "P"), None).await?.ok());
            Ok(())
        });
        ran.await.unwrap();
        let committed = [plan("plan_1", "1"), plan("plan_2", "P")];
        assert_eq!(stores.plan.plans.list().await.unwrap(), committed);
    });
}

#[test]
fn makes_the_directory_of_a_new_database() {
    let store = TempStore::new();
    let file = node_path::join(&[&store.dir, "nested", SQLITE_METADATA_FILE]);
    SqliteDatabase::new(&file, SqliteOptions::default()).unwrap().close();
    assert!(fs::exists(file));
}

/// Audit lines, logs and the coordinator's journal show an error's `code`.
#[test]
fn an_error_of_sqlites_has_the_code_that_node_gives_it() {
    let database = Connection::open_in_memory().unwrap();
    let error = sqlite_error(database.execute("insert into absent values (1)", ()).unwrap_err());
    assert_eq!(error.message(), "no such table: absent");
    assert_eq!(error.errno(), Some("ERR_SQLITE_ERROR"));
    assert_eq!(error.code().as_str(), "INTERNAL");
}

#[test]
fn names_a_database_that_cannot_be_opened_as_sqlite_does() {
    let store = TempStore::made();
    let folder = database(&store);
    fs::mkdir(&folder).unwrap();
    let refused = SqliteDatabase::new(&folder, SqliteOptions::default()).err().unwrap();
    assert_eq!(refused.message(), "unable to open database file");
}
