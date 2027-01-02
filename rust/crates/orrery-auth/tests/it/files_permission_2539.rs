//! Who may read a file of a run's workspace (#2539, incubating flag `remote-files`): `files.read`
//! beside seeing the run, where an artifact or a recording needs `artifacts.read` as before. The grant
//! is in three presets while the flag is on, is never added to a credential that is there already, and
//! is kept so that a release from before it still loads the file. From
//! packages/daemon/test/files-permission-2539.test.ts, whose cases over HTTP are in
//! crates/orrery-server/tests/it/files_permission_2539.rs.

use std::cell::Cell;
use std::fs;
use std::process::Command;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::audit::{AuditTransport, MemoryAuditSink};
use orrery_auth::credentials::{
    CredentialError, CredentialInfo, CredentialRecord, CredentialStore, Expiry, IssueOptions, Issued,
    granted_permissions, write_private_file,
};
use orrery_auth::guard::{Authorizer, AuthorizerOptions, RequestMeta, bind_principal};
use orrery_auth::method::{Method, MethodContext, MethodTable, WorkspaceRead, WorkspaceReadOutcome};
use orrery_auth::operations::{MOBILE_OPERATIONS, operation};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{
    Permission, PresetName, Principal, PrincipalKind, ResourceScope, RunScope, holds, local_principal,
    owner_preset_permissions, preset_permissions, unrestricted,
};
use orrery_auth::resources::{ResourceResolver, RunFacts};
use orrery_base::{Json, Result, json};
use orrery_core::features::{FeatureStage, OnlyFeatures, features_at, only_features};
use orrery_js::json::{from_value, parse, stringify, to_value};
use orrery_protocol::files::{FILE_METHODS, FILES_STAT_PARAMS_SCHEMA};
use orrery_protocol::operator_reads::legacy_permissions;
use orrery_protocol::{FILES_LIST_PARAMS_SCHEMA, OperatorDiscovery, discovered_permissions};
use orrery_schema::Parse as _;
use pretty_assertions::assert_eq;

use crate::support::{NoResources, code, reasons, run};

const FLAG: &str = "remote-files";

fn on() -> OnlyFeatures {
    only_features(&[FLAG])
}

fn off() -> OnlyFeatures {
    only_features(&[])
}

fn live(credentials: &CredentialStore, id: &str) -> bool {
    let current = credentials.current(id);
    current.is_ok_and(|principal| holds(&principal, Permission::FilesRead))
}

async fn issue(credentials: &CredentialStore, principal: &str, preset: PresetName) -> CredentialInfo {
    let options = IssueOptions {
        principal: principal.to_owned(),
        preset: Some(preset),
        ..IssueOptions::default()
    };
    let Issued { credential, .. } = credentials.issue(options).await.unwrap();
    credential
}

#[test]
fn is_in_the_owner_operator_and_client_presets_while_the_flag_is_on_and_in_no_other() {
    run(async {
        let credentials = CredentialStore::in_memory().unwrap();
        let mut given = Vec::new();
        for &preset in PresetName::ALL {
            let name = preset.as_str();
            assert!(!preset.permissions().contains(&Permission::FilesRead), "{name}");
            {
                let _off = off();
                let held = preset_permissions(preset);
                assert!(!held.contains(&Permission::FilesRead), "{name}");
            }
            // The presets that are offered only under a flag of their own have to be on as well.
            let own = preset.flag();
            let _on = only_features(&[Some(FLAG), own].into_iter().flatten().collect::<Vec<_>>());
            let credential = issue(&credentials, name, preset).await;
            assert!(!credential.permissions.contains(&Permission::FilesRead), "{name}");
            let holds = credential.file_permissions.is_some();
            assert_eq!(live(&credentials, &credential.id), holds, "{name}");
            assert_eq!(
                preset_permissions(preset).contains(&Permission::FilesRead),
                holds,
                "{name}"
            );
            if holds {
                given.push(name);
            }
        }
        given.sort_unstable();
        assert_eq!(given, ["client", "operator", "owner"]);
    });
}

#[test]
fn is_refused_to_a_new_credential_while_the_flag_is_off() {
    run(async {
        let _off = off();
        let credentials = CredentialStore::in_memory().unwrap();
        let options = IssueOptions {
            principal: "bot".to_owned(),
            permissions: Some(vec![Permission::FilesRead]),
            scope: Some(ResourceScope {
                runs: RunScope::Owned,
                ..unrestricted()
            }),
            ..IssueOptions::default()
        };
        let refused = credentials.issue(options).await.unwrap_err();
        assert!(refused.downcast_ref::<CredentialError>().is_some(), "{refused:?}");
        assert!(credentials.list().is_empty());
    });
}

