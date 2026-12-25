//! From packages/store/test/store-format-prune.test.ts. Windows can still list a scratch directory the
//! same start has just removed (its name stays until the last handle closes), so a listed scratch entry
//! that is already gone is skipped. Any other failure to inspect one still stops the start.

use orrery_base::Result;
use orrery_store::PosixPrivateCopy;
use orrery_store_format::store_format_carryover::{STORE_FORMAT_BACKUP_DIR, prune_format_backups};
use orrery_sys::NodeError;
use orrery_sys::fs::{faults, sync as fs};
use orrery_testkit::local;

use crate::support::TempStore;

const SCRATCH_GONE: &str = ".validate-987620a0-f4aa-49e4-9b44-4bfa12d60d10";
const SCRATCH_LEFT: &str = ".partial-0b1c2d3e-4f50-4617-8899-aabbccddeeff";

/// Prunes a store with two scratch directories, one of which `lstat` answers `code` for.
fn prune_with(code: &'static str) -> (Result<()>, Vec<String>) {
    let store = TempStore::made();
    let root = store.at(STORE_FORMAT_BACKUP_DIR);
    fs::mkdir_mode(&root, 0o700).unwrap();
    for name in [SCRATCH_GONE, SCRATCH_LEFT] {
        let scratch = format!("{STORE_FORMAT_BACKUP_DIR}/{name}");
        fs::mkdir(store.at(&scratch)).unwrap();
        store.write(&format!("{scratch}/x"), "x");
    }
    let inspected = format!("{root}/{SCRATCH_GONE}");
    let _guard = faults::on(move |call| {
        (call.syscall == "lstat" && call.path == inspected).then(|| NodeError::of(code, call.syscall))
    });
    let pruned = local(prune_format_backups(
        &store.dir,
        &format!("{root}/none"),
        &PosixPrivateCopy,
    ));
    (pruned, store.backups())
}

#[test]
fn skips_a_listed_scratch_directory_that_is_already_gone_and_removes_the_rest() {
    let (pruned, left) = prune_with("ENOENT");
    pruned.unwrap();
    // The fake "gone" entry still exists on this file system; only the inspection was refused.
    assert_eq!(left, [SCRATCH_GONE]);
}

#[test]
fn still_stops_when_a_scratch_entry_cannot_be_inspected_for_another_reason() {
    let (pruned, _) = prune_with("EIO");
    assert!(pruned.unwrap_err().is_errno("EIO"));
}
