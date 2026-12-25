//! Protected revision journal and exact-attempt interpreter bindings, from
//! packages/engine/src/revision-runtime.ts. There is no independent recovery ledger.

mod entry;
mod guards;
mod history;
mod steps;

use std::cell::Cell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AsyncLocal, Clock, ErrorCode, OrreryError, Result, Work, system_clock};
use orrery_core::events::reduce_run;
use orrery_model::admission_retry::{
    RetryAuthority, RetryClaims, RetryOperation, RetryOperationKind, RetryOptions, RetryResult,
};
use orrery_model::generated::events_events::OrreryEventInput;
use orrery_model::revision_input::RevisionPayload;
use orrery_model::{OrreryEvent, OrreryEventPayload, OrreryEventType, RunState, RunStatus, StepStatus};
use orrery_run::run_context::RunContext;
use orrery_store::{
    DurableEventAppend, EventJournal, EventObservation, ExecutionInputs, ExecutionObserveLimits, ExecutionSensitivity,
    LeaseRequest, ObservationLimits, Stores, execution_events, observe, unavailable, with_ownership,
};
use orrery_sys::crypto::random_uuid;

use self::entry::decode;
use self::guards::{Guards, guard_address, guard_for};
use self::history::validate_history;
use self::steps::Selected;
use super::delivery::{RevisionDelivery, RevisionDeliveryAuthority};
use super::input::{BoundaryStatus, RevisionBoundary, RevisionJournal, Stale, validate_revision_command, with_run};
use super::journal::{RevisionJournalEntry, RevisionLog, RunRevisionJournal};
use crate::generated::revision_runtime::ENVELOPE_SCHEMA;

/// Observation limits refuse an uncertain read; they never describe an empty boundary.
pub const REVISION_OBSERVATION_LIMITS: ObservationLimits = ObservationLimits {
    max_events: 100_000,
    max_bytes: 64 * 1024 * 1024,
};

pub struct RevisionRuntimeOptions {
    pub stores: Rc<Stores>,
    /// Live execution, run and resource, and revision-content authorization; never a cached grant.
    pub authorize_execution: Rc<dyn RevisionDeliveryAuthority>,
    pub clock: Option<Rc<dyn Clock>>,
    pub stale: Option<Stale>,
}

/// `createRevisionRuntime`. A handle: clones are the same runtime.
#[derive(Clone)]
pub struct RevisionRuntime {
    log: Rc<Log>,
    journal: Rc<RunRevisionJournal>,
    read_journal: Rc<RunRevisionJournal>,
    delivery: Rc<RevisionDelivery>,
}

impl RevisionRuntime {
    pub fn new(options: RevisionRuntimeOptions) -> Result<Self> {
        if options.stores.events.journal().is_none() {
            return Err(OrreryError::new(
                ErrorCode::NotSupported,
                "Revision runtime requires durable protected journal publication",
            ));
        }
        let stale = options.stale.unwrap_or_else(|| {
            Rc::new(|| OrreryError::new(ErrorCode::RevisionStale, "Revision destination is no longer available"))
        });
        let log = Rc::new(Log {
            stores: options.stores,
            clock: options.clock.unwrap_or_else(system_clock),
            stale: stale.clone(),
            contexts: AsyncLocal::new(),
            owned: AsyncLocal::new(),
            observation: AsyncLocal::new(),
            selected: Selected::default(),
        });
        let journal = Rc::new(RunRevisionJournal::new(log.clone(), stale.clone()));
        let read_journal = Rc::new(RunRevisionJournal::new(Rc::new(Observed(log.clone())), stale.clone()));
        let delivery = RevisionDelivery::new(journal.clone(), options.authorize_execution, stale);
        Ok(RevisionRuntime {
            log,
            journal,
            read_journal,
            delivery: Rc::new(delivery),
        })
    }

    pub fn journal(&self) -> Rc<dyn RevisionJournal> {
        self.journal.clone()
    }

    /// Reads over a complete durable observation, without execution ownership.
    pub fn read_journal(&self) -> Rc<dyn RevisionJournal> {
        self.read_journal.clone()
    }

    /// Fresh-claim validation may only reuse an already-held fence, never acquire one.
    pub fn assert_retry_fence(&self) -> Rc<dyn Fn(&str) -> Result<()>> {
        let log = self.log.clone();
        Rc::new(move |run_id| log.ensure_owned(run_id))
    }

