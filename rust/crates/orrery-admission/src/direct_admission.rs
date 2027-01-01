//! Prompt direct-run receipts, from packages/engine/src/direct-admission.ts. Execution is a
//! separate, currently authorized attachment.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AsyncLocal, ErrorCode, Json, JsonObject, LocalBoxFuture, OrreryError, Result, json};
use orrery_core::{canonical_json, canonical_json_unbounded};
use orrery_js::json::{self, to_value};
use orrery_js::string::slice;
use orrery_model::admission_retry::{
    RetryAuthority, RetryClaims, RetryContext, RetryOperation, RetryOperationKind, RetryOptions, RetryResult,
};
use orrery_model::submission::{
    AdmissionFailure, DirectAdmissionAuthority, DirectAdmissionCommand, DirectAdmissionResult, GitRefAllowance,
};
use orrery_model::{MutationActor, OrreryEventPayload, RunCreated};
use orrery_run::generation::WorkflowIdentity;
use orrery_run::orchestrator::StartRunOptions;
use orrery_run::workspace::{git_ref_allowance_valid, git_ref_moved, is_git_ref_moved};
use orrery_schema::Parse as _;
use orrery_store::{EventRange, ExecutionInputs, Stores};
use orrery_sys::crypto::random_uuid;
use serde::{Deserialize, Serialize};

use crate::admission_execution::{
    AdmissionExecutionBinding, AdmissionExecutionBindingActor, AdmissionExecutionBindingKind, Identity,
    complete_admission_execution_policy, require_admission_execution_policy, reserve_admission_execution_policy,
};
use crate::admission_retry::{RegisteredRetryClaims, RetryClaimChecks};
use crate::generated::direct_admission::{
    Binding, DIRECT_ADMISSION_COMMAND_SCHEMA, MATERIAL_SCHEMA, Refusal, RefusalCode,
};
use crate::launch::{CapturedLaunch, LaunchSelection, Launches, RecordedLaunch, by_own_coordinator};

/// What an admission was prepared with. Creation, replay and recovery all work from it, never from
/// a later lookup.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Material {
    command: DirectAdmissionCommand,
    actor: MutationActor,
    workspace_id: String,
    generation_id: String,
    workflow: WorkflowIdentity,
    /// The object `command.git_ref` named when this admission checked it (#883).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    git_ref_object: Option<String>,
    /// The authority's `git_ref_allowance` (#1852) when this admission was prepared: trusted
    /// composition allowed `command.git_ref` naming exactly `command.expected_git_ref_object` for
    /// this admission alone. Both halves are recorded; creation, replay and recovery need an
    /// authority carrying the same pair. An older worker ignores the field and provisions without
    /// it, so the allowlist refuses the ref: it fails closed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    git_ref_allowance: Option<GitRefAllowance>,
}

/// A final refusal for an admission's reserved run (#956): the ref it pinned moved before the run
/// could be created. It is recorded as the reserved run's private inputs record, under this
/// workflow id, with the refusal as its only vars. Every version of this service that reserves run
/// ids already treats an inputs record without `run.created` as "never create this run here"
/// (`recover` answers the reconcile failure, and `Orchestrator::start_run` refuses a reserved id
/// that has one), so an older worker on the same store after a rollback still never creates the
/// run; this version also reads it back as the final refusal. One write-once record: the refusal is
/// durable exactly when it is reported.
///
/// The move can also be found later, when provisioning fetches the ref, after `start_run` has
/// already written the run's own inputs record. That record is the same fence for every version, so
/// the refusal is then kept beside it, write-once under the material's id, and is read only while
/// that fence stands.
///
/// `HOOK_REFUSED` (#1940, experimental flag `hooks`): a `run.admit` gate refused the reserved run.
/// `start_run` asks the gate before it writes anything of the run, so this record is the only thing
/// written for it; its message is the refusal's fixed text, naming the gate.
const REFUSED_WORKFLOW: &str = "orca:refused-admission"; // rename-keep: recorded in stored run inputs and compared on read

fn refusal_id(binding: &Binding) -> String {
    format!("{}-refused", binding.material_id)
}

fn unavailable() -> OrreryError {
    OrreryError::new(ErrorCode::RunState, "Direct admission is unavailable")
}

