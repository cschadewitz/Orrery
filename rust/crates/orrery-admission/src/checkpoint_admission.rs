//! Retry-safe admission of checkpoint attempts (#357), from packages/engine/src/checkpoint-admission.ts
//! and modeled on direct-run admission: one retry claim (`run.recover`) binds a reserved run id before
//! anything is written, so a replayed request returns the same attempt and a lost response never starts a
//! second one. Execution is a separate attachment, under the same bounded first-attachment policy as a
//! direct run.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AsyncLocal, ErrorCode, Json, JsonObject, OrreryError, Result, json};
use orrery_core::canonical_json_unbounded;
use orrery_js::json::{self, to_value};
use orrery_model::admission_retry::{
    RetryAuthority, RetryClaims, RetryContext, RetryOperation, RetryOperationKind, RetryOptions, RetryResult,
};
use orrery_model::submission::{AdmissionFailure, RunAdmissionVerifier};
use orrery_model::{MutationActor, OrreryEventPayload, RecoveryKind, RecoveryReadiness, RunCreated};
use orrery_run::generation::WorkflowIdentity;
use orrery_run::orchestrator::{CheckpointAttemptOptions, Orchestrator};
use orrery_schema::Parse as _;
use orrery_store::{EventRange, Stores};
use orrery_sys::crypto::random_uuid;
use serde::{Deserialize, Serialize};

use crate::admission_execution::{
    AdmissionExecutionBinding, AdmissionExecutionBindingActor, AdmissionExecutionBindingKind, Identity,
    complete_admission_execution_policy, require_admission_execution_policy, reserve_admission_execution_policy,
};
use crate::admission_retry::{RegisteredRetryClaims, RetryClaimChecks};
use crate::checkpoint_attempt::checkpoint_blocked;
use crate::checkpoint_attempts::checkpoint_attempts;
use crate::generated::checkpoint_admission::{Binding, CHECKPOINT_ADMISSION_COMMAND_SCHEMA, MATERIAL_SCHEMA};
use crate::recovery_preview::{RecoveryPreviewOptions, preview_recovery};

pub use crate::generated::checkpoint_admission::CheckpointAdmissionCommand;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "kebab-case", rename_all_fields = "camelCase")]
pub enum CheckpointAdmissionResult {
    Accepted {
        admission_id: String,
        run_id: String,
        source_run_id: String,
    },
    RecoverableFailure {
        admission_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        run_id: Option<String>,
        failure: AdmissionFailure,
    },
}

#[async_trait(?Send)]
pub trait CheckpointAdmissionAuthority {
    fn workspace_id(&self) -> &str;
    fn actor(&self) -> &MutationActor;
    /// May this principal start a checkpoint attempt of the command's run?
    async fn authorize(&self, command: &CheckpointAdmissionCommand) -> Result<()>;
    async fn on_run_admitted(&self, run_id: &str) -> Result<()>;
    /// Verify existing exact durable ownership without attributing or repairing it.
    fn verifier(&self) -> Option<&dyn RunAdmissionVerifier> {
        None
    }
}

/// What an attempt was prepared with: its source's recorded configuration, workflow and request.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Material {
    command: CheckpointAdmissionCommand,
    actor: MutationActor,
    workspace_id: String,
    #[serde(flatten)]
    pinned: Pinned,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Pinned {
    generation_id: String,
    workflow: WorkflowIdentity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    request_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    work_item_id: Option<String>,
}

fn unavailable() -> OrreryError {
    OrreryError::new(ErrorCode::RunState, "Checkpoint admission is unavailable")
}

/// The receipt of an admission that has to be looked at again.
fn incomplete(binding: &Binding) -> CheckpointAdmissionResult {
    CheckpointAdmissionResult::RecoverableFailure {
        admission_id: binding.admission_id.clone(),
        run_id: Some(binding.run_id.clone()),
        failure: AdmissionFailure::new(
            ErrorCode::RunState,
            "Checkpoint admission is incomplete; reconcile the original admission",
        ),
    }
}

fn read_command(command: &Json) -> Result<CheckpointAdmissionCommand> {
    json::from_value(command.clone()).map_err(|_| unavailable())
}

