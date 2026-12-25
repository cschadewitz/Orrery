//! What the tests of an interrupted run share.

use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_base::{Promise, Result};
use orrery_engine::orchestrator::Orchestrator;
use orrery_model::{
    OrreryEvent, OrreryEventInput, OrreryEventType, RecoveryAssessment, RecoveryKind, RecoveryOption, RunState,
};
use orrery_run::orchestrator::Orchestrator as _;
use orrery_store::{
    EventFilter, EventJournal, EventListener, EventObservations, EventRange, EventStore, EventSync, Stores,
};

/// `orchestrator.run(runId)`, not waited for.
pub fn driving(orchestrator: &Rc<Orchestrator>, run_id: &str) -> Promise<Result<RunState>> {
    let (orchestrator, run_id) = (orchestrator.clone(), run_id.to_owned());
    Promise::spawn(async move { orchestrator.run(&run_id).await })
}

/// Wait for a run with agents, as long as Vitest lets a test take. A run whose step panics never
/// answers.
pub async fn in_time<T>(work: impl Future<Output = T>) -> T {
    let ended = tokio::time::timeout(Duration::from_secs(30), work).await;
    ended.expect("an answer within thirty seconds")
}

/// An event store that hands the test each event once it is written, before whoever wrote it goes on.
struct Watched {
    inner: Rc<dyn EventStore>,
    written: Box<dyn Fn(&OrreryEvent)>,
}

/// `stores`, with `stores.events.append` replaced by one that calls `written` after the real one.
pub fn watched(stores: &Stores, written: impl Fn(&OrreryEvent) + 'static) -> Stores {
    let events = Watched {
        inner: stores.events.clone(),
        written: Box::new(written),
    };
    Stores {
        events: Rc::new(events),
        ..stores.clone()
    }
}

#[async_trait(?Send)]
impl EventStore for Watched {
    fn protects(&self) -> bool {
        self.inner.protects()
    }

    fn observations(&self) -> Option<&dyn EventObservations> {
        self.inner.observations()
    }

    fn event_sync(&self) -> Option<&dyn EventSync> {
        self.inner.event_sync()
    }

    fn journal(&self) -> Option<&dyn EventJournal> {
        self.inner.journal()
    }

    async fn append(&self, input: OrreryEventInput) -> Result<OrreryEvent> {
        let event = self.inner.append(input).await?;
        (self.written)(&event);
        Ok(event)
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

    fn subscribe(&self, listener: EventListener, filter: EventFilter) -> orrery_base::Subscription {
        self.inner.subscribe(listener, filter)
    }
}

/// What the recovery preview says of resuming.
pub fn resume_option(preview: RecoveryAssessment) -> RecoveryOption {
    let mut options = preview.options.into_iter();
    options.find(|option| option.kind == RecoveryKind::Resume).unwrap()
}
