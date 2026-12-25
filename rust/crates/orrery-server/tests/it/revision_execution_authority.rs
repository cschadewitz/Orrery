//! Protected revision delivery uses the actual attached actor and its current grants. From
//! packages/daemon/test/revision-execution-authority.test.ts.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::Permission;
use orrery_auth::credentials::{CredentialStore, Expiry, IssueOptions, Issued};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{Grant, PresetName, ResourceScope, RunScope};
use orrery_base::{ErrorCode, FakeClock, Json, Result, json};
use orrery_control::execution_runtime::{DaemonExecutionRuntime, ExecutionRuntimeOptions};
use orrery_control::live_input_authority::LiveExecutionAuthorities;
use orrery_core::template::TemplateRegistry;
use orrery_core::workflow::parse_workflow;
use orrery_engine::orchestrator::{Orchestrator as Engine, OrchestratorOptions};
use orrery_model::{MutationActor, REQUEST_SCHEMA, Request};
use orrery_run::live_input::{ExecutionResumeAuthority, ExecutionResumeOrigin, LiveExecution as _};
use orrery_run::model::{AgentRegistry, WorkflowRegistry};
use orrery_run::orchestrator::{Orchestrator as _, StartRunOptions};
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_store::memory_stores;
use tempfile::TempDir;

use super::security_harness::rewrite_credential;
use super::support::run;
use super::workspace_app::NoAgents;

const REQUIRED: [Permission; 4] = [
    Permission::RunsStart,
    Permission::RunsRead,
    Permission::RunsControl,
    Permission::InputsAnswer,
];

fn scope(workflows: Grant<String>, runs: RunScope) -> ResourceScope {
    ResourceScope {
        workflows,
        runs,
        plans: None,
    }
}

fn grants() -> IssueOptions {
    IssueOptions {
        principal: "alice".to_owned(),
        permissions: Some(REQUIRED.to_vec()),
        scope: Some(scope(Grant::Only(vec!["visible".to_owned()]), RunScope::Owned)),
        ..IssueOptions::default()
    }
}

fn preset(principal: &str, preset: PresetName) -> IssueOptions {
    IssueOptions {
        principal: principal.to_owned(),
        preset: Some(preset),
        ..IssueOptions::default()
    }
}

fn actor_of(principal: &str, issued: &Issued) -> MutationActor {
    MutationActor {
        principal_id: principal.to_owned(),
        credential_id: Some(issued.credential.id.clone()),
        via: None,
    }
}

struct Fixture {
    clock: FakeClock,
    credentials: Rc<CredentialStore>,
    original: Issued,
    ownership: OwnershipStore,
    orchestrator: Rc<Engine>,
    runtime: DaemonExecutionRuntime,
    run_id: String,
    file: PathBuf,
    _directory: TempDir,
}

async fn fixture() -> Fixture {
    fixture_with(grants(), false).await
}

/// `request`: the run carries out a Request that was admitted.
async fn fixture_with(options: IssueOptions, request: bool) -> Fixture {
    let clock = FakeClock::new();
    let directory = TempDir::new().unwrap();
    let file = directory.path().join("credentials.json");
    let credentials = CredentialStore::with(Some(file.clone()), Rc::new(clock.clone()));
    let credentials = Rc::new(credentials.unwrap());
    let original = credentials.issue(options).await.unwrap();
    let ownership = OwnershipStore::in_memory();
    let mut workflows = WorkflowRegistry::default();
    for id in ["visible", "private-child"] {
        let text = format!(
            "
id: {id}
name: Revision authority fixture
start: end
nodes: {{end: {{type: end}}}}
edges: []
"
        );
        workflows.register(parse_workflow(&text, "fixture.yaml").unwrap());
    }
    let shared = Rc::new(clock.clone());
    let mut options = OrchestratorOptions::new(
        memory_stores(Some(shared.clone())),
        Rc::new(AgentRegistry::new(shared)),
        Rc::new(workflows),
        Rc::new(TemplateRegistry::default()),
        Rc::new(NoAgents),
    );
    options.workspace_provider = Some(Rc::new(LocalWorkspaceProvider::new("/tmp")));
    let orchestrator = Engine::new(options);
    let runtime = DaemonExecutionRuntime::new(ExecutionRuntimeOptions {
        instance_id: "revision-boot".to_owned(),
        workspace_id: None,
        orchestrator: orchestrator.clone(),
        credentials: credentials.clone(),
        ownership: ownership.clone(),
        revalidate_ms: Some(60_000.0),
    });
    let mut start = StartRunOptions {
        workflow_id: Some("visible".to_owned()),
        actor: Some(actor_of("alice", &original)),
        ..StartRunOptions::default()
    };
    if request {
        let task = json!({ "id": "request", "title": "Task", "body": "", "createdAt": "now", "updatedAt": "now" });
        let task: Request = REQUEST_SCHEMA.read(&task).unwrap();
        orchestrator.stores().requests.put(task).await.unwrap();
        start.request_id = Some("request".to_owned());
        start.request_admission_id = Some("admission".to_owned());
    }
    let run_id = orchestrator.start_run(start, None).await.unwrap();
    ownership.record(&run_id, "alice").unwrap();
    Fixture {
        clock,
        credentials,
        original,
        ownership,
        orchestrator,
        runtime: runtime.unwrap(),
        run_id,
        file,
        _directory: directory,
    }
}