#[test]
fn is_never_added_to_a_credential_that_is_there_by_turning_the_flag_on_or_by_rotating_it() {
    run(async {
        let credentials = CredentialStore::in_memory().unwrap();
        let credential = {
            let _off = off();
            issue(&credentials, "laptop", PresetName::Client).await
        };
        let _on = on();
        assert!(!live(&credentials, &credential.id));
        let rotated = credentials.rotate(&credential.id, Expiry::default()).await.unwrap();
        assert_eq!(rotated.credential.file_permissions, None);
        assert!(!live(&credentials, &rotated.credential.id));
    });
}

#[test]
fn sleeps_while_the_flag_is_off_and_rotation_carries_it_as_it_is() {
    run(async {
        let _on = on();
        let credentials = CredentialStore::in_memory().unwrap();
        let credential = issue(&credentials, "laptop", PresetName::Client).await;
        assert!(live(&credentials, &credential.id));
        let rotated = {
            let _off = off();
            assert!(!live(&credentials, &credential.id));
            let rotated = credentials.rotate(&credential.id, Expiry::default()).await.unwrap();
            assert_eq!(rotated.credential.file_permissions, Some(vec![Permission::FilesRead]));
            assert!(!live(&credentials, &rotated.credential.id));
            rotated
        };
        assert!(live(&credentials, &rotated.credential.id));
    });
}

#[test]
fn is_not_a_devices_to_hold_whatever_its_record_lists() {
    run(async {
        let _on = on();
        let credentials = CredentialStore::in_memory().unwrap();
        let credential = issue(&credentials, "laptop", PresetName::Client).await;
        // A record is what a credential shows and the hash of its secret.
        let mut record = to_value(&credential);
        record["secretSha256"] = json!("0".repeat(64));
        let own: CredentialRecord = from_value(record.clone()).unwrap();
        assert!(granted_permissions(&own).contains(&Permission::FilesRead));
        record["device"] = json!({ "enrollmentId": "d1", "audience": "mobile" });
        let device: CredentialRecord = from_value(record).unwrap();
        assert!(!granted_permissions(&device).contains(&Permission::FilesRead));
        for method in FILE_METHODS {
            assert!(!MOBILE_OPERATIONS.iter().any(|(name, _)| name == method), "{method}");
        }
    });
}

/// What that principal holds is what the environment turned on, so this looks in a process of its own.
#[test]
fn is_not_held_by_the_daemon_that_asks_nobody_who_they_are_started_with_the_flag_on() {
    const NAME: &str =
        "files_permission_2539::is_not_held_by_the_daemon_that_asks_nobody_who_they_are_started_with_the_flag_on";
    const FLAGS: &str = "ORRERY_INCUBATING";
    if std::env::var(FLAGS).is_ok_and(|flags| flags == FLAG) {
        assert!(owner_preset_permissions().contains(&Permission::FilesRead));
        let held = local_principal().permissions;
        assert!(held.contains(&Permission::ArtifactsRead));
        assert!(!held.contains(&Permission::FilesRead));
        return;
    }
    let mut again = Command::new(std::env::current_exe().unwrap());
    let answered = again.args(["--exact", NAME]).env(FLAGS, FLAG).output().unwrap();
    let said = String::from_utf8_lossy(&answered.stdout);
    assert!(answered.status.success() && said.contains("1 passed"), "{said}");
}

#[test]
fn stays_out_of_what_a_release_from_before_it_reads() {
    run(async {
        let _on = on();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("credentials.json");
        let store = CredentialStore::open(&file).unwrap();
        let credential = issue(&store, "laptop", PresetName::Client).await;
        let text = fs::read_to_string(&file).unwrap();
        let mut stored = parse(&text).unwrap();
        assert_eq!(stored["version"], 1);
        assert_eq!(stored["credentials"].as_array().unwrap().len(), 1);
        let record = stored["credentials"][0].as_object_mut().unwrap();
        // That release knows every permission but this one, and refuses the file for one it does not know.
        let known = record["permissions"].as_array_mut().unwrap();
        assert!(!known.is_empty() && !known.contains(&json!("files.read")), "{known:?}");
        // A record with the grant where that release looks is not one this release writes or honours.
        known.push(json!("files.read"));
        assert_eq!(record.shift_remove("filePermissions"), Some(json!(["files.read"])));
        write_private_file(&file, &stringify(&stored)).unwrap();
        let reread = CredentialStore::open(&file).unwrap();
        assert!(reread.current(&credential.id).is_ok());
        assert!(!live(&reread, &credential.id));
    });
}

