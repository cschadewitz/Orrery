//! The file stores of a workspace, counting their calls and failing or waiting where a test says so:
//! what `vi.spyOn` does to them in the TypeScript.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{
    Clock, Json, LocalBoxFuture, OrreryError, Promise, Resolver, Result, Subscription, Work, system_clock,
};
use orrery_model::{EventJournalCorrelation, OrreryEvent, OrreryEventInput, OrreryEventType};
use orrery_store::{
    DurableEventAppend, EventFilter, EventJournal, EventListener, EventObservation, EventObservations, EventRange,
    EventStore, EventSync, ExecutionInputs, ExecutionObserver, ExecutionPayloadReference, ExecutionSensitivity,
    ExecutionStore, FileExecutionStore, JsonlEventStore, Lease, LeaseRequest, LeaseStore, ObservationLimits,
    ProtectedEventStore, RetrySnapshots, Stores, file_stores,
};

/// Fails the next write with this message, before or after it is made.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Interrupt {
    Before(&'static str),
    After(&'static str),
}

/// `original` with the interrupt that waits for it, if any.
async fn interrupted<T>(interrupt: &Cell<Option<Interrupt>>, original: impl Future<Output = Result<T>>) -> Result<T> {
    match interrupt.take() {
        None => original.await,
        Some(Interrupt::Before(message)) => Err(OrreryError::plain(message)),
        Some(Interrupt::After(message)) => {
            original.await?;
            Err(OrreryError::plain(message))
        }
    }
}

/// Holds the next observation after its snapshot: the first promise says that it is there, the second
/// lets it go on.
pub struct Hold {
    entered: Resolver<()>,
    released: Promise<()>,
}

impl Hold {
    pub fn new() -> (Hold, Promise<()>, Resolver<()>) {
        let (started, entered) = Promise::with_resolver();
        let (released, release) = Promise::with_resolver();
        (Hold { entered, released }, started, release)
    }
}

pub type Hook = Rc<dyn Fn() -> LocalBoxFuture<'static, Result<()>>>;

pub struct Events {
    inner: ProtectedEventStore,
    /// Of the next durable publication.
    pub interrupt: Cell<Option<Interrupt>>,
    pub publications: Cell<usize>,
    /// Every marker but the run's first fails to synchronize.
    pub unsynchronized: Cell<bool>,
    pub observations: Cell<usize>,
    /// The next observation fails with this message.
    pub unobservable: Cell<Option<&'static str>>,
    pub hold: RefCell<Option<Hold>>,
    /// Runs before an observation verifies that nothing changed.
    pub before_verify: RefCell<Option<Hook>>,
}

#[async_trait(?Send)]
impl EventStore for Events {
    fn protects(&self) -> bool {
        self.inner.protects()
    }
    fn observations(&self) -> Option<&dyn EventObservations> {
        Some(self)
    }
    fn event_sync(&self) -> Option<&dyn EventSync> {
        self.inner.event_sync()
    }
    fn journal(&self) -> Option<&dyn EventJournal> {
        Some(self)
    }
    async fn append(&self, input: OrreryEventInput) -> Result<OrreryEvent> {
        self.inner.append(input).await
    }
    async fn read(&self, run_id: &str) -> Result<Vec<OrreryEvent>> {
        self.inner.read(run_id).await
    }
    async fn read_types(&self, run_id: &str, types: &[OrreryEventType]) -> Result<Vec<OrreryEvent>> {
        self.inner.read_types(run_id, types).await
    }
    async fn read_range(&self, run_id: &str, range: EventRange) -> Result<Vec<OrreryEvent>> {
        self.inner.read_range(run_id, range).await
    }
    async fn last_seq(&self, run_id: &str) -> Result<Option<i64>> {
        self.inner.last_seq(run_id).await
    }
    async fn list_runs(&self) -> Result<Vec<String>> {
        self.inner.list_runs().await
    }
    fn subscribe(&self, listener: EventListener, filter: EventFilter) -> Subscription {
        self.inner.subscribe(listener, filter)
    }
}

#[async_trait(?Send)]
impl EventObservations for Events {
    async fn read_observation(&self, run_id: &str, limits: ObservationLimits) -> Result<EventObservation> {
        self.observations.set(self.observations.get() + 1);
        if let Some(message) = self.unobservable.take() {
            return Err(OrreryError::plain(message));
        }
        let observation = self.inner.read_observation(run_id, limits).await?;
        let hold = self.hold.take();
        if let Some(hold) = hold {
            hold.entered.resolve(());
            hold.released.await;
        }
        let Some(hook) = self.before_verify.borrow().clone() else {
            return Ok(observation);
        };
        Ok(EventObservation::new(observation.events.clone(), move || {
            let (hook, observation) = (hook.clone(), observation.clone());
            Box::pin(async move {
                hook().await?;
                observation.verify_unchanged().await
            })
        }))
    }
}

#[async_trait(?Send)]
impl EventJournal for Events {
    async fn synchronize_journal(&self, run_id: &str, correlation: &EventJournalCorrelation) -> Result<()> {
        if self.unsynchronized.get() {
            let markers = self.read_types("run", &[OrreryEventType::RevisionRecorded]).await?;
            if markers[0].journal.as_ref().unwrap().id != correlation.id {
                return Err(OrreryError::plain("fsync failed"));
            }
        }
        self.inner.synchronize_journal(run_id, correlation).await
    }

    async fn append_durable_unique(&self, input: OrreryEventInput, options: DurableEventAppend) -> Result<OrreryEvent> {
        self.publications.set(self.publications.get() + 1);
        interrupted(&self.interrupt, self.inner.append_durable_unique(input, options)).await
    }
}

/// How often each read of private material was asked for.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Reads {
    pub payloads: usize,
    pub inputs: usize,
    pub generations: usize,
}

