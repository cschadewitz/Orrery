//! Who a daemon actor is to project memory (#1395): decided from the exact credential that
//! authenticated it. From packages/daemon/test/memory-people.test.ts. Synthetic credential records only.

use std::rc::Rc;

use orrery_auth::bootstrap::LOCAL_OWNER;
use orrery_auth::credentials::{CredentialStore, IssueOptions};
use orrery_auth::principal::{Permission, PresetName, Principal, holds, local_principal};
use orrery_base::Json;
use orrery_js::json::{parse, stringify, to_value};
use orrery_model::MutationActor;
use orrery_model::features::only_features;
use orrery_testkit::local;
use orrery_ui::memory_people::{DAEMON_OWNER_PERSON, memory_people};
use pretty_assertions::assert_eq;

use crate::support::{issue, owned};

const NOT_OWNERS: [PresetName; 3] = [PresetName::Operator, PresetName::Viewer, PresetName::Client];
const MEMORY_GRANTS: [Permission; 2] = [Permission::MemoryRead, Permission::MemoryWrite];

fn store() -> Rc<CredentialStore> {
    Rc::new(CredentialStore::in_memory().unwrap())
}

fn actor(principal_id: &str, credential_id: Option<&str>) -> MutationActor {
    MutationActor {
        principal_id: principal_id.to_owned(),
        credential_id: credential_id.map(str::to_owned),
        via: None,
    }
}

fn owner() -> Option<String> {
    Some(DAEMON_OWNER_PERSON.to_owned())
}

// describe("memoryPeople under token authentication")

#[test]
fn an_owner_credential_is_the_daemon_owner_and_a_bounded_credential_on_the_same_principal_is_nobody() {
    local(async {
        let credentials = store();
        let owner_credential = issue(&credentials, "laptop", PresetName::Owner).await.credential.id;
        let client_credential = issue(&credentials, "laptop", PresetName::Client).await.credential.id;
        let people = memory_people(Some(credentials));
        assert_eq!(people.person_for(&actor("laptop", Some(&owner_credential))), owner());
        assert_eq!(people.person_for(&actor("laptop", Some(&client_credential))), None);
        // No credential, or one that belongs to another principal, is nobody.
        assert_eq!(people.person_for(&actor("laptop", None)), None);
        assert_eq!(people.person_for(&actor("someone", Some(&owner_credential))), None);
        assert_eq!(people.person_for(&actor("laptop", Some("unknown-cred"))), None);
    });
}

#[test]
fn every_other_preset_is_nobody_and_so_is_a_revoked_owner_credential() {
    local(async {
        let credentials = store();
        let people = memory_people(Some(credentials.clone()));
        for preset in NOT_OWNERS {
            let id = issue(&credentials, preset.as_str(), preset).await.credential.id;
            assert_eq!(people.person_for(&actor(preset.as_str(), Some(&id))), None);
        }
        let revoked = issue(&credentials, "old-laptop", PresetName::Owner).await.credential.id;
        assert_eq!(people.person_for(&actor("old-laptop", Some(&revoked))), owner());
        credentials.revoke(&revoked).await.unwrap();
        assert_eq!(people.person_for(&actor("old-laptop", Some(&revoked))), None);
    });
}

#[test]
fn the_local_bootstrap_credential_is_the_owner_while_current_and_its_name_alone_is_not() {
    local(async {
        let credentials = store();
        let options = IssueOptions {
            principal: LOCAL_OWNER.to_owned(),
            preset: Some(PresetName::Owner),
            bootstrap: true,
            ..IssueOptions::default()
        };
        let bootstrap = credentials.issue(options).await.unwrap().credential.id;
        let people = memory_people(Some(credentials));
        assert_eq!(people.person_for(&actor(LOCAL_OWNER, Some(&bootstrap))), owner());
        assert_eq!(people.person_for(&actor(LOCAL_OWNER, None)), None);
        assert_eq!(people.person_for(&actor(&local_principal().id, None)), None);
    });
}

// describe("memoryPeople in the loopback compatibility mode")