/// A fence's receipt, bound like any admission: stable for its operation, so a replay answers the
/// same.
async fn fenced(context: &dyn RetryContext) -> Result<Json> {
    let admission_id = format!("fence_{}", context.operation_id());
    if context.read_binding().await?.is_none() {
        let mut binding = JsonObject::new();
        binding.insert("admissionId".into(), admission_id.clone().into());
        binding.insert("fence".into(), true.into());
        context.bind(binding).await?;
    }
    Ok(to_value(&DirectAdmissionResult::Fenced { admission_id }))
}

/// The receipt of an admission that has to be looked at again.
fn incomplete(binding: &Binding) -> DirectAdmissionResult {
    refusal(
        binding,
        ErrorCode::RunState,
        "Direct admission is incomplete; reconcile the original admission",
    )
}

fn refusal(binding: &Binding, code: ErrorCode, message: &str) -> DirectAdmissionResult {
    DirectAdmissionResult::RecoverableFailure {
        admission_id: binding.admission_id.clone(),
        run_id: Some(binding.run_id.clone()),
        failure: AdmissionFailure::new(code, message),
    }
}

fn read_command(command: &Json) -> Result<DirectAdmissionCommand> {
    json::from_value(command.clone()).map_err(|_| unavailable())
}

/// Two parts of a record that hold the same. One over the bounds of a retry command (256 KiB, depth
/// 32) is refused rather than compared.
fn same<T: Serialize>(a: &T, b: &T) -> Result<bool> {
    Ok(canonical_json(&to_value(a))? == canonical_json(&to_value(b))?)
}

fn launch_options(
    command: &DirectAdmissionCommand,
    actor: &MutationActor,
    git_ref_object: Option<String>,
    allowed_git_ref: Option<GitRefAllowance>,
) -> StartRunOptions {
    StartRunOptions {
        actor: Some(actor.clone()),
        vars: Some(command.vars.clone().unwrap_or_default()),
        request_id: command.request_id.clone(),
        work_item_id: command.work_item_id.clone(),
        origin: command.origin.clone(),
        coordinator: command.coordinator.clone(),
        collaboration: command.collaboration.clone(),
        one_off: command.one_off.clone(),
        turn_limit: command.turn_limit.clone(),
        git_ref: command.git_ref.clone(),
        git_ref_object,
        allowed_git_ref,
        sensitive_vars: command.sensitive_vars.clone(),
        protected_values: command.protected_values.clone(),
        ..StartRunOptions::default()
    }
}

fn policy_binding(binding: &Binding, material: &Material) -> Result<AdmissionExecutionBinding> {
    let MutationActor {
        principal_id,
        credential_id,
        via: None,
    } = material.actor.clone()
    else {
        // A policy binds a principal and its credential; it has no place for a daemon-side caller.
        return Err(unavailable());
    };
    let command = &material.command;
    let workflow = material.workflow.clone();
    Ok(AdmissionExecutionBinding {
        kind: AdmissionExecutionBindingKind::Direct,
        admission_id: binding.admission_id.clone(),
        run_id: binding.run_id.clone(),
        workspace_id: material.workspace_id.clone(),
        actor: AdmissionExecutionBindingActor {
            principal_id,
            credential_id,
        },
        generation_id: material.generation_id.clone(),
        workflow: Identity {
            id: workflow.id,
            version: workflow.version,
            revision: workflow.revision,
        },
        request_id: command.request_id.clone(),
        work_item_id: command.work_item_id.clone(),
        origin: command.origin.clone(),
        coordinator: command.coordinator.clone(),
        collaboration: command.collaboration.clone(),
        git_ref: command.git_ref.clone(),
        git_ref_object: material.git_ref_object.clone(),
    })
}

struct AdmitRun {
    stores: Rc<Stores>,
    launches: Rc<dyn Launches>,
    authorities: AsyncLocal<Rc<dyn DirectAdmissionAuthority>>,
}

impl AdmitRun {
    fn authority(&self) -> Result<Rc<dyn DirectAdmissionAuthority>> {
        Ok((*self.authorities.get().ok_or_else(unavailable)?).clone())
    }