fn policy_binding(binding: &Binding, material: &Material) -> Result<AdmissionExecutionBinding> {
    let MutationActor {
        principal_id,
        credential_id,
        via: None,
    } = material.actor.clone()
    else {
        // A policy binds a principal and its credential; it has no place for a daemon-side caller. A
        // plain error, like the schema's own: the admission is left to reconcile.
        return Err(OrreryError::plain(
            "an admission policy names a principal and its credential only",
        ));
    };
    let workflow = material.pinned.workflow.clone();
    Ok(AdmissionExecutionBinding {
        kind: AdmissionExecutionBindingKind::Direct,
        admission_id: binding.admission_id.clone(),
        run_id: binding.run_id.clone(),
        workspace_id: material.workspace_id.clone(),
        actor: AdmissionExecutionBindingActor {
            principal_id,
            credential_id,
        },
        generation_id: material.pinned.generation_id.clone(),
        workflow: Identity {
            id: workflow.id,
            version: workflow.version,
            revision: workflow.revision,
        },
        request_id: given(&material.pinned.request_id),
        work_item_id: given(&material.pinned.work_item_id),
        origin: None,
        coordinator: None,
        collaboration: None,
        git_ref: None,
        git_ref_object: None,
    })
}

/// A text, unless it is empty.
fn given(text: &Option<String>) -> Option<String> {
    text.clone().filter(|text| !text.is_empty())
}

struct Recover {
    orchestrator: Rc<dyn Orchestrator>,
    authorities: AsyncLocal<Rc<dyn CheckpointAdmissionAuthority>>,
}

impl Recover {
    fn authority(&self) -> Result<Rc<dyn CheckpointAdmissionAuthority>> {
        Ok((*self.authorities.get().ok_or_else(unavailable)?).clone())
    }

    fn stores(&self) -> &Rc<Stores> {
        self.orchestrator.stores()
    }

    /// Read-only: the source can be recovered from this checkpoint by this principal, and it recorded
    /// the configuration the attempt is pinned to. Repeated, under the source's lease, when the attempt
    /// is created.
    async fn validate(&self, command: &CheckpointAdmissionCommand) -> Result<Pinned> {
        let options = RecoveryPreviewOptions {
            checkpoint: command.checkpoint.clone(),
            principal_id: Some(self.authority()?.actor().principal_id.clone()),
            ..RecoveryPreviewOptions::default()
        };
        let assessment = preview_recovery(self.stores(), &command.run_id, options).await?;
        let option = assessment
            .options
            .iter()
            .find(|option| option.kind == RecoveryKind::CheckpointAttempt);
        if option.is_none_or(|option| option.readiness == RecoveryReadiness::Blocked) {
            return Err(checkpoint_blocked(&command.run_id, option));
        }
        let run = self.orchestrator.get_state(&command.run_id).await?.run;
        let Some(provenance) = run.provenance else {
            return Err(OrreryError::new(
                ErrorCode::NotSupported,
                "a run that recorded no configuration generation cannot be recovered through admission",
            ));
        };
        Ok(Pinned {
            generation_id: provenance.config_generation,
            workflow: WorkflowIdentity {
                id: provenance.workflow.id,
                version: provenance.workflow.version,
                revision: provenance.workflow.revision,
            },
            request_id: given(&run.request_id),
            work_item_id: given(&run.work_item_id),
        })
    }

    async fn resume(
        &self,
        binding: &Binding,
        command: &CheckpointAdmissionCommand,
        context: &dyn RetryContext,
    ) -> Result<CheckpointAdmissionResult> {
        let material = self.material(binding, command).await?;
        context.reauthorize().await?;
        if self.find_run(binding, &material).await? {
            // Created, possibly interrupted before its policy was published: finish the publish this
            // admission reserved before creating the run, or verify the published one.
            context.reauthorize().await?;
            complete_admission_execution_policy(self.stores(), &policy_binding(binding, &material)?).await?;
            return self.accept(binding, context, &material).await;
        }
        // A private record without run.created: do not guess what it started.
        if self.stores().execution.get_inputs(&binding.run_id).await?.is_some() {
            return Ok(incomplete(binding));
        }
        self.admit(context, binding, &material).await
    }