#[test]
fn the_loopback_principal_is_the_daemon_owner_and_nothing_else_is() {
    let people = memory_people(None);
    assert_eq!(people.person_for(&actor(&local_principal().id, None)), owner());
    assert_eq!(people.person_for(&actor(LOCAL_OWNER, None)), None);
    assert_eq!(people.person_for(&actor("laptop", Some("x"))), None);
    assert_eq!(people.person_for(&actor(&local_principal().id, Some("x"))), None);
}

// describe("memory grants")

#[test]
fn are_never_in_a_presets_record_so_a_credential_issued_with_the_flag_off_stays_readable_by_an_older_release() {
    let _off = only_features(&[]);
    local(async {
        for preset in PresetName::ALL {
            for grant in MEMORY_GRANTS {
                assert!(!preset.permissions().contains(&grant), "{preset:?}");
            }
        }
        let issued = issue(&store(), "laptop", PresetName::Owner).await;
        for grant in MEMORY_GRANTS {
            assert!(!issued.credential.permissions.contains(&grant));
        }
    });
}

#[test]
fn are_given_with_the_owner_preset_only_while_project_memory_is_on() {
    let _on = only_features(&["project-memory"]);
    local(async {
        let credentials = store();
        let owner = issue(&credentials, "laptop", PresetName::Owner).await.credential;
        assert_eq!(owner.memory_permissions, Some(MEMORY_GRANTS.to_vec()));
        assert!(!owner.permissions.contains(&Permission::MemoryRead));
        for preset in NOT_OWNERS {
            let other = issue(&credentials, preset.as_str(), preset).await.credential;
            assert!(!other.permissions.contains(&Permission::MemoryRead));
            assert_eq!(other.memory_permissions, None);
        }
    });
}

/// The 0.8.2 reader's permission list, frozen here.
const OLD_PERMISSIONS: [&str; 19] = [
    "host.telemetry.read",
    "runs.read",
    "artifacts.read",
    "workflows.read",
    "runs.start",
    "runs.control",
    "inputs.answer",
    "permissions.grant",
    "claims.release",
    "plan.read",
    "plan.write",
    "agents.read",
    "agents.ping",
    "config.read",
    "config.write",
    "daemon.maintenance",
    "secrets.read",
    "secrets.use",
    "capabilities.use",
];

#[test]
fn issued_with_the_flag_on_stay_out_of_what_a_release_from_before_them_reads_1395() {
    let _on = only_features(&["project-memory"]);
    local(async {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("credentials.json");
        let credentials = CredentialStore::open(&file).unwrap();
        let owner = issue(&credentials, "laptop", PresetName::Owner).await.credential.id;
        let bot = issue(&credentials, "bot", PresetName::Client).await.credential.id;
        // The new reader grants them.
        let current = credentials.current(&owner).unwrap();
        for grant in MEMORY_GRANTS {
            assert!(holds(&current, grant));
        }
        // The 0.8.2 reader: its permission list and its record schema, which drops other members.
        let kept = parse(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(kept["version"], 1);
        let records = kept["credentials"].as_array().unwrap();
        let ids: Vec<_> = records.iter().map(|record| record["id"].clone()).collect();
        assert_eq!(ids, [Json::from(owner), Json::from(bot)]);
        for record in records {
            assert!(record["principal"].is_string());
            for permission in record["permissions"].as_array().unwrap() {
                assert!(OLD_PERMISSIONS.contains(&permission.as_str().unwrap()), "{permission}");
            }
            let read = [&record["id"], &record["principal"], &record["permissions"]];
            assert!(!stringify(&to_value(&read)).contains("memory"));
        }
    });
}

#[test]
fn are_never_held_by_a_restricted_principal() {
    let restricted = Principal {
        id: "bot".to_owned(),
        permissions: MEMORY_GRANTS.into_iter().collect(),
        scope: owned(None),
        ..local_principal()
    };
    assert!(!holds(&restricted, Permission::MemoryRead));
    assert!(!holds(&restricted, Permission::MemoryWrite));
}
