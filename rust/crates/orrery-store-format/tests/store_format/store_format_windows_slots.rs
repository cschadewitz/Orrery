//! From packages/store/test/store-format-windows-slots.test.ts. Windows store format carryover (#910):
//! the backup goes into a slot file that survived a Windows restart (bound by file ID and BootId),
//! rewritten in place and flushed before the marker is created; the archive is the durable record of the
//! conversion across a lost marker. Runs on any platform with Windows' BootId chosen by the test.

use std::collections::BTreeMap;
use std::process::Command;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};

use orrery_base::{Json, Result, json, node_path};
use orrery_js::{buffer, date, json as js};
use orrery_store::{EntryKind, PosixPrivateCopy, STORE_FORMAT_FILE};
use orrery_store_format::backup_archive::{ArchiveDamaged, ArchiveEntry, read_archive, write_archive_slot};
use orrery_store_format::store_format::{
    CarryoverSettled, Injected, STORE_FORMAT_EPOCH, STORE_FORMAT_HISTORY, StoreFormatMode, StoreFormatOptions,
    StoreFormatOutcome, StoreFormatReason, WINDOWS_STORE_CARRYOVER, enter_store_format, read_store_format,
};
use orrery_store_format::store_format_carryover::{
    STORE_FORMAT_BACKUP_DIR, STORE_FORMAT_BACKUP_MANIFEST, STORE_FORMAT_BACKUP_SLOTS, SlotChoice, choose_backup_slot,
    find_recovery_record,
};
use orrery_sys::NodeError;
use orrery_sys::fs::{OpenFlags, faults, sync as fs};
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::support::*;

fn legacy() -> TempStore {
    let store = TempStore::made();
    store.legacy();
    fs::mkdir(store.at("empty-dir")).unwrap();
    store
}

fn slot(store: &TempStore, number: usize) -> String {
    store.at(&format!(
        "{STORE_FORMAT_BACKUP_DIR}/{}",
        STORE_FORMAT_BACKUP_SLOTS[number]
    ))
}

fn slot_bytes(store: &TempStore) -> [Vec<u8>; 2] {
    [0, 1].map(|number| fs::read_file(slot(store, number)).unwrap())
}

/// Windows, in the session with this BootId.
fn windows(boot: Option<i64>) -> Injected {
    Injected {
        platform: Some("win32"),
        boot_id: Some(Rc::new(move || boot)),
        ..Injected::default()
    }
}

/// Windows' BootId in the session that created the slots, and after a restart.
const FIRST: i64 = 41;
const RESTARTED: i64 = 42;

async fn carry_in(store: &TempStore, boot: i64) -> Result<StoreFormatOutcome> {
    let carry = Carry {
        injected: windows(Some(boot)),
        ..Carry::default()
    };
    carry_forward(&store.dir, carry).await
}

/// The slots, created in [`FIRST`].
async fn make_slots(store: &TempStore) {
    let (reason, _) = refusal(carry_in(store, FIRST).await);
    assert_eq!(reason, StoreFormatReason::Undurable);
}

/// Slots created in boot 41, then a carryover after Windows restarted.
async fn carried_once(store: &TempStore) -> (String, String) {
    make_slots(store).await;
    carried(carry_in(store, RESTARTED).await)
}

fn open_options(boot: i64, mode: StoreFormatMode) -> StoreFormatOptions {
    StoreFormatOptions {
        privacy: Some(Rc::new(PosixPrivateCopy)),
        injected: windows(Some(boot)),
        ..StoreFormatOptions::new("0.8.0", mode)
    }
}

fn identity_of(path: &str) -> Json {
    js::parse(&fs::read_text(path).unwrap()).unwrap()
}

/// Break bytes 100 to 164 of `path`.
fn damage(path: &str) {
    let file = fs::open(path, OpenFlags::R_PLUS).unwrap();
    file.write(&[0; 64], Some(100)).unwrap();
    file.close().unwrap();
}

