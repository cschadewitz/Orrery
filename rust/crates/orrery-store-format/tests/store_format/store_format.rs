//! From packages/store/test/store-format.test.ts: the store format marker and the verified carryover of
//! older stores (#566).

use orrery_base::{Json, json, node_path};
use orrery_js::{date, json as js};
use orrery_store::{ExecutionStore as _, FileExecutionStore, STORE_FORMAT_FILE, StoreBackend, workspace_identity};
use orrery_store_format::store_format::{
    STORE_FORMAT_EPOCH, STORE_FORMAT_HISTORY, SUPPORTED_STORE_FORMATS, StoreFormatOutcome, StoreFormatReason,
    StoreFormatStatus, enter_store_format, read_store_format,
};
use orrery_store_format::store_format_carryover::{
    HOOK_SESSION_DIR, STORE_FORMAT_BACKUP_DIR, STORE_FORMAT_BACKUP_MANIFEST, snapshot_store,
};
use orrery_sys::fs::{LinkKind, RmOptions, sync as fs};
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::support::*;

fn mark(store: &TempStore, epoch: &str, written_by: &str) {
    let marker =
        json!({ "format": 1, "epoch": epoch, "writtenBy": written_by, "updatedAt": "2026-11-22T00:00:00.000Z" });
    store.write(STORE_FORMAT_FILE, js::stringify(&marker));
}

/// A store as an earlier Orrery leaves it, with a lock that was left behind.
fn legacy() -> TempStore {
    let store = TempStore::made();
    store.legacy();
    fs::mkdir(store.at("plan.lock")).unwrap();
    store
}

/// What a released 0.7 daemon leaves on first open: the workspace identity, the private execution key
/// and a generation record, plus a run log.
async fn v070() -> TempStore {
    let store = TempStore::new();
    workspace_identity(&store.dir).await.unwrap();
    let execution = FileExecutionStore::new(&store.dir);
    execution
        .put_generation("gen_1", json!({ "workflows": [] }))
        .await
        .unwrap();
    fs::mkdir_all(store.at("runs")).unwrap();
    store.write("runs/run_old.jsonl", log("run_old"));
    store
}

#[test]
fn matches_the_release_compatibility_manifest() {
    let manifest = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../release-compatibility.json");
    let manifest: Json = js::parse(&fs::read_text(manifest).unwrap()).unwrap();
    assert_eq!(manifest["storeEpoch"], STORE_FORMAT_EPOCH);
    let last = &STORE_FORMAT_HISTORY[STORE_FORMAT_HISTORY.len() - 2..];
    assert_eq!(
        SUPPORTED_STORE_FORMATS.to_vec(),
        last.iter().map(|format| format.epoch).collect::<Vec<_>>()
    );
}

#[test]
fn stamps_a_fresh_store_without_a_backup() {
    let store = TempStore::new();
    local(async {
        let outcome = enter_store_format(&store.dir, write_options()).await.unwrap();
        let fresh = StoreFormatOutcome {
            status: StoreFormatStatus::Fresh,
            epoch: STORE_FORMAT_EPOCH,
            backend: StoreBackend::File,
        };
        assert_eq!(outcome, fresh);
        let marker = read_store_format(&store.dir).await.unwrap().unwrap();
        assert_eq!((&*marker.epoch, &*marker.written_by), (STORE_FORMAT_EPOCH, "0.7.1"));
        assert!(store.backups().is_empty());
    });
}

#[test]
fn opens_a_same_format_store_in_place_and_records_the_newer_writer() {
    let store = legacy();
    mark(&store, STORE_FORMAT_EPOCH, "0.7.0");
    local(async {
        let outcome = enter_store_format(&store.dir, write_options()).await.unwrap();
        assert_eq!(outcome.status, StoreFormatStatus::Current);
        let marker = read_store_format(&store.dir).await.unwrap().unwrap();
        assert_eq!(marker.written_by, "0.7.1");
        assert!(store.backups().is_empty());
    });
}

