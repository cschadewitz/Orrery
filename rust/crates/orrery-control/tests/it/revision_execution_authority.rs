//! From packages/daemon/test/revision-execution-authority.test.ts: protected revision delivery uses
//! the actual attached actor and its current grants.

use std::cell::Cell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::credentials::{Expiry, IssueOptions, Issued};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{Permission, PresetName, RunScope};
use orrery_base::clock::FakeClock;
use orrery_base::{Json, Result, json};
use orrery_control::execution_runtime::DaemonExecutionRuntime;
use orrery_control::live_input_authority::LiveExecutionAuthorities;
use orrery_model::MutationActor;
use orrery_run::live_input::{ExecutionResumeAuthority, ExecutionResumeOrigin, LiveExecution};
use orrery_run::orchestrator::{Orchestrator, StartRunOptions};
use orrery_store::memory_stores;
use orrery_testkit::{assert_includes, local};
use pretty_assertions::assert_eq;

use crate::support::people::{People, Resumer, actor, actor_of, granted, preset, scope};
use crate::support::refusal;
use crate::support::runs::{Runs, options, request, workflow};
use crate::support::runtime::runtime_in;

const REQUIRED: [Permission; 4] = [
    Permission::RunsStart,
    Permission::RunsRead,
    Permission::RunsControl,
    Permission::InputsAnswer,
];

struct Fixture {
    clock: FakeClock,
    people: People,
    original: Issued,
    actor: MutationActor,
    grants: IssueOptions,
    orchestrator: Rc<Runs>,
    runtime: Rc<DaemonExecutionRuntime>,
    run: String,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.runtime.close();
    }
}

fn alice() -> IssueOptions {
    granted("alice", &REQUIRED, scope("visible", RunScope::Owned))
}

fn without(missing: Permission) -> Vec<Permission> {
    REQUIRED.into_iter().filter(|grant| *grant != missing).collect()
}

async fn fixture(grants: IssueOptions) -> Fixture {
    fixture_of(grants, false).await
}

async fn fixture_of(grants: IssueOptions, as_request: bool) -> Fixture {
    let clock = FakeClock::new();
    let people = People::at(Rc::new(clock.clone()));
    let original = people.issue(grants.clone()).await;
    let actor = actor_of(&original);
    let workflows = ["visible", "private-child"].map(|id| {
        workflow(&format!(
            "
id: {id}
name: Revision authority fixture
start: end
nodes: {{end: {{type: end}}}}
edges: []
"
        ))
    });
    let stores = memory_stores(None);
    let orchestrator = Runs::new(options(stores.clone(), workflows));
    let runtime = runtime_in("workspace", "revision-boot", orchestrator.clone(), &people);
    if as_request {
        stores.requests.put(request("request")).await.unwrap();
    }
    let start = StartRunOptions {
        workflow_id: Some("visible".to_owned()),
        actor: Some(actor.clone()),
        request_id: as_request.then(|| "request".to_owned()),
        request_admission_id: as_request.then(|| "admission".to_owned()),
        ..StartRunOptions::default()
    };
    let run = orchestrator.start_run(start, None).await.unwrap();
    people.own(&run, "alice").await;
    Fixture {
        clock,
        people,
        original,
        actor,
        grants,
        orchestrator,
        runtime,
        run,
    }
}

impl Fixture {
    async fn prepare(&self) {
        self.runtime.prepare_execution(&self.run).await.unwrap();
    }

    async fn authorized(&self, run_id: &str) {
        self.runtime.authorize_execution(run_id).await.unwrap();
    }

    async fn refused(&self, run_id: &str) {
        assert_refused(self.runtime.authorize_execution(run_id).await);
    }

    fn aborted(&self) -> bool {
        self.runtime.execution_signal(&self.run).aborted()
    }

    fn credential(&self) -> &str {
        &self.original.credential.id
    }

    async fn child(&self, parent: &str, step: &str, actor: Option<MutationActor>) -> String {
        let start = StartRunOptions {
            workflow_id: Some("private-child".to_owned()),
            parent_run_id: Some(parent.to_owned()),
            parent_step_run_id: Some(step.to_owned()),
            actor,
            ..StartRunOptions::default()
        };
        self.orchestrator.start_run(start, None).await.unwrap()
    }
}

#[track_caller]
fn assert_refused(result: Result<()>) {
    let refused = refusal(result);
    assert_eq!(refused.code, "RUN_STATE");
    assert_includes(&refused.details, json!({ "executionResumeRequired": true }));
}