/// What an operator is told it holds, with the full set beside the earlier one or without it.
fn discovered(scope: Json) -> Vec<String> {
    let discovery = json!({
        "target": { "workspaceId": "0b0ea1f8-5f0f-4a3e-9c4c-0d3b0c1f4e01", "instanceId": "0b0ea1f8-5f0f-4a3e-9c4c-0d3b0c1f4e02" },
        "protocol": { "major": 2, "minor": 195 },
        "orcaVersion": "test",
        "orreryVersion": "test",
        "principalId": "laptop",
        "authentication": "credential",
        "scope": scope,
        "operations": [],
        "asOf": "1970-01-01T00:00:00.000Z",
        "collections": [],
    });
    discovered_permissions(&OperatorDiscovery::parse(&discovery).unwrap()).to_vec()
}

#[test]
fn is_told_to_a_client_that_asks_what_it_holds_and_left_out_of_the_list_an_earlier_one_reads() {
    let flags = [FeatureStage::Experimental, FeatureStage::Incubating].map(features_at);
    let flags: Vec<&str> = flags.iter().flatten().map(|flag| flag.name).collect();
    let _on = only_features(&flags);
    // An earlier client's schema takes 32 at most, and an owner with every flag on holds more.
    let all: Vec<&str> = preset_permissions(PresetName::Owner)
        .into_iter()
        .map(Permission::as_str)
        .collect();
    let legacy = legacy_permissions(&all);
    assert!(all.len() > 32 && all.contains(&"files.read"), "{all:?}");
    assert!(legacy.len() <= 32 && !legacy.contains(&"files.read"), "{legacy:?}");
    let scope = |more: Json| {
        let mut scope = json!({ "workflows": "*", "runs": "owned" });
        scope.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        scope
    };
    let newest = scope(json!({ "permissions": legacy, "allPermissions": all }));
    assert_eq!(discovered(newest), all);
    let earlier = scope(json!({ "permissions": ["runs.read"] }));
    assert_eq!(discovered(earlier), ["runs.read"]);
}

// ------------------------------------------------------------------------ the guard on a file ref

fn everything() -> Principal {
    Principal {
        id: "alice".to_owned(),
        kind: PrincipalKind::Credential,
        credential_id: Some("c1".to_owned()),
        permissions: Permission::ALL.iter().copied().collect(),
        scope: unrestricted(),
        secrets: None,
        capabilities: None,
        disclosures: None,
        feedback_secrets: None,
        expires_at: None,
        device: None,
        mobile_permissions: None,
    }
}

/// Every run is there.
struct AnyRun;