    /// Read-only preflight, repeated during preparation after the retry claim is published; that
    /// repetition's object is the pin the admission persists.
    async fn validate_launch(
        &self,
        command: &DirectAdmissionCommand,
    ) -> Result<(Rc<dyn CapturedLaunch>, Option<String>)> {
        self.assert_one_off_granted(command)?;
        let given = |text: &Option<String>| text.clone().filter(|text| !text.is_empty());
        let selection = LaunchSelection {
            workflow_version: given(&command.workflow_version),
            expected_workflow_revision: given(&command.expected_workflow_revision),
            expected_config_generation: given(&command.expected_config_generation),
            across_restart: by_own_coordinator(command.coordinator.as_ref()),
            ..LaunchSelection::workflow(&command.workflow_id)
        };
        let launch = self.launches.capture_launch(selection).await?;
        if !launch.takes_reserved_run_ids() {
            return Err(OrreryError::new(
                ErrorCode::NotSupported,
                "Direct launch provider must support reserved run identities",
            ));
        }
        let allowance = self.allowance(command)?;
        let options = launch_options(command, self.authority()?.actor(), None, allowance);
        let object = launch.validate_start_run(options).await?.git_ref_object;
        // A ref is admitted only with the object it named: there is nothing else to bind creation
        // to.
        if command.git_ref.is_some() != object.is_some() {
            return Err(unavailable());
        }
        Ok((launch, object))
    }

    /// A one-off graph's run is created only by the authority of its approved action (#2444).
    fn assert_one_off_granted(&self, command: &DirectAdmissionCommand) -> Result<()> {
        if command.one_off.as_ref() != self.authority()?.one_off() {
            return Err(unavailable());
        }
        Ok(())
    }

    /// The authority's per-admission ref allowance (#1852), only for the command's own named ref
    /// and its own expected object: a ref-only allowance, one for another ref or object, or a
    /// command without `expected_git_ref_object` is refused before any launch is checked. An
    /// allowance is never a pattern and never widens what another admission may name.
    fn allowance(&self, command: &DirectAdmissionCommand) -> Result<Option<GitRefAllowance>> {
        let authority = self.authority()?;
        let Some(allowance) = authority.git_ref_allowance() else {
            return Ok(None);
        };
        if command.fence
            || !git_ref_allowance_valid(allowance)
            || command.git_ref.as_ref() != Some(&allowance.git_ref)
            || command.expected_git_ref_object.as_ref() != Some(&allowance.object)
        {
            return Err(unavailable());
        }
        Ok(Some(allowance.clone()))
    }

    async fn find_run(&self, binding: &Binding, material: &Material) -> Result<bool> {
        let events = &self.stores.events;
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
        let reserved = match &original.payload {
            OrreryEventPayload::RunCreated(created) => records(created, binding, material)?,
            _ => false,
        };
        if !reserved {
            return Err(unavailable());
        }
        // The limit is in the run's private record (#2443): a run without the one it was admitted with is not
        // it.
        if let Some(admitted) = &material.command.turn_limit {
            let inputs = self.stores.execution.get_inputs(&binding.run_id).await?;
            let recorded = inputs.and_then(|inputs| inputs.turn_limit);
            if recorded.map(|limit| limit.max) != Some(admitted.max) {
                return Err(unavailable());
            }
        }
        Ok(true)
    }

    async fn admit(
        &self,
        context: &dyn RetryContext,
        binding: &Binding,
        launch: &dyn CapturedLaunch,
        reserved: &Material,
    ) -> DirectAdmissionResult {
        let error = match self.create(context, binding, launch, reserved).await {
            Ok(accepted) => return accepted,
            Err(error) => error,
        };
        let code = if error.is(ErrorCode::HookRefused) {
            RefusalCode::HookRefused
        } else if is_git_ref_moved(&error) {
            RefusalCode::GitRefMoved
        } else {
            return incomplete(binding);
        };
        match self.refuse(binding, reserved, error.message(), code).await {
            Ok(Some(refused)) => refused,
            Ok(None) | Err(_) => incomplete(binding),
        }
    }