    async fn admit(
        &self,
        context: &dyn RetryContext,
        binding: &Binding,
        material: &Material,
    ) -> Result<CheckpointAdmissionResult> {
        let error = match self.create(context, binding, material).await {
            Ok(accepted) => return Ok(accepted),
            Err(error) => error,
        };
        // A refusal before anything was written is the caller's answer, not a reconciliation. A
        // reservation already names this attempt: only reconciling (or retiring) it ends it.
        if error.is_orrery() && self.nothing_written(binding, &material.command.run_id).await? {
            return Err(error);
        }
        Ok(incomplete(binding))
    }

    async fn nothing_written(&self, binding: &Binding, source_run_id: &str) -> Result<bool> {
        let stores = self.stores();
        Ok(stores.events.last_seq(&binding.run_id).await?.is_none()
            && stores.execution.get_inputs(&binding.run_id).await?.is_none()
            && !checkpoint_attempts(&*stores.execution, source_run_id)
                .await?
                .iter()
                .any(|attempt| attempt.run_id == binding.run_id))
    }

    async fn create(
        &self,
        context: &dyn RetryContext,
        binding: &Binding,
        material: &Material,
    ) -> Result<CheckpointAdmissionResult> {
        context.reauthorize().await?;
        // The policy's first phase, before the run exists: an interruption between the run's creation
        // and its policy leaves a publish recovery may finish, not a stranded run.
        reserve_admission_execution_policy(self.stores(), &policy_binding(binding, material)?).await?;
        let attempt = CheckpointAttemptOptions {
            run_id: material.command.run_id.clone(),
            checkpoint: material.command.checkpoint.clone(),
            actor: Some(material.actor.clone()),
            admission_run_id: Some(binding.run_id.clone()),
            direct_admission_id: Some(binding.admission_id.clone()),
        };
        let run_id = self.orchestrator.start_checkpoint_attempt(attempt).await?;
        if run_id != binding.run_id || !self.find_run(binding, material).await? {
            return Err(unavailable());
        }
        context.reauthorize().await?;
        complete_admission_execution_policy(self.stores(), &policy_binding(binding, material)?).await?;
        self.accept(binding, context, material).await
    }

    async fn find_run(&self, binding: &Binding, material: &Material) -> Result<bool> {
        let events = &self.stores().events;
        let first = EventRange {
            limit: Some(1),
            ..EventRange::default()
        };
        let Some(first) = events.read_range(&binding.run_id, first).await?.into_iter().next() else {
            return Ok(false);
        };
        if !matches!(first.payload, OrreryEventPayload::RunCreated(_)) || first.execution_payload_ref.is_none() {
            return Err(unavailable());
        }
        let sync = events.event_sync().ok_or_else(unavailable)?;
        let original = sync.synchronize_event(&first).await?;
        match &original.payload {
            OrreryEventPayload::RunCreated(created) if records(created, binding, material) => Ok(true),
            _ => Err(unavailable()),
        }
    }

    async fn material(&self, binding: &Binding, command: &CheckpointAdmissionCommand) -> Result<Material> {
        let raw = self.stores().execution.get_generation(&binding.material_id).await?;
        let material = raw.and_then(|raw| MATERIAL_SCHEMA.read::<Material>(&raw).ok());
        let material = material.ok_or_else(unavailable)?;
        let authority = self.authority()?;
        if material.actor.principal_id != authority.actor().principal_id
            || material.workspace_id != authority.workspace_id()
            || material.command != *command
        {
            return Err(unavailable());
        }
        Ok(material)
    }

    async fn verify(&self, binding: &Binding, command: &CheckpointAdmissionCommand) -> Result<()> {
        let material = self.material(binding, command).await?;
        let authority = self.authority()?;
        authority.authorize(command).await?;
        if !self.find_run(binding, &material).await? {
            return Err(unavailable());
        }
        require_admission_execution_policy(self.stores(), &policy_binding(binding, &material)?).await?;
        let verifier = authority.verifier().ok_or_else(unavailable)?;
        verifier.verify_run_admitted(&binding.run_id).await?;
        authority.authorize(command).await
    }

