//! Real daemon adapters all reach the same first-attachment barrier. From
//! packages/daemon/test/admission-execution-routes.test.ts.

use std::cell::Cell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::credentials::{CredentialStore, Issued};
use orrery_auth::guard::AuthorizerOptions;
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::{Authorizer, EngineSource, Permission};
use orrery_base::{ErrorCode, OrreryError, Result};
use orrery_control::admission_retry::{
    AdmissionAuthorities, AdmissionRetryModel, AdmissionRetryOptions, PrincipalAdmissionAuthority,
};
use orrery_control::control::{ControlModel, ControlModelOptions};
use orrery_control::execution_runtime::{DaemonExecutionRuntime, ExecutionRuntimeOptions};
use orrery_model::admission_retry::{RetryOptions, RetryResult};
use orrery_model::submission::{
    DirectAdmissionAuthority, DirectAdmissionCommand, DirectAdmissionResult, SubmissionAuthority,
};
use orrery_model::{MutationActor, RunStatus};
use orrery_reads::ReadModel;
use orrery_run::orchestrator::{Orchestrator as _, StartRunOptions};
use orrery_testkit::{settle, until};

use super::support::run;
use super::workspace_app::{App, Setup, app, issue_for};

const WORKFLOW: &str = "\
id: workflow
name: Workflow
start: s
nodes: {s: {type: start}, e: {type: end}}
edges: [{from: s, to: e}]
";

struct Fixture {
    app: App,
    /// The orchestrator holds it as its live input, and it holds the orchestrator weakly.
    _runtime: Rc<DaemonExecutionRuntime>,
    credentials: Rc<CredentialStore>,
    issued: Issued,
    ownership: OwnershipStore,
    actor: MutationActor,
    authority: Rc<PrincipalAdmissionAuthority>,
    model: AdmissionRetryModel,
    /// How many runs the model drove, how many of them ended, and how many it said failed.
    executed: Rc<Cell<usize>>,
    completed: Rc<Cell<usize>>,
    failed: Rc<Cell<usize>>,
    control: ControlModel,
}

/// Of the one principal, for the one workflow.
struct Direct(Rc<PrincipalAdmissionAuthority>);

#[async_trait(?Send)]
impl AdmissionAuthorities for Direct {
    fn principal_id(&self) -> &str {
        &self.0.actor.principal_id
    }

    fn workspace_id(&self) -> &str {
        &self.0.workspace_id
    }

    async fn check(&self) -> Result<()> {
        self.0.authorize(&command()).await
    }

    async fn request(&self) -> Result<Rc<dyn SubmissionAuthority>> {
        Err(OrreryError::plain("not a Request"))
    }

    async fn direct(&self) -> Result<Rc<dyn DirectAdmissionAuthority>> {
        Ok(self.0.clone())
    }
}

fn command() -> DirectAdmissionCommand {
    DirectAdmissionCommand {
        workflow_id: "workflow".to_owned(),
        ..DirectAdmissionCommand::default()
    }
}

fn intent() -> RetryOptions {
    RetryOptions {
        idempotency_key: Some("intent".to_owned()),
    }
}

async fn fixture() -> Fixture {
    let app = app(&[WORKFLOW], Setup::default()).await;
    let credentials = Rc::new(CredentialStore::in_memory().unwrap());
    let issued = issue_for(&credentials, "alice", &[Permission::RunsStart], "workflow").await;
    let actor = MutationActor {
        principal_id: "alice".to_owned(),
        credential_id: Some(issued.credential.id.clone()),
        via: None,
    };
    let ownership = OwnershipStore::in_memory();
    let orchestrator = app.orchestrator.clone();
    let runtime = DaemonExecutionRuntime::new(ExecutionRuntimeOptions {
        instance_id: "fixture".to_owned(),
        workspace_id: Some("workspace".to_owned()),
        orchestrator: orchestrator.clone(),
        credentials: credentials.clone(),
        ownership: ownership.clone(),
        revalidate_ms: None,
    });
    let runtime = Rc::new(runtime.unwrap());
    orchestrator.live_input.set(Some(runtime.clone()));
    orchestrator.admission_execution.set(Some(runtime.clone()));
    let (current, id) = (credentials.clone(), issued.credential.id.clone());
    let authority = Rc::new(PrincipalAdmissionAuthority {
        workspace_id: "workspace".to_owned(),
        actor: actor.clone(),
        principal: Rc::new(move || {
            let principal = current.current(&id);
            Box::pin(async move { principal.map_err(|_| OrreryError::plain("credential revoked")) })
        }),
        authorizer: Authorizer::new(AuthorizerOptions::new(
            EngineSource::new(orchestrator.clone()),
            ownership.clone(),
        )),
    });
    let (executed, completed, failed): (Rc<Cell<usize>>, Rc<Cell<usize>>, Rc<Cell<usize>>) = Default::default();
    let (started, ended, driver) = (executed.clone(), completed.clone(), orchestrator.clone());
    let failures = failed.clone();
    let model = AdmissionRetryModel::new(AdmissionRetryOptions {
        runtime_activity: None,
        claims: app.retries.clone(),
        requests: app.submissions(),
        direct: app.direct.clone(),
        checkpoints: None,
        orchestrator: orchestrator.clone(),
        execute: Rc::new(move |run_id, _| {
            started.set(started.get() + 1);
            let (ended, driver) = (ended.clone(), driver.clone());
            Box::pin(async move {
                driver.run(&run_id).await?;
                ended.set(ended.get() + 1);
                Ok(())
            })
        }),
        check_resume_authority: None,
        execution_failed: Rc::new(move |_, _| failures.set(failures.get() + 1)),
    });
    let control = ControlModel::new(ControlModelOptions {
        reads: Rc::new(ReadModel::new(orchestrator.clone(), None)),
        orchestrator,
        generations: None,
        permissions_file: None,
        config: None,
        clock: None,
    });
    Fixture {
        app,
        _runtime: runtime,
        credentials,
        issued,
        ownership,
        actor,
        authority,
        model,
        executed,
        completed,
        failed,
        control,
    }
}