#[test]
fn stamps_an_unmarked_store_a_released_0_7_daemon_wrote_without_converting_it() {
    local(async {
        let store = v070().await;
        let before = store.contents();
        let outcome = enter_store_format(&store.dir, read_options()).await.unwrap();
        assert_eq!(outcome.status, StoreFormatStatus::Adopted);
        // Only looked at in read mode.
        assert_eq!(read_store_format(&store.dir).await.unwrap(), None);
        assert_eq!(store.contents(), before);
        let outcome = enter_store_format(&store.dir, write_options()).await.unwrap();
        assert_eq!(outcome.status, StoreFormatStatus::Adopted);
        let marker = read_store_format(&store.dir).await.unwrap().unwrap();
        assert_eq!((&*marker.epoch, &*marker.written_by), (STORE_FORMAT_EPOCH, "0.7.1"));
        let mut after = store.contents();
        after.remove(STORE_FORMAT_FILE);
        assert_eq!(after, before);
        assert!(store.backups().is_empty());
    });
}

#[track_caller]
fn refuses_without(what: &str, damage: impl Fn(&TempStore)) {
    local(async {
        let store = v070().await;
        damage(&store);
        let before = store.contents();
        for options in [write_options(), read_options()] {
            let (reason, _) = refusal(enter_store_format(&store.dir, options).await);
            assert_eq!(reason, StoreFormatReason::CarryoverRequired, "{what}");
        }
        assert_eq!(store.contents(), before, "{what}");
        assert!(store.backups().is_empty(), "{what}");
    });
}

#[test]
fn refuses_an_unmarked_store_whose_0_7_evidence_is_not_whole() {
    let key = "private-execution/.execution-key";
    let id = "workspace-identity/id";
    let remove = |path: &'static str| move |store: &TempStore| fs::rm(store.at(path), RmOptions::all()).unwrap();
    refuses_without("no execution key", remove("private-execution"));
    refuses_without("a short execution key", |store| store.write(key, "short"));
    refuses_without("no identity", remove("workspace-identity"));
    refuses_without("a malformed identity", |store| store.write(id, "not-a-uuid\n"));
    refuses_without("a changed identity marker", |store| {
        store.write(".workspace-identified", "2\n")
    });
    refuses_without("a linked identity", |store| {
        store.write("../elsewhere-id", "00000000-0000-4000-8000-000000000000\n");
        fs::chmod(store.at("../elsewhere-id"), 0o600).unwrap();
        fs::unlink(store.at(id)).unwrap();
        fs::symlink(store.at("../elsewhere-id"), store.at(id), LinkKind::File).unwrap();
    });
}

#[test]
fn never_converts_an_older_store_during_ordinary_startup() {
    let store = legacy();
    local(async {
        for options in [write_options(), read_options()] {
            let (reason, message) = refusal(enter_store_format(&store.dir, options).await);
            assert_eq!(reason, StoreFormatReason::CarryoverRequired);
            assert!(
                message.starts_with("This store was written by an Orrery release before 0.7,"),
                "{message}"
            );
        }
        mark(&store, SUPPORTED_STORE_FORMATS[0], "0.6.0");
        let (reason, _) = refusal(enter_store_format(&store.dir, write_options()).await);
        assert_eq!(reason, StoreFormatReason::CarryoverRequired);
        let marker = read_store_format(&store.dir).await.unwrap().unwrap();
        assert_eq!(marker.epoch, SUPPORTED_STORE_FORMATS[0]);
        assert!(store.backups().is_empty());
    });
}

