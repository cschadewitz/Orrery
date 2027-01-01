//! One durable Request admission lifecycle, optionally reserved by the shared retry ledger. From
//! packages/engine/src/program/request-submission.ts.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AsyncLocal, Clock, ErrorCode, Json, JsonObject, LocalBoxFuture, OrreryError, Result, finish, json};
use orrery_core::ids::{IdPrefix, new_id_at};
use orrery_core::{canonical_json, canonical_json_unbounded};
use orrery_js::json::{self, to_value};
use orrery_model::admission_retry::{
    RetryAuthority, RetryClaims, RetryContext, RetryOperation, RetryOperationKind, RetryOptions, RetryResult,
};
use orrery_model::submission::{AdmissionFailure, SubmissionAuthority, SubmissionResult, SubmissionService};
use orrery_model::{
    MutationActor, OrreryEventPayload, Request, RequestSource, RequestSourceManual, RequestStatus, RunCreated,
    SUBMISSION_COMMAND_SCHEMA, SUBMISSION_CORRELATION_VAR, SubmissionCommand,
};
use orrery_plan::{Admission, AdmissionState, AdmissionStore, with_admission_lock};
use orrery_run::generation::WorkflowIdentity;
use orrery_run::orchestrator::StartRunOptions;
use orrery_schema::Parse as _;
use orrery_store::{EventRange, ExecutionInputs, Stores, redact_execution_value};
use orrery_sys::crypto::random_uuid;

use crate::admission_execution::{
    AdmissionExecutionBinding, AdmissionExecutionBindingActor, AdmissionExecutionBindingKind, Identity,
    publish_admission_execution_policy, require_admission_execution_policy,
};
use crate::admission_retry::{RegisteredRetryClaims, RetryClaimChecks};
use crate::launch::{CapturedLaunch, LaunchSelection, Launches, RecordedLaunch, by_own_coordinator};

/// In-memory Request input shared by preflight and admission; constructing it writes no state.
pub fn submission_request(command: &SubmissionCommand, clock: &dyn Clock, request_id: Option<String>) -> Request {
    let id = request_id.unwrap_or_else(|| new_request_id(clock));
    request_at(command, id, clock.iso_now(), clock.iso_now())
}

pub(super) fn new_request_id(clock: &dyn Clock) -> String {
    new_id_at(IdPrefix::Request, clock.now().try_into().unwrap_or(0))
}

pub(super) fn request_at(command: &SubmissionCommand, id: String, created_at: String, updated_at: String) -> Request {
    Request {
        id,
        title: command.title.clone(),
        body: command.body.clone(),
        source: command.source.clone().unwrap_or_else(manual),
        status: RequestStatus::Decomposing,
        program_run_id: None,
        labels: command.labels.clone().unwrap_or_default(),
        created_at,
        updated_at,
    }
}

fn manual() -> RequestSource {
    RequestSource::Manual(RequestSourceManual::default())
}

fn unavailable() -> OrreryError {
    OrreryError::new(ErrorCode::RunState, "request admission is unavailable")
}

/// A command that names nothing but a workflow: what a read of admissions is authorized with.
fn reading(workflow_id: Option<&str>) -> SubmissionCommand {
    SubmissionCommand {
        workflow_id: workflow_id.map(str::to_owned),
        ..SubmissionCommand::new(String::new(), String::new())
    }
}

/// `{ ...command, workflowId }`.
fn on_workflow(command: &SubmissionCommand, workflow_id: &str) -> SubmissionCommand {
    SubmissionCommand {
        workflow_id: Some(workflow_id.to_owned()),
        ..command.clone()
    }
}

/// The command of a retry claim. A compacted claim (#399) keeps only the grant fields of its own,
/// so a missing title or body reads as an empty one.
fn read_command(command: &Json) -> Result<SubmissionCommand> {
    let mut command = command.clone();
    if let Some(fields) = command.as_object_mut() {
        for text in ["title", "body"] {
            fields.entry(text).or_insert_with(|| "".into());
        }
    }
    json::from_value(command).map_err(|_| unavailable())
}

fn text(binding: &Option<JsonObject>, field: &str) -> Option<String> {
    let value = binding.as_ref()?.get(field)?;
    value.as_str().map(str::to_owned)
}

/// The same command, whether or not it says that it has no vars. A command over the bounds of a retry command
/// (256 KiB, depth 32) is refused rather than compared.
fn same_command(a: &SubmissionCommand, b: &SubmissionCommand) -> Result<bool> {
    let stated = |command: &SubmissionCommand| {
        let mut command = command.clone();
        command.vars.get_or_insert_default();
        canonical_json(&to_value(&command))
    };
    Ok(stated(a)? == stated(b)?)
}

fn public_request(request: &Request) -> Request {
    Request {
        title: "[REDACTED]".to_owned(),
        body: "[REDACTED]".to_owned(),
        source: manual(),
        labels: vec![],
        ..request.clone()
    }
}

