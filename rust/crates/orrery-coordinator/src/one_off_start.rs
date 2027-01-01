//! Starting an approved one-off workflow (#2444; incubating flag `one-off-workflows`, which also needs
//! `coordinator`): a graph the coordinator wrote for one task runs without becoming a workflow.
//!
//! - The graph is checked again (`check_one_off_workflow`) against the configuration in use, which must
//!   still be the generation the person approved it under. The graph must still have the approved
//!   digest, and every published workflow it can reach, through others too, the approved revision.
//! - It is recorded in the workflow-version store alone, under an id made from the action and the
//!   digest (`one_off_workflow_id`), so no list, configuration file or generation ever holds it. The
//!   orchestrator refuses such an id on every start but this one (`orrery_core::workflow::unlisted`).
//! - The run is admitted through the same retry-safe direct admission `runs.admit` uses, as the
//!   approver, with an authority that grants this one graph (`DirectAdmissionAuthority::one_off`).
//!
//! The admission's key is the action's id, so an action starts its graph at most once. A second call
//! for an action answers what the first left behind and never goes on with it: a start that was
//! interrupted stays `Unknown`, and the approval is not used twice.
//!
//! `Refused` is a promise that this action made no run and that none will come of it. Whatever cannot
//! promise that is `Unknown`.
//!
//! From packages/daemon/src/coordinator/one-off-start.ts.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_admission::configuration_generation::ConfigurationGenerations;
use orrery_auth::errors::auth_forbidden;
use orrery_auth::guard::Authorizer;
use orrery_auth::principal::{Grant, Permission, Principal, holds};
use orrery_base::{ErrorCode, Json, JsonObject, LocalBoxFuture, OrreryError, Result, json};
use orrery_control::admission_retry::{AdmissionAuthorities, AdmissionRetryModel, PrincipalAdmissionAuthority};
use orrery_core::workflow::{
    check_one_off_workflow, one_off_definition, one_off_reach, one_off_workflow_id, workflow_revision,
};
use orrery_js::json::{from_value, to_value};
use orrery_model::admission_retry::{RetryLookup, RetryOptions};
use orrery_model::generated::model_run::RunCoordinatorAttribution;
use orrery_model::submission::{
    DirectAdmissionAuthority, DirectAdmissionCommand, DirectAdmissionResult, RunAdmissionVerifier, SubmissionAuthority,
};
use orrery_model::{
    CheckOneOffWorkflowArgs, CoordinatorVia, MutationActor, RunCoordinator, RunOneOff, RunTurnLimit, WorkflowDefinition,
};
use orrery_run::generation::{GenerationMaterial, WorkflowIdentity};
use orrery_run::orchestrator::StartRunOptions;
use orrery_store::WorkflowVersionStore;
use serde::Serialize;

use crate::gateway::helpers::thrown_code;

/// What publishing and starting a workflow through the coordinator need today.
pub const ONE_OFF_START_PERMISSIONS: [Permission; 4] = [
    Permission::CoordinatorUse,
    Permission::ConfigRead,
    Permission::ConfigWrite,
    Permission::RunsStart,
];

#[derive(Clone)]
pub struct OneOffStartInput {
    pub task: String,
    pub graph: IndexMap<String, Json>,
    pub inputs: IndexMap<String, Json>,
    pub turn_limit: RunTurnLimit,
    /// The graph's digest and the configuration generation the person approved.
    pub graph_revision: String,
    pub config_generation: String,
    /// Every published workflow the run can reach, as approved (`checked.workflows`), in any order.
    pub workflows: Vec<WorkflowIdentity>,
    /// Who approved the action. The run is theirs.
    pub approver: MutationActor,
    /// The thread and the action that was approved.
    pub via: CoordinatorVia,
    /// Asked just before the first write, with nothing awaited in between. Fails when the approval has
    /// lapsed or no longer stands; the start is then refused with that error's code and message.
    pub check: Rc<dyn Fn() -> Result<()>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "lowercase", rename_all_fields = "camelCase")]
pub enum OneOffStartAnswer {
    Started {
        run_id: String,
        operation_id: String,
    },
    Refused {
        code: String,
        message: String,
    },
    Unknown {
        message: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        operation_id: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        run_id: Option<String>,
    },
}

/// The approver as their credential stands now. Fails when it is gone.
pub type ApproverPrincipal = Rc<dyn Fn(&MutationActor) -> LocalBoxFuture<'static, Result<Principal>>>;

