//! From packages/store/test/store-backend.test.ts. Which metadata backend a store runs on (#339): the
//! SQLite store format, the offline switch from files (backup, import, verify, then the marker), and
//! the refusals that keep one populated store from ever being opened by both backends. The registry of
//! writers alone is tested beside it, in orrery-store.
//!
//! The daemon never restores a database, so opening again after a restore is checked here with the
//! database's own bytes put back.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use orrery_base::{json, node_path};
use orrery_js::json::{parse, stringify};
use orrery_js::regexp;
use orrery_model::OrreryEventInput;
use orrery_store::{
    SQLITE_STORE_CAPABILITIES, SQLITE_STORE_FORMAT_EPOCH, STORE_FORMAT_FILE, STORE_SWITCH_FILE, STORE_WRITERS_DIR,
    StoreBackend, file_stores, hold_store_writer, recorded_store_backend,
};
use orrery_store_format::sqlite::database::SqliteOptions;
use orrery_store_format::sqlite::stores::{SQLITE_METADATA_FILE, SqliteStoresOptions, sqlite_stores};
use orrery_store_format::store_format::{
    Injected, STORE_FORMAT_EPOCH, STORE_FORMAT_HISTORY, StoreFormatMode, StoreFormatOptions, StoreFormatStatus,
    enter_store_format, read_store_format,
};
use orrery_store_format::store_format_carryover::{STORE_FORMAT_BACKUP_DIR, STORE_FORMAT_BACKUP_MANIFEST};
use orrery_store_format::store_format_switch::{SwitchHooks, SwitchOptions, SwitchOutcome, switch_store_to_sqlite};
use orrery_sys::fs::sync as fs;
use orrery_sys::{os, process};
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::sqlite_fixture::{names, run_started, sqlite};
use crate::support::{TempStore, assert_refused, files_in, hook, typed};
use crate::switch_fixture::{enter, files, inspect, is_lock, run_created, switch_options, switched, with_hooks};

fn step_started(n: usize) -> OrreryEventInput {
    let payload = json!({ "stepRunId": format!("step_{n}"), "inputArtifactIds": [] });
    typed(json!({ "type": "step.started", "runId": "run_a", "payload": payload }))
}

/// A store this Orrery opened on files, holding one run with a few events.
async fn populated() -> TempStore {
    let store = TempStore::new();
    enter(&store.dir).await.unwrap();
    let events = files(&store.dir).events;
    events.append(run_created("run_a")).await.unwrap();
    for n in 0..5 {
        events.append(step_started(n)).await.unwrap();
    }
    store
}

async fn to_sqlite(store: &TempStore) -> orrery_base::Result<SwitchOutcome> {
    switch_store_to_sqlite(&store.dir, switch_options()).await
}

/// Every file's bytes except lock files, for "nothing was changed" checks.
fn contents(store: &TempStore) -> BTreeMap<String, Vec<u8>> {
    let mut contents = files_in(&store.dir);
    contents.retain(|path, _| !is_lock(path));
    contents
}

fn on_files(store: &TempStore) -> bool {
    recorded_store_backend(&store.dir) == Some(StoreBackend::File)
}

fn unselected() -> SqliteStoresOptions {
    SqliteStoresOptions {
        unselected: true,
        ..SqliteStoresOptions::default()
    }
}

fn read_only() -> SqliteStoresOptions {
    let database = SqliteOptions {
        read_only: true,
        ..SqliteOptions::default()
    };
    SqliteStoresOptions {
        database,
        ..SqliteStoresOptions::default()
    }
}

#[test]
fn gives_sqlite_stores_a_format_of_their_own_that_no_released_orrery_opens() {
    assert_eq!(SQLITE_STORE_FORMAT_EPOCH, format!("{STORE_FORMAT_EPOCH}-sqlite"));
    assert!(regexp!(r"^[a-z0-9-]{1,64}$").test(SQLITE_STORE_FORMAT_EPOCH));
    // Every release so far opens only the epochs in its history; this one is in none of them, so each
    // refuses it as newer than it can open, rather than reading the stale files.
    let known = STORE_FORMAT_HISTORY.map(|release| release.epoch);
    assert!(!known.contains(&SQLITE_STORE_FORMAT_EPOCH));
}