/// What a Python script prints as JSON about `archive`.
fn python(script: &str, archive: &str) -> Json {
    let output = Command::new("python3").args(["-I", "-c", script, archive]).output();
    let output = output.expect("the archive tests read archives with python3");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    js::parse_slice(&output.stdout).unwrap()
}

/// An independent ZIP reader: Python's zipfile, which also checks every CRC.
fn python_unzip(archive: &str) -> BTreeMap<String, Vec<u8>> {
    let script = "import base64, json, sys, zipfile
z = zipfile.ZipFile(sys.argv[1])
assert z.testzip() is None
print(json.dumps({i.filename: base64.b64encode(z.read(i)).decode() for i in z.infolist() if not i.is_dir()}))";
    let files = python(script, archive);
    let decode = |bytes: &Json| buffer::from_base64(bytes.as_str().unwrap());
    let decoded = files.as_object().unwrap().iter();
    decoded.map(|(name, bytes)| (name.clone(), decode(bytes))).collect()
}

fn manifest(from: &str, to: &str, at: &str, slot: Json) -> Json {
    json!({
        "format": 1,
        "tool": "orca-store-format", // rename-keep: persisted name kept on purpose
        "from": from,
        "to": to,
        "createdAt": at,
        "files": 0,
        "signature": "0".repeat(64),
        "slot": slot,
    })
}

/// Rewrite the slot at `path` as an archive of `manifest` alone.
async fn write_record(path: &str, manifest: &Json) {
    let source = tempfile::tempdir().unwrap();
    let source = source.path().to_str().unwrap();
    fs::write_file(
        node_path::join(&[source, STORE_FORMAT_BACKUP_MANIFEST]),
        js::stringify(manifest),
    )
    .unwrap();
    let entry = ArchiveEntry {
        path: STORE_FORMAT_BACKUP_MANIFEST.to_owned(),
        kind: EntryKind::File,
        mtime: None,
    };
    write_archive_slot(path, source, vec![entry]).await.unwrap();
}

fn history() -> Vec<&'static str> {
    STORE_FORMAT_HISTORY.iter().map(|format| format.epoch).collect()
}

#[test]
fn is_on_by_default_since_the_power_cut_test_and_carries_after_a_restart() {
    const { assert!(WINDOWS_STORE_CARRYOVER) };
    let store = legacy();
    let (from, backup) = local(carried_once(&store));
    assert_eq!((&*from, backup), ("unmarked", slot(&store, 0)));
}

#[test]
fn switched_off_stays_refused_on_windows_touching_nothing() {
    let store = legacy();
    let before = store.contents();
    let carry = Carry {
        injected: Injected {
            windows_carryover: Some(false),
            ..windows(Some(RESTARTED))
        },
        ..Carry::default()
    };
    let (reason, message) = refusal(local(carry_forward(&store.dir, carry)));
    assert_eq!(reason, StoreFormatReason::Undurable);
    assert!(message.contains("does not yet change"), "{message}");
    assert_eq!(store.contents(), before);
    assert!(!fs::exists(store.at(STORE_FORMAT_BACKUP_DIR)));
}

#[test]
fn creates_the_slots_each_recording_its_file_and_boot_and_refuses_until_windows_restarts() {
    let store = legacy();
    let before = store.contents();
    local(async {
        make_slots(&store).await;
        make_slots(&store).await;
        assert_eq!(store.contents(), before);
        assert_eq!(read_store_format(&store.dir).await.unwrap(), None);
        assert_eq!(store.backups(), STORE_FORMAT_BACKUP_SLOTS);
        for (number, name) in STORE_FORMAT_BACKUP_SLOTS.iter().enumerate() {
            let info = fs::lstat(slot(&store, number)).unwrap();
            let identity = json!({
                "format": 1,
                "tool": "orca-backup-slot", // rename-keep: persisted name kept on purpose
                "slot": name,
                "volume": info.dev.to_string(),
                "file": info.ino.to_string(),
                "createdBoot": 41,
            });
            assert_eq!(identity_of(&slot(&store, number)), identity);
        }
        // An unreadable BootId never makes a slot usable.
        let carry = Carry {
            injected: windows(None),
            ..Carry::default()
        };
        let (reason, _) = refusal(carry_forward(&store.dir, carry).await);
        assert_eq!(reason, StoreFormatReason::Undurable);
    });
}

