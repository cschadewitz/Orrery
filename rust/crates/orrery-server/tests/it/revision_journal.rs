//! A stand-in for `createRevisionRuntime` of packages/engine/src/revision-runtime.ts, which is not ported
//! yet: the real `RunRevisionJournal` over the real stores, under the real lease of the run.
//!
//! What the TypeScript does beyond this, and no test over the stand-in can speak for: it guards each
//! publication against a lost marker, checks the whole history on every read, authenticates the private
//! records that a read saw, and finds that a gate moved on from the steps after it. It also reserves and
//! delivers corrections, which a daemon does not ask of it.

use std::cell::Cell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_admission::admission_retry::RegisteredRetryClaims;
use orrery_admission::revision::input::{
    BoundaryStatus, RevisionBoundary, RevisionServiceOptions, Stale, validate_revision_command, with_run,
};
use orrery_admission::revision::journal::{RevisionJournalEntry, RevisionLog, RunRevisionJournal};
use orrery_base::{AsyncLocal, ErrorCode, Json, OrreryError, Result, Work, json};
use orrery_core::events::reduce_run;
use orrery_js::json::{from_value, stringify, to_value};
use orrery_model::admission_retry::{RetryAuthority, RetryClaims, RetryOperation, RetryOptions, RetryResult};
use orrery_model::revision_input::RevisionPayload;
use orrery_model::{
    EventJournalCorrelation, OrreryEvent, OrreryEventInput, OrreryEventPayload, OrreryEventType, RevisionRecorded,
    RunState, RunStatus,
};
use orrery_run::orchestrator::run_lease_resource;
use orrery_store::{
    DurableEventAppend, ExecutionInputs, ExecutionSensitivity, LeaseRequest, ObservationLimits, Stores,
    execution_events,
};
use orrery_sys::crypto::random_uuid;

const LIMITS: ObservationLimits = ObservationLimits {
    max_events: 100_000,
    max_bytes: 64 * 1024 * 1024,
};

fn stale() -> Stale {
    Rc::new(|| OrreryError::new(ErrorCode::RevisionStale, "stale"))
}

/// The log that writes, under the run's lease.
struct Owned {
    stores: Rc<Stores>,
    /// The run whose lease the work now holds.
    owned: AsyncLocal<String>,
    entered: Cell<usize>,
}

/// The log that only reads, from one snapshot that must still be the whole history afterwards.
struct Observed {
    stores: Rc<Stores>,
    snapshot: AsyncLocal<Vec<OrreryEvent>>,
    entered: Cell<usize>,
}

fn entries(events: &[OrreryEvent]) -> Vec<RevisionJournalEntry> {
    let entry = |event: &OrreryEvent| match &event.payload {
        OrreryEventPayload::RevisionRecorded(recorded) => {
            let entry = to_value(&recorded.entry);
            Some(from_value(entry["entry"].clone()).expect("an entry of this journal"))
        }
        _ => None,
    };
    events.iter().filter_map(entry).collect()
}

fn status(state: &RunState, boundary: &RevisionBoundary) -> BoundaryStatus {
    let answer = &state.human_inputs[&boundary.target.request_id].answer;
    let revised = boundary.current_revision_id.is_some();
    let other_answer = |answer: &String| !revised || *answer != boundary.capability.action_id;
    match state.run.status {
        RunStatus::Cancelled => BoundaryStatus::Cancelled,
        RunStatus::Completed | RunStatus::Failed => BoundaryStatus::Moved,
        _ if answer.as_ref().is_some_and(other_answer) => BoundaryStatus::Moved,
        _ if revised => BoundaryStatus::Answered,
        _ => BoundaryStatus::Waiting,
    }
}

/// `correlation` of the TypeScript names the entry by a digest. The text itself will do here.
fn correlation(entry: &RevisionJournalEntry) -> EventJournalCorrelation {
    let id = match entry {
        RevisionJournalEntry::Boundary { boundary } => json!(["boundary", boundary.target.destination_id]),
        RevisionJournalEntry::Commit { change } => json!(["commit", change.operation_id]),
        RevisionJournalEntry::Transition {
            record,
            expected_revision,
        } => json!(["transition", record.receipt.revision_id, expected_revision]),
    };
    from_value(json!({ "kind": "revision", "id": stringify(&id), "revision": 0 })).unwrap()
}

fn recorded(entry: &RevisionJournalEntry) -> RevisionRecorded {
    let mut public = match entry {
        RevisionJournalEntry::Boundary { boundary } => json!({ "destinationId": boundary.target.destination_id }),
        RevisionJournalEntry::Commit { change } => public_record(&change.record),
        RevisionJournalEntry::Transition { record, .. } => public_record(record),
    };
    if let RevisionJournalEntry::Commit { change } = entry
        && let Some(decision) = &change.decision
    {
        public["decision"] = to_value(decision);
    }
    public["entry"] = json!({ "version": 1, "entry": entry });
    from_value(public).unwrap()
}

