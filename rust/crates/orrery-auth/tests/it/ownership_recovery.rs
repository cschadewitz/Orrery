//! "recovers from an ownership persistence failure after a later durable write succeeds" of
//! `packages/daemon/test/runtime-integration.test.ts`. The other cases of that file are
//! `runtime_integration` of crates/orrery-server/tests/it.

use orrery_auth::ownership::OwnershipStore;

use crate::support::run;

#[test]
fn recovers_from_an_ownership_persistence_failure_after_a_later_durable_write_succeeds() {
    run(async {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("ownership.json");
        let ownership = OwnershipStore::open(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        ownership.record("first", "owner").unwrap_err();
        std::fs::remove_dir_all(&file).unwrap();
        ownership.record("second", "owner").unwrap();
        ownership.settle().await;
        assert!(ownership.last_error().is_none());
        let reopened = OwnershipStore::open(&file).unwrap();
        assert_eq!(reopened.owner("second").unwrap().as_deref(), Some("owner"));
    });
}