#[test]
fn archives_the_whole_store_into_a_slot_flushed_before_the_marker_names_it() {
    let store = legacy();
    let before = store.contents();
    local(async {
        let (from, backup) = carried_once(&store).await;
        assert_eq!((&*from, &*backup), ("unmarked", &*slot(&store, 0)));
        let marker = read_store_format(&store.dir).await.unwrap().unwrap();
        assert_eq!((&*marker.epoch, marker.backup), (STORE_FORMAT_EPOCH, Some(backup)));
        // No published backup directory and no scratch left: just the slots.
        assert_eq!(store.backups(), STORE_FORMAT_BACKUP_SLOTS);
        assert_eq!(identity_of(&slot(&store, 1))["createdBoot"], 41);

        let listing = read_archive(&slot(&store, 0), &[], None).await.unwrap();
        let mut names: Vec<_> = listing.entries.keys().map(String::as_str).collect();
        names.sort_unstable();
        let expected = [
            ".workspace-identified",
            "empty-dir/",
            STORE_FORMAT_BACKUP_MANIFEST,
            "private-execution/",
            "private-execution/payload",
            "runs/",
            "runs/run_old.jsonl",
        ];
        assert_eq!(names, expected);
    });
    let mut unzipped = python_unzip(&slot(&store, 0));
    let manifest = unzipped.remove(STORE_FORMAT_BACKUP_MANIFEST).unwrap();
    let manifest = js::parse(&buffer::to_utf8(&manifest)).unwrap();
    // The archive names its conversion and the very slot it was written into.
    assert_eq!(manifest["tool"], "orca-store-format"); // rename-keep: persisted name kept on purpose
    assert_eq!(
        (&manifest["from"], &manifest["to"]),
        (&json!("unmarked"), &json!(STORE_FORMAT_EPOCH))
    );
    assert_eq!((&manifest["format"], &manifest["files"]), (&json!(1), &json!(3)));
    assert_eq!(manifest["slot"]["slot"], STORE_FORMAT_BACKUP_SLOTS[0]);
    assert_eq!(manifest["slot"]["createdBoot"], 41);
    assert_eq!(unzipped, before);
}

#[test]
fn a_copied_or_replaced_slot_is_not_the_file_that_survived_the_restart() {
    let store = legacy();
    local(async {
        make_slots(&store).await;
        // Both slots replaced by copies carrying the old identity (a new file ID each).
        for path in [0, 1].map(|number| slot(&store, number)) {
            // Written beside the original, then renamed over it, so the copy cannot reuse its inode.
            let copy = format!("{path}.copy");
            fs::copy_file(&path, &copy, true).unwrap();
            fs::rename(copy, path).unwrap();
        }
        let (reason, _) = refusal(carry_in(&store, RESTARTED).await);
        assert_eq!(reason, StoreFormatReason::Undurable);
        assert_eq!(identity_of(&slot(&store, 0))["createdBoot"], 42);
        assert_eq!(carried(carry_in(&store, 43).await).1, slot(&store, 0));
    });
}

#[test]
fn a_lost_marker_over_an_unchanged_store_is_finished_from_the_slot_archive_overwriting_nothing() {
    let store = legacy();
    local(async {
        carried_once(&store).await;
        let slots = slot_bytes(&store);
        // Power cut: the marker's rename did not reach the disk.
        fs::unlink(store.at(STORE_FORMAT_FILE)).unwrap();
        let outcome = carried(carry_in(&store, 43).await);
        assert_eq!(outcome, ("unmarked".to_owned(), slot(&store, 0)));
        let marker = read_store_format(&store.dir).await.unwrap().unwrap();
        assert_eq!(
            (&*marker.epoch, marker.backup),
            (STORE_FORMAT_EPOCH, Some(slot(&store, 0)))
        );
        assert_eq!(slot_bytes(&store), slots);
    });
}

