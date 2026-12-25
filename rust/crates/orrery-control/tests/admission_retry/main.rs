//! From packages/daemon/test/admission-retry.test.ts, and what the wire suites check of the receipts:
//! the authority of a direct admission, the scope a client expects, when execution attaches to an
//! admitted run, and the receipts by their kind.
#![cfg(unix)]

mod admission_dispatch_settlement;
mod admission_ownership_verification;
mod request_correlation;
mod request_submission;
mod support;

use std::cell::Cell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_admission::checkpoint_admission::CheckpointAdmissionCommand;
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{Grant, Permission};
use orrery_base::{ErrorCode, Json, OrreryError, Result, json};
use orrery_control::admission_retry::{
    AdmissionAuthorities, PrincipalAdmissionAuthority, check_admission_scope, never_attached, new_admission_fence,
};
use orrery_control::maintenance::{Maintenance, MaintenanceOptions};
use orrery_js::json::to_value;
use orrery_model::admission_retry::{RetryLookup, RetryOperationKind, RetryOptions, RetryResult};
use orrery_model::submission::{
    DirectAdmissionAuthority, DirectAdmissionCommand, SubmissionAuthority, SubmissionResult, SubmissionService as _,
};
use orrery_model::{MutationActor, RunStatus, SubmissionCommand};
use orrery_protocol::AdmissionExpectedScope;
use orrery_run::orchestrator::{Orchestrator as _, run_lease_resource};
use orrery_store::LeaseRequest;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use support::{Live, Scene, WORKFLOW, actor, authorizer, code, principal, run_of};

// ------------------------------------------------------------------ the authority

#[test]
fn direct_grants_check_current_workflow_and_associations_and_persist_exact_ownership() {
    local(async {
        let alice = Live::new(principal("alice", &[Permission::RunsStart]));
        alice.change(|alice| alice.scope.workflows = Grant::Only(vec!["program".into()]));
        let authority = PrincipalAdmissionAuthority {
            workspace_id: "w".into(),
            actor: MutationActor {
                credential_id: Some("first".into()),
                ..MutationActor::new("alice".into())
            },
            principal: alice.read(),
            authorizer: authorizer(OwnershipStore::in_memory()),
        };
        let program = DirectAdmissionCommand {
            workflow_id: "program".into(),
            ..DirectAdmissionCommand::default()
        };
        authority.authorize(&program).await.unwrap();
        let hidden = DirectAdmissionCommand {
            workflow_id: "hidden".into(),
            ..program.clone()
        };
        assert_eq!(code(authority.authorize(&hidden).await), "WORKFLOW_NOT_FOUND");
        let request = DirectAdmissionCommand {
            request_id: Some("req".into()),
            ..program.clone()
        };
        assert_eq!(code(authority.authorize(&request).await), "AUTH_FORBIDDEN");
        let work_item = DirectAdmissionCommand {
            work_item_id: Some("wi".into()),
            ..program.clone()
        };
        assert_eq!(code(authority.authorize(&work_item).await), "AUTH_FORBIDDEN");
        authority.on_run_admitted("run-one").await.unwrap();
        let owner = authority.authorizer.runs.ownership.owner("run-one").unwrap();
        assert_eq!(owner.as_deref(), Some("alice"));
        alice.change(|alice| alice.credential_id = Some("rotated".into()));
        authority.authorize(&program).await.unwrap();
        alice.permit(&[]);
        assert_eq!(code(authority.authorize(&program).await), "AUTH_FORBIDDEN");
        alice.change(|alice| alice.id = "bob".into());
        alice.permit(&[Permission::RunsStart]);
        assert_eq!(code(authority.on_run_admitted("run-one").await), "AUTH_FORBIDDEN");
    });
}

#[test]
fn refuses_a_run_that_another_principal_owns() {
    local(async {
        let ownership = OwnershipStore::in_memory();
        ownership.record("run-one", "bob").unwrap();
        let authority = PrincipalAdmissionAuthority {
            workspace_id: "w".into(),
            actor: MutationActor::new("alice".into()),
            principal: Live::new(principal("alice", &[Permission::RunsStart])).read(),
            authorizer: authorizer(ownership),
        };
        assert_eq!(code(authority.on_run_admitted("run-one").await), "AUTH_FORBIDDEN");
    });
}

