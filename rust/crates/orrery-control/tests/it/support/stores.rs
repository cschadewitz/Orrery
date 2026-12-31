//! Stores that a test can watch, hold up, change and fail, over real ones.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Clock, Json, OrreryError, Result, Subscription, Work};
use orrery_model::generated::events_events::EventJournalCorrelation;
use orrery_model::{Artifact, OrreryEvent, OrreryEventInput, OrreryEventType, WorkflowDefinition};
use orrery_store::*;

use super::seam::Seam;

type Rewrite = Rc<dyn Fn(OrreryEvent) -> OrreryEvent>;

/// `stores.events`.
pub struct Events {
    pub events: Rc<dyn EventStore>,
    /// `readRange`: the run and the range.
    pub range: Seam<(String, EventRange), Vec<OrreryEvent>>,
    /// Changes every event that a ranged read gives.
    pub rewrite: RefCell<Option<Rewrite>>,
    pub read: Seam<String, Vec<OrreryEvent>>,
    /// `readTypes`, which every summary of a run is made from.
    pub types: Seam<String, Vec<OrreryEvent>>,
    pub append: Seam<OrreryEventInput, OrreryEvent>,
    pub append_unique: Seam<OrreryEventInput, OrreryEvent>,
    pub last: Seam<String, Option<i64>>,
    /// `synchronizeJournal`: the run and the correlation.
    pub synchronize: Seam<(String, EventJournalCorrelation), ()>,
}

impl Events {
    fn over(events: Rc<dyn EventStore>) -> Rc<Self> {
        Rc::new(Events {
            events,
            range: Seam::default(),
            rewrite: RefCell::default(),
            read: Seam::default(),
            types: Seam::default(),
            append: Seam::default(),
            append_unique: Seam::default(),
            last: Seam::default(),
            synchronize: Seam::default(),
        })
    }

    pub fn rewrite(&self, change: impl Fn(OrreryEvent) -> OrreryEvent + 'static) {
        self.rewrite.replace(Some(Rc::new(change)));
    }
}

fn missing(what: &str) -> OrreryError {
    OrreryError::plain(format!("this store has no {what}"))
}

#[async_trait(?Send)]
impl EventStore for Events {
    fn protects(&self) -> bool {
        self.events.protects()
    }
    fn observations(&self) -> Option<&dyn EventObservations> {
        self.events.observations()
    }
    fn event_sync(&self) -> Option<&dyn EventSync> {
        self.events.event_sync()
    }
    fn journal(&self) -> Option<&dyn EventJournal> {
        self.events.journal().map(|_| self as &dyn EventJournal)
    }
    async fn append(&self, input: OrreryEventInput) -> Result<OrreryEvent> {
        let (events, own) = (self.events.clone(), input.clone());
        self.append.call(input, async move { events.append(own).await }).await
    }
    async fn read(&self, run_id: &str) -> Result<Vec<OrreryEvent>> {
        let (events, id) = (self.events.clone(), run_id.to_owned());
        let read = async move { events.read(&id).await };
        self.read.call(run_id.to_owned(), read).await
    }
    async fn read_types(&self, run_id: &str, types: &[OrreryEventType]) -> Result<Vec<OrreryEvent>> {
        let (events, id, types) = (self.events.clone(), run_id.to_owned(), types.to_vec());
        let read = async move { events.read_types(&id, &types).await };
        self.types.call(run_id.to_owned(), read).await
    }
    async fn read_range(&self, run_id: &str, range: EventRange) -> Result<Vec<OrreryEvent>> {
        let (events, id, own) = (self.events.clone(), run_id.to_owned(), range.clone());
        let read = async move { events.read_range(&id, own).await };
        let read = self.range.call((run_id.to_owned(), range), read).await?;
        let rewrite = self.rewrite.borrow().clone();
        Ok(match rewrite {
            Some(rewrite) => read.into_iter().map(|event| rewrite(event)).collect(),
            None => read,
        })
    }
    async fn last_seq(&self, run_id: &str) -> Result<Option<i64>> {
        let (events, id) = (self.events.clone(), run_id.to_owned());
        let last = async move { events.last_seq(&id).await };
        self.last.call(run_id.to_owned(), last).await
    }
    async fn list_runs(&self) -> Result<Vec<String>> {
        self.events.list_runs().await
    }
    fn subscribe(&self, listener: EventListener, filter: EventFilter) -> Subscription {
        self.events.subscribe(listener, filter)
    }
}