impl Fixture {
    async fn prepare(&self) {
        self.runtime.prepare_execution(&self.run_id).await.unwrap();
    }

    async fn authorized(&self) -> Result<()> {
        self.runtime.authorize_execution(&self.run_id).await
    }

    fn aborted(&self) -> bool {
        self.runtime.execution_signal(&self.run_id).aborted()
    }

    /// Change a credential's record in the file, as another process does.
    fn edit(&self, credential_id: &str, change: impl FnOnce(&mut Json)) {
        rewrite_credential(&self.file, credential_id, change);
    }

    fn take_away(&self, credential_id: &str, permission: Permission) {
        self.edit(credential_id, |record| {
            let held = record["permissions"].as_array_mut().unwrap();
            held.retain(|held| held.as_str() != Some(permission.as_str()));
        });
        let current = self.credentials.current(credential_id).unwrap();
        assert!(!current.permissions.contains(&permission));
    }
}

#[track_caller]
fn assert_refused(answer: Result<()>) {
    let refused = answer.unwrap_err();
    assert!(refused.is(ErrorCode::RunState), "{refused:?}");
    assert_eq!(refused.detail("executionResumeRequired"), Some(&json!(true)));
}

#[test]
fn requires_a_currently_attached_binding_and_never_borrows_an_owner_credential() {
    run(async {
        let f = fixture().await;
        f.credentials.issue(preset("owner", PresetName::Owner)).await.unwrap();
        assert_refused(f.authorized().await);
        assert_refused(f.runtime.authorize_execution("unknown").await);
        f.prepare().await;
        f.authorized().await.unwrap();
        f.runtime.release_execution(&f.run_id);
        assert_refused(f.authorized().await);
        f.prepare().await;
        f.runtime.close();
        assert_refused(f.authorized().await);
    });
}

#[test]
fn uses_the_sealed_root_actor_root_scope_and_root_ownership_for_descendants() {
    run(async {
        let f = fixture().await;
        let other = f.credentials.issue(preset("bob", PresetName::Owner)).await.unwrap();
        let child = |parent: &str, step: &str, actor| StartRunOptions {
            workflow_id: Some("private-child".to_owned()),
            parent_run_id: Some(parent.to_owned()),
            parent_step_run_id: Some(step.to_owned()),
            actor,
            ..StartRunOptions::default()
        };
        let first = child(&f.run_id, "spawn", Some(actor_of("bob", &other)));
        let first = f.orchestrator.start_run(first, None).await.unwrap();
        let grandchild = child(&first, "spawn-again", None);
        let grandchild = f.orchestrator.start_run(grandchild, None).await.unwrap();
        assert_eq!(f.ownership.owner(&grandchild).unwrap(), None);
        f.runtime.prepare_execution(&grandchild).await.unwrap();
        f.credentials.revoke(&other.credential.id).await.unwrap();
        f.runtime.authorize_execution(&grandchild).await.unwrap();
        f.credentials.revoke(&f.original.credential.id).await.unwrap();
        assert_refused(f.runtime.authorize_execution(&grandchild).await);
    });
}