    async fn create(
        &self,
        context: &dyn RetryContext,
        binding: &Binding,
        launch: &dyn CapturedLaunch,
        reserved: &Material,
    ) -> Result<DirectAdmissionResult> {
        let command = &reserved.command;
        context.reauthorize().await?;
        // Bound again after reauthorization: the recorded allowance is still this authority's
        // (#1852).
        if !self.allowance_bound(reserved, command)? {
            return Err(unavailable());
        }
        self.assert_one_off_granted(command)?;
        // The ref must name the object the caller expected (#1852). Checked against the pin this
        // admission persisted, so the refusal is final for the key even if the ref moves back.
        let expected = &command.expected_git_ref_object;
        if expected.is_some() && (command.git_ref.is_none() || reserved.git_ref_object != *expected) {
            return Err(git_ref_moved(
                command.git_ref.as_deref().unwrap_or_default(),
                "it does not name the object the admission expected",
            ));
        }
        // The policy's first phase, before the run exists (#2151): an interruption between the
        // run's creation and its policy leaves a publish reconciling may finish, not a stranded
        // run.
        reserve_admission_execution_policy(&self.stores, &policy_binding(binding, reserved)?).await?;
        // Creation is bound to the reserved material, including the pinned ref object.
        let options = StartRunOptions {
            admission_run_id: Some(binding.run_id.clone()),
            direct_admission_id: Some(binding.admission_id.clone()),
            ..launch_options(
                command,
                &reserved.actor,
                reserved.git_ref_object.clone(),
                reserved.git_ref_allowance.clone(),
            )
        };
        if launch.start_run(options).await? != binding.run_id || !self.find_run(binding, reserved).await? {
            return Err(unavailable());
        }
        let material = self.material(binding, command).await?;
        if material.git_ref_object != reserved.git_ref_object {
            return Err(unavailable());
        }
        context.reauthorize().await?;
        complete_admission_execution_policy(&self.stores, &policy_binding(binding, &material)?).await?;
        self.accept(binding, context, &material).await
    }

    /// Record that the reserved run will never be created because its pinned ref moved (#956), and
    /// answer that. Only while no run exists under the reserved id: a run that does exist is left
    /// to reconcile, as before.
    async fn refuse(
        &self,
        binding: &Binding,
        reserved: &Material,
        message: &str,
        code: RefusalCode,
    ) -> Result<Option<DirectAdmissionResult>> {
        if self.find_run(binding, reserved).await? {
            return Ok(None);
        }
        if let Some(recorded) = self.refused(binding).await? {
            return Ok(Some(recorded));
        }
        let execution = &self.stores.execution;
        let message = slice(message, 0, Some(500));
        let refusal = to_value(&Refusal::parse(&json!({ "code": code, "message": message }))?);
        match execution.get_inputs(&binding.run_id).await? {
            None => {
                let Json::Object(vars) = refusal else {
                    return Ok(None);
                };
                let tombstone = ExecutionInputs {
                    run_id: binding.run_id.clone(),
                    workflow_id: REFUSED_WORKFLOW.to_owned(),
                    workflow_version: reserved.workflow.version.clone(),
                    vars: vars.into_iter().collect(),
                    sensitive_names: vec![],
                    secrets: vec![],
                    sensitivity_refs: None,
                    turn_limit: None,
                };
                execution.put_inputs(tombstone).await?;
            }
            // Found at fetch time: `start_run` refuses a reserved id that already has inputs, so
            // the run's own record was written by the very call that found the move. It already
            // fences the run for every version; keep the refusal beside it.
            Some(inputs)
                if inputs.run_id == binding.run_id
                    && inputs.workflow_id == reserved.workflow.id
                    && inputs.workflow_version == reserved.workflow.version =>
            {
                execution.put_generation(&refusal_id(binding), refusal).await?;
            }
            // Anything else under the reserved id is left to reconcile.
            Some(_) => return Ok(None),
        }
        // Reported as final only once it reads back durable; a failed write stays the transient,
        // reconcilable failure, and the next reconcile decides again.
        self.refused(binding).await
    }

