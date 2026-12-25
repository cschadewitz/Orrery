//! Bounded first-attachment fence, from packages/engine/src/admission-execution.ts. Admission
//! receipts remain in the existing retry journal.

use async_trait::async_trait;
use orrery_base::{ErrorCode, Json, OrreryError, Result};
use orrery_core::canonical_json_unbounded;
use orrery_core::util::hash::sha256;
use orrery_core::workflow::workflow_revision;
use orrery_js::json::to_value;
use orrery_model::generated::events_events::RunStarted;
use orrery_model::{OrreryEvent, OrreryEventPayload, OrreryEventType, RunStatus};
use orrery_run::run_context::RunContext;
use orrery_schema::Parse as _;
use orrery_store::{EventRange, EventSync, Stores};
use orrery_sys::crypto::random_uuid;

pub use crate::generated::admission_execution::{
    AdmissionExecutionBinding, AdmissionExecutionBindingActor, AdmissionExecutionBindingKind, AdmissionExecutionPolicy,
    Identity,
};
use crate::generated::admission_execution::{Attempt, Evidence, Intent, Start};
use crate::generated::configuration_generation::GENERATION_SNAPSHOT_SCHEMA;

/// Trusted current authority; invoked inside the interpreter's actual run lease.
#[async_trait(?Send)]
pub trait AdmissionExecutionRuntime {
    async fn authorize(&self, policy: &AdmissionExecutionPolicy) -> Result<()>;
}

fn policy_key(id: &str) -> String {
    format!("admission-execution-policy:{id}")
}

fn intent_key(id: &str) -> String {
    format!("admission-execution-intent:{id}")
}

fn attempt_key(id: &str) -> String {
    format!("admission-execution-attempt:{id}")
}

fn start_key(id: &str) -> String {
    format!("admission-execution-start:{id}")
}

fn unavailable() -> OrreryError {
    OrreryError::new(
        ErrorCode::RunState,
        "admitted execution evidence is missing, ambiguous or invalid",
    )
}

fn digest(value: &Json) -> String {
    sha256(&canonical_json_unbounded(value))
}

fn equal(a: Option<&Json>, b: Option<&Json>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => canonical_json_unbounded(a) == canonical_json_unbounded(b),
        (None, None) => true,
        _ => false,
    }
}

fn synchronizer(stores: &Stores) -> Result<&dyn EventSync> {
    stores.events.event_sync().ok_or_else(unavailable)
}

async fn original(stores: &Stores, event: &OrreryEvent) -> Result<Json> {
    let Some(payload_ref) = &event.execution_payload_ref else {
        return Err(unavailable());
    };
    let kind = event.event_type();
    stores
        .execution
        .get_payload(&event.run_id, payload_ref, kind.as_str())
        .await
}

fn evidence(event: &OrreryEvent, payload: &Json) -> Result<Evidence> {
    Ok(Evidence {
        event_id: event.id.clone(),
        event_seq: event.seq,
        execution_payload_ref: event.execution_payload_ref.clone().ok_or_else(unavailable)?,
        event_digest: digest(&to_value(event)),
        payload_digest: digest(payload),
    })
}

/// A run's creation, and what it recorded privately when there is such a record: an admission's
/// correlation is never in the public event.
async fn root(stores: &Stores, run_id: &str) -> Result<(OrreryEvent, Json)> {
    let first = EventRange {
        limit: Some(1),
        ..EventRange::default()
    };
    let first = stores.events.read_range(run_id, first).await?.into_iter().next();
    let event = first.ok_or_else(unavailable)?;
    let OrreryEventPayload::RunCreated(created) = &event.payload else {
        return Err(unavailable());
    };
    if event.run_id != run_id || event.seq != 0 {
        return Err(unavailable());
    }
    let payload = match &event.execution_payload_ref {
        Some(_) => original(stores, &event).await?,
        None => to_value(created),
    };
    Ok((event, payload))
}