#[test]
fn rejects_ended_attached_authority_without_renewal() {
    for change in ["revoked", "expired", "rotated"] {
        run(async {
            let options = IssueOptions {
                ttl_ms: Some(1000),
                ..grants()
            };
            let f = fixture_with(options, false).await;
            f.prepare().await;
            f.authorized().await.unwrap();
            let id = &f.original.credential.id;
            match change {
                "revoked" => {
                    f.credentials.revoke(id).await.unwrap();
                }
                "rotated" => {
                    f.credentials.rotate(id, Expiry::default()).await.unwrap();
                }
                _ => f.clock.advance(1001),
            }
            f.credentials.issue(preset("alice", PresetName::Owner)).await.unwrap();
            assert_refused(f.authorized().await);
            assert!(f.aborted(), "{change}");
            f.runtime.release_execution(&f.run_id);
            assert_refused(f.runtime.prepare_execution(&f.run_id).await);
            assert_refused(f.authorized().await);
        });
    }
}

#[test]
fn refuses_missing_or_different_current_root_ownership_even_for_unrestricted_credentials() {
    for different in [false, true] {
        run(async {
            let options = IssueOptions {
                scope: Some(scope(Grant::All, RunScope::All)),
                ..grants()
            };
            let f = fixture_with(options, false).await;
            f.prepare().await;
            f.ownership.forget(&f.run_id, "alice").unwrap();
            if different {
                f.ownership.record(&f.run_id, "bob").unwrap();
            }
            assert_refused(f.authorized().await);
            if different {
                f.ownership.forget(&f.run_id, "bob").unwrap();
            }
            f.ownership.record(&f.run_id, "alice").unwrap();
            // Restoring ownership cannot revive the old, already-invalidated attachment.
            assert_refused(f.authorized().await);
        });
    }
}

#[test]
fn requires_each_grant_for_revisions_without_changing_legacy_execution_grants() {
    for missing in [Permission::RunsRead, Permission::RunsControl, Permission::InputsAnswer] {
        run(async {
            let held = REQUIRED.into_iter().filter(|grant| *grant != missing);
            let options = IssueOptions {
                permissions: Some(held.collect()),
                ..grants()
            };
            let f = fixture_with(options, false).await;
            f.prepare().await;
            assert!(!f.aborted());
            assert_refused(f.authorized().await);
            assert!(!f.aborted(), "{missing:?}");
        });
    }
}

#[test]
fn rechecks_every_current_grant_on_every_revision_boundary() {
    for missing in REQUIRED.into_iter().chain([Permission::PlanWrite]) {
        run(async {
            let options = IssueOptions {
                permissions: Some(REQUIRED.into_iter().chain([Permission::PlanWrite]).collect()),
                scope: Some(scope(Grant::All, RunScope::All)),
                ..grants()
            };
            let f = fixture_with(options, true).await;
            f.prepare().await;
            f.authorized().await.unwrap();
            f.take_away(&f.original.credential.id, missing);
            assert_refused(f.authorized().await);
        });
    }
}

#[test]
fn rechecks_the_current_credential_before_revision_content_is_accessed() {
    for change in ["scope", "principal"] {
        run(async {
            let f = fixture().await;
            f.prepare().await;
            let id = &f.original.credential.id;
            f.edit(id, |record| match change {
                "scope" => record["scope"] = json!({ "workflows": ["other"], "runs": "owned" }),
                _ => record["principal"] = json!("bob"),
            });
            let current = f.credentials.current(id).unwrap();
            let changed = match change {
                "scope" => current.scope == scope(Grant::Only(vec!["other".to_owned()]), RunScope::Owned),
                _ => current.id == "bob",
            };
            assert!(changed, "{current:?}");
            assert_refused(f.authorized().await);
        });
    }
}

/// A renewal by one of `actors`, whichever `which` names now.
struct Renewal {
    actors: Vec<MutationActor>,
    which: Cell<usize>,
    authorized: Cell<usize>,
}

impl Renewal {
    fn by(actors: Vec<MutationActor>) -> Rc<Renewal> {
        Rc::new(Renewal {
            actors,
            which: Cell::new(0),
            authorized: Cell::new(0),
        })
    }
}