/// The Request as its document may show it, once its run's protected values are known.
fn projected(request: &Request, inputs: Option<&ExecutionInputs>) -> Result<Request> {
    let private = inputs.is_some_and(|inputs| inputs.sensitive_names.iter().any(|name| name == "request"));
    if private {
        return Ok(public_request(request));
    }
    let shown = json!({
        "title": request.title,
        "body": request.body,
        "source": to_value(&request.source),
        "labels": request.labels,
    });
    let secrets = inputs.map(|inputs| inputs.secrets.as_slice()).unwrap_or_default();
    let mut shown = redact_execution_value(&shown, secrets, false);
    // Source kind is a structural enum, like event types; coincidental secret matches must not turn
    // an otherwise valid Request into an unreadable document.
    shown["source"]["kind"] = request.source.kind().into();
    let mut document = to_value(request);
    if let (Json::Object(document), Json::Object(shown)) = (&mut document, shown) {
        document.extend(shown);
    }
    json::from_value(document).map_err(OrreryError::foreign)
}

fn selection(command: &SubmissionCommand) -> LaunchSelection {
    LaunchSelection {
        workflow_id: command.workflow_id.clone(),
        workflow_version: command.workflow_version.clone(),
        expected_workflow_revision: command.expected_workflow_revision.clone(),
        expected_config_generation: command.expected_config_generation.clone(),
        ..LaunchSelection::request()
    }
}

fn result(record: &Admission) -> Result<SubmissionResult> {
    let (admission_id, request_id) = (record.id.clone(), record.request_id.clone());
    let run_id = record.run_id.clone().filter(|id| !id.is_empty());
    Ok(match record.state {
        AdmissionState::Accepted => SubmissionResult::Accepted {
            admission_id,
            request_id,
            run_id: run_id.ok_or_else(unavailable)?,
        },
        AdmissionState::Prepared => SubmissionResult::Prepared {
            admission_id,
            request_id,
        },
        AdmissionState::RecoverableFailure => recoverable(admission_id, request_id, run_id),
    })
}

fn recoverable(admission_id: String, request_id: String, run_id: Option<String>) -> SubmissionResult {
    SubmissionResult::RecoverableFailure {
        admission_id,
        request_id,
        run_id,
        failure: AdmissionFailure::new(
            ErrorCode::RunState,
            "Request admission is incomplete; reconcile the original admission",
        ),
    }
}

fn require_correlation(launch: &dyn CapturedLaunch) -> Result<()> {
    if launch.correlates_admissions() {
        return Ok(());
    }
    Err(OrreryError::new(
        ErrorCode::NotSupported,
        "Request launch provider must support protected admission correlation",
    ))
}

fn launch_options(
    command: &SubmissionCommand,
    request: &Request,
    actor: &MutationActor,
    admission_id: &str,
    admission_run_id: Option<String>,
) -> StartRunOptions {
    let mut vars: JsonObject = command.vars.clone().unwrap_or_default().into_iter().collect();
    vars.insert("request".into(), to_value(request));
    StartRunOptions {
        request_id: Some(request.id.clone()),
        vars: Some(vars),
        request_admission_id: Some(admission_id.to_owned()),
        admission_run_id,
        actor: Some(actor.clone()),
        overrides: command.overrides.clone(),
        coordinator: command.coordinator.clone(),
        ..StartRunOptions::default()
    }
}

fn policy_binding(
    record: &Admission,
    actor: &MutationActor,
    command: &SubmissionCommand,
) -> Result<AdmissionExecutionBinding> {
    let run_id = record.run_id.clone().filter(|id| !id.is_empty());
    let MutationActor {
        principal_id,
        credential_id,
        via: None,
    } = actor.clone()
    else {
        // A policy binds a principal and its credential; it has no place for a daemon-side caller.
        return Err(unavailable());
    };
    Ok(AdmissionExecutionBinding {
        kind: AdmissionExecutionBindingKind::Request,
        admission_id: record.id.clone(),
        run_id: run_id.ok_or_else(unavailable)?,
        workspace_id: record.workspace_id.clone(),
        actor: AdmissionExecutionBindingActor {
            principal_id,
            credential_id,
        },
        generation_id: record.generation_id.clone(),
        workflow: Identity {
            id: record.workflow_id.clone(),
            version: record.workflow_version.clone(),
            revision: record.workflow_revision.clone(),
        },
        request_id: Some(record.request_id.clone()),
        work_item_id: None,
        origin: None,
        coordinator: command.coordinator.clone(),
        collaboration: None,
        git_ref: None,
        git_ref_object: None,
    })
}

/// The identities a retry claim bound before anything of its admission was written.
struct Reservation {
    admission_id: String,
    request_id: String,
    context: Rc<dyn RetryContext>,
}

/// A submission whose launch was checked, with the identities it would be admitted under.
struct Validated {
    command: SubmissionCommand,
    captured: Rc<dyn CapturedLaunch>,
    id: String,
    request: Request,
    reserved_run_id: Option<String>,
}

