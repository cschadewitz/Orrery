//! `packages/daemon/test/auth-operations.test.ts`: the operation inventory and the guard, without a
//! transport. Every method the protocol declares is inventoried, the documented matrix is the table,
//! and the guard is a wrapper that works on any injected method table - including one carrying the
//! reserved `workflows.validateInputs` preflight.
//!
//! That a daemon answers nothing the inventory does not name is `auth_device_fence`'s in
//! orrery-server, where the method table is.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::audit::AuditTransport;
use orrery_auth::credentials::{CredentialError, CredentialStore, IssueOptions};
use orrery_auth::operations::{OPERATIONS, ResourceKind, WORKFLOWS_VALIDATE_INPUTS_OPERATION, operation};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{
    Grant, MobilePermission, Permission, PresetName, Principal, PrincipalKind, ResourceScope, RunScope, unrestricted,
};
use orrery_auth::resources::{ResourceResolver, RunFacts};
use orrery_auth::{Authorizer, AuthorizerOptions, Method, MethodContext, MethodTable, RequestMeta, bind_principal};
use orrery_base::{ErrorCode, Json, OrreryError, Result, json};
use orrery_protocol::generated as protocol;
use orrery_schema::SchemaTable;
use pretty_assertions::assert_eq;

use crate::support::{code, run};

// ------------------------------------------------------------ the operation inventory

/// The methods of a contracts table, which holds `<method>/params` and `<method>/result`.
fn contracts(table: &SchemaTable) -> Vec<&'static str> {
    let keys = table.iter().map(|(key, _)| key);
    keys.filter_map(|key| key.strip_suffix("/params")).collect()
}

/// The names that the TypeScript's case lists as declared by the protocol.
fn declared() -> Vec<&'static str> {
    let singles = [
        protocol::handshake::HELLO_METHOD,
        protocol::maintenance::MAINTENANCE_RUNTIME_METHOD,
        protocol::dashboard::DASHBOARD_WATCH_METHOD,
        "runs.admit",
        "runs.recover",
        "admissions.find",
        "admissions.fence",
        "admissions.get",
        "admissions.reconcile",
        "runs.continue",
        "continuations.get",
        "continuations.reconcile",
        WORKFLOWS_VALIDATE_INPUTS_OPERATION,
    ];
    let lists: [&[&str]; 18] = [
        &singles,
        protocol::operator_reads::OPERATOR_METHODS,
        protocol::dashboard::DASHBOARD_METHODS,
        protocol::dashboard_sessions::DASHBOARD_OWNER_METHODS,
        protocol::operator_sessions::OPERATOR_SESSION_METHODS,
        protocol::handshake::READ_METHODS,
        protocol::evals::EVALS_READ_METHODS,
        protocol::evals::EVALS_WRITE_METHODS,
        protocol::eval_suites::EVALS_EDIT_METHODS,
        protocol::handshake::PLAN_READ_METHODS,
        protocol::handshake::CONTROL_METHODS,
        protocol::handshake::AGENT_METHODS,
        protocol::secrets::SECRET_METHODS,
        protocol::devices::DEVICE_METHODS,
        protocol::mobile::MOBILE_METHODS,
        protocol::mobile_files::MOBILE_FILE_METHODS,
        protocol::mobile_push::MOBILE_PUSH_METHODS,
        protocol::handshake::SUBSCRIPTION_METHODS,
    ];
    let tables = [
        &protocol::scoped_permissions::SCOPED_PERMISSION_CONTRACTS,
        &protocol::operator_mutations::OPERATOR_MUTATION_CONTRACTS,
        &protocol::templates::TEMPLATE_METHOD_CONTRACTS,
        &protocol::workflow_drafts::WORKFLOW_DRAFT_METHOD_CONTRACTS,
    ];
    let mut declared = lists.concat();
    declared.extend(tables.into_iter().flat_map(contracts));
    declared
}