fn public_record(record: &orrery_admission::revision::input::RevisionRecord) -> Json {
    json!({
        "destinationId": record.receipt.target.destination_id,
        "revisionId": record.receipt.revision_id,
        "state": record.receipt.state,
    })
}

impl Owned {
    async fn events(&self, run_id: &str) -> Result<Vec<OrreryEvent>> {
        execution_events(self.stores.events.read(run_id).await?, &*self.stores.execution).await
    }

    fn assert_owned(&self, run_id: &str) -> Result<()> {
        if self.owned.get().is_some_and(|owned| *owned == run_id) {
            return Ok(());
        }
        let message = "Revision journal requires run ownership";
        Err(OrreryError::new(ErrorCode::RunState, message))
    }

    /// Keep what the entry says out of everything that is published of the run.
    async fn protect(&self, run_id: &str, entry: &RevisionJournalEntry) -> Result<()> {
        let execution = &self.stores.execution;
        if execution.get_inputs(run_id).await?.is_none() {
            let run = reduce_run(&self.events(run_id).await?)?.run;
            let inputs = ExecutionInputs::new(
                Vec::new(),
                Vec::new(),
                run_id.to_owned(),
                run.workflow_id,
                run.workflow_version,
                run.vars,
            );
            execution.put_inputs(inputs).await?;
        }
        let record = match entry {
            RevisionJournalEntry::Boundary { .. } => return Ok(()),
            RevisionJournalEntry::Commit { change } => &change.record,
            RevisionJournalEntry::Transition { record, .. } => record,
        };
        let RevisionPayload::Text { text } = &record.payload else {
            panic!("these tests correct with text");
        };
        let secrets = [Some(text), record.prompt.as_ref()].into_iter().flatten();
        let sensitivity = ExecutionSensitivity {
            sensitive_names: Vec::new(),
            secrets: secrets.map(|secret| json!(secret)).collect(),
        };
        execution.add_sensitivity(run_id, sensitivity).await
    }
}

#[async_trait(?Send)]
impl RevisionLog for Owned {
    async fn with_run(&self, run_id: &str, work: Work<'_>) -> Result<()> {
        self.entered.set(self.entered.get() + 1);
        if self.owned.get().is_some() {
            self.assert_owned(run_id)?;
            return work().await;
        }
        let holder = format!("revision:{}", random_uuid());
        let request = LeaseRequest {
            resource: run_lease_resource(run_id),
            holder: holder.clone(),
            ..LeaseRequest::default()
        };
        let leases = &self.stores.leases;
        let lease = leases.acquire(request).await?;
        if lease.holder != holder {
            let message = "Run already has an execution owner";
            return Err(OrreryError::new(ErrorCode::RunLeased, message));
        }
        let owned = Rc::new(run_id.to_owned());
        let done = leases
            .with_ownership(&lease, Box::new(|| Box::pin(self.owned.run(owned, work()))))
            .await;
        leases.release(&lease).await?;
        done
    }

    async fn read(&self, run_id: &str) -> Result<Vec<RevisionJournalEntry>> {
        self.assert_owned(run_id)?;
        let recorded = [OrreryEventType::RevisionRecorded];
        let events = self.stores.events.read_types(run_id, &recorded).await?;
        Ok(entries(&execution_events(events, &*self.stores.execution).await?))
    }

    async fn append(&self, run_id: &str, entry: RevisionJournalEntry) -> Result<()> {
        self.assert_owned(run_id)?;
        self.protect(run_id, &entry).await?;
        let events = &self.stores.events;
        let correlation = correlation(&entry);
        let mut input = OrreryEventInput::new(run_id.to_owned(), recorded(&entry));
        input.journal = Some(correlation.clone());
        let append = DurableEventAppend {
            expected_seq: events.last_seq(run_id).await?.unwrap_or(-1),
            correlation,
            equivalent: Rc::new(|_| Box::pin(async { Ok(false) })),
        };
        let journal = events.journal().expect("a store on disk");
        journal.append_durable_unique(input, append).await.map(drop)
    }

    async fn status(&self, run_id: &str, boundary: &RevisionBoundary) -> Result<BoundaryStatus> {
        Ok(status(&reduce_run(&self.events(run_id).await?)?, boundary))
    }
}

impl Observed {
    fn events(&self) -> Rc<Vec<OrreryEvent>> {
        self.snapshot.get().expect("within an observation")
    }
}

