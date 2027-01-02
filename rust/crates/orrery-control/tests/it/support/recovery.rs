//! packages/daemon/test/recovery-methods-fixture.ts: a failed run of a workflow of three steps, with
//! the admission of checkpoint attempts wired as the daemon wires it, and its methods as
//! packages/daemon/src/methods.ts has them.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use orrery_admission::admission_execution::{AdmissionExecutionPolicy, AdmissionExecutionRuntime};
use orrery_admission::admission_retry::RegisteredRetryClaims;
use orrery_admission::checkpoint_admission::{CheckpointAdmissionCommand, CheckpointAdmissionService};
use orrery_admission::checkpoint_attempts::checkpoint_attempts;
use orrery_admission::direct_admission::DirectAdmissionService;
use orrery_base::{ErrorCode, Json, JsonObject, OrreryError, Result, Work, json};
use orrery_control::admission_retry::*;
use orrery_control::control::ControlModel;
use orrery_control::maintenance::Maintenance;
use orrery_control::request_submission::ExecuteRun;
use orrery_engine::executors::builtin_executors;
use orrery_js::json::{from_value, to_value};
use orrery_model::admission_retry::*;
use orrery_model::submission::*;
use orrery_model::{MutationActor, RecoveryAssessment, RunState, RunStatus, StepRun};
use orrery_protocol::{
    RunsGetParams, RunsGetResult, RunsRecoverReceipt, RunsRecoverResult, RunsRecoveryParams, RunsReviewEffectParams,
    RunsReviewEffectResult,
};
use orrery_reads::read_model::ReadModel;
use orrery_run::orchestrator::{Orchestrator, StartRunOptions, checkpoint_attempt_key};
use orrery_run::step::{NodeExecutor, StepContext, StepOutcome};
use orrery_schema::Parse;
use orrery_store::{FileExecutionStore, FileRetryClaimStore, memory_stores};
use orrery_testkit::TempWorkspace;

use super::launches::{claim_store, generate};
use super::people;
use super::runs::{Runs, options, workflow};
use super::runtime::control;
use super::seam::Seam;
use super::stores::Watched;

pub const FLOW: &str = r#"
id: flow
name: Flow
version: "1"
start: s
nodes:
  s: { type: start }
  a: { type: set, vars: { reached: a } }
  b: { type: "custom:once" }
  e: { type: end, outcome: success }
edges: [{ from: s, to: a }, { from: a, to: b }, { from: b, to: e }]
"#;

/// Fails once without saying that it did nothing outside Orrery: its effect is uncertain.
struct Once(Cell<bool>);

#[async_trait(?Send)]
impl NodeExecutor for Once {
    fn node_type(&self) -> &str {
        "custom:once"
    }
    async fn execute(&self, _: Rc<dyn StepContext>) -> Result<StepOutcome> {
        Ok(if self.0.replace(true) {
            StepOutcome::completed_data(JsonObject::new())
        } else {
            StepOutcome::failed("ONCE", "not yet")
        })
    }
}

/// Nothing here admits a Request.
struct NoRequests;

#[async_trait(?Send)]
impl SubmissionReceipts for NoRequests {
    async fn with_retry_authority(&self, _: Rc<dyn SubmissionAuthority>, _: Work<'_>) -> Result<()> {
        unimplemented!("no requests here")
    }
}

/// Who calls the methods, and the runs that were admitted for them.
pub struct Caller {
    actor: MutationActor,
    owned: RefCell<HashSet<String>>,
    /// The live check that the caller may start a run of this workflow now.
    pub authorize_workflow: Seam<String, ()>,
    pub workflows_authorized: RefCell<Vec<String>>,
}

impl Caller {
    fn verify(&self, run_id: &str) -> Result<()> {
        if self.owned.borrow().contains(run_id) {
            return Ok(());
        }
        Err(OrreryError::new(ErrorCode::RunState, "ownership unavailable"))
    }
}

#[async_trait(?Send)]
impl AdmissionExecutionRuntime for Caller {
    async fn authorize(&self, policy: &AdmissionExecutionPolicy) -> Result<()> {
        self.verify(&policy.binding.run_id)
    }
}

