//! `packages/daemon/test/auth-device-credentials.test.ts`: device credentials as records (#472) - what
//! may be issued, what a record grants, and what a daemon from before the fields reads when it opens
//! the same file after a rollback.

use std::fs;

use orrery_auth::credentials::{
    CredentialError, CredentialFailure, CredentialRecord, CredentialStore, Expiry, IssueOptions,
    granted_mobile_permissions, granted_permissions,
};
use orrery_auth::principal::{
    DeviceAudience, DeviceBinding, Grant, MobilePermission, Permission, PresetName, Principal, PrincipalKind,
    ResourceScope, RunScope, WORKSPACE_PERMISSIONS, holds, holds_mobile, holds_plan, owner_preset_permissions,
    unrestricted,
};
use orrery_base::{Json, OrreryError, json};
use orrery_core::features::only_features;
use orrery_js::json::{from_value, parse, to_value};
use pretty_assertions::assert_eq;

use crate::support::run;

fn device() -> DeviceBinding {
    DeviceBinding {
        enrollment_id: "enrollment-0001".to_owned(),
        audience: DeviceAudience::Mobile,
    }
}

/// A device credential with these grants, which ends in a minute.
fn device_with(principal: &str, grants: &[MobilePermission]) -> IssueOptions {
    IssueOptions {
        principal: principal.to_owned(),
        scope: Some(unrestricted()),
        device: Some(device()),
        mobile_permissions: Some(grants.to_vec()),
        ttl_ms: Some(60_000),
        ..IssueOptions::default()
    }
}

fn of(principal: &str, preset: PresetName) -> IssueOptions {
    IssueOptions {
        principal: principal.to_owned(),
        preset: Some(preset),
        ..IssueOptions::default()
    }
}

/// The store refuses to issue this, and says why.
#[track_caller]
fn assert_refused(error: &OrreryError, why: &str) {
    assert!(error.downcast_ref::<CredentialError>().is_some(), "{error:?}");
    assert!(error.message().contains(why), "{error:?}");
}

// ------------------------------------------------------------ issuing a device credential

#[test]
fn stores_mobile_grants_beside_an_empty_permission_list_and_needs_an_expiry() {
    run(async {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("credentials.json");
        let store = CredentialStore::open(&file).unwrap();
        let read = [MobilePermission::Read];
        let issued = store.issue(device_with("local-owner", &read)).await.unwrap();
        assert_eq!(issued.credential.permissions, []);
        assert_eq!(issued.credential.device, Some(device()));
        assert_eq!(issued.credential.mobile_permissions, Some(read.to_vec()));
        assert!(issued.credential.expires_at.is_some());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        }
        let principal = store.authenticate(&issued.token).unwrap();
        assert_eq!(principal.device, Some(device()));
        assert!(principal.permissions.is_empty());
        assert!(holds_mobile(&principal, MobilePermission::Read));
        assert!(!holds_mobile(&principal, MobilePermission::Pair));
        let endless = IssueOptions {
            ttl_ms: None,
            ..device_with("local-owner", &read)
        };
        assert_refused(&store.issue(endless).await.unwrap_err(), "must expire");
    });
}

#[test]
fn refuses_to_mix_a_device_with_any_other_kind_of_grant() {
    run(async {
        let store = CredentialStore::in_memory().unwrap();
        let base = || device_with("p", &[MobilePermission::Read]);
        assert_refused(&store.issue(device_with("p", &[])).await.unwrap_err(), "");
        let mixed = [
            IssueOptions {
                permissions: Some(vec![Permission::RunsRead]),
                ..base()
            },
            IssueOptions {
                preset: Some(PresetName::Viewer),
                ..base()
            },
            IssueOptions {
                secrets: Some(Grant::All),
                ..base()
            },
        ];
        for options in mixed {
            assert_refused(&store.issue(options).await.unwrap_err(), "mobile grants only");
        }
        let bootstrap = IssueOptions {
            bootstrap: true,
            ..base()
        };
        assert_refused(&store.issue(bootstrap).await.unwrap_err(), "");
        // And the other way round: a mobile grant never rides on an ordinary credential.
        let ordinary = IssueOptions {
            mobile_permissions: Some(vec![MobilePermission::Read]),
            ..of("p", PresetName::Viewer)
        };
        assert_refused(&store.issue(ordinary).await.unwrap_err(), "belong to a device");
        assert_eq!(store.list(), []);
    });
}