#[test]
fn a_lost_marker_after_new_format_writes_is_refused_and_the_only_backup_is_never_reused() {
    let store = legacy();
    local(async {
        carried_once(&store).await;
        let [archived, _] = slot_bytes(&store);
        fs::unlink(store.at(STORE_FORMAT_FILE)).unwrap();
        store.write("runs/run_new.jsonl", log("run_new"));
        let granted = Granted::new(Fence::held(), None);
        for _ in 0..2 {
            let options = open_options(43, StoreFormatMode::Write);
            let (reason, message) = refusal(granted.enter(&store.dir, options).await);
            assert_eq!(reason, StoreFormatReason::Interrupted);
            // How to go back to it: with the command line, and never by extracting it by hand.
            let restore = format!("`orrery store restore \"{}\" <new folder>`", slot(&store, 0));
            assert!(message.contains(&restore), "{message}");
            assert!(message.contains("Do not extract that backup"), "{message}");
            for advice in ["Expand-Archive", "Extract all"] {
                assert!(!message.contains(advice), "{message}");
            }
        }
        assert_eq!(*granted.settled.borrow(), [CarryoverSettled::Refused; 2]);
        assert_eq!(read_store_format(&store.dir).await.unwrap(), None);
        assert_eq!(slot_bytes(&store)[0], archived);
    });
    // Restoring that archive returns the store as it was before the conversion.
    assert!(!python_unzip(&slot(&store, 0)).contains_key("runs/run_new.jsonl"));
}

#[test]
fn a_partly_written_slot_archive_with_no_marker_is_no_record_and_the_carryover_uses_the_other_slot() {
    // #947: a power cut while the archive was written. Its manifest and directory reached the disk, some
    // data did not, and the marker (created only after the flush) never existed.
    let store = legacy();
    local(async {
        carried_once(&store).await;
        fs::unlink(store.at(STORE_FORMAT_FILE)).unwrap();
        let before = store.contents();
        damage(&slot(&store, 0));
        let error = read_archive(&slot(&store, 0), &[], None).await.unwrap_err();
        assert!(error.message().contains("archive entry"), "{error}");
        let [torn, _] = slot_bytes(&store);
        let outcome = carried(carry_in(&store, 43).await);
        assert_eq!(outcome, ("unmarked".to_owned(), slot(&store, 1)));
        let marker = read_store_format(&store.dir).await.unwrap().unwrap();
        assert_eq!(
            (&*marker.epoch, marker.backup),
            (STORE_FORMAT_EPOCH, Some(slot(&store, 1)))
        );
        assert_eq!(slot_bytes(&store)[0], torn);
        assert!(
            !read_archive(&slot(&store, 1), &[], None)
                .await
                .unwrap()
                .entries
                .is_empty()
        );
        // The store's own files are untouched; only the new marker was added.
        let mut after = store.contents();
        after.remove(STORE_FORMAT_FILE);
        assert_eq!(after, before);
    });
}

#[test]
fn an_archive_that_cannot_be_read_stays_a_record() {
    // #947 review: only the archive's own bytes may prove it partly written. A read error says nothing
    // about them, so the record stays and the conversion is refused on that uncertainty.
    let store = legacy();
    local(async {
        carried_once(&store).await;
        fs::unlink(store.at(STORE_FORMAT_FILE)).unwrap();
        let history = history();
        let pending = async || {
            let records = find_recovery_record(&store.dir, None, STORE_FORMAT_EPOCH, &history).await;
            records
                .pending
                .into_iter()
                .map(|record| record.path)
                .collect::<Vec<_>>()
        };
        // A slot this small is opened to look for an identity, for the manifest, and last to read all of it.
        let io_error = || {
            let (path, opened) = (slot(&store, 0), AtomicUsize::new(0));
            faults::on(move |call| {
                let last = call.syscall == "open" && call.path == path && opened.fetch_add(1, Ordering::SeqCst) == 2;
                last.then(|| NodeError::of("EIO", "read"))
            })
        };
        let failing = io_error();
        assert_eq!(pending().await, [slot(&store, 0)]);
        drop(failing);
        // The same slot, readable, is a complete record; damaged in its own bytes, it is none.
        assert_eq!(pending().await, [slot(&store, 0)]);
        damage(&slot(&store, 0));
        assert!(pending().await.is_empty());
        let _failing = io_error();
        assert_eq!(pending().await, [slot(&store, 0)]);
    });
}