    /// The recorded final refusal for this admission's reserved run, if there is one.
    async fn refused(&self, binding: &Binding) -> Result<Option<DirectAdmissionResult>> {
        let execution = &self.stores.execution;
        // Read only while a fence stands: the tombstone itself, or the run's own inputs record.
        let raw = match execution.get_inputs(&binding.run_id).await? {
            None => return Ok(None),
            Some(inputs) if inputs.workflow_id == REFUSED_WORKFLOW => Some(to_value(&inputs.vars)),
            Some(_) => execution.get_generation(&refusal_id(binding)).await?,
        };
        let Some(raw) = raw.filter(|raw| !raw.is_null()) else {
            return Ok(None);
        };
        let recorded = Refusal::parse(&raw)?;
        let code = match recorded.code {
            RefusalCode::GitRefMoved => ErrorCode::GitRefMoved,
            RefusalCode::HookRefused => ErrorCode::HookRefused,
        };
        Ok(Some(refusal(binding, code, &recorded.message)))
    }

    async fn material(&self, binding: &Binding, command: &DirectAdmissionCommand) -> Result<Material> {
        let raw = self.stores.execution.get_generation(&binding.material_id).await?;
        let material = raw.and_then(|raw| MATERIAL_SCHEMA.read::<Material>(&raw).ok());
        let material = material.ok_or_else(unavailable)?;
        let authority = self.authority()?;
        if material.actor.principal_id != authority.actor().principal_id
            || material.workspace_id != authority.workspace_id()
            || !same(&material.command, command)?
            || command.git_ref.is_some() != material.git_ref_object.is_some()
            || !self.allowance_bound(&material, command)?
        {
            return Err(unavailable());
        }
        Ok(material)
    }

    /// Whether the material's recorded ref allowance (#1852) is exactly the current authority's,
    /// both absent or the same ref and object, and is for the command's own ref and expected
    /// object. Creation, replay and recovery all go through it.
    fn allowance_bound(&self, material: &Material, command: &DirectAdmissionCommand) -> Result<bool> {
        let recorded = material.git_ref_allowance.as_ref();
        Ok(recorded == self.authority()?.git_ref_allowance()
            && recorded.is_none_or(|recorded| {
                Some(&recorded.git_ref) == command.git_ref.as_ref()
                    && Some(&recorded.object) == command.expected_git_ref_object.as_ref()
            }))
    }

    async fn accept(
        &self,
        binding: &Binding,
        context: &dyn RetryContext,
        material: &Material,
    ) -> Result<DirectAdmissionResult> {
        context.reauthorize().await?;
        require_admission_execution_policy(&self.stores, &policy_binding(binding, material)?).await?;
        context.reauthorize().await?;
        let authority = self.authority()?;
        authority.on_run_admitted(&binding.run_id).await?;
        let verifier = authority.verifier().ok_or_else(unavailable)?;
        verifier.verify_run_admitted(&binding.run_id).await?;
        context.reauthorize().await?;
        // The enclosing retry journal commits this receipt before any adapter may attach
        // execution.
        Ok(DirectAdmissionResult::Accepted {
            admission_id: binding.admission_id.clone(),
            run_id: binding.run_id.clone(),
        })
    }

    async fn resume(
        &self,
        binding: &Binding,
        command: &DirectAdmissionCommand,
        context: &dyn RetryContext,
    ) -> Result<DirectAdmissionResult> {
        let material = self.material(binding, command).await?;
        context.reauthorize().await?;
        if self.find_run(binding, &material).await? {
            // Created, possibly interrupted before its policy was published (#2151): finish the
            // publish this admission reserved before creating the run, or verify the published
            // one.
            context.reauthorize().await?;
            complete_admission_execution_policy(&self.stores, &policy_binding(binding, &material)?).await?;
            return self.accept(binding, context, &material).await;
        }
        if let Some(refused) = self.refused(binding).await? {
            return Ok(refused);
        }
        // A private run record without run.created may have provisioned external workspace state.
        // Do not repeat that uncertain side effect; preserve the reserved identity for inspection.
        if self.stores.execution.get_inputs(&binding.run_id).await?.is_some() {
            return Ok(incomplete(binding));
        }
        let recorded = RecordedLaunch {
            generation_id: material.generation_id.clone(),
            workflow: material.workflow.clone(),
        };
        let launch = self.launches.restore_direct_launch(recorded).await?;
        if !launch.takes_reserved_run_ids()
            || launch.generation_id() != material.generation_id
            || !same(launch.workflow(), &material.workflow)?
        {
            return Err(unavailable());
        }
        let material = Material {
            command: command.clone(),
            ..material
        };
        Ok(self.admit(context, binding, &*launch, &material).await)
    }