#[test]
fn grants_a_device_nothing_but_its_mobile_grants_whatever_its_record_lists() {
    let forged: CredentialRecord = from_value(json!({
        "id": "abcdefghijkl",
        "principal": "local-owner",
        "secretSha256": "0".repeat(64),
        "permissions": to_value(&PresetName::Owner.permissions()),
        "planPermissions": ["plan.read", "plan.write"],
        "memoryPermissions": ["memory.read", "memory.write"],
        "devicePermissions": ["devices.manage"],
        "scope": { "workflows": "*", "runs": "all" },
        "device": { "enrollmentId": "enrollment-0001", "audience": "mobile" },
        "mobilePermissions": ["mobile.read"],
        "createdAt": "1970-01-01T00:00:00.000Z",
    }))
    .unwrap();
    assert_eq!(granted_permissions(&forged), []);
    assert_eq!(granted_mobile_permissions(&forged), [MobilePermission::Read]);
    // Even a principal object carrying permissions holds none once it is a device.
    let principal = Principal {
        id: "local-owner".to_owned(),
        kind: PrincipalKind::Credential,
        credential_id: None,
        permissions: Permission::ALL.iter().copied().collect(),
        scope: ResourceScope {
            plans: Some(Grant::Only(vec!["p".to_owned()])),
            ..unrestricted()
        },
        secrets: None,
        capabilities: None,
        disclosures: None,
        feedback_secrets: None,
        expires_at: None,
        device: Some(device()),
        mobile_permissions: Some([MobilePermission::Read].into_iter().collect()),
    };
    for permission in Permission::ALL {
        assert!(!holds(&principal, *permission), "{permission}");
        assert!(!holds_plan(&principal, *permission), "{permission}");
    }
    assert!(holds_mobile(&principal, MobilePermission::Read));
    // And a principal that is not a device holds no mobile grant, whatever it carries.
    let ordinary = Principal {
        device: None,
        ..principal
    };
    assert!(!holds_mobile(&ordinary, MobilePermission::Read));
}

#[test]
fn keeps_a_devices_grants_through_a_rotation_and_never_lists_it_among_its_principals_records() {
    run(async {
        let store = CredentialStore::in_memory().unwrap();
        store.issue(of("local-owner", PresetName::Owner)).await.unwrap();
        let read = [MobilePermission::Read];
        let issued = store.issue(device_with("local-owner", &read)).await.unwrap();
        let devices = |store: &CredentialStore| -> Vec<_> {
            let held = store.current_for_principal("local-owner").into_iter();
            held.map(|principal| principal.device).collect()
        };
        assert_eq!(devices(&store), [None]);
        let expiry = Expiry {
            ttl_ms: Some(60_000),
            ..Expiry::default()
        };
        let rotated = store.rotate(&issued.credential.id, expiry).await.unwrap().credential;
        assert_eq!(rotated.permissions, []);
        assert_eq!(rotated.device, Some(device()));
        assert_eq!(rotated.mobile_permissions, Some(read.to_vec()));
        let refused = store.authenticate(&issued.token).unwrap_err();
        assert_eq!(refused.reason, CredentialFailure::Revoked);
        assert_eq!(devices(&store), [None]);
    });
}

// ------------------------------------------------------------ devices.manage

#[test]
fn is_a_workspace_permission_the_owner_preset_holds_only_with_the_flag_on_stored_apart() {
    let manage = Permission::DevicesManage;
    assert!(WORKSPACE_PERMISSIONS.contains(&manage));
    for preset in PresetName::ALL {
        assert!(!preset.permissions().contains(&manage), "{preset}");
    }
    {
        let _off = only_features(&[]);
        assert!(!owner_preset_permissions().contains(&manage));
    }
    let _flag = only_features(&["mobile-companion"]);
    assert!(owner_preset_permissions().contains(&manage));
    run(async {
        let store = CredentialStore::in_memory().unwrap();
        let issued = store.issue(of("local-owner", PresetName::Owner)).await.unwrap();
        assert!(!issued.credential.permissions.contains(&manage));
        assert_eq!(issued.credential.device_permissions, Some(vec![manage]));
        assert!(holds(&store.authenticate(&issued.token).unwrap(), manage));
        let narrow = IssueOptions {
            principal: "x".to_owned(),
            permissions: Some(vec![manage]),
            scope: Some(ResourceScope {
                runs: RunScope::Owned,
                ..unrestricted()
            }),
            ..IssueOptions::default()
        };
        assert_refused(&store.issue(narrow).await.unwrap_err(), "cover the whole workspace");
    });
}

// ------------------------------------------------------------ a rollback to a daemon from before them

/// A record as a reader from before #472 read it, copied here on purpose: the permission names without
/// `devices.manage`, and no `device`, `mobilePermissions` or `devicePermissions` key. An unknown key is
/// dropped and an unknown permission refuses the whole file, as the shipped reader did.
struct OldRecord(Json);