#[async_trait(?Send)]
impl RunAdmissionVerifier for Caller {
    async fn verify_run_admitted(&self, run_id: &str) -> Result<()> {
        self.verify(run_id)
    }
}

#[async_trait(?Send)]
impl DirectAdmissionAuthority for Caller {
    fn workspace_id(&self) -> &str {
        "workspace-test"
    }
    fn actor(&self) -> &MutationActor {
        &self.actor
    }
    async fn authorize(&self, command: &DirectAdmissionCommand) -> Result<()> {
        let id = command.workflow_id.clone();
        self.authorize_workflow.call(id.clone(), async { Ok(()) }).await?;
        self.workflows_authorized.borrow_mut().push(id);
        Ok(())
    }
    async fn on_run_admitted(&self, run_id: &str) -> Result<()> {
        self.owned.borrow_mut().insert(run_id.to_owned());
        Ok(())
    }
    fn verifier(&self) -> Option<&dyn RunAdmissionVerifier> {
        Some(self)
    }
}

pub struct Authorities(Rc<Caller>);

impl Authorities {
    pub fn of(caller: &Rc<Caller>) -> Self {
        Authorities(caller.clone())
    }
}

#[async_trait(?Send)]
impl AdmissionAuthorities for Authorities {
    fn principal_id(&self) -> &str {
        &self.0.actor.principal_id
    }
    fn workspace_id(&self) -> &str {
        "workspace-test"
    }
    async fn check(&self) -> Result<()> {
        Ok(())
    }
    async fn request(&self) -> Result<Rc<dyn SubmissionAuthority>> {
        Err(OrreryError::new(ErrorCode::NotSupported, "no requests here"))
    }
    async fn direct(&self) -> Result<Rc<dyn DirectAdmissionAuthority>> {
        Ok(self.0.clone())
    }
}

/// The claims on disk, and what is done with them.
pub struct Claims {
    claims: FileRetryClaimStore,
    /// `read`, called with the operation.
    pub read: Seam<String, Option<RetryRecord>>,
    pub writes: Cell<usize>,
}

struct Shared(Rc<Claims>);

#[async_trait(?Send)]
impl RetryClaimStore for Shared {
    async fn claim(
        &self,
        scope: &RetryScope,
        key: Option<&str>,
        command: Json,
        canonical: &str,
        validate_fresh: Option<FreshValidation<'_>>,
    ) -> Result<RetryClaim> {
        let claims = &self.0.claims;
        claims.claim(scope, key, command, canonical, validate_fresh).await
    }
    async fn read(&self, operation_id: &str) -> Result<Option<RetryRecord>> {
        let (own, id) = (self.0.clone(), operation_id.to_owned());
        let read = async move { own.claims.read(&id).await };
        self.0.read.call(operation_id.to_owned(), read).await
    }
    async fn lock(&self, operation_id: &str, action: Work<'_>) -> Result<()> {
        self.0.claims.lock(operation_id, action).await
    }
    async fn write(&self, record: &RetryRecord) -> Result<()> {
        self.0.writes.set(self.0.writes.get() + 1);
        self.0.claims.write(record).await
    }
    async fn batch(&self) -> Result<Vec<String>> {
        self.0.claims.batch().await
    }
    fn finder(&self) -> Option<&dyn RetryClaimFinder> {
        self.0.claims.finder()
    }
    fn tombstones(&self) -> Option<&dyn RetryTombstones> {
        self.0.claims.tombstones()
    }
}

pub struct Fixture {
    pub stores: Watched,
    pub runs: Rc<Runs>,
    pub admissions: Rc<AdmissionRetryModel>,
    pub caller: Rc<Caller>,
    pub claims: Rc<Claims>,
    /// The runs that were driven for an admission.
    pub executed: Rc<RefCell<Vec<String>>>,
    pub source: RunState,
    pub maintenance: Option<Maintenance>,
    reads: ReadModel,
    control: ControlModel,
    _dir: TempWorkspace,
}