pub struct OneOffStartOptions {
    pub workspace_id: String,
    pub authorizer: Rc<Authorizer>,
    pub principal: ApproverPrincipal,
    pub admissions: AdmissionRetryModel,
    pub generations: Rc<ConfigurationGenerations>,
    pub workflows: Rc<dyn WorkflowVersionStore>,
    /// Fails while the daemon admits no new work (`new_admission_fence`).
    pub admission_open: Option<Rc<dyn Fn() -> Result<()>>>,
}

const UNKNOWN: &str = "the start was interrupted, so whether the one-off workflow runs is not known; look for its run";

fn unknown() -> OneOffStartAnswer {
    OneOffStartAnswer::Unknown {
        message: UNKNOWN.to_owned(),
        operation_id: None,
        run_id: None,
    }
}

fn invalid(message: &str) -> OrreryError {
    OrreryError::new(ErrorCode::WorkflowInvalid, message)
}

/// The authority of an approved action: its approver's, for exactly its graph.
#[derive(Clone)]
struct ActionAuthority {
    approver: PrincipalAdmissionAuthority,
    one_off: RunOneOff,
}

#[async_trait(?Send)]
impl DirectAdmissionAuthority for ActionAuthority {
    fn workspace_id(&self) -> &str {
        self.approver.workspace_id()
    }

    fn actor(&self) -> &MutationActor {
        self.approver.actor()
    }

    fn one_off(&self) -> Option<&RunOneOff> {
        Some(&self.one_off)
    }

    async fn authorize(&self, command: &DirectAdmissionCommand) -> Result<()> {
        self.approver.authorize(command).await
    }

    async fn on_run_admitted(&self, run_id: &str) -> Result<()> {
        self.approver.on_run_admitted(run_id).await
    }

    fn verifier(&self) -> Option<&dyn RunAdmissionVerifier> {
        self.approver.verifier()
    }
}

/// The same without the approver's grants, which may be gone by now. It authorizes no claim it finds.
struct Ungranted(ActionAuthority);

#[async_trait(?Send)]
impl DirectAdmissionAuthority for Ungranted {
    fn workspace_id(&self) -> &str {
        self.0.workspace_id()
    }

    fn actor(&self) -> &MutationActor {
        self.0.actor()
    }

    fn one_off(&self) -> Option<&RunOneOff> {
        self.0.one_off()
    }

    async fn authorize(&self, _: &DirectAdmissionCommand) -> Result<()> {
        Err(auth_forbidden())
    }

    async fn on_run_admitted(&self, run_id: &str) -> Result<()> {
        self.0.on_run_admitted(run_id).await
    }

    fn verifier(&self) -> Option<&dyn RunAdmissionVerifier> {
        self.0.verifier()
    }
}

/// What a lookup of the action's key is made with.
struct Lookup<'a> {
    authority: &'a ActionAuthority,
    granted: bool,
}

#[async_trait(?Send)]
impl AdmissionAuthorities for Lookup<'_> {
    fn principal_id(&self) -> &str {
        &self.authority.actor().principal_id
    }

    fn workspace_id(&self) -> &str {
        self.authority.workspace_id()
    }

    async fn check(&self) -> Result<()> {
        if self.granted {
            (self.authority.approver.principal)().await?;
        }
        Ok(())
    }

    async fn request(&self) -> Result<Rc<dyn SubmissionAuthority>> {
        Err(OrreryError::new(
            ErrorCode::NotSupported,
            "a one-off workflow submits no requests",
        ))
    }

    async fn direct(&self) -> Result<Rc<dyn DirectAdmissionAuthority>> {
        let authority = self.authority.clone();
        Ok(if self.granted {
            Rc::new(authority)
        } else {
            Rc::new(Ungranted(authority))
        })
    }
}

/// Every clone is the same start.
#[derive(Clone)]
pub struct OneOffStart(Rc<OneOffStartOptions>);

impl OneOffStart {
    pub fn new(options: OneOffStartOptions) -> Self {
        OneOffStart(Rc::new(options))
    }

    pub async fn start(&self, input: &OneOffStartInput) -> OneOffStartAnswer {
        // The grants beyond `runs.start` are what the start needs. The run, once made, is driven under
        // the same authority as any admitted run.
        let starting = Rc::new(Cell::new(true));
        let answer = Start::new(&self.0, input, starting.clone()).answer().await;
        starting.set(false);
        answer
    }
}