#[test]
fn switches_a_populated_store_to_sqlite_after_a_backup_and_opens_it_on_sqlite_from_then_on() {
    local(async {
        let store = populated().await;
        let before = files(&store.dir).events.read("run_a").await.unwrap();
        let (epoch, backup) = switched(to_sqlite(&store).await);
        assert_eq!(epoch, SQLITE_STORE_FORMAT_EPOCH);
        // The backup is the whole store as it was on files.
        assert!(backup.starts_with(&store.at(STORE_FORMAT_BACKUP_DIR)));
        let manifest = fs::read_text(node_path::join(&[&backup, STORE_FORMAT_BACKUP_MANIFEST])).unwrap();
        let manifest = parse(&manifest).unwrap();
        assert_eq!(manifest["from"], json!(STORE_FORMAT_EPOCH));
        assert_eq!(manifest["to"], json!(SQLITE_STORE_FORMAT_EPOCH));
        assert!(!fs::readdir(node_path::join(&[&backup, "runs"])).unwrap().is_empty());
        let marker = read_store_format(&store.dir).await.unwrap().unwrap();
        assert_eq!(
            (marker.epoch.as_str(), marker.backup),
            (SQLITE_STORE_FORMAT_EPOCH, Some(backup))
        );
        assert_eq!(recorded_store_backend(&store.dir), Some(StoreBackend::Sqlite));

        // Startup keeps the SQLite format, recording the newer writer, and says which backend.
        let newer = |mode| enter_store_format(&store.dir, StoreFormatOptions::new("0.8.1", mode));
        let entered = newer(StoreFormatMode::Write).await.unwrap();
        assert_eq!(entered.status, StoreFormatStatus::Current);
        assert_eq!(
            (entered.epoch, entered.backend),
            (SQLITE_STORE_FORMAT_EPOCH, StoreBackend::Sqlite)
        );
        let marker = read_store_format(&store.dir).await.unwrap().unwrap();
        assert_eq!(
            (marker.epoch.as_str(), &*marker.written_by),
            (SQLITE_STORE_FORMAT_EPOCH, "0.8.1")
        );
        assert_eq!(
            newer(StoreFormatMode::Read).await.unwrap().backend,
            StoreBackend::Sqlite
        );

        let stores = sqlite(&store.dir);
        assert_eq!(stores.capabilities, Some(SQLITE_STORE_CAPABILITIES));
        assert_eq!(stores.events.read("run_a").await.unwrap(), before);
        drop(stores);
        // The file metadata left beside the database is no longer current, and is never opened.
        assert_refused(file_stores(&store.dir, None, None), "OTHER_BACKEND");
        // A second switch has nothing to do.
        let current = SwitchOutcome::Current {
            epoch: SQLITE_STORE_FORMAT_EPOCH,
        };
        assert_eq!(to_sqlite(&store).await.unwrap(), current);
    });
}

#[test]
fn never_runs_a_workspace_on_a_database_its_store_has_not_switched_to() {
    local(async {
        let store = populated().await;
        assert_refused(
            sqlite_stores(&store.dir, SqliteStoresOptions::default()),
            "OTHER_BACKEND",
        );
        // Maintenance that builds a database beside the files says so.
        let mirror = sqlite_stores(&store.dir, unselected()).unwrap();
        mirror.close.as_ref().unwrap()();
        assert!(on_files(&store));
    });
}

#[test]
fn opens_a_switched_store_read_only_for_checks_that_must_change_nothing() {
    local(async {
        let store = populated().await;
        switched(to_sqlite(&store).await);
        let stores = sqlite_stores(&store.dir, read_only()).unwrap();
        assert_eq!(stores.events.read("run_a").await.unwrap().len(), 6);
        stores.events.append(run_started("run_a")).await.unwrap_err();
        stores.close.as_ref().unwrap()();
    });
}

