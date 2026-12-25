//! From packages/store/test/sqlite-switch-back.test.ts. The switch back from SQLite to files (#339):
//! everything the database holds, including what was written after the switch, comes back as the file
//! backend's own files; the legacy fence is taken down, the keys come back, and the database goes only
//! once the marker records files. Every refusal, and an interruption before the marker, leaves the
//! store on SQLite as it was.
//!
//! The daemon never backs a database up, restores one, or imports outside a switch, so the refusals of
//! those while a switch is pending stay with the TypeScript.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

use orrery_base::{Json, json, node_path};
use orrery_js::json::{parse, stringify};
use orrery_store::{
    FileWorkflowVersionStore, SQLITE_STORE_FORMAT_EPOCH, STORE_FORMAT_FILE, STORE_SWITCH_FILE, StoreBackend,
    WorkflowVersionStore as _, hold_store_writer, recorded_store_backend,
};
use orrery_store_format::generated::StoreFormatMarker;
use orrery_store_format::sqlite::database::{SqliteDatabase, SqliteOptions, SqliteResultExt as _};
use orrery_store_format::sqlite::legacy_fence::{LEGACY_FENCES, SQLITE_SWITCH_DIR};
use orrery_store_format::sqlite::stores::SQLITE_METADATA_FILE;
use orrery_store_format::store_format::{Injected, STORE_FORMAT_EPOCH, read_store_format};
use orrery_store_format::store_format_carryover::Hook;
use orrery_store_format::store_format_switch::{
    SwitchHooks, SwitchOptions, SwitchOutcome, database_identity, switch_store_to_files, switch_store_to_sqlite,
};
use orrery_sys::fs::Stat;
use orrery_sys::fs::sync as fs;
use orrery_sys::protected_file::SQLITE_KEY_FILE;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::sqlite_fixture::*;
use crate::support::{Fence, TempStore, assert_refused, child_role};
use crate::switch_fixture::*;

/// A store switched to SQLite, with work recorded on SQLite after the switch.
async fn on_sqlite() -> TempStore {
    let store = populated().await;
    switched(switch_store_to_sqlite(&store.dir, switch_options()).await);
    let stores = sqlite(&store.dir);
    stores.events.append(run_created("run_b")).await.unwrap();
    stores.events.append(run_started("run_b")).await.unwrap();
    stores.requests.put(request("req_2")).await.unwrap();
    stores
        .plan
        .journal
        .append(request_linked("plan_a", "req_2"))
        .await
        .unwrap();
    put_artifact(&stores, "art_2", "run_b", "later").await;
    assert!(stores.workflows.put(&second_version()).await.unwrap());
    put_private_record(&store, "later.json", 2).await;
    store
}

async fn to_files(store: &TempStore, options: SwitchOptions) -> orrery_base::Result<SwitchOutcome> {
    switch_store_to_files(&store.dir, options).await
}

async fn marker(store: &TempStore) -> StoreFormatMarker {
    read_store_format(&store.dir).await.unwrap().unwrap()
}

fn database(store: &TempStore) -> String {
    store.at(SQLITE_METADATA_FILE)
}

fn bytes(file: &str) -> Vec<u8> {
    fs::read_file(file).unwrap()
}

/// Put a copy of `from` where `file` is, as another file.
fn replace(file: &str, from: &str) {
    let copy = format!("{file}.copy");
    fs::write_file(&copy, bytes(from)).unwrap();
    fs::rename(copy, file).unwrap();
}

/// What [`on_sqlite`] recorded, read back through the file backend.
async fn assert_reads_on_files(store: &TempStore) {
    assert_eq!(recorded_store_backend(&store.dir), Some(StoreBackend::File));
    let files = files(&store.dir);
    for run in ["run_a", "run_b"] {
        let events = files.events.read(run).await.unwrap();
        assert_eq!(kinds(&events), ["run.created", "run.started"]);
        assert!(events.iter().map(|event| event.seq).eq(0..2));
    }
    assert_eq!(request_ids(&files.requests).await, ["req_1", "req_2"]);
    let journal = files.plan.journal.read("plan_a").await.unwrap();
    assert!(journal.iter().map(|event| event.seq).eq(0..2));
    assert_eq!(artifact_ids(&files).await, ["art_1", "art_2"]);
    assert_eq!(files.artifacts.content("art_2").await.unwrap(), "later");
    for workflow in [workflow(), second_version(), old_workflow()] {
        let kept = files.workflows.get(&workflow.id, &workflow.version).await.unwrap();
        assert_eq!(kept, Some(workflow));
    }
    for (name, secret) in [("record.json", 1), ("later.json", 2)] {
        assert_eq!(private_record(store, name).await, Some(json!({ "secret": secret })));
    }
    // And it keeps working on files: appends continue the sequence.
    assert_eq!(files.events.append(run_started("run_a")).await.unwrap().seq, 2);
}