/// What an admission was sealed with.
struct Material {
    command: SubmissionCommand,
    request: Request,
    actor: MutationActor,
}

/// The authenticated creation of a run that may be an admission's root.
struct Root {
    created: RunCreated,
    correlation: Option<String>,
}

impl Root {
    fn has_parent(&self) -> bool {
        self.created.parent_run_id.as_ref().is_some_and(|id| !id.is_empty())
    }

    fn correlated(&self, record: &Admission) -> bool {
        // v1 kept the correlation in a var, which may have been redacted: this is the original's.
        let legacy = || self.created.vars.get(SUBMISSION_CORRELATION_VAR).and_then(Json::as_str);
        self.correlation.as_ref() == Some(&record.id)
            || (record.correlation_version == Some(1) && legacy() == Some(&record.id))
    }

    fn verify(&self, record: &Admission) -> Result<()> {
        let created = &self.created;
        let actor = created.actor.as_ref();
        if created.request_id.as_ref() != Some(&record.request_id)
            || self.has_parent()
            || created.workflow_id != record.workflow_id
            || created.workflow_version != record.workflow_version
            || actor.is_none_or(|actor| actor.principal_id != record.principal_id)
            || (record.correlation_version.is_some_and(|version| version != 0) && !self.correlated(record))
        {
            return Err(unavailable());
        }
        Ok(())
    }
}

pub struct RequestSubmissionOptions {
    pub stores: Rc<Stores>,
    pub clock: Rc<dyn Clock>,
    pub admissions: Rc<dyn AdmissionStore>,
    pub launches: Rc<dyn Launches>,
    pub retries: Option<Rc<RegisteredRetryClaims>>,
}

struct Submissions {
    stores: Rc<Stores>,
    clock: Rc<dyn Clock>,
    admissions: Rc<dyn AdmissionStore>,
    launches: Rc<dyn Launches>,
    authorities: AsyncLocal<Rc<dyn SubmissionAuthority>>,
}

impl Submissions {
    fn authority(&self) -> Result<Rc<dyn SubmissionAuthority>> {
        Ok((*self.authorities.get().ok_or_else(unavailable)?).clone())
    }

    /// In-memory validation only; provisional identities are never reserved or persisted.
    async fn validate_launch(
        &self,
        input: &SubmissionCommand,
        authority: &dyn SubmissionAuthority,
        reservation: Option<&Reservation>,
    ) -> Result<Validated> {
        // Operation/resource authority precedes schema diagnostics. Never accept authority from
        // input.
        authority.authorize(input).await?;
        let command = SubmissionCommand::parse(&to_value(input)).map_err(|error| {
            let issues = error.issues.iter();
            let errors: Vec<Json> = issues
                .map(|issue| json!({ "path": issue.dotted(), "message": issue.message }))
                .collect();
            OrreryError::new(ErrorCode::WorkflowInputInvalid, "invalid Request submission")
                .with_details(json!({ "errors": errors, "warnings": [] }))
        })?;
        let captured = self.launches.capture_launch(LaunchSelection {
            across_restart: by_own_coordinator(command.coordinator.as_ref()),
            ..selection(&command)
        });
        let captured = captured.await?;
        let resolved = on_workflow(&command, &captured.workflow().id);
        authority.authorize(&resolved).await?;
        require_correlation(&*captured)?;
        let id = match reservation {
            Some(reservation) => reservation.admission_id.clone(),
            None => format!("admission_{}", random_uuid()),
        };
        let request_id = reservation.map(|reservation| reservation.request_id.clone());
        let request = submission_request(&command, &*self.clock, request_id);
        let reserved_run_id = captured
            .takes_reserved_run_ids()
            .then(|| format!("run_{}", random_uuid()));
        let options = launch_options(&command, &request, authority.actor(), &id, reserved_run_id.clone());
        captured.validate_start_run(options).await?;
        authority.authorize(&resolved).await?;
        Ok(Validated {
            command,
            captured,
            id,
            request,
            reserved_run_id,
        })
    }