/// What `everyAnsweredMethod()` adds to them: the methods of the models a fully equipped daemon has.
fn answered_by_models() -> Vec<&'static str> {
    let singles = [
        "maintenance",
        protocol::judge::JUDGE_STATUS_METHOD,
        protocol::remotes::REMOTES_LIST_METHOD,
        protocol::remotes::REMOTES_ENROLL_METHOD,
        protocol::remotes::REMOTES_BINDING_METHOD,
        protocol::remotes::REMOTES_TAILNET_BINDING_METHOD,
        protocol::linked_daemons::COORDINATOR_DAEMONS_LIST_METHOD,
        protocol::coordinator_relay::COORDINATOR_RELAY_OFFER_METHOD,
        protocol::coordinator_relay::COORDINATOR_RELAY_RESULT_METHOD,
        protocol::coordinator_relay::COORDINATOR_RELAY_CREDENTIAL_METHOD,
        protocol::triggers::TRIGGERS_SET_ENABLED_METHOD,
        protocol::usage::USAGE_SUMMARY_METHOD,
        protocol::triggers::TRIGGERS_SETTLE_EFFECT_METHOD,
        protocol::hooks::HOOKS_DELIVERIES_LIST_METHOD,
        protocol::file_list::FILES_LIST_METHOD,
    ];
    let lists: [&[&str]; 14] = [
        &singles,
        protocol::files::FILE_METHODS,
        protocol::memory::MEMORY_METHODS,
        protocol::revision_input::REVISION_METHODS,
        protocol::peers::PEER_READ_METHODS,
        protocol::peers::PEER_CONTROL_METHODS,
        protocol::peers::PEERS_BRIDGE_METHODS,
        protocol::peers::PEER_PRINCIPAL_METHODS,
        protocol::coordinator::COORDINATOR_METHODS,
        protocol::dashboard_signin::DASHBOARD_SIGNIN_METHODS,
        protocol::agent_ui::UI_METHODS,
        protocol::triggers::TRIGGERS_READ_METHODS,
        protocol::intake::INTAKE_READ_METHODS,
        &[protocol::hooks::HOOK_READ_METHODS, protocol::hooks::HOOK_ACT_METHODS].concat(),
    ];
    lists.concat()
}

#[test]
fn covers_every_method_the_protocol_declares_and_the_daemon_answers_and_nothing_else() {
    let mut inventory: Vec<&str> = OPERATIONS.iter().map(|(name, _)| *name).collect();
    inventory.sort_unstable();
    let mut expected = [declared(), answered_by_models()].concat();
    expected.sort_unstable();
    expected.dedup();
    assert_eq!(inventory, expected);
}

/// The other half of the TypeScript's case, that no table answers the preflight without its model, is
/// orrery-server's. That a permission is a real one is the type's.
#[test]
fn reserves_the_preflight() {
    let preflight = operation(WORKFLOWS_VALIDATE_INPUTS_OPERATION).unwrap();
    assert!(preflight.reserved);
    assert_eq!(preflight.permission, Some(Permission::RunsStart));
}

#[test]
fn is_the_permission_matrix_docs_daemon_security_md_documents() {
    let doc = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../docs/daemon-security.md");
    let doc = std::fs::read_to_string(doc).unwrap();
    let row = orrery_js::regexp!(r"^\| `([\w.]+)` \| (?:`([\w.]+)`|any authenticated principal) \|");
    let documented: BTreeMap<String, String> = doc
        .lines()
        .filter_map(|line| row.exec(line))
        .map(|found| {
            (
                found.get(1).unwrap().to_owned(),
                found.get(2).unwrap_or_default().to_owned(),
            )
        })
        .collect();
    let table: BTreeMap<String, String> = OPERATIONS
        .iter()
        .map(|(name, spec)| {
            // A device-audience method is documented with its mobile grant (#472).
            let grant = spec.permission.map(Permission::as_str);
            let grant = grant.or(spec.mobile.map(MobilePermission::as_str));
            ((*name).to_owned(), grant.unwrap_or_default().to_owned())
        })
        .collect();
    assert_eq!(documented, table);
    for method in protocol::subscriptions::NOTIFICATION_METHODS {
        assert!(doc.contains(&format!("`{method}`")), "{method}");
    }
}

/// That a daemon with the flag on answers them is `files::on_lists_both_methods_to_a_caller_who_may_use_them`
/// in orrery-server.
#[test]
fn reads_what_a_run_recorded_under_the_grant_of_an_artifact_and_its_workspace_under_its_own() {
    let recorded = operation("artifacts.get").unwrap().permission.unwrap();
    let own: &[Permission] = &[Permission::RunsRead, Permission::FilesRead];
    for method in protocol::files::FILE_METHODS {
        let spec = operation(method).unwrap();
        assert_eq!(spec.permission, Some(recorded));
        assert_eq!(
            spec.ref_permissions,
            [
                ("artifact", &[recorded][..]),
                ("media", &[recorded]),
                ("workspace", own)
            ]
        );
        assert_eq!(spec.resource, ResourceKind::File, "{method}");
    }
}