/// The step of a node, which ran once.
pub fn step<'a>(state: &'a RunState, node_id: &str) -> &'a StepRun {
    let mut steps = state.step_order.iter().map(|id| &state.steps[id]);
    steps.find(|step| step.node_id == node_id).unwrap()
}

/// The methods as `principal` calls them. The source run is always started by `owner`.
pub async fn fixture(principal: &str) -> Fixture {
    let dir = TempWorkspace::new();
    let stores = Watched::over(memory_stores(None));
    let mut options = options(stores.stores.clone(), [workflow(FLOW)]);
    let executors = builtin_executors();
    executors.register(Rc::new(Once(Cell::new(false))));
    options.executors = Some(Rc::new(executors));
    let runs = Runs::new(options);
    let config = json!({ "agents": [], "program": { "workflow": "flow", "itemWorkflow": "flow" } });
    let generations = generate(&runs, config).await;
    let caller = Rc::new(Caller {
        actor: people::actor(principal, "credential-test"),
        owned: RefCell::default(),
        authorize_workflow: Seam::default(),
        workflows_authorized: RefCell::default(),
    });
    runs.engine.admission_execution.set(Some(caller.clone()));
    let sealed = Rc::new(FileExecutionStore::new(&dir.path().to_string_lossy()));
    let claims = Rc::new(Claims {
        claims: claim_store(&dir, sealed),
        read: Seam::default(),
        writes: Cell::default(),
    });
    let store = Rc::new(Shared(claims.clone()));
    let retries = Rc::new(RegisteredRetryClaims::new(store, Rc::new(AdmissionRetryFaults)));
    let checkpoints = CheckpointAdmissionService::new(runs.clone(), retries.clone()).unwrap();
    let direct = DirectAdmissionService::new(runs.stores().clone(), retries.clone(), generations).unwrap();
    let executed: Rc<RefCell<Vec<String>>> = Rc::default();
    let (driver, seen) = (runs.clone(), executed.clone());
    let execute: ExecuteRun = Rc::new(move |run_id, _| {
        let driver = driver.clone();
        seen.borrow_mut().push(run_id.clone());
        Box::pin(async move { driver.run(&run_id).await.map(drop) })
    });
    let admissions = AdmissionRetryModel::new(AdmissionRetryOptions {
        runtime_activity: None,
        claims: retries,
        requests: Rc::new(NoRequests),
        direct: Rc::new(direct),
        checkpoints: Some(Rc::new(checkpoints)),
        orchestrator: runs.clone(),
        execute,
        check_resume_authority: None,
        execution_failed: Rc::new(|_, _| {}),
    });
    let start = StartRunOptions {
        workflow_id: Some("flow".to_owned()),
        vars: Some(JsonObject::new()),
        actor: Some(people::actor("owner", "credential-test")),
        ..StartRunOptions::default()
    };
    let source = runs.start_run(start, None).await.unwrap();
    let source = runs.run(&source).await.unwrap();
    assert_eq!(source.run.status, RunStatus::Failed);
    Fixture {
        reads: ReadModel::new(runs.clone(), None),
        control: control(runs.clone()),
        stores,
        runs,
        admissions: Rc::new(admissions),
        caller,
        claims,
        executed,
        source,
        maintenance: None,
        _dir: dir,
    }
}

impl Fixture {
    pub fn run_id(&self) -> &str {
        &self.source.run.id
    }

    fn authorities(&self) -> Authorities {
        Authorities::of(&self.caller)
    }

    /// `runs.recovery` of the source.
    pub async fn assessment(&self) -> RecoveryAssessment {
        let params = RunsRecoveryParams::new(self.run_id().to_owned());
        let principal = Some(self.caller.actor.principal_id.as_str());
        let read = self.reads.runs_recovery(&params, principal, true).await;
        read.unwrap().assessment
    }