    async fn prepare_admission(
        &self,
        input: &SubmissionCommand,
        authority: Rc<dyn SubmissionAuthority>,
        reservation: Option<Reservation>,
    ) -> Result<SubmissionResult> {
        // Recheck moving state after claim publication. Failures here remain explicit uncertainty on
        // the original reservation, never a reason to reuse its key.
        let validated = self.validate_launch(input, &*authority, reservation.as_ref()).await?;
        let Validated {
            command,
            captured,
            id,
            request,
            reserved_run_id,
        } = validated;
        let workflow = captured.workflow().clone();
        let record = Admission {
            id: id.clone(),
            request_id: request.id.clone(),
            workspace_id: authority.workspace_id().to_owned(),
            principal_id: authority.actor().principal_id.clone(),
            workflow_id: workflow.id,
            workflow_version: workflow.version,
            workflow_revision: workflow.revision,
            generation_id: captured.generation_id().to_owned(),
            created_at: request.created_at.clone(),
            correlation_version: Some(2),
            state: AdmissionState::Prepared,
            run_id: None,
            reserved_run_id,
        };
        let material = Material {
            command,
            request,
            actor: authority.actor().clone(),
        };
        let admitted = async {
            // Seal first. The discoverable index never contains title/body, vars, source or
            // overrides. Reuse protected-execution-v2 key handling and immutable authenticated
            // records.
            if let Some(reservation) = &reservation {
                reservation.context.reauthorize().await?;
            }
            self.stores.execution.put_inputs(seal(&record, &material)).await?;
            with_admission_lock(&*self.admissions, &id, async || {
                self.admissions.records().put(record.clone()).await?;
                self.admit(&record, &material, &*authority, Some(captured)).await
            })
            .await
        };
        // A write can commit and then fail its acknowledgment. Supply the correlation, but never
        // promise preparation/acceptance without the durable record being confirmed.
        admitted.await.map_err(|_: OrreryError| {
            OrreryError::new(
                ErrorCode::StoreWrite,
                "Request admission could not be prepared; inspect admissions before retrying",
            )
            .with_details(json!({ "admissionId": id, "requestId": record.request_id }))
        })
    }

    async fn recover_reserved(&self, context: &dyn RetryContext) -> Result<SubmissionResult> {
        let binding = context.read_binding().await?;
        let named = |field| text(&binding, field).ok_or_else(unavailable);
        let (admission_id, request_id) = (named("admissionId")?, named("requestId")?);
        let authority = self.authority()?;
        with_admission_lock(&*self.admissions, &admission_id, async || {
            let records = self.admissions.records();
            let record = match records.get(&admission_id).await? {
                Some(record) => record,
                None => {
                    let Some(sealed) = self.stores.execution.get_inputs(&admission_id).await? else {
                        return Ok(recoverable(admission_id.clone(), request_id.clone(), None));
                    };
                    let record = Admission::parse(sealed.vars.get("admission").unwrap_or(&Json::Null))?;
                    if record.id != admission_id || record.request_id != request_id || !owns(&*authority, &record) {
                        return Err(unavailable());
                    }
                    records.put(record.clone()).await?;
                    record
                }
            };
            let material = self.material(&record).await?;
            context.reauthorize().await?;
            authority
                .authorize(&on_workflow(&material.command, &record.workflow_id))
                .await?;
            self.admit(&record, &material, &*authority, None).await
        })
        .await
    }

    async fn reconcile(&self, id: &str, authority: &dyn SubmissionAuthority) -> Result<SubmissionResult> {
        authority.authorize(&reading(None)).await?;
        with_admission_lock(&*self.admissions, id, async || {
            let record = self.owned(id, authority).await?;
            let material = self.material(&record).await?;
            authority
                .authorize(&on_workflow(&material.command, &record.workflow_id))
                .await?;
            self.admit(&record, &material, authority, None).await
        })
        .await
    }

    async fn inspect(&self, id: &str, authority: &dyn SubmissionAuthority) -> Result<SubmissionResult> {
        authority.authorize(&reading(None)).await?;
        let record = self.owned(id, authority).await?;
        authority.authorize(&reading(Some(&record.workflow_id))).await?;
        self.inspected_result(&record, authority).await
    }

