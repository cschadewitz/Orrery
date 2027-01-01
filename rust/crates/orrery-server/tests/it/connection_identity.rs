//! `packages/daemon/test/daemon-connection-identity.test.ts`.
//!
//! Identity is shared by transports for a boot, with stable workspace identity across boots.

use orrery_auth::daemon_identity::create_daemon_identity;

#[test]
fn allocates_a_boot_identity_once_without_deriving_workspace_identity_from_paths_or_process_ids() {
    let first = create_daemon_identity("workspace");
    let second = create_daemon_identity("workspace");
    assert_eq!(first.workspace_id, second.workspace_id);
    assert_ne!(first.instance_id, second.instance_id);
}
