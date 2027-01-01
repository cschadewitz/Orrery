//! A submission service for the models that go over one: it admits a Request as a run and keeps its
//! claims in the real claim store. The engine's own service has its suites with the engine.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_admission::admission_execution::*;
use orrery_admission::admission_retry::{RegisteredRetryClaims, RetryClaimChecks};
use orrery_admission::launch::{CapturedLaunch, LaunchSelection, Launches};
use orrery_base::{AsyncLocal, ErrorCode, Json, JsonObject, OrreryError, Result, Work, describe_error, json};
use orrery_control::admission_retry::SubmissionReceipts;
use orrery_control::request_submission::RetrySubmissions;
use orrery_core::ids::{IdPrefix, new_id};
use orrery_js::json::{from_value, to_value};
use orrery_model::SubmissionCommand;
use orrery_model::admission_retry::*;
use orrery_model::submission::*;
use orrery_run::orchestrator::StartRunOptions;
use orrery_store::Stores;

use super::runs::request;

/// What a claim binds before anything is written.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Binding {
    admission_id: String,
    request_id: String,
    run_id: Option<String>,
}

impl Binding {
    fn read(binding: Option<JsonObject>) -> Self {
        from_value(Json::Object(binding.unwrap())).unwrap()
    }

    fn accepted(&self, run_id: &str) -> SubmissionResult {
        SubmissionResult::Accepted {
            admission_id: self.admission_id.clone(),
            request_id: self.request_id.clone(),
            run_id: run_id.to_owned(),
        }
    }
}

struct Submit {
    stores: Rc<Stores>,
    launches: Rc<dyn Launches>,
    authorities: AsyncLocal<Rc<dyn SubmissionAuthority>>,
    /// The runs that were created, and what for.
    admitted: RefCell<IndexMap<String, (SubmissionCommand, Binding)>>,
}

fn unavailable() -> OrreryError {
    OrreryError::new(ErrorCode::RunState, "Request admission is unavailable")
}

impl Submit {
    fn authority(&self) -> Rc<dyn SubmissionAuthority> {
        (*self.authorities.get().unwrap()).clone()
    }

    async fn create(&self, command: &SubmissionCommand, binding: &Binding) -> Result<String> {
        let selection = LaunchSelection {
            workflow_id: command.workflow_id.clone(),
            workflow_version: command.workflow_version.clone(),
            expected_workflow_revision: command.expected_workflow_revision.clone(),
            expected_config_generation: command.expected_config_generation.clone(),
            ..LaunchSelection::request()
        };
        let launch: Rc<dyn CapturedLaunch> = self.launches.capture_launch(selection).await?;
        let authority = self.authority();
        self.stores.requests.put(request(&binding.request_id)).await?;
        let vars = command.vars.clone().unwrap_or_default();
        let options = StartRunOptions {
            actor: Some(authority.actor().clone()),
            vars: Some(vars.into_iter().collect()),
            request_id: Some(binding.request_id.clone()),
            request_admission_id: Some(binding.admission_id.clone()),
            coordinator: command.coordinator.clone(),
            ..StartRunOptions::default()
        };
        let run_id = launch.start_run(options).await?;
        let created = Binding {
            run_id: Some(run_id.clone()),
            ..binding.clone()
        };
        self.admitted
            .borrow_mut()
            .insert(binding.admission_id.clone(), (command.clone(), created));
        let mut policy = json!({
            "kind": "request",
            "admissionId": binding.admission_id,
            "requestId": binding.request_id,
            "runId": run_id,
            "workspaceId": authority.workspace_id(),
            "actor": authority.actor(),
            "generationId": launch.generation_id(),
            "workflow": launch.workflow(),
        });
        if let Some(coordinator) = &command.coordinator {
            policy["coordinator"] = to_value(coordinator);
        }
        let policy: AdmissionExecutionBinding = from_value(policy).unwrap();
        publish_admission_execution_policy(&self.stores, &policy).await?;
        Ok(run_id)
    }

    /// Whose the run is, and then the receipt.
    async fn accept(&self, binding: &Binding, run_id: &str) -> Result<SubmissionResult> {
        let authority = self.authority();
        authority.on_run_admitted(run_id).await?;
        authority.verifier().unwrap().verify_run_admitted(run_id).await?;
        Ok(binding.accepted(run_id))
    }

    async fn admit(&self, command: &SubmissionCommand, binding: &Binding) -> SubmissionResult {
        let known = self.admitted.borrow().get(&binding.admission_id).cloned();
        let created = match known.and_then(|(_, known)| known.run_id) {
            Some(run_id) => Ok(run_id),
            None => self.create(command, binding).await,
        };
        let (run_id, settled) = match created {
            Ok(run_id) => (Some(run_id.clone()), self.accept(binding, &run_id).await),
            Err(error) => (None, Err(error)),
        };
        settled.unwrap_or_else(|error| {
            let described = describe_error(&error);
            SubmissionResult::RecoverableFailure {
                admission_id: binding.admission_id.clone(),
                request_id: binding.request_id.clone(),
                run_id,
                failure: AdmissionFailure::new(described.code, described.message),
            }
        })
    }

    async fn verified(&self, admission_id: &str, authority: &dyn SubmissionAuthority) -> Result<SubmissionResult> {
        let known = self.admitted.borrow().get(admission_id).cloned();
        let (command, binding) = known.ok_or_else(unavailable)?;
        authority.authorize(&command).await?;
        let run_id = binding.run_id.clone().unwrap();
        authority.verifier().unwrap().verify_run_admitted(&run_id).await?;
        Ok(binding.accepted(&run_id))
    }
}

