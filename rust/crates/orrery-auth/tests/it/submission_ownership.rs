//! `packages/daemon/test/request-submission-ownership.test.ts`: who admitted a run, kept in one file that several
//! writers share.

use std::fs;
use std::path::Path;

use orrery_auth::ownership::OwnershipStore;
use pretty_assertions::assert_eq;
use tempfile::tempdir;
use tokio::join;

use crate::support::run;

fn open(file: &Path) -> OwnershipStore {
    OwnershipStore::open(file).unwrap()
}

#[track_caller]
fn owner(store: &OwnershipStore, run_id: &str) -> Option<String> {
    store.owner(run_id).unwrap()
}

fn is(name: &str) -> Option<String> {
    Some(name.to_owned())
}

#[test]
fn merges_independent_ownership_writers_and_preserves_the_first_durable_owner() {
    run(async {
        let dir = tempdir().unwrap();
        let file = dir.path().join("ownership.json");
        let (a, b) = (open(&file), open(&file));
        a.record("a", "alice").unwrap();
        b.record("b", "bob").unwrap();
        join!(a.settle(), b.settle());
        assert!(a.last_error().is_none());
        assert!(b.last_error().is_none());
        assert_eq!(owner(&a, "b"), is("bob"));
        assert_eq!(owner(&b, "a"), is("alice"));
        a.record("shared", "alice").unwrap();
        a.settle().await;
        b.record("shared", "bob").unwrap();
        b.settle().await;
        assert_eq!(owner(&open(&file), "shared"), is("alice"));
        a.forget("a", "alice").unwrap();
        a.settle().await;
        assert_eq!(owner(&b, "a"), None);
        assert_eq!(owner(&b, "b"), is("bob"));
    });
}

#[test]
fn retains_queued_local_changes_while_merging_other_process_writes() {
    run(async {
        let dir = tempdir().unwrap();
        let file = dir.path().join("ownership.json");
        let (a, b) = (open(&file), open(&file));
        a.record("a", "alice").unwrap();
        a.record("b", "alice").unwrap();
        b.record("c", "bob").unwrap();
        assert_eq!(owner(&a, "a"), is("alice"));
        assert_eq!(owner(&a, "b"), is("alice"));
        join!(a.settle(), b.settle());
        a.forget("a", "alice").unwrap();
        b.record("d", "bob").unwrap();
        join!(a.settle(), b.settle());
        let owners = ["a", "b", "c", "d"].map(|run_id| owner(&a, run_id));
        assert_eq!(owners, [None, is("alice"), is("bob"), is("bob")]);
    });
}

#[test]
fn flushes_the_exact_attribution_without_treating_a_later_queued_write_as_its_failure() {
    run(async {
        let dir = tempdir().unwrap();
        let file = dir.path().join("ownership.json");
        let ownership = open(&file);
        ownership.record("a", "alice").unwrap();
        let first = async {
            ownership.flush("a").await.unwrap();
            assert!(ownership.last_error().is_none());
            assert_eq!(owner(&open(&file), "a"), is("alice"));
        };
        let second = async {
            ownership.record("b", "bob").unwrap();
            ownership.flush("b").await.unwrap();
        };
        join!(first, second);
        assert_eq!(owner(&open(&file), "b"), is("bob"));
    });
}

#[test]
fn keeps_a_failed_attribution_distinct_from_a_later_successful_write_and_retries_it() {
    run(async {
        let dir = tempdir().unwrap();
        let parent = dir.path().join("auth");
        let file = parent.join("ownership.json");
        let ownership = open(&file);
        ownership.record("a", "alice").unwrap();
        fs::write(&parent, "blocks directory creation").unwrap();
        ownership.flush("a").await.unwrap_err();
        fs::remove_file(&parent).unwrap();
        fs::create_dir(&parent).unwrap();
        ownership.record("b", "bob").unwrap();
        ownership.flush("b").await.unwrap();
        assert_eq!(owner(&open(&file), "b"), is("bob"));
        assert_eq!(owner(&open(&file), "a"), None);
        ownership.flush("a").await.unwrap_err();
        ownership.record("a", "alice").unwrap();
        ownership.flush("a").await.unwrap();
        assert_eq!(owner(&open(&file), "a"), is("alice"));
        // Cached ownership never masks a subsequent malformed on-disk record.
        fs::write(&file, "not JSON").unwrap();
        ownership.owner("b").unwrap_err();
    });
}