    async fn list(&self, authority: &dyn SubmissionAuthority) -> Result<Vec<SubmissionResult>> {
        authority.authorize(&reading(None)).await?;
        let records = self.admissions.records().list().await.map_err(|_| unavailable())?;
        let mut results = Vec::new();
        for record in records.iter().filter(|record| owns(authority, record)) {
            match authority.authorize(&reading(Some(&record.workflow_id))).await {
                Ok(()) => results.push(self.inspected_result(record, authority).await?),
                // A narrowed workflow scope hides that admission, not the other owned ones.
                // Revocation and infrastructure failures still fail the entire operation.
                Err(error) if error.is(ErrorCode::WorkflowNotFound) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(results)
    }

    async fn owned(&self, id: &str, authority: &dyn SubmissionAuthority) -> Result<Admission> {
        let record = self.admissions.records().get(id).await.map_err(|_| unavailable())?;
        record.filter(|record| owns(authority, record)).ok_or_else(unavailable)
    }

    async fn material(&self, record: &Admission) -> Result<Material> {
        let sealed = self.stores.execution.get_inputs(&record.id).await?;
        let sealed = sealed.ok_or_else(unavailable)?;
        let var = |name: &str| sealed.vars.get(name).ok_or_else(unavailable);
        let command = SubmissionCommand::parse(var("command")?).map_err(|_| unavailable())?;
        let request = Request::parse(var("request")?).map_err(|_| unavailable())?;
        let admission = Admission::parse(var("admission")?).map_err(|_| unavailable())?;
        let actor = MutationActor::parse(var("actor")?).map_err(|_| unavailable())?;
        // Only the state and the run it names may differ from what was sealed.
        let current = Admission {
            state: record.state,
            run_id: record.run_id.clone(),
            ..admission
        };
        if request.id != record.request_id
            || actor.principal_id != record.principal_id
            || current != *record
            || sealed.workflow_id != record.workflow_id
            || sealed.workflow_version != record.workflow_version
        {
            return Err(unavailable());
        }
        Ok(Material {
            command,
            request,
            actor,
        })
    }

    async fn verify_accepted(&self, record: &Admission, authority: &dyn SubmissionAuthority) -> Result<()> {
        let run_id = record.run_id.as_deref().filter(|id| !id.is_empty());
        let run_id = run_id.filter(|_| record.state == AdmissionState::Accepted);
        let run_id = run_id.ok_or_else(unavailable)?;
        let Material { command, actor, .. } = self.material(record).await?;
        let command = on_workflow(&command, &record.workflow_id);
        authority.authorize(&command).await?;
        if self.find_root(record).await?.as_deref() != Some(run_id) {
            return Err(unavailable());
        }
        require_admission_execution_policy(&self.stores, &policy_binding(record, &actor, &command)?).await?;
        let linked = self.stores.requests.get(&record.request_id).await?;
        if linked.is_none_or(|request| request.program_run_id.as_deref() != Some(run_id)) {
            return Err(unavailable());
        }
        let verifier = authority.verifier().ok_or_else(unavailable)?;
        verifier.verify_run_admitted(run_id).await?;
        authority.authorize(&command).await
    }

    async fn inspected_result(
        &self,
        record: &Admission,
        authority: &dyn SubmissionAuthority,
    ) -> Result<SubmissionResult> {
        if record.state != AdmissionState::Accepted {
            return result(record);
        }
        if self.verify_accepted(record, authority).await.is_ok() {
            return result(record);
        }
        // Read paths retain correlation but never repair or downgrade the persisted record.
        result(&Admission {
            state: AdmissionState::RecoverableFailure,
            ..record.clone()
        })
    }

    async fn first_event(&self, run_id: &str) -> Result<Option<orrery_model::OrreryEvent>> {
        let first = EventRange {
            limit: Some(1),
            ..EventRange::default()
        };
        Ok(self.stores.events.read_range(run_id, first).await?.into_iter().next())
    }

    async fn read_root(&self, run_id: &str) -> Result<Root> {
        let first = self.first_event(run_id).await?.ok_or_else(unavailable)?;
        let OrreryEventPayload::RunCreated(created) = &first.payload else {
            return Err(unavailable());
        };
        let sealed = first.execution_payload_ref.is_some();
        if created.execution_inputs_stored && !sealed {
            return Err(unavailable());
        }
        // The correlation can coincide with a sensitive value. Recovery reads the sealed original,
        // never treats redacted public metadata as absence of a durable root.
        let sync = self.stores.events.event_sync().ok_or_else(unavailable)?;
        let OrreryEventPayload::RunCreated(created) = sync.synchronize_event(&first).await?.payload else {
            return Err(unavailable());
        };
        let correlation = created.request_admission_id.clone();
        Ok(Root {
            correlation: correlation.filter(|id| sealed && !id.is_empty()),
            created,
        })
    }

    /// Request associations are many-to-one; only the admission's program root is recoverable here.
    async fn find_root(&self, record: &Admission) -> Result<Option<String>> {
        let named = |id: Option<String>| id.filter(|id| !id.is_empty());
        let request = self.stores.requests.get(&record.request_id).await?;
        let linked = named(request.and_then(|request| request.program_run_id));
        let own = named(record.run_id.clone());
        if own.is_some() && linked.is_some() && own != linked {
            return Err(unavailable());
        }
        let reserved = named(record.reserved_run_id.clone());
        if let Some(recorded) = own.or(linked) {
            if reserved.is_some_and(|reserved| reserved != recorded) {
                return Err(unavailable());
            }
            self.read_root(&recorded).await?.verify(record)?;
            return Ok(Some(recorded));
        }
        if let Some(reserved) = reserved {
            if self.first_event(&reserved).await?.is_none() {
                return Ok(None);
            }
            self.read_root(&reserved).await?.verify(record)?;
            return Ok(Some(reserved));
        }
        // Old incomplete admissions have no unambiguous correlation. Fail closed rather than
        // guessing which associated run was the root or launching a duplicate.
        if record.correlation_version.is_none_or(|version| version == 0) {
            return Err(unavailable());
        }
        let mut found = None;
        let mut several = false;
        for run_id in self.stores.events.list_runs().await? {
            let root = self.read_root(&run_id).await?;
            if root.has_parent()
                || root.created.request_id.as_ref() != Some(&record.request_id)
                || !root.correlated(record)
            {
                continue;
            }
            root.verify(record)?;
            several |= found.replace(run_id).is_some();
        }
        if several { Err(unavailable()) } else { Ok(found) }
    }

    async fn admit(
        &self,
        record: &Admission,
        material: &Material,
        authority: &dyn SubmissionAuthority,
        captured: Option<Rc<dyn CapturedLaunch>>,
    ) -> Result<SubmissionResult> {
        // Accepted projections never grant permission to restore ownership, links or policy.
        if record.state == AdmissionState::Accepted {
            return self.inspected_result(record, authority).await;
        }
        let mut current = record.clone();
        if self.accept(&mut current, material, authority, captured).await.is_err() {
            current.state = AdmissionState::RecoverableFailure;
            // If the failure marker cannot be written, prepared remains discoverable and
            // reconcilable.
            let _ = self.admissions.records().put(current.clone()).await;
        }
        // Execution is the adapter's responsibility, only after this durable boundary.
        result(&current)
    }

    /// Find or start the admission's root, link it and store the acceptance. `current` keeps how far
    /// this got.
    async fn accept(
        &self,
        current: &mut Admission,
        material: &Material,
        authority: &dyn SubmissionAuthority,
        captured: Option<Rc<dyn CapturedLaunch>>,
    ) -> Result<()> {
        let Material {
            command,
            request,
            actor,
        } = material;
        let command = &on_workflow(command, &current.workflow_id);
        // Only this freshly prepared, mutex-held admission owns a capture. It cannot have an earlier
        // root. Historical/uncertain admission still scans fail-closed.
        let found = match &captured {
            Some(_) => None,
            None => self.find_root(current).await?,
        };
        authority.authorize(command).await?;
        let run_id = match found {
            Some(run_id) => run_id,
            None => self.launch(current, material, authority, captured).await?,
        };
        current.run_id = Some(run_id.clone());
        // Historical or uncertain roots must already have their first-attachment policy.
        require_admission_execution_policy(&self.stores, &policy_binding(current, actor, command)?).await?;
        self.admissions.records().put(current.clone()).await?;
        // Refuse a provider that advertised correlation but failed to persist it.
        if self.find_root(current).await?.as_ref() != Some(&run_id) {
            return Err(unavailable());
        }
        authority.authorize(command).await?;
        authority.on_run_admitted(&run_id).await?;
        let requests = &self.stores.requests;
        let stored = requests.get(&current.request_id).await?;
        let linked = stored.as_ref().and_then(|request| request.program_run_id.as_ref());
        // The projection and root link are published together, before execution is accepted.
        // Settlement requires that link. Once linked, this service must not rewrite the Request:
        // even preserving a read status races a concurrent settle. The admission mutex serializes all
        // first-link writers, including recovery.
        match linked.filter(|id| !id.is_empty()) {
            Some(linked) if *linked != run_id => return Err(unavailable()),
            Some(_) => {}
            None => {
                let inputs = self.stores.execution.get_inputs(&run_id).await?;
                let mut document = projected(request, inputs.as_ref())?;
                if let Some(stored) = stored {
                    document.status = stored.status;
                    document.updated_at = stored.updated_at;
                }
                document.program_run_id = Some(run_id);
                requests.put(document).await?;
            }
        }
        current.state = AdmissionState::Accepted;
        self.verify_accepted(current, authority).await?;
        self.admissions.records().put(current.clone()).await
    }

    /// Start the run of an admission that has none, and publish the policy of its execution.
    async fn launch(
        &self,
        current: &mut Admission,
        material: &Material,
        authority: &dyn SubmissionAuthority,
        captured: Option<Rc<dyn CapturedLaunch>>,
    ) -> Result<String> {
        let Material {
            command,
            request,
            actor,
        } = material;
        // Private preparation may already have provisioned a workspace. Never repeat an uncertain
        // external effect when no authenticated creation event was published.
        let reserved = current.reserved_run_id.clone().filter(|id| !id.is_empty());
        if let Some(reserved) = &reserved
            && self.stores.execution.get_inputs(reserved).await?.is_some()
        {
            return Err(unavailable());
        }
        let recorded = RecordedLaunch {
            generation_id: current.generation_id.clone(),
            workflow: WorkflowIdentity {
                id: current.workflow_id.clone(),
                version: current.workflow_version.clone(),
                revision: current.workflow_revision.clone(),
            },
        };
        let launch = match captured {
            Some(captured) => captured,
            None => {
                self.launches
                    .restore_launch(recorded.clone(), &current.request_id)
                    .await?
            }
        };
        require_correlation(&*launch)?;
        if launch.generation_id() != recorded.generation_id || *launch.workflow() != recorded.workflow {
            return Err(unavailable());
        }
        let options = launch_options(command, request, actor, &current.id, reserved.clone());
        launch.validate_start_run(options.clone()).await?;
        // Request persistence is retried only before a root exists; never overwrite settlement.
        // Until start_run has persisted its authoritative sensitivity overlay we cannot know which
        // Request fields repeat a sensitive launch value. Keep a safe provisional document; execution
        // receives the original Request through protected vars.
        self.stores.requests.put(public_request(request)).await?;
        let command = &on_workflow(command, &current.workflow_id);
        authority.authorize(command).await?;
        let run_id = launch.start_run(options).await?;
        if reserved.is_some_and(|reserved| reserved != run_id) {
            return Err(unavailable());
        }
        current.run_id = Some(run_id.clone());
        authority.authorize(command).await?;
        publish_admission_execution_policy(&self.stores, &policy_binding(current, actor, command)?).await?;
        Ok(run_id)
    }

    /// Whether the admission a receipt speaks for is accepted, by the record itself.
    async fn verify_receipt(&self, command: &Json, binding: Option<JsonObject>, receipt: &Receipt) -> Result<()> {
        if text(&binding, "admissionId").as_ref() != Some(&receipt.admission_id)
            || text(&binding, "requestId").as_ref() != Some(&receipt.request_id)
        {
            return Err(unavailable());
        }
        let authority = self.authority()?;
        let record = self.owned(&receipt.admission_id, &*authority).await?;
        let material = self.material(&record).await?;
        let command = SubmissionCommand::parse(command).map_err(|_| unavailable())?;
        if !same_command(&material.command, &command)?
            || record.state != AdmissionState::Accepted
            || record.run_id.as_ref() != Some(&receipt.run_id)
            || record.request_id != receipt.request_id
        {
            return Err(unavailable());
        }
        self.verify_accepted(&record, &*authority).await
    }
}

/// An accepted receipt.
struct Receipt {
    admission_id: String,
    request_id: String,
    run_id: String,
}

fn owns(authority: &dyn SubmissionAuthority, record: &Admission) -> bool {
    record.workspace_id == authority.workspace_id() && record.principal_id == authority.actor().principal_id
}

fn seal(record: &Admission, material: &Material) -> ExecutionInputs {
    let vars = [
        ("command", to_value(&material.command)),
        ("request", to_value(&material.request)),
        ("admission", to_value(record)),
        ("actor", to_value(&material.actor)),
    ];
    ExecutionInputs {
        run_id: record.id.clone(),
        workflow_id: record.workflow_id.clone(),
        workflow_version: record.workflow_version.clone(),
        sensitive_names: vars.iter().map(|(name, _)| (*name).to_owned()).collect(),
        vars: vars.into_iter().map(|(name, value)| (name.to_owned(), value)).collect(),
        secrets: vec![],
        sensitivity_refs: None,
        turn_limit: None,
    }
}

#[async_trait(?Send)]
impl RetryOperation for Submissions {
    fn kind(&self) -> RetryOperationKind {
        RetryOperationKind::RequestSubmit
    }

    fn canonicalize(&self, command: &Json) -> Result<Json> {
        let invalid = |message| OrreryError::new(ErrorCode::WorkflowInputInvalid, message);
        let (Json::Object(input), Ok(Json::Object(mut normalized))) =
            (command, SUBMISSION_COMMAND_SCHEMA.safe_parse(command))
        else {
            return Err(invalid("Invalid Request submission"));
        };
        // Detect unknown nested source/override fields stripped by legacy schemas.
        let mut original = input.clone();
        let title = normalized.get("title").cloned().unwrap_or_default();
        let given = original.insert("title".into(), title).unwrap_or_default();
        if canonical_json_unbounded(&Json::Object(original))
            != canonical_json_unbounded(&Json::Object(normalized.clone()))
        {
            return Err(invalid("Unknown Request submission fields"));
        }
        normalized.insert("title".into(), given);
        normalized
            .entry("vars")
            .or_insert_with(|| Json::Object(JsonObject::new()));
        json::parse(&canonical_json_unbounded(&Json::Object(normalized))).map_err(OrreryError::foreign)
    }

    fn validates_fresh(&self) -> bool {
        true
    }

    async fn validate_fresh(&self, command: Json) -> Result<()> {
        let authority = self.authority()?;
        self.validate_launch(&read_command(&command)?, &*authority, None)
            .await?;
        Ok(())
    }

    async fn prepare(&self, command: Json, context: Rc<dyn RetryContext>) -> Result<Json> {
        let admission_id = format!("admission_{}", random_uuid());
        let request_id = new_id_at(IdPrefix::Request, self.clock.now().try_into().unwrap_or(0));
        let mut binding = JsonObject::new();
        binding.insert("admissionId".into(), admission_id.clone().into());
        binding.insert("requestId".into(), request_id.clone().into());
        context.bind(binding).await?;
        let reservation = Reservation {
            admission_id,
            request_id,
            context,
        };
        let command = read_command(&command)?;
        let admitted = self.prepare_admission(&command, self.authority()?, Some(reservation));
        Ok(to_value(&admitted.await?))
    }

    async fn recover(&self, _command: Json, context: Rc<dyn RetryContext>) -> Result<Json> {
        Ok(to_value(&self.recover_reserved(&*context).await?))
    }
}

#[async_trait(?Send)]
impl RetryClaimChecks for Submissions {
    async fn authorize_claim(&self, command: Json, binding: Option<JsonObject>, compacted: bool) -> Result<()> {
        let command = read_command(&command)?;
        let authority = self.authority()?;
        authority.authorize(&command).await?;
        // A compacted claim (#399) keeps only the command's grant fields; the workflow a
        // default-workflow submission resolved to is on its admission, so that record must be there to
        // reauthorize against.
        let record = match text(&binding, "admissionId") {
            Some(id) => self.admissions.records().get(&id).await?,
            None => None,
        };
        match record {
            None if compacted => Err(unavailable()),
            None => Ok(()),
            Some(record) if !owns(&*authority, &record) => Err(unavailable()),
            Some(record) => authority.authorize(&on_workflow(&command, &record.workflow_id)).await,
        }
    }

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
        let Ok(SubmissionResult::Accepted {
            admission_id,
            request_id,
            run_id,
        }) = json::from_value(result)
        else {
            return Err(unavailable());
        };
        let receipt = Receipt {
            admission_id,
            request_id,
            run_id,
        };
        if self.verify_receipt(&command, binding, &receipt).await.is_ok() {
            return Ok(());
        }
        Err(OrreryError::new(
            ErrorCode::RunState,
            "Request admission acceptance is unavailable; inspect the original admission",
        )
        .with_details(json!({
            "operationId": operation_id,
            "admissionId": receipt.admission_id,
            "requestId": receipt.request_id,
            "runId": receipt.run_id,
        })))
    }
}

/// The caller's authority as the claim store sees it.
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
        self.0.authorize(&read_command(command)?).await
    }
}

