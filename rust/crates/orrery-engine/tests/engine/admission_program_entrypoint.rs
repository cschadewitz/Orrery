//! The production entry point of programs and of the configured ACP agent cannot take a first start
//! that was made before for a new dispatch. From
//! packages/engine/test/admission-program-entrypoint.test.ts.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use async_trait::async_trait;
use orrery_admission::admission_execution::{AdmissionExecutionPolicy, AdmissionExecutionRuntime};
use orrery_admission::program::{ProgramOptions, ProgramService, ProgramSubmission};
use orrery_auth::ownership::OwnershipStore;
use orrery_base::{Clock, ErrorCode, OrreryError, Promise, Result};
use orrery_engine::orchestrator::Orchestrator;
use orrery_model::submission::{RunAdmissionVerifier, SubmissionAuthority};
use orrery_model::{MutationActor, RunState, RunStatus, RunSummary, SubmissionCommand, WorkflowDefinition};
use orrery_plan::FileAdmissionStore;
use orrery_run::generation::GenerationMaterial;
use orrery_run::orchestrator::{
    AnswerInput, CancelGuard, CheckpointAttemptOptions, HookAdmittingRun, Orchestrator as OrchestratorSurface,
    OrchestratorControl as _, PeerRunHolder, PeerRunStatus, StartRunOptions, ValidatedStart,
};
use orrery_store::{Stores, file_stores};
use orrery_testkit::{TempWorkspace, local};
use pretty_assertions::assert_eq;

use crate::admission_execution_fixture::{WORKFLOW, actor, admission_runtime};

/// Who submits: owns the runs whose ownership was written, until its rights are revoked.
struct Authority {
    actor: MutationActor,
    ownership: OwnershipStore,
    allowed: Cell<bool>,
}

impl Authority {
    fn check(&self) -> Result<()> {
        if self.allowed.get() {
            return Ok(());
        }
        Err(OrreryError::new(ErrorCode::RunState, "authority revoked"))
    }
}

#[async_trait(?Send)]
impl SubmissionAuthority for Authority {
    fn workspace_id(&self) -> &str {
        "admission-workspace"
    }

    fn actor(&self) -> &MutationActor {
        &self.actor
    }

    async fn authorize(&self, _: &SubmissionCommand) -> Result<()> {
        self.check()
    }

    async fn on_run_admitted(&self, run_id: &str) -> Result<()> {
        self.check()?;
        self.ownership.record(run_id, &self.actor.principal_id)?;
        self.ownership.flush(run_id).await
    }

    fn verifier(&self) -> Option<&dyn RunAdmissionVerifier> {
        Some(self)
    }
}

#[async_trait(?Send)]
impl RunAdmissionVerifier for Authority {
    async fn verify_run_admitted(&self, run_id: &str) -> Result<()> {
        self.check()?;
        self.ownership.verify(run_id, &self.actor.principal_id).await
    }
}

struct Execution(Rc<Authority>);

#[async_trait(?Send)]
impl AdmissionExecutionRuntime for Execution {
    async fn authorize(&self, policy: &AdmissionExecutionPolicy) -> Result<()> {
        let binding = &policy.binding;
        assert_eq!(binding.actor.principal_id, self.0.actor.principal_id);
        assert_eq!(binding.actor.credential_id, self.0.actor.credential_id);
        assert_eq!(binding.workspace_id, self.0.workspace_id());
        self.0.verify_run_admitted(&binding.run_id).await
    }
}

#[test]
fn run_submitted_shares_live_work_refuses_a_prior_attempt_and_preserves_explicit_resume() {
    local(async {
        let dir = TempWorkspace::new();
        let folder = dir.path().to_str().unwrap();
        let (entering, entered) = Promise::with_resolver();
        let (waiting, release) = Promise::with_resolver();
        let f = admission_runtime(file_stores(folder, None, None).unwrap(), move || {
            entered.resolve(());
            Box::pin(waiting.clone())
        })
        .await;
        let authority = Rc::new(Authority {
            actor: actor(),
            ownership: OwnershipStore::open(dir.join("ownership.json")).unwrap(),
            allowed: Cell::new(true),
        });
        let orchestrator = f.engine.orchestrator.clone();
        orchestrator
            .admission_execution
            .set(Some(Rc::new(Execution(authority.clone()))));
        // The replay shares live work only while the first run is still live, so the effect is released
        // only once the replay has reached the orchestrator. Releasing earlier lets the first run finish
        // first, and the replay then sees a prior start and is refused.
        let (joining, joined) = Promise::with_resolver();
        let drives = Cell::new(0);
        let watched = Watched {
            orchestrator: orchestrator.clone(),
            driven: Box::new(move || {
                drives.set(drives.get() + 1);
                if drives.get() == 2 {
                    joined.resolve(());
                }
            }),
        };
        let submission = ProgramSubmission {
            admissions: Rc::new(FileAdmissionStore::new(folder)),
            launches: f.generations.clone(),
            retries: None,
            authority: Some(authority.clone()),
        };
        let options = ProgramOptions {
            program_workflow_id: WORKFLOW.to_owned(),
            item_workflow_id: None,
            submission: Some(submission),
        };
        let program = ProgramService::new(Rc::new(watched), options).unwrap();

        let command = SubmissionCommand::new("Work".to_owned(), "Work".to_owned());
        let admitted = program.submit(command, Default::default()).await.unwrap();
        let run_submitted = || {
            let (program, admitted) = (program.clone(), admitted.clone());
            Promise::start(async move { program.run_submitted(&admitted, None).await })
        };
        let first = run_submitted();
        entering.await;
        let replay = run_submitted();
        joining.await;
        release.resolve(());
        assert_eq!(first.await.unwrap().run.status, RunStatus::Paused);
        assert_eq!(replay.await.unwrap().run.status, RunStatus::Paused);
        assert_eq!(f.effects.get(), 1);
        assert_eq!(*run_submitted().await.unwrap_err().code(), ErrorCode::RunState);
        assert_eq!(f.effects.get(), 1);
        authority.allowed.set(false);
        assert_eq!(*run_submitted().await.unwrap_err().code(), ErrorCode::RunState);
        authority.allowed.set(true);

        let inputs = orchestrator.pending_inputs(Some(&admitted.run_id), None).await.unwrap();
        let answer = AnswerInput {
            request_id: inputs[0].id.clone(),
            answer: "go".to_owned(),
            run_id: Some(admitted.run_id.clone()),
            actor: Some(actor()),
            ..AnswerInput::default()
        };
        orchestrator.answer(answer).await.unwrap();
        let resumed = program.resume(&admitted.run_id).await.unwrap();
        assert_eq!(resumed.run.status, RunStatus::Completed);
        let again = run_submitted().await.unwrap();
        assert_eq!(again.run.status, RunStatus::Completed);
        assert_eq!(f.effects.get(), 1);
    });
}