/// Whether a run's creation names the admission it came from.
fn admitted(payload: &Json) -> bool {
    payload.get("requestAdmissionId").is_some() || payload.get("directAdmissionId").is_some()
}

struct Creation {
    event: OrreryEvent,
    payload: Json,
    generation_digest: String,
}

impl Creation {
    fn same(&self, other: &Creation) -> bool {
        self.event == other.event
            && equal(Some(&self.payload), Some(&other.payload))
            && self.generation_digest == other.generation_digest
    }
}

/// Whether the creation's private payload records exactly what the binding names.
fn records(payload: &Json, binding: &AdmissionExecutionBinding) -> bool {
    let text = |field: &str, expected: Option<&str>| payload.get(field).map(Json::as_str) == expected.map(Some);
    let same = |field: &str, expected: Option<Json>| equal(payload.get(field), expected.as_ref());
    let provisioned = |field: &str, expected: &Option<String>| {
        let found = payload
            .pointer("/workspace/rootProvisioning")
            .and_then(|root| root.get(field));
        found.map(Json::as_str) == expected.as_deref().map(Some)
    };
    let admission = Some(binding.admission_id.as_str());
    let correlated = match binding.kind {
        AdmissionExecutionBindingKind::Request => {
            text("requestAdmissionId", admission) && text("directAdmissionId", None) && binding.request_id.is_some()
        }
        AdmissionExecutionBindingKind::Direct => {
            text("directAdmissionId", admission) && text("requestAdmissionId", None)
        }
    };
    let provenance = payload.get("provenance");
    let generation = provenance.and_then(|provenance| provenance.get("configGeneration"));
    let workflow = provenance.and_then(|provenance| provenance.get("workflow"));
    let stored = |field: &str| payload.get(field) == Some(&Json::Bool(true));
    stored("executionInputsStored")
        && stored("workflowStored")
        && text("parentRunId", None)
        && text("parentStepRunId", None)
        && text("workflowId", Some(&binding.workflow.id))
        && text("workflowVersion", Some(&binding.workflow.version))
        && same("actor", Some(to_value(&binding.actor)))
        && text("requestId", binding.request_id.as_deref())
        && text("workItemId", binding.work_item_id.as_deref())
        && same("origin", binding.origin.as_ref().map(to_value))
        && same("coordinator", binding.coordinator.as_ref().map(to_value))
        && same("collaboration", binding.collaboration.as_ref().map(to_value))
        && provisioned("ref", &binding.git_ref)
        && provisioned("refObject", &binding.git_ref_object)
        && correlated
        && generation.and_then(Json::as_str) == Some(&binding.generation_id)
        && equal(workflow, Some(&to_value(&binding.workflow)))
}

async fn validate_creation(stores: &Stores, binding: &AdmissionExecutionBinding) -> Result<Creation> {
    let (event, payload) = root(stores, &binding.run_id).await?;
    let inputs = stores.execution.get_inputs(&binding.run_id).await?;
    let own_inputs = inputs.is_some_and(|inputs| {
        inputs.run_id == binding.run_id
            && inputs.workflow_id == binding.workflow.id
            && inputs.workflow_version == binding.workflow.version
    });
    if event.execution_payload_ref.is_none() || !own_inputs || !records(&payload, binding) {
        return Err(unavailable());
    }
    let generation = stores.execution.get_generation(&binding.generation_id).await?;
    let generation = generation.and_then(|raw| GENERATION_SNAPSHOT_SCHEMA.safe_parse(&raw).ok());
    // A generation pins configuration/defaults, not every explicitly selectable historical
    // version. The capture of a launch may legitimately select an older immutable stored
    // definition. The authenticated creation and exact stored definition bind that independent
    // selection.
    let workflow = &binding.workflow;
    let definition = stores.workflows.get(&workflow.id, &workflow.version).await?;
    let (Some(generation), Some(definition)) = (generation, definition) else {
        return Err(unavailable());
    };
    if generation.get("id").and_then(Json::as_str) != Some(&binding.generation_id)
        || definition.id != workflow.id
        || definition.version != workflow.version
        || workflow_revision(&definition) != workflow.revision
    {
        return Err(unavailable());
    }
    Ok(Creation {
        event,
        payload,
        generation_digest: digest(&generation),
    })
}