    /// Trusted composition only: a refused run fence must not allocate a retry claim.
    pub fn fence_retries(&self, claims: Rc<dyn RetryClaims>) -> Rc<dyn RetryClaims> {
        Rc::new(FencedRetries {
            log: self.log.clone(),
            claims,
        })
    }

    /// The caller supplies current authenticated read scope; no execution ownership is implied.
    pub async fn read_boundaries(&self, run_id: &str) -> Result<Vec<RevisionBoundary>> {
        let log = &self.log;
        log.with_observation(run_id, async || {
            with_run(&*self.read_journal, run_id, async |tx| {
                let mut boundaries = Vec::new();
                for entry in &log.observed(run_id)?.entries {
                    if let RevisionJournalEntry::Boundary { boundary } = entry {
                        boundaries.extend(tx.boundary(&boundary.target.destination_id).await?);
                    }
                }
                Ok(boundaries)
            })
            .await
        })
        .await
    }
}

/// The run whose journal may be written to, for as long as the fence is held.
struct Owned {
    run_id: String,
    active: Cell<bool>,
}

/// One complete history of a run, as it was.
struct Observation {
    run_id: String,
    public: EventObservation,
    entries: Vec<RevisionJournalEntry>,
    state: RunState,
}

fn observation_uncertain() -> OrreryError {
    OrreryError::new(
        ErrorCode::RunState,
        "Revision observation changed or is incomplete; refresh before acting",
    )
    .with_details(orrery_base::json!({ "reason": "revision-observation-uncertain" }))
}

fn not_supported(message: &str) -> OrreryError {
    OrreryError::new(ErrorCode::NotSupported, message)
}

/// The revision journal of every run, in the runs' protected event logs.
struct Log {
    stores: Rc<Stores>,
    clock: Rc<dyn Clock>,
    stale: Stale,
    /// The run that an interpreter here works on.
    contexts: AsyncLocal<RunContext>,
    owned: AsyncLocal<Owned>,
    observation: AsyncLocal<Observation>,
    selected: Selected,
}

impl Log {
    fn stale(&self) -> OrreryError {
        (self.stale)()
    }

    fn events(&self) -> Result<&dyn EventJournal> {
        self.stores
            .events
            .journal()
            .ok_or_else(|| not_supported("Revision runtime requires durable protected journal publication"))
    }

