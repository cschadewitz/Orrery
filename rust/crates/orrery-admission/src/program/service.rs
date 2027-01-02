//! ProgramService - the public entry point for "give Orrery a big request". Creates the Request
//! record and starts the program workflow, which decomposes it and drives each work item through
//! the SDLC workflow. From packages/engine/src/program/service.ts.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use orrery_base::{ErrorCode, OrreryError, Result, finish};
use orrery_core::events::is_terminal;
use orrery_core::workflow::workflow_revision;
use orrery_js::json::to_value;
use orrery_model::admission_retry::RetryOptions;
use orrery_model::run::succeeded;
use orrery_model::submission::{SubmissionAuthority, SubmissionResult, SubmissionService};
use orrery_model::{Request, RequestStatus, RunState, RunStatus, SubmissionCommand};
use orrery_plan::AdmissionStore;
use orrery_run::orchestrator::{Orchestrator, StartRunOptions};
use orrery_schema::Parse as _;

use super::request_submission::{RequestSubmissionOptions, RequestSubmissionService, new_request_id, request_at};
use crate::admission_retry::RegisteredRetryClaims;
use crate::launch::Launches;

/// What makes submissions durable: the admission store, the launches of the current configuration
/// and the authority of the local caller.
#[derive(Clone)]
pub struct ProgramSubmission {
    pub admissions: Rc<dyn AdmissionStore>,
    pub launches: Rc<dyn Launches>,
    pub retries: Option<Rc<RegisteredRetryClaims>>,
    pub authority: Option<Rc<dyn SubmissionAuthority>>,
}

#[derive(Clone)]
pub struct ProgramOptions {
    /// The program workflow a Request runs unless it names one.
    pub program_workflow_id: String,
    /// Seeded as `vars.itemWorkflow`; the program workflow dispatches work items to it.
    pub item_workflow_id: Option<String>,
    pub submission: Option<ProgramSubmission>,
}

impl Default for ProgramOptions {
    fn default() -> Self {
        ProgramOptions {
            program_workflow_id: "program".to_owned(),
            item_workflow_id: None,
            submission: None,
        }
    }
}

/// A Request and the run started for it.
#[derive(Clone, Debug, PartialEq)]
pub struct SubmittedRequest {
    pub request: Request,
    pub run_id: String,
    pub admission_id: Option<String>,
}

/// A Request and how its run ended or paused.
#[derive(Clone, Debug)]
pub struct FinishedRequest {
    pub request: Request,
    pub state: RunState,
}

type OnSettled = Rc<dyn Fn(&Request)>;

#[derive(Clone)]
pub struct ProgramService {
    orchestrator: Rc<dyn Orchestrator>,
    program_workflow_id: Rc<str>,
    item_workflow_id: Option<Rc<str>>,
    submissions: Option<Rc<RequestSubmissionService>>,
    authority: Option<Rc<dyn SubmissionAuthority>>,
    on_settled: Rc<RefCell<Option<OnSettled>>>,
    /// One turn per Request being settled in this process: the next settlement waits for it (#2808).
    settling: Rc<RefCell<HashMap<String, Rc<tokio::sync::Mutex<()>>>>>,
}

impl ProgramService {
    /// Fails when the retry claims already have a service for submissions.
    pub fn new(orchestrator: Rc<dyn Orchestrator>, options: ProgramOptions) -> Result<Self> {
        let mut authority = None;
        let submissions = match options.submission {
            None => None,
            Some(submission) => {
                authority = submission.authority;
                Some(Rc::new(RequestSubmissionService::new(RequestSubmissionOptions {
                    stores: orchestrator.stores().clone(),
                    clock: orchestrator.clock().clone(),
                    admissions: submission.admissions,
                    launches: submission.launches,
                    retries: submission.retries,
                })?))
            }
        };
        Ok(ProgramService {
            orchestrator,
            program_workflow_id: options.program_workflow_id.into(),
            item_workflow_id: options.item_workflow_id.map(Into::into),
            submissions,
            authority,
            on_settled: Rc::default(),
            settling: Rc::default(),
        })
    }

    pub fn submissions(&self) -> Option<&Rc<RequestSubmissionService>> {
        self.submissions.as_ref()
    }