fn checked(binding: &AdmissionExecutionBinding) -> Result<AdmissionExecutionBinding> {
    Ok(AdmissionExecutionBinding::parse(&to_value(binding))?)
}

fn same_binding(a: &AdmissionExecutionBinding, b: &AdmissionExecutionBinding) -> bool {
    equal(Some(&to_value(a)), Some(&to_value(b)))
}

/// Fresh creation only. Call before returning accepted; never use to repair recovery evidence.
pub async fn publish_admission_execution_policy(
    stores: &Stores,
    binding: &AdmissionExecutionBinding,
) -> Result<AdmissionExecutionPolicy> {
    write_policy(stores, checked(binding)?).await
}

/// The pre-publication phase of a two-phase policy publish: durably record, before the run exists,
/// that this exact binding will be published for it. Write-once; repeating it with the same
/// binding is a no-op, and it is refused once the run has been created.
pub async fn reserve_admission_execution_policy(stores: &Stores, binding: &AdmissionExecutionBinding) -> Result<()> {
    let binding = checked(binding)?;
    let key = intent_key(&binding.run_id);
    if let Some(existing) = stores.execution.get_generation(&key).await? {
        return match Intent::parse(&existing) {
            Ok(intent) if same_binding(&intent.binding, &binding) => Ok(()),
            _ => Err(unavailable()),
        };
    }
    if stores.events.last_seq(&binding.run_id).await?.is_some() {
        return Err(unavailable());
    }
    stores
        .execution
        .put_generation(&key, to_value(&Intent { binding }))
        .await
}

/// The commit phase: publish the policy a reservation named, or verify the one already published.
/// Only an exact reservation written before the run was created allows a publish after an
/// interruption, and only while the run has its creation alone (nothing attached). A reservation
/// that names another binding refuses even a published policy. A published policy with no
/// reservation (a direct admission from before #2151 reserved) is verified, never rewritten; with
/// neither, nothing is published.
pub async fn complete_admission_execution_policy(
    stores: &Stores,
    binding: &AdmissionExecutionBinding,
) -> Result<AdmissionExecutionPolicy> {
    let binding = checked(binding)?;
    let reserved = stores.execution.get_generation(&intent_key(&binding.run_id)).await?;
    if let Some(reserved) = &reserved {
        match Intent::parse(reserved) {
            Ok(intent) if same_binding(&intent.binding, &binding) => {}
            _ => return Err(unavailable()),
        }
    }
    let published = stores.execution.get_generation(&policy_key(&binding.run_id)).await?;
    if published.is_some() {
        return require_admission_execution_policy(stores, &binding).await;
    }
    if reserved.is_none() {
        return Err(unavailable());
    }
    write_policy(stores, binding).await
}

async fn write_policy(stores: &Stores, binding: AdmissionExecutionBinding) -> Result<AdmissionExecutionPolicy> {
    let run_id = binding.run_id.clone();
    for key in [policy_key(&run_id), attempt_key(&run_id), start_key(&run_id)] {
        if stores.execution.get_generation(&key).await?.is_some() {
            return Err(unavailable());
        }
    }
    let sync = synchronizer(stores)?;
    let created = validate_creation(stores, &binding).await?;
    if stores.events.last_seq(&run_id).await? != Some(0) {
        return Err(unavailable());
    }
    sync.synchronize_event(&created.event).await?;
    if !created.same(&validate_creation(stores, &binding).await?) {
        return Err(unavailable());
    }
    let policy = AdmissionExecutionPolicy {
        creation: evidence(&created.event, &created.payload)?,
        generation_digest: created.generation_digest,
        binding,
    };
    stores
        .execution
        .put_generation(&policy_key(&run_id), to_value(&policy))
        .await?;
    require_admission_execution_policy(stores, &policy.binding).await
}