fn fresh() -> Binding {
    Binding {
        admission_id: format!("admission_{}", new_id(IdPrefix::Event)),
        request_id: new_id(IdPrefix::Request),
        run_id: None,
    }
}

#[async_trait(?Send)]
impl RetryOperation for Submit {
    fn kind(&self) -> RetryOperationKind {
        RetryOperationKind::RequestSubmit
    }
    fn canonicalize(&self, command: &Json) -> Result<Json> {
        Ok(command.clone())
    }
    async fn prepare(&self, command: Json, context: Rc<dyn RetryContext>) -> Result<Json> {
        let binding = fresh();
        let Json::Object(fields) = to_value(&binding) else {
            unreachable!()
        };
        context.bind(fields).await?;
        Ok(to_value(&self.admit(&from_value(command).unwrap(), &binding).await))
    }
    async fn recover(&self, command: Json, context: Rc<dyn RetryContext>) -> Result<Json> {
        let binding = Binding::read(context.read_binding().await?);
        Ok(to_value(&self.admit(&from_value(command).unwrap(), &binding).await))
    }
}

#[async_trait(?Send)]
impl RetryClaimChecks for Submit {
    async fn verify_accepted(&self, _: Json, binding: Option<JsonObject>, result: Json, _: &str) -> Result<()> {
        if result["state"] == json!("accepted") {
            let admission = Binding::read(binding).admission_id;
            self.verified(&admission, &*self.authority()).await?;
        }
        Ok(())
    }
}

struct Caller(Rc<dyn SubmissionAuthority>);

#[async_trait(?Send)]
impl RetryAuthority for Caller {
    fn principal_id(&self) -> &str {
        &self.0.actor().principal_id
    }
    fn workspace_id(&self) -> &str {
        self.0.workspace_id()
    }
    async fn authorize(&self, command: &Json) -> Result<()> {
        self.0.authorize(&from_value(command.clone()).unwrap()).await
    }
}

pub struct Submissions {
    claims: Rc<RegisteredRetryClaims>,
    operation: Rc<Submit>,
}

impl Submissions {
    pub fn new(stores: &Rc<Stores>, launches: Rc<dyn Launches>, claims: Rc<RegisteredRetryClaims>) -> Rc<Self> {
        let operation = Rc::new(Submit {
            stores: stores.clone(),
            launches,
            authorities: AsyncLocal::new(),
            admitted: RefCell::default(),
        });
        claims.register(operation.clone(), Some(operation.clone())).unwrap();
        Rc::new(Submissions { claims, operation })
    }

    async fn held<T>(&self, authority: Rc<dyn SubmissionAuthority>, work: impl Future<Output = T>) -> T {
        self.operation.authorities.run(Rc::new(authority), work).await
    }
}

#[async_trait(?Send)]
impl RetrySubmissions for Submissions {
    async fn submit_retry(
        &self,
        command: SubmissionCommand,
        retry: RetryOptions,
        authority: Rc<dyn SubmissionAuthority>,
    ) -> Result<RetryResult<SubmissionResult>> {
        let (operation, caller) = (self.operation.clone(), Rc::new(Caller(authority.clone())));
        let claimed = self.claims.execute(operation, to_value(&command), retry, caller);
        let answer = self.held(authority, claimed).await?;
        answer.try_map(|receipt| from_value(receipt).map_err(|_| unavailable()))
    }
}

#[async_trait(?Send)]
impl SubmissionReceipts for Submissions {
    async fn with_retry_authority(&self, authority: Rc<dyn SubmissionAuthority>, work: Work<'_>) -> Result<()> {
        self.held(authority, work()).await
    }
}

#[async_trait(?Send)]
impl SubmissionService for Submissions {
    async fn submit(
        &self,
        command: SubmissionCommand,
        authority: Rc<dyn SubmissionAuthority>,
        retry: Option<RetryOptions>,
    ) -> Result<SubmissionResult> {
        let Some(retry) = retry else {
            authority.authorize(&command).await?;
            let admitted = async { self.operation.admit(&command, &fresh()).await };
            return Ok(self.held(authority.clone(), admitted).await);
        };
        match self.submit_retry(command, retry, authority).await? {
            RetryResult::Resolved { result, .. } => Ok(result),
            pending => {
                let message = "Request admission is in progress; retry later";
                Err(OrreryError::new(ErrorCode::RunState, message).with_details(to_value(&pending)))
            }
        }
    }
    async fn reconcile(&self, admission_id: &str, authority: Rc<dyn SubmissionAuthority>) -> Result<SubmissionResult> {
        self.operation.verified(admission_id, &*authority).await
    }
    async fn inspect(&self, admission_id: &str, authority: Rc<dyn SubmissionAuthority>) -> Result<SubmissionResult> {
        self.operation.verified(admission_id, &*authority).await
    }
    async fn list(&self, authority: Rc<dyn SubmissionAuthority>) -> Result<Vec<SubmissionResult>> {
        let admissions: Vec<String> = self.operation.admitted.borrow().keys().cloned().collect();
        let mut listed = Vec::new();
        for id in admissions {
            listed.push(self.operation.verified(&id, &*authority).await?);
        }
        Ok(listed)
    }
}