/// Nothing of SQLite or of the fence is left in a store switched back to files.
#[track_caller]
fn assert_plain_files(store: &TempStore) {
    for fence in LEGACY_FENCES {
        assert!(!is_marker(&store.at(fence.path)), "{}", fence.path);
    }
    let names = names(store);
    let left = |name: &&String| {
        name.starts_with(SQLITE_METADATA_FILE) || *name == SQLITE_SWITCH_DIR || *name == "workflows.sqlite"
    };
    assert_eq!(names.iter().filter(left).collect::<Vec<_>>(), Vec::<&String>::new());
    for sub in ["private-execution", "private-workflows"] {
        assert!(!fs::exists(store.at(&format!("{sub}/{SQLITE_KEY_FILE}"))));
        let key = fs::lstat(store.at(&format!("{sub}/.execution-key"))).unwrap();
        assert_eq!(key.size, 32);
    }
}

/// The store is on SQLite exactly as before a refused switch back.
async fn assert_still_on_sqlite(store: &TempStore, before: &BTreeMap<String, String>) {
    assert_eq!(contents(store), *before);
    assert_eq!(marker(store).await.epoch, SQLITE_STORE_FORMAT_EPOCH);
    assert_fenced(store);
    let stores = sqlite(&store.dir);
    for run in ["run_a", "run_b"] {
        assert_eq!(stores.events.read(run).await.unwrap().len(), 2);
    }
    assert_eq!(request_ids(&stores.requests).await, ["req_1", "req_2"]);
    assert_eq!(stores.plan.journal.read("plan_a").await.unwrap().len(), 2);
    assert_eq!(artifact_ids(&stores).await, ["art_1", "art_2"]);
    let old = old_workflow();
    assert_eq!(stores.workflows.get(&old.id, &old.version).await.unwrap(), Some(old));
    assert_eq!(private_record(store, "later.json").await, Some(json!({ "secret": 2 })));
}

/// The next start finishes the switch back.
async fn assert_finishes(store: &TempStore) {
    assert_eq!(settled(store).await, StoreBackend::File);
    assert_plain_files(store);
    assert_reads_on_files(store).await;
}

#[test]
fn brings_back_everything_the_database_holds_including_work_done_on_sqlite_and_drops_the_database() {
    local(async {
        let store = on_sqlite().await;
        let (epoch, backup) = switched(to_files(&store, switch_options()).await);
        assert_eq!(epoch, STORE_FORMAT_EPOCH);
        let recorded = marker(&store).await;
        assert_eq!(recorded.epoch, STORE_FORMAT_EPOCH);
        assert_eq!(recorded.sqlite_id, None);
        // The backup it took holds the database as it was.
        assert!(fs::exists(node_path::join(&[&backup, SQLITE_METADATA_FILE])));
        assert_eq!(recorded.backup, Some(backup));
        assert_plain_files(&store);
        assert_reads_on_files(&store).await;
        // A plain file store again: opening it changes nothing, and it can be switched once more.
        assert_eq!(settled(&store).await, StoreBackend::File);
        let current = SwitchOutcome::Current {
            epoch: STORE_FORMAT_EPOCH,
        };
        assert_eq!(to_files(&store, switch_options()).await.unwrap(), current);
        switched(switch_store_to_sqlite(&store.dir, switch_options()).await);
        {
            let stores = sqlite(&store.dir);
            let events = stores.events.read("run_a").await.unwrap();
            assert!(events.iter().map(|event| event.seq).eq(0..3));
            assert_eq!(request_ids(&stores.requests).await, ["req_1", "req_2"]);
        }
        switched(to_files(&store, switch_options()).await);
        assert_eq!(files(&store.dir).events.read("run_a").await.unwrap().len(), 3);
    });
}