/// Read/verify only. Missing policy is unknown, never permission to manufacture a new one.
pub async fn require_admission_execution_policy(
    stores: &Stores,
    binding: &AdmissionExecutionBinding,
) -> Result<AdmissionExecutionPolicy> {
    let binding = checked(binding)?;
    let published = stores.execution.get_generation(&policy_key(&binding.run_id)).await?;
    let policy = published.and_then(|raw| AdmissionExecutionPolicy::parse(&raw).ok());
    let policy = policy
        .filter(|policy| same_binding(&policy.binding, &binding))
        .ok_or_else(unavailable)?;
    let created = validate_creation(stores, &binding).await?;
    if policy.generation_digest != created.generation_digest
        || policy.creation != evidence(&created.event, &created.payload)?
    {
        return Err(unavailable());
    }
    synchronizer(stores)?.synchronize_event(&created.event).await?;
    if !created.same(&validate_creation(stores, &binding).await?) {
        return Err(unavailable());
    }
    Ok(policy)
}

/// Whether an admitted run was attached once already.
#[derive(Clone, Debug, PartialEq)]
pub enum AdmissionExecutionStatus {
    Ready(Box<AdmissionExecutionPolicy>),
    Started(Box<AdmissionExecutionPolicy>),
    /// Admitted, but its policy was never published.
    Unknown,
    /// Its evidence does not hold.
    Blocked,
    /// Not started by an admission.
    Ordinary,
}

impl AdmissionExecutionStatus {
    pub fn state(&self) -> &'static str {
        match self {
            AdmissionExecutionStatus::Ready(_) => "ready",
            AdmissionExecutionStatus::Started(_) => "started",
            AdmissionExecutionStatus::Unknown => "unknown",
            AdmissionExecutionStatus::Blocked => "blocked",
            AdmissionExecutionStatus::Ordinary => "ordinary",
        }
    }

    pub fn policy(&self) -> Option<&AdmissionExecutionPolicy> {
        match self {
            AdmissionExecutionStatus::Ready(policy) | AdmissionExecutionStatus::Started(policy) => Some(policy),
            AdmissionExecutionStatus::Unknown
            | AdmissionExecutionStatus::Blocked
            | AdmissionExecutionStatus::Ordinary => None,
        }
    }
}

async fn inspect(stores: &Stores, run_id: &str) -> Result<AdmissionExecutionStatus> {
    let Some(raw) = stores.execution.get_generation(&policy_key(run_id)).await? else {
        let (_, payload) = root(stores, run_id).await?;
        return Ok(match admitted(&payload) {
            true => AdmissionExecutionStatus::Unknown,
            false => AdmissionExecutionStatus::Ordinary,
        });
    };
    let published = AdmissionExecutionPolicy::parse(&raw).map_err(|_| unavailable())?;
    if published.binding.run_id != run_id {
        return Err(unavailable());
    }
    let policy = require_admission_execution_policy(stores, &published.binding).await?;
    let starts = EventRange {
        types: Some(vec![OrreryEventType::RunStarted.as_str().to_owned()]),
        limit: Some(2),
        ..EventRange::default()
    };
    let starts = stores.events.read_range(run_id, starts).await?;
    let attempted = stores.execution.get_generation(&attempt_key(run_id)).await?;
    let witnessed = stores.execution.get_generation(&start_key(run_id)).await?;
    if attempted.is_none() && witnessed.is_none() && starts.is_empty() {
        if stores.events.last_seq(run_id).await? != Some(0) {
            return Err(unavailable());
        }
        return Ok(AdmissionExecutionStatus::Ready(Box::new(policy)));
    }
    let attempt = attempted
        .and_then(|raw| Attempt::parse(&raw).ok())
        .ok_or_else(unavailable)?;
    let witness = witnessed
        .and_then(|raw| Start::parse(&raw).ok())
        .ok_or_else(unavailable)?;
    let [started] = starts.as_slice() else {
        return Err(unavailable());
    };
    if attempt.run_id != run_id
        || attempt.policy_digest != digest(&to_value(&policy))
        || witness.run_id != run_id
        || witness.attempt_digest != digest(&to_value(&attempt))
        || started.seq != 1
        || witness.started != evidence(started, &original(stores, started).await?)?
    {
        return Err(unavailable());
    }
    synchronizer(stores)?.synchronize_event(started).await?;
    Ok(AdmissionExecutionStatus::Started(Box::new(policy)))
}