/// The orchestrator, which tells when a call to drive a run has reached it.
struct Watched {
    orchestrator: Rc<Orchestrator>,
    driven: Box<dyn Fn()>,
}

#[async_trait(?Send)]
impl OrchestratorSurface for Watched {
    async fn run(&self, run_id: &str) -> Result<RunState> {
        let (orchestrator, run_id) = (self.orchestrator.clone(), run_id.to_owned());
        let driving = Promise::start(async move { orchestrator.run(&run_id).await });
        (self.driven)();
        driving.await
    }

    fn stores(&self) -> &Rc<Stores> {
        self.orchestrator.stores()
    }

    fn clock(&self) -> &Rc<dyn Clock> {
        self.orchestrator.clock()
    }

    async fn validate_start_run(
        &self,
        options: &StartRunOptions,
        supplied: Option<Rc<GenerationMaterial>>,
    ) -> Result<ValidatedStart> {
        self.orchestrator.validate_start_run(options, supplied).await
    }

    async fn start_run(&self, options: StartRunOptions, supplied: Option<Rc<GenerationMaterial>>) -> Result<String> {
        self.orchestrator.start_run(options, supplied).await
    }

    async fn resume(&self, run_id: &str) -> Result<RunState> {
        self.orchestrator.resume(run_id).await
    }

    async fn cancel(
        &self,
        run_id: &str,
        reason: Option<String>,
        actor: Option<MutationActor>,
        guard: Option<CancelGuard>,
    ) -> Result<()> {
        self.orchestrator.cancel(run_id, reason, actor, guard).await
    }

    async fn start_checkpoint_attempt(&self, options: CheckpointAttemptOptions) -> Result<String> {
        self.orchestrator.start_checkpoint_attempt(options).await
    }

    async fn retire_checkpoint_reservation(&self, source_run_id: &str, attempt_run_id: &str) -> Result<()> {
        self.orchestrator
            .retire_checkpoint_reservation(source_run_id, attempt_run_id)
            .await
    }

    async fn get_state(&self, run_id: &str) -> Result<RunState> {
        self.orchestrator.get_state(run_id).await
    }

    async fn get_summary(&self, run_id: &str) -> Result<RunSummary> {
        self.orchestrator.get_summary(run_id).await
    }

    async fn definition_for(&self, workflow_id: &str, version: &str, stored: bool) -> Result<Arc<WorkflowDefinition>> {
        self.orchestrator.definition_for(workflow_id, version, stored).await
    }

    fn hook_run(&self, run_id: &str) -> Option<HookAdmittingRun> {
        self.orchestrator.hook_run(run_id)
    }

    fn hook_generations(&self) -> Vec<Rc<GenerationMaterial>> {
        self.orchestrator.hook_generations()
    }

    fn peer_write_fence(&self, run_id: &str) -> Result<()> {
        self.orchestrator.peer_write_fence(run_id)
    }

    async fn peer_run_holder(&self, run_id: &str) -> Result<PeerRunHolder> {
        self.orchestrator.peer_run_holder(run_id).await
    }

    async fn peer_run_status(&self, run_id: &str) -> Result<PeerRunStatus> {
        self.orchestrator.peer_run_status(run_id).await
    }

    async fn peer_artifact_visible(&self, artifact_id: &str, run_id: Option<&str>, viewer: Option<&str>) -> bool {
        self.orchestrator
            .peer_artifact_visible(artifact_id, run_id, viewer)
            .await
    }
}