pub struct Execution {
    inner: FileExecutionStore,
    /// Of the next generation, such as a publication guard, that is written.
    pub interrupt: Cell<Option<Interrupt>>,
    /// The last generation that was to be written.
    pub generation: RefCell<Option<(String, Json)>>,
    pub generations: Cell<usize>,
    pub inputs: Cell<usize>,
    pub reads: Cell<Reads>,
}

impl Execution {
    fn read(&self, count: impl FnOnce(&mut Reads)) {
        let mut reads = self.reads.get();
        count(&mut reads);
        self.reads.set(reads);
    }
}

#[async_trait(?Send)]
impl ExecutionStore for Execution {
    fn observer(&self) -> Option<&dyn ExecutionObserver> {
        self.inner.observer()
    }
    fn retry_snapshots(&self) -> Option<&dyn RetrySnapshots> {
        self.inner.retry_snapshots()
    }
    async fn get_generation(&self, id: &str) -> Result<Option<Json>> {
        self.read(|reads| reads.generations += 1);
        self.inner.get_generation(id).await
    }
    async fn put_generation(&self, id: &str, snapshot: Json) -> Result<()> {
        self.generations.set(self.generations.get() + 1);
        self.generation.replace(Some((id.to_owned(), snapshot.clone())));
        interrupted(&self.interrupt, self.inner.put_generation(id, snapshot)).await
    }
    async fn get_inputs(&self, run_id: &str) -> Result<Option<ExecutionInputs>> {
        self.read(|reads| reads.inputs += 1);
        self.inner.get_inputs(run_id).await
    }
    async fn put_inputs(&self, inputs: ExecutionInputs) -> Result<()> {
        self.inputs.set(self.inputs.get() + 1);
        self.inner.put_inputs(inputs).await
    }
    async fn add_sensitivity(&self, run_id: &str, sensitivity: ExecutionSensitivity) -> Result<()> {
        self.inner.add_sensitivity(run_id, sensitivity).await
    }
    async fn get_payload(&self, run_id: &str, r#ref: &str, r#type: &str) -> Result<Json> {
        self.inner.get_payload(run_id, r#ref, r#type).await
    }
    async fn get_payloads(&self, references: Vec<ExecutionPayloadReference>) -> Result<Vec<Json>> {
        self.read(|reads| reads.payloads += 1);
        self.inner.get_payloads(references).await
    }
    async fn put_payload(&self, r#ref: &str, input: OrreryEventInput) -> Result<()> {
        self.inner.put_payload(r#ref, input).await
    }
}

pub struct Leases {
    inner: Rc<dyn LeaseStore>,
    pub acquired: Cell<usize>,
}

#[async_trait(?Send)]
impl LeaseStore for Leases {
    fn clock(&self) -> Option<Rc<dyn Clock>> {
        self.inner.clock()
    }
    async fn with_ownership(&self, lease: &Lease, write: Work<'_>) -> Result<()> {
        self.inner.with_ownership(lease, write).await
    }
    async fn acquire(&self, request: LeaseRequest) -> Result<Lease> {
        self.acquired.set(self.acquired.get() + 1);
        self.inner.acquire(request).await
    }
    async fn renew(&self, lease: &Lease) -> Result<Option<Lease>> {
        self.inner.renew(lease).await
    }
    async fn release(&self, lease: &Lease) -> Result<()> {
        self.inner.release(lease).await
    }
    async fn get(&self, resource: &str) -> Result<Option<Lease>> {
        self.inner.get(resource).await
    }
    async fn list(&self) -> Result<Vec<Lease>> {
        self.inner.list().await
    }
    async fn force_release(&self, resource: &str) -> Result<Option<Lease>> {
        self.inner.force_release(resource).await
    }
}

/// `fileStores(dir)` with the stores that tests watch.
pub struct Watched {
    pub stores: Rc<Stores>,
    pub events: Rc<Events>,
    pub execution: Rc<Execution>,
    pub leases: Rc<Leases>,
}

impl Watched {
    pub fn new(dir: &str) -> Self {
        let stores = file_stores(dir, None, None).unwrap();
        let execution = Rc::new(Execution {
            inner: FileExecutionStore::new(dir),
            interrupt: Cell::default(),
            generation: RefCell::default(),
            generations: Cell::default(),
            inputs: Cell::default(),
            reads: Cell::default(),
        });
        let events = Rc::new(Events {
            inner: ProtectedEventStore::new(
                Rc::new(JsonlEventStore::new(dir, system_clock(), None)),
                execution.clone(),
                Some(stores.workflows.clone()),
            ),
            interrupt: Cell::default(),
            publications: Cell::default(),
            unsynchronized: Cell::default(),
            observations: Cell::default(),
            unobservable: Cell::default(),
            hold: RefCell::default(),
            before_verify: RefCell::default(),
        });
        let leases = Rc::new(Leases {
            inner: stores.leases.clone(),
            acquired: Cell::default(),
        });
        let stores = Stores {
            events: events.clone(),
            execution: execution.clone(),
            leases: leases.clone(),
            ..stores
        };
        Watched {
            stores: Rc::new(stores),
            events,
            execution,
            leases,
        }
    }
}