// ------------------------------------------------------------------ the scope a client expects

struct Alice {
    current: Cell<bool>,
}

#[async_trait(?Send)]
impl AdmissionAuthorities for Alice {
    fn principal_id(&self) -> &str {
        "alice"
    }
    fn workspace_id(&self) -> &str {
        "workspace"
    }
    async fn check(&self) -> Result<()> {
        if self.current.get() {
            Ok(())
        } else {
            Err(OrreryError::plain("AUTH_INVALID"))
        }
    }
    async fn request(&self) -> Result<Rc<dyn SubmissionAuthority>> {
        panic!("not called")
    }
    async fn direct(&self) -> Result<Rc<dyn DirectAdmissionAuthority>> {
        panic!("not called")
    }
}

#[test]
fn checks_current_admission_scope_before_effects_without_binding_to_a_credential_or_daemon_instance() {
    local(async {
        let authorities = Alice {
            current: Cell::new(true),
        };
        let scope = |principal_id: &str, workspace_id: &str| AdmissionExpectedScope {
            principal_id: principal_id.into(),
            workspace_id: workspace_id.into(),
        };
        let own = scope("alice", "workspace");
        check_admission_scope(Some(&own), &authorities).await.unwrap();
        // Additive; existing clients remain compatible.
        check_admission_scope(None, &authorities).await.unwrap();
        for other in [scope("bob", "workspace"), scope("alice", "other")] {
            let refused = check_admission_scope(Some(&other), &authorities).await;
            assert_eq!(code(refused), "AUTH_FORBIDDEN");
        }
        authorities.current.set(false);
        let refused = check_admission_scope(Some(&own), &authorities).await;
        assert_eq!(refused.unwrap_err().message(), "AUTH_INVALID");
    });
}

// ------------------------------------------------------------------ when execution attaches

#[test]
fn automatic_admission_dispatch_only_attaches_a_never_started_unleased_run() {
    local(async {
        let f = Scene::new().await;
        f.live.permit_submissions();
        let command = SubmissionCommand::new("a".into(), "b".into());
        let admitted = f.requests.service.submit(command, f.submitter(), None).await.unwrap();
        let SubmissionResult::Accepted { run_id, .. } = admitted else {
            panic!("not accepted: {admitted:?}")
        };
        assert!(never_attached(&*f.orchestrator, &run_id).await.unwrap());
        let request = LeaseRequest {
            resource: run_lease_resource(&run_id),
            holder: "another".into(),
            ttl_ms: None,
            note: None,
        };
        let lease = f.stores.leases.acquire(request).await.unwrap();
        assert!(!never_attached(&*f.orchestrator, &run_id).await.unwrap());
        f.stores.leases.release(&lease).await.unwrap();
        assert!(never_attached(&*f.orchestrator, &run_id).await.unwrap());
        f.orchestrator.run(&run_id).await.unwrap();
        assert!(!never_attached(&*f.orchestrator, &run_id).await.unwrap());
        assert!(!never_attached(&*f.orchestrator, "run_unknown").await.unwrap());
    });
}

#[test]
fn drives_an_accepted_run_once_after_it_was_answered() {
    local(async {
        let f = Scene::new().await;
        let run_id = run_of(&f.admit().await);
        assert_eq!((f.executed.borrow().len(), f.effects.get()), (0, 0));
        f.idle().await;
        assert_eq!(*f.executed.borrow(), std::slice::from_ref(&run_id));
        assert_eq!(*f.failed.borrow(), Vec::<String>::new());
        let state = f.orchestrator.get_state(&run_id).await.unwrap();
        assert_eq!((f.effects.get(), state.run.status), (1, RunStatus::Paused));
        // The replay of an admission whose run was attached verifies it, and attaches nothing.
        let reads = f.claims.reads.get();
        let retry = RetryOptions::keyed("original");
        let command = Scene::command();
        let again = f.model.admit(&command, retry, f.authority.clone());
        let again = to_value(&again.await.unwrap());
        assert_eq!((&again["state"], &again["runId"]), (&json!("accepted"), &json!(run_id)));
        assert!(again["operationId"].is_string());
        f.idle().await;
        assert!(f.claims.reads.get() > reads);
        assert_eq!((f.executed.borrow().len(), f.effects.get()), (1, 1));
    });
}