/// One call for one approved action.
struct Start<'a> {
    options: &'a OneOffStartOptions,
    input: &'a OneOffStartInput,
    idempotency_key: String,
    authority: ActionAuthority,
}

impl<'a> Start<'a> {
    fn new(options: &'a OneOffStartOptions, input: &'a OneOffStartInput, starting: Rc<Cell<bool>>) -> Self {
        let actor = MutationActor {
            credential_id: input.approver.credential_id.clone(),
            ..MutationActor::new(input.approver.principal_id.clone())
        };
        let (approver, live) = (input.approver.clone(), options.principal.clone());
        let principal = move || -> LocalBoxFuture<'static, Result<Principal>> {
            let (now, starting) = (live(&approver), starting.clone());
            Box::pin(async move {
                let now = now.await?;
                let may_start = now.scope.workflows == Grant::All
                    && ONE_OFF_START_PERMISSIONS
                        .into_iter()
                        .all(|permission| holds(&now, permission));
                if starting.get() && !may_start {
                    return Err(auth_forbidden());
                }
                Ok(now)
            })
        };
        Start {
            options,
            input,
            idempotency_key: format!("one-off:{}", input.via.action),
            authority: ActionAuthority {
                approver: PrincipalAdmissionAuthority {
                    workspace_id: options.workspace_id.clone(),
                    actor,
                    principal: Rc::new(principal),
                    authorizer: options.authorizer.clone(),
                },
                one_off: RunOneOff {
                    task: input.task.clone(),
                    graph_revision: input.graph_revision.clone(),
                },
            },
        }
    }

    async fn principal(&self) -> Result<Principal> {
        (self.authority.approver.principal)().await
    }

    async fn find(&self, granted: bool) -> Result<RetryLookup<Json>> {
        let lookup = Lookup {
            authority: &self.authority,
            granted,
        };
        self.options.admissions.find(&self.idempotency_key, &lookup).await
    }

    /// What this action's key already holds; `None` when nothing was ever claimed under it.
    async fn earlier(&self) -> Result<Option<OneOffStartAnswer>> {
        Ok(match self.find(true).await? {
            RetryLookup::Absent => None,
            RetryLookup::Found(found) => {
                let receipt = found.result().and_then(|receipt| from_value(receipt.clone()).ok());
                Some(answer(found.operation_id(), receipt))
            }
        })
    }

    /// Whether nothing was ever claimed under this action's key, asked without the approver's grants.
    /// It says nothing more about a claim it finds.
    async fn unclaimed(&self) -> bool {
        matches!(self.find(false).await, Ok(RetryLookup::Absent))
    }

    /// After a failure: what the key holds, and `Refused` only when it is known to hold nothing.
    async fn failed(&self, error: &OrreryError) -> OneOffStartAnswer {
        match self.earlier().await {
            Ok(found) => found.unwrap_or_else(|| refusal(error)),
            Err(_) if self.unclaimed().await => refusal(error),
            Err(_) => unknown(),
        }
    }

    async fn answer(&self) -> OneOffStartAnswer {
        if let Err(error) = self.principal().await {
            return self.failed(&error).await;
        }
        match self.earlier().await {
            Ok(Some(before)) => return before,
            Ok(None) => {}
            Err(_) => return unknown(),
        }
        match self.admit().await {
            Ok(answer) => answer,
            // From the claim on, a run may exist.
            Err(error) => self.failed(&error).await,
        }
    }

    async fn admit(&self) -> Result<OneOffStartAnswer> {
        let (options, input) = (self.options, self.input);
        if let Some(open) = &options.admission_open {
            open()?;
        }
        let generations = &options.generations;
        let (definition, launch) = generations
            .capture_unlisted(|material| self.definition(material))
            .await?;
        let coordinator = RunCoordinator {
            workspace_id: options.workspace_id.clone(),
            thread_id: input.via.coordinator.clone(),
            action_id: input.via.action.clone(),
            attribution: RunCoordinatorAttribution::Verified,
        };
        let one_off = &self.authority.one_off;
        let vars: JsonObject = input.inputs.clone().into_iter().collect();
        launch
            .validate_start_run(StartRunOptions {
                actor: Some(self.authority.actor().clone()),
                vars: Some(vars.clone()),
                coordinator: Some(coordinator.clone()),
                one_off: Some(one_off.clone()),
                turn_limit: Some(input.turn_limit.clone()),
                ..StartRunOptions::default()
            })
            .await?;
        self.principal().await?;
        let workflow = launch.workflow();
        let command = DirectAdmissionCommand {
            workflow_id: workflow.id.clone(),
            workflow_version: Some(workflow.version.clone()),
            expected_workflow_revision: Some(workflow.revision.clone()),
            expected_config_generation: Some(launch.generation_id().to_owned()),
            vars: Some(vars),
            coordinator: Some(coordinator),
            one_off: Some(one_off.clone()),
            turn_limit: Some(input.turn_limit.clone()),
            ..DirectAdmissionCommand::default()
        };
        (input.check)()?;
        options.workflows.put(&definition).await?;
        let retry = RetryOptions {
            idempotency_key: Some(self.idempotency_key.clone()),
        };
        let authority = Rc::new(self.authority.clone());
        let admitted = options.admissions.admit_retry(&command, retry, authority).await?;
        Ok(answer(admitted.operation_id(), admitted.result().cloned()))
    }

    /// The graph as a workflow, when it and all it can reach are still what was approved.
    fn definition(&self, material: &Rc<GenerationMaterial>) -> Result<WorkflowDefinition> {
        let input = self.input;
        if material.snapshot.id != input.config_generation {
            return Err(OrreryError::new(
                ErrorCode::ConfigStale,
                "the configuration changed since this one-off workflow was approved; propose it again",
            ));
        }
        let context = self.options.generations.one_off_context(material);
        let args = CheckOneOffWorkflowArgs {
            graph: input.graph.clone(),
            inputs: input.inputs.clone(),
        };
        let check = check_one_off_workflow(&args, &context);
        let Some(checked) = check.checked else {
            let errors = &check.validation.errors;
            let first = errors.first();
            let said = first.map_or_else(String::new, |first| format!(": {} {}", first.path, first.message));
            return Err(invalid(&format!("the one-off workflow is not valid{said}"))
                .with_details(json!({ "errors": to_value(errors) })));
        };
        if checked.revision != input.graph_revision {
            return Err(invalid("this is not the one-off workflow that was approved"));
        }
        let reached = one_off_reach(&checked.graph, &*context.workflow).reached;
        let reached: Vec<_> = reached
            .iter()
            .map(|reached| WorkflowIdentity {
                id: reached.definition.id.clone(),
                version: reached.definition.version.clone(),
                revision: workflow_revision(&reached.definition),
            })
            .collect();
        if by_id(&reached) != by_id(&input.workflows) {
            return Err(invalid(
                "a published workflow it runs changed since this one-off workflow was approved; propose it again",
            ));
        }
        let id = one_off_workflow_id(&input.via.action, &input.graph_revision);
        Ok(one_off_definition(&checked.graph, &id, &input.task))
    }
}