#[async_trait(?Send)]
impl EventJournal for Events {
    async fn synchronize_journal(&self, run_id: &str, correlation: &EventJournalCorrelation) -> Result<()> {
        let asked = (run_id.to_owned(), correlation.clone());
        let (events, own) = (self.events.clone(), asked.clone());
        let synchronize = async move {
            let journal = events.journal().ok_or_else(|| missing("journal"))?;
            journal.synchronize_journal(&own.0, &own.1).await
        };
        self.synchronize.call(asked, synchronize).await
    }
    async fn append_durable_unique(&self, input: OrreryEventInput, options: DurableEventAppend) -> Result<OrreryEvent> {
        let (events, own) = (self.events.clone(), input.clone());
        let append = async move {
            let journal = events.journal().ok_or_else(|| missing("journal"))?;
            journal.append_durable_unique(own, options).await
        };
        self.append_unique.call(input, append).await
    }
}

/// `stores.leases`.
pub struct Leases {
    pub leases: Rc<dyn LeaseStore>,
    pub acquire: Seam<LeaseRequest, Lease>,
    pub get: Seam<String, Option<Lease>>,
    pub list: Seam<(), Vec<Lease>>,
}

impl Leases {
    fn over(leases: Rc<dyn LeaseStore>) -> Rc<Self> {
        Rc::new(Leases {
            leases,
            acquire: Seam::default(),
            get: Seam::default(),
            list: Seam::default(),
        })
    }
}

#[async_trait(?Send)]
impl LeaseStore for Leases {
    fn clock(&self) -> Option<Rc<dyn Clock>> {
        self.leases.clock()
    }
    async fn with_ownership(&self, lease: &Lease, write: Work<'_>) -> Result<()> {
        self.leases.with_ownership(lease, write).await
    }
    async fn acquire(&self, request: LeaseRequest) -> Result<Lease> {
        let (leases, own) = (self.leases.clone(), request.clone());
        self.acquire
            .call(request, async move { leases.acquire(own).await })
            .await
    }
    async fn renew(&self, lease: &Lease) -> Result<Option<Lease>> {
        self.leases.renew(lease).await
    }
    async fn release(&self, lease: &Lease) -> Result<()> {
        self.leases.release(lease).await
    }
    async fn get(&self, resource: &str) -> Result<Option<Lease>> {
        let (leases, own) = (self.leases.clone(), resource.to_owned());
        let get = async move { leases.get(&own).await };
        self.get.call(resource.to_owned(), get).await
    }
    async fn list(&self) -> Result<Vec<Lease>> {
        let leases = self.leases.clone();
        self.list.call((), async move { leases.list().await }).await
    }
    async fn force_release(&self, resource: &str) -> Result<Option<Lease>> {
        self.leases.force_release(resource).await
    }
}

/// A read of one payload: the run, the reference and the event's type.
pub type PayloadRead = (String, String, String);

/// `stores.execution`.
pub struct Execution {
    pub execution: Rc<dyn ExecutionStore>,
    pub get_generation: Seam<String, Option<Json>>,
    pub put_generation: Seam<String, ()>,
    pub add_sensitivity: Seam<String, ()>,
    pub get_payload: Seam<PayloadRead, Json>,
    /// Every batch of payloads, with the references it asks for.
    pub get_payloads: Seam<Vec<PayloadRead>, Vec<Json>>,
}

impl Execution {
    fn over(execution: Rc<dyn ExecutionStore>) -> Rc<Self> {
        Rc::new(Execution {
            execution,
            get_generation: Seam::default(),
            put_generation: Seam::default(),
            add_sensitivity: Seam::default(),
            get_payload: Seam::default(),
            get_payloads: Seam::default(),
        })
    }
}