// ------------------------------------------------------------------ receipts

fn found(lookup: RetryLookup<Json>) -> RetryResult<Json> {
    match lookup {
        RetryLookup::Found(receipt) => receipt,
        RetryLookup::Absent => panic!("nothing under the key"),
    }
}

/// The run of an accepted receipt.
fn accepted(receipt: &RetryResult<Json>) -> &str {
    let result = receipt.result().expect("a result");
    assert_eq!(result["state"], "accepted");
    result["runId"].as_str().unwrap()
}

fn open() -> Result<()> {
    Ok(())
}

#[test]
fn finds_a_receipt_by_its_key_or_id_and_drives_a_run_that_never_attached_when_reconciled() {
    local(async {
        let f = Scene::new().await;
        let own = f.authorities();
        assert_eq!(f.model.find("original", &own).await.unwrap(), RetryLookup::Absent);
        let admitted = f.admit_undriven().await;
        let run_id = run_of(&admitted);
        let receipt = found(f.model.find("original", &own).await.unwrap());
        assert_eq!(accepted(&receipt), run_id);
        assert_eq!(f.model.inspect(receipt.operation_id(), &own).await.unwrap(), receipt);
        f.idle().await;
        assert_eq!(*f.executed.borrow(), Vec::<String>::new());
        let reconciled = f.model.reconcile(receipt.operation_id(), &own, &open, None).await;
        assert_eq!(accepted(&reconciled.unwrap()), run_id);
        f.idle().await;
        assert_eq!(*f.executed.borrow(), [run_id]);
        assert_eq!(f.effects.get(), 1);
        // Grants are read again at every step.
        f.live.permit(&[]);
        assert_eq!(code(f.model.find("original", &own).await), "AUTH_FORBIDDEN");
        assert_eq!(
            code(f.model.inspect(receipt.operation_id(), &own).await),
            "AUTH_FORBIDDEN"
        );
    });
}

#[test]
fn a_fence_keeps_an_unused_key_from_admitting_and_answers_the_admission_of_a_used_one() {
    local(async {
        let f = Scene::new().await;
        let fenced = f.model.fence("original", WORKFLOW, &f.authorities()).await.unwrap();
        assert_eq!(found(fenced).result().unwrap()["state"], "fenced");
        let retry = RetryOptions::keyed("original");
        let command = Scene::command();
        let late = f.model.admit_retry(&command, retry, f.authority.clone());
        assert!(late.await.unwrap_err().is(ErrorCode::RetryConflict));
        assert_eq!(f.runs().await, 0);

        let f = Scene::new().await;
        let run_id = run_of(&f.admit_undriven().await);
        let won = f.model.fence("original", WORKFLOW, &f.authorities()).await.unwrap();
        assert_eq!(accepted(&found(won)), run_id);
        assert_eq!(f.runs().await, 1);
    });
}

#[test]
fn refuses_a_receipt_of_another_kind_and_attempts_that_are_not_configured() {
    local(async {
        let f = Scene::new().await;
        let own = f.authorities();
        let admitted = f.admit_undriven().await;
        let id = admitted.operation_id();
        let expected = Some(RetryOperationKind::RunRecover);
        let refused = f.model.reconcile(id, &own, &open, expected).await.unwrap_err();
        assert!(refused.is(ErrorCode::NotSupported));
        assert_eq!(refused.message(), "This admission is not a run.recover receipt");
        assert_eq!(refused.detail("operationId"), Some(&json!(id)));
        f.model.refuse_checkpoint_receipt(id, &own).await.unwrap();
        assert!(!f.model.supports_checkpoints());
        let command = CheckpointAdmissionCommand::new("run_1".into());
        let refused = f.model.recover(&command, RetryOptions::keyed("attempt"), &own).await;
        assert_eq!(refused.unwrap_err().message(), "Checkpoint attempts are not configured");
        f.idle().await;
        assert_eq!(*f.executed.borrow(), Vec::<String>::new());
    });
}