    async fn verify(&self, binding: &Binding, command: &DirectAdmissionCommand, run_id: &str) -> Result<()> {
        let material = self.material(binding, command).await?;
        let authority = self.authority()?;
        authority.authorize(command).await?;
        if !self.find_run(binding, &material).await? {
            return Err(unavailable());
        }
        require_admission_execution_policy(&self.stores, &policy_binding(binding, &material)?).await?;
        let verifier = authority.verifier().ok_or_else(unavailable)?;
        verifier.verify_run_admitted(run_id).await?;
        authority.authorize(command).await
    }
}

/// Whether a run's authenticated creation is the one this admission reserved.
fn records(root: &RunCreated, binding: &Binding, material: &Material) -> Result<bool> {
    let command = &material.command;
    let provisioned = root.workspace.root_provisioning.as_ref();
    Ok(root.direct_admission_id.as_ref() == Some(&binding.admission_id)
        && root
            .actor
            .as_ref()
            .is_some_and(|actor| actor.principal_id == material.actor.principal_id)
        && root.workflow_id == material.workflow.id
        && root.workflow_version == material.workflow.version
        && root.parent_run_id.as_ref().is_none_or(String::is_empty)
        && root.request_id == command.request_id
        && root.work_item_id == command.work_item_id
        && same(&root.origin, &command.origin)?
        && same(&root.coordinator, &command.coordinator)?
        && same(&root.collaboration, &command.collaboration)?
        && same(&root.one_off, &command.one_off)?
        && same(&root.turn_limit, &command.turn_limit)?
        && provisioned.and_then(|root| root.r#ref.as_ref()) == command.git_ref.as_ref()
        && provisioned.and_then(|root| root.ref_object.as_ref()) == material.git_ref_object.as_ref())
}

#[async_trait(?Send)]
impl RetryOperation for AdmitRun {
    fn kind(&self) -> RetryOperationKind {
        RetryOperationKind::RunAdmit
    }

    fn canonicalize(&self, command: &Json) -> Result<Json> {
        let parsed = DIRECT_ADMISSION_COMMAND_SCHEMA.safe_parse(command);
        let Ok(Json::Object(mut fields)) = parsed else {
            return Err(OrreryError::new(
                ErrorCode::WorkflowInputInvalid,
                "Invalid direct admission",
            ));
        };
        fields.entry("vars").or_insert_with(|| Json::Object(JsonObject::new()));
        json::parse(&canonical_json_unbounded(&Json::Object(fields))).map_err(OrreryError::foreign)
    }

    fn validates_fresh(&self) -> bool {
        true
    }

    async fn validate_fresh(&self, command: Json) -> Result<()> {
        let command = read_command(&command)?;
        // A fence launches nothing, so there is no launch to validate.
        if !command.fence {
            self.validate_launch(&command).await?;
        }
        Ok(())
    }

    async fn prepare(&self, command: Json, context: Rc<dyn RetryContext>) -> Result<Json> {
        let command = read_command(&command)?;
        if command.fence {
            return fenced(&*context).await;
        }
        let (launch, git_ref_object) = self.validate_launch(&command).await?;
        let git_ref_allowance = self.allowance(&command)?;
        let binding = Binding {
            admission_id: format!("direct_{}", random_uuid()),
            run_id: format!("run_{}", random_uuid()),
            material_id: format!("direct-material-{}", random_uuid()),
        };
        let authority = self.authority()?;
        // Bind before any admission effects. An interrupted unsealed reservation stays
        // recoverable, never recaptures current defaults or substitutes a different run.
        let Json::Object(fields) = to_value(&binding) else {
            return Err(unavailable());
        };
        context.bind(fields).await?;
        let material = Material {
            command,
            actor: authority.actor().clone(),
            workspace_id: authority.workspace_id().to_owned(),
            generation_id: launch.generation_id().to_owned(),
            workflow: launch.workflow().clone(),
            git_ref_object,
            git_ref_allowance,
        };
        let execution = &self.stores.execution;
        execution
            .put_generation(&binding.material_id, to_value(&material))
            .await?;
        Ok(to_value(&self.admit(&*context, &binding, &*launch, &material).await))
    }

    async fn recover(&self, command: Json, context: Rc<dyn RetryContext>) -> Result<Json> {
        let command = read_command(&command)?;
        if command.fence {
            return fenced(&*context).await;
        }
        let binding = Binding::parse(&Json::Object(context.read_binding().await?.unwrap_or_default()))?;
        let recovered = self.resume(&binding, &command, &*context).await;
        Ok(to_value(&recovered.unwrap_or_else(|_| incomplete(&binding))))
    }
}

#[async_trait(?Send)]
impl RetryClaimChecks for AdmitRun {
    async fn verify_accepted(
        &self,
        command: Json,
        binding: Option<JsonObject>,
        result: Json,
        operation_id: &str,
    ) -> Result<()> {
        if result.get("state").and_then(Json::as_str) != Some("accepted") {
            return Ok(());
        }
        let Ok(DirectAdmissionResult::Accepted { admission_id, run_id }) = json::from_value(result) else {
            return Err(unavailable());
        };
        let binding = binding.and_then(|binding| Binding::parse(&Json::Object(binding)).ok());
        let binding = binding.filter(|binding| binding.admission_id == admission_id && binding.run_id == run_id);
        let verified = match (binding, read_command(&command)) {
            (Some(binding), Ok(command)) => self.verify(&binding, &command, &run_id).await.is_ok(),
            _ => false,
        };
        if verified {
            return Ok(());
        }
        Err(OrreryError::new(
            ErrorCode::RunState,
            "Direct admission acceptance is unavailable; inspect the original admission",
        )
        .with_details(json!({ "operationId": operation_id, "admissionId": admission_id, "runId": run_id })))
    }
}

/// The caller's authority as the claim store sees it.
pub struct DirectAdmissionCaller(pub Rc<dyn DirectAdmissionAuthority>);

#[async_trait(?Send)]
impl RetryAuthority for DirectAdmissionCaller {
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

pub struct DirectAdmissionService {
    retries: Rc<RegisteredRetryClaims>,
    operation: Rc<AdmitRun>,
}

impl DirectAdmissionService {
    pub fn new(stores: Rc<Stores>, retries: Rc<RegisteredRetryClaims>, launches: Rc<dyn Launches>) -> Result<Self> {
        let operation = Rc::new(AdmitRun {
            stores,
            launches,
            authorities: AsyncLocal::new(),
        });
        retries.register(operation.clone(), Some(operation.clone()))?;
        Ok(DirectAdmissionService { retries, operation })
    }

    /// Run `action` with this authority for whatever it recovers or inspects of an admission.
    pub fn with_retry_authority<'a, T: 'a>(
        &'a self,
        authority: Rc<dyn DirectAdmissionAuthority>,
        action: impl Future<Output = T> + 'a,
    ) -> LocalBoxFuture<'a, T> {
        Box::pin(self.operation.authorities.run(Rc::new(authority), action))
    }

    pub async fn admit_run(
        &self,
        command: &DirectAdmissionCommand,
        retry: RetryOptions,
        authority: Rc<dyn DirectAdmissionAuthority>,
    ) -> Result<RetryResult<DirectAdmissionResult>> {
        let caller = Rc::new(DirectAdmissionCaller(authority.clone()));
        let admitted = self
            .retries
            .execute(self.operation.clone(), to_value(command), retry, caller);
        let answer = self.with_retry_authority(authority, admitted).await?;
        answer.try_map(|receipt| json::from_value(receipt).map_err(|_| unavailable()))
    }

    /// Fence an idempotency key (#883): claim it for `workflow_id` with a command no admission ever
    /// sends, so a later `runs.admit` under the key conflicts instead of admitting a run. A key
    /// already claimed by an admission answers that admission's receipt, or conflicts.
    pub async fn fence(
        &self,
        workflow_id: &str,
        retry: RetryOptions,
        authority: Rc<dyn DirectAdmissionAuthority>,
    ) -> Result<RetryResult<DirectAdmissionResult>> {
        let command = DirectAdmissionCommand {
            workflow_id: workflow_id.to_owned(),
            fence: true,
            ..DirectAdmissionCommand::default()
        };
        self.admit_run(&command, retry, authority).await
    }
}
