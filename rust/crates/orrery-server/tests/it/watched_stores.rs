//! Stores that let a test do something at one chosen read: what the TypeScript tests do with `vi.spyOn`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Clock, Json, LocalBoxFuture, Result, Subscription, Work};
use orrery_model::{EventJournalCorrelation, OrreryEvent, OrreryEventInput, WorkflowDefinition};
use orrery_store::*;
use tokio::sync::Notify;

type Hook = Rc<dyn Fn() -> LocalBoxFuture<'static, Result<()>>>;

/// What a test does at a call, until it takes it away again.
#[derive(Clone, Default)]
pub struct Watch(Rc<RefCell<Option<Hook>>>);

impl Watch {
    /// Run `work` at every call from now on. A failure is the call's.
    pub fn set<W>(&self, work: impl Fn() -> W + 'static)
    where
        W: Future<Output = Result<()>> + 'static,
    {
        self.0.replace(Some(Rc::new(move || Box::pin(work()))));
    }

    /// Run `work` at the next call alone.
    pub fn once<W>(&self, work: impl FnOnce() -> W + 'static)
    where
        W: Future<Output = Result<()>> + 'static,
    {
        let left = RefCell::new(Some(work));
        let own = self.clone();
        self.0.replace(Some(Rc::new(move || {
            own.0.replace(None);
            let work = left.borrow_mut().take().map(|work| work());
            Box::pin(async move {
                match work {
                    Some(work) => work.await,
                    None => Ok(()),
                }
            })
        })));
    }

    /// Do what the test asked for, and fail when that fails.
    pub async fn called(&self) -> Result<()> {
        let hook = self.0.borrow().clone();
        match hook {
            Some(hook) => hook().await,
            None => Ok(()),
        }
    }
}

/// Holds what waits for it until it is released, and from then on nothing.
#[derive(Clone, Default)]
pub struct Barrier(Rc<(Cell<bool>, Notify)>);

impl Barrier {
    pub fn release(&self) {
        self.0.0.set(true);
        self.0.1.notify_waiters();
    }

    pub fn is_released(&self) -> bool {
        self.0.0.get()
    }

    pub async fn passed(&self) {
        while !self.is_released() {
            self.0.1.notified().await;
        }
    }
}

/// A call that was entered, and may finish.
#[derive(Clone, Default)]
pub struct Held {
    pub entered: Barrier,
    pub finish: Barrier,
}

impl Watch {
    /// Hold the calls from now on, until the test lets them finish.
    pub fn hold(&self) -> Held {
        let held = Held::default();
        let own = held.clone();
        self.set(move || {
            let own = own.clone();
            async move {
                own.entered.release();
                own.finish.passed().await;
                Ok(())
            }
        });
        held
    }
}

/// The hooks of the stores that [`watch`] wrapped.
#[derive(Clone, Default)]
pub struct Watched {
    /// Before a generation is read.
    pub generation: Watch,
    /// Before the ids of the runs are listed.
    pub list_runs: Watch,
    /// Before the log of a run is read, in whole or in part.
    pub events: Watch,
    /// After the questions in the log of a run were read.
    pub questions: Watch,
    /// Every pinned definition that was looked up, and what goes between the lookup and its reader.
    pub pins: Rc<Pins>,
    /// Before the marker of an admission is looked for in the log.
    pub synchronize: Watch,
    /// Every marker that was looked for: its run, and what it belongs to.
    pub synchronized: Rc<RefCell<Vec<(String, EventJournalCorrelation)>>>,
    /// How many markers were written.
    pub published: Rc<Cell<usize>>,
    /// After what a run must keep secret was written.
    pub sensitivity: Watch,
    /// After the log of a run was observed, and before its reader has it.
    pub observed: Watch,
    /// After an observed log was found to be unchanged.
    pub verified: Watch,
    /// After a lease was asked for.
    pub acquired: Watch,
    /// Changes the log of a run on its way to a reader, given how many logs were read before it.
    pub change_log: Rc<RefCell<Option<ChangeLog>>>,
}

type ChangeLog = Rc<dyn Fn(usize, &mut Vec<OrreryEvent>)>;
type Found = Rc<dyn Fn(Option<WorkflowDefinition>) -> Option<WorkflowDefinition>>;

#[derive(Default)]
pub struct Pins {
    pub looked_up: RefCell<Vec<(String, String)>>,
    /// After the definition was found.
    pub found: Watch,
    /// What the reader is given for what was found.
    pub replace: RefCell<Option<Found>>,
}

/// Put `pins` around the stored workflow definitions.
pub fn watch_pins(stores: &mut Stores, pins: &Rc<Pins>) {
    stores.workflows = Rc::new(Workflows {
        own: stores.workflows.clone(),
        pins: pins.clone(),
    });
}

struct Workflows {
    own: Rc<dyn WorkflowVersionStore>,
    pins: Rc<Pins>,
}

#[async_trait(?Send)]
impl WorkflowVersionStore for Workflows {
    async fn get(&self, id: &str, version: &str) -> Result<Option<WorkflowDefinition>> {
        self.pins
            .looked_up
            .borrow_mut()
            .push((id.to_owned(), version.to_owned()));
        let found = self.own.get(id, version).await?;
        self.pins.found.called().await?;
        let replace = self.pins.replace.borrow().clone();
        Ok(match replace {
            Some(replace) => replace(found),
            None => found,
        })
    }
    async fn put(&self, def: &WorkflowDefinition) -> Result<bool> {
        self.own.put(def).await
    }
    async fn versions(&self, id: &str) -> Result<Vec<String>> {
        self.own.versions(id).await
    }
}

/// Put `watched` around the events, the private inputs and the leases of `stores`.
pub fn watch(stores: &mut Stores, watched: &Watched) {
    stores.events = Rc::new(Events {
        own: stores.events.clone(),
        watched: watched.clone(),
        read: Cell::new(0),
    });
    stores.execution = Rc::new(Execution {
        own: stores.execution.clone(),
        watched: watched.clone(),
    });
    stores.leases = Rc::new(Leases {
        own: stores.leases.clone(),
        watched: watched.clone(),
    });
}

struct Events {
    own: Rc<dyn EventStore>,
    watched: Watched,
    read: Cell<usize>,
}

#[async_trait(?Send)]
impl EventStore for Events {
    fn protects(&self) -> bool {
        self.own.protects()
    }
    fn observations(&self) -> Option<&dyn EventObservations> {
        self.own.observations().map(|_| self as &dyn EventObservations)
    }
    fn event_sync(&self) -> Option<&dyn EventSync> {
        self.own.event_sync()
    }
    fn journal(&self) -> Option<&dyn EventJournal> {
        self.own.journal().map(|_| self as &dyn EventJournal)
    }
    async fn append(&self, input: OrreryEventInput) -> Result<OrreryEvent> {
        self.own.append(input).await
    }
    async fn read(&self, run_id: &str) -> Result<Vec<OrreryEvent>> {
        self.watched.events.called().await?;
        let mut events = self.own.read(run_id).await?;
        let change = self.watched.change_log.borrow().clone();
        if let Some(change) = change {
            change(self.read.replace(self.read.get() + 1), &mut events);
        }
        Ok(events)
    }
    async fn read_range(&self, run_id: &str, range: EventRange) -> Result<Vec<OrreryEvent>> {
        self.watched.events.called().await?;
        let questions = range
            .types
            .as_ref()
            .is_some_and(|types| types.iter().any(|kind| kind == "human.requested"));
        let events = self.own.read_range(run_id, range).await?;
        if questions {
            self.watched.questions.called().await?;
        }
        Ok(events)
    }
    async fn last_seq(&self, run_id: &str) -> Result<Option<i64>> {
        self.own.last_seq(run_id).await
    }
    async fn list_runs(&self) -> Result<Vec<String>> {
        self.watched.list_runs.called().await?;
        self.own.list_runs().await
    }
    fn subscribe(&self, listener: EventListener, filter: EventFilter) -> Subscription {
        self.own.subscribe(listener, filter)
    }
}

impl Events {
    fn markers(&self) -> &dyn EventJournal {
        self.own.journal().expect("`journal` says whether there is one")
    }
}

#[async_trait(?Send)]
impl EventJournal for Events {
    async fn synchronize_journal(&self, run_id: &str, correlation: &EventJournalCorrelation) -> Result<()> {
        let marker = (run_id.to_owned(), correlation.clone());
        self.watched.synchronized.borrow_mut().push(marker);
        self.watched.synchronize.called().await?;
        self.markers().synchronize_journal(run_id, correlation).await
    }
    async fn append_durable_unique(&self, input: OrreryEventInput, options: DurableEventAppend) -> Result<OrreryEvent> {
        self.watched.published.set(self.watched.published.get() + 1);
        self.markers().append_durable_unique(input, options).await
    }
}

#[async_trait(?Send)]
impl EventObservations for Events {
    async fn read_observation(&self, run_id: &str, limits: ObservationLimits) -> Result<EventObservation> {
        let own = self
            .own
            .observations()
            .expect("`observations` says whether there are any");
        let mut observed = own.read_observation(run_id, limits).await?;
        self.watched.observed.called().await?;
        let events = std::mem::take(&mut observed.events);
        let (observed, verified) = (Rc::new(observed), self.watched.verified.clone());
        Ok(EventObservation::new(events, move || {
            let (observed, verified) = (observed.clone(), verified.clone());
            Box::pin(async move {
                observed.verify_unchanged().await?;
                verified.called().await
            })
        }))
    }
}

struct Leases {
    own: Rc<dyn LeaseStore>,
    watched: Watched,
}

#[async_trait(?Send)]
impl LeaseStore for Leases {
    fn clock(&self) -> Option<Rc<dyn Clock>> {
        self.own.clock()
    }
    async fn with_ownership(&self, lease: &Lease, write: Work<'_>) -> Result<()> {
        self.own.with_ownership(lease, write).await
    }
    async fn acquire(&self, request: LeaseRequest) -> Result<Lease> {
        let lease = self.own.acquire(request).await?;
        self.watched.acquired.called().await?;
        Ok(lease)
    }
    async fn renew(&self, lease: &Lease) -> Result<Option<Lease>> {
        self.own.renew(lease).await
    }
    async fn release(&self, lease: &Lease) -> Result<()> {
        self.own.release(lease).await
    }
    async fn get(&self, resource: &str) -> Result<Option<Lease>> {
        self.own.get(resource).await
    }
    async fn list(&self) -> Result<Vec<Lease>> {
        self.own.list().await
    }
    async fn force_release(&self, resource: &str) -> Result<Option<Lease>> {
        self.own.force_release(resource).await
    }
}

struct Execution {
    own: Rc<dyn ExecutionStore>,
    watched: Watched,
}

#[async_trait(?Send)]
impl ExecutionStore for Execution {
    fn observer(&self) -> Option<&dyn ExecutionObserver> {
        self.own.observer()
    }
    fn retry_snapshots(&self) -> Option<&dyn RetrySnapshots> {
        self.own.retry_snapshots()
    }
    async fn get_generation(&self, id: &str) -> Result<Option<Json>> {
        self.watched.generation.called().await?;
        self.own.get_generation(id).await
    }
    async fn put_generation(&self, id: &str, snapshot: Json) -> Result<()> {
        self.own.put_generation(id, snapshot).await
    }
    async fn get_inputs(&self, run_id: &str) -> Result<Option<ExecutionInputs>> {
        self.own.get_inputs(run_id).await
    }
    async fn put_inputs(&self, inputs: ExecutionInputs) -> Result<()> {
        self.own.put_inputs(inputs).await
    }
    async fn add_sensitivity(&self, run_id: &str, sensitivity: ExecutionSensitivity) -> Result<()> {
        self.own.add_sensitivity(run_id, sensitivity).await?;
        self.watched.sensitivity.called().await
    }
    async fn get_payload(&self, run_id: &str, r#ref: &str, r#type: &str) -> Result<Json> {
        self.own.get_payload(run_id, r#ref, r#type).await
    }
    async fn get_payloads(&self, references: Vec<ExecutionPayloadReference>) -> Result<Vec<Json>> {
        self.own.get_payloads(references).await
    }
    async fn put_payload(&self, r#ref: &str, input: OrreryEventInput) -> Result<()> {
        self.own.put_payload(r#ref, input).await
    }
}
