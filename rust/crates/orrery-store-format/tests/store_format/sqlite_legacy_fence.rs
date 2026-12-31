//! From packages/store/test/sqlite-legacy-fence.test.ts. The legacy fence of a switch to SQLite
//! (#339): released Orrery versions that never read the format marker are kept out by markers in place
//! of every path they open first, every step can be undone until the marker is written, an interrupted
//! switch is finished or undone by the next start, and a SQLite store takes back only its own database.
//!
//! The daemon never restores a database, so the restore of a backup stays with the TypeScript.

use orrery_base::{json, node_path};
use orrery_js::json::stringify;
use orrery_store::{
    FileWorkflowVersionStore, SQLITE_STORE_FORMAT_EPOCH, StoreBackend, WorkflowVersionStore as _,
    recorded_store_backend,
};
use orrery_store_format::sqlite::legacy_fence::{LEGACY_FENCES, SQLITE_SWITCH_DIR};
use orrery_store_format::sqlite::stores::SQLITE_METADATA_FILE;
use orrery_store_format::store_format::{STORE_FORMAT_EPOCH, read_store_format};
use orrery_store_format::store_format_switch::{SwitchOptions, switch_store_to_sqlite};
use orrery_sys::fs::sync as fs;
use orrery_sys::protected_file::{SQLITE_KEY_FILE, write_private_json};
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::sqlite_fixture::*;
use crate::support::{Fence, TempStore, assert_refused, child_role};
use crate::switch_fixture::*;

async fn to_sqlite(store: &TempStore, options: SwitchOptions) -> (&'static str, String) {
    switched(switch_store_to_sqlite(&store.dir, options).await)
}

/// The child of a kill test: switch the store and die there.
async fn die(role: &str) {
    let (point, dir) = role.split_once(' ').unwrap();
    let outcome = switch_store_to_sqlite(dir, killed_at(point)).await;
    panic!("not killed at {point}: {outcome:?}");
}

fn epoch(store: &TempStore) -> String {
    let marker = local(read_store_format(&store.dir)).unwrap();
    marker.unwrap().epoch
}

async fn runs_on_files(store: &TempStore) {
    assert_eq!(recorded_store_backend(&store.dir), Some(StoreBackend::File));
    assert_eq!(files(&store.dir).events.read("run_a").await.unwrap().len(), 2);
}

#[test]
fn replaces_every_path_a_released_orrery_opens_first_with_a_marker_and_runs_on_sqlite_with_nothing_lost() {
    local(async {
        let store = populated().await;
        to_sqlite(&store, switch_options()).await;
        assert_fenced(&store);
        // The keys moved to where only this Orrery looks; the originals are no longer anywhere live.
        for sub in ["private-execution", "private-workflows"] {
            let key = store.at(&format!("{sub}/{SQLITE_KEY_FILE}"));
            assert_eq!(fs::lstat(key).unwrap().size, 32);
        }
        assert_eq!(fs::readdir(store.at("workflows.sqlite")).unwrap(), ["old@v1.json"]);
        assert_reads_on_sqlite(&store).await;
        // Writing works too, through the moved keys.
        assert!(sqlite(&store.dir).workflows.put(&second_version()).await.unwrap());
        let versions = FileWorkflowVersionStore::new(&store.dir)
            .versions("pinned")
            .await
            .unwrap();
        assert_eq!(versions, [workflow().version, "2".to_owned()]);
    });
}

#[test]
fn undoes_every_step_when_the_switch_fails_at_any_point_of_the_fence_leaving_the_files_exactly_as_they_were() {
    local(async {
        for fence in LEGACY_FENCES {
            let store = populated().await;
            let before = contents(&store);
            let failed = switch_store_to_sqlite(&store.dir, with_hooks(fails_at(fence.path))).await;
            assert_fails(failed, "disk full");
            assert_eq!(contents(&store), before, "{}", fence.path);
            runs_on_files(&store).await;
        }
    });
}

#[test]
fn switches_under_a_writer_fence_only_while_it_holds_and_undoes_everything_once_it_is_lost() {
    local(async {
        // The fence is checked before anything changes, before the journal, before the marker is
        // staged, and at its rename (after the temporary marker was written and flushed).
        for lost_after in 0..4 {
            let store = populated().await;
            let before = contents(&store);
            let fence = Fence::held_for(lost_after);
            let refused = switch_store_to_sqlite(&store.dir, with_fence(fence.clone())).await;
            assert_refused(refused, "FENCE_LOST");
            assert_eq!(fence.checks.get(), lost_after + 1);
            assert_eq!(contents(&store), before, "{lost_after}");
            runs_on_files(&store).await;
            // No journal and no temporary marker left behind either.
            let left = names(&store);
            let left: Vec<_> = left
                .iter()
                .filter(|name| name.ends_with(".tmp") || *name == SQLITE_SWITCH_DIR)
                .collect();
            assert_eq!(left, Vec::<&String>::new(), "{lost_after}");
        }
        let store = populated().await;
        to_sqlite(&store, with_fence(Fence::held())).await;
        assert_fenced(&store);
        assert_reads_on_sqlite(&store).await;
    });
}