#[async_trait(?Send)]
impl ResourceResolver for AnyRun {
    async fn run(&self, _run_id: &str) -> Result<Option<RunFacts>> {
        Ok(Some(RunFacts {
            workflow_id: "w".to_owned(),
            ..RunFacts::default()
        }))
    }
    async fn input_run(&self, _request_id: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn artifact_run(&self, _artifact_id: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn claim_run(&self, _work_item_id: &str) -> Result<Option<String>> {
        Ok(None)
    }
    fn workflow_exists(&self, _workflow_id: &str) -> bool {
        true
    }
}

/// What the guard says to `files.stat` of `ref`, and why it wrote that down. Only the guard decides
/// here: it is given the params as they are, and the method answers whatever it is asked.
async fn asked(named: Json, transport: AuditTransport) -> (String, Option<String>) {
    let audit = Rc::new(MemoryAuditSink::default());
    let mut options = AuthorizerOptions::new(Rc::new(NoResources), OwnershipStore::in_memory());
    options.audit = Some(audit.clone());
    let calls = Rc::<Cell<usize>>::default();
    let handled = calls.clone();
    let mut table = MethodTable::new();
    let handle = move |_, _| {
        handled.set(handled.get() + 1);
        async { Ok(json!({ "omitted": { "reason": "gone", "detail": "asked" } })) }
    };
    table.insert("files.stat".to_owned(), Method::json(&FILES_STAT_PARAMS_SCHEMA, handle));
    let guarded = Authorizer::new(options).guard(&table);
    let context = bind_principal(&MethodContext::default(), everything(), RequestMeta::of(transport));
    let answer = (guarded["files.stat"].handle)(json!({ "ref": named }), context).await;
    let outcome = answer.map_or_else(|error| code(&error), |_| "asked".to_owned());
    assert_eq!(calls.get(), usize::from(outcome == "asked"));
    (outcome, reasons(&audit).pop())
}

fn refused(reason: &str) -> (String, Option<String>) {
    ("AUTH_FORBIDDEN".to_owned(), Some(reason.to_owned()))
}

#[test]
fn writes_down_a_read_and_a_listing_again_when_the_same_credential_comes_from_elsewhere() {
    run(async {
        let audit = Rc::new(MemoryAuditSink::default());
        let mut options = AuthorizerOptions::new(Rc::new(AnyRun), OwnershipStore::in_memory());
        options.audit = Some(audit.clone());
        let mut table = MethodTable::new();
        let stat = |_, context: MethodContext| {
            context.record_workspace_read.unwrap()(WorkspaceRead {
                outcome: WorkspaceReadOutcome::Served,
                run_id: "r".to_owned(),
                step_run_id: None,
                path: "a".to_owned(),
                content_hash: Some("h".to_owned()),
                reason: None,
            });
            async { Ok(json!({})) }
        };
        table.insert("files.stat".to_owned(), Method::json(&FILES_STAT_PARAMS_SCHEMA, stat));
        let list = |_, _| async { Ok(json!({ "entries": [] })) };
        table.insert("files.list".to_owned(), Method::json(&FILES_LIST_PARAMS_SCHEMA, list));
        let guarded = Authorizer::new(options).guard(&table);
        let places = [
            (AuditTransport::Http, "100.64.0.1"),
            (AuditTransport::Http, "100.64.0.2"),
            (AuditTransport::Socket, "100.64.0.2"),
        ];
        for (transport, remote) in places.into_iter().chain(places) {
            let mut meta = RequestMeta::of(transport);
            meta.remote = Some(remote.to_owned());
            let context = bind_principal(&MethodContext::default(), everything(), meta);
            let named = json!({ "ref": { "kind": "workspace", "runId": "r", "path": "a" } });
            (guarded["files.stat"].handle)(named, context.clone()).await.unwrap();
            (guarded["files.list"].handle)(json!({ "runId": "r" }), context)
                .await
                .unwrap();
        }
        let records = audit.records.borrow();
        let told: Vec<String> = records
            .iter()
            .map(|record| {
                let record = to_value(record);
                let text = |name: &str| record[name].as_str().unwrap().to_owned();
                [text("operation"), text("transport"), text("remote")].join(" ")
            })
            .collect();
        assert_eq!(
            told,
            [
                "files.stat http 100.64.0.1",
                "files.list http 100.64.0.1",
                "files.stat http 100.64.0.2",
                "files.list http 100.64.0.2",
                "files.stat socket 100.64.0.2",
                "files.list socket 100.64.0.2",
            ]
        );
    });
}

#[test]
fn refuses_a_kind_that_has_no_grants_written_down_whoever_asks() {
    run(async {
        for kind in [
            json!("host"),
            json!("toString"),
            json!("__proto__"),
            Json::Null,
            json!(1),
        ] {
            let named = json!({ "kind": kind, "path": "/etc/passwd" });
            assert_eq!(
                asked(named, AuditTransport::Http).await,
                refused("file-kind-not-inventoried")
            );
        }
        for named in [json!({ "path": "/etc/passwd" }), Json::Null, json!("workspace")] {
            assert_eq!(
                asked(named, AuditTransport::Http).await,
                refused("file-kind-not-inventoried")
            );
        }
        let listed = operation("files.stat").unwrap().ref_permissions;
        assert_eq!(
            listed.iter().map(|(kind, _)| *kind).collect::<Vec<_>>(),
            ["artifact", "media", "workspace"]
        );
    });
}

#[test]
fn answers_for_a_workspace_over_http_and_a_socket_and_for_no_page_coordinator_or_other_caller() {
    run(async {
        let workspace = json!({ "kind": "workspace", "runId": "r", "path": "a" });
        for transport in [AuditTransport::Http, AuditTransport::Socket] {
            assert_eq!(asked(workspace.clone(), transport).await.0, "asked");
        }
        for transport in [
            AuditTransport::Dashboard,
            AuditTransport::Coordinator,
            AuditTransport::Hook,
            AuditTransport::Engine,
            AuditTransport::Local,
        ] {
            assert_eq!(
                asked(workspace.clone(), transport).await,
                refused("workspace-file-transport")
            );
        }
        let recorded = json!({ "kind": "artifact", "artifactId": "a" });
        assert_eq!(asked(recorded, AuditTransport::Coordinator).await.0, "asked");
    });
}
