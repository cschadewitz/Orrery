//! From packages/engine/test/checkpoint-admission.test.ts (#357 phase 2): checkpoint attempts through
//! retry-safe admission. A replayed key returns the same attempt and starts nothing; a refused recovery
//! publishes no claim; the attempt keeps its source's sensitivity and runs under the bounded
//! first-attachment policy.

#[path = "support/checkpoint.rs"]
mod checkpoint;

use std::rc::Rc;

use async_trait::async_trait;
use checkpoint::{Interrupt, Runs, fails, object, reuse};
use orrery_admission::admission_execution::{
    AdmissionExecutionBinding, AdmissionExecutionBindingActor, AdmissionExecutionBindingKind, AdmissionExecutionPolicy,
    AdmissionExecutionRuntime, Identity, complete_admission_execution_policy, read_admission_execution_status,
};
use orrery_admission::admission_retry::RegisteredRetryClaims;
use orrery_admission::checkpoint_admission::{
    CheckpointAdmissionAuthority, CheckpointAdmissionCommand, CheckpointAdmissionResult, CheckpointAdmissionService,
};
use orrery_admission::configuration_generation::{ConfigurationGenerations, GenerationAssets, GenerationOptions};
use orrery_base::{ErrorCode, Json, OrreryError, Result, json};
use orrery_core::config::parse_orrery_config;
use orrery_core::workflow::parse_workflow;
use orrery_js::json::stringify;
use orrery_model::admission_retry::{AdmissionRetryFaults, RetryOptions, RetryResult};
use orrery_model::submission::RunAdmissionVerifier;
use orrery_model::{MutationActor, OrreryEventType, RunState, RunStatus, WorkflowDefinition};
use orrery_run::orchestrator::{Orchestrator, StartRunOptions};
use orrery_store::{FileExecutionStore, FileRetryClaimStore, RetryClaimStoreOptions, Stores, memory_stores};
use orrery_testkit::{TempWorkspace, local};
use pretty_assertions::assert_eq;

fn definition() -> WorkflowDefinition {
    let text = r#"
id: flow
name: Flow
version: "1"
inputSchema:
  unknown: allow
  fields:
    token: { type: string, sensitive: true }
start: s
nodes:
  s: { type: start }
  a: { type: set, vars: { reached: a } }
  b: { type: "custom:once" }
  e: { type: end, outcome: success }
edges: [{ from: s, to: a }, { from: a, to: b }, { from: b, to: e }]
"#;
    parse_workflow(text, "<inline>").unwrap()
}

/// A caller, and the durable record of which runs are theirs.
struct Authority {
    actor: MutationActor,
    stores: Rc<Stores>,
}

fn authority(runs: &Runs, principal: &str, credential: Option<&str>) -> Rc<Authority> {
    Rc::new(Authority {
        actor: MutationActor {
            principal_id: principal.to_owned(),
            credential_id: credential.map(str::to_owned),
            via: None,
        },
        stores: runs.stores().clone(),
    })
}

#[async_trait(?Send)]
impl CheckpointAdmissionAuthority for Authority {
    fn workspace_id(&self) -> &str {
        "workspace-test"
    }
    fn actor(&self) -> &MutationActor {
        &self.actor
    }
    async fn authorize(&self, _: &CheckpointAdmissionCommand) -> Result<()> {
        Ok(())
    }
    async fn on_run_admitted(&self, run_id: &str) -> Result<()> {
        let key = format!("owner:{run_id}");
        if self.stores.execution.get_generation(&key).await?.is_none() {
            let owner = json!({ "principalId": "owner" });
            self.stores.execution.put_generation(&key, owner).await?;
        }
        Ok(())
    }
    fn verifier(&self) -> Option<&dyn RunAdmissionVerifier> {
        Some(self)
    }
}

#[async_trait(?Send)]
impl RunAdmissionVerifier for Authority {
    async fn verify_run_admitted(&self, run_id: &str) -> Result<()> {
        let owner = self.stores.execution.get_generation(&format!("owner:{run_id}")).await?;
        let unowned = || OrreryError::new(ErrorCode::RunState, "ownership unavailable");
        owner.map(drop).ok_or_else(unowned)
    }
}

#[async_trait(?Send)]
impl AdmissionExecutionRuntime for Authority {
    async fn authorize(&self, policy: &AdmissionExecutionPolicy) -> Result<()> {
        self.verify_run_admitted(&policy.binding.run_id).await
    }
}

type Started = RetryResult<CheckpointAdmissionResult>;

struct Fixture {
    runs: Rc<Runs>,
    service: CheckpointAdmissionService,
    owner: Rc<Authority>,
    source: RunState,
    _dir: TempWorkspace,
}

