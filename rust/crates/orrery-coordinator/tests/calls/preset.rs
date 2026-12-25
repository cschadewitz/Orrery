//! coordinator-preset-1897.test.ts, what needs no remote daemon: the `coordinator` preset is read-only
//! (#1897). No start, control or answer until the member can check an approved action itself, no
//! configuration, standing-rule, secret, memory or maintenance grant, and nothing a release from before
//! it would read as more.

use orrery_auth::credentials::{CredentialStore, IssueOptions};
use orrery_auth::operations::{OPERATIONS, OperationSpec, operation};
use orrery_auth::principal::{PresetName, available_preset_names};
use orrery_auth::{COORDINATOR_ACTION_PERMISSIONS, Permission, holds};
use orrery_coordinator::gateway::COORDINATOR_READ_PERMISSIONS;
use orrery_js::json::to_value;
use orrery_model::features::{OnlyFeatures, only_features};
use orrery_testkit::local;
use pretty_assertions::assert_eq;

/// The write grants the preset does not hold until the member enforces an approved action itself.
const WRITES: [Permission; 3] = [Permission::RunsStart, Permission::RunsControl, Permission::InputsAnswer];

/// A method each of them guards.
const WRITE_METHODS: [&str; 3] = ["runs.admit", "runs.cancel", "inputs.answer"];

/// What the preset must never hold: writes, configuration, standing rules, secrets, memory, maintenance
/// and the rest.
const NEVER: [Permission; 19] = [
    Permission::RunsStart,
    Permission::RunsControl,
    Permission::InputsAnswer,
    Permission::ConfigRead,
    Permission::ConfigWrite,
    Permission::PermissionsGrant,
    Permission::SecretsRead,
    Permission::SecretsUse,
    Permission::CapabilitiesUse,
    Permission::MemoryRead,
    Permission::MemoryWrite,
    Permission::DaemonMaintenance,
    Permission::CoordinatorUse,
    Permission::TriggersRead,
    Permission::TriggersManage,
    Permission::HostTelemetryRead,
    Permission::PlanWrite,
    Permission::ClaimsRelease,
    Permission::AgentsPing,
];

fn remote_on() -> OnlyFeatures {
    only_features(&["coordinator", "coordinator-remote"])
}

fn names(permissions: impl IntoIterator<Item = Permission>) -> Vec<&'static str> {
    let mut names: Vec<_> = permissions.into_iter().map(Permission::as_str).collect();
    names.sort_unstable();
    names
}

/// Every grant a method needs.
fn needs(spec: &OperationSpec) -> impl Iterator<Item = Permission> {
    spec.permission
        .into_iter()
        .chain(spec.additional_permissions.iter().copied())
}

#[test]
fn reads_runs_artifacts_workflows_plans_and_agents_and_nothing_else() {
    let preset = PresetName::Coordinator;
    assert_eq!(
        names(preset.permissions()),
        [
            "agents.read",
            "artifacts.read",
            "plan.read",
            "runs.read",
            "workflows.read"
        ]
    );
    for refused in NEVER {
        assert!(!preset.permissions().contains(&refused), "{refused:?}");
    }
    assert_eq!(
        to_value(&preset.scope()),
        orrery_base::json!({ "workflows": "*", "runs": "all" })
    );
    assert_eq!(preset.secrets(), None);
    assert_eq!(preset.capabilities(), None);
}

#[test]
fn is_exactly_a_coordinators_reads_and_none_of_its_action_ceiling() {
    // But `ui.read` (#1974): views are designed only on the thread's own daemon, never routed to a
    // linked one, so the credential a linked daemon issues for the coordinator reads none there.
    let reads = COORDINATOR_READ_PERMISSIONS.iter().copied();
    let held = PresetName::Coordinator.permissions();
    assert_eq!(
        names(held.clone()),
        names(reads.filter(|read| *read != Permission::UiRead))
    );
    for action in COORDINATOR_ACTION_PERMISSIONS {
        assert!(!held.contains(action), "{action:?}");
    }
}

#[test]
fn refuses_every_configuration_standing_rule_secret_memory_and_maintenance_method() {
    local(async {
        let _on = remote_on();
        let store = CredentialStore::in_memory().unwrap();
        let issued = store.issue(coordinator()).await.unwrap();
        let current = store.current(&issued.credential.id).expect("issued");
        for refused in NEVER {
            assert!(!holds(&current, refused), "{refused:?}");
        }
        let refused: Vec<_> = OPERATIONS
            .iter()
            .filter(|(_, spec)| needs(spec).any(|needed| NEVER.contains(&needed)))
            .collect();
        // Every config.*, secrets.*, memory.*, standing-rule and maintenance method is in that list...
        for method in ["config.get", "config.set", "secrets.list", "memory.list", "memory.add"] {
            assert!(refused.iter().any(|(name, _)| *name == method), "{method}");
        }
        // ...and needs a grant the coordinator principal does not hold.
        for (name, spec) in refused {
            assert!(!needs(spec).all(|needed| holds(&current, needed)), "{name}");
        }
    });
}

#[test]
fn is_stored_as_permissions_a_release_from_before_it_already_knows_and_nothing_beside_them() {
    local(async {
        let _on = remote_on();
        let store = CredentialStore::in_memory().unwrap();
        let record = store.issue(coordinator()).await.unwrap().credential;
        let held = record.permissions.clone();
        assert_eq!(names(held.clone()), names(PresetName::Coordinator.permissions()));
        let record = to_value(&record);
        for field in [
            "planPermissions",
            "memoryPermissions",
            "coordinatorPermissions",
            "triggerPermissions",
            "secrets",
            "capabilities",
            "disclosures",
            "feedbackSecrets",
        ] {
            assert_eq!(record.get(field), None, "{field}");
        }
        // Each name was a permission before the coordinator workstream's flagged grants.
        let flagged = [
            Permission::CoordinatorUse,
            Permission::MemoryRead,
            Permission::MemoryWrite,
            Permission::TriggersRead,
            Permission::TriggersManage,
        ];
        for permission in held {
            assert!(!flagged.contains(&permission), "{permission:?}");
        }
    });
}

#[test]
fn is_offered_only_with_its_flag_on() {
    {
        let _on = remote_on();
        assert!(available_preset_names().contains(&PresetName::Coordinator));
    }
    let _off = only_features(&[]);
    let offered: Vec<_> = available_preset_names().into_iter().map(PresetName::as_str).collect();
    assert_eq!(offered, ["owner", "operator", "viewer", "client"]);
}

#[test]
fn guards_each_write_grant_with_a_method_the_member_refuses_the_credential() {
    let guarded = WRITE_METHODS.map(|method| operation(method).expect(method).permission);
    assert_eq!(guarded, WRITES.map(Some));
}

fn coordinator() -> IssueOptions {
    IssueOptions {
        principal: "coordinator-ws".to_owned(),
        preset: Some(PresetName::Coordinator),
        ..IssueOptions::default()
    }
}