#[test]
fn switches_back_under_a_writer_fence_only_while_it_holds_and_leaves_the_store_on_sqlite_once_it_is_lost() {
    local(async {
        // Checked before anything changes, before the journal, before the marker is staged, and at its
        // rename (after the temporary marker was written and flushed).
        for lost_after in 0..4 {
            let store = on_sqlite().await;
            let before = contents(&store);
            let fence = Fence::held_for(lost_after);
            assert_refused(to_files(&store, with_fence(fence.clone())).await, "FENCE_LOST");
            assert_eq!(fence.checks.get(), lost_after + 1);
            assert_still_on_sqlite(&store, &before).await;
            assert!(!names(&store).iter().any(|name| name.ends_with(".tmp")));
        }
        let store = on_sqlite().await;
        switched(to_files(&store, with_fence(Fence::held())).await);
        assert_reads_on_files(&store).await;
    });
}

#[test]
fn puts_every_marker_back_when_it_fails_at_any_restore_step() {
    local(async {
        for fence in LEGACY_FENCES {
            let store = on_sqlite().await;
            let before = contents(&store);
            assert_fails(to_files(&store, with_hooks(fails_at(fence.path))).await, "disk full");
            assert_still_on_sqlite(&store, &before).await;
        }
    });
}

#[test]
fn refuses_on_windows_while_another_writer_is_registered_and_for_a_store_not_on_sqlite() {
    local(async {
        let store = on_sqlite().await;
        let before = contents(&store);
        let windows = SwitchOptions {
            injected: Injected {
                platform: Some("win32"),
                ..Injected::default()
            },
            ..switch_options()
        };
        assert_refused(to_files(&store, windows).await, "UNDURABLE");
        assert_still_on_sqlite(&store, &before).await;

        let writer = hold_store_writer(&store.dir, "0.8.0", "orrery serve").unwrap();
        assert_refused(to_files(&store, switch_options()).await, "BUSY");
        writer.release().unwrap();
        assert_still_on_sqlite(&store, &before).await;

        let on_files = populated().await;
        let current = SwitchOutcome::Current {
            epoch: STORE_FORMAT_EPOCH,
        };
        assert_eq!(to_files(&on_files, switch_options()).await.unwrap(), current);
    });
}

#[test]
fn refuses_a_database_holding_something_it_cannot_write_back_changing_nothing() {
    local(async {
        let store = on_sqlite().await;
        let db = SqliteDatabase::new(&database(&store), SqliteOptions::default()).unwrap();
        let insert = "INSERT INTO documents (collection, id, sort_key, body) VALUES ('unknown', 'x', 'x', '{}')";
        db.write(|db| db.execute(insert, []).sql()).await.unwrap();
        db.close();
        let before = contents(&store);
        assert_refused(to_files(&store, switch_options()).await, "UNREADABLE");
        assert_still_on_sqlite(&store, &before).await;
    });
}

#[test]
fn refuses_when_the_database_changes_after_it_was_written_out() {
    local(async {
        let store = Rc::new(on_sqlite().await);
        let before: Rc<RefCell<BTreeMap<String, String>>> = Rc::default();
        let (written, seen) = (store.clone(), before.clone());
        let write: Hook = Rc::new(move || {
            let (store, before) = (written.clone(), seen.clone());
            Box::pin(async move {
                sqlite(&store.dir).events.append(run_started("run_a")).await?;
                *before.borrow_mut() = contents(&store);
                Ok(())
            })
        });
        let hooks = SwitchHooks {
            prepared: Some(write),
            ..SwitchHooks::default()
        };
        assert_refused(to_files(&store, with_hooks(hooks)).await, "BUSY");
        // What the switch back itself had written then goes: its files, and its announcement.
        let mut before = before.take();
        before.retain(|path, _| !path.starts_with(SQLITE_SWITCH_DIR) && path != STORE_SWITCH_FILE);
        assert_eq!(contents(&store), before);
        assert_fenced(&store);
        assert_eq!(sqlite(&store.dir).events.read("run_a").await.unwrap().len(), 3);
    });
}