async fn forget(ownership: &OwnershipStore, run_id: &str, principal: &str) {
    ownership.forget(run_id, principal).unwrap();
    ownership.settle().await;
}

fn names(permissions: impl IntoIterator<Item = Permission>) -> Json {
    orrery_js::json::to_value(&permissions.into_iter().collect::<Vec<_>>())
}

#[test]
fn requires_a_currently_attached_binding_and_never_borrows_an_owner_credential() {
    local(async {
        let f = fixture(alice()).await;
        f.people.issue(preset("owner", PresetName::Owner)).await;
        f.refused(&f.run).await;
        f.refused("unknown").await;
        f.prepare().await;
        f.authorized(&f.run).await;
        f.runtime.release_execution(&f.run);
        f.refused(&f.run).await;
        f.prepare().await;
        f.runtime.close();
        f.refused(&f.run).await;
    });
}

#[test]
fn uses_the_sealed_root_actor_root_scope_and_root_ownership_for_descendants() {
    local(async {
        let f = fixture(alice()).await;
        let other = f.people.issue(preset("bob", PresetName::Owner)).await;
        let child = f.child(&f.run, "spawn", Some(actor_of(&other))).await;
        let grandchild = f.child(&child, "spawn-again", None).await;
        assert_eq!(f.people.ownership.owner(&grandchild).unwrap(), None);
        f.runtime.prepare_execution(&grandchild).await.unwrap();
        f.people.revoke(&other).await;
        f.authorized(&grandchild).await;
        f.people.revoke(&f.original).await;
        f.refused(&grandchild).await;
    });
}

#[test]
fn rejects_changed_attached_authority_without_renewal() {
    local(async {
        for change in ["revoked", "expired", "rotated"] {
            let f = fixture(IssueOptions {
                ttl_ms: Some(1000),
                ..alice()
            })
            .await;
            f.prepare().await;
            f.authorized(&f.run).await;
            match change {
                "revoked" => f.people.revoke(&f.original).await,
                "rotated" => drop(f.people.rotate(&f.original).await),
                _ => f.clock.advance(1001),
            }
            f.people.issue(preset("alice", PresetName::Owner)).await;
            f.refused(&f.run).await;
            assert!(f.aborted(), "{change}");
            f.runtime.release_execution(&f.run);
            assert_refused(f.runtime.prepare_execution(&f.run).await);
            f.refused(&f.run).await;
        }
    });
}

#[test]
fn refuses_missing_or_different_current_root_ownership_even_for_unrestricted_credentials() {
    local(async {
        for change in ["missing", "different"] {
            let f = fixture(granted("alice", &REQUIRED, scope("*", RunScope::All))).await;
            f.prepare().await;
            let ownership = &f.people.ownership;
            forget(ownership, &f.run, "alice").await;
            if change == "different" {
                f.people.own(&f.run, "bob").await;
            }
            f.refused(&f.run).await;
            if change == "different" {
                forget(ownership, &f.run, "bob").await;
            }
            f.people.own(&f.run, "alice").await;
            // Restoring ownership cannot revive the old, already-invalidated attachment.
            f.refused(&f.run).await;
        }
    });
}

#[test]
fn requires_each_revision_grant_without_changing_legacy_execution_grants() {
    local(async {
        for missing in [Permission::RunsRead, Permission::RunsControl, Permission::InputsAnswer] {
            let f = fixture(granted("alice", &without(missing), scope("visible", RunScope::Owned))).await;
            f.prepare().await;
            assert!(!f.aborted());
            f.refused(&f.run).await;
            assert!(!f.aborted());
        }
    });
}

#[test]
fn rechecks_every_current_grant_on_every_revision_boundary() {
    local(async {
        let granted_now = || REQUIRED.into_iter().chain([Permission::PlanWrite]);
        for missing in granted_now() {
            let permissions: Vec<_> = granted_now().collect();
            let f = fixture_of(granted("alice", &permissions, scope("*", RunScope::All)), true).await;
            f.prepare().await;
            f.authorized(&f.run).await;
            let left = names(granted_now().filter(|grant| *grant != missing));
            f.people.amend(f.credential(), json!({ "permissions": left }));
            f.refused(&f.run).await;
        }
    });
}