    /// `runs.reviewEffect` of the source's uncertain step.
    pub async fn review(&self, decision: &str, note: Option<&str>) -> Result<RunsReviewEffectResult> {
        let step = &step(&self.source, "b").id;
        let mut params = json!({ "runId": self.run_id(), "stepRunId": step, "decision": decision });
        if let Some(note) = note {
            params["note"] = json!(note);
        }
        let params = RunsReviewEffectParams::parse(&params).unwrap();
        self.control
            .review_effect(params, Some(self.caller.actor.clone()))
            .await
    }

    /// `runs.recover`.
    pub async fn recover(&self, run_id: &str, key: &str, checkpoint: Option<&str>) -> Result<RunsRecoverResult> {
        let command = CheckpointAdmissionCommand {
            run_id: run_id.to_owned(),
            checkpoint: checkpoint.map(str::to_owned),
        };
        let authorities = self.authorities();
        check_admission_scope(None, &authorities).await?;
        let retry = RetryOptions::keyed(key);
        let response = self.admissions.recover(&command, retry, &authorities).await?;
        let answer = match &response {
            RetryResult::Resolved {
                operation_id, result, ..
            } => {
                let mut answer = to_value(result);
                answer["operationId"] = json!(operation_id);
                answer
            }
            response => to_value(response),
        };
        Ok(from_value(answer).unwrap())
    }

    /// `runs.get`.
    pub async fn get(&self, run_id: &str) -> RunsGetResult {
        let params = RunsGetParams::parse(&json!({ "runId": run_id })).unwrap();
        self.reads.runs_get(&params).await.unwrap()
    }

    /// `admissions.get`.
    pub async fn admission(&self, operation_id: &str) -> Result<Json> {
        let authorities = self.authorities();
        check_admission_scope(None, &authorities).await?;
        let receipt = self.admissions.inspect(operation_id, &authorities).await?;
        Ok(to_value(&receipt))
    }

    /// `admissions.reconcile`.
    pub async fn reconcile(&self, operation_id: &str, kind: Option<RetryOperationKind>) -> Result<Json> {
        let authorities = self.authorities();
        check_admission_scope(None, &authorities).await?;
        let fence = new_admission_fence(self.maintenance.as_ref());
        let receipt = self.admissions.reconcile(operation_id, &authorities, &fence, kind);
        Ok(to_value(&receipt.await?))
    }

    /// The process goes away between reserving an attempt of the source and creating it. Gives the
    /// operation and the reserved run.
    pub async fn interrupted(&self) -> (String, String) {
        self.review("run-again", None).await.unwrap();
        let puts = &self.stores.execution.put_generation;
        let reservation = checkpoint_attempt_key(self.run_id(), 1);
        puts.always(move |key, put| {
            let reserved = key == reservation;
            async move {
                put.await?;
                match reserved {
                    true => Err(OrreryError::plain("interrupted")),
                    false => Ok(()),
                }
            }
        });
        let first = self.recover(self.run_id(), "k1", None).await.unwrap();
        puts.restore();
        match first {
            RunsRecoverResult::RunsRecoverReceipt(RunsRecoverReceipt::RecoverableFailure(failure)) => {
                (failure.operation_id, failure.run_id.unwrap())
            }
            other => panic!("{other:?}"),
        }
    }

    pub async fn last_seq(&self, run_id: &str) -> Option<i64> {
        self.stores.stores.events.last_seq(run_id).await.unwrap()
    }

    pub async fn attempts(&self) -> usize {
        let execution = &*self.stores.stores.execution;
        checkpoint_attempts(execution, self.run_id()).await.unwrap().len()
    }

    /// Wait until a run has completed.
    pub async fn completes(&self, run_id: &str) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while self.runs.get_state(run_id).await.unwrap().run.status != RunStatus::Completed {
            assert!(Instant::now() < deadline, "run {run_id} did not complete");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
}

/// The receipt of an attempt that was started.
#[track_caller]
pub fn accepted(result: RunsRecoverResult) -> orrery_protocol::RunsRecoverReceiptAccepted {
    match result {
        RunsRecoverResult::RunsRecoverReceipt(RunsRecoverReceipt::Accepted(receipt)) => receipt,
        other => panic!("{other:?}"),
    }
}