    fn guards(&self) -> Guards<'_> {
        Guards {
            execution: &*self.stores.execution,
        }
    }

    async fn state(&self, run_id: &str) -> Result<RunState> {
        let events = self.stores.events.read(run_id).await?;
        reduce_run(&execution_events(events, &*self.stores.execution).await?)
    }

    fn ensure_owned(&self, run_id: &str) -> Result<()> {
        let owned = self.owned.get();
        if owned.is_some_and(|owned| owned.run_id == run_id && owned.active.get()) {
            return Ok(());
        }
        Err(OrreryError::new(
            ErrorCode::RunState,
            "Revision journal requires run ownership",
        ))
    }

    /// `work` under the run's lease: the interpreter's, or one taken for it.
    async fn fenced<T>(&self, run_id: &str, work: impl AsyncFnOnce() -> Result<T>) -> Result<T> {
        if self.owned.get().is_some_and(|owned| owned.active.get()) {
            self.ensure_owned(run_id)?;
            return work().await;
        }
        let owning = async || {
            let token = Rc::new(Owned {
                run_id: run_id.to_owned(),
                active: Cell::new(true),
            });
            let _until = Until(token.clone());
            self.owned.run(token, work()).await
        };
        let resource = format!("run:{run_id}");
        if let Some(rc) = self.contexts.get() {
            let held = rc
                .lease
                .borrow()
                .as_ref()
                .is_some_and(|lease| lease.resource == resource);
            if rc.id != run_id || !held {
                return Err(self.stale());
            }
            return rc.with_ownership(owning).await;
        }
        let leases = &*self.stores.leases;
        let holder = format!("revision:{}", random_uuid());
        let request = LeaseRequest {
            resource,
            holder: holder.clone(),
            ..LeaseRequest::default()
        };
        let lease = leases.acquire(request).await?;
        if lease.holder != holder {
            return Err(OrreryError::new(
                ErrorCode::RunLeased,
                "Run already has an execution owner",
            ));
        }
        let worked = with_ownership(leases, &lease, owning).await;
        leases.release(&lease).await?;
        worked
    }

    async fn boundaries(&self, run_id: &str) -> Result<Vec<RevisionBoundary>> {
        let declared = |entry| match entry {
            RevisionJournalEntry::Boundary { boundary } => Some(boundary),
            _ => None,
        };
        Ok(self.read(run_id).await?.into_iter().filter_map(declared).collect())
    }

    /// Redaction knows what a correction says before anything of it is published.
    async fn promote(&self, run_id: &str, secrets: Vec<orrery_base::Json>) -> Result<()> {
        self.ensure_owned(run_id)?;
        let run = self.state(run_id).await?.run;
        let material = |secrets| {
            ExecutionInputs::new(
                Vec::new(),
                secrets,
                run_id.to_owned(),
                run.workflow_id.clone(),
                run.workflow_version.clone(),
                run.vars.clone(),
            )
        };
        if let Some(rc) = self.contexts.get() {
            return rc.inherit_sensitivity_owned(&material(secrets)).await;
        }
        let execution = &self.stores.execution;
        let mut inputs = execution.get_inputs(run_id).await?;
        if inputs.is_none() {
            execution.put_inputs(material(Vec::new())).await?;
            inputs = execution.get_inputs(run_id).await?;
        }
        let inputs = inputs.ok_or_else(unavailable)?;
        let mut additions = secrets;
        additions.retain(|secret| !inputs.secrets.contains(secret));
        if !additions.is_empty() {
            let sensitivity = ExecutionSensitivity {
                sensitive_names: Vec::new(),
                secrets: additions,
            };
            execution.add_sensitivity(run_id, sensitivity).await?;
        }
        Ok(())
    }

    /// The interpreter's own projection follows an event that it did not emit.
    fn mirror(&self, published: &OrreryEvent, payload: OrreryEventPayload) -> Result<()> {
        let Some(rc) = self.contexts.get() else {
            return Ok(());
        };
        if published.seq <= rc.state.borrow().last_seq {
            return Ok(());
        }
        if published.event_type() != OrreryEventType::RevisionRecorded {
            return Err(unavailable());
        }
        rc.apply_published(published, payload)
    }

    async fn capture(&self, run_id: &str) -> Result<Observation> {
        let Some(observations) = self.stores.events.observations() else {
            return Err(not_supported(
                "Revision observation requires a complete durable snapshot",
            ));
        };
        // Only the short public append lock is held while capturing. Private originals are authenticated
        // once, through the existing shared-key and input replay batch afterward.
        let mut public = observations
            .read_observation(run_id, REVISION_OBSERVATION_LIMITS)
            .await?;
        let events = std::mem::take(&mut public.events);
        let created = |event: &OrreryEvent| event.event_type() == OrreryEventType::RunCreated;
        if !events.first().is_some_and(created) || events.iter().any(|event| event.run_id != run_id) {
            return Err(observation_uncertain());
        }
        let events = execution_events(events, &*self.stores.execution).await?;
        let recorded = |event: &&OrreryEvent| event.event_type() == OrreryEventType::RevisionRecorded;
        let entries: Vec<_> = events.iter().filter(recorded).map(decode).collect::<Result<_>>()?;
        validate_history(&entries, run_id)?;
        self.guards().validate(run_id, &entries).await?;
        // One projection and the journal stay, not the events. The verifier keeps only private identities
        // and digests and never decrypts a second history.
        Ok(Observation {
            run_id: run_id.to_owned(),
            public,
            entries,
            state: reduce_run(&events)?,
        })
    }

    async fn with_observation<T>(&self, run_id: &str, work: impl AsyncFnOnce() -> Result<T>) -> Result<T> {
        if let Some(current) = self.observation.get() {
            if current.run_id != run_id {
                return Err(observation_uncertain());
            }
            return work().await;
        }
        let Some(observer) = self.stores.execution.observer() else {
            return Err(not_supported(
                "Revision observation requires protected identity verification",
            ));
        };
        let limits = ExecutionObserveLimits { max_records: 100_000 };
        let (captured, private) = observe(observer, async || self.capture(run_id).await, limits).await?;
        let public = captured.public.clone();
        let result = self.observation.run(Rc::new(captured), work()).await?;
        public.verify_unchanged().await?;
        private.verify_unchanged().await?;
        // These bracketing observations do not detect coordinated ABA rollback of every record or promise
        // that a later mutation still sees the same CAS or authority.
        Ok(result)
    }

    fn observed(&self, run_id: &str) -> Result<Rc<Observation>> {
        self.observation
            .get()
            .filter(|current| current.run_id == run_id)
            .ok_or_else(observation_uncertain)
    }
}