fn by_id(workflows: &[WorkflowIdentity]) -> HashMap<&str, (&str, &str)> {
    workflows
        .iter()
        .map(|workflow| (&*workflow.id, (&*workflow.version, &*workflow.revision)))
        .collect()
}

fn refusal(error: &OrreryError) -> OneOffStartAnswer {
    match thrown_code(error) {
        Some(code) => OneOffStartAnswer::Refused {
            code: code.to_owned(),
            message: error.message().to_owned(),
        },
        None => OneOffStartAnswer::Refused {
            code: ErrorCode::RunState.as_str().to_owned(),
            message: "the one-off workflow could not be started".to_owned(),
        },
    }
}

/// What the receipt under the action's key says, when there is one that can be read.
fn answer(operation_id: &str, receipt: Option<DirectAdmissionResult>) -> OneOffStartAnswer {
    let run_id = match receipt {
        Some(DirectAdmissionResult::Accepted { run_id, .. }) => {
            return OneOffStartAnswer::Started {
                run_id,
                operation_id: operation_id.to_owned(),
            };
        }
        // A `run.admit` hook's refusal is recorded as final by admission: the reserved run never exists.
        Some(DirectAdmissionResult::RecoverableFailure { failure, .. }) if failure.code == ErrorCode::HookRefused => {
            return OneOffStartAnswer::Refused {
                code: failure.code.as_str().to_owned(),
                message: failure.message,
            };
        }
        Some(DirectAdmissionResult::RecoverableFailure { run_id, .. }) => run_id,
        _ => None,
    };
    OneOffStartAnswer::Unknown {
        message: UNKNOWN.to_owned(),
        operation_id: Some(operation_id.to_owned()),
        run_id,
    }
}