#[async_trait(?Send)]
impl ExecutionStore for Execution {
    fn observer(&self) -> Option<&dyn ExecutionObserver> {
        self.execution.observer()
    }
    fn retry_snapshots(&self) -> Option<&dyn RetrySnapshots> {
        self.execution.retry_snapshots()
    }
    async fn get_generation(&self, id: &str) -> Result<Option<Json>> {
        let (execution, own) = (self.execution.clone(), id.to_owned());
        let get = async move { execution.get_generation(&own).await };
        self.get_generation.call(id.to_owned(), get).await
    }
    async fn put_generation(&self, id: &str, snapshot: Json) -> Result<()> {
        let (execution, own) = (self.execution.clone(), id.to_owned());
        let put = async move { execution.put_generation(&own, snapshot).await };
        self.put_generation.call(id.to_owned(), put).await
    }
    async fn get_inputs(&self, run_id: &str) -> Result<Option<ExecutionInputs>> {
        self.execution.get_inputs(run_id).await
    }
    async fn put_inputs(&self, inputs: ExecutionInputs) -> Result<()> {
        self.execution.put_inputs(inputs).await
    }
    async fn add_sensitivity(&self, run_id: &str, sensitivity: ExecutionSensitivity) -> Result<()> {
        let (execution, own) = (self.execution.clone(), run_id.to_owned());
        let add = async move { execution.add_sensitivity(&own, sensitivity).await };
        self.add_sensitivity.call(run_id.to_owned(), add).await
    }
    async fn get_payload(&self, run_id: &str, r#ref: &str, r#type: &str) -> Result<Json> {
        let asked = (run_id.to_owned(), r#ref.to_owned(), r#type.to_owned());
        let (execution, own) = (self.execution.clone(), asked.clone());
        let get = async move { execution.get_payload(&own.0, &own.1, &own.2).await };
        self.get_payload.call(asked, get).await
    }
    async fn get_payloads(&self, references: Vec<ExecutionPayloadReference>) -> Result<Vec<Json>> {
        let asked = references
            .iter()
            .map(|wanted| (wanted.run_id.clone(), wanted.r#ref.clone(), wanted.r#type.clone()))
            .collect();
        let execution = self.execution.clone();
        let get = async move { execution.get_payloads(references).await };
        self.get_payloads.call(asked, get).await
    }
    async fn put_payload(&self, r#ref: &str, input: OrreryEventInput) -> Result<()> {
        self.execution.put_payload(r#ref, input).await
    }
}

/// `stores.workflows`.
pub struct Workflows {
    workflows: Rc<dyn WorkflowVersionStore>,
    /// The id and the version.
    pub get: Seam<(String, String), Option<WorkflowDefinition>>,
}

#[async_trait(?Send)]
impl WorkflowVersionStore for Workflows {
    async fn get(&self, id: &str, version: &str) -> Result<Option<WorkflowDefinition>> {
        let asked = (id.to_owned(), version.to_owned());
        let (workflows, own) = (self.workflows.clone(), asked.clone());
        let get = async move { workflows.get(&own.0, &own.1).await };
        self.get.call(asked, get).await
    }
    async fn put(&self, def: &WorkflowDefinition) -> Result<bool> {
        self.workflows.put(def).await
    }
    async fn versions(&self, id: &str) -> Result<Vec<String>> {
        self.workflows.versions(id).await
    }
}

/// `stores.artifacts`, by the artifact's id.
pub struct Artifacts {
    artifacts: Rc<dyn ArtifactStore>,
    pub get: Seam<String, Option<Artifact>>,
    pub bytes: Seam<String, Vec<u8>>,
}

#[async_trait(?Send)]
impl ArtifactStore for Artifacts {
    async fn put(&self, artifact: Artifact, content: Vec<u8>) -> Result<()> {
        self.artifacts.put(artifact, content).await
    }
    async fn get(&self, id: &str) -> Result<Option<Artifact>> {
        let (artifacts, own) = (self.artifacts.clone(), id.to_owned());
        let get = async move { artifacts.get(&own).await };
        self.get.call(id.to_owned(), get).await
    }
    async fn content(&self, id: &str) -> Result<String> {
        self.artifacts.content(id).await
    }
    async fn bytes(&self, id: &str) -> Result<Vec<u8>> {
        let (artifacts, own) = (self.artifacts.clone(), id.to_owned());
        let bytes = async move { artifacts.bytes(&own).await };
        self.bytes.call(id.to_owned(), bytes).await
    }
    async fn body_identity(&self, artifact: &Artifact) -> Result<Option<String>> {
        self.artifacts.body_identity(artifact).await
    }
    async fn list(&self, query: ArtifactQuery) -> Result<Vec<Artifact>> {
        self.artifacts.list(query).await
    }
}

/// The stores of a test, and the places where it steps into them.
#[derive(Clone)]
pub struct Watched {
    pub stores: Stores,
    pub events: Rc<Events>,
    pub leases: Rc<Leases>,
    pub execution: Rc<Execution>,
    pub workflows: Rc<Workflows>,
    pub artifacts: Rc<Artifacts>,
}

impl Watched {
    /// The event store keeps its own hold of the real execution store, so what it seals and restores
    /// itself does not pass by the seams of `execution`.
    pub fn over(mut stores: Stores) -> Self {
        let events = Events::over(stores.events.clone());
        let leases = Leases::over(stores.leases.clone());
        let execution = Execution::over(stores.execution.clone());
        stores.events = events.clone();
        stores.leases = leases.clone();
        stores.execution = execution.clone();
        let workflows = Rc::new(Workflows {
            workflows: stores.workflows.clone(),
            get: Seam::default(),
        });
        stores.workflows = workflows.clone();
        let artifacts = Rc::new(Artifacts {
            artifacts: stores.artifacts.clone(),
            get: Seam::default(),
            bytes: Seam::default(),
        });
        stores.artifacts = artifacts.clone();
        Watched {
            stores,
            events,
            leases,
            execution,
            workflows,
            artifacts,
        }
    }
}