/// Ends the ownership when the work does.
struct Until(Rc<Owned>);

impl Drop for Until {
    fn drop(&mut self) {
        self.0.active.set(false);
    }
}

/// What a boundary is to a run: a correction can still be given, or why it cannot.
fn status_from(current: &RunState, boundary: &RevisionBoundary) -> BoundaryStatus {
    let run = &current.run;
    if run.status == RunStatus::Cancelled {
        return BoundaryStatus::Cancelled;
    }
    let generation = run.provenance.as_ref().is_some_and(|provenance| {
        provenance.config_generation == boundary.generation_id
            && provenance.workflow.revision == boundary.workflow_revision
    });
    if !generation || matches!(run.status, RunStatus::Completed | RunStatus::Failed) {
        return BoundaryStatus::Moved;
    }
    let target = &boundary.target;
    let input = current.human_inputs.get(&target.request_id);
    let source = current.steps.get(&target.step_run_id);
    let (Some(input), Some(source)) = (input, source) else {
        return BoundaryStatus::Moved;
    };
    let other_answer = input
        .answer
        .as_ref()
        .is_some_and(|answer| boundary.current_revision_id.is_none() || *answer != boundary.capability.action_id);
    if input.step_run_id != source.id || other_answer {
        return BoundaryStatus::Moved;
    }
    // A step's place in the order, and one before every place when it has none.
    let place = |id: &str| {
        current
            .step_order
            .iter()
            .position(|step| step == id)
            .map_or(0, |at| at + 1)
    };
    let asked = place(&source.id);
    for step in current.step_order.iter().skip(asked) {
        let Some(step) = current.steps.get(step) else {
            return BoundaryStatus::Moved;
        };
        let stays = if step.id == boundary.attempt_id {
            step.node_id == boundary.capability.destination_node_id
                && !matches!(
                    step.status,
                    StepStatus::Failed | StepStatus::Cancelled | StepStatus::Completed | StepStatus::Skipped
                )
        } else {
            step.node_id == source.node_id
        };
        if !stays {
            return BoundaryStatus::Moved;
        }
    }
    let asked_again = current.human_inputs.values().any(|other| {
        other.id != input.id
            && (current.steps.get(&other.step_run_id)).is_some_and(|step| step.node_id == source.node_id)
            && place(&other.step_run_id) > asked
    });
    if asked_again {
        return BoundaryStatus::Moved;
    }
    match boundary.current_revision_id {
        Some(_) => BoundaryStatus::Answered,
        None => BoundaryStatus::Waiting,
    }
}

#[async_trait(?Send)]
impl RevisionLog for Log {
    async fn with_run(&self, run_id: &str, work: Work<'_>) -> Result<()> {
        self.fenced(run_id, async || work().await).await
    }

    async fn read(&self, run_id: &str) -> Result<Vec<RevisionJournalEntry>> {
        self.ensure_owned(run_id)?;
        let recorded = [OrreryEventType::RevisionRecorded];
        let events = self.stores.events.read_types(run_id, &recorded).await?;
        let events = execution_events(events, &*self.stores.execution).await?;
        let mut entries = Vec::with_capacity(events.len());
        for event in &events {
            let entry = decode(event)?;
            self.events()?.synchronize_journal(run_id, &entry.correlation()).await?;
            entries.push(entry);
        }
        validate_history(&entries, run_id)?;
        self.guards().validate(run_id, &entries).await?;
        Ok(entries)
    }