#[async_trait(?Send)]
impl RevisionLog for Observed {
    async fn with_run(&self, run_id: &str, work: Work<'_>) -> Result<()> {
        self.entered.set(self.entered.get() + 1);
        if self.snapshot.get().is_some() {
            return work().await;
        }
        let observations = self.stores.events.observations().expect("a store on disk");
        let mut snapshot = observations.read_observation(run_id, LIMITS).await?;
        let events = std::mem::take(&mut snapshot.events);
        let events = execution_events(events, &*self.stores.execution).await?;
        self.snapshot.run(Rc::new(events), work()).await?;
        snapshot.verify_unchanged().await
    }

    async fn read(&self, _: &str) -> Result<Vec<RevisionJournalEntry>> {
        Ok(entries(&self.events()))
    }

    async fn append(&self, _: &str, _: RevisionJournalEntry) -> Result<()> {
        let message = "Revision observation cannot publish a mutation";
        Err(OrreryError::new(ErrorCode::RunState, message))
    }

    async fn status(&self, _: &str, boundary: &RevisionBoundary) -> Result<BoundaryStatus> {
        Ok(status(&reduce_run(&*self.events())?, boundary))
    }
}

/// The parts of the revision runtime that a daemon is composed from.
pub struct Revisions {
    pub journal: Rc<RunRevisionJournal>,
    read_journal: Rc<RunRevisionJournal>,
    owned: Rc<Owned>,
    observed: Rc<Observed>,
}

impl Revisions {
    pub fn new(stores: &Rc<Stores>) -> Rc<Self> {
        let owned = Rc::new(Owned {
            stores: stores.clone(),
            owned: AsyncLocal::new(),
            entered: Cell::new(0),
        });
        let observed = Rc::new(Observed {
            stores: stores.clone(),
            snapshot: AsyncLocal::new(),
            entered: Cell::new(0),
        });
        Rc::new(Revisions {
            journal: Rc::new(RunRevisionJournal::new(owned.clone(), stale())),
            read_journal: Rc::new(RunRevisionJournal::new(observed.clone(), stale())),
            owned,
            observed,
        })
    }

    /// How often the journal that writes was entered, by an operation or within one.
    pub fn entered(&self) -> usize {
        self.owned.entered.get()
    }

    /// How often the journal that only reads was.
    pub fn observed(&self) -> usize {
        self.observed.entered.get()
    }

    /// `declareRevision`: bind the gate of the run to where a correction of it goes.
    pub async fn declare(&self, boundary: RevisionBoundary) -> Result<()> {
        let run_id = boundary.target.run_id.clone();
        let log = &self.owned;
        let append = log.append(&run_id, RevisionJournalEntry::Boundary { boundary });
        log.with_run(&run_id, Box::new(|| append)).await
    }

    pub fn service_options(&self) -> RevisionServiceOptions {
        let owned = self.owned.clone();
        RevisionServiceOptions {
            journal: self.journal.clone(),
            read_journal: Some(self.read_journal.clone()),
            assert_retry_fence: Some(Rc::new(move |run_id| owned.assert_owned(run_id))),
            stale: stale(),
            now: None,
        }
    }

    /// `fenceRetries`: claims that are made only under the run's lease.
    pub fn fence_retries(&self, claims: Rc<RegisteredRetryClaims>) -> Rc<dyn RetryClaims> {
        Rc::new(Fenced {
            claims,
            owned: self.owned.clone(),
        })
    }

    pub async fn read_boundaries(&self, run_id: &str) -> Result<Vec<RevisionBoundary>> {
        with_run(&*self.read_journal, run_id, async |tx| {
            let mut boundaries = Vec::new();
            for entry in entries(&self.observed.events()) {
                if let RevisionJournalEntry::Boundary { boundary } = entry {
                    boundaries.extend(tx.boundary(&boundary.target.destination_id).await?);
                }
            }
            Ok(boundaries)
        })
        .await
    }
}

struct Fenced {
    claims: Rc<RegisteredRetryClaims>,
    owned: Rc<Owned>,
}

#[async_trait(?Send)]
impl RetryClaims for Fenced {
    async fn execute(
        &self,
        operation: Rc<dyn RetryOperation>,
        command: Json,
        retry: RetryOptions,
        authority: Rc<dyn RetryAuthority>,
    ) -> Result<RetryResult<Json>> {
        validate_revision_command(&command, command.get("expectedRevision").is_some())?;
        authority.authorize(&command).await?;
        let run_id = command["target"]["runId"].as_str().expect("checked above").to_owned();
        let mut executed = None;
        let slot = &mut executed;
        let work: Work<'_> = Box::new(|| {
            Box::pin(async move {
                authority.authorize(&command).await?;
                *slot = Some(self.claims.execute(operation, command, retry, authority).await?);
                Ok(())
            })
        });
        self.owned.with_run(&run_id, work).await?;
        Ok(executed.expect("the work ran"))
    }
}