#[test]
fn a_slot_archive_recording_a_newer_format_is_refused_even_with_the_marker_gone() {
    let store = legacy();
    local(async {
        carried_once(&store).await;
        let path = slot(&store, 0);
        let listing = read_archive(&path, &[STORE_FORMAT_BACKUP_MANIFEST], None)
            .await
            .unwrap();
        let mut manifest = js::parse(&buffer::to_utf8(&listing.texts[STORE_FORMAT_BACKUP_MANIFEST])).unwrap();
        manifest["to"] = "future-format-v9".into();
        write_record(&path, &manifest).await;
        let opened = enter_store_format(&store.dir, open_options(43, StoreFormatMode::Write)).await;
        assert_eq!(refusal(opened).0, StoreFormatReason::Newer);
        fs::unlink(store.at(STORE_FORMAT_FILE)).unwrap();
        assert_eq!(refusal(carry_in(&store, 43).await).0, StoreFormatReason::Newer);
    });
}

/// From `store-format-restore.test.ts`; the restore itself is the command line's.
#[test]
fn an_archive_that_lists_a_name_twice_is_damaged() {
    let source = tempfile::tempdir().unwrap();
    std::fs::write(source.path().join("a"), "x").unwrap();
    let archive = source.path().join("store-backup-1.zip").to_str().unwrap().to_owned();
    fs::write_file(&archive, "").unwrap();
    let entry = || ArchiveEntry {
        path: "a".to_owned(),
        kind: EntryKind::File,
        mtime: None,
    };
    local(async {
        write_archive_slot(&archive, source.path().to_str().unwrap(), vec![entry(), entry()])
            .await
            .unwrap();
        let error = read_archive(&archive, &[], None).await.unwrap_err();
        assert!(error.message().contains("listed twice"), "{error}");
    });
}

/// Slots created in boot 41, each then holding a record of a conversion to one of `to`.
async fn with_records(store: &TempStore, to: [&str; 2]) {
    make_slots(store).await;
    for (number, to) in to.into_iter().enumerate() {
        let path = slot(store, number);
        let at = format!("2026-11-22T00:0{number}:00.000Z");
        write_record(&path, &manifest("unmarked", to, &at, identity_of(&path))).await;
    }
}

#[test]
fn a_newer_record_is_never_masked_by_a_pending_one_switched_off_or_on() {
    let newer = "future-format-v9";
    for records in [[STORE_FORMAT_EPOCH, newer], [newer, STORE_FORMAT_EPOCH]] {
        let store = legacy();
        local(async {
            with_records(&store, records).await;
            let before = slot_bytes(&store);
            // Every Windows open checks, whatever it is for.
            for mode in [StoreFormatMode::Write, StoreFormatMode::Read] {
                let (reason, _) = refusal(enter_store_format(&store.dir, open_options(RESTARTED, mode)).await);
                assert_eq!(reason, StoreFormatReason::Newer);
            }
            let (reason, message) = refusal(carry_in(&store, RESTARTED).await);
            assert_eq!(reason, StoreFormatReason::Newer);
            assert!(message.contains(newer), "{message}");
            assert!(message.contains("orrery store restore"), "{message}");
            assert_eq!(read_store_format(&store.dir).await.unwrap(), None);
            assert_eq!(slot_bytes(&store), before);
        });
    }
}

