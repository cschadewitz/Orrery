//! `peers.use` (#373, experimental flag `peer-collaboration`): given with the owner preset only while
//! the flag is on, stored apart in `peerPermissions` so an older reader still reads the file, and
//! held by two principals exactly as each was granted. From
//! packages/daemon/test/peers-permission-373.test.ts. Synthetic credential records only.

use orrery_auth::credentials::{CredentialError, CredentialStore, Expiry, IssueOptions, Issued};
use orrery_auth::principal::{
    PEER_PERMISSIONS, Permission, PresetName, ResourceScope, holds, owner_preset_permissions,
};
use orrery_js::json::{parse, stringify, to_value};
use orrery_model::features::only_features;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::support::{issue, owned};

const PEERS: &[&str] = &["peer-collaboration"];

fn asking(principal: &str, permissions: &[Permission], scope: ResourceScope) -> IssueOptions {
    IssueOptions {
        principal: principal.to_owned(),
        permissions: Some(permissions.to_vec()),
        scope: Some(scope),
        ..IssueOptions::default()
    }
}

async fn granted(
    credentials: &CredentialStore,
    principal: &str,
    permissions: &[Permission],
    scope: ResourceScope,
) -> Issued {
    credentials.issue(asking(principal, permissions, scope)).await.unwrap()
}

fn holds_now(credentials: &CredentialStore, id: &str, permission: Permission) -> bool {
    credentials
        .current(id)
        .is_ok_and(|principal| holds(&principal, permission))
}

// describe("peers.use")

#[test]
fn is_a_permission_of_its_own_never_a_workspace_grant_and_never_in_a_preset_but_the_owners_with_the_flag_on() {
    local(async {
        assert!(
            Permission::ALL
                .iter()
                .any(|permission| permission.as_str() == "peers.use")
        );
        // `peers.participate` is principal participation's own grant (#1890), never `peers.use`.
        assert!((Permission::ALL.iter()).any(|permission| permission.as_str() == "peers.participate"));
        {
            let _off = only_features(&[]);
            assert!(!owner_preset_permissions().contains(&Permission::PeersUse));
            let off = CredentialStore::in_memory().unwrap();
            let off = issue(&off, "laptop", PresetName::Owner).await;
            assert_eq!(off.credential.peer_permissions, None);
        }
        let _on = only_features(PEERS);
        let given = owner_preset_permissions();
        assert!(PEER_PERMISSIONS.iter().all(|permission| given.contains(permission)));
        let credentials = CredentialStore::in_memory().unwrap();
        let owner = issue(&credentials, "laptop", PresetName::Owner).await;
        assert_eq!(owner.credential.peer_permissions, Some(vec![Permission::PeersUse]));
        assert!(!owner.credential.permissions.contains(&Permission::PeersUse));
        for preset in [PresetName::Operator, PresetName::Viewer, PresetName::Client] {
            let other = issue(&credentials, preset.as_str(), preset).await;
            assert_eq!(other.credential.peer_permissions, None);
        }
    });
}

#[test]
fn two_principals_overlapping_and_disjoint_grants_each_holds_exactly_what_it_was_given_restricted_scopes_included() {
    let _on = only_features(PEERS);
    local(async {
        use Permission::{PeersUse, RunsRead, RunsStart};
        let credentials = CredentialStore::in_memory().unwrap();
        let alice = [RunsRead, RunsStart, PeersUse];
        let alice = granted(&credentials, "alice", &alice, owned(Some(&["team"]))).await;
        let bob = owned(Some(&["team", "solo"]));
        let bob = granted(&credentials, "bob", &[RunsRead, RunsStart], bob).await;
        let (alice, bob) = (alice.credential.id, bob.credential.id);
        assert!(holds_now(&credentials, &alice, PeersUse));
        assert!(credentials.current(&bob).is_ok());
        assert!(!holds_now(&credentials, &bob, PeersUse));
        // Both hold the grants they share.
        assert!(holds_now(&credentials, &alice, RunsStart));
        assert!(holds_now(&credentials, &bob, RunsStart));
        // Revoking the credential ends the grant at the next check.
        credentials.revoke(&alice).await.unwrap();
        assert!(credentials.current(&alice).is_err());
    });
}