// These copies are made with `PosixPrivateCopy`, which refuses on Windows. The daemon has another there.
#[cfg(unix)]
#[test]
fn a_carryover_backs_up_verifies_and_reads_an_older_store_before_stamping_it() {
    let store = legacy();
    local(async {
        let at = clock("2026-11-22T01:02:03.004Z");
        let carry = Carry {
            injected: at,
            ..Carry::default()
        };
        let (from, backup) = carried(carry_forward(&store.dir, carry).await);
        assert_eq!(from, "unmarked");
        let name = "2026-11-22T01-02-03-004Z-from-unmarked";
        assert_eq!(backup, store.at(&format!("{STORE_FORMAT_BACKUP_DIR}/{name}")));
        let copied = files_in(&backup);
        assert_eq!(copied["runs/run_old.jsonl"], log("run_old").as_bytes());
        assert_eq!(copied["private-execution/payload"], b"opaque");
        let mut listed = fs::readdir(&backup).unwrap();
        listed.sort();
        assert_eq!(
            listed,
            [
                ".workspace-identified",
                STORE_FORMAT_BACKUP_MANIFEST,
                "private-execution",
                "runs"
            ]
        );
        if cfg!(unix) {
            let mode = |path: &str| fs::lstat(path).unwrap().mode & 0o777;
            assert_eq!(mode(&store.at(STORE_FORMAT_BACKUP_DIR)), 0o700);
            assert_eq!(mode(&node_path::join(&[&backup, "private-execution"])), 0o700);
            assert_eq!(mode(&node_path::join(&[&backup, "private-execution/payload"])), 0o600);
        }
        // The read check ran on a throwaway copy: the backup holds exactly the store's files.
        assert_eq!(
            fs::readdir(node_path::join(&[&backup, "runs"])).unwrap(),
            ["run_old.jsonl"]
        );
        let marker = read_store_format(&store.dir).await.unwrap().unwrap();
        assert_eq!((&*marker.epoch, marker.backup), (STORE_FORMAT_EPOCH, Some(backup)));
        assert_eq!(
            marker.updated_at,
            date::to_iso_string(date::parse("2026-11-22T01:02:03.004Z").unwrap())
        );
        for _ in 0..2 {
            let outcome = carry_forward(&store.dir, Carry::default()).await.unwrap();
            assert_eq!(outcome.status, StoreFormatStatus::Current);
        }
        assert_eq!(store.backups(), [name]);
    });
}