async fn fixture() -> Fixture {
    let dir = TempWorkspace::new();
    let runs = Runs::new(memory_stores(None), [definition()], fails(1));
    let stores = runs.stores();
    let admission: Rc<dyn Orchestrator> = runs.clone();
    let options = GenerationOptions {
        store: Rc::new(stores.execution.clone()),
        workflows: stores.workflows.clone(),
        load_assets: Rc::new(|_| {
            let assets = GenerationAssets {
                workflows: vec![definition()],
                ..GenerationAssets::default()
            };
            Box::pin(async { Ok(assets) })
        }),
        admission: Rc::new(Rc::downgrade(&admission)),
        validate_custom_node: None,
        node_types: None,
        restore_plugin_executors: None,
    };
    let config = json!({ "agents": [], "program": { "workflow": "flow", "itemWorkflow": "flow" } });
    let config = parse_orrery_config(&config).unwrap();
    let generations = ConfigurationGenerations::boot(options, &config, "t", None)
        .await
        .unwrap();
    runs.generations.replace(Some(Rc::new(generations)));
    let owner = authority(&runs, "owner", Some("credential-test"));
    runs.admission_execution.replace(Some(owner.clone()));

    let store_dir = dir.path().to_str().unwrap().to_owned();
    let claims = FileRetryClaimStore::new(RetryClaimStoreOptions {
        execution: Rc::new(FileExecutionStore::new(&store_dir)),
        store_dir,
        faults: Rc::new(AdmissionRetryFaults),
        limits: None,
        lock_timeout_ms: None,
    });
    let claims = RegisteredRetryClaims::new(Rc::new(claims.unwrap()), Rc::new(AdmissionRetryFaults));
    let service = CheckpointAdmissionService::new(runs.clone(), Rc::new(claims)).unwrap();
    let source = StartRunOptions {
        workflow_id: Some("flow".to_owned()),
        vars: Some(object(json!({ "token": "secret-token-1" }))),
        actor: Some(owner.actor.clone()),
        ..StartRunOptions::default()
    };
    let source = runs.start_and_run(source).await;
    assert_eq!(source.run.status, RunStatus::Failed);
    Fixture {
        runs,
        service,
        owner,
        source,
        _dir: dir,
    }
}

fn of(run_id: &str) -> CheckpointAdmissionCommand {
    CheckpointAdmissionCommand {
        run_id: run_id.to_owned(),
        checkpoint: None,
    }
}

impl Fixture {
    async fn start_as(&self, run_id: &str, key: Option<&str>, authority: &Rc<Authority>) -> Result<Started> {
        let retry = RetryOptions {
            idempotency_key: key.map(str::to_owned),
        };
        self.service.start_attempt(&of(run_id), retry, authority.clone()).await
    }

    /// Start an attempt of the source under this key.
    async fn start(&self, key: &str) -> Result<Started> {
        self.start_as(&self.source.run.id, Some(key), &self.owner).await
    }

    async fn reconcile(&self, operation_id: &str) -> Started {
        self.service.reconcile(operation_id, self.owner.clone()).await.unwrap()
    }

    async fn attempts(&self) -> Vec<String> {
        self.runs.attempts(&self.source.run.id).await
    }

    async fn last_seq(&self, run_id: &str) -> Option<i64> {
        self.runs.stores().events.last_seq(run_id).await.unwrap()
    }

    /// `startAttempt` that is stopped at `at`, and the run it had reserved.
    async fn interrupted(&self, at: Interrupt) -> (Started, String) {
        self.runs.interrupt.set(Some(at));
        let first = self.start("k1").await.unwrap();
        assert_eq!(self.runs.interrupt.get(), None);
        let Some(CheckpointAdmissionResult::RecoverableFailure {
            run_id: Some(run_id), ..
        }) = first.result()
        else {
            panic!("not a recoverable failure: {first:?}");
        };
        let reserved = run_id.clone();
        (first, reserved)
    }
}

fn accepted(started: &Started) -> &str {
    match started.result() {
        Some(CheckpointAdmissionResult::Accepted { run_id, .. }) => run_id,
        _ => panic!("not accepted: {started:?}"),
    }
}

fn is_recoverable_failure(started: &Started) -> bool {
    let result = started.result();
    matches!(result, Some(CheckpointAdmissionResult::RecoverableFailure { .. }))
}

fn replayed(first: &Started) -> Started {
    RetryResult::Resolved {
        operation_id: first.operation_id().to_owned(),
        replayed: true,
        result: first.result().unwrap().clone(),
    }
}

#[track_caller]
fn refused<T: std::fmt::Debug>(answer: Result<T>, code: ErrorCode) -> OrreryError {
    let error = answer.unwrap_err();
    assert_eq!(*error.code(), code, "{}", error.message());
    error
}