#[test]
fn refuses_and_puts_everything_back_when_a_released_orrery_writes_while_the_fence_goes_in() {
    local(async {
        let store = populated().await;
        // The keys are fenced, the run logs not yet: a legacy append that was already under way.
        let log = store.at("runs/run_a.jsonl");
        let completed = stringify(&json!({ "seq": 2, "type": "run.completed", "runId": "run_a", "payload": {} }));
        let append = step(move |path| {
            match path {
                "private-workflows/.execution-key" => fs::append_file(&log, "").unwrap(),
                "decisions.json" => fs::append_file(&log, format!("{completed}\n")).unwrap(),
                _ => {}
            }
            Ok(())
        });
        assert_refused(switch_store_to_sqlite(&store.dir, with_hooks(append)).await, "BUSY");
        assert_eq!(recorded_store_backend(&store.dir), Some(StoreBackend::File));
        assert!(store.read("runs/run_a.jsonl").contains("run.completed"));
        assert!(!fs::exists(store.at(SQLITE_SWITCH_DIR)));
    });
}

#[test]
fn killed_before_the_marker_it_keeps_released_orrery_out_and_the_next_start_undoes_it() {
    if let Some(role) = child_role() {
        return local(die(&role));
    }
    let name =
        "sqlite_legacy_fence::killed_before_the_marker_it_keeps_released_orrery_out_and_the_next_start_undoes_it";
    for point in [
        "private-execution/.execution-key",
        "requests.json",
        "runs",
        "beforeMarker",
    ] {
        let store = local(populated());
        let before = contents(&store);
        kill_at(name, &store, point);
        local(async {
            // Until then: the first key is fenced, and nothing reads the store.
            assert!(is_marker(&store.at("private-execution/.execution-key")), "{point}");
            assert_refused(inspect(&store.dir).await, "INTERRUPTED");
            let entered = enter(&store.dir).await.unwrap();
            assert_eq!(
                (entered.epoch, entered.backend),
                (STORE_FORMAT_EPOCH, StoreBackend::File)
            );
            assert_eq!(contents(&store), before, "{point}");
            runs_on_files(&store).await;
            // And the switch can simply be run again.
            to_sqlite(&store, switch_options()).await;
            assert_fenced(&store);
            assert_reads_on_sqlite(&store).await;
        });
    }
}

#[test]
fn killed_after_the_marker_the_store_is_on_sqlite_and_the_next_start_finishes() {
    if let Some(role) = child_role() {
        return local(die(&role));
    }
    let name = "sqlite_legacy_fence::killed_after_the_marker_the_store_is_on_sqlite_and_the_next_start_finishes";
    for point in ["afterMarkerRename", "afterMarker"] {
        let store = local(populated());
        kill_at(name, &store, point);
        assert_eq!(epoch(&store), SQLITE_STORE_FORMAT_EPOCH);
        local(async {
            assert_eq!(settled(&store).await, StoreBackend::Sqlite);
            assert_fenced(&store);
            assert_reads_on_sqlite(&store).await;
        });
    }
}

#[test]
fn keeps_the_journal_when_the_markers_flush_fails_after_its_rename_and_the_next_start_finishes() {
    local(async {
        let store = populated().await;
        assert_fails(
            switch_store_to_sqlite(&store.dir, with_hooks(failed_flush())).await,
            "EIO",
        );
        // The marker may be published, so nothing was rolled back: fenced, with the journal kept.
        let marker = read_store_format(&store.dir).await.unwrap().unwrap();
        assert_eq!(marker.epoch, SQLITE_STORE_FORMAT_EPOCH);
        for fence in LEGACY_FENCES {
            assert!(is_marker(&store.at(fence.path)), "{}", fence.path);
        }
        assert!(has_journal(&store));
        assert_refused(inspect(&store.dir).await, "INTERRUPTED");
        assert_eq!(settled(&store).await, StoreBackend::Sqlite);
        assert_fenced(&store);
        assert_reads_on_sqlite(&store).await;
    });
}

#[test]
fn still_finishes_an_interrupted_switch_whose_journal_records_the_database_without_a_birth_time() {
    local(async {
        let store = populated().await;
        assert_fails(
            switch_store_to_sqlite(&store.dir, with_hooks(failed_flush())).await,
            "EIO",
        );
        // Finishing drops only the journal, so the device and inode an earlier build journaled are
        // taken as before (#1344).
        rewrite_journal(&store.dir, without_birth_time);
        assert_eq!(settled(&store).await, StoreBackend::Sqlite);
        assert_fenced(&store);
        assert_reads_on_sqlite(&store).await;
    });
}

#[test]
fn finishes_an_interrupted_switch_only_when_the_database_is_bound_to_the_switch_the_journal_names() {
    local(async {
        let store = populated().await;
        assert_fails(
            switch_store_to_sqlite(&store.dir, with_hooks(failed_flush())).await,
            "EIO",
        );
        // Another store's database in its place: neither finished nor rolled back.
        let other = populated().await;
        to_sqlite(&other, switch_options()).await;
        fs::unlink(store.at(SQLITE_METADATA_FILE)).unwrap();
        fs::copy_file(other.at(SQLITE_METADATA_FILE), store.at(SQLITE_METADATA_FILE), true).unwrap();
        assert_refused(enter(&store.dir).await, "INTERRUPTED");
        assert!(has_journal(&store));
    });
}

#[test]
fn never_makes_a_new_key_for_a_switched_store_whose_key_went_missing() {
    local(async {
        let store = populated().await;
        to_sqlite(&store, switch_options()).await;
        let dir = store.at("private-execution");
        let key = node_path::join(&[&dir, SQLITE_KEY_FILE]);
        fs::unlink(&key).unwrap();
        write_private_json(&dir, "new.json", &json!({ "a": 1 }))
            .await
            .unwrap_err();
        assert!(!fs::exists(key));
    });
}