#[async_trait(?Send)]
impl ExecutionResumeAuthority for Renewal {
    fn actor(&self) -> &MutationActor {
        &self.actors[self.which.get()]
    }

    async fn authorize(&self, _: &ExecutionResumeOrigin) -> Result<()> {
        self.authorized.set(self.authorized.get() + 1);
        Ok(())
    }
}

#[test]
fn requires_explicit_renewal_and_checks_the_new_bound_actor_instead_of_the_original_credential() {
    run(async {
        let f = fixture().await;
        f.prepare().await;
        let id = &f.original.credential.id;
        let next = f.credentials.rotate(id, Expiry::default()).await.unwrap();
        assert_refused(f.authorized().await);
        f.runtime.release_execution(&f.run_id);
        let authority = Renewal::by(vec![actor_of("alice", &next)]);
        let operation = async || {
            f.prepare().await;
            f.authorized().await.unwrap();
            f.credentials.revoke(&next.credential.id).await.unwrap();
            assert_refused(f.authorized().await);
            f.runtime.release_execution(&f.run_id);
            f.orchestrator.get_state(&f.run_id).await
        };
        let renewed =
            f.runtime
                .with_resume_authority(&f.run_id, Some(authority.clone()), Box::new(|| Box::pin(operation())));
        renewed.await.unwrap();
        assert_eq!(authority.authorized.get(), 2);
    });
}

#[test]
fn cannot_replace_the_copied_bound_actor_by_changing_the_external_renewal_authority() {
    run(async {
        let f = fixture().await;
        let id = &f.original.credential.id;
        let next = f.credentials.rotate(id, Expiry::default()).await.unwrap();
        let unrelated = f.credentials.issue(preset("bob", PresetName::Owner)).await.unwrap();
        let spare = f.credentials.issue(grants()).await.unwrap();
        let authority = Renewal::by(vec![
            actor_of("alice", &next),
            actor_of("bob", &unrelated),
            actor_of("alice", &spare),
        ]);
        let operation = async || {
            f.prepare().await;
            authority.which.set(1);
            f.authorized().await.unwrap();
            f.take_away(&next.credential.id, Permission::InputsAnswer);
            authority.which.set(2);
            assert!(!f.aborted());
            assert_refused(f.authorized().await);
            f.runtime.release_execution(&f.run_id);
            f.orchestrator.get_state(&f.run_id).await
        };
        let renewed =
            f.runtime
                .with_resume_authority(&f.run_id, Some(authority.clone()), Box::new(|| Box::pin(operation())));
        renewed.await.unwrap();
    });
}

#[test]
fn never_treats_an_actorless_legacy_execution_as_revision_authority() {
    run(async {
        let f = fixture().await;
        let start = StartRunOptions {
            workflow_id: Some("visible".to_owned()),
            ..StartRunOptions::default()
        };
        let legacy = f.orchestrator.start_run(start, None).await.unwrap();
        f.ownership.record(&legacy, "alice").unwrap();
        f.runtime.prepare_execution(&legacy).await.unwrap();
        assert_refused(f.runtime.authorize_execution(&legacy).await);
    });
}

#[test]
fn keeps_the_retained_actor_private_from_synchronous_operation_checks() {
    run(async {
        let mut actor = MutationActor {
            principal_id: "alice".to_owned(),
            credential_id: Some("credential".to_owned()),
            via: None,
        };
        let authority = LiveExecutionAuthorities::new(|_, _| Ok(true), Some(60_000.0)).unwrap();
        let asked = Cell::new(false);
        let allow = |_: &MutationActor| {
            asked.set(true);
            true
        };
        assert!(!authority.allows_current("missing", allow));
        assert!(!asked.get());
        authority.bind("run", &actor).unwrap();
        // A check borrows the actor, so it cannot change it.
        actor.principal_id = "bob".to_owned();
        assert!(authority.allows_current("run", |current| current.principal_id == "alice"));
        assert!(authority.allows_current("run", |current| current.principal_id == "alice"));
        assert_ne!(actor.principal_id, "alice");
        authority.close();
        assert!(!authority.allows_current("run", allow));
        assert!(!asked.get());
    });
}