#[test]
fn lists_a_runs_files_as_a_read_of_the_run() {
    let spec = operation(protocol::file_list::FILES_LIST_METHOD).unwrap();
    assert_eq!(spec.permission, Some(Permission::ArtifactsRead));
    assert!(spec.additional_permissions.is_empty() && spec.ref_permissions.is_empty());
    assert_eq!(spec.resource, ResourceKind::Run);
    assert!(spec.audit_listing);
    // Not `audit`: a hub takes a member's method with one for more than a read (`delegation::purposes`).
    assert!(spec.audit.is_none());
}

#[test]
fn keeps_workspace_grants_from_restricted_presets_and_refuses_to_issue_them() {
    assert!(!PresetName::Client.permissions().contains(&Permission::ConfigRead));
    run(async {
        let store = CredentialStore::in_memory().unwrap();
        for (permissions, runs) in [(vec![Permission::ConfigRead], RunScope::Owned), (vec![], RunScope::All)] {
            let options = IssueOptions {
                principal: "x".to_owned(),
                permissions: Some(permissions),
                scope: Some(ResourceScope { runs, ..unrestricted() }),
                ..IssueOptions::default()
            };
            let refused = store.issue(options).await.unwrap_err();
            assert!(refused.downcast_ref::<CredentialError>().is_some(), "{refused:?}");
        }
    });
}

// ------------------------------------------------------------ the guard over an injected table

struct Workspace;