#[test]
fn two_pending_records_are_ambiguous_so_both_are_kept() {
    let store = legacy();
    local(async {
        with_records(&store, [STORE_FORMAT_EPOCH; 2]).await;
        let before = slot_bytes(&store);
        let (reason, message) = refusal(carry_in(&store, RESTARTED).await);
        assert_eq!(reason, StoreFormatReason::Interrupted);
        assert!(message.starts_with("Both backups "), "{message}");
        let either = store.at("format-backups/<backup you choose>");
        for said in [
            "Neither was selected",
            "choose one yourself",
            &format!("orrery store restore \"{either}\""),
            "separate new folder",
        ] {
            assert!(message.contains(said), "{said}: {message}");
        }
        assert!(!message.contains("that backup"), "{message}");
        assert_eq!(read_store_format(&store.dir).await.unwrap(), None);
        assert_eq!(slot_bytes(&store), before);
    });
}

#[test]
fn chooses_an_identity_only_slot_first_then_a_settled_archive_never_the_markers_own_backup() {
    let store = legacy();
    local(async {
        carried_once(&store).await;
        let slots = [0, 1].map(|number| slot(&store, number));
        let mut history = history();
        history.push("next-format");
        let choose = async |keep: Option<&str>, boot, marker_epoch: &str| {
            let choice = SlotChoice {
                keep,
                boot: Some(boot),
                marker_epoch: Some(marker_epoch),
                history: &history,
            };
            let chosen = choose_backup_slot(&store.dir, &PosixPrivateCopy, choice).await;
            chosen.map(|slot| slot.path)
        };
        assert_eq!(
            choose(Some(&slots[0]), 43, STORE_FORMAT_EPOCH).await.as_ref(),
            Some(&slots[1])
        );
        // Slot 2 used too: slot 1's archive converted to the marker's own format, so it is settled.
        let record = manifest(
            STORE_FORMAT_EPOCH,
            "next-format",
            &date::now_iso(),
            identity_of(&slots[1]),
        );
        write_record(&slots[1], &record).await;
        assert_eq!(
            choose(Some(&slots[1]), 43, "next-format").await.as_ref(),
            Some(&slots[0])
        );
        // While the marker is still on the earlier format, neither archive is settled.
        let earlier = STORE_FORMAT_HISTORY[STORE_FORMAT_HISTORY.len() - 2].epoch;
        assert_eq!(choose(None, 43, earlier).await, None);
        // In the boot that created them, nothing is usable.
        assert_eq!(choose(None, FIRST, "next-format").await, None);
    });
}

#[test]
fn a_half_written_slot_is_kept_never_stamped_over_and_the_retry_uses_the_other_slot() {
    let store = legacy();
    local(async {
        make_slots(&store).await;
        let torn = [&b"PK\x03\x04 torn"[..], &[0; 8192]].concat();
        fs::write_file(slot(&store, 1), &torn).unwrap();
        assert_eq!(carried(carry_in(&store, RESTARTED).await).1, slot(&store, 0));
        assert_eq!(slot_bytes(&store)[1], torn);
    });
}

#[test]
fn a_slot_that_is_not_private_is_never_used() {
    let store = legacy();
    local(async {
        make_slots(&store).await;
        let carry = Carry {
            privacy: Privacy::new(|path, _| !path.ends_with(".zip")),
            injected: windows(Some(RESTARTED)),
            ..Carry::default()
        };
        let (reason, _) = refusal(carry_forward(&store.dir, carry).await);
        assert_eq!(reason, StoreFormatReason::BackupsUnsafe);
        assert_eq!(read_store_format(&store.dir).await.unwrap(), None);
    });
}