#[test]
fn keeps_the_journal_when_the_markers_flush_fails_after_its_rename_and_the_next_start_finishes() {
    local(async {
        let store = on_sqlite().await;
        assert_fails(to_files(&store, with_hooks(failed_flush())).await, "EIO");
        assert_eq!(marker(&store).await.epoch, STORE_FORMAT_EPOCH);
        assert!(has_journal(&store));
        assert_refused(inspect(&store.dir).await, "INTERRUPTED");
        assert_finishes(&store).await;
    });
}

/// A switch back whose marker is published, with the database and the journal still there.
async fn published() -> TempStore {
    let store = on_sqlite().await;
    assert_fails(to_files(&store, with_hooks(dies_after_marker())).await, "killed");
    assert_eq!(marker(&store).await.epoch, STORE_FORMAT_EPOCH);
    assert!(fs::exists(database(&store)));
    assert!(has_journal(&store));
    store
}

/// The next start refuses, dropping nothing.
async fn assert_kept_for_review(store: &TempStore) {
    assert_refused(enter(&store.dir).await, "INTERRUPTED");
    assert!(fs::exists(database(store)));
    assert!(has_journal(store));
}

#[test]
fn after_the_marker_finishes_when_the_marker_and_the_database_are_this_switchs() {
    local(async { assert_finishes(&published().await).await });
}

#[test]
fn after_the_marker_finishes_when_an_earlier_cleanup_already_removed_the_database() {
    local(async {
        let store = published().await;
        fs::unlink(database(&store)).unwrap();
        assert_finishes(&store).await;
    });
}

fn marker_file(store: &TempStore) -> Json {
    parse(&store.read(STORE_FORMAT_FILE)).unwrap()
}

#[test]
fn after_the_marker_refuses_when_the_marker_is_not_this_switchs() {
    local(async {
        let store = published().await;
        let mut marker = marker_file(&store);
        marker["backup"] = json!("/elsewhere/backup");
        store.write(STORE_FORMAT_FILE, stringify(&marker));
        assert_kept_for_review(&store).await;
        marker.as_object_mut().unwrap().shift_remove("backup");
        store.write(STORE_FORMAT_FILE, stringify(&marker));
        assert_kept_for_review(&store).await;
    });
}

#[test]
fn after_the_marker_refuses_when_the_database_left_behind_is_another_stores() {
    local(async {
        let store = published().await;
        let other = on_sqlite().await;
        replace(&database(&store), &database(&other));
        assert_kept_for_review(&store).await;
    });
}

#[test]
fn after_the_marker_refuses_when_the_database_left_behind_is_a_replacement_bound_to_this_store() {
    local(async {
        let store = published().await;
        // The same store's database, as a copy put in its place: bound to this store, another file.
        let file = database(&store);
        replace(&file, &file);
        let replacement = bytes(&file);
        assert_kept_for_review(&store).await;
        assert_eq!(bytes(&file), replacement);
    });
}

#[test]
fn after_the_marker_does_not_take_a_database_put_in_by_hand_for_the_one_the_switch_started_from() {
    local(async {
        let store = published().await;
        let file = database(&store);
        let copy = bytes(&file);
        // An earlier cleanup removed the database; the journal is still pending. A link outside the
        // store keeps the removed file's inode in use, so the file put in by hand below cannot be given
        // the same inode number and pass for the database the switch journaled (#1342).
        fs::link(&file, format!("{}.removed-database", store.dir)).unwrap();
        fs::unlink(&file).unwrap();
        fs::write_file(&file, &copy).unwrap();
        assert_kept_for_review(&store).await;
        assert_eq!(bytes(&file), copy);
    });
}

#[test]
fn journals_the_database_with_its_birth_time_so_a_file_that_later_takes_its_inode_is_another_file() {
    local(async {
        let store = published().await;
        let info = fs::lstat(database(&store)).unwrap();
        let journal = parse(&store.read(&format!("{SQLITE_SWITCH_DIR}/journal.json"))).unwrap();
        assert_eq!(journal["database"], json!(database_identity(&info)));
        if info.birthtime_ns > 0 && info.birthtime_ns < info.ctime_ns {
            let whole = format!("{}:{}:{}", info.dev, info.ino, info.birthtime_ns);
            assert_eq!(journal["database"], json!(whole));
        }
    });
}