    /// Who is told of each Request `settle` brings to a final state (#1402: project memory
    /// consolidates it). Called after the state is stored; a listener's failure is its own.
    pub fn set_on_settled(&self, listener: Option<OnSettled>) {
        self.on_settled.replace(listener);
    }

    /// Admit a Request and start its run, without driving it.
    pub async fn submit(&self, input: SubmissionCommand, retry: RetryOptions) -> Result<SubmittedRequest> {
        let Some(submissions) = &self.submissions else {
            let service = self.clone();
            return finish(async move { service.start(input).await }).await;
        };
        let Some(authority) = &self.authority else {
            return Err(OrreryError::new(
                ErrorCode::NotSupported,
                "Request submission requires explicit authority",
            ));
        };
        let result = submissions.submit(input, authority.clone(), Some(retry)).await?;
        let state = |message| OrreryError::new(ErrorCode::RunState, message).with_details(to_value(&result));
        let SubmissionResult::Accepted {
            admission_id,
            request_id,
            run_id,
        } = &result
        else {
            return Err(state("Request requires reconciliation"));
        };
        let request = self.orchestrator.stores().requests.get(request_id).await?;
        Ok(SubmittedRequest {
            request: request.ok_or_else(|| state("accepted Request is unavailable"))?,
            run_id: run_id.clone(),
            admission_id: Some(admission_id.clone()),
        })
    }

    /// Embedded callers without a submission provider start the run directly, until their
    /// composition root supplies the durable admission store, generation provider and explicit local
    /// authority.
    async fn start(&self, input: SubmissionCommand) -> Result<SubmittedRequest> {
        if input.expected_config_generation.is_some() {
            return Err(OrreryError::new(
                ErrorCode::NotSupported,
                "configuration generation guards require the submission provider",
            ));
        }
        if SubmissionCommand::parse(&to_value(&input)).is_err() {
            return Err(OrreryError::new(
                ErrorCode::WorkflowInputInvalid,
                "invalid Request submission",
            ));
        }
        let orchestrator = &self.orchestrator;
        let clock = &**orchestrator.clock();
        let now = clock.iso_now();
        let request = request_at(&input, new_request_id(clock), now.clone(), now);
        let mut vars = orrery_base::JsonObject::new();
        if let Some(item_workflow) = self.item_workflow_id.as_deref().filter(|id| !id.is_empty()) {
            vars.insert("itemWorkflow".into(), item_workflow.into());
        }
        vars.extend(input.vars.unwrap_or_default());
        vars.insert("request".into(), to_value(&request));
        let mut options = StartRunOptions {
            workflow_id: Some(
                input
                    .workflow_id
                    .unwrap_or_else(|| self.program_workflow_id.to_string()),
            ),
            workflow_version: input.workflow_version,
            expected_workflow_revision: input.expected_workflow_revision,
            request_id: Some(request.id.clone()),
            vars: Some(vars),
            overrides: input.overrides,
            ..StartRunOptions::default()
        };
        // Admission errors must not leave an orphaned Request. Pin the admitted definition for the
        // second check in `start_run` so a changed workflow cannot slip through between writes.
        let definition = orchestrator.validate_start_run(&options, None).await?.definition;
        let requests = &orchestrator.stores().requests;
        requests.put(request.clone()).await?;
        options.workflow_version = Some(definition.version.clone());
        options.expected_workflow_revision = Some(workflow_revision(&definition));
        let run_id = orchestrator.start_run(options, None).await?;
        let request = Request {
            program_run_id: Some(run_id.clone()),
            ..request
        };
        requests.put(request.clone()).await?;
        Ok(SubmittedRequest {
            request,
            run_id,
            admission_id: None,
        })
    }

    pub async fn submit_and_run(&self, input: SubmissionCommand) -> Result<FinishedRequest> {
        let service = self.clone();
        finish(async move {
            let admitted = service.submit(input, RetryOptions::default()).await?;
            let state = service.run_submitted(&admitted, None).await?;
            let request = service.settle(&state).await?.unwrap_or(admitted.request);
            Ok(FinishedRequest { request, state })
        })
        .await
    }