#[test]
fn rechecks_the_current_credential_scope_and_principal_before_revision_content_is_accessed() {
    local(async {
        for change in [
            json!({ "scope": { "workflows": ["other"], "runs": "owned" } }),
            json!({ "principal": "bob" }),
        ] {
            let f = fixture(alice()).await;
            f.prepare().await;
            f.authorized(&f.run).await;
            f.people.amend(f.credential(), change);
            f.refused(&f.run).await;
        }
    });
}

#[test]
fn requires_explicit_renewal_and_checks_the_new_bound_actor_instead_of_the_original_credential() {
    local(async {
        let f = fixture(alice()).await;
        f.prepare().await;
        let next = f.people.rotate(&f.original).await;
        f.refused(&f.run).await;
        f.runtime.release_execution(&f.run);
        let authority = Resumer::new(actor_of(&next));
        let attached = async || {
            f.prepare().await;
            f.authorized(&f.run).await;
            f.people.revoke(&next).await;
            f.refused(&f.run).await;
            f.runtime.release_execution(&f.run);
            f.orchestrator.get_state(&f.run).await
        };
        let renewed =
            f.runtime
                .with_resume_authority(&f.run, Some(authority.clone()), Box::new(|| Box::pin(attached())));
        renewed.await.unwrap();
        assert_eq!(authority.authorize.count(), 2);
    });
}

/// An authority whose owner says another actor at every change.
struct Shifting {
    actors: Vec<MutationActor>,
    now: Cell<usize>,
}

#[async_trait(?Send)]
impl ExecutionResumeAuthority for Shifting {
    fn actor(&self) -> &MutationActor {
        &self.actors[self.now.get()]
    }
    async fn authorize(&self, _: &ExecutionResumeOrigin) -> Result<()> {
        Ok(())
    }
}

#[test]
fn cannot_replace_the_copied_bound_actor_by_mutating_the_external_renewal_authority() {
    local(async {
        let f = fixture(alice()).await;
        let credentials = &f.people.credentials;
        let next = credentials.rotate(f.credential(), Expiry::default()).await.unwrap();
        let unrelated = f.people.issue(preset("bob", PresetName::Owner)).await;
        let spare = f.people.issue(f.grants.clone()).await;
        let authority = Rc::new(Shifting {
            actors: [&next, &unrelated, &spare].map(actor_of).to_vec(),
            now: Cell::new(0),
        });
        let attached = async || {
            f.prepare().await;
            authority.now.set(1);
            f.authorized(&f.run).await;
            let left = names(without(Permission::InputsAnswer));
            f.people.amend(&next.credential.id, json!({ "permissions": left }));
            authority.now.set(2);
            assert!(!f.aborted());
            f.refused(&f.run).await;
            f.runtime.release_execution(&f.run);
            f.orchestrator.get_state(&f.run).await
        };
        let renewed =
            f.runtime
                .with_resume_authority(&f.run, Some(authority.clone()), Box::new(|| Box::pin(attached())));
        renewed.await.unwrap();
        assert_eq!(authority.now.get(), 2);
    });
}

#[test]
fn never_treats_an_actorless_legacy_execution_as_revision_authority() {
    local(async {
        let f = fixture(alice()).await;
        let legacy = f.orchestrator.start("visible", None).await.unwrap();
        f.people.own(&legacy, "alice").await;
        f.runtime.prepare_execution(&legacy).await.unwrap();
        f.refused(&legacy).await;
        assert_eq!(f.actor.principal_id, "alice");
    });
}

#[test]
fn keeps_the_retained_actor_private_from_synchronous_operation_checks() {
    local(async {
        let mut given = actor("alice", "credential");
        let authority = LiveExecutionAuthorities::new(|_, _| Ok(true), Some(60_000.0)).unwrap();
        let allowed = Cell::new(0);
        let allow = |_: &MutationActor| {
            allowed.set(allowed.get() + 1);
            true
        };
        assert!(!authority.allows_current("missing", allow));
        assert_eq!(allowed.get(), 0);
        authority.bind("run", &given).unwrap();
        given.principal_id = "bob".to_owned();
        assert!(authority.allows_current("run", |current| {
            assert_eq!(current.principal_id, "alice");
            // A check only borrows the actor: what it changes is its own copy.
            let mut copy = current.clone();
            copy.principal_id = "changed".to_owned();
            copy != given
        }));
        assert!(authority.allows_current("run", |current| current.principal_id == "alice"));
        authority.close();
        assert!(!authority.allows_current("run", allow));
        assert_eq!(allowed.get(), 0);
    });
}