#[test]
fn counts_a_birth_time_only_when_the_platform_can_vouch_for_it() {
    let store = TempStore::made();
    let file = fs::stat(&store.dir).unwrap();
    let identity = |birthtime_ns, ctime_ns| {
        database_identity(&Stat {
            dev: 7,
            ino: 42,
            birthtime_ns,
            ctime_ns,
            ..file
        })
    };
    // A real birth time: earlier than the change time, since the database was written after it was created.
    assert_eq!(identity(100, 200), "7:42:100");
    // None reported (0), or the change time reported in its place: the device and inode alone.
    for birthtime in [0, 200, 300] {
        assert_eq!(identity(birthtime, 200), "7:42");
    }
}

#[test]
fn after_the_marker_refuses_a_replacement_with_the_journaled_databases_inode_but_not_its_birth_time() {
    local(async {
        let store = published().await;
        let file = database(&store);
        let original = bytes(&file);
        // A file system that hands the freed inode to the next file: the replacement then shows the
        // journaled device and inode, and only its birth time differs.
        rewrite_journal(&store.dir, |info| {
            format!("{}:{}:{}", info.dev, info.ino, (info.birthtime_ns - 1).max(1))
        });
        assert_kept_for_review(&store).await;
        assert_eq!(bytes(&file), original);
    });
}

#[test]
fn after_the_marker_keeps_the_database_and_the_journal_when_the_journal_records_no_birth_time() {
    local(async {
        let store = published().await;
        let file = database(&store);
        let before = bytes(&file);
        rewrite_journal(&store.dir, without_birth_time);
        let message = "cannot confirm that metadata.sqlite is the database the switch started from";
        assert_fails(enter(&store.dir).await, message);
        assert_kept_for_review(&store).await;
        assert_eq!(bytes(&file), before);
        // With the database already gone there is nothing to keep, and the switch back finishes.
        fs::unlink(&file).unwrap();
        assert_finishes(&store).await;
    });
}

#[test]
fn a_refusal_before_the_marker_with_an_unproven_database_is_still_rolled_back_when_the_store_did_not_change() {
    local(async {
        let store = on_sqlite().await;
        let before = contents(&store);
        let dir = store.dir.clone();
        let refuse: Hook = Rc::new(move || {
            rewrite_journal(&dir, without_birth_time);
            Box::pin(async { Err(orrery_base::OrreryError::plain("refused")) })
        });
        let hooks = SwitchHooks {
            before_marker: Some(refuse),
            ..SwitchHooks::default()
        };
        assert_fails(to_files(&store, with_hooks(hooks)).await, "refused");
        assert_still_on_sqlite(&store, &before).await;
    });
}

#[test]
fn a_refusal_before_the_marker_with_an_unproven_database_keeps_it_and_the_journal_when_the_store_changed() {
    local(async {
        let store = on_sqlite().await;
        let file = database(&store);
        let before = bytes(&file);
        let (dir, once) = (store.dir.clone(), Cell::new(false));
        let write = step(move |_| {
            if !once.replace(true) {
                rewrite_journal(&dir, without_birth_time);
                fs::write_file(node_path::join(&[&dir, "written-meanwhile.txt"]), "x").unwrap();
            }
            Ok(())
        });
        assert_refused(to_files(&store, with_hooks(write)).await, "BUSY");
        assert_eq!(marker(&store).await.epoch, SQLITE_STORE_FORMAT_EPOCH);
        assert_kept_for_review(&store).await;
        assert_eq!(bytes(&file), before);
    });
}

/// The child of a kill test: switch the store back and die there.
async fn die(role: &str) {
    let (point, dir) = role.split_once(' ').unwrap();
    let outcome = switch_store_to_files(dir, killed_at(point)).await;
    panic!("not killed at {point}: {outcome:?}");
}

#[test]
fn killed_before_the_marker_nothing_reads_the_store_until_the_next_start_puts_it_back_on_sqlite() {
    if let Some(role) = child_role() {
        return local(die(&role));
    }
    let name = "sqlite_switch_back::killed_before_the_marker_nothing_reads_the_store_until_the_next_start_puts_it_back_on_sqlite";
    for point in [
        "prepared",
        "artifacts/index.jsonl",
        "runs",
        "requests.json",
        "beforeMarker",
    ] {
        let store = local(on_sqlite());
        let before = contents(&store);
        kill_at(name, &store, point);
        local(async {
            if point != "prepared" {
                assert_refused(inspect(&store.dir).await, "INTERRUPTED");
            }
            assert_eq!(settled(&store).await, StoreBackend::Sqlite);
            assert_still_on_sqlite(&store, &before).await;
            // And the switch back can simply be run again.
            switched(to_files(&store, switch_options()).await);
            assert_plain_files(&store);
            assert_reads_on_files(&store).await;
        });
    }
}