// These copies are made with `PosixPrivateCopy`, which refuses on Windows. The daemon has another there.
#[cfg(unix)]
#[test]
fn leaves_the_hooks_per_session_files_out_of_a_backup_and_does_not_count_their_changes_as_writes() {
    let store = legacy();
    local(async {
        // A live session's hook context and its spool, whose lines are not yet redacted.
        fs::mkdir_all_mode(store.at(HOOK_SESSION_DIR), 0o700).unwrap();
        store.write(&format!("{HOOK_SESSION_DIR}/ctx.json"), r#"{"probeKey":"k"}"#);
        let spool = format!("{HOOK_SESSION_DIR}/tool-calls-1-00000000-0000-4000-8000-000000000000.spool");
        store.write(&spool, "{\"input\":\"unredacted\"}\n");
        let spool = store.at(&spool);
        let carry = Carry {
            // The hook appends while the store is copied: not a write to the store.
            after_copy: Some(hook(move || fs::append_file(&spool, "{\"input\":\"more\"}\n").unwrap())),
            ..Carry::default()
        };
        let (_, backup) = carried(carry_forward(&store.dir, carry).await);
        let private = fs::readdir(node_path::join(&[&backup, "private-execution"])).unwrap();
        assert_eq!(private, ["payload"]);
        let snapshot = snapshot_store(&store.dir).await.unwrap();
        assert!(!snapshot.keys().any(|path| path.starts_with(HOOK_SESSION_DIR)));
    });
}

// These copies are made with `PosixPrivateCopy`, which refuses on Windows. The daemon has another there.
#[cfg(unix)]
#[test]
fn refuses_and_keeps_the_prior_format_when_another_writer_changes_the_store_during_the_copy() {
    let store = legacy();
    local(async {
        let file = store.at("runs/run_old.jsonl");
        let again = log("run_old").lines().nth(1).unwrap().to_owned() + "\n";
        let carry = Carry {
            after_copy: Some(hook(move || fs::append_file(&file, &again).unwrap())),
            ..Carry::default()
        };
        let (reason, _) = refusal(carry_forward(&store.dir, carry).await);
        assert_eq!(reason, StoreFormatReason::Busy);
        assert_eq!(read_store_format(&store.dir).await.unwrap(), None);
        assert!(store.backups().is_empty());
        // Once the other writer is gone, the next start carries it forward.
        store.write("runs/run_old.jsonl", log("run_old"));
        carried(carry_forward(&store.dir, Carry::default()).await);
    });
}

// These copies are made with `PosixPrivateCopy`, which refuses on Windows. The daemon has another there.
#[cfg(unix)]
#[test]
fn refuses_while_a_run_lease_is_live_or_cannot_be_read() {
    local(async {
        let store = legacy();
        fs::mkdir(store.at("leases")).unwrap();
        let lease = json!({
            "resource": "run_old",
            "holder": "orrery-serve@host:1",
            "pid": 1,
            "host": "host",
            "acquiredAt": date::now_iso(),
            "renewedAt": date::now_iso(),
            "ttlMs": 600_000,
        });
        store.write("leases/run_old.json", js::stringify(&lease));
        let (reason, _) = refusal(carry_forward(&store.dir, Carry::default()).await);
        assert_eq!(reason, StoreFormatReason::Busy);
        assert_eq!(read_store_format(&store.dir).await.unwrap(), None);

        let store = legacy();
        store.write("leases", "not a directory");
        let (reason, _) = refusal(carry_forward(&store.dir, Carry::default()).await);
        assert_eq!(reason, StoreFormatReason::Busy);
        assert_eq!(read_store_format(&store.dir).await.unwrap(), None);
    });
}

// These copies are made with `PosixPrivateCopy`, which refuses on Windows. The daemon has another there.
#[cfg(unix)]
#[test]
fn refuses_a_store_the_current_readers_cannot_read_leaving_it_unmarked() {
    let store = legacy();
    store.write("requests.json", "{not json");
    local(async {
        let (reason, _) = refusal(carry_forward(&store.dir, Carry::default()).await);
        assert_eq!(reason, StoreFormatReason::Unreadable);
        assert_eq!(read_store_format(&store.dir).await.unwrap(), None);
        assert!(store.backups().is_empty());
        assert_eq!(store.read("requests.json"), "{not json");
    });
}

// These copies are made with `PosixPrivateCopy`, which refuses on Windows. The daemon has another there.
#[cfg(unix)]
#[test]
fn keeps_the_newest_two_verified_backups_and_never_touches_anything_else_in_the_backups_folder() {
    let previous = SUPPORTED_STORE_FORMATS[0];
    let store = legacy();
    fs::mkdir_mode(store.at(STORE_FORMAT_BACKUP_DIR), 0o700).unwrap();
    let inside = |name: &str| store.at(&format!("{STORE_FORMAT_BACKUP_DIR}/{name}"));
    // Looks like one of ours but carries no manifest: kept.
    let unknown = "2020-01-01T00-00-00-000Z-from-unmarked";
    fs::mkdir(inside(unknown)).unwrap();
    fs::write_file(inside("notes.txt"), "mine").unwrap();
    // Left by an interrupted carryover: removed.
    fs::mkdir(inside(".partial-00000000-0000-4000-8000-000000000000")).unwrap();
    local(async {
        for (day, version) in [("20", "0.6.0"), ("21", "0.6.1"), ("22", "0.6.2")] {
            mark(&store, previous, version);
            let carry = Carry {
                injected: clock(&format!("2026-11-{day}T00:00:00Z")),
                ..Carry::default()
            };
            assert_eq!(carried(carry_forward(&store.dir, carry).await).0, previous);
        }
    });
    let kept = [
        unknown.to_owned(),
        format!("2026-11-21T00-00-00-000Z-from-{previous}"),
        format!("2026-11-22T00-00-00-000Z-from-{previous}"),
        "notes.txt".to_owned(),
    ];
    assert_eq!(store.backups(), kept);
}

#[test]
fn refuses_a_backups_folder_that_is_not_a_private_directory() {
    let store = legacy();
    store.write(STORE_FORMAT_BACKUP_DIR, "not a directory");
    local(async {
        let (reason, _) = refusal(carry_forward(&store.dir, Carry::default()).await);
        assert_eq!(reason, StoreFormatReason::BackupsUnsafe);
        assert_eq!(read_store_format(&store.dir).await.unwrap(), None);
    });
}

#[test]
fn refuses_a_store_written_by_a_newer_format_without_changing_it() {
    let store = legacy();
    mark(&store, "future-format-v9", "0.9.0");
    let before = store.contents();
    local(async {
        for options in [write_options(), read_options()] {
            let (reason, message) = refusal(enter_store_format(&store.dir, options).await);
            assert_eq!(reason, StoreFormatReason::Newer);
            assert!(message.contains("Orrery 0.9.0"), "{message}");
        }
    });
    assert_eq!(store.contents(), before);
    assert!(store.backups().is_empty());
}

/// A Windows backup is an archive, which only the command line puts back (#1797); elsewhere it is a folder.
#[test]
fn a_newer_store_says_how_to_go_back_to_its_backup() {
    let kept = "to use this version (changes made after that backup are not in it).";
    for (backup, how) in [
        ("format-backups/2026-11-21", ""),
        (
            "format-backups/store-backup-1.zip",
            " To go back to that backup, run `orrery store restore \"format-backups/store-backup-1.zip\" <new folder>`. Do not extract that backup by hand: extraction does not restore the access rules that keep the store's private records to you.",
        ),
    ] {
        let store = legacy();
        let marker = json!({
            "format": 1, "epoch": "future-format-v9", "writtenBy": "0.9.0", "updatedAt": "2026-11-21T00:00:00.000Z",
            "backup": backup,
        });
        store.write(STORE_FORMAT_FILE, marker.to_string());
        let (_, message) = refusal(local(enter_store_format(&store.dir, write_options())));
        let expected = format!(", or restore the backup in {backup} {kept}{how}");
        assert!(message.ends_with(&expected), "{message}");
    }
}

#[test]
fn refuses_a_known_format_older_than_the_supported_window() {
    // As in the TypeScript: nothing has aged out yet, so this checks something once there is a third
    // format, without anyone having to remember it.
    if STORE_FORMAT_HISTORY.len() < 3 {
        return;
    }
    let store = TempStore::made();
    mark(&store, STORE_FORMAT_HISTORY[0].epoch, "0.6.0");
    let (reason, _) = refusal(local(enter_store_format(&store.dir, write_options())));
    assert_eq!(reason, StoreFormatReason::TooOld);
}

#[test]
fn refuses_a_damaged_marker() {
    let store = TempStore::made();
    store.write(STORE_FORMAT_FILE, "{not json");
    local(async {
        let (reason, _) = refusal(enter_store_format(&store.dir, write_options()).await);
        assert_eq!(reason, StoreFormatReason::Damaged);
    });
}

// These copies are made with `PosixPrivateCopy`, which refuses on Windows. The daemon has another there.
#[cfg(unix)]
#[test]
fn refuses_to_carry_forward_a_store_that_holds_links() {
    let store = legacy();
    fs::symlink(store.at("runs/run_old.jsonl"), store.at("linked.jsonl"), LinkKind::File).unwrap();
    local(async {
        let (reason, _) = refusal(carry_forward(&store.dir, Carry::default()).await);
        assert_eq!(reason, StoreFormatReason::Unreadable);
        assert_eq!(read_store_format(&store.dir).await.unwrap(), None);
        assert!(store.backups().is_empty());
    });
}