#[async_trait(?Send)]
impl ResourceResolver for Workspace {
    async fn run(&self, run_id: &str) -> Result<Option<RunFacts>> {
        Ok((run_id == "run-a").then(|| RunFacts {
            workflow_id: "gated".to_owned(),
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
    fn workflow_exists(&self, workflow_id: &str) -> bool {
        ["gated", "secret"].contains(&workflow_id)
    }
}

fn principal(id: &str, permissions: &[Permission], scope: ResourceScope) -> Principal {
    Principal {
        id: id.to_owned(),
        kind: PrincipalKind::Credential,
        credential_id: Some(format!("cred-{id}")),
        permissions: permissions.iter().copied().collect(),
        scope,
        secrets: None,
        capabilities: None,
        disclosures: None,
        feedback_secrets: None,
        expires_at: None,
        device: None,
        mobile_permissions: None,
    }
}

fn preset(id: &str, preset: PresetName) -> Principal {
    principal(id, &preset.permissions(), preset.scope())
}

/// A client that may use the workflow `gated` and no other.
fn narrow(runs: RunScope) -> Principal {
    let scope = ResourceScope {
        workflows: Grant::Only(vec!["gated".to_owned()]),
        runs,
        plans: None,
    };
    principal("narrow", &PresetName::Client.permissions(), scope)
}

struct Guarded {
    authorizer: Rc<Authorizer>,
    /// How often the preflight ran.
    preflights: Rc<Cell<usize>>,
    /// How often the method that nothing inventories ran.
    unlisted: Rc<Cell<usize>>,
    table: MethodTable,
}

const UNLISTED: &str = "experimental.unlisted";

impl Guarded {
    fn new() -> Self {
        let authorizer = Authorizer::new(AuthorizerOptions::new(Rc::new(Workspace), OwnershipStore::in_memory()));
        let (preflights, unlisted) = (Rc::<Cell<usize>>::default(), Rc::<Cell<usize>>::default());
        let mut table = MethodTable::new();
        let ran = preflights.clone();
        let preflight = move |params: Json, _| {
            ran.set(ran.get() + 1);
            async move {
                let id = params["workflowId"].clone();
                if id == "nope" {
                    let message = "workflow 'nope' not registered";
                    return Err(OrreryError::new(ErrorCode::WorkflowNotFound, message));
                }
                Ok(json!({ "workflowId": id, "version": "1", "revision": "r", "validation": { "ok": true } }))
            }
        };
        let schema = &protocol::workflow_inputs::WORKFLOWS_VALIDATE_INPUTS_PARAMS_SCHEMA;
        table.insert(
            WORKFLOWS_VALIDATE_INPUTS_OPERATION.to_owned(),
            Method::json(schema, preflight),
        );
        let ran = unlisted.clone();
        let never = move |_, _| {
            ran.set(ran.get() + 1);
            async { Ok(json!("should never run")) }
        };
        let schema = &protocol::devices::DEVICES_LIST_PARAMS_SCHEMA;
        table.insert(UNLISTED.to_owned(), Method::json(schema, never));
        Guarded {
            table: authorizer.guard(&table),
            authorizer,
            preflights,
            unlisted,
        }
    }

    async fn call(&self, method: &str, params: Json, ctx: MethodContext) -> Result<Json> {
        (self.table[method].handle)(params, ctx).await
    }

    async fn preflight(&self, workflow_id: &str, who: Principal) -> Result<Json> {
        let params = json!({ "workflowId": workflow_id, "vars": {} });
        self.call(WORKFLOWS_VALIDATE_INPUTS_OPERATION, params, bound(who)).await
    }
}

fn http() -> RequestMeta {
    RequestMeta::of(AuditTransport::Http)
}

fn bound(who: Principal) -> MethodContext {
    bind_principal(&MethodContext::default(), who, http())
}

#[test]
fn fails_closed_for_a_context_no_transport_bound() {
    run(async {
        let guarded = Guarded::new();
        let unbound = MethodContext::default();
        let params = json!({ "workflowId": "gated" });
        let refused = guarded.call(WORKFLOWS_VALIDATE_INPUTS_OPERATION, params, unbound);
        assert_eq!(code(&refused.await.unwrap_err()), "AUTH_REQUIRED");
        assert_eq!(guarded.preflights.get(), 0);
    });
}

#[test]
fn refuses_a_method_the_table_answers_but_the_inventory_does_not_name() {
    run(async {
        let guarded = Guarded::new();
        let owner = principal("owner", Permission::ALL, unrestricted());
        let refused = guarded.call(UNLISTED, json!({}), bound(owner.clone())).await;
        assert_eq!(code(&refused.unwrap_err()), "AUTH_FORBIDDEN");
        assert_eq!(guarded.unlisted.get(), 0);
        let check = |method, exists| guarded.authorizer.check_operation(&owner, method, exists, &http());
        assert_eq!(code(&check(UNLISTED, true).unwrap_err()), "AUTH_FORBIDDEN");
        // Nobody answers it and nobody listed it: that is an unknown method, not a secret.
        check("experimental.absent", false).unwrap();
    });
}

#[test]
fn checks_preflight_access_to_the_selected_workflow_before_disclosing_anything() {
    run(async {
        let guarded = Guarded::new();
        let refused = async |workflow_id: &str| {
            let who = narrow(RunScope::Owned);
            let error = guarded.preflight(workflow_id, who).await.unwrap_err();
            let message = error.message().replace(workflow_id, "ID");
            (code(&error), message, error.details().cloned())
        };
        let hidden = refused("secret").await;
        let absent = refused("nope").await;
        assert_eq!(guarded.preflights.get(), 0);
        assert_eq!(hidden, absent);
        let answer = guarded.preflight("gated", narrow(RunScope::Owned)).await.unwrap();
        assert_eq!(answer["workflowId"], json!("gated"));
        assert_eq!(guarded.preflights.get(), 1);

        let viewer = preset("viewer", PresetName::Viewer);
        let refused = guarded.preflight("gated", viewer).await.unwrap_err();
        assert_eq!(code(&refused), "AUTH_FORBIDDEN");
        assert_eq!(guarded.preflights.get(), 1);
    });
}

#[test]
fn gates_each_notification_method_on_its_own_grant() {
    run(async {
        let guarded = Guarded::new();
        let viewer = preset("viewer", PresetName::Viewer);
        let narrow = narrow(RunScope::All);
        for (who, method, params, expected) in [
            (&viewer, "run.changed", json!({ "runId": "run-a" }), true),
            (&viewer, "agent.changed", json!({}), true),
            (&viewer, "plan.changed", json!({}), true),
            (&viewer, "config.changed", json!({}), false),
            (&narrow, "run.changed", json!({ "runId": "run-a" }), true),
            (&narrow, "run.changed", json!({ "runId": "run-unknown" }), false),
            (&narrow, "workflows.changed", json!({ "id": "secret" }), false),
            (&narrow, "workflows.changed", json!({ "id": "gated::loop" }), true),
            (&narrow, "agent.changed", json!({}), false),
            (&viewer, "something.new", json!({}), false),
        ] {
            let allowed = guarded.authorizer.allows_notification(who, method, &params).await;
            assert_eq!(allowed.unwrap(), expected, "{} {method} {params}", who.id);
        }
    });
}