pub struct RequestSubmissionService {
    retries: Option<Rc<RegisteredRetryClaims>>,
    submissions: Rc<Submissions>,
}

impl RequestSubmissionService {
    /// Fails when the retry claims already have a service for submissions.
    pub fn new(options: RequestSubmissionOptions) -> Result<Self> {
        let submissions = Rc::new(Submissions {
            stores: options.stores,
            clock: options.clock,
            admissions: options.admissions,
            launches: options.launches,
            authorities: AsyncLocal::new(),
        });
        if let Some(retries) = &options.retries {
            retries.register(submissions.clone(), Some(submissions.clone()))?;
        }
        Ok(RequestSubmissionService {
            retries: options.retries,
            submissions,
        })
    }

    /// Run `action` with the authority that the retry operation of this service asks.
    pub fn with_retry_authority<'a, T: 'a>(
        &self,
        authority: Rc<dyn SubmissionAuthority>,
        action: impl Future<Output = T> + 'a,
    ) -> LocalBoxFuture<'a, T> {
        Box::pin(self.submissions.authorities.run(Rc::new(authority), action))
    }

    /// Submit under the shared retry ledger, whether or not the caller has a key.
    pub async fn submit_retry(
        &self,
        command: &SubmissionCommand,
        retry: RetryOptions,
        authority: Rc<dyn SubmissionAuthority>,
    ) -> Result<RetryResult<SubmissionResult>> {
        let Some(retries) = self.retries.clone() else {
            return Err(OrreryError::new(
                ErrorCode::NotSupported,
                "Retry admission is not configured",
            ));
        };
        let caller = Rc::new(Caller(authority.clone()));
        let (operation, command) = (self.submissions.clone(), to_value(command));
        let admitted = finish(async move { retries.execute(operation, command, retry, caller).await });
        let answer = self.with_retry_authority(authority, admitted).await?;
        answer.try_map(|receipt| json::from_value(receipt).map_err(|_| unavailable()))
    }
}