impl Fixture {
    /// The operation and the run of an admission that nothing drives yet.
    async fn admit(&self) -> (String, String) {
        let command = command();
        let admitted = self.app.direct.admit_run(&command, intent(), self.authority.clone());
        accepted(&admitted.await.unwrap())
    }

    async fn event_types(&self, run_id: &str) -> Vec<&'static str> {
        let events = self.app.stores().events.read(run_id).await.unwrap();
        events.iter().map(|event| event.event_type().as_str()).collect()
    }

    async fn status(&self, run_id: &str) -> RunStatus {
        self.app.orchestrator.get_state(run_id).await.unwrap().run.status
    }

    async fn starts(&self, run_id: &str) -> usize {
        let types = self.event_types(run_id).await;
        types.iter().filter(|name| **name == "run.started").count()
    }
}

fn accepted(answer: &RetryResult<DirectAdmissionResult>) -> (String, String) {
    match answer.result() {
        Some(DirectAdmissionResult::Accepted { run_id, .. }) => (answer.operation_id().to_owned(), run_id.clone()),
        _ => panic!("not admitted: {answer:?}"),
    }
}

#[test]
fn control_model_settle_admitted_uses_current_first_start_authority() {
    for revoked in [false, true] {
        run(async {
            let f = fixture().await;
            let (_, run_id) = f.admit().await;
            if revoked {
                f.credentials.revoke(&f.issued.credential.id).await.unwrap();
                let refused = f.control.settle_admitted(&run_id).await.unwrap_err();
                assert!(refused.is(ErrorCode::RunState), "{refused:?}");
                assert_eq!(f.event_types(&run_id).await, ["run.created"]);
            } else {
                f.control.settle_admitted(&run_id).await.unwrap();
                assert_eq!(f.status(&run_id).await, RunStatus::Completed);
                assert_eq!(f.starts(&run_id).await, 1);
            }
        });
    }
}

/// `admit` or `reconcile` dispatches the run of one admission.
async fn dispatches_exactly_once(reconcile: bool) {
    let f = fixture().await;
    let run_id = if reconcile {
        let (operation_id, run_id) = f.admit().await;
        let authorities = Direct(f.authority.clone());
        let reconciled = f.model.reconcile(&operation_id, &authorities, &|| Ok(()), None);
        reconciled.await.unwrap();
        run_id
    } else {
        let admitted = f.model.admit(&command(), intent(), f.authority.clone()).await.unwrap();
        match admitted.result {
            DirectAdmissionResult::Accepted { run_id, .. } => run_id,
            other => panic!("not accepted: {other:?}"),
        }
    };
    until(|| f.completed.get() == 1).await;
    assert_eq!(f.status(&run_id).await, RunStatus::Completed);
    f.model.admit(&command(), intent(), f.authority.clone()).await.unwrap();
    settle().await;
    assert_eq!(f.executed.get(), 1);
    assert_eq!(f.failed.get(), 0);
    assert_eq!(f.starts(&run_id).await, 1);
}

#[test]
fn admit_dispatch_executes_a_real_admitted_run_exactly_once() {
    run(dispatches_exactly_once(false));
}

#[test]
fn reconcile_dispatch_executes_a_real_admitted_run_exactly_once() {
    run(dispatches_exactly_once(true));
}

#[test]
fn a_legacy_admitted_root_without_policy_stays_refused_rather_than_receiving_new_authority() {
    run(async {
        let f = fixture().await;
        let start = StartRunOptions {
            workflow_id: Some("workflow".to_owned()),
            actor: Some(f.actor.clone()),
            direct_admission_id: Some("legacy-admission".to_owned()),
            ..StartRunOptions::default()
        };
        let run_id = f.app.orchestrator.start_run(start, None).await.unwrap();
        f.ownership.record(&run_id, &f.actor.principal_id).unwrap();
        f.ownership.flush(&run_id).await.unwrap();
        let refused = f.control.settle_admitted(&run_id).await.unwrap_err();
        assert!(refused.is(ErrorCode::RunState), "{refused:?}");
        assert_eq!(f.event_types(&run_id).await, ["run.created"]);
        let policy = format!("admission-execution-policy:{run_id}");
        assert_eq!(f.app.stores().execution.get_generation(&policy).await.unwrap(), None);
    });
}
