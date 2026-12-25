//! From packages/store/test/store-format-fenced.test.ts: automatic store carryover under a held writer
//! fence, and verified private copies (#897).

use std::cell::Cell;
use std::rc::Rc;

use orrery_base::Result;
use orrery_store::{EntryKind, PosixPrivateCopy, PrivateCopyBackend};
use orrery_store_format::store_format::{
    CarryoverSettled, STORE_FORMAT_EPOCH, StoreFormatMode, StoreFormatOptions, StoreFormatReason, StoreFormatStatus,
    enter_store_format, read_store_format,
};
use orrery_store_format::store_format_carryover::{STORE_FORMAT_BACKUP_DIR, STORE_UPDATE_HANDOFF_FILE};
use orrery_sys::fs::sync as fs;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::support::*;

/// An unmarked store from before the marker, without 0.7 evidence: ordinary startup refuses it.
fn legacy() -> TempStore {
    let store = TempStore::made();
    store.legacy();
    store
}

fn options() -> StoreFormatOptions {
    StoreFormatOptions::new("0.8.0", StoreFormatMode::Write)
}

#[test]
fn carries_the_store_forward_on_startup_only_with_an_authority_and_settles_it() {
    let store = legacy();
    let before = store.contents();
    local(async {
        // No authority: exactly the ordinary refusal, nothing changed.
        let unanswered = StoreFormatOptions {
            carryover: Some(Rc::new(|| Box::pin(async { Ok(None) }))),
            ..options()
        };
        let (reason, _) = refusal(enter_store_format(&store.dir, unanswered).await);
        assert_eq!(reason, StoreFormatReason::CarryoverRequired);
        assert_eq!(store.contents(), before);
        assert!(store.backups().is_empty());

        let fence = Fence::held();
        let granted = Granted::new(fence.clone(), None);
        let outcome = granted.enter(&store.dir, options()).await;
        assert_eq!(outcome.as_ref().unwrap().epoch, STORE_FORMAT_EPOCH);
        assert_eq!(carried(outcome).0, "unmarked");
        assert_eq!(*granted.settled.borrow(), [CarryoverSettled::Carried]);
        let marker = read_store_format(&store.dir).await.unwrap().unwrap();
        assert_eq!((&*marker.epoch, &*marker.written_by), (STORE_FORMAT_EPOCH, "0.8.0"));
        assert_eq!(store.backups().len(), 1);
        // Checked before the copy, after it, after the read check, before publishing, before the marker.
        assert_eq!(fence.checks.get(), 5);
        // The next start opens it in place and never asks again.
        let asked = Rc::new(Cell::new(false));
        let ask = asked.clone();
        let asking = StoreFormatOptions {
            carryover: Some(Rc::new(move || {
                ask.set(true);
                Box::pin(async { Ok(None) })
            })),
            ..options()
        };
        let outcome = enter_store_format(&store.dir, asking).await.unwrap();
        assert_eq!(outcome.status, StoreFormatStatus::Current);
        assert!(!asked.get());
    });
}

/// Loses the fence after `holds` checks, and answers with the backups that leaves.
async fn loses_fence(holds: usize) -> usize {
    let store = legacy();
    let before = store.contents();
    let granted = Granted::new(Fence::held_for(holds), None);
    let (reason, _) = refusal(granted.enter(&store.dir, options()).await);
    assert_eq!(reason, StoreFormatReason::FenceLost);
    assert_eq!(*granted.settled.borrow(), [CarryoverSettled::Refused]);
    assert_eq!(read_store_format(&store.dir).await.unwrap(), None);
    assert_eq!(store.contents(), before);
    store.backups().len()
}

#[test]
fn a_lost_fence_leaves_the_prior_format_in_charge() {
    local(async {
        assert_eq!(loses_fence(0).await, 0, "already lost: nothing is copied");
        assert_eq!(loses_fence(1).await, 0, "lost mid-copy: the copy is discarded");
        // A published backup is a complete, verified one; it changes nothing about the store.
        assert_eq!(loses_fence(4).await, 1, "lost after the backup, before the marker");
    });
}

#[test]
fn refuses_when_a_second_writer_changes_the_store_during_the_copy_even_with_the_fence_held() {
    let store = legacy();
    let file = store.at("runs/run_new.jsonl");
    let write = hook(move || fs::write_file(&file, log("run_new")).unwrap());
    let granted = Granted::new(Fence::held(), Some(write));
    local(async {
        let (reason, _) = refusal(granted.enter(&store.dir, options()).await);
        assert_eq!(reason, StoreFormatReason::Busy);
        assert_eq!(*granted.settled.borrow(), [CarryoverSettled::Refused]);
        assert_eq!(read_store_format(&store.dir).await.unwrap(), None);
        assert!(store.backups().is_empty());
    });
}