    async fn accept(
        &self,
        binding: &Binding,
        context: &dyn RetryContext,
        material: &Material,
    ) -> Result<CheckpointAdmissionResult> {
        context.reauthorize().await?;
        require_admission_execution_policy(self.stores(), &policy_binding(binding, material)?).await?;
        context.reauthorize().await?;
        let authority = self.authority()?;
        authority.on_run_admitted(&binding.run_id).await?;
        let verifier = authority.verifier().ok_or_else(unavailable)?;
        verifier.verify_run_admitted(&binding.run_id).await?;
        context.reauthorize().await?;
        // The enclosing retry journal commits this receipt before any adapter may attach execution.
        Ok(CheckpointAdmissionResult::Accepted {
            admission_id: binding.admission_id.clone(),
            run_id: binding.run_id.clone(),
            source_run_id: material.command.run_id.clone(),
        })
    }
}

/// Whether a run's authenticated creation is the attempt this admission reserved.
fn records(root: &RunCreated, binding: &Binding, material: &Material) -> bool {
    let pinned = &material.pinned;
    root.direct_admission_id.as_ref() == Some(&binding.admission_id)
        && root
            .actor
            .as_ref()
            .is_some_and(|actor| actor.principal_id == material.actor.principal_id)
        && root.workflow_id == pinned.workflow.id
        && root.workflow_version == pinned.workflow.version
        && root.parent_run_id.as_ref().is_none_or(String::is_empty)
        && root.request_id == pinned.request_id
        && root.work_item_id == pinned.work_item_id
        && root.checkpoint.as_ref().map(|seed| &seed.run_id) == Some(&material.command.run_id)
        && root.provenance.as_ref().map(|recorded| &recorded.config_generation) == Some(&pinned.generation_id)
}

#[async_trait(?Send)]
impl RetryOperation for Recover {
    fn kind(&self) -> RetryOperationKind {
        RetryOperationKind::RunRecover
    }

    fn canonicalize(&self, command: &Json) -> Result<Json> {
        let parsed = CHECKPOINT_ADMISSION_COMMAND_SCHEMA
            .safe_parse(command)
            .map_err(|_| OrreryError::new(ErrorCode::ConfigInvalid, "Invalid checkpoint admission"))?;
        json::parse(&canonical_json_unbounded(&parsed)).map_err(OrreryError::foreign)
    }

    fn validates_fresh(&self) -> bool {
        true
    }

    async fn validate_fresh(&self, command: Json) -> Result<()> {
        self.validate(&read_command(&command)?).await.map(drop)
    }

    async fn prepare(&self, command: Json, context: Rc<dyn RetryContext>) -> Result<Json> {
        let command = read_command(&command)?;
        let pinned = self.validate(&command).await?;
        let binding = Binding {
            admission_id: format!("checkpoint_{}", random_uuid()),
            run_id: format!("run_{}", random_uuid()),
            material_id: format!("checkpoint-material-{}", random_uuid()),
        };
        let authority = self.authority()?;
        // Bind before any admission effects: an interrupted reservation stays recoverable and never
        // substitutes a different run.
        let Json::Object(fields) = to_value(&binding) else {
            return Err(unavailable());
        };
        context.bind(fields).await?;
        let material = Material {
            command,
            actor: authority.actor().clone(),
            workspace_id: authority.workspace_id().to_owned(),
            pinned,
        };
        let execution = &self.stores().execution;
        execution
            .put_generation(&binding.material_id, to_value(&material))
            .await?;
        Ok(to_value(&self.admit(&*context, &binding, &material).await?))
    }

    async fn recover(&self, command: Json, context: Rc<dyn RetryContext>) -> Result<Json> {
        let command = read_command(&command)?;
        let binding = Binding::parse(&Json::Object(context.read_binding().await?.unwrap_or_default()))?;
        let recovered = self.resume(&binding, &command, &*context).await;
        Ok(to_value(&recovered.unwrap_or_else(|_| incomplete(&binding))))
    }
}