#[test]
fn reads_a_requests_receipt_with_the_callers_authority_to_submit_even_once_it_is_compacted() {
    local(async {
        let f = Scene::new().await;
        let own = f.authorities();
        let command = json!({ "title": "Task", "body": "Task", "workflowId": WORKFLOW });
        let claimed = f.claimed(RetryOperationKind::RequestSubmit, command).await;
        let inspect = async |id: &str| f.model.inspect(id, &own).await;
        assert_eq!(code(inspect(&claimed.operation_id).await), "AUTH_FORBIDDEN");
        f.live.permit_submissions();
        let unfinished = RetryResult::in_progress(&*claimed.operation_id);
        assert_eq!(inspect(&claimed.operation_id).await.unwrap(), unfinished);

        let command = SubmissionCommand::new("Task".into(), "Task".into());
        let retry = RetryOptions::keyed("submission");
        let submitted = f.requests.service.submit_retry(&command, retry, f.submitter());
        let submitted = to_value(&submitted.await.unwrap());
        let id = submitted["operationId"].as_str().unwrap();
        let receipt = inspect(id).await.unwrap();
        assert_eq!(receipt.result(), Some(&submitted["result"]));
        accepted(&receipt);
        f.memory.compact(id);
        let expired = inspect(id).await.unwrap_err();
        assert!(expired.is(ErrorCode::RetryExpired), "{expired:?}");
        assert_eq!(expired.detail("runId"), Some(&submitted["result"]["runId"]));
        assert_eq!(*f.requests.actors.borrow(), vec![actor(); 4]);
    });
}

#[test]
fn an_attempts_receipt_needs_the_source_runs_workflow_and_open_admission_to_be_reconciled() {
    local(async {
        let f = Scene::new().await;
        let own = f.authorities();
        let run_id = run_of(&f.admit_undriven().await);
        let model = f.with_checkpoints();
        assert!(model.supports_checkpoints());
        let claimed = f
            .claimed(RetryOperationKind::RunRecover, json!({ "runId": run_id }))
            .await;
        let id = claimed.operation_id.as_str();
        let refused = model.refuse_checkpoint_receipt(id, &own).await.unwrap_err();
        assert_eq!(
            refused.message(),
            "A checkpoint attempt's receipt is read and reconciled through admissions.get and admissions.reconcile"
        );
        assert!(refused.is(ErrorCode::NotSupported));
        let unfinished = RetryResult::in_progress(id);
        assert_eq!(model.inspect(id, &own).await.unwrap(), unfinished);
        let maintenance = |token: Option<&str>| {
            Maintenance::new(MaintenanceOptions {
                token: token.map(str::to_owned),
                ..MaintenanceOptions::default()
            })
        };
        let expected = Some(RetryOperationKind::RunRecover);
        let draining = new_admission_fence(Some(&maintenance(Some("updater"))));
        let closed = model.reconcile(id, &own, &draining, expected).await;
        assert_eq!(code(closed), "PROTOCOL_MESSAGE");
        let running = new_admission_fence(Some(&maintenance(None)));
        assert_eq!(model.reconcile(id, &own, &running, expected).await.unwrap(), unfinished);
        new_admission_fence(None)().unwrap();
        // An attempt is a new run of the source's workflow, so the caller must be allowed that one.
        f.live
            .change(|owner| owner.scope.workflows = Grant::Only(vec!["other".into()]));
        assert_eq!(code(model.inspect(id, &own).await), "WORKFLOW_NOT_FOUND");
        f.live.change(|owner| owner.scope.workflows = Grant::All);
        // This source has not failed: the refusal comes before anything is written.
        let command = CheckpointAdmissionCommand::new(run_id);
        let refused = model.recover(&command, RetryOptions::keyed("attempt"), &own).await;
        assert!(refused.is_err());
        assert_eq!(f.runs().await, 1);
        f.idle().await;
        assert_eq!(*f.executed.borrow(), Vec::<String>::new());
    });
}