#[test]
fn retries_an_interrupted_carryover_on_the_next_start_and_clears_what_the_interruption_left() {
    let store = legacy();
    let before = store.contents();
    local(async {
        let interrupted = Granted::new(Fence::held(), Some(failing_hook("process ended mid-copy")));
        let error = interrupted.enter(&store.dir, options()).await.unwrap_err();
        assert_eq!(error.message(), "process ended mid-copy");
        // Not a refusal: the handoff stays for the next start to retry under the same proof.
        assert!(interrupted.settled.borrow().is_empty());
        assert_eq!(read_store_format(&store.dir).await.unwrap(), None);
        assert_eq!(store.contents(), before);
        // A process that really died leaves its scratch copy behind.
        let scratch = format!("{STORE_FORMAT_BACKUP_DIR}/.partial-00000000-0000-4000-8000-000000000001");
        fs::mkdir_all(store.at(&scratch)).unwrap();
        store.write(&format!("{scratch}/half"), "x");
        let retry = Granted::new(Fence::held(), None);
        carried(retry.enter(&store.dir, options()).await);
        assert_eq!(*retry.settled.borrow(), [CarryoverSettled::Carried]);
        assert!(!store.backups().iter().any(|name| name.starts_with('.')));
    });
}

#[test]
fn neither_copies_nor_compares_the_updaters_handoff_record() {
    let store = legacy();
    store.write(STORE_UPDATE_HANDOFF_FILE, "{}\n");
    let file = store.at(STORE_UPDATE_HANDOFF_FILE);
    // The carrying daemon rewrites the handoff before it copies; a rewrite must not read as a writer.
    let rewrite = hook(move || fs::write_file(&file, "{\"moved\":true}\n").unwrap());
    let granted = Granted::new(Fence::held(), Some(rewrite));
    local(async {
        let (_, backup) = carried(granted.enter(&store.dir, options()).await);
        let copied = fs::readdir(&backup).unwrap();
        assert!(
            !copied.iter().any(|name| name == STORE_UPDATE_HANDOFF_FILE),
            "{copied:?}"
        );
    });
}

#[test]
fn carries_forward_through_a_backend_that_creates_and_verifies_every_copy() {
    let store = legacy();
    let privacy = Privacy::new(|_, _| true);
    let carry = Carry {
        privacy: privacy.clone(),
        ..Carry::default()
    };
    local(async { carried(carry_forward(&store.dir, carry).await) });
    assert_eq!(privacy.created.borrow()[0], store.at(STORE_FORMAT_BACKUP_DIR));
    // Both the backup and the throwaway read copy: each private directory and file verified.
    for (kind, leaf) in [
        (EntryKind::Dir, "private-execution"),
        (EntryKind::Dir, "runs"),
        (EntryKind::File, "payload"),
        (EntryKind::File, "run_old.jsonl"),
    ] {
        let verified = privacy.verified.borrow();
        let seen = verified
            .iter()
            .filter(|(own, path)| *own == kind && path.ends_with(leaf));
        assert_eq!(seen.count(), 2, "{leaf}");
    }
}

#[test]
fn refuses_publishing_nothing_when_a_copied_file_cannot_be_verified_private() {
    let store = legacy();
    let before = store.contents();
    let carry = Carry {
        privacy: Privacy::new(|path, kind| !(kind == EntryKind::File && path.ends_with("payload"))),
        ..Carry::default()
    };
    local(async {
        let (reason, _) = refusal(carry_forward(&store.dir, carry).await);
        assert_eq!(reason, StoreFormatReason::BackupsUnsafe);
        assert_eq!(read_store_format(&store.dir).await.unwrap(), None);
    });
    assert_eq!(store.contents(), before);
    assert!(store.backups().is_empty());
}

/// `{ ...posixPrivateCopy, privateRoot: () => Promise.resolve(false) }`
struct RootNotPrivate;

#[async_trait::async_trait(?Send)]
impl PrivateCopyBackend for RootNotPrivate {
    async fn mkdir(&self, path: &str) -> Result<()> {
        PosixPrivateCopy.mkdir(path).await
    }

    async fn private_root(&self, _path: &str) -> Result<bool> {
        Ok(false)
    }

    async fn private_entry(&self, path: &str, kind: EntryKind) -> Result<bool> {
        PosixPrivateCopy.private_entry(path, kind).await
    }
}

/// The folder's mode is private, so only the backend's own answer can refuse it. On Windows that answer
/// is the whole check.
#[test]
fn refuses_an_existing_backups_folder_the_backend_cannot_verify_private() {
    let store = legacy();
    fs::mkdir_mode(store.at(STORE_FORMAT_BACKUP_DIR), 0o700).unwrap();
    let carry = Carry {
        privacy: Rc::new(RootNotPrivate),
        ..Carry::default()
    };
    local(async {
        let (reason, _) = refusal(carry_forward(&store.dir, carry).await);
        assert_eq!(reason, StoreFormatReason::BackupsUnsafe);
        assert_eq!(read_store_format(&store.dir).await.unwrap(), None);
    });
    assert!(store.backups().is_empty());
}

#[test]
#[cfg(unix)]
fn refuses_an_existing_backups_folder_that_is_not_private() {
    let store = legacy();
    fs::mkdir(store.at(STORE_FORMAT_BACKUP_DIR)).unwrap();
    fs::chmod(store.at(STORE_FORMAT_BACKUP_DIR), 0o755).unwrap();
    local(async {
        let (reason, _) = refusal(carry_forward(&store.dir, Carry::default()).await);
        assert_eq!(reason, StoreFormatReason::BackupsUnsafe);
        assert_eq!(read_store_format(&store.dir).await.unwrap(), None);
    });
}