#[test]
fn killed_before_the_marker_with_a_journal_that_records_no_birth_time_keeps_the_database_and_the_journal() {
    if let Some(role) = child_role() {
        return local(die(&role));
    }
    let name = "sqlite_switch_back::killed_before_the_marker_with_a_journal_that_records_no_birth_time_keeps_the_database_and_the_journal";
    let store = local(on_sqlite());
    kill_at(name, &store, "beforeMarker");
    let before = bytes(&database(&store));
    rewrite_journal(&store.dir, without_birth_time);
    local(async {
        assert_kept_for_review(&store).await;
        assert_eq!(marker(&store).await.epoch, SQLITE_STORE_FORMAT_EPOCH);
    });
    assert_eq!(bytes(&database(&store)), before);
}

#[test]
fn killed_after_the_marker_the_store_is_on_files_and_the_next_start_finishes() {
    if let Some(role) = child_role() {
        return local(die(&role));
    }
    let name = "sqlite_switch_back::killed_after_the_marker_the_store_is_on_files_and_the_next_start_finishes";
    for point in ["afterMarkerRename", "afterMarker"] {
        let store = local(on_sqlite());
        kill_at(name, &store, point);
        local(async {
            assert_eq!(marker(&store).await.epoch, STORE_FORMAT_EPOCH);
            assert_finishes(&store).await;
        });
    }
}

#[test]
fn does_not_finish_an_interrupted_switch_to_sqlite_on_a_replacement_database_bound_to_the_same_store() {
    let interrupted = async || {
        let store = populated().await;
        let options = with_hooks(dies_after_marker());
        assert_fails(switch_store_to_sqlite(&store.dir, options).await, "killed");
        assert!(has_journal(&store));
        store
    };
    local(async {
        // Its own database: the next start finishes the switch.
        assert_eq!(settled(&interrupted().await).await, StoreBackend::Sqlite);
        // A copy put in its place: refused, and the copy is left as it is.
        let store = interrupted().await;
        let file = database(&store);
        replace(&file, &file);
        let replacement = bytes(&file);
        assert_kept_for_review(&store).await;
        assert_eq!(bytes(&file), replacement);
    });
}

#[test]
fn refuses_to_settle_an_interrupted_switch_back_whose_database_is_not_the_one_its_journal_names() {
    local(async {
        let store = Rc::new(on_sqlite().await);
        let changed = store.clone();
        // Stands for a crash: the marker still records SQLite, so the failure puts it back. Make the
        // marker name another database first, so the put-back is the next start's to judge.
        let crash: Hook = Rc::new(move || {
            let mut marker = marker_file(&changed);
            marker["sqliteId"] = json!("00000000-0000-4000-8000-000000000000");
            changed.write(STORE_FORMAT_FILE, stringify(&marker));
            Box::pin(async { Err(orrery_base::OrreryError::plain("crash")) })
        });
        let hooks = SwitchHooks {
            before_marker: Some(crash),
            ..SwitchHooks::default()
        };
        assert_fails(to_files(&store, with_hooks(hooks)).await, "crash");
        assert_kept_for_review(&store).await;
    });
}

#[test]
fn finds_the_stores_keys_and_pinned_workflows_where_the_file_backend_looks_for_them() {
    local(async {
        let store = on_sqlite().await;
        switched(to_files(&store, switch_options()).await);
        let versions = FileWorkflowVersionStore::new(&store.dir)
            .versions("pinned")
            .await
            .unwrap();
        assert_eq!(versions, [workflow().version, "2".to_owned()]);
        put_private_record(&store, "after.json", 3).await;
        assert_eq!(private_record(&store, "after.json").await, Some(json!({ "secret": 3 })));
        assert!(!fs::exists(store.at(&format!("private-execution/{SQLITE_KEY_FILE}"))));
    });
}