/// Refused as `RUN_STATE`, because of this attempt.
#[track_caller]
fn refused_by<T: std::fmt::Debug>(answer: Result<T>, attempt: &str) {
    let error = refused(answer, ErrorCode::RunState);
    assert_eq!(error.detail("attemptRunId"), Some(&json!(attempt)));
}

fn blockers(error: &OrreryError) -> &[Json] {
    error
        .detail("blockers")
        .and_then(|blockers| blockers.as_array())
        .unwrap()
}

#[test]
fn admits_one_attempt_per_key_pinned_and_protected_like_its_source_and_drives_it_once() {
    local(async {
        let f = fixture().await;
        let first = f.start("k1").await.unwrap();
        let attempt_id = accepted(&first).to_owned();
        let source_id = &f.source.run.id;
        assert!(matches!(
            first.result(),
            Some(CheckpointAdmissionResult::Accepted { source_run_id, .. }) if source_run_id == source_id
        ));

        // Created, not driven; the same key returns the same attempt and creates nothing.
        let created = f.runs.get_state(&attempt_id).await.unwrap();
        assert_eq!(created.run.status, RunStatus::Created);
        let events = &f.runs.stores().events;
        let runs = events.list_runs().await.unwrap().len();
        assert_eq!(f.start("k1").await.unwrap(), replayed(&first));
        assert_eq!(events.list_runs().await.unwrap().len(), runs);
        // The same key for a different intent is a conflict, not a second attempt.
        let other = CheckpointAdmissionCommand {
            checkpoint: Some("s".to_owned()),
            ..of(source_id)
        };
        let other = f
            .service
            .start_attempt(&other, RetryOptions::keyed("k1"), f.owner.clone());
        refused(other.await, ErrorCode::RetryConflict);
        // A new key while this attempt has not finished is refused: attempts share the workspace.
        refused(f.start("k2").await, ErrorCode::RunState);
        assert_eq!(f.attempts().await, [attempt_id.as_str()]);

        // Pinned to the source's generation and workflow, and its sensitive input stays private.
        let recorded = created.run.provenance.unwrap();
        let source = f.source.run.provenance.as_ref().unwrap();
        assert_eq!(recorded.config_generation, source.config_generation);
        assert_eq!(recorded.workflow, source.workflow);
        let log = stringify(&f.runs.events(&attempt_id).await);
        assert!(!log.contains("secret-token-1"));
        let inputs = f
            .runs
            .stores()
            .execution
            .get_inputs(&attempt_id)
            .await
            .unwrap()
            .unwrap();
        assert!(inputs.sensitive_names.contains(&"token".to_owned()));
        assert_eq!(inputs.vars["token"], json!("secret-token-1"));

        let done = f.runs.run(&attempt_id).await.unwrap();
        assert_eq!(done.run.status, RunStatus::Completed, "{:?}", done.run.error);
        assert_eq!(reuse(&done), [("s", true), ("a", true), ("b", false), ("e", false)]);
        let log = f.runs.events(&attempt_id).await;
        let starts = log
            .iter()
            .filter(|event| event.event_type() == OrreryEventType::RunStarted);
        assert_eq!(starts.count(), 1);
        // A replay after it ran still returns it and starts nothing.
        assert_eq!(f.start("k1").await.unwrap(), replayed(&first));
    });
}

#[test]
fn refuses_before_any_claim_when_the_run_cannot_be_recovered() {
    local(async {
        let f = fixture().await;
        let attempt = f.start_as(&f.source.run.id, None, &f.owner).await.unwrap();
        let done = f.runs.run(accepted(&attempt)).await.unwrap();
        assert_eq!(done.run.status, RunStatus::Completed);
        // A completed run has nothing to recover; another principal's run is not theirs to recover.
        let error = f.start_as(&done.run.id, Some("done"), &f.owner).await;
        let error = refused(error, ErrorCode::RecoveryBlocked);
        assert!(blockers(&error).contains(&json!("not-failed")), "{error:?}");
        let other = authority(&f.runs, "someone-else", None);
        let error = f.start_as(&f.source.run.id, Some("other"), &other).await;
        let error = refused(error, ErrorCode::RecoveryBlocked);
        assert_eq!(blockers(&error), [json!("cross-principal")]);
        // Refused intents left no claim behind: the same keys work once the intent is valid.
        accepted(&f.start("other").await.unwrap());
    });
}

/// An admission interrupted between naming its attempt and creating it (#357 review).
async fn interrupted() -> (Fixture, Started, String) {
    let f = fixture().await;
    let (first, reserved) = f.interrupted(Interrupt::Start).await;
    assert_eq!(f.last_seq(&reserved).await, None);
    assert_eq!(f.attempts().await, [reserved.as_str()]);
    // The pending reservation keeps the workspace: a second key cannot start another attempt.
    refused_by(f.start("k2").await, &reserved);
    (f, first, reserved)
}