    /// Execute an admitted Request only after rechecking current authority at the worker boundary.
    /// `authority` is the local one unless the caller brings another.
    pub async fn run_submitted(
        &self,
        admitted: &SubmittedRequest,
        authority: Option<Rc<dyn SubmissionAuthority>>,
    ) -> Result<RunState> {
        let (orchestrator, run_id) = (self.orchestrator.clone(), admitted.run_id.clone());
        let Some(submissions) = self.submissions.clone() else {
            return finish(async move { orchestrator.run(&run_id).await }).await;
        };
        let admission_id = admitted.admission_id.clone().filter(|id| !id.is_empty());
        let (Some(authority), Some(admission_id)) = (authority.or_else(|| self.authority.clone()), admission_id) else {
            return Err(OrreryError::new(
                ErrorCode::NotSupported,
                "Request execution requires its admission and explicit authority",
            ));
        };
        finish(async move {
            let run = async |run_id: &str| orchestrator.run(run_id).await;
            execute_accepted_submission(&*submissions, &admission_id, &run_id, authority, run).await
        })
        .await
    }

    /// Continue a parked run tree (see `Orchestrator::resume`) and record the outcome on its Request.
    pub async fn resume(&self, run_id: &str) -> Result<RunState> {
        let (service, run_id) = (self.clone(), run_id.to_owned());
        finish(async move {
            let state = service.orchestrator.resume(&run_id).await?;
            service.settle(&state).await?;
            Ok(state)
        })
        .await
    }

    /// Mirror a finished program run onto its Request; paused or live runs leave it untouched. The
    /// settlements of one Request are serialized in this process, so the one that changes its status
    /// is the only one that stores it and tells the listener: the orchestrator's hook and a caller
    /// that drove the run itself may both settle it.
    pub async fn settle(&self, state: &RunState) -> Result<Option<Request>> {
        let (service, state) = (self.clone(), state.clone());
        finish(async move {
            let Some(request_id) = state.run.request_id.clone().filter(|id| !id.is_empty()) else {
                return Ok(None);
            };
            let turn = service
                .settling
                .borrow_mut()
                .entry(request_id.clone())
                .or_default()
                .clone();
            let settled = {
                let _held = turn.lock().await;
                service.settle_now(&state).await
            };
            let mut settling = service.settling.borrow_mut();
            // Nobody else waits for this Request's turn: forget it.
            if settling.get(&request_id).is_some_and(|kept| Rc::ptr_eq(kept, &turn)) && Rc::strong_count(&turn) == 2 {
                settling.remove(&request_id);
            }
            settled
        })
        .await
    }

    async fn settle_now(&self, state: &RunState) -> Result<Option<Request>> {
        let Some(request_id) = state.run.request_id.as_deref().filter(|id| !id.is_empty()) else {
            return Ok(None);
        };
        let requests = &self.orchestrator.stores().requests;
        let Some(current) = requests.get(request_id).await? else {
            return Ok(None);
        };
        if current.program_run_id.as_ref() != Some(&state.run.id) || !is_terminal(state) {
            return Ok(Some(current));
        }
        let status = if succeeded(state) {
            RequestStatus::Completed
        } else if state.run.status == RunStatus::Cancelled {
            RequestStatus::Cancelled
        } else {
            RequestStatus::Failed
        };
        // Settled already, as when the daemon's hook and the caller both settle one run: nobody is
        // told twice.
        if current.status == status {
            return Ok(Some(current));
        }
        let updated = Request {
            status,
            updated_at: self.orchestrator.clock().iso_now(),
            ..current
        };
        requests.put(updated.clone()).await?;
        // The Request is settled whatever a listener does.
        let listener = self.on_settled.borrow().clone();
        if let Some(listener) = listener {
            listener(&updated);
        }
        Ok(Some(updated))
    }
}

/// Execute an admitted Request's run once its admission is checked again: the one live boundary for
/// the daemon's worker, `ProgramService` and a configured ACP agent.
pub async fn execute_accepted_submission<T>(
    service: &dyn SubmissionService,
    admission_id: &str,
    run_id: &str,
    authority: Rc<dyn SubmissionAuthority>,
    execute: impl AsyncFnOnce(&str) -> Result<T>,
) -> Result<T> {
    match service.inspect(admission_id, authority).await? {
        SubmissionResult::Accepted { run_id: accepted, .. } if accepted == run_id => execute(run_id).await,
        _ => Err(OrreryError::new(
            ErrorCode::RunState,
            "Request admission is not accepted for this run",
        )),
    }
}