/// Safe projection only; uncertainty never makes an admitted root executable.
pub async fn read_admission_execution_status(stores: &Stores, run_id: &str) -> AdmissionExecutionStatus {
    inspect(stores, run_id)
        .await
        .unwrap_or(AdmissionExecutionStatus::Blocked)
}

/// Internal barrier. The caller must hold `rc.with_ownership` around this entire operation.
pub async fn prepare_admission_execution(
    stores: &Stores,
    rc: &RunContext,
    runtime: Option<&dyn AdmissionExecutionRuntime>,
    recovery: bool,
) -> Result<()> {
    let (_, payload) = root(stores, &rc.id).await?;
    let has_policy = stores.execution.get_generation(&policy_key(&rc.id)).await?.is_some();
    let admitted = admitted(&payload);
    if !admitted && !has_policy {
        return Ok(());
    }
    if !admitted || payload.get("parentRunId").is_some() {
        return Err(unavailable());
    }
    let policy = match inspect(stores, &rc.id).await? {
        AdmissionExecutionStatus::Ready(policy) => policy,
        // Prior start evidence is never permission for an admission retry to resume effects. Only
        // explicit resume/continuation keeps its existing, separate authority semantics.
        AdmissionExecutionStatus::Started(_) if recovery => return Ok(()),
        AdmissionExecutionStatus::Started(_)
        | AdmissionExecutionStatus::Unknown
        | AdmissionExecutionStatus::Blocked
        | AdmissionExecutionStatus::Ordinary => return Err(unavailable()),
    };
    let runtime = runtime.ok_or_else(unavailable)?;
    runtime.authorize(&policy).await?;
    if rc.state.borrow().run.status != RunStatus::Created {
        return Err(unavailable());
    }
    let attempt = to_value(&Attempt {
        run_id: rc.id.clone(),
        attempt_id: random_uuid(),
        policy_digest: digest(&to_value(&*policy)),
    });
    // Consumed before append. Any failure after this point is uncertain, never retried.
    let key = attempt_key(&rc.id);
    stores.execution.put_generation(&key, attempt.clone()).await?;
    if !equal(Some(&attempt), stores.execution.get_generation(&key).await?.as_ref()) {
        return Err(unavailable());
    }
    let started = rc.emit_owned(RunStarted {}.into()).await?;
    if started.seq != 1 {
        return Err(unavailable());
    }
    synchronizer(stores)?.synchronize_event(&started).await?;
    let witness = Start {
        run_id: rc.id.clone(),
        attempt_digest: digest(&attempt),
        started: evidence(&started, &original(stores, &started).await?)?,
    };
    stores
        .execution
        .put_generation(&start_key(&rc.id), to_value(&witness))
        .await?;
    // Reauthenticate records and current authority after all persistence, before effects.
    match inspect(stores, &rc.id).await? {
        AdmissionExecutionStatus::Started(verified) if verified == policy => runtime.authorize(&policy).await,
        AdmissionExecutionStatus::Started(_)
        | AdmissionExecutionStatus::Ready(_)
        | AdmissionExecutionStatus::Unknown
        | AdmissionExecutionStatus::Blocked
        | AdmissionExecutionStatus::Ordinary => Err(unavailable()),
    }
}