#[test]
fn refuses_on_windows_while_store_format_changes_are_refused_there_changing_nothing() {
    local(async {
        let store = populated().await;
        let before = contents(&store);
        let windows = SwitchOptions {
            injected: Injected {
                platform: Some("win32"),
                ..Injected::default()
            },
            ..switch_options()
        };
        assert_refused(switch_store_to_sqlite(&store.dir, windows).await, "UNDURABLE");
        assert_eq!(contents(&store), before);
        assert!(on_files(&store));
    });
}

#[test]
fn switches_only_a_store_in_this_orrerys_file_format() {
    local(async {
        let old = populated().await;
        let epoch = STORE_FORMAT_HISTORY[0].epoch;
        let marker = json!({ "format": 1, "epoch": epoch, "writtenBy": "0.6.0", "updatedAt": "x" });
        old.write(STORE_FORMAT_FILE, stringify(&marker));
        let before = contents(&old);
        assert_refused(to_sqlite(&old).await, "SWITCH_REFUSED");
        assert_eq!(contents(&old), before);

        let unmarked = TempStore::new();
        files(&unmarked.dir).events.append(run_created("run_a")).await.unwrap();
        assert_refused(to_sqlite(&unmarked).await, "SWITCH_REFUSED");
        assert_eq!(read_store_format(&unmarked.dir).await.unwrap(), None);
    });
}

#[test]
fn stays_on_files_when_the_store_is_written_during_the_switch() {
    local(async {
        let store = populated().await;
        // Another writer lands after the import: the database would be missing it.
        let events = files(&store.dir).events;
        let hooks = SwitchHooks {
            prepared: Some(Rc::new(move || {
                let events = events.clone();
                Box::pin(async move { events.append(run_started("run_a")).await.map(|_| ()) })
            })),
            ..SwitchHooks::default()
        };
        assert_refused(switch_store_to_sqlite(&store.dir, with_hooks(hooks)).await, "BUSY");
        let marker = read_store_format(&store.dir).await.unwrap().unwrap();
        assert_eq!(marker.epoch, STORE_FORMAT_EPOCH);
        assert_eq!(files(&store.dir).events.read("run_a").await.unwrap().len(), 7);
    });
}

/// A pid no process has any more: a child that has already exited.
fn dead_pid() -> u32 {
    let mut child = std::process::Command::new("true").spawn().unwrap();
    child.wait().unwrap();
    child.id()
}

fn entry(pid: u32, host: &str) -> String {
    let entry = json!({ "pid": pid, "host": host, "appVersion": "0.8.0", "purpose": "orrery", "since": "x" });
    stringify(&entry)
}

#[test]
fn is_refused_while_a_writer_has_the_store_open_even_an_idle_one_and_changes_nothing() {
    local(async {
        let store = populated().await;
        // Open and idle: no run, no lease, nothing written since it opened.
        let idle = hold_store_writer(&store.dir, "0.8.0", "orrery serve").unwrap();
        let before = contents(&store);
        assert_refused(to_sqlite(&store).await, "BUSY");
        assert_eq!(contents(&store), before);
        assert!(on_files(&store));
        // Once it lets go, the switch goes ahead.
        idle.release().unwrap();
        switched(to_sqlite(&store).await);
    });
}

#[test]
fn is_refused_for_a_writer_it_cannot_check_and_ignores_one_whose_process_is_gone() {
    local(async {
        let store = populated().await;
        fs::mkdir_all(store.at(STORE_WRITERS_DIR)).unwrap();
        let remote = format!("{STORE_WRITERS_DIR}/1.remote.json");
        store.write(&remote, entry(1, "another-host"));
        assert_refused(to_sqlite(&store).await, "BUSY");
        fs::unlink(store.at(&remote)).unwrap();
        let dead = entry(dead_pid(), &os::hostname());
        store.write(&format!("{STORE_WRITERS_DIR}/dead.json"), dead);
        switched(to_sqlite(&store).await);
        assert_eq!(fs::readdir(store.at(STORE_WRITERS_DIR)).unwrap(), Vec::<String>::new());
    });
}