const OLD_KEYS: &[&str] = &[
    "id",
    "principal",
    "label",
    "secretSha256",
    "permissions",
    "scope",
    "planPermissions",
    "memoryPermissions",
    "secrets",
    "capabilities",
    "disclosures",
    "createdAt",
    "expiresAt",
    "revokedAt",
    "bootstrap",
];

impl OldRecord {
    fn read(record: &Json) -> OldRecord {
        let known = |name: &Json| {
            let name = name.as_str().unwrap();
            name != "devices.manage" && Permission::parse(name).is_some()
        };
        let listed = record["permissions"].as_array().unwrap();
        assert!(listed.iter().all(known), "the old reader refuses the file: {listed:?}");
        for (group, names) in [
            ("planPermissions", ["plan.read", "plan.write"]),
            ("memoryPermissions", ["memory.read", "memory.write"]),
        ] {
            let mut held = record[group].as_array().into_iter().flatten();
            assert!(held.all(|name| names.contains(&name.as_str().unwrap())), "{group}");
        }
        for required in ["id", "principal", "secretSha256", "createdAt"] {
            assert!(record[required].is_string(), "{required}");
        }
        let fields = record.as_object().unwrap().iter();
        let kept = fields.filter(|(key, _)| OLD_KEYS.contains(&key.as_str()));
        OldRecord(Json::Object(
            kept.map(|(key, value)| (key.clone(), value.clone())).collect(),
        ))
    }

    fn listed(&self, key: &str) -> Vec<&str> {
        let names = self.0[key].as_array().into_iter().flatten();
        names.map(|name| name.as_str().unwrap()).collect()
    }

    /// `grantedPermissions` as the old reader computed it.
    fn grants(&self) -> Vec<&str> {
        let scope = &self.0["scope"];
        let mut granted = self.listed("permissions");
        granted.retain(|name| !name.starts_with("memory."));
        if scope["plans"].is_array() {
            granted.extend(self.listed("planPermissions"));
        }
        let every_plan = scope["plans"].is_null() || scope["plans"] == "*";
        if scope["workflows"] == "*" && scope["runs"] == "all" && every_plan {
            granted.extend(self.listed("memoryPermissions"));
        }
        granted
    }

    fn has(&self, key: &str) -> bool {
        self.0.get(key).is_some()
    }
}

#[test]
fn reads_the_whole_file_drops_the_new_fields_and_finds_no_grant_in_a_device_or_pairing_record() {
    let _flag = only_features(&["mobile-companion"]);
    run(async {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("credentials.json");
        let store = CredentialStore::open(&file).unwrap();
        let owner = store.issue(of("local-owner", PresetName::Owner)).await.unwrap();
        let pairing = device_with("local-owner", &[MobilePermission::Pair]);
        let pairing = store.issue(pairing).await.unwrap();
        let phone = IssueOptions {
            scope: Some(ResourceScope {
                workflows: Grant::Only(vec!["gated".to_owned()]),
                runs: RunScope::Owned,
                plans: None,
            }),
            ..device_with("local-owner", &[MobilePermission::Read])
        };
        let phone = store.issue(phone).await.unwrap();
        let text = fs::read_to_string(&file).unwrap();
        assert!(text.contains(r#""devicePermissions""#), "{text}");
        assert!(text.contains(r#""mobilePermissions""#), "{text}");

        // The old reader does not refuse the file: no permission it does not know is in `permissions`.
        let parsed = parse(&text).unwrap();
        assert_eq!(parsed["version"], json!(1));
        let records: Vec<OldRecord> = parsed["credentials"]
            .as_array()
            .unwrap()
            .iter()
            .map(OldRecord::read)
            .collect();
        let by_id = |id: &str| records.iter().find(|record| record.0["id"] == id).unwrap();
        for id in [&pairing.credential.id, &phone.credential.id] {
            let record = by_id(id);
            assert!(!record.has("device"));
            assert!(!record.has("mobilePermissions"));
            assert_eq!(record.0["permissions"], json!([]));
            assert!(record.grants().is_empty());
        }
        // The owner keeps what it had before, and loses only device administration.
        let owner = by_id(&owner.credential.id);
        assert!(!owner.has("devicePermissions"));
        let mut kept = owner.grants();
        assert!(!kept.contains(&"devices.manage"));
        kept.sort_unstable();
        let mut before: Vec<_> = PresetName::Owner
            .permissions()
            .into_iter()
            .map(Permission::as_str)
            .collect();
        before.sort_unstable();
        assert_eq!(kept, before);
    });
}