    async fn append(&self, run_id: &str, entry: RevisionJournalEntry) -> Result<()> {
        self.ensure_owned(run_id)?;
        let payload = entry.payload();
        let envelope = payload.entry.clone().unwrap_or_default().into_iter().collect();
        ENVELOPE_SCHEMA.parse(&orrery_base::Json::Object(envelope))?;
        let history = self.read(run_id).await?;
        validate_history(history.iter().chain([&entry]), run_id)?;
        let declares = |prior: &RevisionJournalEntry| match prior {
            RevisionJournalEntry::Boundary { boundary } => {
                (boundary.target.destination_id == entry.destination_id()).then(|| boundary.clone())
            }
            _ => None,
        };
        let boundary = match &entry {
            RevisionJournalEntry::Boundary { boundary } => Some(boundary.clone()),
            _ => history.iter().find_map(declares),
        };
        let boundary = boundary.ok_or_else(unavailable)?;
        let guard = guard_for(&entry, &boundary);
        // Reuse the execution store's authenticated write-once material and key lifecycle. This namespaced
        // record is deliberately not a receipt or a second journal. The public marker remains the sole
        // acceptance evidence. If a prior attempted write has no marker, even a restored backup must not
        // recreate the gate answer or the send.
        let address = guard_address(run_id, &entry);
        self.guards().refuse_begun(&address, &entry, &boundary).await?;
        let mut secrets = Vec::new();
        if let Some(record) = entry.record() {
            secrets.push(match &record.payload {
                RevisionPayload::Text { text } => text.clone().into(),
                RevisionPayload::Values { values } => values.clone().into(),
            });
            secrets.extend(record.prompt.clone().map(Into::into));
        }
        self.promote(run_id, secrets).await?;
        let correlation = entry.correlation();
        let input = OrreryEventInput {
            run_id: run_id.to_owned(),
            payload: payload.clone().into(),
            execution_payload_ref: None,
            journal: Some(correlation.clone()),
        };
        let execution = &self.stores.execution;
        execution.put_generation(&address, guard.clone()).await?;
        // Verify material after durable publication; a response lost during this read still leaves the
        // guard blocking automatic recovery, rather than granting acceptance.
        if execution.get_generation(&address).await? != Some(guard) {
            return Err(unavailable());
        }
        let options = DurableEventAppend {
            expected_seq: self.stores.events.last_seq(run_id).await?.unwrap_or(-1),
            correlation,
            equivalent: Rc::new(move |existing| {
                let entry = entry.clone();
                Box::pin(async move { Ok(decode(&existing)? == entry) })
            }),
        };
        let published = self.events()?.append_durable_unique(input, options).await?;
        // Durable publication bypasses the interpreter's own emit, so its projection follows exactly once.
        self.mirror(&published, payload.into())
    }

    async fn status(&self, run_id: &str, boundary: &RevisionBoundary) -> Result<BoundaryStatus> {
        self.ensure_owned(run_id)?;
        let current = self.state(run_id).await?;
        if self.contexts.get().is_some_and(|rc| rc.abort.signal().aborted()) {
            return Ok(BoundaryStatus::Cancelled);
        }
        Ok(status_from(&current, boundary))
    }
}

/// The journal of a complete observation. It cannot be written to.
struct Observed(Rc<Log>);

#[async_trait(?Send)]
impl RevisionLog for Observed {
    async fn with_run(&self, run_id: &str, work: Work<'_>) -> Result<()> {
        self.0.with_observation(run_id, async || work().await).await
    }

    async fn read(&self, run_id: &str) -> Result<Vec<RevisionJournalEntry>> {
        Ok(self.0.observed(run_id)?.entries.clone())
    }

    async fn append(&self, _: &str, _: RevisionJournalEntry) -> Result<()> {
        Err(OrreryError::new(
            ErrorCode::RunState,
            "Revision observation cannot publish a mutation",
        ))
    }

    async fn status(&self, run_id: &str, boundary: &RevisionBoundary) -> Result<BoundaryStatus> {
        Ok(status_from(&self.0.observed(run_id)?.state, boundary))
    }
}

struct FencedRetries {
    log: Rc<Log>,
    claims: Rc<dyn RetryClaims>,
}

#[async_trait(?Send)]
impl RetryClaims for FencedRetries {
    async fn execute(
        &self,
        operation: Rc<dyn RetryOperation>,
        command: orrery_base::Json,
        retry: RetryOptions,
        authority: Rc<dyn RetryAuthority>,
    ) -> Result<RetryResult<orrery_base::Json>> {
        let replace = match operation.kind() {
            RetryOperationKind::RevisionSubmit => false,
            RetryOperationKind::RevisionReplace => true,
            _ => {
                return Err(OrreryError::new(ErrorCode::RunState, "Retry operation is unavailable"));
            }
        };
        // The intent is taken before asynchronous authorization or lease acquisition. The original
        // registered operation instance is kept for the shared registry.
        let command = validate_revision_command(&command, replace)?;
        let run_id = command["target"]["runId"].as_str().unwrap_or_default().to_owned();
        authority.authorize(&command).await?;
        self.log
            .fenced(&run_id, async || {
                authority.authorize(&command).await?;
                // Prepare, recover and the accepted-receipt check come back into this same ownership. No
                // caller-supplied lease or alternate receipt is used.
                self.claims
                    .execute(operation, command.clone(), retry, authority.clone())
                    .await
            })
            .await
    }
}