#[test]
fn keeps_an_interrupted_reservation_exclusive_until_its_own_admission_is_reconciled() {
    local(async {
        let (f, first, reserved) = interrupted().await;
        let reconciled = f.reconcile(first.operation_id()).await;
        assert_eq!(accepted(&reconciled), reserved);
        let created = f.runs.get_state(&reserved).await.unwrap();
        assert_eq!(created.run.checkpoint.unwrap().run_id, f.source.run.id);
        assert_eq!(f.attempts().await, [reserved.as_str()]);
        // Still the only attempt while it has not finished.
        refused_by(f.start("k3").await, &reserved);
        let done = f.runs.run(&reserved).await.unwrap();
        assert_eq!(done.run.status, RunStatus::Completed);
    });
}

#[test]
fn lets_a_retired_reservation_go_its_admission_can_never_create_it_and_another_key_may_start() {
    local(async {
        let (f, first, reserved) = interrupted().await;
        let source_id = &f.source.run.id;
        let retire = async |attempt: &str| f.runs.retire_checkpoint_reservation(source_id, attempt).await;
        retire(&reserved).await.unwrap();
        assert!(is_recoverable_failure(&f.reconcile(first.operation_id()).await));
        assert_eq!(f.last_seq(&reserved).await, None);

        // The second key's claim was bound when it was refused; replaying it now admits it.
        let second = f.start("k2").await.unwrap();
        let second = accepted(&second).to_owned();
        assert_eq!(f.attempts().await, [reserved.clone(), second.clone()]);
        // Reconciling the retired admission again still creates nothing.
        assert!(is_recoverable_failure(&f.reconcile(first.operation_id()).await));
        assert_eq!(f.last_seq(&reserved).await, None);
        // Only the latest reservation, and only one that was never created, may be retired.
        refused(retire(&reserved).await, ErrorCode::RunState);
        refused(retire(&second).await, ErrorCode::RunState);
    });
}

#[test]
fn finishes_a_policy_publish_interrupted_after_the_attempt_was_created_and_only_one_it_reserved() {
    local(async {
        let f = fixture().await;
        // Interrupted after run.created and before the policy: the attempt exists, unattachable.
        let (first, attempt_id) = f.interrupted(Interrupt::Answer).await;
        assert_eq!(f.last_seq(&attempt_id).await, Some(0));
        let stores = f.runs.stores();
        let status = read_admission_execution_status(stores, &attempt_id).await;
        assert_eq!(status.state(), "unknown");
        refused(f.runs.run(&attempt_id).await, ErrorCode::RunState);

        // Reconciling finishes the publish this admission reserved before creating the run.
        let reconciled = f.reconcile(first.operation_id()).await;
        assert_eq!(accepted(&reconciled), attempt_id);
        assert_eq!(f.start("k1").await.unwrap(), replayed(&reconciled));
        let done = f.runs.run(&attempt_id).await.unwrap();
        assert_eq!(done.run.status, RunStatus::Completed, "{:?}", done.run.error);

        // Without a reservation written before the run existed, nothing publishes a policy.
        let recorded = f.source.run.provenance.as_ref().unwrap();
        let unreserved = AdmissionExecutionBinding {
            kind: AdmissionExecutionBindingKind::Direct,
            admission_id: "direct-unreserved".to_owned(),
            run_id: f.source.run.id.clone(),
            workspace_id: "workspace-test".to_owned(),
            actor: AdmissionExecutionBindingActor {
                principal_id: "owner".to_owned(),
                credential_id: Some("credential-test".to_owned()),
            },
            generation_id: recorded.config_generation.clone(),
            workflow: Identity {
                id: recorded.workflow.id.clone(),
                version: recorded.workflow.version.clone(),
                revision: recorded.workflow.revision.clone(),
            },
            request_id: None,
            work_item_id: None,
            origin: None,
            coordinator: None,
            collaboration: None,
            git_ref: None,
            git_ref_object: None,
        };
        let published = complete_admission_execution_policy(stores, &unreserved).await;
        refused(published, ErrorCode::RunState);
    });
}

#[test]
fn refuses_to_retire_a_reservation_whose_creation_may_have_begun() {
    local(async {
        let f = fixture().await;
        // Interrupted after the private inputs were written and before run.created.
        let (_, reserved) = f.interrupted(Interrupt::Append).await;
        assert_eq!(f.last_seq(&reserved).await, None);
        let inputs = f.runs.stores().execution.get_inputs(&reserved).await.unwrap();
        assert!(inputs.is_some());
        let retired = f.runs.retire_checkpoint_reservation(&f.source.run.id, &reserved).await;
        refused_by(retired, &reserved);
        // Still exclusive: no second key may take the workspace.
        refused_by(f.start("k2").await, &reserved);
    });
}