#[test]
fn issued_with_the_flag_on_stays_out_of_what_a_release_from_before_it_reads() {
    let _on = only_features(PEERS);
    local(async {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("credentials.json");
        let credentials = CredentialStore::open(&file).unwrap();
        issue(&credentials, "laptop", PresetName::Owner).await;
        // A reader from before `peers.use`: its permission list (today's less the new one) and a
        // record schema that drops members it does not know.
        let kept = parse(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(kept["version"], 1);
        let records = kept["credentials"].as_array().unwrap();
        assert_eq!(records.len(), 1);
        for permission in records[0]["permissions"].as_array().unwrap() {
            let known = Permission::parse(permission.as_str().unwrap());
            assert!(known.is_some_and(|known| known != Permission::PeersUse), "{permission}");
        }
        let read = [&records[0]["id"], &records[0]["permissions"]];
        assert!(!stringify(&to_value(&read)).contains("peers"));
    });
}

// describe("the dark-launch rule holds on the resolved grant, not only on --peers")

#[test]
fn refuses_a_new_peer_grant_on_every_issuance_path_while_the_flag_is_off_and_issues_nothing() {
    let _off = only_features(&[]);
    local(async {
        let credentials = CredentialStore::in_memory().unwrap();
        let both = [Permission::RunsRead, Permission::PeersUse];
        let refused = credentials.issue(asking("bot", &both, owned(None))).await.unwrap_err();
        assert!(refused.downcast_ref::<CredentialError>().is_some());
        let alone = asking("bot", &[Permission::PeersUse], owned(None));
        let refused = credentials.issue(alone).await.unwrap_err();
        assert!(refused.message().contains("peer-collaboration"), "{refused}");
        assert_eq!(credentials.list(), []);
    });
}

#[test]
fn keeps_a_stored_grant_dormant_while_the_flag_is_off_and_live_while_it_is_on() {
    let _on = only_features(PEERS);
    local(async {
        let credentials = CredentialStore::in_memory().unwrap();
        let both = [Permission::RunsRead, Permission::PeersUse];
        let id = granted(&credentials, "bot", &both, owned(None)).await.credential.id;
        assert!(holds_now(&credentials, &id, Permission::PeersUse));
        {
            let _off = only_features(&[]);
            assert!(!holds_now(&credentials, &id, Permission::PeersUse));
        }
        assert!(holds_now(&credentials, &id, Permission::PeersUse));
    });
}

#[test]
fn rotation_copies_a_stored_grant_verbatim_dormant_while_the_flag_is_off_and_never_adds_one() {
    let _on = only_features(PEERS);
    local(async {
        let credentials = CredentialStore::in_memory().unwrap();
        let rotate = async |id: &str| (credentials.rotate(id, Expiry::default()).await.unwrap()).credential;
        let both = [Permission::RunsRead, Permission::PeersUse];
        let stored = granted(&credentials, "bot", &both, owned(None)).await.credential.id;
        // An older-format record: issued with no peer grant at all.
        let older = granted(&credentials, "old", &[Permission::RunsRead], owned(None)).await;
        let rotated = {
            let _off = only_features(&[]);
            let rotated = rotate(&stored).await;
            assert_eq!(rotated.peer_permissions, Some(vec![Permission::PeersUse]));
            assert!(!rotated.permissions.contains(&Permission::PeersUse));
            assert!(!holds_now(&credentials, &rotated.id, Permission::PeersUse));
            rotated
        };
        assert!(holds_now(&credentials, &rotated.id, Permission::PeersUse));
        // Rotating the older record with the flag on gives it nothing new.
        let rotated = rotate(&older.credential.id).await;
        assert_eq!(rotated.peer_permissions, None);
        assert!(!holds_now(&credentials, &rotated.id, Permission::PeersUse));
        // And the owner preset issued with the flag off holds none even after the flag is turned on.
        let owner = {
            let _off = only_features(&[]);
            issue(&credentials, "laptop", PresetName::Owner).await.credential.id
        };
        assert!(!holds_now(&credentials, &owner, Permission::PeersUse));
        assert_eq!(rotate(&owner).await.peer_permissions, None);
    });
}