#[async_trait(?Send)]
impl SubmissionService for RequestSubmissionService {
    async fn submit(
        &self,
        command: SubmissionCommand,
        authority: Rc<dyn SubmissionAuthority>,
        retry: Option<RetryOptions>,
    ) -> Result<SubmissionResult> {
        let retry = retry.unwrap_or_default();
        if self.retries.is_some() {
            let response = self.submit_retry(&command, retry, authority).await?;
            return match response {
                RetryResult::Resolved { result, .. } => Ok(result),
                RetryResult::InProgress { .. } => Err(OrreryError::new(
                    ErrorCode::RunState,
                    "Request admission is in progress",
                )
                .with_details(to_value(&response))),
            };
        }
        if retry.idempotency_key.is_some() {
            return Err(OrreryError::new(
                ErrorCode::NotSupported,
                "Retry admission is not configured",
            ));
        }
        let submissions = self.submissions.clone();
        finish(async move { submissions.prepare_admission(&command, authority, None).await }).await
    }

    async fn reconcile(&self, admission_id: &str, authority: Rc<dyn SubmissionAuthority>) -> Result<SubmissionResult> {
        let (submissions, id) = (self.submissions.clone(), admission_id.to_owned());
        finish(async move { submissions.reconcile(&id, &*authority).await }).await
    }

    async fn inspect(&self, admission_id: &str, authority: Rc<dyn SubmissionAuthority>) -> Result<SubmissionResult> {
        self.submissions.inspect(admission_id, &*authority).await
    }

    async fn list(&self, authority: Rc<dyn SubmissionAuthority>) -> Result<Vec<SubmissionResult>> {
        self.submissions.list(&*authority).await
    }
}