#[test]
fn an_ordinary_windows_open_creates_the_slots_so_a_later_carryover_need_not_wait() {
    local(async {
        let store = TempStore::new();
        let options = open_options(FIRST, StoreFormatMode::Write);
        enter_store_format(&store.dir, options).await.unwrap();
        for number in [0, 1] {
            assert_eq!(identity_of(&slot(&store, number))["createdBoot"], 41);
        }
        // Without a privacy backend, nothing is created.
        let other = TempStore::new();
        let options = StoreFormatOptions {
            privacy: None,
            ..open_options(FIRST, StoreFormatMode::Write)
        };
        enter_store_format(&other.dir, options).await.unwrap();
        assert!(!fs::exists(other.at(STORE_FORMAT_BACKUP_DIR)));
    });
}

#[test]
fn the_automatic_carryover_keeps_the_update_handoff_while_it_waits_for_a_restart() {
    let store = legacy();
    let granted = Granted::new(Fence::held(), None);
    local(async {
        let first = open_options(FIRST, StoreFormatMode::Write);
        let (reason, _) = refusal(granted.enter(&store.dir, first).await);
        assert_eq!(reason, StoreFormatReason::Undurable);
        assert!(granted.settled.borrow().is_empty());
        let restarted = open_options(RESTARTED, StoreFormatMode::Write);
        assert_eq!(carried(granted.enter(&store.dir, restarted).await).1, slot(&store, 0));
        assert_eq!(*granted.settled.borrow(), [CarryoverSettled::Carried]);
    });
}

#[test]
fn a_lost_fence_before_the_slots_are_touched_changes_nothing() {
    let store = legacy();
    let carry = Carry {
        fence: Fence::held_for(0),
        injected: windows(Some(RESTARTED)),
        ..Carry::default()
    };
    let (reason, _) = refusal(local(carry_forward(&store.dir, carry)));
    assert_eq!(reason, StoreFormatReason::FenceLost);
    assert!(!fs::exists(store.at(STORE_FORMAT_BACKUP_DIR)));
}

#[test]
fn rewrites_an_existing_slot_in_place_and_detects_a_damaged_entry() {
    let root = tempfile::tempdir().unwrap();
    let at = |path: &str| node_path::join(&[root.path().to_str().unwrap(), path]);
    fs::mkdir_all(at("src/a")).unwrap();
    fs::write_file(at("src/a/x.bin"), vec![7; 200_000]).unwrap();
    fs::write_file(at("src/note.txt"), "héllo").unwrap();
    let target = at("slot.zip");
    // Longer old content: the rewrite must truncate it.
    fs::write_file(&target, vec![1; 500_000]).unwrap();
    let entry = |path: &str, kind| ArchiveEntry {
        path: path.to_owned(),
        kind,
        mtime: None,
    };
    let entries = vec![
        entry("a", EntryKind::Dir),
        entry("a/x.bin", EntryKind::File),
        entry("note.txt", EntryKind::File),
    ];
    local(async {
        write_archive_slot(&target, &at("src"), entries).await.unwrap();
        let listing = read_archive(&target, &[], None).await.unwrap();
        let mut names: Vec<_> = listing.entries.keys().collect();
        names.sort();
        assert_eq!(names, ["a/", "a/x.bin", "note.txt"]);
        // In the order they were given; a listing here has none.
        let names = "import json, sys, zipfile
print(json.dumps(zipfile.ZipFile(sys.argv[1]).namelist()))";
        assert_eq!(python(names, &target), json!(["a/", "a/x.bin", "note.txt"]));
        assert_eq!(python_unzip(&target)["note.txt"], "héllo".as_bytes());
        // Flip one stored byte: the checksum catches it.
        let file = fs::open(&target, OpenFlags::R_PLUS).unwrap();
        file.write(&[9], Some(100)).unwrap();
        file.close().unwrap();
        let error = read_archive(&target, &[], None).await.unwrap_err();
        assert!(error.message().contains("checksum"), "{error}");
        assert!(error.attached::<ArchiveDamaged>().is_some());
        // The slot must already exist: it is never created here.
        let error = write_archive_slot(&at("missing.zip"), &at("src"), Vec::new())
            .await
            .unwrap_err();
        assert!(error.is_errno("ENOENT"), "{error}");
    });
}