#[test]
fn turns_away_a_writer_that_opens_during_the_switch_and_leaves_it_nothing_to_write_to() {
    local(async {
        let store = populated().await;
        let attempts: Rc<RefCell<Vec<_>>> = Rc::default();
        let late = || {
            let (dir, attempts) = (store.dir.clone(), attempts.clone());
            Some(hook(move || {
                let attempt = hold_store_writer(&dir, "0.8.0", "orrery").map(|_| ());
                attempts.borrow_mut().push(attempt);
            }))
        };
        let hooks = SwitchHooks {
            prepared: late(),
            // The last moment before the marker: after the final checks.
            before_marker: late(),
            ..SwitchHooks::default()
        };
        switched(switch_store_to_sqlite(&store.dir, with_hooks(hooks)).await);
        let attempts = attempts.take();
        assert_eq!(attempts.len(), 2);
        for attempt in attempts {
            assert_refused(attempt, "SWITCHING");
        }
        // The announcement ends with the switch; a writer starting now finds a SQLite store.
        assert!(!fs::exists(store.at(STORE_SWITCH_FILE)));
        let after = hold_store_writer(&store.dir, "0.8.0", "orrery").unwrap();
        assert_refused(file_stores(&store.dir, None, None), "OTHER_BACKEND");
        after.release().unwrap();
    });
}

#[test]
fn honours_a_live_switchs_announcement_and_ignores_a_dead_ones() {
    local(async {
        let store = populated().await;
        store.write(STORE_SWITCH_FILE, entry(process::pid(), &os::hostname()));
        assert_refused(hold_store_writer(&store.dir, "0.8.0", "orrery"), "SWITCHING");
        assert_eq!(fs::readdir(store.at(STORE_WRITERS_DIR)).unwrap(), Vec::<String>::new());
        store.write(STORE_SWITCH_FILE, entry(dead_pid(), &os::hostname()));
        let writer = hold_store_writer(&store.dir, "0.8.0", "orrery").unwrap();
        writer.release().unwrap();
        // A dead switch's file is replaced by the next switch, which removes it when done.
        switched(to_sqlite(&store).await);
        assert!(!fs::exists(store.at(STORE_SWITCH_FILE)));
    });
}

/// Remove the database and what SQLite keeps beside it.
fn remove_database(store: &TempStore) {
    for name in names(store) {
        if name.starts_with(SQLITE_METADATA_FILE) {
            fs::unlink(store.at(&name)).unwrap();
        }
    }
}

#[test]
fn refuses_a_missing_database_instead_of_creating_an_empty_one_and_creates_nothing() {
    local(async {
        let store = populated().await;
        switched(to_sqlite(&store).await);
        remove_database(&store);
        let before = contents(&store);
        for options in [SqliteStoresOptions::default(), read_only()] {
            assert_refused(sqlite_stores(&store.dir, options), "METADATA_MISSING");
        }
        assert_eq!(contents(&store), before);
    });
}

#[test]
fn refuses_an_empty_or_foreign_file_and_another_stores_database_changing_neither() {
    local(async {
        let store = populated().await;
        switched(to_sqlite(&store).await);
        let file = store.at(SQLITE_METADATA_FILE);
        drop(sqlite(&store.dir));
        let own = fs::read_file(&file).unwrap();
        let refuses = |database: &[u8]| {
            remove_database(&store);
            fs::write_file(&file, database).unwrap();
            assert_refused(
                sqlite_stores(&store.dir, SqliteStoresOptions::default()),
                "METADATA_MISMATCH",
            );
            assert_eq!(fs::read_file(&file).unwrap(), database);
        };
        refuses(b"");

        let other = populated().await;
        switched(to_sqlite(&other).await);
        drop(sqlite(&other.dir));
        refuses(&fs::read_file(other.at(SQLITE_METADATA_FILE)).unwrap());

        // Its own database, put back, opens again.
        remove_database(&store);
        fs::write_file(&file, own).unwrap();
        assert_eq!(sqlite(&store.dir).events.read("run_a").await.unwrap().len(), 6);
        assert_eq!(inspect(&store.dir).await.unwrap().backend, StoreBackend::Sqlite);
    });
}