#[async_trait(?Send)]
impl RetryClaimChecks for Recover {
    async fn verify_accepted(
        &self,
        command: Json,
        binding: Option<JsonObject>,
        result: Json,
        operation_id: &str,
    ) -> Result<()> {
        let text = |name: &str| result.get(name).and_then(Json::as_str);
        if text("state") != Some("accepted") {
            return Ok(());
        }
        let (Some(admission_id), Some(run_id)) = (text("admissionId"), text("runId")) else {
            return Err(unavailable());
        };
        let binding = binding.and_then(|binding| Binding::parse(&Json::Object(binding)).ok());
        let binding = binding.filter(|binding| binding.admission_id == admission_id && binding.run_id == run_id);
        let verified = match (binding, read_command(&command)) {
            (Some(binding), Ok(command)) => self.verify(&binding, &command).await.is_ok(),
            _ => false,
        };
        if verified {
            return Ok(());
        }
        Err(OrreryError::new(
            ErrorCode::RunState,
            "Checkpoint admission acceptance is unavailable; inspect the original admission",
        )
        .with_details(json!({ "operationId": operation_id, "admissionId": admission_id, "runId": run_id })))
    }
}

/// The caller's authority as the claim store sees it.
struct Caller(Rc<dyn CheckpointAdmissionAuthority>);

#[async_trait(?Send)]
impl RetryAuthority for Caller {
    fn principal_id(&self) -> &str {
        &self.0.actor().principal_id
    }

    fn workspace_id(&self) -> &str {
        self.0.workspace_id()
    }

    async fn authorize(&self, command: &Json) -> Result<()> {
        self.0.authorize(&read_command(command)?).await
    }
}

pub struct CheckpointAdmissionService {
    retries: Rc<RegisteredRetryClaims>,
    operation: Rc<Recover>,
}

impl CheckpointAdmissionService {
    pub fn new(orchestrator: Rc<dyn Orchestrator>, retries: Rc<RegisteredRetryClaims>) -> Result<Self> {
        let operation = Rc::new(Recover {
            orchestrator,
            authorities: AsyncLocal::new(),
        });
        retries.register(operation.clone(), Some(operation.clone()))?;
        Ok(Self { retries, operation })
    }

    /// Start a checkpoint attempt (created, not driven) once per retry key.
    pub async fn start_attempt(
        &self,
        command: &CheckpointAdmissionCommand,
        retry: RetryOptions,
        authority: Rc<dyn CheckpointAdmissionAuthority>,
    ) -> Result<RetryResult<CheckpointAdmissionResult>> {
        let caller = Rc::new(Caller(authority.clone()));
        let started = self
            .retries
            .execute(self.operation.clone(), to_value(command), retry, caller);
        receipt(self.operation.authorities.run(Rc::new(authority), started).await?)
    }

    /// An admission's receipt, verified against its run and policy when it was accepted. Writes nothing.
    pub async fn inspect(
        &self,
        operation_id: &str,
        authority: Rc<dyn CheckpointAdmissionAuthority>,
    ) -> Result<RetryResult<CheckpointAdmissionResult>> {
        let caller = Caller(authority.clone());
        let inspected = async {
            self.owned(operation_id, &caller).await?;
            self.retries.inspect(operation_id, &caller).await
        };
        receipt(self.operation.authorities.run(Rc::new(authority), inspected).await?)
    }

    /// Finish an admission that returned a recoverable failure: create its reserved attempt if it is
    /// still the source's pending reservation, or keep failing if that reservation was retired.
    pub async fn reconcile(
        &self,
        operation_id: &str,
        authority: Rc<dyn CheckpointAdmissionAuthority>,
    ) -> Result<RetryResult<CheckpointAdmissionResult>> {
        let caller = Rc::new(Caller(authority.clone()));
        let reconciled = async {
            self.owned(operation_id, &caller).await?;
            self.retries.reconcile(operation_id, caller).await
        };
        receipt(self.operation.authorities.run(Rc::new(authority), reconciled).await?)
    }

    async fn owned(&self, operation_id: &str, caller: &Caller) -> Result<()> {
        let kind = self
            .retries
            .operation_kind(operation_id, caller.principal_id(), caller.workspace_id())
            .await?;
        if kind == RetryOperationKind::RunRecover {
            Ok(())
        } else {
            Err(unavailable())
        }
    }
}

fn receipt(answer: RetryResult<Json>) -> Result<RetryResult<CheckpointAdmissionResult>> {
    answer.try_map(|receipt| json::from_value(receipt).map_err(|_| unavailable()))
}
